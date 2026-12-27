//! Response shapes for the module endpoints. Only the fields the native shell
//! renders are deserialized.

use serde::Deserialize;

/// Some endpoints encode empty collections or optional strings as `null`;
/// treat both null and missing as the type's default.
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn default_true() -> bool {
    true
}

/// Boolean fields whose server default is true.
fn null_true<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

// Usage DTOs live in `crate::api` so session usage can reuse them.
pub use crate::api::{UsageAgents, UsageModels, UsagePoint, UsageRow, UsageSeries, UsageSummary};

// -------------------------------------------------------------- knowledge

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeBase {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default)]
    pub document_count: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeDoc {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub kb_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_default")]
    pub path: String,
    #[serde(default, deserialize_with = "null_default")]
    pub content: String,
    #[serde(default, deserialize_with = "null_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub updated_at: String,
}

// ----------------------------------------------------------------- skills

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "null_default")]
    pub source: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub dir: String,
    #[serde(default, deserialize_with = "null_default")]
    pub body: String,
    #[serde(default, deserialize_with = "null_default")]
    pub license: String,
    #[serde(default, deserialize_with = "null_default")]
    pub compatibility: String,
    #[serde(default, deserialize_with = "null_default")]
    pub metadata: std::collections::BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    pub allowed_tools: String,
    #[serde(default, deserialize_with = "null_default")]
    pub keywords: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub tool_ids: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub system_hint: String,
    #[serde(default, deserialize_with = "null_default")]
    pub source_path: String,
    #[serde(default, deserialize_with = "null_default")]
    pub project_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub market_source: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFile {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub skill_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub path: String,
    #[serde(default)]
    pub size: i64,
}

// ---------------------------------------------------------------- plugins

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub version: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "null_default")]
    pub author: PluginAuthor,
    #[serde(default, deserialize_with = "null_default")]
    pub homepage: String,
    #[serde(default, deserialize_with = "null_default")]
    pub repository: String,
    #[serde(default, deserialize_with = "null_default")]
    pub license: String,
    #[serde(default, deserialize_with = "null_default")]
    pub keywords: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub root_path: String,
    #[serde(default, deserialize_with = "null_default")]
    pub market_source: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub installed_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub components: PluginComponents,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PluginAuthor {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub email: String,
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginComponents {
    #[serde(default, deserialize_with = "null_default")]
    pub skills: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub experts: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub mcp: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub knowledge: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub workbenches: Vec<PluginWorkbench>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginWorkbench {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub entry: String,
    #[serde(default, deserialize_with = "null_default")]
    pub default_skills: Vec<String>,
}

// -------------------------------------------------------------------- mcp

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "null_default")]
    pub transport: String,
    #[serde(default, deserialize_with = "null_default")]
    pub command: String,
    #[serde(default, deserialize_with = "null_default")]
    pub args: String,
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub env: String,
    #[serde(default, deserialize_with = "null_default")]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    pub auth: String,
    #[serde(default, deserialize_with = "null_default")]
    pub secret_headers_ref: std::collections::BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    pub oauth_client_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub oauth_authorize_url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub oauth_token_url: String,
    #[serde(default, deserialize_with = "null_default")]
    pub oauth_scopes: String,
    #[serde(default, deserialize_with = "null_default")]
    pub oauth_status: String,
    #[serde(default, deserialize_with = "null_default")]
    pub catalog_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub market_source: String,
    #[serde(default, deserialize_with = "null_default")]
    pub enabled: bool,
    #[serde(default = "default_true", deserialize_with = "null_true")]
    pub ambient_mount: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub enabled_tools: Vec<String>,
    #[serde(default)]
    pub discovered_tools: Option<Vec<McpTool>>,
    #[serde(default)]
    pub tool_timeout: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub network: String,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTool {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub input_schema: Option<serde_json::Value>,
}

// ------------------------------------------------------------ automations

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub trigger: String,
    #[serde(default, deserialize_with = "null_default")]
    pub schedule: String,
    #[serde(default, deserialize_with = "null_default")]
    pub event_type: String,
    #[serde(default, deserialize_with = "null_default")]
    pub webhook_path: String,
    #[serde(default, deserialize_with = "null_default")]
    pub agent_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub project_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub model_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub prompt: String,
    #[serde(default, deserialize_with = "null_default")]
    pub last_run_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub next_run_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub last_turn_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub last_status: String,
    #[serde(default, deserialize_with = "null_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub updated_at: String,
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

    #[test]
    fn automations_keep_extended_fields() {
        let automation: Automation = serde_json::from_str(
            r#"{
                "id": "auto-1",
                "name": "Daily",
                "enabled": true,
                "trigger": "schedule",
                "projectId": "proj-1",
                "modelId": "model-1",
                "lastTurnId": "turn-1",
                "prompt": "run"
            }"#,
        )
        .expect("automation");
        assert_eq!(automation.project_id, "proj-1");
        assert_eq!(automation.model_id, "model-1");
        assert_eq!(automation.last_turn_id, "turn-1");
    }

    #[test]
    fn plugins_accept_null_optional_fields() {
        let plugin: Plugin = serde_json::from_str(
            r#"{
                "name": "demo",
                "author": null,
                "keywords": null,
                "components": {"skills": null, "experts": null}
            }"#,
        )
        .expect("plugin with null fields");
        assert!(plugin.author.name.is_empty());
        assert!(plugin.keywords.is_empty());
        assert!(plugin.components.skills.is_empty());
    }
}
