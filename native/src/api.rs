//! Read-only HTTP client for the existing danmo-work control plane.
//!
//! The UI crate stays transport-agnostic; this module only maps the public
//! `/api/v1` DTOs into small view models.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;

/// Session summary from `GET /sessions`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDto {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub plan_mode: bool,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Agent summary from `GET /agents`.
#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDto {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub description: String,
    /// `primary` agents can own a session; `subagent` experts cannot.
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub mode: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub source: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub market_source: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub category: String,
    #[serde(default)]
    pub steps: i64,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub persona: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub system_prompt: String,
    #[serde(default)]
    pub can_delegate: bool,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub skill_ids: Vec<String>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub knowledge_ids: Vec<String>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub tools: Vec<ToolBinding>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub mcp_servers: Vec<String>,
}

/// A builtin tool bound to an agent, with its risk level.
#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolBinding {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub tool_id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub mcp_server: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub risk_level: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_creation_tokens: i64,
    #[serde(default)]
    pub call_count: i64,
    #[serde(default)]
    pub max_prompt_tokens: i64,
    #[serde(default)]
    pub turn_count: i64,
    #[serde(default)]
    pub avg_turn_tokens: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSeries {
    #[serde(default)]
    pub points: Vec<UsagePoint>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePoint {
    #[serde(default)]
    pub period_start: String,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_creation_tokens: i64,
    #[serde(default)]
    pub call_count: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModels {
    #[serde(default)]
    pub models: Vec<UsageRow>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageAgents {
    #[serde(default)]
    pub agents: Vec<UsageRow>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRow {
    #[serde(default)]
    pub ref_id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_creation_tokens: i64,
    #[serde(default)]
    pub call_count: i64,
    #[serde(default)]
    pub max_prompt_tokens: i64,
    #[serde(default)]
    pub updated_at: String,
}

/// `GET /projects/:id/usage` breakdown (only the session rollups).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBreakdown {
    #[serde(default)]
    pub sessions: Vec<UsageRow>,
}

/// Per-session usage from `GET /sessions/:id/usage`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsageDto {
    #[serde(default)]
    pub summary: UsageSummary,
    #[serde(default)]
    pub turns: Vec<UsageRow>,
}

/// One file-tool mutation from `GET /sessions/:id/file-changes`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeDto {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub turn_id: String,
    #[serde(default)]
    pub call_id: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub op: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub diff: String,
    #[serde(default)]
    pub bytes: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangesDto {
    #[serde(default)]
    pub changes: Vec<FileChangeDto>,
}

/// Durable memory row from `GET /memories`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Table summary from `GET /tables`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableInfoDto {
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub table: String,
    #[serde(default)]
    pub count: i64,
}

/// Table row from `GET /tables/:table/rows`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableRowDto {
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub table: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub revision: u64,
}

/// Inline image attachment accepted by `POST /sessions` and `POST /turns`.
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentPayload {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub mime_type: String,
    pub data: String,
}

/// Work-owned provider connection backed by a models.dev v2 catalog shard.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub catalog_provider_id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub auth_method: String,
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub enterprise_url: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub models: Vec<ProviderModelDto>,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub upstream_model_id: String,
    #[serde(default)]
    pub generation: model_types::GenerationOptions,
    #[serde(default)]
    pub overrides: ModelOverrideDto,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOverrideDto {
    #[serde(default)]
    pub context_window: Option<i64>,
    #[serde(default)]
    pub max_input_tokens: Option<i64>,
    #[serde(default)]
    pub max_output_tokens: Option<i64>,
    #[serde(default)]
    pub supports_vision: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProviderDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub model_count: usize,
    #[serde(default)]
    pub auth_methods: Vec<ProviderAuthMethodDto>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuthMethodDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub available: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretStorageStatusDto {
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub fallback: bool,
    #[serde(default)]
    pub pending_migration: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelProvidersResponse {
    #[serde(default)]
    providers: Vec<ModelProviderDto>,
    #[serde(default)]
    secret_storage: Option<SecretStorageStatusDto>,
}

/// Environment / desktop sandbox status from `GET /environment/status`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentStatusDto {
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub novnc_url: String,
    #[serde(default)]
    pub desktop_width: i64,
    #[serde(default)]
    pub desktop_height: i64,
    #[serde(default)]
    pub degraded: bool,
    #[serde(default)]
    pub degraded_reason: String,
}

/// Enabled model and normalized metadata from `GET /models`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub provider_account: String,
    #[serde(default)]
    pub available_efforts: Vec<String>,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub context_window: i64,
    #[serde(default)]
    pub max_output_tokens: i64,
}

/// Git status for a project from `GET /projects/:id/git-changes`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChangesDto {
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub ahead: i64,
    #[serde(default)]
    pub behind: i64,
    #[serde(default)]
    pub has_remote: bool,
    #[serde(default)]
    pub changes: Vec<GitFileChangeDto>,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub code: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileChangeDto {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub orig_file: Option<String>,
    #[serde(default)]
    pub staged: bool,
}

/// Market catalog from `GET /market/catalog`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketCatalogDto {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub items: Vec<MarketListingDto>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketListingDto {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub version: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub source_id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub source_name: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub path: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub author: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub license: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub category: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub keywords: Vec<String>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub compatibility: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub updated_at: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub skill_deps: Vec<String>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub connector_deps: Vec<String>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub deps: std::collections::BTreeMap<String, String>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub uninstall_deps: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub installed: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSourceDto {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub platform: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub repo: String,
    #[serde(
        rename = "ref",
        default,
        deserialize_with = "crate::modules::dto::null_default"
    )]
    pub ref_: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub catalog_path: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorDepsRunDto {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub connector_id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub script: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub log: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub phase: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallMarketResultDto {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub source_id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub version: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub installed: Vec<String>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub deps_runs: Vec<ConnectorDepsRunDto>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub deps_script: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub deps_log: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallMarketResultDto {
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub cleanup_runs: Vec<ConnectorDepsRunDto>,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub cleanup_script: String,
    #[serde(default, deserialize_with = "crate::modules::dto::null_default")]
    pub cleanup_log: String,
}

/// Search config from `GET /search/config`.
#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchConfigDto {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub timeout_ms: i64,
    #[serde(default)]
    pub max_results: i64,
    #[serde(default)]
    pub proxy: String,
    #[serde(default)]
    pub user_agent: String,
    #[serde(default)]
    pub html_fallback: Option<bool>,
}

/// Remotes from `GET /projects/:id/git-remotes`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRemotesDto {
    #[serde(default)]
    pub remotes: Vec<GitRemoteDto>,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub code: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRemoteDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub fetch_url: String,
    #[serde(default)]
    pub push_url: String,
}

/// Credential status from `GET /git-credentials` (tokens never returned).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCredentialsDto {
    #[serde(default)]
    pub credentials: Vec<GitCredentialDto>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCredentialDto {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub has_token: bool,
}

/// Branch list from `GET /projects/:id/git-branches`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitBranchesDto {
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub branches: Vec<String>,
    #[serde(default)]
    pub error: String,
}

/// Unified diff from `GET /projects/:id/git-diff`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitDiffDto {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub staged: bool,
    #[serde(default)]
    pub patch: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub untracked: bool,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub code: String,
}

/// Cross-session activity from `GET /sessions/activity`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityDto {
    pub session_id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub running_turn_id: Option<String>,
    #[serde(default)]
    pub pending_approval_count: i64,
}

fn default_directory_access() -> String {
    "read_only".to_owned()
}

/// An additional directory a project Agent may access through its alias.
#[derive(Clone, Debug, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessibleDirectoryDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_directory_access")]
    pub access: String,
}

impl Default for AccessibleDirectoryDto {
    fn default() -> Self {
        Self {
            id: String::new(),
            alias: String::new(),
            path: String::new(),
            description: String::new(),
            access: default_directory_access(),
        }
    }
}

/// Project summary from `GET /projects`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDto {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub accessible_directories: Vec<AccessibleDirectoryDto>,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// Turn metadata from `GET /sessions/:id/turns`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnDto {
    pub id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub nested: bool,
}

/// Native presentation event adapted from the v2 session Timeline.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDto {
    #[serde(default)]
    pub seq: i64,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub created_at: Option<String>,
    /// Stable v2 Journal cursor. seq is only a local presentation ordering key.
    #[serde(default)]
    pub cursor: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineItemDto {
    id: String,
    cursor: String,
    session_id: String,
    run_id: String,
    #[serde(default)]
    turn_id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    occurred_at: i64,
    #[serde(default)]
    blocks: Vec<TimelineBlockDto>,
    #[serde(default)]
    payload: Option<serde_json::Value>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineBlockDto {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelinePageDto {
    #[serde(default)]
    items: Vec<TimelineItemDto>,
    #[serde(default)]
    page: TimelinePageInfoDto,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelinePageInfoDto {
    #[serde(default)]
    has_older: bool,
    #[serde(default)]
    older_cursor: Option<String>,
}

fn timeline_events(item: TimelineItemDto) -> Vec<EventDto> {
    let cursor = item.cursor.parse::<i64>().unwrap_or_default();
    let created_at = time::OffsetDateTime::from_unix_timestamp(item.occurred_at / 1_000_000)
        .ok()
        .and_then(|value| {
            value
                .format(&time::format_description::well_known::Rfc3339)
                .ok()
        });
    let base = EventDto {
        session_id: item.session_id,
        turn_id: (!item.turn_id.is_empty()).then_some(item.turn_id),
        run_id: (!item.run_id.is_empty()).then_some(item.run_id),
        created_at,
        cursor: item.cursor,
        ..Default::default()
    };
    let mut events = Vec::new();
    match item.kind.as_str() {
        "assistant" => {
            for block in item.blocks {
                let kind = match block.kind.as_str() {
                    "thinking" => "agent.thinking",
                    "text" => "agent.message",
                    _ => continue,
                };
                let index = if kind == "agent.thinking" { 0 } else { 1 };
                events.push(EventDto {
                    seq: cursor.saturating_mul(4).saturating_add(index),
                    kind: kind.into(),
                    payload: serde_json::json!({"text":block.text.unwrap_or_default()}),
                    ..base.clone()
                });
            }
        }
        "user" => events.push(EventDto {
            seq: cursor.saturating_mul(4),
            kind: "user.message".into(),
            payload: item.payload.unwrap_or_default(),
            ..base
        }),
        _ => events.push(EventDto {
            seq: cursor.saturating_mul(4),
            kind: item.kind,
            payload: item.payload.unwrap_or_default(),
            ..base
        }),
    }
    let _ = item.id;
    events
}

/// `POST /mcp/servers/:id/oauth/begin` result.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthBeginDto {
    #[serde(default)]
    pub authorize_url: String,
    #[serde(default)]
    pub state: String,
}

/// Queued user message from `GET /sessions/:id/pending`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingDto {
    pub id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub attachments: Vec<PendingAttachmentDto>,
}

/// Attachment metadata returned with a queued message. The payload bytes stay
/// on the backend; the queue only needs the file name.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingAttachmentDto {
    #[serde(default)]
    pub name: String,
}

#[derive(Deserialize)]
struct PendingList {
    #[serde(default)]
    pending: Vec<PendingDto>,
}

/// A project file or directory from `GET /projects/:id/files`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileNodeDto {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub size: i64,
}

/// File contents from `GET /projects/:id/files/content`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileContentDto {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub size: i64,
    /// Last modification time, milliseconds since the Unix epoch.
    #[serde(default)]
    pub modified: i64,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub revision: String,
}

/// Blocking client. Requests run on worker threads from the UI.
#[derive(Clone)]
pub struct Api {
    base: String,
    agent: ureq::Agent,
    stream_agent: ureq::Agent,
}

fn create_project_body(
    name: &str,
    directory: &str,
    accessible_directories: &[AccessibleDirectoryDto],
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "name": name,
        "accessibleDirectories": accessible_directories,
    });
    if !directory.trim().is_empty() {
        body["directory"] = serde_json::Value::String(directory.trim().to_owned());
    }
    body
}

impl Api {
    pub fn from_env() -> Self {
        let base = std::env::var("DQ_BACKEND_URL").unwrap_or_else(|_| {
            let port = std::env::var("DQ_BACKEND_PORT").unwrap_or_else(|_| "7801".to_owned());
            format!("http://127.0.0.1:{port}/api/v1")
        });
        Self::new(base)
    }

    pub fn new(base: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(4))
            .build();
        let stream_agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(4))
            .timeout_read(Duration::from_secs(3600))
            .build();
        Self {
            base: base.into().trim_end_matches('/').to_owned(),
            agent,
            stream_agent,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Typed GET for module pages that keep their DTOs local.
    pub fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        self.get(path)
    }

    /// POST without a body, for module actions such as reset / toggle / run.
    pub fn post_action(&self, path: &str) -> Result<(), String> {
        self.post_json(path, serde_json::json!({}))
    }

    pub fn sessions(&self) -> Result<Vec<SessionDto>, String> {
        self.sessions_by_archive(false)
    }

    pub fn sessions_by_archive(&self, archived: bool) -> Result<Vec<SessionDto>, String> {
        self.get(if archived {
            "/sessions?archived=true"
        } else {
            "/sessions"
        })
    }

    pub fn activity(&self) -> Result<Vec<ActivityDto>, String> {
        self.get("/sessions/activity")
    }

    pub fn projects(&self) -> Result<Vec<ProjectDto>, String> {
        self.get("/projects")
    }

    pub fn agents(&self) -> Result<Vec<AgentDto>, String> {
        self.get("/agents")
    }

    pub fn session_usage(&self, session_id: &str) -> Result<SessionUsageDto, String> {
        self.get(&format!("/sessions/{session_id}/usage"))
    }

    pub fn session_file_changes(&self, session_id: &str) -> Result<Vec<FileChangeDto>, String> {
        let response: FileChangesDto = self.get(&format!("/sessions/{session_id}/file-changes"))?;
        Ok(response.changes)
    }

    pub fn cancel_turn(&self, session_id: &str, turn_id: &str) -> Result<(), String> {
        self.delete_url(&format!("/sessions/{session_id}/turns/{turn_id}"))
    }

    pub fn fork_turn(
        &self,
        session_id: &str,
        turn_id: &str,
        command_id: &str,
        cursor: Option<String>,
    ) -> Result<SessionDto, String> {
        self.post_json_typed(
            &format!("/sessions/{session_id}/turns/{turn_id}/fork"),
            serde_json::json!({"commandId":command_id,"cursor":cursor}),
        )
    }

    pub fn pause_turn(&self, session_id: &str, turn_id: &str) -> Result<(), String> {
        self.post_action(&format!("/sessions/{session_id}/turns/{turn_id}/pause"))
    }
    pub fn retry_turn(&self, session_id: &str, turn_id: &str) -> Result<(), String> {
        self.post_action(&format!("/sessions/{session_id}/turns/{turn_id}/retry"))
    }
    pub fn resume_turn(&self, session_id: &str, turn_id: &str) -> Result<(), String> {
        self.post_action(&format!("/sessions/{session_id}/turns/{turn_id}/resume"))
    }

    pub fn memories(
        &self,
        project_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Result<Vec<MemoryDto>, String> {
        let mut path = String::from("/memories?allAgents=true");
        if let Some(project_id) = project_id {
            path.push_str(&format!("&projectId={}", encode_query(project_id)));
        }
        if let Some(agent_id) = agent_id {
            path.push_str(&format!("&agentId={}", encode_query(agent_id)));
        }
        self.get(&path)
    }

    pub fn tables(
        &self,
        project_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Result<Vec<TableInfoDto>, String> {
        let mut path = String::from("/tables");
        let mut query: Vec<String> = Vec::new();
        if let Some(project_id) = project_id {
            query.push(format!("projectId={}", encode_query(project_id)));
        }
        if let Some(agent_id) = agent_id {
            query.push(format!("agentId={}", encode_query(agent_id)));
        }
        if !query.is_empty() {
            path.push('?');
            path.push_str(&query.join("&"));
        }
        self.get(&path)
    }

    pub fn table_rows(
        &self,
        scope: &str,
        scope_id: &str,
        table: &str,
    ) -> Result<Vec<TableRowDto>, String> {
        self.get(&format!(
            "/tables/{}/rows?scope={}&scopeId={}&limit=100",
            encode_query(table),
            encode_query(scope),
            encode_query(scope_id)
        ))
    }

    pub fn delete_memory(&self, scope: &str, scope_id: &str, key: &str) -> Result<(), String> {
        self.delete_url(&format!(
            "/memories?scope={}&scopeId={}&key={}",
            encode_query(scope),
            encode_query(scope_id),
            encode_query(key)
        ))
    }

    // ------------------------------------------------------- git remotes

    pub fn git_remotes(&self, project_id: &str) -> Result<GitRemotesDto, String> {
        self.get(&format!("/projects/{project_id}/git-remotes"))
    }

    pub fn git_add_remote(
        &self,
        project_id: &str,
        name: &str,
        url: &str,
    ) -> Result<GitRemotesDto, String> {
        let url_endpoint = format!("{}/projects/{project_id}/git-remote/add", self.base);
        match self
            .agent
            .post(&url_endpoint)
            .send_json(serde_json::json!({ "name": name, "url": url }))
        {
            Ok(response) => response
                .into_json::<GitRemotesDto>()
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn git_credentials(&self) -> Result<GitCredentialsDto, String> {
        self.get("/git-credentials")
    }

    pub fn git_put_credential(
        &self,
        project_id: &str,
        host: &str,
        username: &str,
        token: &str,
    ) -> Result<(), String> {
        self.post_action_value(
            &format!("/projects/{project_id}/git-credentials"),
            serde_json::json!({ "host": host, "username": username, "token": token }),
        )
    }

    pub fn git_delete_credential(&self, host: &str) -> Result<(), String> {
        self.delete_url(&format!("/git-credentials?host={}", encode_query(host)))
    }

    // ------------------------------------------------------------- market

    pub fn market_catalog(&self) -> Result<MarketCatalogDto, String> {
        self.get("/market/catalog")
    }

    pub fn market_catalog_refresh(&self) -> Result<MarketCatalogDto, String> {
        self.get("/market/catalog?refresh=1")
    }

    pub fn market_sources(&self) -> Result<Vec<MarketSourceDto>, String> {
        self.get("/market/sources")
    }

    pub fn install_market(&self, source_id: &str, kind: &str, id: &str) -> Result<(), String> {
        self.install_market_overwrite(source_id, kind, id, false)
            .map(|_| ())
    }

    pub fn install_market_overwrite(
        &self,
        source_id: &str,
        kind: &str,
        id: &str,
        overwrite: bool,
    ) -> Result<InstallMarketResultDto, String> {
        self.post_json_typed(
            "/market/install",
            serde_json::json!({
                "sourceId": source_id,
                "kind": kind,
                "id": id,
                "overwrite": overwrite,
            }),
        )
    }

    pub fn search_config(&self) -> Result<SearchConfigDto, String> {
        self.get("/search/config")
    }

    pub fn put_search_config(&self, body: serde_json::Value) -> Result<(), String> {
        self.put_action("/search/config", body)
    }

    pub fn app_config(&self) -> Result<serde_json::Value, String> {
        self.get("/config")
    }

    pub fn put_app_config(&self, body: serde_json::Value) -> Result<serde_json::Value, String> {
        self.put_json_typed("/config", body)
    }

    pub fn download_environment_tar(
        &self,
        arch: &str,
        profile: &str,
    ) -> Result<serde_json::Value, String> {
        self.post_json_typed(
            "/environment/tar/download",
            serde_json::json!({ "arch": arch, "profile": profile }),
        )
    }

    // ------------------------------------------------------------- agents

    pub fn save_agent(&self, id: Option<&str>, body: serde_json::Value) -> Result<String, String> {
        match id {
            Some(id) => {
                self.put_action(&format!("/agents/{id}"), body)?;
                Ok(id.to_owned())
            }
            None => self.post_action_id("/agents", body),
        }
    }

    pub fn delete_agent(&self, id: &str) -> Result<(), String> {
        self.delete_url(&format!("/agents/{id}"))
    }

    // ------------------------------------------------------------- tables

    pub fn upsert_table_row(
        &self,
        scope: &str,
        scope_id: &str,
        table: &str,
        key: &str,
        data: serde_json::Value,
    ) -> Result<(), String> {
        self.put_action(
            &format!(
                "/tables/{}/rows/{}?scope={}&scopeId={}",
                encode_query(table),
                encode_query(key),
                encode_query(scope),
                encode_query(scope_id)
            ),
            serde_json::json!({ "data": data }),
        )
    }

    pub fn delete_table_row(
        &self,
        scope: &str,
        scope_id: &str,
        table: &str,
        key: &str,
    ) -> Result<(), String> {
        self.delete_url(&format!(
            "/tables/{}/rows/{}?scope={}&scopeId={}",
            encode_query(table),
            encode_query(key),
            encode_query(scope),
            encode_query(scope_id)
        ))
    }

    // ---------------------------------------------------------- ai review

    pub fn ai_review_diff(
        &self,
        session_id: &str,
        turn_id: &str,
        path: &str,
    ) -> Result<GitDiffDto, String> {
        self.get(&format!(
            "/sessions/{session_id}/ai-review/diff?turnId={}&path={}",
            encode_query(turn_id),
            encode_query(path)
        ))
    }

    pub fn ai_review_revert(
        &self,
        session_id: &str,
        turn_id: &str,
        path: &str,
    ) -> Result<(), String> {
        self.post_action_value(
            &format!("/sessions/{session_id}/turns/{turn_id}/ai-review/revert"),
            serde_json::json!({ "path": path }),
        )
    }

    pub fn ai_review_apply(
        &self,
        session_id: &str,
        turn_id: &str,
        path: &str,
        accept_all: bool,
        hunk_indexes: &[i64],
    ) -> Result<(), String> {
        self.post_action_value(
            &format!("/sessions/{session_id}/turns/{turn_id}/ai-review/apply-hunks"),
            serde_json::json!({
                "path": path,
                "acceptAll": accept_all,
                "hunkIndexes": hunk_indexes,
            }),
        )
    }

    pub fn create_snapshots(
        &self,
        session_id: &str,
        turn_id: &str,
        paths: &[String],
    ) -> Result<(), String> {
        self.post_action_value(
            &format!("/sessions/{session_id}/snapshots"),
            serde_json::json!({ "turnId": turn_id, "paths": paths }),
        )
    }

    pub fn turn_log_bytes(&self, session_id: &str, turn_id: &str) -> Result<Vec<u8>, String> {
        let url = format!("{}/sessions/{session_id}/turns/{turn_id}/log", self.base);
        self.download_bytes(&url)
    }
    pub fn session_export(&self, session_id: &str) -> Result<Vec<u8>, String> {
        self.download_bytes(&format!("{}/sessions/{session_id}/export", self.base))
    }
    fn download_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        match self.agent.get(url).call() {
            Ok(response) => {
                let mut bytes = Vec::new();
                response
                    .into_reader()
                    .read_to_end(&mut bytes)
                    .map_err(|error| format!("读取日志失败：{error}"))?;
                Ok(bytes)
            }
            Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code}")),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    // ---------------------------------------------------------- knowledge

    pub fn create_base(&self, name: &str, description: &str) -> Result<String, String> {
        self.post_action_id(
            "/knowledge/bases",
            serde_json::json!({ "name": name, "description": description }),
        )
    }

    pub fn update_base(&self, id: &str, name: &str, description: &str) -> Result<(), String> {
        self.put_action(
            &format!("/knowledge/bases/{id}"),
            serde_json::json!({ "name": name, "description": description }),
        )
    }

    pub fn delete_base(&self, id: &str) -> Result<(), String> {
        self.delete_url(&format!("/knowledge/bases/{id}"))
    }

    pub fn create_doc(&self, kb_id: &str, title: &str, content: &str) -> Result<String, String> {
        self.post_action_id(
            &format!("/knowledge/bases/{kb_id}/docs"),
            serde_json::json!({ "title": title, "content": content }),
        )
    }

    pub fn update_doc(&self, doc_id: &str, title: &str, content: &str) -> Result<(), String> {
        self.put_action(
            &format!("/knowledge/docs/{doc_id}"),
            serde_json::json!({ "title": title, "content": content }),
        )
    }

    pub fn delete_doc(&self, doc_id: &str) -> Result<(), String> {
        self.delete_url(&format!("/knowledge/docs/{doc_id}"))
    }

    // ------------------------------------------------------------- skills

    pub fn save_skill(&self, id: Option<&str>, body: serde_json::Value) -> Result<String, String> {
        match id {
            Some(id) => {
                self.put_action(&format!("/skills/{id}"), body)?;
                Ok(id.to_owned())
            }
            None => self.post_action_id("/skills", body),
        }
    }

    pub fn delete_skill(&self, id: &str) -> Result<(), String> {
        self.delete_url(&format!("/skills/{id}"))
    }

    pub fn import_skill(&self, path: &str) -> Result<String, String> {
        #[derive(Default, serde::Deserialize)]
        struct Imported {
            #[serde(default)]
            id: String,
        }
        #[derive(serde::Deserialize)]
        struct Response {
            #[serde(default)]
            skill: Imported,
        }
        let response: Response =
            self.post_json_typed("/skills/import", serde_json::json!({ "path": path }))?;
        Ok(response.skill.id)
    }

    pub fn skill_export_md(&self, id: &str) -> Result<String, String> {
        self.get_text(&format!("/skills/{id}/export"))
    }

    pub fn skill_files(&self, id: &str) -> Result<Vec<crate::modules::dto::SkillFile>, String> {
        self.get_json(&format!("/skills/{id}/files"))
    }

    pub fn skill_file_text(&self, id: &str, path: &str) -> Result<String, String> {
        let encoded = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(encode_query)
            .collect::<Vec<_>>()
            .join("/");
        self.get_text(&format!("/skills/{id}/files/{encoded}"))
    }

    pub fn save_skill_file(&self, id: &str, path: &str, content: &str) -> Result<(), String> {
        let encoded = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(encode_query)
            .collect::<Vec<_>>()
            .join("/");
        self.put_action(
            &format!("/skills/{id}/files/{encoded}"),
            serde_json::json!({ "content": content }),
        )
    }

    pub fn delete_skill_file(&self, id: &str, path: &str) -> Result<(), String> {
        let encoded = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(encode_query)
            .collect::<Vec<_>>()
            .join("/");
        self.delete_url(&format!("/skills/{id}/files/{encoded}"))
    }

    // ---------------------------------------------------------------- mcp

    pub fn begin_mcp_oauth(&self, id: &str) -> Result<McpOAuthBeginDto, String> {
        self.post_json_typed(
            &format!("/mcp/servers/{id}/oauth/begin"),
            serde_json::json!({}),
        )
    }

    pub fn complete_mcp_oauth(&self, id: &str, token: &str) -> Result<(), String> {
        self.complete_mcp_oauth_code(id, "", "", token)
    }

    pub fn complete_mcp_oauth_code(
        &self,
        id: &str,
        code: &str,
        state: &str,
        token: &str,
    ) -> Result<(), String> {
        self.post_action_value(
            &format!("/mcp/servers/{id}/oauth/complete"),
            serde_json::json!({
                "code": code,
                "state": state,
                "accessToken": token,
            }),
        )
    }

    pub fn uninstall_market_item(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<UninstallMarketResultDto, String> {
        self.uninstall_market_item_opts(kind, id, false, "")
    }

    pub fn uninstall_market_item_opts(
        &self,
        kind: &str,
        id: &str,
        run_cleanup: bool,
        source_id: &str,
    ) -> Result<UninstallMarketResultDto, String> {
        let mut body = serde_json::json!({ "kind": kind, "id": id, "runCleanup": run_cleanup });
        if !source_id.is_empty() {
            body["sourceId"] = serde_json::Value::String(source_id.to_owned());
        }
        self.post_json_typed("/market/uninstall", body)
    }

    pub fn save_mcp_server(
        &self,
        id: Option<&str>,
        body: serde_json::Value,
    ) -> Result<String, String> {
        match id {
            Some(id) => {
                self.put_action(&format!("/mcp/servers/{id}"), body)?;
                Ok(id.to_owned())
            }
            None => self.post_action_id("/mcp/servers", body),
        }
    }

    pub fn delete_mcp_server(&self, id: &str) -> Result<(), String> {
        self.delete_url(&format!("/mcp/servers/{id}"))
    }

    pub fn toggle_mcp_tool(&self, id: &str, tool: &str, enabled: bool) -> Result<(), String> {
        self.patch_action(
            &format!("/mcp/servers/{id}/tools/{}", encode_query(tool)),
            serde_json::json!({ "enabled": enabled }),
        )
    }

    // -------------------------------------------------------- file writes

    pub fn write_file(&self, project_id: &str, path: &str, content: &str) -> Result<(), String> {
        self.put_action(
            &format!("/projects/{project_id}/files/content"),
            serde_json::json!({ "path": path, "content": content }),
        )
    }

    /// Write a binary document from a base64 data URL.
    pub fn write_file_binary(
        &self,
        project_id: &str,
        path: &str,
        content: &str,
    ) -> Result<(), String> {
        self.put_action(
            &format!("/projects/{project_id}/files/content"),
            serde_json::json!({ "path": path, "content": content, "binary": true }),
        )
    }

    // ---------------------------------------------------------------- git

    pub fn git_stage(
        &self,
        project_id: &str,
        files: &[String],
        staged: bool,
    ) -> Result<GitChangesDto, String> {
        let url = format!("{}/projects/{project_id}/git-stage", self.base);
        match self
            .agent
            .post(&url)
            .send_json(serde_json::json!({ "files": files, "staged": staged }))
        {
            Ok(response) => response
                .into_json::<GitChangesDto>()
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn git_commit(&self, project_id: &str, message: &str) -> Result<(), String> {
        self.post_action_value(
            &format!("/projects/{project_id}/git-commit"),
            serde_json::json!({ "message": message }),
        )
    }

    pub fn git_checkout(&self, project_id: &str, branch: &str) -> Result<(), String> {
        self.post_action_value(
            &format!("/projects/{project_id}/git-checkout"),
            serde_json::json!({ "branch": branch }),
        )
    }

    pub fn git_branches(&self, project_id: &str) -> Result<GitBranchesDto, String> {
        self.get(&format!("/projects/{project_id}/git-branches"))
    }

    pub fn patch_session(&self, session_id: &str, body: serde_json::Value) -> Result<(), String> {
        self.patch_action(&format!("/sessions/{session_id}"), body)
    }

    pub fn patch_action(&self, path: &str, body: serde_json::Value) -> Result<(), String> {
        self.patch_json(path, body)
    }

    pub fn put_value(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.put_json_typed(path, body)
    }

    pub fn post_value(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.post_json_typed(path, body)
    }

    pub fn put_action(&self, path: &str, body: serde_json::Value) -> Result<(), String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.put(&url).send_json(body) {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    fn put_json_typed<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.put(&url).send_json(body) {
            Ok(response) => response
                .into_json::<T>()
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, response)) => {
                let detail = response.into_string().unwrap_or_default();
                Err(format!("HTTP {code} {detail}"))
            }
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn toggle_model(
        &self,
        provider_id: &str,
        model_name: &str,
        enabled: bool,
    ) -> Result<(), String> {
        self.patch_action(
            &format!(
                "/model-providers/{}/models/{}",
                encode_query(provider_id),
                encode_query(model_name)
            ),
            serde_json::json!({ "enabled": enabled }),
        )
    }

    pub fn save_model_provider(
        &self,
        provider_id: &str,
        input: &ModelProviderInput<'_>,
    ) -> Result<ModelProviderDto, String> {
        self.put_json_typed(
            &format!("/model-providers/{}", encode_query(provider_id)),
            input.body(),
        )
    }

    pub fn delete_model_provider(&self, provider_id: &str) -> Result<(), String> {
        self.delete_url(&format!("/model-providers/{}", encode_query(provider_id)))
    }

    pub fn refresh_model_provider(&self, provider_id: &str) -> Result<CatalogModelsDto, String> {
        let response: CatalogModelsDto = self.post_json_typed(
            &format!(
                "/model-providers/{}/refresh-models",
                encode_query(provider_id)
            ),
            serde_json::json!({}),
        )?;
        Ok(response)
    }

    pub fn fetch_catalog_models(
        &self,
        catalog_provider_id: &str,
    ) -> Result<CatalogModelsDto, String> {
        let response: CatalogModelsDto = self.get(&format!(
            "/model-catalog/providers/{}/models",
            encode_query(catalog_provider_id)
        ))?;
        Ok(response)
    }

    pub fn save_automation(
        &self,
        id: Option<&str>,
        body: serde_json::Value,
    ) -> Result<crate::modules::dto::Automation, String> {
        match id {
            Some(id) => self.put_json_typed(&format!("/automations/{id}"), body),
            None => self.post_json_typed("/automations", body),
        }
    }

    pub fn run_automation(&self, id: &str) -> Result<crate::modules::dto::Automation, String> {
        self.post_json_typed(&format!("/automations/{id}/run"), serde_json::json!({}))
    }

    pub fn toggle_automation(&self, id: &str) -> Result<crate::modules::dto::Automation, String> {
        self.post_json_typed(&format!("/automations/{id}/toggle"), serde_json::json!({}))
    }

    pub fn delete_automation(&self, id: &str) -> Result<(), String> {
        self.delete_url(&format!("/automations/{id}"))
    }

    fn post_action_value(&self, path: &str, body: serde_json::Value) -> Result<(), String> {
        self.post_json(path, body)
    }

    /// POST that returns the created record id.
    fn post_action_id(&self, path: &str, body: serde_json::Value) -> Result<String, String> {
        let value: serde_json::Value = self.post_json_typed(path, body)?;
        Ok(value
            .get("id")
            .and_then(|id| id.as_str())
            .unwrap_or_default()
            .to_owned())
    }

    pub fn model_provider_settings(
        &self,
    ) -> Result<(Vec<ModelProviderDto>, Option<SecretStorageStatusDto>), String> {
        let response = self.get::<ModelProvidersResponse>("/model-providers")?;
        Ok((response.providers, response.secret_storage))
    }

    pub fn model_providers(&self) -> Result<Vec<ModelProviderDto>, String> {
        self.model_provider_settings().map(|settings| settings.0)
    }

    pub fn model_catalog(&self) -> Result<Vec<CatalogProviderDto>, String> {
        self.get("/model-catalog/providers")
    }

    pub fn environment_status(&self) -> Result<EnvironmentStatusDto, String> {
        self.get("/environment/status")
    }

    pub fn models(&self) -> Result<Vec<ModelDto>, String> {
        self.get("/models")
    }

    /// Create a session with its first message. The backend starts the first
    /// turn in the background.
    pub fn create_session(
        &self,
        content: &str,
        project_id: Option<&str>,
        agent_id: &str,
        model_id: &str,
        attachments: &[AttachmentPayload],
    ) -> Result<SessionDto, String> {
        let mut body = serde_json::json!({ "content": content });
        if !attachments.is_empty() {
            body["attachments"] = serde_json::to_value(attachments).unwrap_or_default();
        }
        if let Some(project_id) = project_id {
            body["projectId"] = serde_json::Value::String(project_id.to_owned());
        }
        if !agent_id.is_empty() {
            body["agentId"] = serde_json::Value::String(agent_id.to_owned());
        }
        if !model_id.is_empty() {
            body["modelId"] = serde_json::Value::String(model_id.to_owned());
        }
        self.post_json_typed("/sessions", body)
    }

    fn post_json_typed<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.post(&url).send_json(body) {
            Ok(response) => response
                .into_json::<T>()
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, response)) => {
                let detail = response.into_string().unwrap_or_default();
                Err(format!("HTTP {code} {detail}"))
            }
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn turns(&self, session_id: &str) -> Result<Vec<TurnDto>, String> {
        self.get(&format!("/sessions/{session_id}/turns"))
    }

    /// Timeline history, adapted into native presentation events. Older pages
    /// are prepended through opaque cursors without parsing them in the UI.
    pub fn events(&self, session_id: &str) -> Result<Vec<EventDto>, String> {
        let mut before = String::new();
        let mut pages: Vec<Vec<TimelineItemDto>> = Vec::new();
        for _ in 0..4 {
            let url = if before.is_empty() {
                format!(
                    "{}/sessions/{session_id}/timeline?limit=500",
                    self.v2_base()
                )
            } else {
                format!(
                    "{}/sessions/{session_id}/timeline?limit=500&before={before}",
                    self.v2_base()
                )
            };
            let page = match self.agent.get(&url).call() {
                Ok(response) => response
                    .into_json::<TimelinePageDto>()
                    .map_err(|error| format!("解析响应失败：{error}"))?,
                Err(ureq::Error::Status(code, _)) => return Err(format!("HTTP {code}")),
                Err(ureq::Error::Transport(error)) => {
                    return Err(format!("无法连接后端：{error}"));
                }
            };
            let older = page
                .page
                .older_cursor
                .filter(|_| page.page.has_older)
                .filter(|cursor| cursor != &before);
            pages.push(page.items);
            let Some(older) = older else {
                break;
            };
            before = older;
        }
        Ok(pages
            .into_iter()
            .rev()
            .flatten()
            .flat_map(timeline_events)
            .collect())
    }

    pub fn pending(&self, session_id: &str) -> Result<Vec<PendingDto>, String> {
        self.get(&format!("/sessions/{session_id}/pending"))
    }

    pub fn enqueue_pending(
        &self,
        session_id: &str,
        content: &str,
        agent_id: &str,
        model_id: &str,
        attachments: &[AttachmentPayload],
    ) -> Result<(), String> {
        let mut body = serde_json::json!({ "content": content });
        if !agent_id.is_empty() {
            body["agentId"] = serde_json::Value::String(agent_id.to_owned());
        }
        if !model_id.is_empty() {
            body["modelId"] = serde_json::Value::String(model_id.to_owned());
        }
        if !attachments.is_empty() {
            body["attachments"] = serde_json::to_value(attachments).unwrap_or_default();
        }
        self.post_json(&format!("/sessions/{session_id}/pending"), body)
    }

    pub fn update_pending(&self, session_id: &str, id: &str, content: &str) -> Result<(), String> {
        self.patch_json(
            &format!("/sessions/{session_id}/pending/{id}"),
            serde_json::json!({ "content": content }),
        )
    }

    pub fn reorder_pending(
        &self,
        session_id: &str,
        ids: &[String],
    ) -> Result<Vec<PendingDto>, String> {
        let url = format!("{}/sessions/{session_id}/pending/order", self.base);
        match self
            .agent
            .put(&url)
            .send_json(serde_json::json!({ "ids": ids }))
        {
            Ok(response) => response
                .into_json::<Vec<PendingDto>>()
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn delete_pending(&self, session_id: &str, id: &str) -> Result<(), String> {
        let url = format!("{}/sessions/{session_id}/pending/{id}", self.base);
        match self.agent.delete(&url).call() {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn clear_pending(&self, session_id: &str) -> Result<(), String> {
        self.post_json(
            &format!("/sessions/{session_id}/pending/clear"),
            serde_json::json!({}),
        )
    }

    pub fn steer_pending(&self, session_id: &str, id: &str) -> Result<Vec<PendingDto>, String> {
        let url = format!("{}/sessions/{session_id}/pending/{id}/steer", self.base);
        match self.agent.post(&url).send_json(serde_json::json!({})) {
            Ok(response) => response
                .into_json::<PendingList>()
                .map(|list| list.pending)
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    fn post_json(&self, path: &str, body: serde_json::Value) -> Result<(), String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.post(&url).send_json(body) {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    /// Start a turn with the existing `/turns` endpoint. The engine is
    /// untouched; this is the same request shape the server expects.
    pub fn send_message(
        &self,
        session_id: &str,
        text: &str,
        attachments: &[AttachmentPayload],
        agent_id: &str,
        model_id: &str,
    ) -> Result<(), String> {
        let url = format!("{}/sessions/{session_id}/turns", self.base);
        let mut body = serde_json::json!({ "userInput": text });
        if !attachments.is_empty() {
            body["attachments"] = serde_json::to_value(attachments).unwrap_or_default();
        }
        if !agent_id.is_empty() {
            body["agentId"] = serde_json::Value::String(agent_id.to_owned());
        }
        if !model_id.is_empty() {
            body["modelId"] = serde_json::Value::String(model_id.to_owned());
        }
        match self.agent.post(&url).send_json(body) {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => {
                let detail = response.into_string().unwrap_or_else(|_| String::new());
                Err(format!("HTTP {code} {detail}"))
            }
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn list_files(&self, project_id: &str, path: &str) -> Result<Vec<FileNodeDto>, String> {
        let suffix = if path.is_empty() {
            String::new()
        } else {
            format!("?path={}", encode_query(path))
        };
        self.get(&format!("/projects/{project_id}/files{suffix}"))
    }

    pub fn set_session_archived(&self, session_id: &str, archived: bool) -> Result<(), String> {
        self.patch_json(
            &format!("/sessions/{session_id}"),
            serde_json::json!({ "archived": archived }),
        )
    }

    pub fn delete_session(&self, session_id: &str) -> Result<(), String> {
        self.delete_url(&format!("/sessions/{session_id}"))
    }

    pub fn create_project(
        &self,
        name: &str,
        directory: &str,
        accessible_directories: &[AccessibleDirectoryDto],
    ) -> Result<ProjectDto, String> {
        self.post_json_typed(
            "/projects",
            create_project_body(name, directory, accessible_directories),
        )
    }

    pub fn rename_project(&self, project_id: &str, name: &str) -> Result<(), String> {
        self.patch_json(
            &format!("/projects/{project_id}"),
            serde_json::json!({ "name": name }),
        )
    }

    pub fn delete_project(&self, project_id: &str) -> Result<(), String> {
        self.delete_url(&format!("/projects/{project_id}"))
    }

    fn patch_json(&self, path: &str, body: serde_json::Value) -> Result<(), String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.patch(&url).send_json(body) {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    fn delete_url(&self, path: &str) -> Result<(), String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.delete(&url).call() {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    pub fn git_changes(&self, project_id: &str) -> Result<GitChangesDto, String> {
        self.get(&format!("/projects/{project_id}/git-changes"))
    }

    pub fn git_diff(
        &self,
        project_id: &str,
        path: &str,
        staged: bool,
    ) -> Result<GitDiffDto, String> {
        self.get(&format!(
            "/projects/{project_id}/git-diff?path={}&staged={}",
            encode_query(path),
            if staged { 1 } else { 0 }
        ))
    }

    pub fn raw_file_url(&self, project_id: &str, path: &str) -> String {
        let encoded = path
            .split('/')
            .map(encode_query)
            .collect::<Vec<_>>()
            .join("/");
        format!("{}/projects/{project_id}/raw/{encoded}", self.base)
    }

    pub fn workbench_url(&self, plugin_id: &str, workbench_id: &str, entry: &str) -> String {
        let entry = entry
            .split('/')
            .map(encode_query)
            .collect::<Vec<_>>()
            .join("/");
        format!(
            "{}/plugins/{}/workbenches/{workbench_id}/{entry}",
            self.base,
            encode_query(plugin_id),
        )
    }

    pub fn workbench_asset_bytes(
        &self,
        plugin_id: &str,
        workbench_id: &str,
        path: &str,
    ) -> Result<Vec<u8>, String> {
        let path = path
            .split('/')
            .map(encode_query)
            .collect::<Vec<_>>()
            .join("/");
        self.download_bytes(&format!(
            "{}/plugins/{}/workbenches/{workbench_id}/{path}",
            self.base,
            encode_query(plugin_id),
        ))
    }

    pub fn read_file(&self, project_id: &str, path: &str) -> Result<FileContentDto, String> {
        self.get(&format!(
            "/projects/{project_id}/files/content?path={}",
            encode_query(path)
        ))
    }

    /// Approve or reject a permission request.
    pub fn decide_approval(
        &self,
        approval_id: &str,
        approved: bool,
        scope: &str,
    ) -> Result<(), String> {
        let url = format!("{}/approvals/{approval_id}/decide", self.base);
        let body = serde_json::json!({ "approved": approved, "scope": scope });
        match self.agent.post(&url).send_json(body) {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    /// Resolve an `ask_user` request with a free-text answer.
    pub fn resolve_ask(&self, ask_id: &str, answer: &str) -> Result<(), String> {
        let url = format!("{}/asks/{ask_id}/resolve", self.base);
        let body = serde_json::json!({ "answer": answer });
        match self.agent.post(&url).send_json(body) {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, response)) => Err(format!(
                "HTTP {code} {}",
                response.into_string().unwrap_or_default()
            )),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    /// Subscribe to the session SSE stream. Blocks; call from a worker thread
    /// and flip `cancel` to stop.
    pub fn stream_events(
        &self,
        session_id: &str,
        since: i64,
        cancel: &AtomicBool,
        mut on_event: impl FnMut(EventDto),
    ) -> Result<(), String> {
        let url = format!(
            "{}/sessions/{session_id}/timeline/stream?after={since}",
            self.v2_base()
        );
        let response = self
            .stream_agent
            .get(&url)
            .set("Accept", "text/event-stream")
            .call()
            .map_err(|error| format!("SSE 连接失败：{error}"))?;
        let reader = BufReader::new(response.into_reader());
        let mut data = String::new();
        for line in reader.lines() {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let line = line.map_err(|error| format!("SSE 读取失败：{error}"))?;
            if line.is_empty() {
                if !data.is_empty() {
                    if let Ok(item) = serde_json::from_str::<TimelineItemDto>(&data) {
                        for event in timeline_events(item) {
                            on_event(event);
                        }
                    }
                    data.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.trim_start());
            }
        }
        Ok(())
    }

    fn v2_base(&self) -> String {
        self.base
            .strip_suffix("/api/v1")
            .map(|base| format!("{base}/api/v2"))
            .unwrap_or_else(|| self.base.clone())
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.get(&url).call() {
            Ok(response) => response
                .into_json::<T>()
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code}")),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }

    fn get_text(&self, path: &str) -> Result<String, String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.get(&url).call() {
            Ok(response) => response
                .into_string()
                .map_err(|error| format!("读取响应失败：{error}")),
            Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code}")),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModelsDto {
    #[serde(default)]
    pub models: Vec<ProviderModelDto>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub retrieved_at: String,
}

/// Fields shared by models.dev-backed provider connection saves.
pub struct ModelProviderInput<'a> {
    pub catalog_provider_id: &'a str,
    pub protocol: &'a str,
    pub name: &'a str,
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub models: &'a [ProviderModelDto],
}

impl ModelProviderInput<'_> {
    fn body(&self) -> serde_json::Value {
        let mut body = serde_json::json!({
            "catalogProviderId": self.catalog_provider_id,
            "name": self.name,
            "authMethod": "api-key",
            "models": self.models,
        });
        if !self.protocol.trim().is_empty() {
            body["protocol"] = serde_json::Value::String(self.protocol.trim().to_owned());
        }
        if !self.base_url.trim().is_empty() {
            body["baseUrl"] = serde_json::Value::String(self.base_url.trim().to_owned());
        }
        if !self.api_key.trim().is_empty() {
            body["apiKey"] = serde_json::Value::String(self.api_key.trim().to_owned());
        }
        body
    }
}

pub(crate) fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~' | '/') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Best-effort text for an event payload.
pub fn payload_text(value: &serde_json::Value) -> Option<String> {
    for key in ["text", "summary", "content", "message", "detail", "delta"] {
        if let Some(text) = value.get(key).and_then(serde_json::Value::as_str) {
            if !text.trim().is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    let data = value.get("data")?;
    for key in ["text", "summary", "content", "message"] {
        if let Some(text) = data.get(key).and_then(serde_json::Value::as_str) {
            if !text.trim().is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_attachment_payload_for_camel_case_api() {
        let payload = AttachmentPayload {
            kind: "image".to_owned(),
            name: "shot.png".to_owned(),
            mime_type: "image/png".to_owned(),
            data: "Zm9v".to_owned(),
        };
        let value = serde_json::to_value([payload]).unwrap();
        assert_eq!(value[0]["type"], "image");
        assert_eq!(value[0]["name"], "shot.png");
        assert_eq!(value[0]["mimeType"], "image/png");
        assert_eq!(value[0]["data"], "Zm9v");
    }

    #[test]
    fn model_provider_response_reads_secret_storage_without_keys() {
        let response: ModelProvidersResponse = serde_json::from_str(
            r#"{"providers":[],"secretStorage":{"backend":"system-keychain","fallback":false,"pendingMigration":2}}"#,
        )
        .expect("provider settings");
        let status = response.secret_storage.unwrap();
        assert_eq!(status.backend, "system-keychain");
        assert!(!status.fallback);
        assert_eq!(status.pending_migration, 2);
    }

    #[test]
    fn catalog_models_read_camel_case_base_url() {
        let dto: CatalogModelsDto = serde_json::from_str(
            r#"{"models":[],"baseUrl":"https://api.example.com","stale":false,"retrievedAt":"2026-12-25T00:00:00Z"}"#,
        )
        .expect("catalog models");
        assert_eq!(dto.base_url, "https://api.example.com");
        assert_eq!(dto.retrieved_at, "2026-12-25T00:00:00Z");
    }

    #[test]
    fn enabled_model_reads_max_output_tokens() {
        let dto: ModelDto = serde_json::from_str(
            r#"{"id":"demo","name":"Demo","providerName":"Work DeepSeek","providerAccount":"Personal","maxOutputTokens":8192,"contextWindow":128000}"#,
        )
        .expect("enabled model");
        assert_eq!(dto.provider_name, "Work DeepSeek");
        assert_eq!(dto.provider_account, "Personal");
        assert_eq!(dto.max_output_tokens, 8192);
        assert_eq!(dto.context_window, 128000);
    }

    #[test]
    fn mcp_oauth_begin_reads_authorize_url_and_state() {
        let dto: McpOAuthBeginDto = serde_json::from_str(
            r#"{"authorizeUrl":"https://example.com/oauth?state=abc","state":"abc"}"#,
        )
        .expect("oauth begin");
        assert_eq!(dto.authorize_url, "https://example.com/oauth?state=abc");
        assert_eq!(dto.state, "abc");
    }

    #[test]
    fn pending_message_keeps_agent_model_and_attachments() {
        let dto: PendingDto = serde_json::from_str(
            r#"{"id":"p1","content":"go","agentId":"team","modelId":"demo","attachments":[{"name":"shot.png","mimeType":"image/png"}]}"#,
        )
        .expect("pending");
        assert_eq!(dto.agent_id, "team");
        assert_eq!(dto.model_id, "demo");
        assert_eq!(dto.attachments[0].name, "shot.png");
    }

    #[test]
    fn project_accessible_directories_deserialize_and_default() {
        let project: ProjectDto = serde_json::from_str(
            r#"{"id":"p1","name":"Demo","directory":"/work","accessibleDirectories":[{"id":"d1","alias":"docs","path":"/docs","description":"Reference","access":"read_write"}]}"#,
        )
        .expect("project with accessible directories");
        assert_eq!(project.accessible_directories.len(), 1);
        let directory = &project.accessible_directories[0];
        assert_eq!(directory.alias, "docs");
        assert_eq!(directory.path, "/docs");
        assert_eq!(directory.description, "Reference");
        assert_eq!(directory.access, "read_write");

        let legacy: ProjectDto = serde_json::from_str(r#"{"id":"p2"}"#).expect("legacy project");
        assert!(legacy.accessible_directories.is_empty());
        assert_eq!(AccessibleDirectoryDto::default().access, "read_only");
    }

    #[test]
    fn create_project_body_includes_accessible_directories() {
        let directories = [AccessibleDirectoryDto {
            id: "d1".to_owned(),
            alias: "docs".to_owned(),
            path: "/docs".to_owned(),
            description: "Reference".to_owned(),
            access: "read_write".to_owned(),
        }];
        let body = create_project_body("Demo", " /work ", &directories);
        assert_eq!(
            body,
            serde_json::json!({
                "name": "Demo",
                "directory": "/work",
                "accessibleDirectories": [{
                    "id": "d1",
                    "alias": "docs",
                    "path": "/docs",
                    "description": "Reference",
                    "access": "read_write"
                }]
            })
        );

        let empty = create_project_body("Demo", "", &[]);
        assert_eq!(empty["accessibleDirectories"], serde_json::json!([]));
        assert!(empty.get("directory").is_none());
    }
}
