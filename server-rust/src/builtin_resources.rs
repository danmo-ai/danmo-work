use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use sha2::{Digest, Sha256};

include!(concat!(env!("OUT_DIR"), "/builtin_resources.rs"));

const RETIRED_BUILTIN_PLUGINS: &[&str] = &["operator", "novel", "artcraft", "document"];
const RETIRED_BUILTIN_SKILLS: &[&str] = &["document-writing", "playable-slides", "sheet-writing"];

fn content_hash(files: &[(&str, &[u8])]) -> String {
    let mut sorted: Vec<&(&str, &[u8])> = files.iter().collect();
    sorted.sort_by(|left, right| left.0.cmp(right.0));
    let mut hasher = Sha256::new();
    for (path, content) in sorted {
        hasher.update(path.as_bytes());
        hasher.update([0u8]);
        hasher.update(content);
        hasher.update([0u8]);
    }
    format!("{:x}", hasher.finalize())
}

pub fn builtin_home_hash() -> String {
    content_hash(HOME_FILES)
}

pub fn builtin_plugins_hash() -> String {
    content_hash(PLUGIN_FILES)
}

fn builtin_agent_files() -> BTreeSet<String> {
    HOME_FILES
        .iter()
        .filter_map(|(path, _)| {
            let rest = path.strip_prefix("agents/")?;
            (!rest.contains('/')).then(|| rest.to_string())
        })
        .collect()
}

fn builtin_skill_dirs() -> BTreeSet<String> {
    HOME_FILES
        .iter()
        .filter_map(|(path, _)| {
            let rest = path.strip_prefix("skills/")?;
            rest.split('/').next().map(str::to_string)
        })
        .collect()
}

fn copy_directory(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let source = entry.path();
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_directory(&source, &target)?;
        } else if entry.file_type()?.is_file() {
            std::fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

/// Materialize embedded builtin agents and skills into the data home with
/// hash-gated sync and backups.
pub fn sync_builtin_to_fs(data_dir: &Path) -> Result<(), String> {
    let hash = builtin_home_hash();
    let agents_dir = data_dir.join("agents");
    let skills_dir = data_dir.join("skills");
    clean_retired_builtin_skills(&skills_dir);
    let version_file = data_dir.join(".builtin_version");
    if let Ok(stored) = std::fs::read_to_string(&version_file) {
        if stored.trim() == hash {
            return Ok(());
        }
    }
    tracing::info!("builtin resources version changed, syncing");
    let timestamp = crate::product_config::now_rfc3339()
        .replace([':', '-'], "")
        .chars()
        .take(15)
        .collect::<String>();
    let backup_dir = data_dir.join(".backups").join(timestamp);
    if agents_dir.exists() {
        let _ = copy_directory(&agents_dir, &backup_dir.join("agents"));
    }
    if skills_dir.exists() {
        let _ = copy_directory(&skills_dir, &backup_dir.join("skills"));
    }
    if let Ok(entries) = std::fs::read_dir(&agents_dir) {
        let builtins = builtin_agent_files();
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if builtins.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(&skills_dir) {
        let builtins = builtin_skill_dirs();
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if builtins.contains(&name) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    std::fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
    for (relative, content) in HOME_FILES {
        let target = data_dir.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        if let Err(error) = std::fs::write(&target, content) {
            tracing::warn!(%error, path = %target.display(), "builtin resource write failed");
        } else {
            set_regular_mode(&target, 0o644);
        }
    }
    std::fs::write(&version_file, format!("{hash}\n")).map_err(|error| error.to_string())?;
    Ok(())
}

fn builtin_plugin_names() -> Vec<String> {
    let mut names = BTreeSet::new();
    for (path, _) in PLUGIN_FILES {
        if let Some((name, _)) = path.split_once('/') {
            if !name.is_empty() {
                names.insert(name.to_string());
            }
        }
    }
    names.into_iter().collect()
}

fn materialize_builtin_plugin(plugins_dir: &Path, name: &str) -> Result<(), String> {
    let dest_dir = plugins_dir.join(name);
    if dest_dir.exists() {
        std::fs::remove_dir_all(&dest_dir).map_err(|error| error.to_string())?;
    }
    let prefix = format!("{name}/");
    for (path, content) in PLUGIN_FILES {
        let Some(relative) = path.strip_prefix(&prefix) else {
            continue;
        };
        if relative.is_empty() || relative == "." {
            continue;
        }
        let target = dest_dir.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&target, content).map_err(|error| error.to_string())?;
        set_regular_mode(
            &target,
            if relative.ends_with(".sh") {
                0o755
            } else {
                0o644
            },
        );
    }
    Ok(())
}

fn ensure_builtin_installed_records(plugins_dir: &Path) -> Result<(), String> {
    let installed_file = plugins_dir.join("installed.json");
    let mut installed: BTreeMap<String, serde_json::Value> =
        std::fs::read_to_string(&installed_file)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|value| {
                value
                    .get("plugins")
                    .and_then(serde_json::Value::as_object)
                    .cloned()
            })
            .map(|map| map.into_iter().collect())
            .unwrap_or_default();
    let now = crate::product_config::now_rfc3339();
    for name in builtin_plugin_names() {
        let root = plugins_dir.join(&name);
        if !root.join("plugin.json").is_file() {
            continue;
        }
        let existing = installed.get(&name).cloned();
        let mut version = existing
            .as_ref()
            .and_then(|record| record.get("version"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        if version.is_empty() {
            version = "1.0.0".into();
        }
        if let Some(manifest) = load_plugin_manifest_version(&root) {
            if !manifest.is_empty() {
                version = manifest;
            }
        }
        let installed_at = existing
            .as_ref()
            .and_then(|record| record.get("installedAt"))
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| now.clone());
        let record = serde_json::json!({
            "name": name,
            "version": version,
            "rootPath": root.to_string_lossy(),
            "marketSource": "builtin",
            "builtin": true,
            "installedAt": installed_at,
        });
        installed.insert(name, record);
    }
    for retired in RETIRED_BUILTIN_PLUGINS {
        installed.remove(*retired);
    }
    let document = serde_json::json!({"plugins": installed});
    let mut text = serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?;
    text.push('\n');
    std::fs::write(&installed_file, text).map_err(|error| error.to_string())?;
    set_regular_mode(&installed_file, 0o644);
    Ok(())
}

fn load_plugin_manifest_version(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("plugin.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .filter(|version| !version.is_empty())
}

fn clean_retired_builtin_skills(skills_dir: &Path) {
    for name in RETIRED_BUILTIN_SKILLS {
        let path = skills_dir.join(name);
        if path.exists() {
            tracing::info!(skill = name, "removing retired builtin skill");
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn clean_retired_builtin_plugins(plugins_dir: &Path) {
    for name in RETIRED_BUILTIN_PLUGINS {
        let path = plugins_dir.join(name);
        if path.exists() {
            tracing::info!(plugin = name, "removing retired builtin plugin");
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// Materialize embedded first-party plugins into `$WORK_HOME/plugins` and
/// record them in installed.json (Builtin=true).
pub fn sync_builtin_plugins(data_dir: &Path) -> Result<(), String> {
    let hash = builtin_plugins_hash();
    let plugins_dir = data_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("plugins");
    std::fs::create_dir_all(&plugins_dir).map_err(|error| error.to_string())?;
    let version_file = plugins_dir.join(".builtin_plugins_version");
    let hash_matches = std::fs::read_to_string(&version_file)
        .map(|stored| stored.trim() == hash)
        .unwrap_or(false);
    clean_retired_builtin_plugins(&plugins_dir);
    if hash_matches {
        return ensure_builtin_installed_records(&plugins_dir);
    }
    tracing::info!("builtin plugins version changed, syncing");
    for name in builtin_plugin_names() {
        materialize_builtin_plugin(&plugins_dir, &name)?;
    }
    ensure_builtin_installed_records(&plugins_dir)?;
    std::fs::write(&version_file, format!("{hash}\n")).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(unix)]
fn set_regular_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(metadata) = std::fs::metadata(path) {
        let mut permissions = metadata.permissions();
        permissions.set_mode(mode);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

#[cfg(not(unix))]
fn set_regular_mode(_path: &Path, _mode: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_artcraft_and_document_plugins_are_removed() {
        let temp = tempfile::tempdir().unwrap();
        let work_home = temp.path();
        let data_dir = work_home.join("data");
        let plugins_dir = work_home.join("plugins");
        let legacy = plugins_dir.join("artcraft");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("plugin.json"), r#"{"name":"artcraft"}"#).unwrap();
        let legacy_document = plugins_dir.join("document");
        std::fs::create_dir_all(legacy_document.join("ai.danmo.work/experts")).unwrap();
        std::fs::write(
            legacy_document.join("plugin.json"),
            r#"{"name":"document"}"#,
        )
        .unwrap();
        std::fs::write(
            legacy_document.join("ai.danmo.work/experts/document.md"),
            "---
id: document
---
legacy",
        )
        .unwrap();
        std::fs::write(
            plugins_dir.join("installed.json"),
            r#"{"plugins":{"artcraft":{"name":"artcraft","rootPath":"legacy","builtin":true},"document":{"name":"document","rootPath":"legacy-doc","builtin":true},"browser":{"name":"browser","rootPath":"keep","builtin":true}}}"#,
        )
        .unwrap();

        sync_builtin_plugins(&data_dir).unwrap();

        assert!(
            !legacy.exists(),
            "legacy artcraft plugin dir should be removed"
        );
        assert!(
            !legacy_document.exists(),
            "legacy web office document plugin dir should be removed"
        );
        let installed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(plugins_dir.join("installed.json")).unwrap(),
        )
        .unwrap();
        assert!(installed["plugins"].get("artcraft").is_none());
        assert!(installed["plugins"].get("document").is_none());
        assert_eq!(installed["plugins"]["browser"]["builtin"], true);
        assert_eq!(installed["plugins"]["browser"]["marketSource"], "builtin");
        assert!(plugins_dir.join("browser/plugin.json").is_file());
        assert!(!plugins_dir.join("document").exists());
    }

    #[test]
    fn builtin_sync_materializes_agents_skills_plugins_and_records() {
        let temp = tempfile::tempdir().unwrap();
        let work_home = temp.path();
        let data_dir = work_home.join("data");
        let legacy_skill = data_dir.join("skills/document-writing");
        std::fs::create_dir_all(&legacy_skill).unwrap();
        std::fs::write(legacy_skill.join("SKILL.md"), "old").unwrap();
        sync_builtin_to_fs(&data_dir).unwrap();
        sync_builtin_plugins(&data_dir).unwrap();
        assert!(data_dir.join("agents/team.md").is_file());
        assert!(data_dir.join("skills/debugging/SKILL.md").is_file());
        assert!(!legacy_skill.exists());
        assert!(!data_dir.join("skills/playable-slides").exists());
        assert!(!data_dir.join("skills/sheet-writing").exists());
        assert!(data_dir.join(".builtin_version").is_file());
        assert!(work_home.join("plugins/browser/plugin.json").is_file());
        assert!(work_home
            .join("plugins/security-reviewer/ai.danmo.work/experts/security-reviewer.md")
            .is_file());
        assert!(work_home
            .join("plugins/security-reviewer/skills/security-review/SKILL.md")
            .is_file());
        assert!(work_home.join("plugins/danmo-sec/mcp.json").is_file());
        assert!(work_home
            .join("plugins/danmo-sec/ai.danmo.work/experts/danmo-sec.md")
            .is_file());
        let skills = crate::skill_library::SkillManager::new(&data_dir);
        let security_review = skills.get("security-review").unwrap();
        assert_eq!(security_review.name, "security-review");
        assert!(security_review.body.contains("Evidence standard"));
        assert!(!work_home.join("plugins/document").exists());
        let installed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(work_home.join("plugins/installed.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(installed["plugins"]["browser"]["builtin"], true);
        assert_eq!(installed["plugins"]["browser"]["marketSource"], "builtin");
        assert_eq!(installed["plugins"]["security-reviewer"]["builtin"], true);
        assert_eq!(
            installed["plugins"]["security-reviewer"]["marketSource"],
            "builtin"
        );
        assert_eq!(installed["plugins"]["danmo-sec"]["builtin"], true);
        assert!(installed["plugins"].get("document").is_none());
        assert!(installed["plugins"].get("novel").is_none());
        // Second sync is hash-gated and preserves installed records.
        sync_builtin_to_fs(&data_dir).unwrap();
        sync_builtin_plugins(&data_dir).unwrap();
        assert!(data_dir.join("agents/team.md").is_file());
    }
}
