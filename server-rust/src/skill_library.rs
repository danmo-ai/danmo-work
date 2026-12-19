use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::RwLock,
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use regex::Regex;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{json, Value};
use walkdir::WalkDir;

#[derive(Debug)]
pub enum SkillError {
    Invalid(String),
    NotFound(String),
    Builtin(String),
    Internal(String),
}
impl std::fmt::Display for SkillError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message)
            | Self::NotFound(message)
            | Self::Builtin(message)
            | Self::Internal(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for SkillError {}
impl From<std::io::Error> for SkillError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Skill {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub license: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub compatibility: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub allowed_tools: String,
    #[serde(
        serialize_with = "serialize_null_if_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub keywords: Vec<String>,
    #[serde(
        serialize_with = "serialize_null_if_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub tool_ids: Vec<String>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub system_hint: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub body: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub source_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub dir: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub project_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub source: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub builtin: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub market_source: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SkillFile {
    pub id: String,
    pub skill_id: String,
    pub path: String,
    pub content: Option<String>,
    pub size: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AvailableSkill {
    #[serde(flatten)]
    pub skill: Skill,
    pub source: String,
}

#[derive(Clone, Debug)]
pub struct SkillImport {
    pub skill: Skill,
    pub files: Vec<SkillFile>,
}

#[derive(Clone)]
pub struct SkillManager {
    data_dir: PathBuf,
    plugin_dirs: std::sync::Arc<RwLock<Vec<PathBuf>>>,
}
impl SkillManager {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            plugin_dirs: std::sync::Arc::new(RwLock::new(Vec::new())),
        }
    }
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    pub fn register_plugin_skill_dir(&self, directory: impl Into<PathBuf>) {
        let directory = directory.into();
        let mut dirs = self.plugin_dirs.write().expect("skill plugin dirs lock");
        if !dirs.contains(&directory) {
            dirs.push(directory);
        }
    }
    fn plugin_skill_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = self
            .plugin_dirs
            .read()
            .expect("skill plugin dirs lock")
            .clone();
        let plugins_dir = self
            .data_dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("plugins");
        if let Ok(entries) = std::fs::read_dir(&plugins_dir) {
            let mut automatic: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path().join("skills"))
                .filter(|path| path.is_dir())
                .collect();
            automatic.sort();
            dirs.extend(automatic);
        }
        dedup_paths(dirs)
    }
    fn home_skill_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join(".agents/skills"));
        }
        if let Some(work_home) = self.data_dir.parent() {
            dirs.push(work_home.join("skills"));
        }
        if !self.data_dir.as_os_str().is_empty() {
            dirs.push(self.data_dir.join("skills"));
        }
        dedup_paths(
            dirs.into_iter()
                .filter(|p| !p.as_os_str().is_empty() && p != Path::new("."))
                .collect(),
        )
    }
    fn list_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.home_skill_dirs();
        roots.extend(self.plugin_skill_dirs());
        dedup_paths(roots)
    }
    fn all_roots(&self, project_dir: Option<&Path>) -> Vec<PathBuf> {
        let mut roots = self.list_roots();
        if let Some(project) = project_dir.filter(|p| !p.as_os_str().is_empty()) {
            roots.push(project.join(".agents/skills"));
            roots.push(project.join(".danmo-work/skills"));
        }
        dedup_paths(roots)
    }
    pub fn list(&self) -> Vec<Skill> {
        scan_skill_dirs(&self.list_roots())
    }
    pub fn scan(&self, project_dir: Option<&Path>) -> Vec<Skill> {
        scan_skill_dirs(&self.all_roots(project_dir))
    }
    pub fn get(&self, id: &str) -> Result<Skill, SkillError> {
        self.lookup(id, None)
    }
    pub fn lookup(&self, id: &str, project_dir: Option<&Path>) -> Result<Skill, SkillError> {
        let id = id.replace('\\', "/");
        let id = id.trim_matches('/').to_string();
        if id.is_empty() || id.contains("..") {
            return Err(SkillError::NotFound(format!("skill {id:?} not found")));
        }
        let mut roots = Vec::new();
        if let Some(project) = project_dir.filter(|p| !p.as_os_str().is_empty()) {
            roots.push(project.join(".danmo-work/skills"));
            roots.push(project.join(".agents/skills"));
        }
        for root in self.plugin_skill_dirs().into_iter().rev() {
            roots.push(root);
        }
        for root in self.home_skill_dirs().into_iter().rev() {
            roots.push(root);
        }
        for root in roots {
            let skill_dir = join_skill_id(&root, &id);
            if skill_dir.as_os_str().is_empty() || !skill_dir.join("SKILL.md").is_file() {
                continue;
            }
            if let Ok(content) = std::fs::read_to_string(skill_dir.join("SKILL.md")) {
                if let Ok(mut skill) = parse_skill_markdown(&content, Some(&id), &skill_dir, false)
                {
                    skill.source_path.clear();
                    return Ok(skill);
                }
            }
        }
        Err(SkillError::NotFound(format!("skill {id:?} not found")))
    }
    pub fn upsert(&self, mut skill: Skill) -> Result<Skill, SkillError> {
        if skill.id.is_empty() {
            skill.id = skill.name.clone();
        }
        if skill.id.is_empty() {
            return Err(SkillError::Invalid("skill id or name is required".into()));
        }
        let id = skill
            .id
            .trim()
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();
        if id.is_empty() || id.contains("..") {
            return Err(SkillError::Invalid("invalid skill id".into()));
        }
        skill.id = id;
        let global_dir = self.data_dir.join("skills");
        let dir = join_skill_id(&global_dir, &skill.id);
        std::fs::create_dir_all(&dir)?;
        if skill.source.is_empty() {
            skill.source = "user".into();
        }
        if let Ok(existing) = self.get(&skill.id) {
            if existing.source == "builtin" || existing.builtin {
                return Err(SkillError::Builtin(format!(
                    "cannot modify builtin skill {:?}",
                    skill.id
                )));
            }
        }
        write_skill_file(&dir, &skill)?;
        Ok(skill)
    }
    pub fn delete(&self, id: &str) -> Result<(), SkillError> {
        let skill = self.get(id)?;
        if skill.source == "builtin" || skill.builtin {
            return Err(SkillError::Builtin(format!(
                "cannot delete builtin skill {id:?}"
            )));
        }
        let dir = join_skill_id(&self.data_dir.join("skills"), id);
        if dir.is_dir() {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
    pub fn reset_from_template(&self, _id: &str) -> Result<Skill, SkillError> {
        Err(SkillError::Invalid(
            "ResetFromTemplate is no longer supported: builtin skills are read-only".into(),
        ))
    }
    fn skill_dir(&self, skill_id: &str) -> Result<PathBuf, SkillError> {
        let skill = self.get(skill_id)?;
        if !skill.dir.trim().is_empty() {
            return Ok(PathBuf::from(skill.dir));
        }
        Ok(join_skill_id(&self.data_dir.join("skills"), skill_id))
    }
    pub fn files(&self, skill_id: &str) -> Result<Vec<SkillFile>, SkillError> {
        let dir = self.skill_dir(skill_id)?;
        read_skill_files(&dir, skill_id)
    }
    pub fn file(&self, skill_id: &str, path: &str) -> Result<SkillFile, SkillError> {
        let path = normalize_skill_resource_path(path)?;
        let dir = self.skill_dir(skill_id)?;
        let full_path = dir.join(&path);
        let bytes = std::fs::read(&full_path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => SkillError::NotFound(format!(
                "open {}: no such file or directory",
                full_path.display()
            )),
            _ => SkillError::NotFound(format!("open {}: {error}", full_path.display())),
        })?;
        Ok(SkillFile {
            id: format!("{skill_id}:{path}"),
            skill_id: skill_id.to_string(),
            path,
            size: bytes.len() as i64,
            content: Some(STANDARD.encode(&bytes)),
        })
    }
    pub fn file_bytes(&self, skill_id: &str, path: &str) -> Result<(String, Vec<u8>), SkillError> {
        let path = normalize_skill_resource_path(path)?;
        let dir = self.skill_dir(skill_id)?;
        let full_path = dir.join(&path);
        let bytes = std::fs::read(&full_path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => SkillError::NotFound(format!(
                "open {}: no such file or directory",
                full_path.display()
            )),
            _ => SkillError::NotFound(format!("open {}: {error}", full_path.display())),
        })?;
        Ok((path, bytes))
    }
    pub fn upsert_file(&self, file: SkillFile) -> Result<SkillFile, SkillError> {
        let path = normalize_skill_resource_path(&file.path)?;
        if file.skill_id.is_empty() {
            return Err(SkillError::Invalid("skillId required".into()));
        }
        if let Ok(skill) = self.get(&file.skill_id) {
            if skill.source == "builtin" || skill.builtin {
                return Err(SkillError::Builtin(format!(
                    "cannot modify builtin skill {:?}",
                    file.skill_id
                )));
            }
        }
        let mut skill_dir = join_skill_id(&self.data_dir.join("skills"), &file.skill_id);
        if let Ok(skill) = self.get(&file.skill_id) {
            if !skill.dir.trim().is_empty() {
                skill_dir = PathBuf::from(skill.dir);
            }
        }
        let full_path = skill_dir.join(&path);
        if let Some(parent) = full_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = file
            .content
            .as_deref()
            .map(|value| {
                STANDARD
                    .decode(value)
                    .unwrap_or_else(|_| value.as_bytes().to_vec())
            })
            .unwrap_or_default();
        std::fs::write(&full_path, &bytes)?;
        Ok(SkillFile {
            id: format!("{}:{path}", file.skill_id),
            skill_id: file.skill_id,
            path,
            content: None,
            size: bytes.len() as i64,
        })
    }
    pub fn upsert_file_content(
        &self,
        skill_id: &str,
        path: &str,
        content: &str,
    ) -> Result<SkillFile, SkillError> {
        let path = normalize_skill_resource_path(path)?;
        if let Ok(skill) = self.get(skill_id) {
            if skill.source == "builtin" || skill.builtin {
                return Err(SkillError::Builtin(format!(
                    "cannot modify builtin skill {skill_id:?}"
                )));
            }
        }
        let mut skill_dir = join_skill_id(&self.data_dir.join("skills"), skill_id);
        if let Ok(skill) = self.get(skill_id) {
            if !skill.dir.trim().is_empty() {
                skill_dir = PathBuf::from(skill.dir);
            }
        }
        let full_path = skill_dir.join(&path);
        if let Some(parent) = full_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&full_path, content.as_bytes())?;
        Ok(SkillFile {
            id: format!("{skill_id}:{path}"),
            skill_id: skill_id.to_string(),
            path,
            content: None,
            size: content.len() as i64,
        })
    }
    pub fn delete_file(&self, skill_id: &str, path: &str) -> Result<(), SkillError> {
        let path = normalize_skill_resource_path(path)?;
        if let Ok(skill) = self.get(skill_id) {
            if skill.source == "builtin" || skill.builtin {
                return Err(SkillError::Builtin(format!(
                    "cannot modify builtin skill {skill_id:?}"
                )));
            }
        }
        let dir = self.skill_dir(skill_id)?;
        let full_path = dir.join(&path);
        if let Err(error) = std::fs::remove_file(&full_path) {
            if error.kind() == std::io::ErrorKind::NotFound {
                return Err(SkillError::Invalid(format!(
                    "remove {}: no such file or directory",
                    full_path.display()
                )));
            }
            return Err(error.into());
        }
        Ok(())
    }
    pub fn delete_files(&self, skill_id: &str) -> Result<(), SkillError> {
        let skill = self.get(skill_id);
        if let Ok(skill) = &skill {
            if skill.source == "builtin" || skill.builtin {
                return Err(SkillError::Builtin(format!(
                    "cannot modify builtin skill {skill_id:?}"
                )));
            }
        }
        let mut dir = join_skill_id(&self.data_dir.join("skills"), skill_id);
        if let Ok(skill) = skill {
            if !skill.dir.trim().is_empty() {
                dir = PathBuf::from(skill.dir);
            }
        }
        for prefix in ["scripts", "references", "assets"] {
            let target = dir.join(prefix);
            if target.exists() {
                let _ = std::fs::remove_dir_all(target);
            }
        }
        Ok(())
    }
    pub fn import(&self, dir_path: &str) -> Result<SkillImport, SkillError> {
        import_skill_dir(Path::new(dir_path))
    }
    pub fn to_skill_md(&self, skill: &Skill) -> String {
        to_skill_md(skill)
    }
    pub fn display_dir(&self, dir: &Path, project_dir: Option<&Path>) -> String {
        format_skill_path(dir, &self.data_dir, project_dir)
    }
    pub fn list_available_for_agent(
        &self,
        agent: &crate::agents::ProductAgent,
        project_dir: Option<&Path>,
    ) -> Vec<AvailableSkill> {
        let all = self.scan(project_dir);
        let wanted: std::collections::HashSet<&str> = agent
            .skill_ids
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(String::as_str)
            .collect();
        let bound: Vec<Skill> = all
            .iter()
            .filter(|skill| wanted.contains(skill.id.as_str()))
            .cloned()
            .collect();
        let orphan: Vec<Skill> = if agent.mode == "subagent" {
            Vec::new()
        } else {
            all.iter()
                .filter(|skill| !wanted.contains(skill.id.as_str()))
                .cloned()
                .collect()
        };
        let bound_ids: std::collections::HashSet<String> =
            bound.iter().map(|skill| skill.id.clone()).collect();
        let mut merged: Vec<Skill> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for skill in bound.into_iter().chain(orphan) {
            if seen.insert(skill.id.clone()) {
                merged.push(skill);
            }
        }
        merged
            .into_iter()
            .map(|mut skill| {
                let source = if bound_ids.contains(&skill.id) {
                    "bound"
                } else {
                    "orphan"
                };
                skill.body.clear();
                skill.source.clear();
                AvailableSkill {
                    skill,
                    source: source.into(),
                }
            })
            .collect()
    }
}

fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

fn join_skill_id(root: &Path, id: &str) -> PathBuf {
    let id = id.replace('\\', "/");
    let id = id.trim_matches('/');
    if root.as_os_str().is_empty() || id.is_empty() || id.contains("..") {
        return PathBuf::new();
    }
    let mut path = root.to_path_buf();
    for part in id.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn format_skill_path(dir: &Path, data_dir: &Path, project_dir: Option<&Path>) -> String {
    if dir.as_os_str().is_empty() {
        return String::new();
    }
    let clean = |path: &Path| path.to_path_buf();
    let dir = clean(dir);
    let mut mappings: Vec<(PathBuf, String)> = Vec::new();
    mappings.push((
        clean(&data_dir.join("skills")),
        "{danmo_work_home}/skills".into(),
    ));
    if let Some(home) = std::env::var_os("HOME") {
        mappings.push((
            PathBuf::from(home).join(".agents/skills"),
            "{agents_home}/skills".into(),
        ));
    }
    if let Some(project) = project_dir.filter(|p| !p.as_os_str().is_empty()) {
        mappings.push((
            clean(&project.join(".danmo-work/skills")),
            "{project}/.danmo-work/skills".into(),
        ));
        mappings.push((
            clean(&project.join(".agents/skills")),
            "{project}/.agents/skills".into(),
        ));
    }
    let work_home = data_dir.parent().unwrap_or_else(|| Path::new("."));
    if let Some(plugins) = work_home.join("plugins").to_str() {
        let _ = plugins;
    }
    if let Ok(relative) = dir.strip_prefix(work_home) {
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative.starts_with("plugins/") && relative.ends_with("/skills") {
            mappings.push((
                clean(&work_home.join(&relative)),
                format!("{{work_home}}/{relative}"),
            ));
        }
    }
    if let Ok(relative) = dir.strip_prefix(work_home) {
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative == "skills" || relative.starts_with("skills/") {
            mappings.push((
                clean(&work_home.join("skills")),
                "{work_home}/skills".into(),
            ));
        }
    }
    // Add every plugin skills directory mapping.
    let plugins_dir = work_home.join("plugins");
    if let Ok(entries) = std::fs::read_dir(&plugins_dir) {
        for entry in entries.filter_map(Result::ok) {
            let root = entry.path().join("skills");
            if root.is_dir() {
                let relative = root
                    .strip_prefix(work_home)
                    .map(|value| value.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                if !relative.is_empty() {
                    mappings.push((root, format!("{{work_home}}/{relative}")));
                }
            }
        }
    }
    let mut best: Option<(&PathBuf, &String)> = None;
    for (root, prefix) in &mappings {
        if !dir.starts_with(root) {
            continue;
        }
        if best.is_none_or(|(best_root, _)| root.as_os_str().len() > best_root.as_os_str().len()) {
            best = Some((root, prefix));
        }
    }
    if let Some((root, prefix)) = best {
        if let Ok(relative) = dir.strip_prefix(root) {
            let relative = relative.to_string_lossy().replace('\\', "/");
            if relative.is_empty() {
                return prefix.clone();
            }
            return format!("{prefix}/{relative}");
        }
    }
    dir.to_string_lossy().into_owned()
}

fn scan_skill_dirs(dirs: &[PathBuf]) -> Vec<Skill> {
    let mut skills: Vec<Skill> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for root in dirs {
        if !root.is_dir() {
            continue;
        }
        let mut found: Vec<Skill> = Vec::new();
        for entry in WalkDir::new(root)
            .follow_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                entry.path() == root
                    || (!matches!(
                        entry.file_name().to_str(),
                        Some("references" | "scripts" | "assets" | "node_modules" | ".git")
                    ) && !entry.file_name().to_string_lossy().starts_with('.'))
            })
        {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() || entry.file_name() != "SKILL.md" {
                continue;
            }
            let Some(parent) = entry.path().parent() else {
                continue;
            };
            let Ok(relative) = parent.strip_prefix(root) else {
                continue;
            };
            if relative.as_os_str().is_empty() {
                continue;
            }
            let id = relative.to_string_lossy().replace('\\', "/");
            if id.is_empty() || id.contains("..") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Ok(mut skill) = parse_skill_markdown(&content, Some(&id), parent, true) {
                let ref_id = if skill.name.is_empty() {
                    id.clone()
                } else {
                    skill.name.clone()
                };
                skill.body = normalize_skill_body_refs(&skill.body, &ref_id);
                skill.id = id;
                found.push(skill);
            }
        }
        for mut skill in found {
            if skill.dir.is_empty() {
                skill.dir = join_skill_id(root, &skill.id)
                    .to_string_lossy()
                    .into_owned();
            }
            if let Some(index) = positions.get(&skill.id).copied() {
                skills[index] = skill;
            } else {
                positions.insert(skill.id.clone(), skills.len());
                skills.push(skill);
            }
        }
    }
    skills
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawSkillFrontmatter {
    name: String,
    description: String,
    license: String,
    compatibility: String,
    #[serde(rename = "allowed-tools")]
    allowed_tools: String,
    source: String,
    #[serde(rename = "marketSource", alias = "market_source")]
    market_source: String,
    metadata: Option<serde_yaml::Value>,
}

fn serialize_null_if_empty<S>(values: &Vec<String>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if values.is_empty() {
        serializer.serialize_none()
    } else {
        values.serialize(serializer)
    }
}

fn deserialize_null_default<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<Vec<String>>::deserialize(deserializer).map(Option::unwrap_or_default)
}

fn parse_skill_markdown(
    content: &str,
    id: Option<&str>,
    dir: &Path,
    require_name: bool,
) -> Result<Skill, SkillError> {
    let id = id.map(str::trim).filter(|id| !id.is_empty());
    let (frontmatter, body) = split_yaml_frontmatter(content, id.unwrap_or(""))?;
    let raw: RawSkillFrontmatter = serde_yaml::from_str(&frontmatter).map_err(|error| {
        SkillError::Invalid(format!(
            "skill {:?}: parse frontmatter: {error}",
            id.unwrap_or("")
        ))
    })?;
    if require_name && raw.name.trim().is_empty() {
        return Err(SkillError::Invalid(
            "invalid SKILL.md: name is required in frontmatter".into(),
        ));
    }
    let id = id
        .map(str::to_string)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            dir.file_name()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_string()
        });
    let name = if raw.name.is_empty() {
        id.clone()
    } else {
        raw.name.clone()
    };
    let source = if require_name {
        raw.source.trim().to_string()
    } else if raw.source.trim().is_empty() {
        "builtin".into()
    } else {
        raw.source.trim().to_string()
    };
    let mut metadata = coerce_metadata(raw.metadata).unwrap_or_default();
    let dir_string = dir.to_string_lossy().into_owned();
    metadata.insert("real_path".into(), dir_string.clone());
    Ok(Skill {
        id,
        name,
        description: raw.description,
        license: raw.license,
        compatibility: raw.compatibility,
        metadata: Some(metadata),
        allowed_tools: raw.allowed_tools,
        keywords: Vec::new(),
        tool_ids: Vec::new(),
        system_hint: String::new(),
        body,
        source_path: dir_string.clone(),
        dir: dir_string,
        project_id: String::new(),
        source: source.clone(),
        builtin: source == "builtin",
        market_source: raw.market_source,
    })
}

fn split_yaml_frontmatter(content: &str, id: &str) -> Result<(String, String), SkillError> {
    let content = content.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = content.split('\n').collect();
    if lines.is_empty() || lines[0].trim() != "---" {
        return Err(SkillError::Invalid(format!(
            "skill {id:?}: missing YAML frontmatter"
        )));
    }
    let mut frontmatter = Vec::new();
    for line in lines.iter().skip(1) {
        if line.trim() == "---" {
            let index = frontmatter.len() + 1;
            let body = lines[index + 1..].join("\n").trim().to_string();
            return Ok((frontmatter.join("\n"), body));
        }
        frontmatter.push(*line);
    }
    Err(SkillError::Invalid(format!(
        "skill {id:?}: unclosed YAML frontmatter"
    )))
}

fn coerce_metadata(raw: Option<serde_yaml::Value>) -> Option<BTreeMap<String, String>> {
    let raw = raw?;
    match raw {
        serde_yaml::Value::Null => None,
        serde_yaml::Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(serde_json::Value::Object(map)) =
                serde_json::from_str::<serde_json::Value>(trimmed)
            {
                let mut out = BTreeMap::new();
                for (key, value) in map {
                    match value {
                        serde_json::Value::String(text) => {
                            out.insert(key, text);
                        }
                        serde_json::Value::Null => {}
                        other => {
                            out.insert(key, other.to_string());
                        }
                    }
                }
                return (!out.is_empty()).then_some(out);
            }
            let mut out = BTreeMap::new();
            out.insert("value".into(), trimmed.to_string());
            Some(out)
        }
        serde_yaml::Value::Mapping(map) => {
            let mut out = BTreeMap::new();
            for (key, value) in map {
                let key = match key {
                    serde_yaml::Value::String(text) => text,
                    other => serde_yaml::to_string(&other)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                };
                match value {
                    serde_yaml::Value::String(text) => {
                        out.insert(key, text);
                    }
                    serde_yaml::Value::Null => {}
                    other => {
                        let serialized = serde_json::to_string(&other)
                            .or_else(|_| {
                                serde_yaml::to_string(&other).map(|text| text.trim().to_string())
                            })
                            .unwrap_or_default();
                        out.insert(key, serialized);
                    }
                }
            }
            (!out.is_empty()).then_some(out)
        }
        other => {
            let mut out = BTreeMap::new();
            out.insert(
                "value".into(),
                serde_yaml::to_string(&other)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            );
            Some(out)
        }
    }
}

fn write_skill_file(dir: &Path, skill: &Skill) -> Result<(), SkillError> {
    let mut body = String::from("---\n");
    body.push_str(&format!(
        "name: {}\n",
        if skill.name.is_empty() {
            &skill.id
        } else {
            &skill.name
        }
    ));
    if !skill.description.is_empty() {
        body.push_str(&format!("description: {}\n", skill.description));
    }
    if !skill.source.is_empty() {
        body.push_str(&format!("source: {}\n", skill.source));
    }
    if !skill.license.is_empty() {
        body.push_str(&format!("license: {}\n", skill.license));
    }
    if !skill.compatibility.is_empty() {
        body.push_str(&format!("compatibility: {}\n", skill.compatibility));
    }
    if let Some(metadata) = &skill.metadata {
        if metadata
            .iter()
            .any(|(key, value)| key != "real_path" && !value.is_empty())
        {
            body.push_str("metadata:\n");
            for (key, value) in metadata {
                if key == "real_path" || value.is_empty() {
                    continue;
                }
                body.push_str(&format!("  {key}: {value}\n"));
            }
        }
    }
    if !skill.allowed_tools.is_empty() {
        body.push_str(&format!("allowed-tools: {}\n", skill.allowed_tools));
    }
    if !skill.market_source.is_empty() {
        body.push_str(&format!("marketSource: {}\n", skill.market_source));
    }
    body.push_str("---\n");
    if !skill.body.is_empty() {
        body.push('\n');
        body.push_str(&skill.body);
    }
    std::fs::write(dir.join("SKILL.md"), body)?;
    Ok(())
}

pub fn normalize_skill_resource_path(path: &str) -> Result<String, SkillError> {
    let mut path = path.trim().trim_start_matches('/').replace('\\', "/");
    if path.is_empty() {
        return Err(SkillError::Invalid("path required".into()));
    }
    if path.contains("..") {
        return Err(SkillError::Invalid(
            "invalid path: must not contain \"..\"".into(),
        ));
    }
    let valid = ["scripts/", "references/", "assets/"]
        .iter()
        .any(|prefix| path.starts_with(prefix));
    if !valid {
        return Err(SkillError::Invalid(format!(
            "invalid resource path {path:?}: must be under scripts/, references/, or assets/"
        )));
    }
    if path.ends_with('/') {
        return Err(SkillError::Invalid(
            "invalid path: must be a file, not a directory".into(),
        ));
    }
    path = path.trim_start_matches('/').to_string();
    Ok(path)
}

fn read_skill_files(skill_dir: &Path, skill_id: &str) -> Result<Vec<SkillFile>, SkillError> {
    let mut files = Vec::new();
    for sub in ["scripts", "references", "assets"] {
        let sub_dir = skill_dir.join(sub);
        if !sub_dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&sub_dir).follow_links(false) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(skill_dir) else {
                continue;
            };
            let relative = relative.to_string_lossy().replace('\\', "/");
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            files.push(SkillFile {
                id: format!("{skill_id}:{relative}"),
                skill_id: skill_id.to_string(),
                path: relative,
                content: None,
                size: bytes.len() as i64,
            });
        }
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

fn import_skill_dir(dir_path: &Path) -> Result<SkillImport, SkillError> {
    let skill_md = dir_path.join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md).map_err(|error| {
        let reason = match error.kind() {
            std::io::ErrorKind::NotFound => "no such file or directory".to_string(),
            std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
            std::io::ErrorKind::IsADirectory => "is a directory".to_string(),
            std::io::ErrorKind::NotADirectory => "not a directory".to_string(),
            _ => error.to_string(),
        };
        SkillError::Invalid(format!("open {}: {reason}", skill_md.display()))
    })?;
    let mut skill = parse_skill_markdown(&content, None, dir_path, true)?;
    if skill.name.trim().is_empty() {
        return Err(SkillError::Invalid(
            "invalid SKILL.md: missing or empty name in frontmatter".into(),
        ));
    }
    skill.id = skill.name.clone();
    skill.source_path = dir_path.to_string_lossy().into_owned();
    skill.dir = dir_path.to_string_lossy().into_owned();
    skill.body = normalize_skill_body_refs(&skill.body, &skill.id);
    if let Some(metadata) = skill.metadata.as_mut() {
        metadata.insert("real_path".into(), skill.dir.clone());
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(dir_path).follow_links(false) {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(dir_path) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let base = relative.rsplit('/').next().unwrap_or(&relative);
        if matches!(relative.as_str(), "SKILL.md" | "skill.md" | "skills.md")
            || base.starts_with('.')
            || base == "_meta.json"
            || base == ".DS_Store"
            || relative.contains("/.git/")
            || relative.starts_with(".git/")
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        files.push(SkillFile {
            id: format!("{}:{relative}", skill.id),
            skill_id: skill.id.clone(),
            path: relative,
            content: None,
            size: bytes.len() as i64,
        });
        // Re-read bytes only when the caller needs to persist content; import handler
        // persists directly from source directory to avoid base64 round-trip.
    }
    Ok(SkillImport { skill, files })
}

fn to_skill_md(skill: &Skill) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("name: {}\n", skill.name));
    out.push_str(&format!("description: {}\n", skill.description));
    if !skill.license.is_empty() {
        out.push_str(&format!("license: {}\n", skill.license));
    }
    if !skill.compatibility.is_empty() {
        out.push_str(&format!("compatibility: {}\n", skill.compatibility));
    }
    if let Some(metadata) = &skill.metadata {
        if !metadata.is_empty() {
            out.push_str("metadata:\n");
            for (key, value) in metadata {
                if key == "real_path" {
                    continue;
                }
                out.push_str(&format!("  {key}: {value}\n"));
            }
        }
    }
    if !skill.allowed_tools.is_empty() {
        out.push_str(&format!("allowed-tools: {}\n", skill.allowed_tools));
    }
    out.push_str("---\n");
    if !skill.body.is_empty() {
        out.push('\n');
        out.push_str(&skill.body);
        out.push('\n');
    }
    out
}

pub(crate) fn normalize_skill_body_refs_after_id_change(
    body: &str,
    skill_id: &str,
    previous_id: &str,
) -> String {
    if body.is_empty() || skill_id.is_empty() {
        return body.to_string();
    }
    if previous_id.is_empty() || previous_id == skill_id {
        return normalize_skill_body_refs(body, skill_id);
    }
    let backtick = Regex::new(r"`([^`]+)`").unwrap();
    let link = Regex::new(r"\(([^)\s]+)\)").unwrap();
    let with_backticks = backtick.replace_all(body, |captures: &regex::Captures| {
        let inner = &captures[1];
        match rewrite_skill_ref_after_id_change(inner, skill_id, previous_id) {
            Some(next) => format!("`{next}`"),
            None => captures[0].to_string(),
        }
    });
    link.replace_all(&with_backticks, |captures: &regex::Captures| {
        let inner = &captures[1];
        match rewrite_skill_ref_after_id_change(inner, skill_id, previous_id) {
            Some(next) => format!("({next})"),
            None => captures[0].to_string(),
        }
    })
    .into_owned()
}

fn rewrite_skill_ref_after_id_change(
    raw: &str,
    skill_id: &str,
    previous_id: &str,
) -> Option<String> {
    let mut path = raw.trim();
    if path.is_empty() || path.contains("://") || path.starts_with('/') {
        return None;
    }
    path = path.strip_prefix("./").unwrap_or(path);
    if previous_id != skill_id {
        if let Some(rest) = path.strip_prefix(&format!("{previous_id}/")) {
            if is_bare_skill_resource_path(rest) {
                return Some(format!("{skill_id}/{rest}"));
            }
        }
    }
    if path.starts_with(&format!("{skill_id}/")) {
        return None;
    }
    if is_bare_skill_resource_path(path) {
        return Some(format!("{skill_id}/{path}"));
    }
    None
}

fn is_bare_skill_resource_path(path: &str) -> bool {
    for prefix in ["scripts/", "references/", "assets/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            if !rest.is_empty() && rest != "." {
                return true;
            }
        }
    }
    false
}

fn normalize_skill_body_refs(body: &str, skill_id: &str) -> String {
    if body.is_empty() || skill_id.is_empty() {
        return body.to_string();
    }
    let backtick = Regex::new(r"`([^`]+)`").unwrap();
    let link = Regex::new(r"\(([^)\s]+)\)").unwrap();
    let with_backticks = backtick.replace_all(body, |captures: &regex::Captures| {
        let inner = &captures[1];
        match rewrite_skill_ref(inner, skill_id) {
            Some(next) => format!("`{next}`"),
            None => captures[0].to_string(),
        }
    });
    link.replace_all(&with_backticks, |captures: &regex::Captures| {
        let inner = &captures[1];
        match rewrite_skill_ref(inner, skill_id) {
            Some(next) => format!("({next})"),
            None => captures[0].to_string(),
        }
    })
    .into_owned()
}

fn rewrite_skill_ref(raw: &str, skill_id: &str) -> Option<String> {
    let mut path = raw.trim();
    if path.is_empty() || path.contains("://") || path.starts_with('/') {
        return None;
    }
    path = path.strip_prefix("./").unwrap_or(path);
    if path.starts_with(&format!("{skill_id}/")) {
        return None;
    }
    let bare = ["scripts/", "references/", "assets/"].iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest != ".")
    });
    bare.then(|| format!("{skill_id}/{path}"))
}

// ---------------------------------------------------------------------------
// REST handlers
// ---------------------------------------------------------------------------

fn api_error(error: SkillError) -> crate::ApiError {
    crate::ApiError::internal(error.to_string())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ListSkillsQuery {
    project_id: String,
}

pub(crate) async fn list_skills(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    crate::json::FirstValueQuery(query): crate::json::FirstValueQuery<ListSkillsQuery>,
) -> Result<crate::json::Json<Vec<Skill>>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    let mut project_dir = None;
    if !query.project_id.is_empty() {
        if let Ok(projects) = crate::project_manager(&state) {
            if let Ok(project) = projects.get(&query.project_id) {
                if !project.directory.is_empty() {
                    project_dir = Some(PathBuf::from(project.directory));
                }
            }
        }
    }
    let project_roots = project_dir
        .as_ref()
        .map(|project| {
            vec![
                project.join(".agents/skills"),
                project.join(".danmo-work/skills"),
            ]
        })
        .unwrap_or_default();
    let mut skills = if let Some(project) = project_dir.as_deref() {
        manager.scan(Some(project))
    } else {
        manager.list()
    };
    for skill in &mut skills {
        if !project_roots.is_empty()
            && project_roots
                .iter()
                .any(|root| Path::new(&skill.dir).starts_with(root))
        {
            skill.project_id = query.project_id.clone();
        }
        skill.dir = manager.display_dir(Path::new(&skill.dir), project_dir.as_deref());
    }
    Ok(crate::json::Json(skills))
}

pub(crate) async fn get_skill(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Skill>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    let mut skill = manager.get(&id).map_err(|error| {
        crate::ApiError::new(axum::http::StatusCode::NOT_FOUND, error.to_string())
    })?;
    skill.dir = manager.display_dir(Path::new(&skill.dir), None);
    Ok(crate::json::Json(skill))
}

pub(crate) async fn create_skill(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    crate::json::Json(mut skill): crate::json::Json<Skill>,
) -> Result<(axum::http::StatusCode, crate::json::Json<Skill>), crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    if skill.id.is_empty() {
        if skill.name.is_empty() {
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                "id or name required".into(),
            ));
        }
        skill.id = skill.name.clone();
    }
    manager.upsert(skill.clone()).map_err(api_error)?;
    let mut out = manager.get(&skill.id).unwrap_or(skill);
    out.dir = manager.display_dir(Path::new(&out.dir), None);
    Ok((axum::http::StatusCode::CREATED, crate::json::Json(out)))
}

pub(crate) async fn update_skill(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    crate::json::Json(mut skill): crate::json::Json<Skill>,
) -> Result<crate::json::Json<Skill>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    skill.id = id.clone();
    manager.upsert(skill.clone()).map_err(api_error)?;
    let mut out = manager.get(&id).unwrap_or(skill);
    out.dir = manager.display_dir(Path::new(&out.dir), None);
    Ok(crate::json::Json(out))
}

pub(crate) async fn delete_skill(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Value>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    match manager.delete(&id) {
        Ok(()) => {}
        Err(SkillError::Builtin(message)) => {
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                message,
            ))
        }
        Err(error) => return Err(api_error(error)),
    }
    manager.delete_files(&id).map_err(api_error)?;
    Ok(crate::json::Json(json!({"status": "ok"})))
}

pub(crate) async fn reset_skill(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Skill>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    let mut skill = manager.reset_from_template(&id).map_err(api_error)?;
    skill.dir = manager.display_dir(Path::new(&skill.dir), None);
    Ok(crate::json::Json(skill))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ImportRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    path: String,
}
pub(crate) async fn import_skill(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    crate::json::Json(request): crate::json::Json<ImportRequest>,
) -> Result<(axum::http::StatusCode, crate::json::Json<Value>), crate::ApiError> {
    if request.path.trim().is_empty() {
        return Err(crate::ApiError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "path required".into(),
        ));
    }
    let manager = crate::skill_manager(&state)?;
    let imported = manager.import(&request.path).map_err(|error| {
        crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
    })?;
    manager.upsert(imported.skill.clone()).map_err(api_error)?;
    let _ = manager.delete_files(&imported.skill.id);
    for file in &imported.files {
        let source = Path::new(&request.path).join(&file.path);
        let Ok(bytes) = std::fs::read(&source) else {
            continue;
        };
        let target_dir = manager.data_dir().join("skills").join(&imported.skill.id);
        let target = target_dir.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| api_error(error.into()))?;
        }
        std::fs::write(target, bytes).map_err(|error| api_error(error.into()))?;
    }
    let mut skill = manager
        .get(&imported.skill.id)
        .unwrap_or(imported.skill.clone());
    skill.source_path = request.path;
    skill.dir = manager.display_dir(Path::new(&skill.dir), None);
    Ok((
        axum::http::StatusCode::CREATED,
        crate::json::Json(json!({"skill": skill, "fileCount": imported.files.len()})),
    ))
}

pub(crate) async fn export_skill(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<axum::response::Response, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    let skill = manager.get(&id).map_err(|_| {
        crate::ApiError::new(axum::http::StatusCode::NOT_FOUND, "skill not found".into())
    })?;
    use axum::response::IntoResponse;
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            "text/markdown; charset=utf-8",
        )],
        manager.to_skill_md(&skill),
    )
        .into_response())
}

pub(crate) async fn list_skill_files(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Vec<SkillFile>>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    manager.files(&id).map(crate::json::Json).map_err(api_error)
}

async fn get_skill_file_impl(
    state: crate::AppState,
    id: &str,
    path: &str,
) -> Result<axum::response::Response, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    let path = path.trim_start_matches('/');
    let (normalized, bytes) = manager.file_bytes(id, path).map_err(|error| {
        crate::ApiError::new(axum::http::StatusCode::NOT_FOUND, error.to_string())
    })?;
    use axum::response::IntoResponse;
    if is_text_file(&normalized) {
        Ok((
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; charset=utf-8",
            )],
            String::from_utf8_lossy(&bytes).into_owned(),
        )
            .into_response())
    } else {
        Ok((
            [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
            bytes,
        )
            .into_response())
    }
}

pub(crate) async fn get_skill_file(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path((id, path)): axum::extract::Path<(String, String)>,
) -> Result<axum::response::Response, crate::ApiError> {
    get_skill_file_impl(state, &id, &path).await
}

pub(crate) async fn get_skill_file_empty(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<axum::response::Response, crate::ApiError> {
    get_skill_file_impl(state, &id, "").await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct UpsertFileRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    content: String,
}
async fn upsert_skill_file_impl(
    state: crate::AppState,
    id: &str,
    path: &str,
    body: Result<crate::json::Json<UpsertFileRequest>, crate::ApiError>,
) -> Result<crate::json::Json<SkillFile>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    if manager.get(id).is_err() {
        return Err(crate::ApiError::new(
            axum::http::StatusCode::NOT_FOUND,
            "skill not found".into(),
        ));
    }
    let path = crate::skill_library::normalize_skill_resource_path(path.trim_start_matches('/'))
        .map_err(|error| {
            crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
        })?;
    let request = match body {
        Ok(crate::json::Json(request)) => request,
        Err(error) => return Err(error),
    };
    manager
        .upsert_file_content(id, &path, &request.content)
        .map(crate::json::Json)
        .map_err(|error| {
            crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
        })
}

pub(crate) async fn upsert_skill_file(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path((id, path)): axum::extract::Path<(String, String)>,
    body: Result<crate::json::Json<UpsertFileRequest>, crate::ApiError>,
) -> Result<crate::json::Json<SkillFile>, crate::ApiError> {
    upsert_skill_file_impl(state, &id, &path, body).await
}

pub(crate) async fn upsert_skill_file_empty(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    body: Result<crate::json::Json<UpsertFileRequest>, crate::ApiError>,
) -> Result<crate::json::Json<SkillFile>, crate::ApiError> {
    upsert_skill_file_impl(state, &id, "", body).await
}

async fn delete_skill_file_impl(
    state: crate::AppState,
    id: &str,
    path: &str,
) -> Result<crate::json::Json<Value>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    if manager.get(id).is_err() {
        return Err(crate::ApiError::new(
            axum::http::StatusCode::NOT_FOUND,
            "skill not found".into(),
        ));
    }
    let path = path.trim_start_matches('/');
    manager.delete_file(id, path).map_err(|error| {
        crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
    })?;
    Ok(crate::json::Json(json!({"status": "ok"})))
}

pub(crate) async fn delete_skill_file(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path((id, path)): axum::extract::Path<(String, String)>,
) -> Result<crate::json::Json<Value>, crate::ApiError> {
    delete_skill_file_impl(state, &id, &path).await
}

pub(crate) async fn delete_skill_file_empty(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Value>, crate::ApiError> {
    delete_skill_file_impl(state, &id, "").await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct AvailableSkillsQuery {
    #[serde(rename = "projectId")]
    project_id: String,
}
pub(crate) async fn list_agent_available_skills(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(agent_id): axum::extract::Path<String>,
    crate::json::FirstValueQuery(query): crate::json::FirstValueQuery<AvailableSkillsQuery>,
) -> Result<crate::json::Json<Vec<AvailableSkill>>, crate::ApiError> {
    let manager = crate::skill_manager(&state)?;
    let agents = crate::agent_manager(&state)?;
    let projects = crate::project_manager(&state)?;
    let agent = agents.get(&agent_id).map_err(|_| {
        crate::ApiError::new(axum::http::StatusCode::NOT_FOUND, "agent not found".into())
    })?;
    let project_dir = if query.project_id.is_empty() {
        None
    } else {
        Some(projects.resolve_work_dir(&query.project_id))
    };
    Ok(crate::json::Json(
        manager.list_available_for_agent(&agent, project_dir.as_deref()),
    ))
}

fn is_text_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    [
        ".md", ".txt", ".yaml", ".yml", ".json", ".toml", ".py", ".sh", ".js", ".ts", ".go", ".rs",
        ".html", ".css", ".xml", ".csv", ".ini", ".cfg",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::ProductAgent;

    fn write_skill(root: &Path, id: &str, description: &str, body: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(dir.join("references")).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {id}\ndescription: {description}\nsource: user\n---\n{body}\n"),
        )
        .unwrap();
        std::fs::write(dir.join("references/note.md"), "note").unwrap();
    }

    #[test]
    fn manager_crud_files_export_and_builtin_protection() {
        let temp = tempfile::tempdir().unwrap();
        let manager = SkillManager::new(temp.path().join("data"));
        let created = manager
            .upsert(Skill {
                id: "custom".into(),
                name: "Custom Skill".into(),
                description: "Custom desc".into(),
                body: "Use `references/guide.md` when needed.".into(),
                license: "MIT".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(created.source, "user");
        let got = manager.get("custom").unwrap();
        assert_eq!(got.name, "Custom Skill");
        assert!(got.metadata.as_ref().unwrap().contains_key("real_path"));
        let shown = manager.display_dir(Path::new(&got.dir), None);
        assert!(shown.starts_with("{danmo_work_home}/skills/custom"));
        let file = manager
            .upsert_file_content("custom", "references/guide.md", "guide body")
            .unwrap();
        assert_eq!(file.size, 10);
        let files = manager.files("custom").unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].content.is_none());
        let (_, bytes) = manager
            .file_bytes("custom", "/references/guide.md")
            .unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "guide body");
        let exported = manager.to_skill_md(&got);
        assert!(exported.contains("name: Custom Skill"));
        assert!(exported.contains("references/guide.md"));
        assert!(!exported.contains("real_path"));
        assert!(normalize_skill_resource_path("../x").is_err());
        assert!(normalize_skill_resource_path("references/").is_err());
        manager
            .delete_file("custom", "references/guide.md")
            .unwrap();
        manager.delete("custom").unwrap();
        assert!(manager.get("custom").is_err());
        // Builtin source protection
        let data = temp.path().join("data");
        let home = data.join("skills");
        std::fs::create_dir_all(home.join("builtin-skill")).unwrap();
        std::fs::write(
            home.join("builtin-skill/SKILL.md"),
            "---\nname: builtin-skill\ndescription: Builtin\nsource: builtin\n---\nBody",
        )
        .unwrap();
        assert!(matches!(
            manager.upsert(Skill {
                id: "builtin-skill".into(),
                ..Default::default()
            }),
            Err(SkillError::Builtin(_))
        ));
        assert!(matches!(
            manager.delete("builtin-skill"),
            Err(SkillError::Builtin(_))
        ));
        assert!(manager
            .reset_from_template("builtin-skill")
            .unwrap_err()
            .to_string()
            .contains("ResetFromTemplate is no longer supported"));
    }

    #[tokio::test]
    async fn skills_rest_crud_files_import_export_and_available_skills_contract() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let manager = SkillManager::new(&data);
        let agents = crate::agents::AgentManager::new(&root);
        let store = std::sync::Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let projects = crate::project::ProjectManager::new(store, data.clone());
        let catalog = std::sync::Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                temp.path().join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = std::sync::Arc::new(crate::model_settings::ModelSettingsManager::new(
            std::sync::Arc::new(
                crate::model_settings::FileModelSettingsStore::new(temp.path().join("settings"))
                    .unwrap(),
            ),
            catalog.clone(),
        ));
        let state = crate::AppState::local(catalog, settings)
            .with_skills(manager.clone())
            .with_agent_manager(agents.clone())
            .with_project_manager(projects);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, state.router()).await;
        });
        let client = reqwest::Client::new();
        let skills_url = format!("http://{address}/api/v1/skills");
        let created = client
            .post(&skills_url)
            .json(&json!({
                "name": "custom",
                "description": "Custom skill",
                "body": "Read `references/a.md`."
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), reqwest::StatusCode::CREATED);
        let created = created.json::<Skill>().await.unwrap();
        assert_eq!(created.id, "custom");
        assert_eq!(created.source, "user");
        assert_eq!(created.dir, "{danmo_work_home}/skills/custom");
        let listed = client
            .get(&skills_url)
            .send()
            .await
            .unwrap()
            .json::<Vec<Skill>>()
            .await
            .unwrap();
        assert!(listed.iter().any(|skill| skill.id == "custom"));
        let updated = client
            .put(format!("{skills_url}/custom"))
            .json(&json!({
                "name": "custom",
                "description": "Updated",
                "body": "Updated body"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(updated.status(), reqwest::StatusCode::OK);
        assert_eq!(
            updated.json::<Skill>().await.unwrap().description,
            "Updated"
        );
        let imported_source = temp.path().join("imported-demo");
        std::fs::create_dir_all(imported_source.join("references")).unwrap();
        std::fs::write(
            imported_source.join("SKILL.md"),
            "---\nname: imported-demo\ndescription: Imported\n---\nUse `references/guide.md`.\n",
        )
        .unwrap();
        std::fs::write(imported_source.join("references/guide.md"), "guide").unwrap();
        let imported = client
            .post(format!("{skills_url}/import"))
            .json(&json!({"path": imported_source.to_string_lossy()}))
            .send()
            .await
            .unwrap();
        assert_eq!(imported.status(), reqwest::StatusCode::CREATED);
        let imported = imported.json::<Value>().await.unwrap();
        assert_eq!(imported["fileCount"], 1);
        assert_eq!(imported["skill"]["id"], "imported-demo");
        assert!(imported["skill"]["body"]
            .as_str()
            .unwrap()
            .contains("imported-demo/references/guide.md"));
        let files_url = format!("{skills_url}/imported-demo/files");
        let files = client
            .get(&files_url)
            .send()
            .await
            .unwrap()
            .json::<Vec<SkillFile>>()
            .await
            .unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].content.is_none());
        let put_file = client
            .put(format!("{files_url}/references/b.md"))
            .json(&json!({"content": "hello"}))
            .send()
            .await
            .unwrap();
        assert_eq!(put_file.status(), reqwest::StatusCode::OK);
        assert_eq!(put_file.json::<SkillFile>().await.unwrap().size, 5);
        let file_text = client
            .get(format!("{files_url}/references/b.md"))
            .send()
            .await
            .unwrap();
        assert_eq!(file_text.text().await.unwrap(), "hello");
        let exported = client
            .get(format!("{skills_url}/imported-demo/export"))
            .send()
            .await
            .unwrap();
        assert_eq!(exported.status(), reqwest::StatusCode::OK);
        assert!(exported
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/markdown"));
        assert!(exported
            .text()
            .await
            .unwrap()
            .contains("name: imported-demo"));
        let reset = client
            .post(format!("{skills_url}/imported-demo/reset"))
            .send()
            .await
            .unwrap();
        assert_eq!(reset.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(reset
            .text()
            .await
            .unwrap()
            .contains("ResetFromTemplate is no longer supported"));
        let delete_file = client
            .delete(format!("{files_url}/references/b.md"))
            .send()
            .await
            .unwrap();
        assert_eq!(delete_file.status(), reqwest::StatusCode::OK);
        assert_eq!(
            client
                .get(format!("{files_url}/references/b.md"))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::NOT_FOUND
        );
        // Available skills: primary gets bound + orphan, subagent only bound.
        let agents_dir = root.join("agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("main.md"),
            "---\nid: main\nname: Main\nmode: primary\nskills: [custom]\n---\nMain",
        )
        .unwrap();
        std::fs::write(
            agents_dir.join("worker.md"),
            "---\nid: worker\nname: Worker\nmode: subagent\nskills: [custom]\n---\nWorker",
        )
        .unwrap();
        let available = client
            .get(format!(
                "http://{address}/api/v1/agents/main/available-skills"
            ))
            .send()
            .await
            .unwrap()
            .json::<Vec<Value>>()
            .await
            .unwrap();
        let custom = available
            .iter()
            .find(|item| item["id"] == "custom")
            .expect("bound custom skill");
        assert_eq!(custom["source"], "bound");
        assert!(custom["body"].as_str().unwrap_or_default().is_empty());
        assert!(available
            .iter()
            .any(|item| item["id"] == "imported-demo" && item["source"] == "orphan"));
        let subagent = client
            .get(format!(
                "http://{address}/api/v1/agents/worker/available-skills"
            ))
            .send()
            .await
            .unwrap()
            .json::<Vec<Value>>()
            .await
            .unwrap();
        assert_eq!(subagent.len(), 1);
        assert_eq!(subagent[0]["id"], "custom");
        assert_eq!(subagent[0]["source"], "bound");
        // Builtin skill deletion is rejected with 400.
        let builtin_dir = data.join("skills/builtin-skill");
        std::fs::create_dir_all(&builtin_dir).unwrap();
        std::fs::write(
            builtin_dir.join("SKILL.md"),
            "---\nname: builtin-skill\ndescription: Builtin\nsource: builtin\n---\nBody",
        )
        .unwrap();
        let delete_builtin = client
            .delete(format!("{skills_url}/builtin-skill"))
            .send()
            .await
            .unwrap();
        assert_eq!(delete_builtin.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(delete_builtin
            .text()
            .await
            .unwrap()
            .contains("cannot delete builtin skill"));
        let deleted = client
            .delete(format!("{skills_url}/custom"))
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status(), reqwest::StatusCode::OK);
        assert_eq!(
            client
                .get(format!("{skills_url}/custom"))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn import_normalizes_body_refs_and_available_skills_split_bound_orphan() {
        let temp = tempfile::tempdir().unwrap();
        let manager = SkillManager::new(temp.path().join("data"));
        let source_dir = temp.path().join("imported-demo");
        std::fs::create_dir_all(source_dir.join("scripts")).unwrap();
        std::fs::write(
            source_dir.join("SKILL.md"),
            "---\nname: imported-demo\ndescription: Imported\n---\nRun `scripts/run.sh` and see (references/a.md).\n",
        )
        .unwrap();
        std::fs::write(source_dir.join("scripts/run.sh"), "echo hi").unwrap();
        let imported = manager.import(source_dir.to_str().unwrap()).unwrap();
        assert_eq!(imported.skill.id, "imported-demo");
        assert!(imported.skill.body.contains("imported-demo/scripts/run.sh"));
        assert!(imported
            .skill
            .body
            .contains("(imported-demo/references/a.md)"));
        assert_eq!(imported.files.len(), 1);
        assert_eq!(imported.files[0].path, "scripts/run.sh");
        let global = temp.path().join("data/skills");
        write_skill(&global, "bound-skill", "bound", "bound body");
        write_skill(&global, "orphan-skill", "orphan", "orphan body");
        let primary = ProductAgent {
            id: "main".into(),
            mode: "primary".into(),
            skill_ids: Some(vec!["bound-skill".into()]),
            ..Default::default()
        };
        let available = manager.list_available_for_agent(&primary, None);
        assert_eq!(available.len(), 2);
        let bound = available
            .iter()
            .find(|item| item.skill.id == "bound-skill")
            .unwrap();
        assert_eq!(bound.source, "bound");
        assert!(bound.skill.body.is_empty());
        let orphan = available
            .iter()
            .find(|item| item.skill.id == "orphan-skill")
            .unwrap();
        assert_eq!(orphan.source, "orphan");
        let subagent = ProductAgent {
            id: "worker".into(),
            mode: "subagent".into(),
            skill_ids: Some(vec!["bound-skill".into()]),
            ..Default::default()
        };
        let available = manager.list_available_for_agent(&subagent, None);
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].skill.id, "bound-skill");
    }
}
