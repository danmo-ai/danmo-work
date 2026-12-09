//! Response shapes for the module endpoints. Only the fields the native shell
//! renders are deserialized.

use serde::Deserialize;

// Usage DTOs live in `crate::api` so session usage can reuse them.
pub use crate::api::{UsageAgents, UsageModels, UsagePoint, UsageRow, UsageSeries, UsageSummary};

// -------------------------------------------------------------- knowledge

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeBase {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub document_count: i64,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeDoc {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kb_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub updated_at: String,
}

// ----------------------------------------------------------------- skills

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub compatibility: String,
    #[serde(default)]
    pub keywords: Option<Vec<String>>,
}

// ---------------------------------------------------------------- plugins

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: PluginAuthor,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub market_source: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub installed_at: String,
    #[serde(default)]
    pub components: PluginComponents,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PluginAuthor {
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginComponents {
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub experts: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
}

// -------------------------------------------------------------------- mcp

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub env: String,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub ambient_mount: bool,
    #[serde(default)]
    pub enabled_tools: Vec<String>,
    #[serde(default)]
    pub discovered_tools: Option<Vec<McpTool>>,
    #[serde(default)]
    pub market_source: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTool {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub enabled: Option<bool>,
}

// ------------------------------------------------------------ automations

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub schedule: String,
    #[serde(default)]
    pub event_type: String,
    #[serde(default)]
    pub webhook_path: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub last_run_at: String,
    #[serde(default)]
    pub next_run_at: String,
    #[serde(default)]
    pub last_status: String,
}
