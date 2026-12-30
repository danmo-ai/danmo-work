use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::RwLock,
};

use serde::{Deserialize, Serialize};

use crate::product::ProductError;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentToolBinding {
    #[serde(alias = "tool_id")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub tool_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[serde(alias = "mcp_server")]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    pub mcp_server: String,
    #[serde(alias = "risk_level")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub risk_level: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductAgent {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub description: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub persona: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub mode: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub system_prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    pub category: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub steps: i64,
    pub skill_ids: Option<Vec<String>>,
    pub tools: Option<Vec<AgentToolBinding>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    pub mcp_servers: Vec<String>,
    pub knowledge_ids: Option<Vec<String>>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub can_delegate: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    pub source: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub builtin: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    pub market_source: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AgentFrontmatter {
    id: String,
    name: String,
    description: String,
    source: String,
    persona: String,
    mode: String,
    category: String,
    steps: i64,
    skills: Option<Vec<String>>,
    tools: Option<Vec<AgentToolBinding>>,
    mcp_servers: Vec<String>,
    knowledge: Option<Vec<String>>,
    can_delegate: bool,
    market_source: String,
}

#[derive(Debug, Default, Serialize)]
struct AgentFrontmatterOut {
    id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    persona: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    category: String,
    #[serde(skip_serializing_if = "is_zero")]
    steps: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<AgentToolFrontmatterOut>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mcp_servers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    knowledge: Option<Vec<String>>,
    #[serde(skip_serializing_if = "is_false")]
    can_delegate: bool,
}
#[derive(Debug, Serialize)]
struct AgentToolFrontmatterOut {
    tool_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    risk_level: String,
}
fn is_zero(value: &i64) -> bool {
    *value == 0
}
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone)]
pub struct AgentManager {
    data_dir: PathBuf,
    plugin_expert_dirs: std::sync::Arc<RwLock<Vec<PathBuf>>>,
}
impl AgentManager {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            plugin_expert_dirs: std::sync::Arc::new(RwLock::new(vec![])),
        }
    }
    pub fn register_plugin_expert_dir(&self, directory: impl Into<PathBuf>) {
        let directory = directory.into();
        let mut directories = self.plugin_expert_dirs.write().expect("agent plugin lock");
        if !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    pub fn upsert(&self, mut agent: ProductAgent) -> Result<ProductAgent, ProductError> {
        normalize_agent_bindings(&mut agent);
        if agent.id.is_empty() {
            return Err(ProductError::Invalid("agent id required".into()));
        }
        if agent.id.contains(['/', '\\']) || agent.id.contains("..") {
            return Err(ProductError::Invalid(format!(
                "invalid agent id {:?}",
                agent.id
            )));
        }
        if agent.source.is_empty() {
            agent.source = "user".into();
        }
        agent.builtin = agent.source == "builtin";
        let directory = self.data_dir.join("agents");
        std::fs::create_dir_all(&directory)?;
        if let Ok(existing) = self.get(&agent.id) {
            if existing.source == "builtin" {
                return Err(ProductError::Invalid(format!(
                    "cannot modify builtin agent {:?}",
                    agent.id
                )));
            }
        }
        write_agent_file(&directory, &agent)?;
        Ok(agent)
    }
    pub fn delete(&self, id: &str) -> Result<(), ProductError> {
        let agent = self.get(id)?;
        if agent.source == "builtin" {
            return Err(ProductError::Invalid(format!(
                "cannot delete builtin agent {id:?}"
            )));
        }
        let path = self.data_dir.join("agents").join(format!("{id}.md"));
        std::fs::remove_file(path)?;
        Ok(())
    }
    pub fn reset_from_template(&self, _id: &str) -> Result<ProductAgent, ProductError> {
        Err(ProductError::Invalid(
            "ResetFromTemplate is no longer supported: builtin agents are read-only".into(),
        ))
    }
    pub fn get(&self, id: &str) -> Result<ProductAgent, ProductError> {
        if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
            return Err(ProductError::NotFound(format!("agent \"{id}\" not found")));
        }
        let native = self.data_dir.join("agents").join(format!("{id}.md"));
        if native.is_file() {
            return parse_agent_file(&native);
        }
        if let Some(agent) = rust_builtin_agents()
            .into_iter()
            .find(|agent| agent.id == id)
        {
            return Ok(agent);
        }
        for directory in self.plugin_dirs() {
            let path = directory.join(format!("{id}.md"));
            if path.is_file() {
                return parse_agent_file(&path);
            }
        }
        Err(ProductError::NotFound(format!("agent \"{id}\" not found")))
    }
    pub fn list(&self) -> Result<Vec<ProductAgent>, ProductError> {
        let mut merged = BTreeMap::new();
        for directory in self.plugin_dirs() {
            for agent in load_agents(&directory)? {
                merged.insert(agent.id.clone(), agent);
            }
        }
        for agent in rust_builtin_agents() {
            merged.insert(agent.id.clone(), agent);
        }
        for agent in load_agents(&self.data_dir.join("agents"))? {
            merged.insert(agent.id.clone(), agent);
        }
        Ok(merged.into_values().collect())
    }
    pub fn system_prompt(&self, agent: &ProductAgent) -> Result<String, ProductError> {
        self.system_prompt_with_peers(agent, true)
    }
    /// The child runner uses an empty peer list: a delegating subagent still
    /// receives the delegation policy, but not the <available_agents>
    /// directory.
    pub fn child_system_prompt(&self, agent: &ProductAgent) -> Result<String, ProductError> {
        self.system_prompt_with_peers(agent, false)
    }
    fn system_prompt_with_peers(
        &self,
        agent: &ProductAgent,
        include_peers: bool,
    ) -> Result<String, ProductError> {
        let mut prompt = agent.system_prompt.clone();
        if agent.can_delegate {
            prompt.push_str("\n\n");
            prompt.push_str(agent_runtime::prompt::DELEGATION_POLICY);
            let peers: Vec<ProductAgent> = if include_peers {
                self.list()?
                    .into_iter()
                    .filter(|peer| peer.id != agent.id)
                    .collect()
            } else {
                Vec::new()
            };
            if !peers.is_empty() {
                prompt.push_str("\n\n<available_agents>\n  <!-- Delegate work to these agents with delegate_agent(agent_id=..., goal=...) -->\n");
                for peer in peers {
                    prompt.push_str(&format!(
                        "  <agent>\n    <id>{}</id>\n    <name>{}</name>\n    <description>{}</description>\n  </agent>\n",
                        escape_xml(&peer.id),
                        escape_xml(&peer.name),
                        escape_xml(&peer.description),
                    ));
                }
                prompt.push_str("</available_agents>");
            }
        }
        Ok(prompt)
    }
    pub fn tool_grants(&self, agent: &ProductAgent, available: &[String]) -> Vec<String> {
        let office_tools = crate::office::office_tool_ids();
        let is_office_expert = agent.id == crate::office::OFFICE_EXPERT_ID;
        let mut grants: Vec<String> = agent
            .tools
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|tool| tool.tool_id.clone())
            .filter(|tool| {
                available.contains(tool)
                    && (is_office_expert || !office_tools.iter().any(|office| office == tool))
            })
            .collect();
        if is_office_expert {
            for tool in &office_tools {
                if available.contains(tool) && !grants.contains(tool) {
                    grants.push(tool.clone());
                }
            }
        }
        for core in [
            "ask_user",
            "memory_read",
            "memory_update",
            "search_kb",
            "list_kb_docs",
            "get_kb_doc",
            "table_upsert",
            "table_get",
            "table_query",
            "table_delete",
            "table_list",
            "create_plan",
            "update_plan",
            "recall_tool_result",
            "recall_history",
        ] {
            if available.iter().any(|tool| tool == core) && !grants.iter().any(|tool| tool == core)
            {
                grants.push(core.into());
            }
        }
        if agent.can_delegate
            && available.iter().any(|tool| tool == "delegate_agent")
            && !grants.iter().any(|tool| tool == "delegate_agent")
        {
            grants.push("delegate_agent".into());
        }
        grants
    }
    fn plugin_dirs(&self) -> Vec<PathBuf> {
        let mut directories = self
            .plugin_expert_dirs
            .read()
            .expect("agent plugin lock")
            .clone();
        if let Some(work_home) = self.data_dir.parent() {
            if let Ok(entries) = std::fs::read_dir(work_home.join("plugins")) {
                let mut automatic: Vec<PathBuf> = entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path().join("ai.danmo.work/experts"))
                    .filter(|path| path.is_dir())
                    .collect();
                automatic.sort();
                for directory in automatic {
                    if !directories.contains(&directory) {
                        directories.push(directory);
                    }
                }
            }
        }
        directories
    }
}

fn rust_builtin_agents() -> Vec<ProductAgent> {
    let office_tools: Vec<AgentToolBinding> = crate::office::office_tool_ids()
        .into_iter()
        .map(|tool_id| AgentToolBinding {
            risk_level: if tool_id == "office_read" {
                "low".into()
            } else {
                "medium".into()
            },
            tool_id,
            mcp_server: String::new(),
        })
        .collect();
    vec![ProductAgent {
        id: crate::office::OFFICE_EXPERT_ID.into(),
        name: "Office".into(),
        description: "Rust-native Office expert for DOCX, XLSX, PPTX, PDF and CSV via BetterOffice: structured reads, batch edits, XLSX/CSV creation and page rendering.".into(),
        persona: "Office document specialist".into(),
        mode: "subagent".into(),
        system_prompt: [
            "You are the Rust-native Office expert. Operate on real .docx, .xlsx, .pptx, .pdf and .csv files only through the office_read, office_edit, office_create and office_render tools.",
            "Read first: office_read info/text/search/paragraphs/outline/cells/csv/formatting/pages/pdfSearch locates exact paragraph indices, story IDs and UTF-16 lengths, sheet ranges, cell coordinates and PDF snippets; office_read render returns page PNGs so you can inspect visual output.",
            "Use office_edit with an ordered operations array for batch edits. Save in place when the user asked to modify the file, or use saveAs for a new copy. Edits are atomic; do not claim a write unless the tool succeeded.",
            "office_edit operation names are snake_case and family-specific; the tool description and the operations[].type enum list every valid name (docx e.g. set_paragraph_text/insert_paragraph, xlsx e.g. edit_cells/insert_rows, csv e.g. append_row, pptx e.g. insert_slide/set_story_lines). Never guess camelCase names like setCell. Cells use 0-based numeric row/col with input text: {\"type\":\"edit_cells\",\"sheet\":0,\"cells\":[{\"row\":0,\"col\":0,\"input\":\"new value\"}]}. Worksheets cannot be added or removed. If an operation is rejected, use the valid names listed in the error message instead of retrying guesses.",
            "office_create creates new .xlsx workbooks (single or multi-sheet) or .csv files from rows or CSV. Word and Slides cannot be created from scratch; edit an existing file or report the limitation honestly.",
            "PDF and legacy .doc/.xls/.ppt are read-only or unsupported. Workbooks and CSV cannot render as PNG; export CSV or cell data instead.",
        ].join("\n\n"),
        category: "office".into(),
        steps: 20,
        skill_ids: Some(vec![]),
        tools: Some(office_tools),
        mcp_servers: vec![],
        knowledge_ids: Some(vec![]),
        can_delegate: false,
        source: "builtin".into(),
        builtin: true,
        market_source: String::new(),
    }]
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn load_agents(directory: &Path) -> Result<Vec<ProductAgent>, ProductError> {
    let mut agents = vec![];
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(agents),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|value| value.to_str()) != Some("md") {
            continue;
        }
        match parse_agent_file(&path) {
            Ok(agent) => agents.push(agent),
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "agent definition ignored")
            }
        }
    }
    Ok(agents)
}

fn parse_agent_file(path: &Path) -> Result<ProductAgent, ProductError> {
    let content = std::fs::read_to_string(path)?;
    parse_agent_markdown(&content)
}

pub fn parse_agent_markdown(content: &str) -> Result<ProductAgent, ProductError> {
    let parts: Vec<&str> = content.splitn(3, "---").collect();
    if parts.len() < 3 {
        return Err(ProductError::Invalid("missing frontmatter".into()));
    }
    let frontmatter: AgentFrontmatter = serde_yaml::from_str(parts[1].trim())
        .map_err(|error| ProductError::Invalid(format!("agent frontmatter: {error}")))?;
    if frontmatter.id.is_empty() {
        return Err(ProductError::Invalid("agent id required".into()));
    }
    let source = if frontmatter.source.is_empty() {
        "builtin".into()
    } else {
        frontmatter.source
    };
    let mut agent = ProductAgent {
        id: frontmatter.id,
        name: frontmatter.name,
        description: frontmatter.description,
        persona: frontmatter.persona,
        mode: if frontmatter.mode.eq_ignore_ascii_case("subagent") {
            "subagent".into()
        } else {
            "primary".into()
        },
        system_prompt: parts[2].trim().into(),
        category: frontmatter.category.trim().into(),
        steps: frontmatter.steps,
        skill_ids: frontmatter.skills,
        tools: frontmatter.tools,
        mcp_servers: frontmatter.mcp_servers,
        knowledge_ids: frontmatter.knowledge,
        can_delegate: frontmatter.can_delegate,
        builtin: source == "builtin",
        source,
        market_source: frontmatter.market_source,
    };
    normalize_agent_bindings(&mut agent);
    Ok(agent)
}

pub fn normalize_agent_bindings(agent: &mut ProductAgent) {
    let mut mcp_servers = Vec::new();
    let mut seen_servers = std::collections::HashSet::new();
    for server in std::mem::take(&mut agent.mcp_servers) {
        let server = server.trim().to_string();
        if server.is_empty() || server == "*" {
            continue;
        }
        if seen_servers.insert(server.clone()) {
            mcp_servers.push(server);
        }
    }
    let mut tools = Vec::new();
    let mut seen_tools = std::collections::HashSet::new();
    let mut edit_risk = String::new();
    let mut has_apply_patch = false;
    let mut has_edit_batch = false;
    for mut tool in agent.tools.take().unwrap_or_default() {
        let mcp = tool.mcp_server.trim().to_string();
        if !mcp.is_empty() && mcp != "*" {
            if seen_servers.insert(mcp.clone()) {
                mcp_servers.push(mcp);
            }
            continue;
        }
        tool.mcp_server.clear();
        let tool_id = tool.tool_id.trim().to_string();
        if tool_id.is_empty() || is_core_tool(&tool_id) {
            continue;
        }
        if !seen_tools.insert(tool_id.clone()) {
            continue;
        }
        if tool_id == "edit" {
            edit_risk = tool.risk_level.clone();
        } else if tool_id == "apply_patch" {
            has_apply_patch = true;
        } else if tool_id == "edit_batch" {
            has_edit_batch = true;
        }
        tool.tool_id = tool_id;
        tools.push(tool);
    }
    if seen_tools.contains("edit") {
        let risk = if edit_risk.is_empty() {
            "medium".to_string()
        } else {
            edit_risk
        };
        if !has_apply_patch {
            tools.push(AgentToolBinding {
                tool_id: "apply_patch".into(),
                mcp_server: String::new(),
                risk_level: risk.clone(),
            });
        }
        if !has_edit_batch {
            tools.push(AgentToolBinding {
                tool_id: "edit_batch".into(),
                mcp_server: String::new(),
                risk_level: risk,
            });
        }
    }
    agent.mcp_servers = mcp_servers;
    agent.tools = Some(tools);
}

fn is_core_tool(tool_id: &str) -> bool {
    matches!(
        tool_id,
        "ask_user"
            | "read_skill"
            | "delegate_agent"
            | "memory_update"
            | "memory_read"
            | "recall_tool_result"
            | "recall_history"
            | "search_kb"
            | "list_kb_docs"
            | "get_kb_doc"
            | "table_upsert"
            | "table_get"
            | "table_query"
            | "table_delete"
            | "table_list"
    )
}

fn write_agent_file(directory: &Path, agent: &ProductAgent) -> Result<(), ProductError> {
    let frontmatter = AgentFrontmatterOut {
        id: agent.id.clone(),
        name: agent.name.clone(),
        description: agent.description.clone(),
        source: agent.source.clone(),
        persona: agent.persona.clone(),
        mode: agent.mode.clone(),
        category: agent.category.clone(),
        steps: agent.steps,
        skills: agent.skill_ids.clone().filter(|values| !values.is_empty()),
        tools: agent.tools.as_ref().map(|tools| {
            tools
                .iter()
                .map(|tool| AgentToolFrontmatterOut {
                    tool_id: tool.tool_id.clone(),
                    risk_level: tool.risk_level.clone(),
                })
                .collect::<Vec<_>>()
        }),
        mcp_servers: agent.mcp_servers.clone(),
        knowledge: agent
            .knowledge_ids
            .clone()
            .filter(|values| !values.is_empty()),
        can_delegate: agent.can_delegate,
    };
    let yaml = serde_yaml::to_string(&frontmatter)
        .map_err(|error| ProductError::Invalid(format!("agent frontmatter: {error}")))?;
    let body = format!("---\n{yaml}---\n{}", agent.system_prompt);
    let path = directory.join(format!("{}.md", agent.id));
    std::fs::write(path, body)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_agents_load_with_native_override_and_core_tool_grants() {
        let temp = tempfile::tempdir().unwrap();
        let manager = AgentManager::new(temp.path());
        let native = temp.path().join("agents");
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(
            native.join("worker.md"),
            "---\nid: worker\nname: Worker\nmode: subagent\nsteps: 7\nskills: [debugging]\ntools:\n  - tool_id: read_file\n    risk_level: low\ncan_delegate: true\n---\nWorker prompt",
        )
        .unwrap();
        let agent = manager.get("worker").unwrap();
        assert_eq!(agent.mode, "subagent");
        assert_eq!(agent.steps, 7);
        assert_eq!(agent.system_prompt, "Worker prompt");
        let grants = manager.tool_grants(
            &agent,
            &[
                "read_file".into(),
                "write".into(),
                "ask_user".into(),
                "delegate_agent".into(),
            ],
        );
        assert_eq!(grants, vec!["read_file", "ask_user", "delegate_agent"]);
        let all = manager.list().unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|agent| agent.id == "worker"));
        let office = manager.get("office").unwrap();
        assert_eq!(office.id, "office");
        assert_eq!(office.mode, "subagent");
        assert!(office.builtin);
        assert_eq!(office.tools.as_ref().map(Vec::len), Some(4));
        assert!(manager.get("missing").is_err());
        assert!(parse_agent_markdown("no frontmatter").is_err());
    }

    #[test]
    fn security_reviewer_has_only_project_read_tools() {
        let temp = tempfile::tempdir().unwrap();
        let manager = AgentManager::new(temp.path());
        let agent = parse_agent_markdown(include_str!(
            "../resources/plugins/security-reviewer/ai.danmo.work/experts/security-reviewer.md"
        ))
        .unwrap();
        assert_eq!(agent.id, "security-reviewer");
        assert_eq!(agent.mode, "subagent");
        assert_eq!(agent.category, "coding");
        assert_eq!(agent.steps, 50);
        assert_eq!(agent.skill_ids, Some(vec!["security-review".into()]));
        assert!(!agent.can_delegate);
        assert!(agent.mcp_servers.is_empty());
        assert!(agent.knowledge_ids.as_deref().unwrap_or(&[]).is_empty());

        let available: Vec<String> = [
            "read_file",
            "grep",
            "glob",
            "write",
            "edit",
            "apply_patch",
            "file_op",
            "exec_shell",
            "web_search",
            "http_request",
            "delegate_agent",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            manager.tool_grants(&agent, &available),
            vec!["read_file", "grep", "glob"]
        );
    }

    #[test]
    fn office_tools_are_granted_only_to_the_office_expert() {
        let temp = tempfile::tempdir().unwrap();
        let manager = AgentManager::new(temp.path());
        let native = temp.path().join("agents");
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(
            native.join("worker.md"),
            "---\nid: worker\nname: Worker\nmode: subagent\ntools:\n  - tool_id: office_edit\n    risk_level: medium\n  - tool_id: read_file\n    risk_level: low\n---\nWorker prompt",
        )
        .unwrap();
        let available: Vec<String> = [
            "office_read",
            "office_edit",
            "office_create",
            "office_render",
            "read_file",
            "ask_user",
        ]
        .map(String::from)
        .to_vec();
        let worker = manager.get("worker").unwrap();
        let worker_grants = manager.tool_grants(&worker, &available);
        assert_eq!(worker_grants, vec!["read_file", "ask_user"]);
        let office = manager.get("office").unwrap();
        let office_grants = manager.tool_grants(&office, &available);
        for tool in [
            "office_read",
            "office_edit",
            "office_create",
            "office_render",
        ] {
            assert!(office_grants.contains(&tool.to_owned()));
        }
        assert!(!office_grants.contains(&"read_file".to_owned()));
    }

    #[test]
    fn agent_crud_normalizes_bindings_and_protects_builtins() {
        let temp = tempfile::tempdir().unwrap();
        let manager = AgentManager::new(temp.path());
        let stored = manager
            .upsert(ProductAgent {
                id: "analyst".into(),
                name: "Analyst".into(),
                mode: "subagent".into(),
                system_prompt: "Analyze carefully.".into(),
                mcp_servers: vec!["*".into(), "github".into(), "github".into()],
                skill_ids: Some(vec!["deep-research".into()]),
                knowledge_ids: Some(vec!["kb-team".into()]),
                tools: Some(vec![
                    AgentToolBinding {
                        tool_id: "search_kb".into(),
                        mcp_server: String::new(),
                        risk_level: "low".into(),
                    },
                    AgentToolBinding {
                        tool_id: "read_file".into(),
                        mcp_server: String::new(),
                        risk_level: "low".into(),
                    },
                    AgentToolBinding {
                        tool_id: "read_file".into(),
                        mcp_server: String::new(),
                        risk_level: "low".into(),
                    },
                    AgentToolBinding {
                        tool_id: String::new(),
                        mcp_server: "slack".into(),
                        risk_level: String::new(),
                    },
                    AgentToolBinding {
                        tool_id: "edit".into(),
                        mcp_server: String::new(),
                        risk_level: "high".into(),
                    },
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(stored.source, "user");
        assert!(!stored.builtin);
        let stored_tools = stored.tools.as_deref().unwrap();
        assert_eq!(
            stored_tools
                .iter()
                .map(|tool| tool.tool_id.as_str())
                .collect::<Vec<_>>(),
            vec!["read_file", "edit", "apply_patch", "edit_batch"]
        );
        assert_eq!(stored_tools[2].risk_level, "high");
        assert_eq!(stored_tools[3].risk_level, "high");
        assert_eq!(stored.mcp_servers, vec!["github", "slack"]);
        assert!(temp.path().join("agents/analyst.md").is_file());
        let loaded = manager.get("analyst").unwrap();
        assert_eq!(loaded.skill_ids, Some(vec!["deep-research".to_string()]));
        assert_eq!(loaded.knowledge_ids, Some(vec!["kb-team".to_string()]));
        assert_eq!(loaded.mcp_servers, vec!["github", "slack"]);
        assert_eq!(loaded.tools.as_ref().map(Vec::len), Some(4));
        assert!(manager
            .upsert(ProductAgent {
                id: "office".into(),
                ..Default::default()
            })
            .unwrap_err()
            .to_string()
            .contains("cannot modify builtin agent"));
        assert!(manager
            .delete("office")
            .unwrap_err()
            .to_string()
            .contains("cannot delete builtin agent"));
        assert!(manager
            .reset_from_template("office")
            .unwrap_err()
            .to_string()
            .contains("ResetFromTemplate is no longer supported"));
        manager.delete("analyst").unwrap();
        assert!(manager.get("analyst").is_err());
    }

    #[tokio::test]
    async fn agents_rest_crud_and_builtin_protection_contract() {
        let temp = tempfile::tempdir().unwrap();
        let manager = AgentManager::new(temp.path());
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
        let state = crate::AppState::local(catalog, settings).with_agent_manager(manager);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, state.router()).await;
        });
        let client = reqwest::Client::new();
        let base = format!("http://{address}/api/v1/agents");
        let missing_id = client
            .post(&base)
            .json(&serde_json::json!({"name": "Missing"}))
            .send()
            .await
            .unwrap();
        assert_eq!(missing_id.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(missing_id
            .text()
            .await
            .unwrap()
            .contains("agent id required"));
        let created = client
            .post(&base)
            .json(&serde_json::json!({
                "id": "analyst",
                "name": "Analyst",
                "mode": "subagent",
                "systemPrompt": "Analyze carefully.",
                "mcpServers": ["*", "github", "github"],
                "tools": [
                    {"toolId": "read_file", "riskLevel": "low"},
                    {"toolId": "edit", "riskLevel": "medium"},
                    {"toolId": "search_kb", "riskLevel": "low"},
                    {"mcpServer": "slack"}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), reqwest::StatusCode::CREATED);
        let created = created.json::<ProductAgent>().await.unwrap();
        assert_eq!(created.mode, "subagent");
        assert_eq!(created.source, "");
        assert_eq!(created.mcp_servers, vec!["github", "slack"]);
        let loaded = client
            .get(format!("{base}/analyst"))
            .send()
            .await
            .unwrap()
            .json::<ProductAgent>()
            .await
            .unwrap();
        assert_eq!(loaded.source, "user");
        assert_eq!(
            created
                .tools
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|tool| tool.tool_id.as_str())
                .collect::<Vec<_>>(),
            vec!["read_file", "edit", "apply_patch", "edit_batch"]
        );
        let updated = client
            .put(format!("{base}/analyst"))
            .json(&serde_json::json!({
                "name": "Analyst v2",
                "systemPrompt": "Updated.",
                "tools": [{"toolId": "write", "riskLevel": "medium"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(updated.status(), reqwest::StatusCode::OK);
        let updated = updated.json::<ProductAgent>().await.unwrap();
        assert_eq!(updated.id, "analyst");
        assert_eq!(updated.mode, "primary");
        assert_eq!(updated.name, "Analyst v2");
        let got = client
            .get(format!("{base}/analyst"))
            .send()
            .await
            .unwrap()
            .json::<ProductAgent>()
            .await
            .unwrap();
        assert_eq!(got.name, "Analyst v2");
        let reset = client
            .post(format!("{base}/office/reset"))
            .send()
            .await
            .unwrap();
        assert_eq!(reset.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(reset
            .text()
            .await
            .unwrap()
            .contains("ResetFromTemplate is no longer supported"));
        let delete_builtin = client
            .delete(format!("{base}/office"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            delete_builtin.status(),
            reqwest::StatusCode::INTERNAL_SERVER_ERROR
        );
        assert!(delete_builtin
            .text()
            .await
            .unwrap()
            .contains("cannot delete builtin agent"));
        let deleted = client
            .delete(format!("{base}/analyst"))
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status(), reqwest::StatusCode::OK);
        let missing = client.get(format!("{base}/analyst")).send().await.unwrap();
        assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
    }
}
