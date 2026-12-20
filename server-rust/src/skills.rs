use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::RwLock,
};

use agent_core::{
    RunResolveContext, SkillDescriptor, SkillReadRequest, SkillResource, SkillSnapshot,
    SkillToolBinding,
};
use async_trait::async_trait;
use danmo_agent::{AgentError, SkillProvider};
use serde::Deserialize;
use walkdir::WalkDir;

pub struct WorkSkillProvider {
    data_dir: PathBuf,
    home_dirs: RwLock<Option<Vec<PathBuf>>>,
    plugin_dirs: RwLock<Vec<PathBuf>>,
    project_dirs: RwLock<BTreeMap<String, PathBuf>>,
    tool_bindings: RwLock<BTreeMap<String, Vec<SkillToolBinding>>>,
}
impl WorkSkillProvider {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            home_dirs: RwLock::new(None),
            plugin_dirs: RwLock::new(vec![]),
            project_dirs: RwLock::new(BTreeMap::new()),
            tool_bindings: RwLock::new(BTreeMap::new()),
        }
    }
    pub fn set_home_dirs(&self, dirs: Vec<PathBuf>) {
        *self.home_dirs.write().expect("home skill dirs lock") = Some(dirs);
    }
    pub fn register_plugin_dir(&self, dir: impl Into<PathBuf>) {
        self.plugin_dirs
            .write()
            .expect("plugin skill dirs lock")
            .push(dir.into());
    }
    pub fn register_project_dir(&self, project_id: impl Into<String>, dir: impl Into<PathBuf>) {
        self.project_dirs
            .write()
            .expect("project skill dirs lock")
            .insert(project_id.into(), dir.into());
    }
    pub fn register_tool_binding(&self, skill_id: &str, binding: SkillToolBinding) {
        self.tool_bindings
            .write()
            .expect("skill tool bindings lock")
            .entry(skill_id.into())
            .or_default()
            .push(binding);
    }

    fn scan_roots(&self, project_id: &str) -> Vec<PathBuf> {
        let mut roots = self.home_roots();
        roots.extend(self.plugin_roots());
        if let Some(project) = self
            .project_dirs
            .read()
            .expect("project dirs lock")
            .get(project_id)
        {
            roots.extend(project_roots(project));
        }
        dedup(roots)
    }
    fn logical_path(&self, root: &Path, id: &str, project_id: &str) -> String {
        if root == self.data_dir.join("skills") {
            return format!("{{danmo_work_home}}/skills/{id}");
        }
        if let Some(home) = std::env::var_os("HOME") {
            if root == PathBuf::from(home).join(".agents/skills") {
                return format!("{{agents_home}}/skills/{id}");
            }
        }
        if let Some(project) = self
            .project_dirs
            .read()
            .expect("project dirs lock")
            .get(project_id)
        {
            if root == project.join(".agents/skills") {
                return format!("{{project}}/.agents/skills/{id}");
            }
            if root == project.join(".danmo-work/skills") {
                return format!("{{project}}/.danmo-work/skills/{id}");
            }
        }
        if let Some(work_home) = self.data_dir.parent() {
            if let Ok(relative) = root.strip_prefix(work_home) {
                return format!(
                    "{{work_home}}/{}/{id}",
                    relative.to_string_lossy().replace('\\', "/")
                );
            }
        }
        root.join(id).to_string_lossy().into_owned()
    }
    fn home_roots(&self) -> Vec<PathBuf> {
        if let Some(dirs) = self
            .home_dirs
            .read()
            .expect("home skill dirs lock")
            .as_ref()
        {
            return dirs.clone();
        }
        let mut roots = vec![];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".agents/skills"));
        }
        if let Some(work_home) = self.data_dir.parent() {
            roots.push(work_home.join("skills"));
        }
        roots.push(self.data_dir.join("skills"));
        dedup(roots)
    }
    fn plugin_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.plugin_dirs.read().expect("plugin dirs lock").clone();
        if let Some(work_home) = self.data_dir.parent() {
            let plugins = work_home.join("plugins");
            if let Ok(entries) = std::fs::read_dir(plugins) {
                let mut automatic = entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .map(|entry| entry.path().join("skills"))
                    .filter(|path| path.is_dir())
                    .collect::<Vec<_>>();
                automatic.sort();
                roots.extend(automatic);
            }
        }
        dedup(roots)
    }

    fn read_skill(&self, request: &SkillReadRequest) -> Result<SkillResource, AgentError> {
        let original = request.path.replace('\\', "/");
        let project_id = &request.scope.project_id;
        let relative = original.trim_matches('/').to_string();
        if original.is_empty() || original.contains("..") {
            return Err(invalid(format!("skill {original:?} not found")));
        }
        if !Path::new(&original).is_absolute() && !original.contains('{') {
            let parts: Vec<&str> = relative.split('/').collect();
            let roots = self.scan_roots(project_id);
            for length in (1..=parts.len()).rev() {
                let id = parts[..length].join("/");
                let resource = parts[length..].join("/");
                for root in roots.iter().rev() {
                    let skill_dir = root.join(&id);
                    if !skill_dir.join("SKILL.md").is_file() {
                        continue;
                    }
                    return read_skill_resource(&skill_dir, &resource, &original);
                }
            }
        }
        let mut last_error: Option<AgentError> = None;
        for candidate in self.fallback_candidates(&original, project_id) {
            if !self.is_valid_skill_path(&candidate, project_id) {
                if last_error.is_none() {
                    last_error = Some(invalid("path not under a valid skill directory"));
                }
                continue;
            }
            match read_absolute_skill_path(&candidate, &original) {
                Ok(resource) => return Ok(resource),
                Err(error) => {
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| invalid("path not under a valid skill directory")))
    }
    fn fallback_candidates(&self, path: &str, project_id: &str) -> Vec<PathBuf> {
        let expanded = self.resolve_placeholders(path, project_id);
        let mut candidates = vec![expanded.clone()];
        if let Some(remapped) = self.remap_plugin_path(&expanded) {
            candidates.push(remapped);
        }
        if let Some(remapped) = self.remap_plugin_path(Path::new(path)) {
            candidates.push(remapped);
        }
        dedup(candidates)
    }
    fn resolve_placeholders(&self, path: &str, project_id: &str) -> PathBuf {
        let mut value = path.replace("{danmo_work_home}", &self.data_dir.to_string_lossy());
        if let Some(home) = std::env::var_os("HOME") {
            value = value.replace(
                "{agents_home}",
                &PathBuf::from(home).join(".agents").to_string_lossy(),
            );
        }
        if let Some(work_home) = self.data_dir.parent() {
            value = value.replace("{work_home}", &work_home.to_string_lossy());
        }
        if let Some(project) = self
            .project_dirs
            .read()
            .expect("project dirs lock")
            .get(project_id)
        {
            value = value.replace("{project}", &project.to_string_lossy());
        }
        PathBuf::from(value)
    }
    fn remap_plugin_path(&self, path: &Path) -> Option<PathBuf> {
        let value = path.to_string_lossy().replace('\\', "/");
        let relative = if let Some(index) = value.find("/plugins/") {
            &value[index + 1..]
        } else if value.starts_with("plugins/") {
            &value
        } else {
            return None;
        };
        let parts: Vec<&str> = relative.split('/').collect();
        if parts.len() < 4
            || parts[0] != "plugins"
            || parts[1].is_empty()
            || parts[2] != "skills"
            || parts[3].is_empty()
        {
            return None;
        }
        self.data_dir
            .parent()
            .map(|work_home| work_home.join(relative))
    }
    fn is_valid_skill_path(&self, path: &Path, project_id: &str) -> bool {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        let normalize = |value: &Path| {
            let mut out = PathBuf::new();
            for component in value.components() {
                use std::path::Component;
                match component {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        out.pop();
                    }
                    other => out.push(other.as_os_str()),
                }
            }
            out
        };
        let path = normalize(&path);
        let mut roots = vec![self.data_dir.join("skills")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".agents/skills"));
        }
        roots.extend(self.plugin_roots());
        if let Some(project) = self
            .project_dirs
            .read()
            .expect("project dirs lock")
            .get(project_id)
        {
            roots.extend(project_roots(project));
        }
        roots
            .into_iter()
            .map(|root| normalize(&root))
            .any(|root| path.starts_with(root))
    }
}

#[async_trait]
impl SkillProvider for WorkSkillProvider {
    async fn resolve(&self, context: &RunResolveContext) -> Result<SkillSnapshot, AgentError> {
        let bindings = self
            .tool_bindings
            .read()
            .expect("skill bindings lock")
            .clone();
        let mut scanned = vec![];
        for root in self.scan_roots(&context.project_id) {
            for mut item in scan_root(&root) {
                item.skill.path = self.logical_path(&root, &item.id, &context.project_id);
                if let Some(index) = scanned
                    .iter()
                    .position(|existing: &ScannedSkill| existing.id == item.id)
                {
                    scanned[index] = item;
                } else {
                    scanned.push(item);
                }
            }
        }
        if context.agent_mode == "subagent" {
            if context.skill_grants.is_empty() {
                scanned.clear();
            } else {
                let grants: BTreeSet<_> = context.skill_grants.iter().collect();
                scanned.retain(|item| grants.contains(&item.id));
            }
        }
        let mut skills = vec![];
        let mut tool_bindings = vec![];
        for item in scanned {
            let mut skill = item.skill;
            if let Some(skill_bindings) = bindings.get(&item.id) {
                skill.tool_ids = skill_bindings
                    .iter()
                    .map(|binding| binding.tool_id.clone())
                    .collect();
                tool_bindings.extend(skill_bindings.clone());
            }
            skills.push(skill);
        }
        skills.sort_by(|left, right| left.path.cmp(&right.path));
        tool_bindings.sort_by(|left, right| left.tool_id.cmp(&right.tool_id));
        tool_bindings.dedup_by(|left, right| left.tool_id == right.tool_id);
        Ok(SkillSnapshot {
            skills,
            tool_bindings,
            spec_version: 1,
            spec_hash: String::new(),
        })
    }

    async fn read(&self, request: SkillReadRequest) -> Result<SkillResource, AgentError> {
        self.read_skill(&request)
    }
}

struct ScannedSkill {
    id: String,
    skill: SkillDescriptor,
}

#[derive(Debug, Default, Deserialize)]
struct SkillFrontmatter {
    name: String,
    #[serde(default)]
    description: String,
}
fn scan_root(root: &Path) -> Vec<ScannedSkill> {
    if !root.is_dir() {
        return vec![];
    }
    let mut skills = vec![];
    for entry in WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.path() == root
                || !matches!(
                    entry.file_name().to_str(),
                    Some("references" | "scripts" | "assets" | "node_modules" | ".git")
                ) && !entry.file_name().to_string_lossy().starts_with('.')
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
        if id.contains("..") {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok((frontmatter, _)) = split_frontmatter(&content) else {
            continue;
        };
        let Ok(metadata) = serde_yaml::from_str::<SkillFrontmatter>(&frontmatter) else {
            continue;
        };
        if metadata.name.is_empty() {
            continue;
        }
        skills.push(ScannedSkill {
            id: id.clone(),
            skill: SkillDescriptor {
                id,
                name: metadata.name,
                description: metadata.description,
                ..Default::default()
            },
        });
    }
    skills
}
fn split_frontmatter(content: &str) -> Result<(String, String), AgentError> {
    let content = content.trim_start_matches('\u{feff}');
    let mut lines = content.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Err(invalid("invalid SKILL.md: missing YAML frontmatter"));
    }
    let mut frontmatter = vec![];
    for line in lines.by_ref() {
        if line.trim() == "---" {
            let body = lines.collect::<Vec<_>>().join("\n").trim().to_string();
            return Ok((frontmatter.join("\n"), body));
        }
        frontmatter.push(line);
    }
    Err(invalid("invalid SKILL.md: unclosed YAML frontmatter"))
}
fn read_absolute_skill_path(path: &Path, original: &str) -> Result<SkillResource, AgentError> {
    if path.is_dir() {
        return read_skill_resource(path, "", original);
    }
    let mut skill_root = path.parent();
    while let Some(directory) = skill_root {
        if directory.join("SKILL.md").is_file() {
            let relative = path
                .strip_prefix(directory)
                .map_err(|error| invalid(error.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            return read_skill_resource(directory, &relative, original);
        }
        skill_root = directory.parent();
    }
    Err(invalid(format!("not a skill resource path: {original}")))
}
fn read_skill_resource(
    skill_dir: &Path,
    resource: &str,
    original: &str,
) -> Result<SkillResource, AgentError> {
    if resource.is_empty() {
        let content = std::fs::read_to_string(skill_dir.join("SKILL.md"))
            .map_err(|error| invalid(format!("read {original}: {error}")))?;
        let (_, body) = split_frontmatter(&content)?;
        return Ok(SkillResource { content: body });
    }
    let first = resource.split('/').next().unwrap_or_default();
    if !matches!(first, "references" | "scripts" | "assets") {
        return Err(invalid(format!(
            "resource path must be under scripts/, references/, or assets/: {resource}"
        )));
    }
    let root = skill_dir
        .canonicalize()
        .map_err(|error| invalid(error.to_string()))?;
    let path = skill_dir.join(resource);
    let path = path
        .canonicalize()
        .map_err(|error| invalid(format!("read {original}: {error}")))?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err(invalid("invalid skill resource path"));
    }
    let bytes =
        std::fs::read(path).map_err(|error| invalid(format!("read {original}: {error}")))?;
    Ok(SkillResource {
        content: String::from_utf8_lossy(&bytes).into_owned(),
    })
}
fn project_roots(project: &Path) -> Vec<PathBuf> {
    vec![
        project.join(".agents/skills"),
        project.join(".danmo-work/skills"),
    ]
}
fn dedup(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect()
}
fn invalid(message: impl Into<String>) -> AgentError {
    AgentError::Provider(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, id: &str, description: &str, body: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(dir.join("references")).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {id}\ndescription: {description}\n---\n{body}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("references/note.md"),
            format!("note from {description}"),
        )
        .unwrap();
    }
    fn context(mode: &str, grants: Vec<String>) -> RunResolveContext {
        RunResolveContext {
            agent_mode: mode.into(),
            project_id: "project-1".into(),
            skill_grants: grants,
            ..Default::default()
        }
    }

    struct FixedFactory {
        provider: std::sync::Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait]
    impl danmo_agent::RunProviderFactory for FixedFactory {
        async fn provider_for(
            &self,
            _run: &agent_core::SubmitRun,
            _snapshot: Option<&serde_json::Value>,
        ) -> Result<danmo_agent::ProviderPreparation, AgentError> {
            Ok(danmo_agent::ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn file_provider_supports_placeholders_absolute_paths_and_plugin_remap() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let home = data.join("skills");
        let plugin = temp.path().join("plugins/ext/skills");
        let project = temp.path().join("project");
        write_skill(&home, "demo", "home", "home body");
        write_skill(&plugin, "plug", "plugin", "plugin body");
        write_skill(
            &project.join(".danmo-work/skills"),
            "demo",
            "project",
            "project body",
        );
        let provider = WorkSkillProvider::new(&data);
        provider.set_home_dirs(vec![home.clone()]);
        provider.register_plugin_dir(plugin.clone());
        provider.register_project_dir("project-1", &project);

        for path in [
            "{danmo_work_home}/skills/demo".into(),
            home.join("demo").to_string_lossy().to_string(),
        ] {
            let body = provider
                .read(SkillReadRequest {
                    path,
                    scope: context("", vec![]),
                })
                .await
                .unwrap();
            assert_eq!(body.content, "home body");
        }
        for path in [
            "{work_home}/plugins/ext/skills/plug".into(),
            data.join("proj-x/files/plugins/ext/skills/plug")
                .to_string_lossy()
                .to_string(),
        ] {
            let body = provider
                .read(SkillReadRequest {
                    path,
                    scope: context("", vec![]),
                })
                .await
                .unwrap();
            assert_eq!(body.content, "plugin body");
        }
        for path in [
            "{project}/.danmo-work/skills/demo".into(),
            project
                .join(".danmo-work/skills/demo")
                .to_string_lossy()
                .to_string(),
        ] {
            let body = provider
                .read(SkillReadRequest {
                    path,
                    scope: context("", vec![]),
                })
                .await
                .unwrap();
            assert_eq!(body.content, "project body");
        }
        let resource = provider
            .read(SkillReadRequest {
                path: project
                    .join(".danmo-work/skills/demo/references/note.md")
                    .to_string_lossy()
                    .to_string(),
                scope: context("", vec![]),
            })
            .await
            .unwrap();
        assert_eq!(resource.content, "note from project");
        assert!(provider
            .read(SkillReadRequest {
                path: "/etc/passwd".into(),
                scope: context("", vec![]),
            })
            .await
            .is_err());
    }
    #[tokio::test]
    async fn file_provider_feeds_embedded_agent_read_skill_loop() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let home = data.join("skills");
        write_skill(&home, "demo", "demo", "embedded skill body");
        let skills = std::sync::Arc::new(WorkSkillProvider::new(&data));
        skills.set_home_dirs(vec![home]);
        let chat = std::sync::Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "read-id",
                        "read_skill",
                        serde_json::json!({"path":"{danmo_work_home}/skills/demo"}),
                    )],
                    ..Default::default()
                },
                agent_runtime::trace::TraceChatProvider::text("finished"),
            ],
        ));
        let agent = danmo_agent::EmbeddedAgent::new(
            std::sync::Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            std::sync::Arc::new(FixedFactory { provider: chat }),
            std::sync::Arc::new(agent_tool_registry::ToolCatalog::default()),
        )
        .with_skill_provider(skills);
        let result = agent
            .submit_and_wait(agent_core::SubmitRun {
                command_id: "file-skill-run".into(),
                external_session_id: "session-1".into(),
                external_turn_id: "turn-1".into(),
                agent_id: "agent-1".into(),
                model: agent_core::ModelSelection {
                    provider_config_id: "mock".into(),
                    model_id: "mock/model".into(),
                    scope: String::new(),
                },
                goal: "read demo".into(),
                max_steps: 5,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(result.summary, "finished");
        assert!(agent
            .journal(&result.run_id, 0)
            .unwrap()
            .iter()
            .any(|event| {
                event.kind == "tool_result" && event.payload["output"] == "embedded skill body"
            }));
    }
    #[tokio::test]
    async fn file_provider_scans_overrides_and_reads_resources_without_a_store() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let home = data.join("skills");
        let plugin = temp.path().join("plugin/skills");
        let project = temp.path().join("project");
        write_skill(&home, "demo", "home", "home body");
        write_skill(&home, "alpha", "alpha", "alpha body");
        write_skill(&plugin, "demo", "plugin", "plugin body");
        write_skill(
            &project.join(".danmo-work/skills"),
            "demo",
            "project",
            "project body",
        );
        let provider = WorkSkillProvider::new(&data);
        provider.set_home_dirs(vec![home]);
        provider.register_plugin_dir(plugin);
        provider.register_project_dir("project-1", &project);
        provider.register_tool_binding(
            "demo",
            SkillToolBinding {
                tool_id: "table_query".into(),
                risk_level: "low".into(),
            },
        );

        let snapshot = provider.resolve(&context("", vec![])).await.unwrap();
        assert_eq!(snapshot.skills.len(), 2);
        let demo = snapshot
            .skills
            .iter()
            .find(|skill| skill.path == "{project}/.danmo-work/skills/demo")
            .unwrap();
        assert_eq!(demo.description, "project");
        assert_eq!(demo.path, "{project}/.danmo-work/skills/demo");
        assert_eq!(demo.tool_ids, vec!["table_query"]);
        assert_eq!(snapshot.tool_bindings.len(), 1);

        let subagent = provider
            .resolve(&context("subagent", vec!["alpha".into()]))
            .await
            .unwrap();
        assert_eq!(subagent.skills.len(), 1);
        assert!(subagent.skills[0].path.ends_with("/alpha"));
        let unbound = provider
            .resolve(&context("subagent", vec![]))
            .await
            .unwrap();
        assert!(unbound.skills.is_empty());

        let body = provider
            .read(SkillReadRequest {
                path: "demo".into(),
                scope: context("", vec![]),
            })
            .await
            .unwrap();
        assert_eq!(body.content, "project body");
        let resource = provider
            .read(SkillReadRequest {
                path: "demo/references/note.md".into(),
                scope: context("", vec![]),
            })
            .await
            .unwrap();
        assert_eq!(resource.content, "note from project");
        assert!(provider
            .read(SkillReadRequest {
                path: "demo/../secret".into(),
                scope: context("", vec![]),
            })
            .await
            .is_err());
    }
}
