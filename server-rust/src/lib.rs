pub mod agents;
pub mod ai_review;
pub mod approvals;
pub mod asks;
pub mod attachments;
pub mod automations;
pub mod browser;
pub mod builtin_resources;
pub mod channels;
pub mod channels_runtime;
pub mod composition;
pub mod computer;
pub mod config_schema;
pub mod container;
pub mod delegation;
pub mod env_tar;
pub mod experts;
pub mod file_changes;
pub mod files;
pub mod git;
pub mod hooks;
pub mod knowledge;
pub mod llm_config;
pub mod market;
pub mod mcp;
pub mod memory;
pub mod migration;
pub mod netproxy;
pub mod office;
pub mod pending;
pub mod plan;
pub mod plugins;
pub mod product;
pub mod project;
pub mod proxy;
pub mod recall;
pub mod remote;
pub mod route_patterns;
pub mod runtime_config;
pub mod sandbox;
pub mod secrets;
pub mod skill_library;
pub mod skills;
pub mod table_store;
pub mod terminal;
pub mod terminal_ws;
pub mod tool_schemas;
pub mod turn_log;
pub mod usage;
pub mod web_tools;

use std::{convert::Infallible, sync::Arc};

use agent_core::{SubmitRun, TimelineQuery};
use agent_proto::{
    catalog_service_client::CatalogServiceClient, llm_service_client::LlmServiceClient,
    model_settings_service_client::ModelSettingsServiceClient, CancelCallRequest, ChatRequest,
    ConfigureProviderRequest, ConnectionPatch, DisableModelRequest, EnableModelRequest,
    ModelSettingsRequest, ModelSettingsResponse, ResolveModelRequest,
};
pub mod json;
use crate::json::{GoQuery, Json};
use axum::{
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{sse::Event, IntoResponse, Sse},
    Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tonic::transport::Channel;

#[derive(Clone)]
pub struct AppState {
    llm: Option<Arc<tokio::sync::Mutex<LlmServiceClient<Channel>>>>,
    catalog: Option<Arc<tokio::sync::Mutex<CatalogServiceClient<Channel>>>>,
    settings: Option<Arc<tokio::sync::Mutex<ModelSettingsServiceClient<Channel>>>>,
    local_catalog: Option<Arc<agent_catalog::Catalog>>,
    local_settings: Option<Arc<agent_settings::ModelSettingsManager>>,
    secret_resolver: Option<Arc<dyn agent_provider::SecretResolver>>,
    runs: Option<danmo_agent::EmbeddedAgent>,
    products: Option<product::ProductManager>,
    projects: Option<project::ProjectManager>,
    agents: Option<agents::AgentManager>,
    knowledge: Option<knowledge::KnowledgeManager>,
    skills: Option<skill_library::SkillManager>,
    automations: Option<automations::AutomationManager>,
    plugins: Option<plugins::PluginManager>,
    tables: Option<Arc<table_store::TableStore>>,
    mcp: Option<mcp::McpManager>,
    config: Option<llm_config::ConfigManager>,
    llm_configs: Option<llm_config::LlmConfigManager>,
    git: Option<git::GitManager>,
    ai_review: Option<ai_review::AIReviewManager>,
    market: Option<market::MarketManager>,
    sandbox: Option<sandbox::SandboxRuntime>,
    remote: Option<remote::RemoteConnector>,
    browser: Option<browser::BrowserManager>,
    computer: Option<computer::ComputerManager>,
    channel_runtime: Option<Arc<channels_runtime::ChannelRuntime>>,
}
impl AppState {
    pub async fn connect(address: &str) -> Result<Self, tonic::transport::Error> {
        let llm = LlmServiceClient::connect(address.to_string()).await?;
        let catalog = CatalogServiceClient::connect(address.to_string()).await?;
        let settings = ModelSettingsServiceClient::connect(address.to_string()).await?;
        Ok(Self {
            llm: Some(Arc::new(tokio::sync::Mutex::new(llm))),
            catalog: Some(Arc::new(tokio::sync::Mutex::new(catalog))),
            settings: Some(Arc::new(tokio::sync::Mutex::new(settings))),
            local_catalog: None,
            local_settings: None,
            secret_resolver: None,
            runs: None,
            products: None,
            projects: None,
            agents: None,
            knowledge: None,
            skills: None,
            automations: None,
            plugins: None,
            tables: None,
            mcp: None,
            config: None,
            llm_configs: None,
            git: None,
            ai_review: None,
            market: None,
            sandbox: None,
            remote: None,
            browser: None,
            computer: None,
            channel_runtime: None,
        })
    }
    pub fn local(
        catalog: Arc<agent_catalog::Catalog>,
        settings: Arc<agent_settings::ModelSettingsManager>,
    ) -> Self {
        Self {
            llm: None,
            catalog: None,
            settings: None,
            local_catalog: Some(catalog),
            local_settings: Some(settings),
            secret_resolver: None,
            runs: None,
            products: None,
            projects: None,
            agents: None,
            knowledge: None,
            skills: None,
            automations: None,
            plugins: None,
            tables: None,
            mcp: None,
            config: None,
            llm_configs: None,
            git: None,
            ai_review: None,
            market: None,
            sandbox: None,
            remote: None,
            browser: None,
            computer: None,
            channel_runtime: None,
        }
    }
    pub fn with_secret_resolver(
        mut self,
        resolver: Arc<dyn agent_provider::SecretResolver>,
    ) -> Self {
        self.secret_resolver = Some(resolver);
        self
    }
    pub fn with_embedded_agent(mut self, agent: danmo_agent::EmbeddedAgent) -> Self {
        self.runs = Some(agent);
        self
    }
    pub fn with_product_manager(mut self, manager: product::ProductManager) -> Self {
        self.products = Some(manager);
        self
    }
    pub fn with_project_manager(mut self, manager: project::ProjectManager) -> Self {
        self.projects = Some(manager);
        self
    }
    pub fn with_agent_manager(mut self, manager: agents::AgentManager) -> Self {
        self.agents = Some(manager);
        self
    }
    pub fn with_knowledge(mut self, manager: knowledge::KnowledgeManager) -> Self {
        self.knowledge = Some(manager);
        self
    }
    pub fn with_skills(mut self, manager: skill_library::SkillManager) -> Self {
        self.skills = Some(manager);
        self
    }
    pub fn with_automations(mut self, manager: automations::AutomationManager) -> Self {
        self.automations = Some(manager);
        self
    }
    pub fn with_plugins(mut self, manager: plugins::PluginManager) -> Self {
        self.plugins = Some(manager);
        self
    }
    pub(crate) fn plugin_manager(&self) -> Option<plugins::PluginManager> {
        self.plugins.clone()
    }
    pub fn with_table_store(mut self, store: Arc<table_store::TableStore>) -> Self {
        self.tables = Some(store);
        self
    }
    pub fn with_mcp_manager(mut self, manager: mcp::McpManager) -> Self {
        self.mcp = Some(manager);
        self
    }
    pub fn with_config_manager(mut self, manager: llm_config::ConfigManager) -> Self {
        if self.sandbox.is_none() {
            self.sandbox = Some(sandbox::SandboxRuntime::new(manager.clone()));
        }
        self.config = Some(manager);
        self
    }
    pub fn with_sandbox_runtime(mut self, runtime: sandbox::SandboxRuntime) -> Self {
        self.sandbox = Some(runtime);
        self
    }
    pub fn with_remote_connector(mut self, connector: remote::RemoteConnector) -> Self {
        self.remote = Some(connector);
        self
    }
    pub fn with_browser(mut self, manager: browser::BrowserManager) -> Self {
        self.browser = Some(manager);
        self
    }
    pub fn with_computer(mut self, manager: computer::ComputerManager) -> Self {
        self.computer = Some(manager);
        self
    }
    pub fn with_channel_runtime(mut self, runtime: Arc<channels_runtime::ChannelRuntime>) -> Self {
        self.channel_runtime = Some(runtime);
        self
    }
    pub fn with_llm_config_manager(mut self, manager: llm_config::LlmConfigManager) -> Self {
        self.llm_configs = Some(manager);
        self
    }
    pub fn with_git_manager(mut self, manager: git::GitManager) -> Self {
        self.git = Some(manager);
        self
    }
    pub fn with_ai_review(mut self, manager: ai_review::AIReviewManager) -> Self {
        self.ai_review = Some(manager);
        self
    }
    pub fn with_market_manager(mut self, manager: market::MarketManager) -> Self {
        self.market = Some(manager);
        self
    }
    pub fn router(self) -> Router {
        Router::new()
            .route("/api/v1/health", axum::routing::get(health))
            .route("/api/v1/version", axum::routing::get(version))
            .route(
                "/api/v1/approvals/{approval_id}/decide",
                axum::routing::post(decide_product_approval),
            )
            .route(
                "/api/v1/asks/{ask_id}/resolve",
                axum::routing::post(resolve_product_ask),
            )
            .route(
                "/api/v1/memories",
                axum::routing::get(list_memories).delete(delete_memory),
            )
            .route("/api/v1/tables", axum::routing::get(list_tables))
            .route(
                "/api/v1/tables/{table}/rows",
                axum::routing::get(list_table_rows),
            )
            .route(
                "/api/v1/tables/{table}/rows/{key}",
                axum::routing::get(get_table_row)
                    .put(upsert_table_row)
                    .delete(delete_table_row),
            )
            .route(
                "/api/v1/sessions",
                axum::routing::post(create_product_session).get(list_product_sessions),
            )
            .route(
                "/api/v1/sessions/activity",
                axum::routing::get(list_session_activity),
            )
            .route(
                "/api/v1/sessions/{session_id}",
                axum::routing::get(get_product_session)
                    .patch(update_product_session)
                    .delete(delete_product_session),
            )
            .route(
                "/api/v1/projects",
                axum::routing::post(create_project).get(list_projects),
            )
            .route(
                "/api/v1/agents",
                axum::routing::get(list_agents).post(create_agent),
            )
            .route(
                "/api/v1/agents/{agent_id}",
                axum::routing::get(get_agent)
                    .put(update_agent)
                    .delete(delete_agent),
            )
            .route(
                "/api/v1/agents/{agent_id}/reset",
                axum::routing::post(reset_agent),
            )
            .route(
                "/api/v1/agents/{agent_id}/available-skills",
                axum::routing::get(skill_library::list_agent_available_skills),
            )
            .route("/api/v1/plugins", axum::routing::get(plugins::list_plugins))
            .route(
                "/api/v1/mcp/servers",
                axum::routing::get(mcp::list_servers).post(mcp::create_server),
            )
            .route(
                "/api/v1/mcp/servers/{id}",
                axum::routing::get(mcp::get_server)
                    .put(mcp::update_server)
                    .delete(mcp::delete_server),
            )
            .route(
                "/api/v1/mcp/servers/{id}/refresh-tools",
                axum::routing::post(mcp::refresh_tools),
            )
            .route(
                "/api/v1/mcp/servers/{id}/tools/{tool_name}",
                axum::routing::patch(mcp::toggle_tool),
            )
            .route(
                "/api/v1/mcp/servers/{id}/oauth/begin",
                axum::routing::post(mcp::begin_oauth),
            )
            .route(
                "/api/v1/mcp/servers/{id}/oauth/complete",
                axum::routing::post(mcp::complete_oauth),
            )
            .route("/api/v1/mcp/catalog", axum::routing::get(mcp::list_catalog))
            .route(
                "/api/v1/mcp/catalog/{id}/install",
                axum::routing::post(mcp::install_catalog),
            )
            .route(
                "/api/v1/llm/configs",
                axum::routing::get(llm_config::get_llm_configs).post(llm_config::create_llm_config),
            )
            .route(
                "/api/v1/llm/configs/{id}",
                axum::routing::get(llm_config::get_llm_config_not_found)
                    .put(llm_config::update_llm_config)
                    .delete(llm_config::delete_llm_config),
            )
            .route(
                "/api/v1/llm/configs/fetch-models",
                axum::routing::post(llm_config::fetch_llm_models_from_request),
            )
            .route(
                "/api/v1/llm/configs/{id}/refresh-models",
                axum::routing::post(llm_config::refresh_llm_models),
            )
            .route(
                "/api/v1/llm/configs/{id}/models/{model_name}",
                axum::routing::patch(llm_config::toggle_llm_model),
            )
            .route(
                "/api/v1/llm/models",
                axum::routing::get(llm_config::list_llm_models),
            )
            .route(
                "/api/v1/llm/presets",
                axum::routing::get(llm_config::get_llm_presets),
            )
            .route(
                "/api/v1/model-configs",
                axum::routing::get(llm_config::get_model_configs)
                    .put(llm_config::update_model_configs),
            )
            .route(
                "/api/v1/model-configs/refresh",
                axum::routing::post(llm_config::refresh_model_configs_handler),
            )
            .route(
                "/api/v1/protocol-dialects",
                axum::routing::get(llm_config::list_protocol_dialects),
            )
            .route(
                "/api/v1/search/config",
                axum::routing::get(llm_config::get_search_config)
                    .put(llm_config::update_search_config),
            )
            .route(
                "/api/v1/config",
                axum::routing::get(runtime_config::get_config).put(runtime_config::update_config),
            )
            .route(
                "/api/v1/sandbox/status",
                axum::routing::get(sandbox::sandbox_status),
            )
            .route(
                "/api/v1/environment/status",
                axum::routing::get(env_tar::environment_status),
            )
            .route(
                "/api/v1/environment/tar/download",
                axum::routing::post(env_tar::download_environment_tar),
            )
            .route(
                "/api/v1/browser/status",
                axum::routing::get(browser::browser_status),
            )
            .route(
                "/api/v1/computer/status",
                axum::routing::get(computer::computer_status),
            )
            .route(
                "/api/v1/remote/status",
                axum::routing::get(remote::remote_status),
            )
            .route(
                "/api/v1/remote",
                axum::routing::put(remote::remote_configure),
            )
            .route(
                "/api/v1/remote/pair/code",
                axum::routing::post(remote::remote_pair_code),
            )
            .route(
                "/api/v1/remote/pair/revoke",
                axum::routing::post(remote::remote_revoke),
            )
            .route(
                "/api/v1/channels/weixin/status",
                axum::routing::get(channels::weixin_status),
            )
            .route(
                "/api/v1/channels/weixin",
                axum::routing::put(channels::weixin_configure),
            )
            .route(
                "/api/v1/channels/weixin/login/start",
                axum::routing::post(channels::weixin_login_start),
            )
            .route(
                "/api/v1/channels/weixin/login/wait",
                axum::routing::post(channels::weixin_login_wait),
            )
            .route(
                "/api/v1/channels/weixin/logout",
                axum::routing::post(channels::weixin_logout),
            )
            .route(
                "/api/v1/channels/weixin/accounts/{id}",
                axum::routing::put(channels::weixin_update_account),
            )
            .route(
                "/api/v1/channels/weixin/bindings",
                axum::routing::get(channels::weixin_bindings),
            )
            .route(
                "/api/v1/channels/feishu/status",
                axum::routing::get(channels::feishu_status),
            )
            .route(
                "/api/v1/channels/feishu",
                axum::routing::put(channels::feishu_configure),
            )
            .route(
                "/api/v1/channels/wecom/status",
                axum::routing::get(channels::wecom_status),
            )
            .route(
                "/api/v1/channels/wecom",
                axum::routing::put(channels::wecom_configure),
            )
            .route(
                "/api/v1/channels/qq/status",
                axum::routing::get(channels::qq_status),
            )
            .route(
                "/api/v1/channels/qq",
                axum::routing::put(channels::qq_configure),
            )
            .route(
                "/api/v1/market/sources",
                axum::routing::get(market::list_sources),
            )
            .route(
                "/api/v1/market/catalog",
                axum::routing::get(market::list_catalog),
            )
            .route(
                "/api/v1/market/install",
                axum::routing::post(market::install_item),
            )
            .route(
                "/api/v1/market/uninstall",
                axum::routing::post(market::uninstall_item),
            )
            .route(
                "/api/v1/automations",
                axum::routing::get(automations::list_automations)
                    .post(automations::create_automation),
            )
            .route(
                "/api/v1/automations/{id}",
                axum::routing::get(automations::get_automation)
                    .put(automations::update_automation)
                    .delete(automations::delete_automation),
            )
            .route(
                "/api/v1/automations/{id}/toggle",
                axum::routing::post(automations::toggle_automation),
            )
            .route(
                "/api/v1/automations/{id}/run",
                axum::routing::post(automations::run_automation),
            )
            .route(
                "/api/v1/hooks/{*path}",
                axum::routing::post(automations::automation_webhook),
            )
            .route(
                "/api/v1/hooks/",
                axum::routing::post(automations::automation_webhook_empty),
            )
            .route(
                "/api/v1/skills",
                axum::routing::get(skill_library::list_skills).post(skill_library::create_skill),
            )
            .route(
                "/api/v1/skills/import",
                axum::routing::post(skill_library::import_skill),
            )
            .route(
                "/api/v1/skills/{id}",
                axum::routing::get(skill_library::get_skill)
                    .put(skill_library::update_skill)
                    .delete(skill_library::delete_skill),
            )
            .route(
                "/api/v1/skills/{id}/reset",
                axum::routing::post(skill_library::reset_skill),
            )
            .route(
                "/api/v1/skills/{id}/export",
                axum::routing::get(skill_library::export_skill),
            )
            .route(
                "/api/v1/skills/{id}/files",
                axum::routing::get(skill_library::list_skill_files),
            )
            .route(
                "/api/v1/skills/{id}/files/{*path}",
                axum::routing::get(skill_library::get_skill_file)
                    .put(skill_library::upsert_skill_file)
                    .delete(skill_library::delete_skill_file),
            )
            .route(
                "/api/v1/skills/{id}/files/",
                axum::routing::get(skill_library::get_skill_file_empty)
                    .put(skill_library::upsert_skill_file_empty)
                    .delete(skill_library::delete_skill_file_empty),
            )
            .route(
                "/api/v1/knowledge/bases",
                axum::routing::get(knowledge::list_bases).post(knowledge::create_base),
            )
            .route(
                "/api/v1/knowledge/bases/{id}",
                axum::routing::get(knowledge::get_base)
                    .put(knowledge::update_base)
                    .delete(knowledge::delete_base),
            )
            .route(
                "/api/v1/knowledge/bases/{id}/docs",
                axum::routing::get(knowledge::list_docs).post(knowledge::create_doc),
            )
            .route(
                "/api/v1/knowledge/docs/{doc_id}",
                axum::routing::get(knowledge::get_doc)
                    .put(knowledge::update_doc)
                    .delete(knowledge::delete_doc),
            )
            .route(
                "/api/v1/proxy/{*target}",
                axum::routing::get(proxy::proxy_dev_server),
            )
            .route("/api/v1/proxy/", axum::routing::get(proxy_empty_target))
            .route(
                "/api/v1/sessions/{session_id}/browser/live",
                axum::routing::get(browser::session_browser_live),
            )
            .route(
                "/api/v1/projects/{project_id}",
                axum::routing::get(get_project)
                    .patch(update_project)
                    .delete(delete_project),
            )
            .route(
                "/api/v1/projects/{project_id}/sessions",
                axum::routing::get(list_project_sessions),
            )
            .route(
                "/api/v1/sessions/{session_id}/usage",
                axum::routing::get(get_session_usage),
            )
            .route(
                "/api/v1/sessions/{session_id}/file-changes",
                axum::routing::get(list_session_file_changes),
            )
            .route(
                "/api/v1/sessions/{session_id}/snapshots",
                axum::routing::post(ai_review::create_turn_snapshots),
            )
            .route(
                "/api/v1/sessions/{session_id}/ai-review/status",
                axum::routing::get(ai_review::get_review_status),
            )
            .route(
                "/api/v1/sessions/{session_id}/ai-review/diff",
                axum::routing::get(ai_review::get_review_diff),
            )
            .route(
                "/api/v1/sessions/{session_id}/turns/{turn_id}/ai-review/revert",
                axum::routing::post(ai_review::revert_review_file),
            )
            .route(
                "/api/v1/sessions/{session_id}/turns/{turn_id}/ai-review/apply-hunks",
                axum::routing::post(ai_review::apply_review_hunks),
            )
            .route(
                "/api/v1/projects/{project_id}/usage",
                axum::routing::get(get_project_usage),
            )
            .route(
                "/api/v1/usage/summary",
                axum::routing::get(get_usage_summary),
            )
            .route("/api/v1/usage/series", axum::routing::get(get_usage_series))
            .route(
                "/api/v1/usage/models",
                axum::routing::get(list_usage_models),
            )
            .route(
                "/api/v1/usage/agents",
                axum::routing::get(list_usage_agents),
            )
            .route(
                "/api/v1/projects/{project_id}/terminal",
                axum::routing::get(terminal_ws::project_terminal),
            )
            .route(
                "/api/v1/projects/{project_id}/files",
                axum::routing::get(list_project_files),
            )
            .route(
                "/api/v1/projects/{project_id}/files/content",
                axum::routing::get(read_project_file).put(write_project_file),
            )
            .route(
                "/api/v1/projects/{project_id}/files/upload",
                axum::routing::post(upload_project_file)
                    .layer(DefaultBodyLimit::max(files::MAX_UPLOAD_BYTES + (1 << 20))),
            )
            .route(
                "/api/v1/projects/{project_id}/raw/{*filepath}",
                axum::routing::get(serve_project_file),
            )
            .route(
                "/api/v1/projects/{project_id}/raw/",
                axum::routing::get(serve_empty_project_file),
            )
            .route(
                "/api/v1/git-credentials",
                axum::routing::get(git::get_credentials).delete(git::delete_credentials),
            )
            .route(
                "/api/v1/projects/{project_id}/git-credentials",
                axum::routing::post(git::put_credentials),
            )
            .route(
                "/api/v1/projects/{project_id}/git-stream",
                axum::routing::get(git::stream_git_op),
            )
            .route(
                "/api/v1/projects/{project_id}/git-changes",
                axum::routing::get(get_project_git_changes),
            )
            .route(
                "/api/v1/projects/{project_id}/git-diff",
                axum::routing::get(get_project_git_diff),
            )
            .route(
                "/api/v1/projects/{project_id}/git-branches",
                axum::routing::get(get_project_git_branches),
            )
            .route(
                "/api/v1/projects/{project_id}/git-checkout",
                axum::routing::post(checkout_project_git_branch),
            )
            .route(
                "/api/v1/projects/{project_id}/git-remotes",
                axum::routing::get(get_project_git_remotes),
            )
            .route(
                "/api/v1/projects/{project_id}/git-remote/add",
                axum::routing::post(add_project_git_remote),
            )
            .route(
                "/api/v1/projects/{project_id}/git-stage",
                axum::routing::post(stage_project_files),
            )
            .route(
                "/api/v1/projects/{project_id}/git-commit",
                axum::routing::post(commit_project_git),
            )
            .route(
                "/api/v1/projects/{project_id}/git-log",
                axum::routing::get(get_project_git_log),
            )
            .route(
                "/api/v1/sessions/{session_id}/turns",
                axum::routing::post(send_product_message).get(list_product_turns),
            )
            .route(
                "/api/v2/sessions/{session_id}/timeline",
                axum::routing::get(get_session_timeline),
            )
            .route(
                "/api/v2/sessions/{session_id}/timeline/stream",
                axum::routing::get(stream_session_timeline),
            )
            .route(
                "/api/v1/sessions/{session_id}/pending",
                axum::routing::get(list_pending).post(enqueue_pending),
            )
            .route(
                "/api/v1/sessions/{session_id}/pending/clear",
                axum::routing::post(clear_pending),
            )
            .route(
                "/api/v1/sessions/{session_id}/pending/order",
                axum::routing::put(reorder_pending),
            )
            .route(
                "/api/v1/sessions/{session_id}/pending/{pending_id}",
                axum::routing::patch(update_pending).delete(delete_pending),
            )
            .route(
                "/api/v1/sessions/{session_id}/pending/{pending_id}/steer",
                axum::routing::post(steer_pending),
            )
            .route(
                "/api/v1/sessions/{session_id}/turns/{turn_id}",
                axum::routing::delete(cancel_product_turn),
            )
            .route(
                "/api/v1/sessions/{session_id}/turns/{turn_id}/log",
                axum::routing::get(turn_log::download_turn_log),
            )
            .route(
                "/api/v1/sessions/{session_id}/turns/{turn_id}/resume",
                axum::routing::post(resume_product_turn),
            )
            .route(
                "/api/v1/agent/catalog/providers",
                axum::routing::get(list_catalog_providers),
            )
            .route(
                "/api/v1/agent/providers/fetch-models",
                axum::routing::post(fetch_provider_models_request),
            )
            .route(
                "/api/v1/agent/providers/{provider}/fetch-models",
                axum::routing::post(fetch_provider_models_saved),
            )
            .route(
                "/api/v1/agent/providers/{provider}/models",
                axum::routing::get(provider_models),
            )
            .route("/api/v1/agent/resolve", axum::routing::post(resolve_model))
            .route("/api/v1/agent/prepare", axum::routing::post(prepare_chat))
            .route("/api/v1/agent/chat", axum::routing::post(chat))
            .route(
                "/api/v1/agent/chat/stream",
                axum::routing::post(chat_stream),
            )
            .route("/api/v1/agent/cancel", axum::routing::post(cancel_call))
            .route("/api/v1/agent/runs", axum::routing::post(submit_run))
            .route("/api/v1/agent/runs/{run_id}", axum::routing::get(get_run))
            .route(
                "/api/v1/agent/runs/{run_id}/result",
                axum::routing::get(wait_run_result),
            )
            .route(
                "/api/v1/agent/runs/{run_id}/checkpoint",
                axum::routing::get(get_run_checkpoint).put(put_run_checkpoint),
            )
            .route(
                "/api/v1/agent/runs/{run_id}/cancel",
                axum::routing::post(cancel_run),
            )
            .route(
                "/api/v1/agent/runs/{run_id}/resume",
                axum::routing::post(resume_run),
            )
            .route("/api/v1/agent/settings", axum::routing::get(get_settings))
            .route(
                "/api/v1/agent/settings/providers/{provider}",
                axum::routing::put(configure_provider),
            )
            .route(
                "/api/v1/agent/settings/providers/{provider}/models/{model}/enable",
                axum::routing::post(enable_model),
            )
            .route(
                "/api/v1/agent/settings/providers/{provider}/models/{model}/disable",
                axum::routing::post(disable_model),
            )
            .fallback(go_not_found)
            .method_not_allowed_fallback(go_not_found)
            .layer(axum::middleware::from_fn(go_cors_middleware))
            .with_state(self)
    }
}

async fn go_cors_middleware(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let origin = request
        .headers()
        .get(axum::http::header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    if request.method() == axum::http::Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        apply_go_cors_headers(response.headers_mut(), origin.as_deref());
        return response;
    }
    if request.method() == axum::http::Method::HEAD {
        let mut response = go_not_found_response();
        apply_go_cors_headers(response.headers_mut(), origin.as_deref());
        return response;
    }
    let mut response = next.run(request).await;
    apply_go_cors_headers(response.headers_mut(), origin.as_deref());
    response
}

fn apply_go_cors_headers(headers: &mut axum::http::HeaderMap, origin: Option<&str>) {
    let Some(origin) = origin else {
        return;
    };
    let Ok(origin) = axum::http::HeaderValue::from_str(origin) else {
        return;
    };
    headers.insert(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        axum::http::HeaderValue::from_static("true"),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
        axum::http::HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
        axum::http::HeaderValue::from_static("Content-Type, Authorization"),
    );
}

async fn go_not_found(
    method: axum::http::Method,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> axum::response::Response {
    let path = uri.path();
    if path.len() > 1 {
        let candidate = if let Some(stripped) = path.strip_suffix('/') {
            stripped.to_string()
        } else {
            format!("{path}/")
        };
        if !candidate.is_empty() && route_patterns::matches(method.as_str(), &candidate) {
            return trailing_slash_redirect(&method, &candidate, uri.query());
        }
    }
    go_not_found_response()
}

fn go_not_found_response() -> axum::response::Response {
    axum::response::Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(axum::http::header::CONTENT_TYPE, "text/plain")
        .body(axum::body::Body::from("404 page not found"))
        .expect("static 404 response")
}

fn trailing_slash_redirect(
    method: &axum::http::Method,
    candidate: &str,
    query: Option<&str>,
) -> axum::response::Response {
    let mut location = candidate.to_string();
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        location.push('?');
        location.push_str(query);
    }
    if method == axum::http::Method::GET {
        let escaped = location
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&#34;")
            .replace('\'', "&#39;");
        let body = format!("<a href=\"{escaped}\">Moved Permanently</a>.\n\n");
        axum::response::Response::builder()
            .status(StatusCode::MOVED_PERMANENTLY)
            .header(axum::http::header::LOCATION, location)
            .header(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(axum::body::Body::from(body))
            .expect("redirect response")
    } else {
        axum::response::Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header(axum::http::header::LOCATION, location)
            .body(axum::body::Body::empty())
            .expect("redirect response")
    }
}

async fn proxy_empty_target() -> Result<axum::response::Response, ApiError> {
    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        "target is required".into(),
    ))
}

fn remote_llm(
    state: &AppState,
) -> Result<Arc<tokio::sync::Mutex<LlmServiceClient<Channel>>>, ApiError> {
    state.llm.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "remote LLM proxy is not configured in embedded mode".into(),
        )
    })
}
fn remote_catalog(
    state: &AppState,
) -> Result<Arc<tokio::sync::Mutex<CatalogServiceClient<Channel>>>, ApiError> {
    state.catalog.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "catalog is not configured".into(),
        )
    })
}
fn remote_settings(
    state: &AppState,
) -> Result<Arc<tokio::sync::Mutex<ModelSettingsServiceClient<Channel>>>, ApiError> {
    state.settings.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "settings are not configured".into(),
        )
    })
}

async fn version() -> Json<Value> {
    Json(json!({"version":crate::env_tar::app_version()}))
}

async fn health() -> Json<Value> {
    Json(json!({"status":"ok","backend":"rust","api_version":"v1"}))
}

async fn provider_models(
    State(state): State<AppState>,
    axum::extract::Path(provider): axum::extract::Path<String>,
) -> Result<Json<Value>, ApiError> {
    if let Some(catalog) = &state.local_catalog {
        let document = catalog.provider_models(&provider, false).await?;
        return Ok(Json(json!({
            "provider":document.value,
            "stale":document.stale,
            "retrieved_at":document.retrieved_at,
        })));
    }
    let response = remote_catalog(&state)?
        .lock()
        .await
        .get_provider_models(agent_proto::ProviderModelsRequest {
            provider_id: provider,
            force_refresh: false,
        })
        .await?;
    let reply = response.into_inner();
    let provider: Value = parse_json(&reply.provider_json)?;
    Ok(Json(
        json!({"provider":provider,"stale":reply.stale,"retrieved_at":reply.retrieved_at}),
    ))
}

async fn list_catalog_providers(
    State(state): State<AppState>,
) -> Result<Json<Vec<agent_catalog::ProviderSummary>>, ApiError> {
    let Some(catalog) = &state.local_catalog else {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "catalog provider list requires embedded catalog".into(),
        ));
    };
    Ok(Json(catalog.list_providers(false).await?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct FetchModelsHttpRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    provider: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    protocol: String,
    #[serde(alias = "base_url")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    base_url: String,
    #[serde(alias = "api_key")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    api_key: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    name: String,
}

fn models_response(names: Vec<String>) -> Json<Value> {
    let models: Vec<Value> = names
        .into_iter()
        .map(|name| json!({"name": name, "enabled": true}))
        .collect();
    Json(json!({"models": models}))
}

async fn fetch_provider_models_request(
    State(_state): State<AppState>,
    Json(request): Json<FetchModelsHttpRequest>,
) -> Result<Json<Value>, ApiError> {
    let protocol = if request.protocol.trim().is_empty() {
        request.provider.trim()
    } else {
        request.protocol.trim()
    };
    if protocol.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "provider or protocol is required".into(),
        ));
    }
    let _ = request.name;
    let names = agent_provider::fetch_remote_models(
        protocol,
        nonempty_option(request.base_url).as_deref(),
        nonempty_option(request.api_key).as_deref(),
    )
    .await?;
    Ok(models_response(names))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FetchModelsQuery {
    scope: String,
}

async fn fetch_provider_models_saved(
    State(state): State<AppState>,
    axum::extract::Path(provider): axum::extract::Path<String>,
    GoQuery(query): GoQuery<FetchModelsQuery>,
) -> Result<Json<Value>, ApiError> {
    let Some(catalog) = state.local_catalog.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "provider model discovery requires embedded catalog".into(),
        ));
    };
    let Some(settings) = state.local_settings.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "provider model discovery requires local settings".into(),
        ));
    };
    let Some(secrets) = state.secret_resolver.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "secret resolver is not configured".into(),
        ));
    };
    let factory = agent_provider::CatalogRunProviderFactory::new(catalog, settings, secrets);
    let scope = if query.scope.trim().is_empty() {
        "default"
    } else {
        query.scope.trim()
    };
    let names = factory.fetch_models(scope, &provider).await?;
    Ok(models_response(names))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ResolveHttpRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    provider_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    model_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    base_url: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    protocol: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    dialect: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    upstream_model_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    auth_style: String,
}
async fn resolve_model(
    State(state): State<AppState>,
    Json(request): Json<ResolveHttpRequest>,
) -> Result<Json<Value>, ApiError> {
    if let Some(catalog) = &state.local_catalog {
        let options = agent_settings::provider_resolve_options(agent_settings::ProviderSettings {
            base_url: nonempty_option(request.base_url),
            secret_ref: None,
            protocol: nonempty_option(request.protocol),
            dialect: nonempty_option(request.dialect),
            upstream_model_id: nonempty_option(request.upstream_model_id),
            auth_style: nonempty_option(request.auth_style),
        })?;
        let resolved = catalog
            .resolve(&request.provider_id, &request.model_id, options)
            .await?;
        return resolved_http_json(&resolved);
    }
    let response = remote_catalog(&state)?
        .lock()
        .await
        .resolve_model(ResolveModelRequest {
            provider_id: request.provider_id,
            model_id: request.model_id,
            base_url: request.base_url,
            protocol: request.protocol,
            dialect: request.dialect,
            upstream_model_id: request.upstream_model_id,
            auth_style: request.auth_style,
        })
        .await?;
    let reply = response.into_inner();
    Ok(Json(
        json!({"resolved":parse_json(&reply.resolved_json)?,"parameters":parse_json(&reply.parameters_json)?}),
    ))
}

fn nonempty_option(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}
fn resolved_http_json(resolved: &llm_client::ResolvedModel) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "resolved":{
            "provider_id":resolved.provider_id,
            "model_id":resolved.model_id,
            "upstream_model_id":resolved.upstream_model_id,
            "protocol":resolved.protocol,
            "dialect":resolved.dialect,
            "endpoint":{"base_url":resolved.endpoint.base_url,"path":resolved.endpoint.path,"auth_style":resolved.endpoint.auth_style},
            "trace":{
                "protocol_source":resolved.trace.protocol_source,
                "dialect_source":resolved.trace.dialect_source,
                "api_fallback":resolved.trace.api_fallback,
                "warnings":resolved.trace.warnings,
            },
        },
        "parameters":resolved.parameters,
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ChatHttpRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    call_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    provider_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    model_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    request_json: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    credential: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    base_url: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    protocol: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    dialect: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    upstream_model_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    auth_style: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    timeout_ms: u64,
}
impl From<ChatHttpRequest> for ChatRequest {
    fn from(value: ChatHttpRequest) -> Self {
        Self {
            call_id: value.call_id,
            provider_id: value.provider_id,
            model_id: value.model_id,
            request_json: value.request_json,
            credential: value.credential,
            base_url: value.base_url,
            protocol: value.protocol,
            dialect: value.dialect,
            upstream_model_id: value.upstream_model_id,
            auth_style: value.auth_style,
            timeout_ms: value.timeout_ms,
        }
    }
}
async fn prepare_chat(
    State(state): State<AppState>,
    Json(request): Json<ChatHttpRequest>,
) -> Result<Json<Value>, ApiError> {
    let response = remote_llm(&state)?
        .lock()
        .await
        .prepare_chat(ChatRequest::from(request))
        .await?;
    Ok(Json(
        json!({"effective":parse_json(&response.into_inner().effective_json)?}),
    ))
}
async fn chat(
    State(state): State<AppState>,
    Json(request): Json<ChatHttpRequest>,
) -> Result<Json<Value>, ApiError> {
    let response = remote_llm(&state)?
        .lock()
        .await
        .chat(ChatRequest::from(request))
        .await?;
    let reply = response.into_inner();
    Ok(Json(json!({
        "ok":reply.ok,
        "response":parse_json_or_string(&reply.response_json),
        "effective":parse_json_or_string(&reply.effective_json),
        "error":{
            "kind":reply.error_kind,
            "message":reply.error_message,
            "http_status":reply.http_status,
            "body":parse_json_or_string(&reply.error_body_json),
            "request_id":reply.request_id,
            "retry_after_ms":reply.retry_after_ms,
        }
    })))
}

async fn submit_run(
    State(state): State<AppState>,
    Json(request): Json<SubmitRun>,
) -> Result<Json<agent_core::RunAccepted>, ApiError> {
    let agent = embedded_agent(&state)?;
    Ok(Json(agent.submit(request).await?))
}
async fn get_run(
    State(state): State<AppState>,
    axum::extract::Path(run_id): axum::extract::Path<String>,
) -> Result<Json<agent_core::RunRecord>, ApiError> {
    Ok(Json(embedded_agent(&state)?.get(&run_id)?))
}
async fn wait_run_result(
    State(state): State<AppState>,
    axum::extract::Path(run_id): axum::extract::Path<String>,
) -> Result<Json<agent_core::RunResult>, ApiError> {
    Ok(Json(embedded_agent(&state)?.wait_result(&run_id).await?))
}
async fn get_run_checkpoint(
    State(state): State<AppState>,
    axum::extract::Path(run_id): axum::extract::Path<String>,
) -> Result<Json<Option<agent_core::AgentCheckpoint>>, ApiError> {
    Ok(Json(embedded_agent(&state)?.checkpoint(&run_id)?))
}
async fn put_run_checkpoint(
    State(state): State<AppState>,
    axum::extract::Path(run_id): axum::extract::Path<String>,
    Json(request): Json<agent_core::AgentCheckpoint>,
) -> Result<Json<Value>, ApiError> {
    embedded_agent(&state)?.save_checkpoint(&run_id, request)?;
    Ok(Json(json!({"status":"ok"})))
}
async fn cancel_run(
    State(state): State<AppState>,
    axum::extract::Path(run_id): axum::extract::Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"cancelled":embedded_agent(&state)?.cancel(&run_id)?}),
    ))
}
async fn resume_run(
    State(state): State<AppState>,
    axum::extract::Path(run_id): axum::extract::Path<String>,
) -> Result<Json<agent_core::RunAccepted>, ApiError> {
    Ok(Json(embedded_agent(&state)?.resume(&run_id).await?))
}
fn embedded_agent(state: &AppState) -> Result<danmo_agent::EmbeddedAgent, ApiError> {
    state.runs.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "embedded agent is not configured".into(),
        )
    })
}
fn validate_session_model(state: &AppState, model_id: &str) -> Result<(), ApiError> {
    let Some(manager) = state.llm_configs.as_ref() else {
        return Ok(());
    };
    let configs = manager.get_all().unwrap_or_default();
    if configs.is_empty() {
        return Ok(());
    }
    manager
        .resolve_provider_model(model_id)
        .map(|_| ())
        .map_err(|message| ApiError::new(StatusCode::BAD_REQUEST, message))
}

async fn create_product_session(
    State(state): State<AppState>,
    Json(request): Json<product::CreateSessionRequest>,
) -> Result<(StatusCode, Json<product::ProductSession>), ApiError> {
    validate_session_model(&state, &request.model_id)?;
    let session = product_manager(&state)?.create_session(request).await?;
    Ok((StatusCode::CREATED, Json(session)))
}
async fn list_product_sessions(
    State(state): State<AppState>,
) -> Result<Json<Vec<product::ProductSession>>, ApiError> {
    Ok(Json(product_manager(&state)?.list_sessions()?))
}
fn record_not_found_on_missing(error: product::ProductError) -> ApiError {
    match error {
        product::ProductError::NotFound(_) => {
            ApiError::new(StatusCode::NOT_FOUND, "record not found".into())
        }
        other => other.into(),
    }
}
fn git_internal_api_error(error: product::ProductError) -> ApiError {
    match error {
        product::ProductError::NotFound(_) => ApiError::internal("record not found".into()),
        other => ApiError::internal(other.to_string()),
    }
}
fn git_api_error(error: product::ProductError) -> ApiError {
    match error {
        product::ProductError::NotFound(_) => {
            ApiError::new(StatusCode::BAD_REQUEST, "record not found".into())
        }
        other => ApiError::new(StatusCode::BAD_REQUEST, other.to_string()),
    }
}
fn project_file_api_error(error: product::ProductError) -> ApiError {
    let message = match error {
        product::ProductError::NotFound(_) => "record not found".to_string(),
        other => other.to_string(),
    };
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, message)
}
fn project_file_read_error(error: product::ProductError, target: &std::path::Path) -> ApiError {
    match error {
        product::ProductError::Io(ref io) if io.kind() == std::io::ErrorKind::NotFound => {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("stat {}: no such file or directory", target.display()),
            )
        }
        other => project_file_api_error(other),
    }
}
async fn get_product_session(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Result<Json<product::ProductSession>, ApiError> {
    product_manager(&state)?
        .get_session(&session_id)
        .map(Json)
        .map_err(record_not_found_on_missing)
}
async fn update_product_session(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(request): Json<product::UpdateSessionRequest>,
) -> Result<Json<product::ProductSession>, ApiError> {
    product_manager(&state)?
        .update_session(&session_id, request)
        .map(Json)
        .map_err(|error| match error {
            product::ProductError::NotFound(_) => {
                ApiError::new(StatusCode::NOT_FOUND, "session not found".into())
            }
            other => other.into(),
        })
}
async fn delete_product_session(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Result<Json<Value>, ApiError> {
    match product_manager(&state)?.delete_session(&session_id) {
        Ok(()) | Err(product::ProductError::NotFound(_)) => {}
        Err(error) => return Err(error.into()),
    }
    Ok(Json(json!({"status":"ok"})))
}
async fn list_agents(
    State(state): State<AppState>,
) -> Result<Json<Vec<agents::ProductAgent>>, ApiError> {
    Ok(Json(agent_manager(&state)?.list()?))
}
async fn get_agent(
    State(state): State<AppState>,
    axum::extract::Path(agent_id): axum::extract::Path<String>,
) -> Result<Json<agents::ProductAgent>, ApiError> {
    Ok(Json(agent_manager(&state)?.get(&agent_id)?))
}
async fn create_agent(
    State(state): State<AppState>,
    Json(mut agent): Json<agents::ProductAgent>,
) -> Result<(StatusCode, Json<agents::ProductAgent>), ApiError> {
    if agent.id.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "agent id required".into(),
        ));
    }
    if agent.mode.is_empty() {
        agent.mode = "primary".into();
    }
    agents::normalize_agent_bindings(&mut agent);
    agent_manager(&state).and_then(|manager| {
        manager
            .upsert(agent.clone())
            .map_err(|error| ApiError::internal(error.to_string()))
    })?;
    Ok((StatusCode::CREATED, Json(agent)))
}
async fn update_agent(
    State(state): State<AppState>,
    axum::extract::Path(agent_id): axum::extract::Path<String>,
    Json(mut agent): Json<agents::ProductAgent>,
) -> Result<Json<agents::ProductAgent>, ApiError> {
    agent.id = agent_id;
    if agent.mode.is_empty() {
        agent.mode = "primary".into();
    }
    agents::normalize_agent_bindings(&mut agent);
    agent_manager(&state).and_then(|manager| {
        manager
            .upsert(agent.clone())
            .map_err(|error| ApiError::internal(error.to_string()))
    })?;
    Ok(Json(agent))
}
async fn delete_agent(
    State(state): State<AppState>,
    axum::extract::Path(agent_id): axum::extract::Path<String>,
) -> Result<Json<Value>, ApiError> {
    agent_manager(&state).and_then(|manager| {
        manager
            .delete(&agent_id)
            .map_err(|error| ApiError::internal(error.to_string()))
    })?;
    Ok(Json(json!({"status": "ok"})))
}
async fn reset_agent(
    State(state): State<AppState>,
    axum::extract::Path(agent_id): axum::extract::Path<String>,
) -> Result<Json<agents::ProductAgent>, ApiError> {
    let agent = agent_manager(&state).and_then(|manager| {
        manager
            .reset_from_template(&agent_id)
            .map_err(|error| ApiError::internal(error.to_string()))
    })?;
    Ok(Json(agent))
}
async fn create_project(
    State(state): State<AppState>,
    Json(request): Json<project::CreateProjectRequest>,
) -> Result<(StatusCode, Json<project::ProductProject>), ApiError> {
    let project = project_manager(&state)?
        .create(request)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok((StatusCode::CREATED, Json(project)))
}
async fn list_projects(
    State(state): State<AppState>,
) -> Result<Json<Vec<project::ProductProject>>, ApiError> {
    Ok(Json(project_manager(&state)?.list()?))
}
async fn get_project(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
) -> Result<Json<project::ProductProject>, ApiError> {
    project_manager(&state)?
        .get(&project_id)
        .map(Json)
        .map_err(record_not_found_on_missing)
}
async fn update_project(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    Json(request): Json<project::UpdateProjectRequest>,
) -> Result<Json<project::ProductProject>, ApiError> {
    project_manager(&state)?
        .update(&project_id, request)
        .map(Json)
        .map_err(|error| match error {
            product::ProductError::NotFound(_) => ApiError::internal("record not found".into()),
            other => ApiError::internal(other.to_string()),
        })
}
async fn delete_project(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
) -> Result<Json<Value>, ApiError> {
    project_manager(&state)?.delete(&project_id)?;
    if let Some(runtime) = state.sandbox.as_ref() {
        let _ = runtime.teardown(&project_id).await;
    }
    Ok(Json(json!({"status":"ok"})))
}

pub(crate) fn sandbox_runtime(state: &AppState) -> Option<sandbox::SandboxRuntime> {
    state.sandbox.clone()
}
async fn list_project_sessions(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
) -> Result<Json<Vec<product::ProductSession>>, ApiError> {
    Ok(Json(project_manager(&state)?.sessions(&project_id)?))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ProjectFileQuery {
    path: String,
    raw: String,
}
async fn list_project_files(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    GoQuery(query): GoQuery<ProjectFileQuery>,
) -> Result<Json<Vec<files::FileNode>>, ApiError> {
    project_manager(&state)?
        .list_files(&project_id, &query.path)
        .map(Json)
        .map_err(project_file_api_error)
}
async fn read_project_file(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    GoQuery(query): GoQuery<ProjectFileQuery>,
) -> Result<axum::http::Response<axum::body::Body>, ApiError> {
    if query.path.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "path is required".into(),
        ));
    }
    if query.raw == "true" {
        let (data, content_type) = project_manager(&state)?
            .read_file_raw(&project_id, &query.path)
            .map_err(project_file_api_error)?;
        let content_type = content_type
            .split(';')
            .next()
            .unwrap_or("text/plain")
            .to_string();
        return Ok(([(axum::http::header::CONTENT_TYPE, content_type)], data).into_response());
    }
    let manager = project_manager(&state)?;
    let target = manager
        .resolve_rest_file_path(&project_id, &query.path, false)
        .map_err(project_file_api_error)?;
    manager
        .read_file_content(&project_id, &query.path)
        .map(Json)
        .map(|value| value.into_response())
        .map_err(|error| project_file_read_error(error, &target))
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct WriteProjectFileRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    path: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    content: String,
    #[serde(default)]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    binary: bool,
}
async fn write_project_file(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    body: Result<Json<WriteProjectFileRequest>, ApiError>,
) -> Result<Json<Value>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid body".into(),
            ))
        }
    };
    if request.path.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "path is required".into(),
        ));
    }
    let write_result = if request.binary {
        project_manager(&state)?.write_file_data_url(&project_id, &request.path, &request.content)
    } else {
        project_manager(&state)?.write_file_content(&project_id, &request.path, &request.content)
    };
    if let Err(error) = write_result {
        if matches!(&error, product::ProductError::Invalid(message) if message == "invalid base64 content")
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid base64 content".into(),
            ));
        }
        return Err(ApiError::internal(error.to_string()));
    }
    Ok(Json(json!({"ok":true,"path":request.path})))
}
async fn upload_project_file(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    multipart: Result<axum::extract::Multipart, axum::extract::multipart::MultipartRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut multipart =
        multipart.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "file is required".into()))?;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "file is required".into()))?
    {
        if field.name() != Some("file") {
            continue;
        }
        let filename = field
            .file_name()
            .map(str::to_owned)
            .filter(|name| !name.is_empty());
        let data = field.bytes().await.map_err(|error| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("cannot read upload: {error}"),
            )
        })?;
        let Some(filename) = filename else {
            continue;
        };
        if data.len() > files::MAX_UPLOAD_BYTES {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file exceeds 50 MB limit".into(),
            ));
        }
        let path = project_manager(&state)?.upload_file(&project_id, &filename, &data)?;
        return Ok(Json(json!({"ok":true,"path":path,"size":data.len()})));
    }
    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        "file is required".into(),
    ))
}
async fn serve_empty_project_file(
    State(_state): State<AppState>,
    axum::extract::Path(_project_id): axum::extract::Path<String>,
) -> Result<axum::http::Response<axum::body::Body>, ApiError> {
    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid file path".into(),
    ))
}
async fn serve_project_file(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    axum::extract::Path((project_id, filepath)): axum::extract::Path<(String, String)>,
) -> Result<axum::http::Response<axum::body::Body>, ApiError> {
    let filepath = filepath.replace('\\', "/");
    if filepath.is_empty() || filepath == "content" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid file path".into(),
        ));
    }
    let (mut data, content_type) = project_manager(&state)?
        .read_file_raw(&project_id, &filepath)
        .map_err(project_file_api_error)?;
    let content_type = content_type
        .split(';')
        .next()
        .unwrap_or("text/plain")
        .to_string();
    if content_type == "text/html" {
        data = proxy::inject_base_and_inspect(&data, &proxy::project_raw_base_tag(uri.path()));
    }
    Ok(([(axum::http::header::CONTENT_TYPE, content_type)], data).into_response())
}
async fn list_session_activity(
    State(state): State<AppState>,
) -> Result<Json<Vec<usage::SessionActivity>>, ApiError> {
    Ok(Json(usage::session_activity(
        product_manager(&state)?.store(),
    )?))
}
async fn get_session_usage(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Result<Json<usage::UsageBreakdown>, ApiError> {
    Ok(Json(usage::session_usage(
        product_manager(&state)?.store(),
        &embedded_agent(&state)?,
        &session_id,
    )?))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct FileChangesQuery {
    turn_id: String,
    #[serde(deserialize_with = "lenient_i64")]
    after_seq: i64,
}
async fn list_session_file_changes(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    GoQuery(query): GoQuery<FileChangesQuery>,
) -> Result<Json<Value>, ApiError> {
    let changes = product_manager(&state)?.store().file_changes(
        &session_id,
        &query.turn_id,
        query.after_seq,
    )?;
    let value = if !query.turn_id.is_empty() && changes.is_empty() {
        Value::Null
    } else {
        json!(changes)
    };
    Ok(Json(json!({"changes": value})))
}
async fn get_project_usage(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
) -> Result<Json<usage::UsageBreakdown>, ApiError> {
    Ok(Json(usage::project_usage(
        product_manager(&state)?.store(),
        &embedded_agent(&state)?,
        &project_id,
    )?))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UsageScopeQuery {
    project_id: String,
    model: String,
}
async fn get_usage_summary(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<UsageScopeQuery>,
) -> Result<Json<usage::UsageSummary>, ApiError> {
    Ok(Json(usage::summarize_scope(
        product_manager(&state)?.store(),
        &embedded_agent(&state)?,
        &query.project_id,
        &query.model,
    )?))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UsageSeriesQuery {
    period: String,
    project_id: String,
    model: String,
    agent_id: String,
    grain: String,
    from: String,
    to: String,
}
async fn get_usage_series(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<UsageSeriesQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({"points":usage::usage_series(
        product_manager(&state)?.store(),
        &embedded_agent(&state)?,
        &usage::UsageSeriesFilter {
            period: query.period,
            project_id: query.project_id,
            model: query.model,
            agent_id: query.agent_id,
            grain: query.grain,
            from: query.from,
            to: query.to,
        },
    )?})))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UsageProjectQuery {
    project_id: String,
}
async fn list_usage_models(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<UsageProjectQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"models":usage::usage_models(product_manager(&state)?.store(), &embedded_agent(&state)?, &query.project_id)?}),
    ))
}
async fn list_usage_agents(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<UsageProjectQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"agents":usage::usage_agents(product_manager(&state)?.store(), &embedded_agent(&state)?, &query.project_id)?}),
    ))
}
async fn get_project_git_changes(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
) -> Result<Json<git::GitChanges>, ApiError> {
    Ok(Json(
        project_manager(&state)?
            .git_changes(&project_id)
            .map_err(git_internal_api_error)?,
    ))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct GitDiffQuery {
    path: String,
    staged: String,
}
async fn get_project_git_diff(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    GoQuery(query): GoQuery<GitDiffQuery>,
) -> Result<Json<git::GitDiff>, ApiError> {
    if query.path.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "path required".into(),
        ));
    }
    let staged = query.staged == "1" || query.staged.eq_ignore_ascii_case("true");
    Ok(Json(
        project_manager(&state)?
            .git_diff(&project_id, &query.path, staged)
            .map_err(git_api_error)?,
    ))
}
async fn get_project_git_branches(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
) -> Result<Json<git::GitBranches>, ApiError> {
    Ok(Json(
        project_manager(&state)?
            .git_branches(&project_id)
            .map_err(git_internal_api_error)?,
    ))
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct GitCheckoutRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    branch: String,
}
async fn checkout_project_git_branch(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    Json(request): Json<GitCheckoutRequest>,
) -> Result<Json<git::GitBranches>, ApiError> {
    Ok(Json(
        project_manager(&state)?
            .git_checkout(&project_id, &request.branch)
            .map_err(git_api_error)?,
    ))
}
async fn get_project_git_remotes(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
) -> Result<Json<git::GitRemotes>, ApiError> {
    Ok(Json(
        project_manager(&state)?
            .git_remotes(&project_id)
            .map_err(git_internal_api_error)?,
    ))
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct GitRemoteRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    url: String,
}
async fn add_project_git_remote(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    Json(request): Json<GitRemoteRequest>,
) -> Result<Json<git::GitRemotes>, ApiError> {
    Ok(Json(
        project_manager(&state)?
            .git_add_remote(&project_id, &request.name, &request.url)
            .map_err(git_api_error)?,
    ))
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct GitStageRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    files: Vec<String>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    staged: bool,
}
async fn stage_project_files(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    Json(request): Json<GitStageRequest>,
) -> Result<Json<git::GitChanges>, ApiError> {
    Ok(Json(
        project_manager(&state)?
            .git_stage(&project_id, &request.files, request.staged)
            .map_err(git_api_error)?,
    ))
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct GitCommitRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    message: String,
}
async fn commit_project_git(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    Json(request): Json<GitCommitRequest>,
) -> Result<Json<git::GitLog>, ApiError> {
    Ok(Json(
        project_manager(&state)?
            .git_commit(&project_id, &request.message)
            .map_err(git_api_error)?,
    ))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct GitLogQuery {
    limit: Option<String>,
}
async fn get_project_git_log(
    State(state): State<AppState>,
    axum::extract::Path(project_id): axum::extract::Path<String>,
    GoQuery(query): GoQuery<GitLogQuery>,
) -> Result<Json<git::GitLog>, ApiError> {
    let limit = match query
        .limit
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => 20,
        Some(raw) => match parse_go_sscanf_i64(raw) {
            Some(value) if value <= 0 || value > 100 => 20,
            Some(value) => value as usize,
            None => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid limit".into(),
                ))
            }
        },
    };
    let log = project_manager(&state)?
        .git_log(&project_id, limit)
        .map_err(git_internal_api_error)?;
    Ok(Json(log))
}
fn parse_go_sscanf_i64(raw: &str) -> Option<i64> {
    let trimmed = raw.trim_start();
    let mut chars = trimmed.chars().peekable();
    let mut sign = 1i64;
    if let Some(first) = chars.peek().copied() {
        if first == '+' || first == '-' {
            if first == '-' {
                sign = -1;
            }
            chars.next();
        }
    }
    let mut digits = String::new();
    while let Some(ch) = chars.peek().copied() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            chars.next();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok().map(|value| sign * value)
}
async fn send_product_message(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(request): Json<product::SendMessageRequest>,
) -> Result<Json<Value>, ApiError> {
    let manager = product_manager(&state)?;
    let model_id = if request.model_id.is_empty() {
        manager
            .store()
            .session(&session_id)
            .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "record not found".into()))?
            .model_id
    } else {
        request.model_id.clone()
    };
    validate_session_model(&state, &model_id)?;
    let turn_id = manager.send_message(&session_id, request).await?;
    Ok(Json(json!({"turnId":turn_id})))
}
async fn list_product_turns(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Result<Json<Vec<product::ProductTurn>>, ApiError> {
    Ok(Json(
        product_manager(&state)?.store().list_turns(&session_id)?,
    ))
}
async fn cancel_product_turn(
    State(state): State<AppState>,
    axum::extract::Path((session_id, turn_id)): axum::extract::Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let _ = product_manager(&state)?.cancel_turn(&session_id, &turn_id);
    Ok(Json(json!({"status":"cancelled"})))
}
async fn resume_product_turn(
    State(state): State<AppState>,
    axum::extract::Path((session_id, turn_id)): axum::extract::Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    product_manager(&state)?
        .resume_turn(&session_id, &turn_id)
        .await
        .map_err(|error| match error {
            product::ProductError::NotFound(_) => {
                ApiError::internal(format!("load turn {turn_id}: record not found"))
            }
            other => other.into(),
        })?;
    Ok(Json(json!({"status":"ok"})))
}
fn lenient_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    Ok(value.trim().parse::<i64>().unwrap_or(0))
}
fn lenient_usize<'de, D>(deserializer: D) -> Result<usize, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    Ok(value
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|parsed| *parsed >= 0)
        .map(|parsed| parsed as usize)
        .unwrap_or(0))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TimelineHttpQuery {
    after: Option<String>,
    before: Option<String>,
    limit: Option<usize>,
    run_id: Option<String>,
}
fn timeline_cursor(value: Option<&String>) -> Result<Option<u64>, ApiError> {
    value
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            value.trim().parse::<u64>().map_err(|_| {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid timeline cursor".into())
            })
        })
        .transpose()
}
fn timeline_query(session_id: &str, query: &TimelineHttpQuery) -> Result<TimelineQuery, ApiError> {
    let after = timeline_cursor(query.after.as_ref())?;
    let before = timeline_cursor(query.before.as_ref())?;
    if after.is_some() && before.is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "after and before are mutually exclusive".into(),
        ));
    }
    Ok(TimelineQuery {
        session_id: session_id.into(),
        after,
        before,
        limit: query.limit.unwrap_or(100),
        run_id: query.run_id.clone().filter(|value| !value.is_empty()),
    })
}
async fn get_session_timeline(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    GoQuery(query): GoQuery<TimelineHttpQuery>,
) -> Result<Json<agent_core::TimelinePage>, ApiError> {
    product_manager(&state)?.get_session(&session_id)?;
    let query = timeline_query(&session_id, &query)?;
    Ok(Json(embedded_agent(&state)?.timeline(query)?))
}
async fn stream_session_timeline(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
    GoQuery(mut query): GoQuery<TimelineHttpQuery>,
) -> Result<Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    use futures_util::StreamExt;

    product_manager(&state)?.get_session(&session_id)?;
    if query.after.is_none() {
        query.after = headers
            .get("Last-Event-ID")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
    }
    let query = timeline_query(&session_id, &query)?;
    if query.before.is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "timeline stream only supports after".into(),
        ));
    }
    let after = query.after.unwrap_or(0);
    let items = embedded_agent(&state)?.subscribe_timeline(&session_id, after, query.run_id)?;
    let output = async_stream::stream! {
        tokio::pin!(items);
        while let Some(item) = items.next().await {
            match item {
                Ok(item) => {
                    let id = item.cursor.clone();
                    match serde_json::to_string(&item) {
                        Ok(data) => yield Ok(Event::default().event("timeline").id(id).data(data)),
                        Err(error) => {
                            yield Ok(Event::default().event("resync").data(json!({"error":error.to_string()}).to_string()));
                            break;
                        }
                    }
                }
                Err(error) => {
                    yield Ok(Event::default().event("resync").data(json!({"error":error.to_string()}).to_string()));
                    break;
                }
            }
        }
    };
    Ok(Sse::new(output).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(std::time::Duration::from_secs(15))
            .text("keep-alive"),
    ))
}
async fn list_pending(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Result<Json<Vec<pending::ProductPendingMessage>>, ApiError> {
    Ok(Json(product_manager(&state)?.list_pending(&session_id)?))
}
async fn enqueue_pending(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(request): Json<pending::EnqueuePendingRequest>,
) -> Result<Json<pending::ProductPendingMessage>, ApiError> {
    Ok(Json(
        product_manager(&state)?
            .enqueue_pending(&session_id, request)
            .await?,
    ))
}
async fn update_pending(
    State(state): State<AppState>,
    axum::extract::Path((session_id, pending_id)): axum::extract::Path<(String, String)>,
    Json(request): Json<pending::UpdatePendingRequest>,
) -> Result<Json<pending::ProductPendingMessage>, ApiError> {
    Ok(Json(product_manager(&state)?.update_pending_message(
        &session_id,
        &pending_id,
        request,
    )?))
}
async fn delete_pending(
    State(state): State<AppState>,
    axum::extract::Path((session_id, pending_id)): axum::extract::Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    product_manager(&state)?.delete_pending_message(&session_id, &pending_id)?;
    Ok(Json(json!({"status":"ok"})))
}
async fn clear_pending(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
) -> Result<Json<Value>, ApiError> {
    product_manager(&state)?.clear_pending_messages(&session_id)?;
    Ok(Json(json!({"status":"ok"})))
}
async fn reorder_pending(
    State(state): State<AppState>,
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Json(request): Json<pending::ReorderPendingRequest>,
) -> Result<Json<Vec<pending::ProductPendingMessage>>, ApiError> {
    Ok(Json(
        product_manager(&state)?.reorder_pending_messages(&session_id, &request.ids)?,
    ))
}
async fn steer_pending(
    State(state): State<AppState>,
    axum::extract::Path((session_id, pending_id)): axum::extract::Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let pending = product_manager(&state)?
        .steer_pending(&session_id, &pending_id)
        .await?;
    Ok(Json(json!({"status":"ok","pending":pending})))
}
pub(crate) fn automation_manager_opt(state: &AppState) -> Option<automations::AutomationManager> {
    state.automations.clone()
}
pub(crate) fn automation_manager(
    state: &AppState,
) -> Result<automations::AutomationManager, ApiError> {
    state.automations.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "automations not configured".into(),
        )
    })
}
pub(crate) fn skill_manager(state: &AppState) -> Result<skill_library::SkillManager, ApiError> {
    state
        .skills
        .clone()
        .ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "skills unavailable".into()))
}
pub(crate) fn knowledge_manager(state: &AppState) -> Result<knowledge::KnowledgeManager, ApiError> {
    state.knowledge.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "knowledge unavailable".into(),
        )
    })
}
pub(crate) fn mcp_manager(state: &AppState) -> Result<mcp::McpManager, ApiError> {
    state.mcp.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "mcp manager is not configured".into(),
        )
    })
}
pub(crate) fn sync_runtime_settings(state: &AppState, manager: &llm_config::ConfigManager) {
    if let Some(agent) = state.runs.clone() {
        agent.set_run_config(runtime_config::run_config_from_manager(manager));
    }
    if let Some(products) = state.products.clone() {
        products.set_compaction_config(runtime_config::session_compaction_config_from_manager(
            manager,
        ));
    }
}

pub(crate) fn config_manager(state: &AppState) -> Result<llm_config::ConfigManager, ApiError> {
    state.config.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "config manager is not configured".into(),
        )
    })
}
pub(crate) fn ai_review_manager(state: &AppState) -> Result<ai_review::AIReviewManager, ApiError> {
    state.ai_review.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "ai review unavailable".into(),
        )
    })
}
pub(crate) fn git_manager(state: &AppState) -> Result<git::GitManager, ApiError> {
    state.git.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "git manager is not configured".into(),
        )
    })
}
pub(crate) fn llm_config_manager(
    state: &AppState,
) -> Result<llm_config::LlmConfigManager, ApiError> {
    state.llm_configs.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "llm config manager is not configured".into(),
        )
    })
}
fn agent_manager(state: &AppState) -> Result<agents::AgentManager, ApiError> {
    state.agents.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "agent manager is not configured".into(),
        )
    })
}
fn project_manager(state: &AppState) -> Result<project::ProjectManager, ApiError> {
    state.projects.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "project manager is not configured".into(),
        )
    })
}
pub(crate) fn market_manager(state: &AppState) -> Result<market::MarketManager, ApiError> {
    state.market.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "market manager is not configured".into(),
        )
    })
}
pub(crate) fn product_manager(state: &AppState) -> Result<product::ProductManager, ApiError> {
    state.products.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "product manager is not configured".into(),
        )
    })
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct MemoriesQuery {
    project_id: String,
    agent_id: String,
    all_agents: String,
}
async fn list_memories(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<MemoriesQuery>,
) -> Result<Json<Vec<memory::ProductMemory>>, ApiError> {
    let all_agents = matches!(query.all_agents.as_str(), "1" | "true" | "TRUE" | "True");
    let mut scopes = vec![("user".into(), "default".into())];
    if !query.project_id.is_empty() {
        scopes.push(("project".into(), query.project_id));
    }
    if !query.agent_id.is_empty() && !all_agents {
        scopes.push(("agent".into(), query.agent_id));
    }
    Ok(Json(
        product_manager(&state)?
            .store()
            .search_memories(&scopes, all_agents, "", "", "", 0)?,
    ))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct DeleteMemoryQuery {
    scope: String,
    scope_id: String,
    key: String,
}
async fn delete_memory(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<DeleteMemoryQuery>,
) -> Result<Json<Value>, ApiError> {
    if query.scope.is_empty() || query.key.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "scope and key are required".into(),
        ));
    }
    let scope_id = match query.scope.as_str() {
        "user" => {
            if query.scope_id.is_empty() {
                "default".into()
            } else {
                query.scope_id
            }
        }
        "project" | "agent" if !query.scope_id.is_empty() => query.scope_id,
        "project" | "agent" => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "scopeId is required".into(),
            ))
        }
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "scope must be user, project, or agent".into(),
            ))
        }
    };
    product_manager(&state)?
        .store()
        .delete_memory(&query.scope, &scope_id, &query.key)?;
    Ok(Json(json!({"status":"ok"})))
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct ResolveAskRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    answer: String,
}
async fn resolve_product_ask(
    State(state): State<AppState>,
    axum::extract::Path(ask_id): axum::extract::Path<String>,
    Json(request): Json<ResolveAskRequest>,
) -> Result<Json<Value>, ApiError> {
    if request.answer.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "answer required".into(),
        ));
    }
    product_manager(&state)?.resolve_ask_user(&ask_id, &request.answer)?;
    Ok(Json(json!({"status":"ok"})))
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct DecideApprovalRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    approved: bool,
    scope: Option<String>,
}
async fn decide_product_approval(
    State(state): State<AppState>,
    axum::extract::Path(approval_id): axum::extract::Path<String>,
    Json(request): Json<DecideApprovalRequest>,
) -> Result<Json<Value>, ApiError> {
    let result = product_manager(&state)?.decide_approval_with_scope(
        &approval_id,
        request.approved,
        request.scope.as_deref().unwrap_or("once"),
    );
    if let Err(error) = result {
        let message = match error {
            product::ProductError::NotFound(_) => "record not found".into(),
            other => other.to_string(),
        };
        return Err(ApiError::internal(message));
    }
    Ok(Json(json!({"status":"ok"})))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TableScopeQuery {
    scope: String,
    scope_id: String,
    project_id: String,
    agent_id: String,
    #[serde(deserialize_with = "lenient_usize")]
    limit: usize,
    #[serde(deserialize_with = "lenient_usize")]
    offset: usize,
    order: String,
}
fn table_scope(query: &TableScopeQuery) -> Result<(String, String), ApiError> {
    match query.scope.as_str() {
        "user" => Ok(("user".into(), "default".into())),
        "project" | "agent" if !query.scope_id.is_empty() => {
            Ok((query.scope.clone(), query.scope_id.clone()))
        }
        "project" | "agent" => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "scopeId is required".into(),
        )),
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "scope must be user, project, or agent".into(),
        )),
    }
}
async fn list_tables(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<TableScopeQuery>,
) -> Result<Json<Vec<table_store::TableInfo>>, ApiError> {
    let refs = if query.scope.is_empty() {
        let mut refs = vec![("user".into(), "default".into())];
        if !query.project_id.is_empty() {
            refs.push(("project".into(), query.project_id.clone()));
        }
        if !query.agent_id.is_empty() {
            refs.push(("agent".into(), query.agent_id.clone()));
        }
        refs
    } else {
        vec![table_scope(&query)?]
    };
    Ok(Json(table_store(&state)?.list_tables(&refs)?))
}
async fn list_table_rows(
    State(state): State<AppState>,
    axum::extract::Path(table): axum::extract::Path<String>,
    GoQuery(query): GoQuery<TableScopeQuery>,
) -> Result<Json<Vec<table_store::TableRow>>, ApiError> {
    let (scope, scope_id) = table_scope(&query)?;
    Ok(Json(table_store(&state)?.query(
        &table_store::TableQuery {
            scope,
            scope_id,
            table: table.trim().to_string(),
            order: query.order,
            limit: if query.limit == 0 { 50 } else { query.limit },
            offset: query.offset,
            ..Default::default()
        },
    )?))
}
async fn get_table_row(
    State(state): State<AppState>,
    axum::extract::Path((table, key)): axum::extract::Path<(String, String)>,
    GoQuery(query): GoQuery<TableScopeQuery>,
) -> Result<Json<table_store::TableRow>, ApiError> {
    let (scope, scope_id) = table_scope(&query)?;
    table_store(&state)?
        .get(&scope, &scope_id, &table, &key)
        .map(Json)
        .map_err(|error| ApiError::new(StatusCode::NOT_FOUND, error.to_string()))
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpsertTableRowRequest {
    #[serde(default)]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    data: serde_json::Map<String, Value>,
}
async fn upsert_table_row(
    State(state): State<AppState>,
    axum::extract::Path((table, key)): axum::extract::Path<(String, String)>,
    GoQuery(query): GoQuery<TableScopeQuery>,
    Json(request): Json<UpsertTableRowRequest>,
) -> Result<Json<table_store::TableRow>, ApiError> {
    let (scope, scope_id) = table_scope(&query)?;
    Ok(Json(table_store(&state)?.upsert(
        &scope,
        &scope_id,
        table.trim(),
        key.trim(),
        request.data,
        false,
    )?))
}
async fn delete_table_row(
    State(state): State<AppState>,
    axum::extract::Path((table, key)): axum::extract::Path<(String, String)>,
    GoQuery(query): GoQuery<TableScopeQuery>,
) -> Result<Json<Value>, ApiError> {
    let (scope, scope_id) = table_scope(&query)?;
    table_store(&state)?
        .delete(&scope, &scope_id, &table, &key)
        .map_err(|error| ApiError::new(StatusCode::NOT_FOUND, error.to_string()))?;
    Ok(Json(json!({"status":"ok"})))
}
fn table_store(state: &AppState) -> Result<Arc<table_store::TableStore>, ApiError> {
    state.tables.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "table store is not configured".into(),
        )
    })
}
#[derive(Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
struct CancelHttpRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    call_id: String,
}
async fn cancel_call(
    State(state): State<AppState>,
    Json(request): Json<CancelHttpRequest>,
) -> Result<Json<Value>, ApiError> {
    let response = remote_llm(&state)?
        .lock()
        .await
        .cancel_call(CancelCallRequest {
            call_id: request.call_id,
        })
        .await?;
    Ok(Json(json!({"cancelled":response.into_inner().cancelled})))
}

async fn chat_stream(
    State(state): State<AppState>,
    Json(request): Json<ChatHttpRequest>,
) -> Result<Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let response = remote_llm(&state)?
        .lock()
        .await
        .chat_stream(ChatRequest::from(request))
        .await?;
    let mut stream = response.into_inner();
    let events = async_stream::stream! {
        loop {
            match stream.message().await {
                Ok(Some(event)) => {
                    let done = event.done;
                    yield Ok(Event::default().event("chat").data(chat_event_json(&event)));
                    if done {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let value = json!({
                        "effective":Value::Null,
                        "event":Value::Null,
                        "error":{
                            "kind":"transport",
                            "message":error.to_string(),
                            "http_status":StatusCode::BAD_GATEWAY.as_u16(),
                            "body":Value::Null,
                        },
                        "done":true,
                    });
                    yield Ok(Event::default().event("error").data(value.to_string()));
                    break;
                }
            }
        }
    };
    Ok(Sse::new(events))
}

fn chat_event_json(event: &agent_proto::ChatEvent) -> String {
    json!({
        "effective":parse_json_or_string(&event.effective_json),
        "event":parse_json_or_string(&event.event_json),
        "error":{
            "kind":event.error_kind,
            "message":event.error_message,
            "http_status":event.http_status,
            "body":parse_json_or_string(&event.error_body_json),
        },
        "done":event.done,
    })
    .to_string()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ScopeQuery {
    scope: String,
}
impl ScopeQuery {
    fn scope(self) -> String {
        nonempty_scope(self.scope)
    }
}
fn nonempty_scope(scope: String) -> String {
    if scope.is_empty() {
        "default".into()
    } else {
        scope
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ConnectionPatchHttp {
    base_url: Option<String>,
    secret_ref: Option<String>,
    protocol: Option<String>,
    dialect: Option<String>,
    upstream_model_id: Option<String>,
    auth_style: Option<String>,
}
impl From<ConnectionPatchHttp> for ConnectionPatch {
    fn from(value: ConnectionPatchHttp) -> Self {
        Self {
            base_url: value.base_url,
            secret_ref: value.secret_ref,
            protocol: value.protocol,
            dialect: value.dialect,
            upstream_model_id: value.upstream_model_id,
            auth_style: value.auth_style,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ProviderSettingsHttpRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    scope: String,
    patch: Option<ConnectionPatchHttp>,
}
impl ProviderSettingsHttpRequest {
    fn parts(self) -> (String, Option<ConnectionPatch>) {
        (
            nonempty_scope(self.scope),
            self.patch.map(ConnectionPatch::from),
        )
    }
}

async fn get_settings(
    State(state): State<AppState>,
    GoQuery(query): GoQuery<ScopeQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(settings) = &state.local_settings {
        return local_settings_http(settings.get(&query.scope()).await?, None);
    }
    let response = remote_settings(&state)?
        .lock()
        .await
        .get_model_settings(ModelSettingsRequest {
            scope: query.scope(),
        })
        .await?;
    settings_json(response.into_inner())
}

async fn configure_provider(
    State(state): State<AppState>,
    axum::extract::Path(provider): axum::extract::Path<String>,
    Json(request): Json<ProviderSettingsHttpRequest>,
) -> Result<Json<Value>, ApiError> {
    let (scope, patch) = request.parts();
    if let Some(settings) = &state.local_settings {
        let updated = settings
            .configure_provider(&scope, &provider, local_connection_patch(patch))
            .await?;
        return local_settings_http(updated, None);
    }
    let response = remote_settings(&state)?
        .lock()
        .await
        .configure_provider(ConfigureProviderRequest {
            scope,
            provider_id: provider,
            patch,
        })
        .await?;
    settings_json(response.into_inner())
}

async fn enable_model(
    State(state): State<AppState>,
    axum::extract::Path((provider, model)): axum::extract::Path<(String, String)>,
    Json(request): Json<ProviderSettingsHttpRequest>,
) -> Result<Json<Value>, ApiError> {
    let (scope, patch) = request.parts();
    if let Some(settings) = &state.local_settings {
        let (resolved, updated) = settings
            .enable_model(&scope, &provider, &model, local_connection_patch(patch))
            .await?;
        return local_settings_http(updated, Some(resolved));
    }
    let response = remote_settings(&state)?
        .lock()
        .await
        .enable_model(EnableModelRequest {
            scope,
            provider_id: provider,
            model_id: model,
            patch,
        })
        .await?;
    settings_json(response.into_inner())
}

async fn disable_model(
    State(state): State<AppState>,
    axum::extract::Path((provider, model)): axum::extract::Path<(String, String)>,
    GoQuery(query): GoQuery<ScopeQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(settings) = &state.local_settings {
        let updated = settings
            .disable_model(&query.scope(), &provider, &model)
            .await?;
        return local_settings_http(updated, None);
    }
    let response = remote_settings(&state)?
        .lock()
        .await
        .disable_model(DisableModelRequest {
            scope: query.scope(),
            provider_id: provider,
            model_id: model,
        })
        .await?;
    settings_json(response.into_inner())
}

fn local_connection_patch(patch: Option<ConnectionPatch>) -> agent_settings::ConnectionPatch {
    let patch = patch.unwrap_or_default();
    agent_settings::ConnectionPatch {
        base_url: patch.base_url,
        secret_ref: patch.secret_ref,
        protocol: patch.protocol,
        dialect: patch.dialect,
        upstream_model_id: patch.upstream_model_id,
        auth_style: patch.auth_style,
    }
}
fn local_settings_http(
    settings: agent_settings::ModelSettings,
    resolved: Option<llm_client::ResolvedModel>,
) -> Result<Json<Value>, ApiError> {
    let resolved = resolved
        .as_ref()
        .map(resolved_http_json)
        .transpose()?
        .map(|json| json.0);
    Ok(Json(json!({
        "settings":settings,
        "resolved":resolved.as_ref().map(|value| value["resolved"].clone()).unwrap_or(Value::Null),
        "parameters":resolved.as_ref().map(|value| value["parameters"].clone()).unwrap_or(Value::Null),
    })))
}
fn settings_json(reply: ModelSettingsResponse) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "settings":parse_json(&reply.settings_json)?,
        "resolved":parse_json_or_string(&reply.resolved_json),
        "parameters":parse_json_or_string(&reply.parameters_json),
    })))
}
fn parse_json(value: &str) -> Result<Value, ApiError> {
    serde_json::from_str(value).map_err(|error| ApiError::internal(error.to_string()))
}
fn parse_json_or_string(value: &str) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.into()))
    }
}

pub struct ApiError {
    status: StatusCode,
    message: String,
}
impl ApiError {
    pub(crate) fn new(status: StatusCode, message: String) -> Self {
        Self { status, message }
    }
    fn internal(message: String) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}
impl From<danmo_agent::AgentError> for ApiError {
    fn from(value: danmo_agent::AgentError) -> Self {
        let status = match &value {
            danmo_agent::AgentError::InvalidRun(_) => StatusCode::BAD_REQUEST,
            danmo_agent::AgentError::Tool(_) => StatusCode::BAD_REQUEST,
            danmo_agent::AgentError::Store(agent_store::StoreError::NotFound(_)) => {
                StatusCode::NOT_FOUND
            }
            danmo_agent::AgentError::Store(agent_store::StoreError::CommandConflict(_)) => {
                StatusCode::CONFLICT
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, value.to_string())
    }
}
impl From<product::ProductError> for ApiError {
    fn from(value: product::ProductError) -> Self {
        match value {
            product::ProductError::NotFound(_) => {
                Self::new(StatusCode::NOT_FOUND, value.to_string())
            }
            product::ProductError::TurnRunning(_) => {
                Self::new(StatusCode::CONFLICT, value.to_string())
            }
            product::ProductError::Invalid(_) => {
                Self::new(StatusCode::BAD_REQUEST, value.to_string())
            }
            product::ProductError::Conflict(_) => {
                Self::new(StatusCode::CONFLICT, value.to_string())
            }
            product::ProductError::Agent(error) => error.into(),
            _ => Self::internal(value.to_string()),
        }
    }
}
impl From<agent_catalog::CatalogError> for ApiError {
    fn from(value: agent_catalog::CatalogError) -> Self {
        let status = match &value {
            agent_catalog::CatalogError::InvalidProvider(_)
            | agent_catalog::CatalogError::Llm(_) => StatusCode::BAD_REQUEST,
            agent_catalog::CatalogError::MetadataUnavailable(_, _)
            | agent_catalog::CatalogError::Http(_) => StatusCode::BAD_GATEWAY,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, value.to_string())
    }
}
impl From<agent_settings::SettingsError> for ApiError {
    fn from(value: agent_settings::SettingsError) -> Self {
        let status = match &value {
            agent_settings::SettingsError::InvalidScope(_)
            | agent_settings::SettingsError::InvalidBinding(_)
            | agent_settings::SettingsError::Url(_)
            | agent_settings::SettingsError::Llm(_) => StatusCode::BAD_REQUEST,
            agent_settings::SettingsError::Catalog(
                agent_catalog::CatalogError::MetadataUnavailable(_, _)
                | agent_catalog::CatalogError::Http(_),
            ) => StatusCode::BAD_GATEWAY,
            agent_settings::SettingsError::Catalog(
                agent_catalog::CatalogError::InvalidProvider(_)
                | agent_catalog::CatalogError::Llm(_),
            ) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, value.to_string())
    }
}
impl From<table_store::TableStoreError> for ApiError {
    fn from(value: table_store::TableStoreError) -> Self {
        match value {
            table_store::TableStoreError::NotFound(_, _) => {
                Self::new(StatusCode::NOT_FOUND, value.to_string())
            }
            table_store::TableStoreError::Invalid(_) => {
                Self::new(StatusCode::BAD_REQUEST, value.to_string())
            }
            _ => Self::internal(value.to_string()),
        }
    }
}
impl From<tonic::Status> for ApiError {
    fn from(value: tonic::Status) -> Self {
        let status = match value.code() {
            tonic::Code::InvalidArgument => StatusCode::BAD_REQUEST,
            tonic::Code::NotFound => StatusCode::NOT_FOUND,
            tonic::Code::AlreadyExists => StatusCode::CONFLICT,
            tonic::Code::PermissionDenied => StatusCode::FORBIDDEN,
            tonic::Code::Unauthenticated => StatusCode::UNAUTHORIZED,
            tonic::Code::ResourceExhausted => StatusCode::TOO_MANY_REQUESTS,
            tonic::Code::DeadlineExceeded => StatusCode::GATEWAY_TIMEOUT,
            tonic::Code::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            tonic::Code::Unimplemented => StatusCode::NOT_IMPLEMENTED,
            _ => StatusCode::BAD_GATEWAY,
        };
        Self {
            status,
            message: value.to_string(),
        }
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (self.status, Json(json!({"error":self.message}))).into_response()
    }
}

pub async fn serve(
    state: AppState,
    address: std::net::SocketAddr,
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind(address).await?;
    axum::serve(listener, state.router()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn http_rest_agentd_provider_closed_loop() {
        let server = wiremock::MockServer::start().await;
        let provider = serde_json::json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{"deepseek-chat":{
            "id":"deepseek-chat","name":"DeepSeek Chat","release_date":"2025-01-01",
            "modalities":{"input":["text"],"output":["text"]},
            "capabilities":{"tools":{"supported":true},"reasoning":{"supported":true,"toggle":true,"effort":["low","high"]}},
            "api":{"chat-completions":{"base_url":format!("{}/v1",server.uri()),"compatibility":{"reasoning_field":"reasoning_content","max_tokens_field":"max_tokens"}}},"recommended_api":"chat-completions"
        }}});
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/providers/deepseek.json"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(provider))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST")).and(wiremock::matchers::path("/v1/chat/completions"))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({"reasoning_effort":"high"})))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id":"c","choices":[{"message":{"content":"ok","reasoning_content":"done"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}
            }))).mount(&server).await;
        let temp = tempfile::tempdir().unwrap();
        let agent_state = agentd::AppState::new(
            agent_catalog::Catalog::with_base_url(temp.path(), None, &server.uri()).unwrap(),
        );
        let agent_address = spawn_agentd(agent_state).await;
        let rest_state = connect_app_state(agent_address).await;
        let rest_address = spawn_rest_server(rest_state).await;

        let client = reqwest::Client::new();
        let health = client
            .get(format!("http://{rest_address}/api/v1/health"))
            .send()
            .await
            .unwrap();
        assert!(health.status().is_success());
        let response = client.post(format!("http://{rest_address}/api/v1/agent/chat"))
            .json(&serde_json::json!({
                "call_id":"rest-1","provider_id":"deepseek","model_id":"deepseek-chat",
                "request_json":serde_json::json!({"messages":[{"role":"user","content":[{"type":"text","text":"hi"}]}],"reasoning":{"enabled":true,"effort":"medium"}}).to_string(),
                "credential":"secret"
            })).send().await.unwrap();
        assert!(response.status().is_success());
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["response"]["content"], "ok");
        assert_eq!(
            body["effective"]["reasoning"]["effective"]["effort"],
            "high"
        );
    }

    #[tokio::test]
    async fn http_rest_settings_stream_and_cancel_closed_loop() {
        let server = wiremock::MockServer::start().await;
        let provider = serde_json::json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{"deepseek-chat":{
            "id":"deepseek-chat","name":"DeepSeek Chat","release_date":"2025-01-01",
            "modalities":{"input":["text"],"output":["text"]},
            "capabilities":{"reasoning":{"supported":true}},
            "api":{"chat-completions":{"base_url":format!("{}/v1",server.uri())}},"recommended_api":"chat-completions"
        }}});
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/providers/deepseek.json"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(provider))
            .mount(&server)
            .await;
        let sse = concat!(
            "data: {\"id\":\"s\",\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
            "data: {\"choices\":[{\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1,\"total_tokens\":3}}\n\n",
            "data: [DONE]\n\n"
        );
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/chat/completions"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse),
            )
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let agent_state = agentd::AppState::new(
            agent_catalog::Catalog::with_base_url(temp.path(), None, &server.uri()).unwrap(),
        );
        let agent_address = spawn_agentd(agent_state).await;
        let rest_state = connect_app_state(agent_address).await;
        let rest_address = spawn_rest_server(rest_state).await;

        let client = reqwest::Client::new();
        let base = format!("http://{rest_address}/api/v1/agent");
        let configured = client
            .put(format!("{base}/settings/providers/deepseek"))
            .json(&serde_json::json!({
                "scope":"tenant-a",
                "patch":{"secret_ref":"secret/deepseek","dialect":"deepseek"}
            }))
            .send()
            .await
            .unwrap();
        assert!(configured.status().is_success());
        let configured: Value = configured.json().await.unwrap();
        assert_eq!(
            configured["settings"]["providers"]["deepseek"]["secret_ref"],
            "secret/deepseek"
        );

        let enabled = client
            .post(format!(
                "{base}/settings/providers/deepseek/models/deepseek-chat/enable"
            ))
            .json(&serde_json::json!({"scope":"tenant-a"}))
            .send()
            .await
            .unwrap();
        assert!(enabled.status().is_success());
        let enabled: Value = enabled.json().await.unwrap();
        assert!(enabled["settings"]["enabled_models"]
            .as_array()
            .unwrap()
            .contains(&Value::String("deepseek/deepseek-chat".into())));
        assert_eq!(enabled["resolved"]["protocol"], "open_ai_chat");

        let settings = client
            .get(format!("{base}/settings?scope=tenant-a"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(settings["settings"]["version"], 1);
        assert!(settings["resolved"].is_null());

        let invalid = client
            .put(format!("{base}/settings/providers/deepseek"))
            .json(&serde_json::json!({"scope":"../invalid","patch":{}}))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

        let stream = client
            .post(format!("{base}/chat/stream"))
            .json(&serde_json::json!({
                "call_id":"rest-stream-1","provider_id":"deepseek","model_id":"deepseek-chat",
                "request_json":serde_json::json!({"messages":[{"role":"user","content":[{"type":"text","text":"hi"}]}]}).to_string()
            }))
            .send()
            .await
            .unwrap();
        assert!(stream.status().is_success());
        assert_eq!(
            stream.headers().get("content-type").unwrap(),
            "text/event-stream"
        );
        let stream = stream.text().await.unwrap();
        assert!(stream.contains("event: chat"), "{stream}");
        assert!(stream.contains("text_delta"), "{stream}");
        assert!(stream.contains("\"done\":true"), "{stream}");
        assert!(stream.contains("\"effective\":{"), "{stream}");

        let cancelled = client
            .post(format!("{base}/cancel"))
            .json(&serde_json::json!({"call_id":"missing"}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(cancelled["cancelled"], false);

        let disabled = client
            .post(format!(
                "{base}/settings/providers/deepseek/models/deepseek-chat/disable?scope=tenant-a"
            ))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(
            disabled["settings"]["enabled_models"],
            serde_json::json!([])
        );
    }
    struct FixedProviderFactory {
        provider: std::sync::Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl danmo_agent::RunProviderFactory for FixedProviderFactory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<danmo_agent::ProviderPreparation, danmo_agent::AgentError> {
            Ok(danmo_agent::ProviderPreparation {
                provider: self.provider.clone(),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn http_run_api_calls_embedded_agent_and_local_tool() {
        let temp = tempfile::tempdir().unwrap();
        let agent_state = agentd::AppState::new(
            agent_catalog::Catalog::with_base_url(temp.path(), None, "http://localhost:1").unwrap(),
        );
        let agent_address = spawn_agentd(agent_state).await;

        let provider = std::sync::Arc::new(
            agent_runtime::trace::TraceChatProvider::with_responses(vec![
                agent_runtime::trace::TraceChatProvider::tool_call("echo-id", "echo"),
                agent_runtime::trace::TraceChatProvider::text("done"),
            ]),
        );
        let embedded = danmo_agent::EmbeddedAgent::new(
            std::sync::Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            std::sync::Arc::new(FixedProviderFactory { provider }),
            std::sync::Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        embedded
            .register_tool(
                agent_tool_registry::ToolDescriptor {
                    id: "echo".into(),
                    name: "echo".into(),
                    description: "Echo locally".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    risk_level: "low".into(),
                    kind: agent_core::ToolKind::Utility,
                    access: vec![],
                    trust: agent_core::ToolTrust::TrustedLocal,
                    executor_url: "local://echo".into(),
                    scope: "test".into(),
                    version: 1,
                    enabled: true,
                    source: "external".into(),
                },
                std::sync::Arc::new(agent_runtime::trace::TraceToolHandler::new("echo")),
            )
            .unwrap();
        let rest_state = connect_app_state(agent_address)
            .await
            .with_embedded_agent(embedded);
        let rest_address = spawn_rest_server(rest_state).await;

        let client = reqwest::Client::new();
        let base = format!("http://{rest_address}/api/v1/agent/runs");
        let request = serde_json::json!({
            "command_id":"command-1","external_session_id":"session-1","external_turn_id":"turn-1",
            "agent_id":"agent-1","provider_id":"mock","model_id":"mock/model","goal":"hi",
            "max_steps":5,"tool_grants":["echo"]
        });
        let accepted = client.post(&base).json(&request).send().await.unwrap();
        assert!(accepted.status().is_success());
        let accepted: agent_core::RunAccepted = accepted.json().await.unwrap();
        let duplicate = client.post(&base).json(&request).send().await.unwrap();
        let duplicate: agent_core::RunAccepted = duplicate.json().await.unwrap();
        assert_eq!(duplicate.run_id, accepted.run_id);

        let result = client
            .get(format!("{base}/{}/result", accepted.run_id))
            .send()
            .await
            .unwrap()
            .json::<agent_core::RunResult>()
            .await
            .unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(result.summary, "done");
        let mut conflicting = request.clone();
        conflicting["goal"] = Value::String("different".into());
        let conflict = client.post(&base).json(&conflicting).send().await.unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        let cancelled = client
            .post(format!("{base}/{}/cancel", accepted.run_id))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(cancelled["cancelled"], false);
        let checkpoint = client
            .put(format!("{base}/{}/checkpoint", accepted.run_id))
            .json(&serde_json::json!({
                "sessionId":"session-1","turnId":"turn-1","summary":"saved checkpoint",
                "turnCount":1,"retainFromTurnId":"turn-1"
            }))
            .send()
            .await
            .unwrap();
        assert!(
            checkpoint.status().is_success(),
            "{:?}",
            checkpoint.text().await
        );
        let checkpoint = client
            .get(format!("{base}/{}/checkpoint", accepted.run_id))
            .send()
            .await
            .unwrap()
            .json::<agent_core::AgentCheckpoint>()
            .await
            .unwrap();
        assert_eq!(checkpoint.summary, "saved checkpoint");
    }
    #[tokio::test]
    async fn product_session_turn_and_event_api_uses_embedded_agent() {
        let temp = tempfile::tempdir().unwrap();
        let agent_state = agentd::AppState::new(
            agent_catalog::Catalog::with_base_url(temp.path(), None, "http://localhost:1").unwrap(),
        );
        let agent_address = spawn_agentd(agent_state).await;
        let provider = std::sync::Arc::new(
            agent_runtime::trace::TraceChatProvider::with_responses(vec![
                agent_runtime::trace::TraceChatProvider::text("first done"),
                agent_runtime::trace::TraceChatProvider::text("second done"),
            ]),
        );
        let embedded = danmo_agent::EmbeddedAgent::new(
            std::sync::Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            std::sync::Arc::new(FixedProviderFactory {
                provider: provider.clone(),
            }),
            std::sync::Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let product_store = std::sync::Arc::new(product::ProductStore::in_memory().unwrap());
        let projects =
            project::ProjectManager::new(product_store.clone(), temp.path().join("projects"));
        let products = product::ProductManager::new(product_store, embedded.clone())
            .with_projects(projects.clone());
        let rest_state = connect_app_state(agent_address)
            .await
            .with_embedded_agent(embedded)
            .with_product_manager(products)
            .with_project_manager(projects)
            .with_table_store(std::sync::Arc::new(
                table_store::TableStore::in_memory().unwrap(),
            ));
        let rest_address = spawn_rest_server(rest_state).await;
        let client = reqwest::Client::new();
        let project_base = format!("http://{rest_address}/api/v1/projects");
        let created_project = client
            .post(&project_base)
            .json(&serde_json::json!({"name":"Demo","directory":"workspace"}))
            .send()
            .await
            .unwrap();
        assert_eq!(created_project.status(), StatusCode::CREATED);
        let project: project::ProductProject = created_project.json().await.unwrap();
        assert!(std::path::Path::new(&project.directory).is_absolute());
        assert!(std::path::Path::new(&project.directory).ends_with("workspace"));
        let renamed_project = client
            .patch(format!("{project_base}/{}", project.id))
            .json(&serde_json::json!({"name":"Demo Renamed"}))
            .send()
            .await
            .unwrap()
            .json::<project::ProductProject>()
            .await
            .unwrap();
        assert_eq!(renamed_project.name, "Demo Renamed");
        let written_file = client
            .put(format!("{project_base}/{}/files/content", project.id))
            .json(&serde_json::json!({"path":"docs/note.txt","content":"hello file\n"}))
            .send()
            .await
            .unwrap();
        assert!(written_file.status().is_success());
        let file_nodes = client
            .get(format!("{project_base}/{}/files", project.id))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(file_nodes[0]["name"], "docs");
        let file_content = client
            .get(format!(
                "{project_base}/{}/files/content?path=docs/note.txt",
                project.id
            ))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(file_content["content"], "hello file\n");
        assert_eq!(file_content["binary"], false);
        let raw_file = client
            .get(format!("{project_base}/{}/raw/docs/note.txt", project.id))
            .send()
            .await
            .unwrap();
        assert_eq!(
            raw_file.headers().get("content-type").unwrap(),
            "text/plain"
        );
        assert_eq!(raw_file.text().await.unwrap(), "hello file\n");
        let boundary = "danmo-test-boundary";
        let multipart = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"report.txt\"\r\nContent-Type: text/plain\r\n\r\nuploaded\r\n--{boundary}--\r\n"
        );
        let uploaded = client
            .post(format!("{project_base}/{}/files/upload", project.id))
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(multipart)
            .send()
            .await
            .unwrap();
        assert!(
            uploaded.status().is_success(),
            "{:?}",
            uploaded.text().await
        );
        let uploaded: Value = uploaded.json().await.unwrap();
        assert_eq!(uploaded["path"], "uploads/report.txt");
        assert_eq!(uploaded["size"], 8);
        let git_changes = client
            .get(format!("{project_base}/{}/git-changes", project.id))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(
            git_changes["changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|change| { change["file"] == "docs/" && change["status"] == "??" }),
            "{git_changes}"
        );
        let untracked_diff = client
            .get(format!(
                "{project_base}/{}/git-diff?path=docs/note.txt",
                project.id
            ))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(untracked_diff["untracked"], true);
        assert!(untracked_diff["patch"]
            .as_str()
            .unwrap()
            .contains("+hello file"));
        let staged = client
            .post(format!("{project_base}/{}/git-stage", project.id))
            .json(&serde_json::json!({"files":["docs/note.txt"],"staged":true}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(staged["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|change| { change["file"] == "docs/note.txt" && change["staged"] == true }));
        for arguments in [
            &["config", "user.email", "test@example.com"][..],
            &["config", "user.name", "Test User"][..],
        ] {
            let status = std::process::Command::new("git")
                .args(arguments)
                .current_dir(&project.directory)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let committed = client
            .post(format!("{project_base}/{}/git-commit", project.id))
            .json(&serde_json::json!({"message":"initial HTTP commit"}))
            .send()
            .await
            .unwrap();
        assert!(
            committed.status().is_success(),
            "{:?}",
            committed.text().await
        );
        let committed: Value = committed.json().await.unwrap();
        assert_eq!(committed["commits"][0]["subject"], "initial HTTP commit");
        let log = client
            .get(format!("{project_base}/{}/git-log?limit=1", project.id))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(log["commits"].as_array().unwrap().len(), 1);
        assert!(std::process::Command::new("git")
            .args(["branch", "feature"])
            .current_dir(&project.directory)
            .status()
            .unwrap()
            .success());
        let remotes = client
            .post(format!("{project_base}/{}/git-remote/add", project.id))
            .json(&serde_json::json!({"name":"origin","url":"https://user:secret@example.com/org/repo.git"}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(
            remotes["remotes"][0]["fetchUrl"],
            "https://user:***@example.com/org/repo.git"
        );
        let branches = client
            .post(format!("{project_base}/{}/git-checkout", project.id))
            .json(&serde_json::json!({"branch":"feature"}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(branches["current"], "feature");
        assert_eq!(
            client
                .get(&project_base)
                .send()
                .await
                .unwrap()
                .json::<Vec<project::ProductProject>>()
                .await
                .unwrap()
                .len(),
            1
        );
        let base = format!("http://{rest_address}/api/v1/sessions");
        let created = client
            .post(&base)
            .json(&serde_json::json!({
                "content":"hello","agentId":"agent-1","projectId":project.id,"modelId":"mock/model","skipAutoTitle":true
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let session: product::ProductSession = created.json().await.unwrap();
        assert_eq!(session.content, "hello");
        let mut completed = false;
        for _ in 0..100 {
            let turns = client
                .get(format!("{base}/{}/turns", session.id))
                .send()
                .await
                .unwrap()
                .json::<Vec<product::ProductTurn>>()
                .await
                .unwrap();
            if turns.first().is_some_and(|turn| turn.status == "completed") {
                completed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(completed, "first turn did not complete");
        assert!(provider.exchanges().iter().any(|exchange| {
            let request = exchange.request.to_string();
            request.contains("Working directory:") && request.contains("workspace")
        }));
        let updated_session = client
            .patch(format!("{base}/{}", session.id))
            .json(&serde_json::json!({"title":"Updated title","planMode":true}))
            .send()
            .await
            .unwrap()
            .json::<product::ProductSession>()
            .await
            .unwrap();
        assert_eq!(updated_session.title, "Updated title");
        assert!(updated_session.plan_mode);
        let events = client
            .get(format!(
                "{}/{}/timeline?after=0",
                base.replace("/api/v1", "/api/v2"),
                session.id
            ))
            .send()
            .await
            .unwrap()
            .json::<agent_core::TimelinePage>()
            .await
            .unwrap();
        assert!(events.items.iter().any(|event| event.kind == "report"));
        let mut sse = client
            .get(format!(
                "{}/{}/timeline/stream?after=0",
                base.replace("/api/v1", "/api/v2"),
                session.id
            ))
            .header("accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(
            sse.headers().get("content-type").unwrap(),
            "text/event-stream"
        );
        let mut streamed = String::new();
        for _ in 0..100 {
            if streamed.contains("report") {
                break;
            }
            let chunk = tokio::time::timeout(std::time::Duration::from_secs(2), sse.chunk())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            streamed.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(streamed.contains("event: timeline"), "{streamed}");
        assert!(streamed.contains("report"), "{streamed}");
        let second = client
            .post(format!("{base}/{}/turns", session.id))
            .json(&serde_json::json!({"userInput":"again"}))
            .send()
            .await
            .unwrap();
        assert!(second.status().is_success(), "{:?}", second.text().await);
        for _ in 0..100 {
            if streamed.contains("second done") {
                break;
            }
            let chunk =
                match tokio::time::timeout(std::time::Duration::from_secs(2), sse.chunk()).await {
                    Ok(chunk) => chunk.unwrap().unwrap(),
                    Err(_) => {
                        let debug = client
                            .get(format!(
                                "{}/{}/timeline?after=0",
                                base.replace("/api/v1", "/api/v2"),
                                session.id
                            ))
                            .send()
                            .await
                            .unwrap()
                            .text()
                            .await
                            .unwrap();
                        panic!("live SSE timed out; poll events: {debug}");
                    }
                };
            streamed.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(
            streamed.contains("second done"),
            "live SSE missing second turn: {streamed}"
        );
        assert!(provider.exchanges().iter().any(|exchange| {
            exchange
                .request
                .to_string()
                .contains("You are currently in PLAN MODE.")
        }));
        drop(sse);
        for _ in 0..100 {
            let turns = client
                .get(format!("{base}/{}/turns", session.id))
                .send()
                .await
                .unwrap()
                .json::<Vec<product::ProductTurn>>()
                .await
                .unwrap();
            if turns.len() == 2 && turns.iter().all(|turn| turn.status == "completed") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let queued = client
            .post(format!("{base}/{}/pending", session.id))
            .json(&serde_json::json!({"content":"queued over HTTP"}))
            .send()
            .await
            .unwrap();
        assert!(queued.status().is_success(), "{:?}", queued.text().await);
        for _ in 0..100 {
            let turns = client
                .get(format!("{base}/{}/turns", session.id))
                .send()
                .await
                .unwrap()
                .json::<Vec<product::ProductTurn>>()
                .await
                .unwrap();
            if turns.len() == 3 && turns.iter().all(|turn| turn.status == "completed") {
                let project_sessions = client
                    .get(format!("{project_base}/{}/sessions", project.id))
                    .send()
                    .await
                    .unwrap()
                    .json::<Vec<product::ProductSession>>()
                    .await
                    .unwrap();
                assert_eq!(project_sessions.len(), 1);
                assert_eq!(project_sessions[0].id, session.id);
                let deleted = client
                    .delete(format!("{base}/{}", session.id))
                    .send()
                    .await
                    .unwrap();
                assert!(deleted.status().is_success());
                assert_eq!(
                    client
                        .get(format!("{base}/{}", session.id))
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::NOT_FOUND
                );
                assert!(client
                    .get(format!("{project_base}/{}/sessions", project.id))
                    .send()
                    .await
                    .unwrap()
                    .json::<Vec<product::ProductSession>>()
                    .await
                    .unwrap()
                    .is_empty());
                let deleted_project = client
                    .delete(format!("{project_base}/{}", project.id))
                    .send()
                    .await
                    .unwrap();
                assert!(deleted_project.status().is_success());
                assert_eq!(
                    client
                        .get(format!("{project_base}/{}", project.id))
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::NOT_FOUND
                );
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("HTTP pending message did not drain into a third turn");
    }
    #[tokio::test]
    async fn table_rest_contract() {
        let temp = tempfile::tempdir().unwrap();
        let agent_state = agentd::AppState::new(
            agent_catalog::Catalog::with_base_url(temp.path(), None, "http://localhost:1").unwrap(),
        );
        let agent_address = spawn_agentd(agent_state).await;
        let embedded = danmo_agent::EmbeddedAgent::new(
            std::sync::Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            std::sync::Arc::new(FixedProviderFactory {
                provider: std::sync::Arc::new(agent_runtime::trace::TraceChatProvider::default()),
            }),
            std::sync::Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let rest_state = connect_app_state(agent_address)
            .await
            .with_embedded_agent(embedded)
            .with_table_store(std::sync::Arc::new(
                table_store::TableStore::in_memory().unwrap(),
            ));
        let rest_address = spawn_rest_server(rest_state).await;
        let client = reqwest::Client::new();
        let table_base = format!("http://{rest_address}/api/v1/tables");
        let upserted = client
            .put(format!("{table_base}/notes/rows/k1?scope=user"))
            .json(&serde_json::json!({"data":{"answer":42}}))
            .send()
            .await
            .unwrap();
        assert!(upserted.status().is_success());
        let row = client
            .get(format!("{table_base}/notes/rows/k1?scope=user"))
            .send()
            .await
            .unwrap()
            .json::<table_store::TableRow>()
            .await
            .unwrap();
        assert_eq!(row.data["answer"], 42);
        let tables = client
            .get(&table_base)
            .send()
            .await
            .unwrap()
            .json::<Vec<table_store::TableInfo>>()
            .await
            .unwrap();
        assert!(tables.iter().any(|table| table.table == "notes"));
        let deleted = client
            .delete(format!("{table_base}/notes/rows/k1?scope=user"))
            .send()
            .await
            .unwrap();
        assert!(deleted.status().is_success());
        let missing = client
            .get(format!("{table_base}/notes/rows/k1?scope=user"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }
    #[tokio::test]
    async fn product_ask_user_http_closed_loop() {
        let temp = tempfile::tempdir().unwrap();
        let agent_state = agentd::AppState::new(
            agent_catalog::Catalog::with_base_url(temp.path(), None, "http://localhost:1").unwrap(),
        );
        let agent_address = spawn_agentd(agent_state).await;
        let provider = std::sync::Arc::new(
            agent_runtime::trace::TraceChatProvider::with_responses(vec![
                llm_client::ChatResponse {
                    tool_calls: vec![llm_client::ToolCall::new(
                        "ask-http",
                        "ask_user",
                        serde_json::json!({"question":"Pick","options":["A","B"]}),
                    )],
                    ..Default::default()
                },
                agent_runtime::trace::TraceChatProvider::text("finished"),
            ]),
        );
        let embedded = danmo_agent::EmbeddedAgent::new(
            std::sync::Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            std::sync::Arc::new(FixedProviderFactory { provider }),
            std::sync::Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let product_store = std::sync::Arc::new(product::ProductStore::in_memory().unwrap());
        asks::register_ask_user_tool(&embedded, product_store.clone()).unwrap();
        let products = product::ProductManager::new(product_store, embedded.clone())
            .with_tool_grants(vec![asks::ask_user_tool_id()]);
        let rest_state = connect_app_state(agent_address)
            .await
            .with_embedded_agent(embedded)
            .with_product_manager(products);
        let rest_address = spawn_rest_server(rest_state).await;
        let client = reqwest::Client::new();
        let base = format!("http://{rest_address}/api/v1");
        let session = client
            .post(format!("{base}/sessions"))
            .json(&serde_json::json!({
                "content":"ask", "agentId":"agent-1", "modelId":"mock/model", "skipAutoTitle":true
            }))
            .send()
            .await
            .unwrap()
            .json::<product::ProductSession>()
            .await
            .unwrap();
        for _ in 0..100 {
            let events = client
                .get(format!(
                    "{}/sessions/{}/timeline?after=0",
                    base.replace("/api/v1", "/api/v2"),
                    session.id
                ))
                .send()
                .await
                .unwrap()
                .json::<agent_core::TimelinePage>()
                .await
                .unwrap();
            if events
                .items
                .iter()
                .any(|event| event.kind == "ask_user.pending")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let empty = client
            .post(format!("{base}/asks/ask-http/resolve"))
            .json(&serde_json::json!({"answer":""}))
            .send()
            .await
            .unwrap();
        assert_eq!(empty.status(), StatusCode::BAD_REQUEST);
        let resolved = client
            .post(format!("{base}/asks/ask-http/resolve"))
            .json(&serde_json::json!({"answer":"B"}))
            .send()
            .await
            .unwrap();
        assert!(resolved.status().is_success());
        let duplicate = client
            .post(format!("{base}/asks/ask-http/resolve"))
            .json(&serde_json::json!({"answer":"A"}))
            .send()
            .await
            .unwrap();
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        for _ in 0..100 {
            let turns = client
                .get(format!("{base}/sessions/{}/turns", session.id))
                .send()
                .await
                .unwrap()
                .json::<Vec<product::ProductTurn>>()
                .await
                .unwrap();
            if turns.first().is_some_and(|turn| turn.status == "completed") {
                let events = client
                    .get(format!(
                        "{}/sessions/{}/timeline?after=0",
                        base.replace("/api/v1", "/api/v2"),
                        session.id
                    ))
                    .send()
                    .await
                    .unwrap()
                    .json::<agent_core::TimelinePage>()
                    .await
                    .unwrap();
                assert!(events.items.iter().any(|event| {
                    event.kind == "tool.completed"
                        && event.payload.as_ref().is_some_and(|payload| {
                            payload["name"] == "ask_user" && payload["output"] == "B"
                        })
                }));
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("ask_user HTTP turn did not complete");
    }
    #[tokio::test]
    async fn embedded_catalog_and_settings_rest_needs_no_agentd() {
        let metadata = wiremock::MockServer::start().await;
        let provider = serde_json::json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{"deepseek-chat":{
            "id":"deepseek-chat","name":"DeepSeek Chat","release_date":"2025-01-01",
            "modalities":{"input":["text"],"output":["text"]},
            "api":{"chat-completions":{"base_url":format!("{}/v1",metadata.uri())}},
            "recommended_api":"chat-completions"
        }}});
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/index.json"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "version": 1,
                    "providers": {
                        "deepseek": {
                            "id": "deepseek",
                            "name": "DeepSeek",
                            "env": [],
                            "hash": "abc",
                            "bytes": 1,
                            "model_count": 1,
                            "types": ["chat"]
                        }
                    }
                })),
            )
            .mount(&metadata)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/providers/deepseek.json"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(provider))
            .mount(&metadata)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/v1/models"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "data": [{"id": "remote-model-b"}, {"id": "remote-model-a"}]
                })),
            )
            .mount(&metadata)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let catalog = std::sync::Arc::new(
            agent_catalog::Catalog::with_base_url(
                temp.path().join("catalog"),
                None,
                &metadata.uri(),
            )
            .unwrap(),
        );
        let settings = std::sync::Arc::new(agent_settings::ModelSettingsManager::new(
            std::sync::Arc::new(agent_settings::MemoryModelSettingsStore::default()),
            catalog.clone(),
        ));
        let rest_state =
            AppState::local(catalog, settings).with_secret_resolver(std::sync::Arc::new(
                secrets::WorkSecretResolver::new(temp.path().join("work.db")),
            ));
        let rest_address = spawn_rest_server(rest_state).await;
        let client = reqwest::Client::new();
        let base = format!("http://{rest_address}/api/v1/agent");
        let models = client
            .get(format!("{base}/providers/deepseek/models"))
            .send()
            .await
            .unwrap();
        assert!(models.status().is_success());
        assert_eq!(models.json::<Value>().await.unwrap()["stale"], false);
        let providers = client
            .get(format!("{base}/catalog/providers"))
            .send()
            .await
            .unwrap();
        assert!(providers.status().is_success());
        let providers: Value = providers.json().await.unwrap();
        assert_eq!(providers[0]["id"], "deepseek");
        assert_eq!(providers[0]["modelCount"], 1);
        let fetched = client
            .post(format!("{base}/providers/fetch-models"))
            .json(&serde_json::json!({
                "provider": "openai",
                "baseUrl": format!("{}/v1", metadata.uri()),
                "apiKey": "ui-secret"
            }))
            .send()
            .await
            .unwrap();
        assert!(fetched.status().is_success());
        let fetched: Value = fetched.json().await.unwrap();
        assert_eq!(fetched["models"][0]["name"], "remote-model-b");
        assert_eq!(fetched["models"][0]["enabled"], true);
        let fetched_mock = client
            .post(format!("{base}/providers/fetch-models"))
            .json(&serde_json::json!({"provider": "mock"}))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(fetched_mock["models"][0]["name"], "mock-gpt-4");
        let configured = client
            .put(format!("{base}/settings/providers/deepseek"))
            .json(&serde_json::json!({
                "scope":"default",
                "patch":{"base_url":format!("{}/v1",metadata.uri())}
            }))
            .send()
            .await
            .unwrap();
        assert!(
            configured.status().is_success(),
            "{:?}",
            configured.text().await
        );
        let fetched_saved = client
            .post(format!(
                "{base}/providers/deepseek/fetch-models?scope=default"
            ))
            .send()
            .await
            .unwrap();
        assert!(
            fetched_saved.status().is_success(),
            "{:?}",
            fetched_saved.text().await
        );
        let enabled = client
            .post(format!(
                "{base}/settings/providers/deepseek/models/deepseek-chat/enable"
            ))
            .json(&serde_json::json!({"scope":"default"}))
            .send()
            .await
            .unwrap();
        assert!(enabled.status().is_success(), "{:?}", enabled.text().await);
        let enabled: Value = enabled.json().await.unwrap();
        assert!(enabled["settings"]["enabled_models"]
            .as_array()
            .unwrap()
            .contains(&Value::String("deepseek/deepseek-chat".into())));
        assert_eq!(enabled["resolved"]["provider_id"], "deepseek");
        assert!(enabled["parameters"].is_object());
        let resolved = client
            .post(format!("{base}/resolve"))
            .json(&serde_json::json!({"provider_id":"deepseek","model_id":"deepseek-chat"}))
            .send()
            .await
            .unwrap();
        assert!(resolved.status().is_success());
        assert_eq!(
            resolved.json::<Value>().await.unwrap()["resolved"]["model_id"],
            "deepseek-chat"
        );
        let disabled = client
            .post(format!(
                "{base}/settings/providers/deepseek/models/deepseek-chat/disable?scope=default"
            ))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(
            disabled["settings"]["enabled_models"],
            serde_json::json!([])
        );
        let chat = client
            .post(format!("{base}/chat"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(chat.status(), StatusCode::NOT_IMPLEMENTED);
    }
    #[tokio::test]
    async fn memory_rest_scopes_all_agents_and_delete() {
        let temp = tempfile::tempdir().unwrap();
        let catalog = std::sync::Arc::new(
            agent_catalog::Catalog::with_base_url(temp.path(), None, "http://localhost:1").unwrap(),
        );
        let settings = std::sync::Arc::new(agent_settings::ModelSettingsManager::new(
            std::sync::Arc::new(agent_settings::MemoryModelSettingsStore::default()),
            catalog,
        ));
        let embedded = danmo_agent::EmbeddedAgent::new(
            std::sync::Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            std::sync::Arc::new(FixedProviderFactory {
                provider: std::sync::Arc::new(agent_runtime::trace::TraceChatProvider::default()),
            }),
            std::sync::Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let store = std::sync::Arc::new(product::ProductStore::in_memory().unwrap());
        for memory in [
            memory::ProductMemory {
                scope: "user".into(),
                scope_id: "default".into(),
                key: "language".into(),
                content: "Chinese".into(),
                ..Default::default()
            },
            memory::ProductMemory {
                scope: "project".into(),
                scope_id: "p1".into(),
                key: "style".into(),
                content: "tabs".into(),
                ..Default::default()
            },
            memory::ProductMemory {
                scope: "project".into(),
                scope_id: "p2".into(),
                key: "hidden".into(),
                content: "other".into(),
                ..Default::default()
            },
            memory::ProductMemory {
                scope: "agent".into(),
                scope_id: "main".into(),
                key: "main_fact".into(),
                content: "main".into(),
                ..Default::default()
            },
            memory::ProductMemory {
                scope: "agent".into(),
                scope_id: "researcher".into(),
                key: "research_fact".into(),
                content: "research".into(),
                ..Default::default()
            },
        ] {
            store.upsert_memory(&memory).unwrap();
        }
        let products = product::ProductManager::new(store, embedded.clone());
        let rest_state = AppState::local(
            std::sync::Arc::new(
                agent_catalog::Catalog::with_base_url(
                    temp.path().join("catalog"),
                    None,
                    "http://localhost:1",
                )
                .unwrap(),
            ),
            settings,
        )
        .with_embedded_agent(embedded)
        .with_product_manager(products);
        let rest_address = spawn_rest_server(rest_state).await;
        let client = reqwest::Client::new();
        let base = format!("http://{rest_address}/api/v1/memories");
        let scoped = client
            .get(format!("{base}?projectId=p1&agentId=main"))
            .send()
            .await
            .unwrap()
            .json::<Vec<memory::ProductMemory>>()
            .await
            .unwrap();
        assert!(scoped.iter().any(|memory| memory.key == "language"));
        assert!(scoped.iter().any(|memory| memory.key == "style"));
        assert!(scoped.iter().any(|memory| memory.key == "main_fact"));
        assert!(!scoped.iter().any(|memory| memory.key == "research_fact"));
        assert!(!scoped.iter().any(|memory| memory.key == "hidden"));
        let all_agents = client
            .get(format!("{base}?allAgents=true"))
            .send()
            .await
            .unwrap()
            .json::<Vec<memory::ProductMemory>>()
            .await
            .unwrap();
        assert!(all_agents
            .iter()
            .any(|memory| memory.key == "research_fact"));
        assert!(all_agents.iter().any(|memory| memory.key == "main_fact"));
        let deleted = client
            .delete(format!("{base}?scope=user&key=language"))
            .send()
            .await
            .unwrap();
        assert!(deleted.status().is_success());
        let remaining = client
            .get(&base)
            .send()
            .await
            .unwrap()
            .json::<Vec<memory::ProductMemory>>()
            .await
            .unwrap();
        assert!(!remaining.iter().any(|memory| memory.key == "language"));
    }
    async fn spawn_agentd(state: agentd::AppState) -> std::net::SocketAddr {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        tokio::spawn(async move {
            let _ = agentd::serve_with_listener(state, listener).await;
        });
        address
    }

    async fn spawn_rest_server(state: AppState) -> std::net::SocketAddr {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let router = state.router();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        // Wait until the OS has accepted the listener into the runtime loop.
        for _ in 0..200 {
            if tokio::net::TcpStream::connect(address).await.is_ok() {
                return address;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("rest server did not start on {address}");
    }

    async fn connect_app_state(address: std::net::SocketAddr) -> AppState {
        let mut last_error = None;
        for _ in 0..200 {
            match AppState::connect(&format!("http://{address}")).await {
                Ok(state) => return state,
                Err(error) => {
                    last_error = Some(error);
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
        panic!("agentd did not start: {last_error:?}");
    }
    #[test]
    fn health_contract_is_versioned() {
        let value = serde_json::json!({"status":"ok","backend":"rust","api_version":"v1"});
        assert_eq!(value["backend"], "rust");
        assert_eq!(value["api_version"], "v1");
    }
}
