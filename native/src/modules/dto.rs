//! Response shapes for the module endpoints. Only the fields the native shell
//! renders are deserialized.

use serde::Deserialize;

/// Some endpoints encode empty collections as `null`; treat both as empty.
fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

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

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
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
    #[serde(default, deserialize_with = "null_default")]
    pub metadata: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub allowed_tools: String,
    #[serde(default, deserialize_with = "null_default")]
    pub keywords: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub tool_ids: Vec<String>,
    #[serde(default)]
    pub system_hint: String,
    #[serde(default)]
    pub source_path: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub market_source: String,
    #[serde(default)]
    pub template_diverged: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub size: i64,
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
    pub homepage: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub root_path: String,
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
    #[serde(default)]
    pub knowledge: Vec<String>,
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
    #[serde(default, deserialize_with = "null_default")]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub oauth_status: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub ambient_mount: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub enabled_tools: Vec<String>,
    #[serde(default)]
    pub discovered_tools: Option<Vec<McpTool>>,
    #[serde(default)]
    pub market_source: String,
    #[serde(default)]
    pub catalog_id: String,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_accept_null_arrays() {
        let skill: Skill = serde_json::from_str(
            r#"{
                "id": "brainstorming",
                "name": "brainstorming",
                "description": "demo",
                "metadata": {"author": "danmo"},
                "keywords": null,
                "toolIds": null
            }"#,
        )
        .expect("skill with null arrays");
        assert!(skill.keywords.is_empty());
        assert!(skill.tool_ids.is_empty());
        assert_eq!(
            skill.metadata.get("author").map(String::as_str),
            Some("danmo")
        );
    }

    #[test]
    fn mcp_accepts_null_headers() {
        let server: McpServer = serde_json::from_str(
            r#"{
                "id": "blender",
                "name": "Blender",
                "transport": "stdio",
                "headers": null,
                "enabledTools": null,
                "discoveredTools": null
            }"#,
        )
        .expect("connector with null collections");
        assert!(server.headers.is_empty());
        assert!(server.enabled_tools.is_empty());
        assert!(server.discovered_tools.is_none());
    }
}
