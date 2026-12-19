use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginAuthor {
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginComponents {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub experts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub knowledge: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginInstalled {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<PluginAuthor>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    pub root_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub market_source: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub builtin: bool,
    pub installed_at: String,
    pub components: PluginComponents,
}
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Manifest {
    name: String,
    version: String,
    description: String,
    author: Option<PluginAuthor>,
    homepage: String,
    repository: String,
    license: String,
    keywords: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct InstalledManifest {
    plugins: BTreeMap<String, PluginInstalled>,
}

#[derive(Clone)]
pub struct PluginManager {
    plugins_dir: PathBuf,
    installed_file: PathBuf,
}

impl PluginManager {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        let plugins_dir = data_dir
            .as_ref()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("plugins");
        let installed_file = plugins_dir.join("installed.json");
        Self {
            plugins_dir,
            installed_file,
        }
    }
    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }
    /// Register all installed plugin components with the skill, agent, MCP and
    /// knowledge managers. Mirrors Go PluginManager.Init.
    pub fn init_components(
        &self,
        skills: &crate::skill_library::SkillManager,
        agents: &crate::agents::AgentManager,
        knowledge: &crate::knowledge::KnowledgeManager,
    ) {
        let mut skill_dirs = Vec::new();
        let mut expert_dirs = Vec::new();
        let mut kb_roots = Vec::new();
        for plugin in self.list_installed() {
            if plugin.root_path.is_empty() {
                continue;
            }
            let root = PathBuf::from(&plugin.root_path);
            if load_manifest(&root).is_none() {
                continue;
            }
            let skill_dir = root.join("skills");
            if skill_dir.is_dir() {
                skill_dirs.push(skill_dir);
            }
            let ext_dir = root.join("ai.danmo.work");
            if ext_dir.is_dir() {
                let expert_dir = ext_dir.join("experts");
                if expert_dir.is_dir() {
                    expert_dirs.push(expert_dir);
                }
                let knowledge_dir = ext_dir.join("knowledge");
                if knowledge_dir.is_dir() {
                    kb_roots.push(knowledge_dir);
                }
            }
        }
        for dir in skill_dirs {
            skills.register_plugin_skill_dir(dir);
        }
        for dir in expert_dirs {
            agents.register_plugin_expert_dir(dir);
        }
        knowledge.set_plugin_kb_roots(kb_roots);
        knowledge.scan_plugin_bases();
        tracing::info!(
            installed = self.list_installed().len(),
            "plugin components initialized"
        );
    }

    /// Resolves Codex-style lifecycle hooks from builtin plugins only.
    pub fn hooks(&self) -> Vec<crate::hooks::ResolvedHook> {
        let mut out = Vec::new();
        for plugin in self.list_installed() {
            if plugin.root_path.is_empty() {
                continue;
            }
            if !(plugin.builtin || plugin.market_source == "builtin") {
                continue;
            }
            let root = PathBuf::from(&plugin.root_path);
            let hooks_path = root.join("hooks.json");
            if !hooks_path.is_file() {
                continue;
            }
            match crate::hooks::load_hooks_config(&hooks_path) {
                Ok(config) => out.extend(crate::hooks::resolve_hooks(
                    &plugin.name,
                    &plugin.root_path,
                    &config,
                )),
                Err(error) => tracing::warn!(
                    plugin = %plugin.name,
                    %error,
                    "invalid plugin hooks.json ignored"
                ),
            }
        }
        out
    }

    pub fn mcp_files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self
            .list_installed()
            .into_iter()
            .filter_map(|plugin| {
                let path = PathBuf::from(plugin.root_path).join("mcp.json");
                path.is_file().then_some(path)
            })
            .collect();
        files.sort();
        files.dedup();
        files
    }

    pub fn install_plugin_files(&self, package_dir: &Path) -> Result<PluginInstalled, String> {
        let manifest = load_manifest(package_dir)
            .ok_or_else(|| "plugin.json: name is required".to_string())?;
        validate_plugin_name(&manifest.name)?;
        let dest_dir = self.plugins_dir.join(&manifest.name);
        if dest_dir.exists() {
            std::fs::remove_dir_all(&dest_dir).map_err(|error| error.to_string())?;
        }
        copy_dir_recursive(package_dir, &dest_dir)
            .map_err(|error| format!("copy plugin to {}: {error}", dest_dir.display()))?;
        let mut plugins = self.installed_map();
        let installed = PluginInstalled {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            author: manifest.author.clone(),
            homepage: manifest.homepage.clone(),
            repository: manifest.repository.clone(),
            license: manifest.license.clone(),
            keywords: manifest.keywords.clone(),
            root_path: dest_dir.to_string_lossy().into_owned(),
            market_source: String::new(),
            builtin: false,
            installed_at: crate::product_config::now_rfc3339(),
            components: PluginComponents::default(),
        };
        plugins.insert(manifest.name.clone(), installed);
        self.save_installed_map(&plugins)?;
        Ok(self
            .list_installed()
            .into_iter()
            .find(|plugin| plugin.name == manifest.name)
            .unwrap_or_default())
    }

    pub fn uninstall_plugin(&self, name: &str) -> Result<(), String> {
        let mut plugins = self.installed_map();
        let Some(plugin) = plugins.remove(name) else {
            return Err(format!("plugin {name:?} not installed"));
        };
        if plugin.builtin || plugin.market_source == "builtin" {
            return Err(format!("cannot uninstall builtin plugin {name:?}"));
        }
        if !plugin.root_path.is_empty() {
            let root = PathBuf::from(&plugin.root_path);
            if root.exists() {
                std::fs::remove_dir_all(&root).map_err(|error| error.to_string())?;
            }
        }
        self.save_installed_map(&plugins)?;
        Ok(())
    }

    fn installed_map(&self) -> BTreeMap<String, PluginInstalled> {
        let Ok(text) = std::fs::read_to_string(&self.installed_file) else {
            return BTreeMap::new();
        };
        serde_json::from_str::<InstalledManifest>(&text)
            .map(|manifest| manifest.plugins)
            .unwrap_or_default()
    }

    fn save_installed_map(
        &self,
        plugins: &BTreeMap<String, PluginInstalled>,
    ) -> Result<(), String> {
        std::fs::create_dir_all(&self.plugins_dir).map_err(|error| error.to_string())?;
        let manifest = InstalledManifest {
            plugins: plugins.clone(),
        };
        std::fs::write(
            &self.installed_file,
            serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())
    }

    pub fn list_installed(&self) -> Vec<PluginInstalled> {
        let Ok(text) = std::fs::read_to_string(&self.installed_file) else {
            return Vec::new();
        };
        let Ok(manifest) = serde_json::from_str::<InstalledManifest>(&text) else {
            return Vec::new();
        };
        let mut out: Vec<PluginInstalled> = manifest
            .plugins
            .into_values()
            .map(|mut plugin| {
                enrich_from_manifest(&mut plugin);
                scan_components(&mut plugin);
                plugin
            })
            .collect();
        out.sort_by(|left, right| left.name.cmp(&right.name));
        out
    }
}

fn validate_plugin_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("name must not be empty".into());
    }
    if name.len() > 64 {
        return Err("name must be at most 64 characters".into());
    }
    let valid_chars = name
        .chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '.');
    let starts_ends = name
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphanumeric())
        && name
            .chars()
            .last()
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
    if !valid_chars || !starts_ends {
        return Err(format!(
            "name {name:?} must contain only lowercase alphanumeric, hyphens, and periods, and must start/end with alphanumeric"
        ));
    }
    if name.contains("--") || name.contains("..") {
        return Err(format!(
            "name {name:?} must not contain consecutive hyphens or periods"
        ));
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if entry.file_type()?.is_file() {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn load_manifest(root: &Path) -> Option<Manifest> {
    let text = std::fs::read_to_string(root.join("plugin.json")).ok()?;
    let manifest: Manifest = serde_json::from_str(&text).ok()?;
    (!manifest.name.is_empty()).then_some(manifest)
}

fn enrich_from_manifest(plugin: &mut PluginInstalled) {
    if plugin.root_path.is_empty() {
        return;
    }
    let Some(manifest) = load_manifest(Path::new(&plugin.root_path)) else {
        return;
    };
    plugin.version = manifest.version;
    plugin.description = manifest.description;
    plugin.author = manifest.author;
    plugin.homepage = manifest.homepage;
    plugin.repository = manifest.repository;
    plugin.license = manifest.license;
    plugin.keywords = manifest.keywords;
}

fn scan_components(plugin: &mut PluginInstalled) {
    if plugin.root_path.is_empty() {
        return;
    }
    let root = Path::new(&plugin.root_path);
    let mut components = PluginComponents::default();
    if let Ok(entries) = std::fs::read_dir(root.join("skills")) {
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        components.skills = names;
    }
    if let Ok(text) = std::fs::read_to_string(root.join("mcp.json")) {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if let Some(servers) = value.get("mcpServers").and_then(Value::as_object) {
                let mut ids: Vec<String> = servers.keys().cloned().collect();
                ids.sort();
                components.mcp = ids;
            }
        }
    }
    let ext_dir = root.join("ai.danmo.work");
    if ext_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(ext_dir.join("experts")) {
            let mut ids: Vec<String> = entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
                .filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    name.strip_suffix(".md").map(str::to_string)
                })
                .collect();
            ids.sort();
            components.experts = ids;
        }
        let knowledge_dir = ext_dir.join("knowledge");
        if knowledge_dir.is_dir() {
            let mut kb_id = plugin.name.clone();
            if let Ok(text) = std::fs::read_to_string(knowledge_dir.join("_meta.json")) {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    if let Some(id) = value
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                    {
                        kb_id = id.to_string();
                    }
                }
            }
            components.knowledge = vec![kb_id];
        }
    }
    plugin.components = components;
}

pub(crate) async fn list_plugins(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<crate::json::Json<Vec<PluginInstalled>>, crate::ApiError> {
    Ok(crate::json::Json(
        state
            .plugin_manager()
            .map(|manager| manager.list_installed())
            .unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn installed_plugins_are_enriched_from_manifest_and_components() {
        let temp = tempfile::tempdir().unwrap();
        let work_home = temp.path().join("work");
        let plugins_dir = work_home.join("plugins");
        let plugin_root = plugins_dir.join("sample");
        std::fs::create_dir_all(plugin_root.join("skills/imagegen")).unwrap();
        std::fs::create_dir_all(plugin_root.join("skills/chartgen")).unwrap();
        std::fs::create_dir_all(plugin_root.join("ai.danmo.work/experts")).unwrap();
        std::fs::create_dir_all(plugin_root.join("ai.danmo.work/knowledge")).unwrap();
        std::fs::write(
            plugin_root.join("plugin.json"),
            json!({
                "name": "sample",
                "version": "1.2.3",
                "description": "Sample artifacts",
                "author": {"name": "Danmo"},
                "homepage": "https://example.com",
                "repository": "https://github.com/example/sample",
                "license": "MIT",
                "keywords": ["sample", "art"]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            plugin_root.join("mcp.json"),
            json!({"mcpServers": {"grid": {"command": "grid"}, "deck": {"command": "deck"}}})
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            plugin_root.join("ai.danmo.work/experts/sample.md"),
            "---\nid: sample\n---\nPrompt",
        )
        .unwrap();
        std::fs::write(
            plugin_root.join("ai.danmo.work/knowledge/_meta.json"),
            json!({"id": "kb-sample"}).to_string(),
        )
        .unwrap();
        std::fs::write(
            plugins_dir.join("installed.json"),
            json!({
                "plugins": {
                    "sample": {
                        "name": "sample",
                        "version": "0.1.0",
                        "rootPath": plugin_root.to_string_lossy(),
                        "marketSource": "builtin",
                        "builtin": true,
                        "installedAt": "2026-01-01T00:00:00Z",
                        "components": {}
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let manager = PluginManager::new(work_home.join("data"));
        let plugins = manager.list_installed();
        assert_eq!(plugins.len(), 1);
        let plugin = &plugins[0];
        assert_eq!(plugin.name, "sample");
        assert_eq!(plugin.version, "1.2.3");
        assert_eq!(plugin.description, "Sample artifacts");
        assert_eq!(plugin.author.as_ref().unwrap().name, "Danmo");
        assert!(plugin.builtin);
        assert_eq!(plugin.market_source, "builtin");
        assert_eq!(plugin.components.skills, vec!["chartgen", "imagegen"]);
        assert_eq!(plugin.components.mcp, vec!["deck", "grid"]);
        assert_eq!(plugin.components.experts, vec!["sample"]);
        assert_eq!(plugin.components.knowledge, vec!["kb-sample"]);
    }

    #[test]
    fn malformed_or_missing_installed_manifest_returns_empty_list() {
        let temp = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(temp.path().join("data"));
        assert!(manager.list_installed().is_empty());
        std::fs::create_dir_all(manager.plugins_dir()).unwrap();
        std::fs::write(manager.plugins_dir().join("installed.json"), "{bad").unwrap();
        assert!(manager.list_installed().is_empty());
    }
}
