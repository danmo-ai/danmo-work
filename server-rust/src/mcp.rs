use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::json::Json;
use agent_core::ToolContext;
use agent_mcp::{
    connect_mcp_session, sync_server as mcp_sync_server, unregister_tools, McpClient, McpSession,
    McpTool, McpTransportConfig,
};
use agent_runtime::{RunError, ToolResult};
use agent_tool_registry::ToolCatalog;
use async_trait::async_trait;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::secrets::WorkSecretStore;

pub const MCP_SCHEMA_URL: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";
pub const MCP_AUTH_NONE: &str = "none";
pub const MCP_AUTH_HEADERS: &str = "headers";
pub const MCP_AUTH_OAUTH: &str = "oauth";
pub const CODE_GRAPH_SERVER_ID: &str = "codegraph";

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct McpError(pub String);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpToolDef {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: String,
    pub args: String,
    pub url: String,
    pub env: String,
    pub headers: Option<BTreeMap<String, String>>,
    pub auth: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_headers_ref: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_client_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_authorize_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_token_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_scopes: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub catalog_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub market_source: String,
    pub enabled_tools: Vec<String>,
    #[serde(
        serialize_with = "serialize_null_if_empty_vec",
        deserialize_with = "deserialize_null_default_vec"
    )]
    pub discovered_tools: Vec<McpToolDef>,
    pub tool_timeout: i64,
    pub status: String,
    pub enabled: bool,
    pub ambient_mount: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub network: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpsertMcpServerRequest {
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub description: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub transport: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub command: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub args: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub url: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub env: String,
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub auth: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_headers_ref: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub oauth_client_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub oauth_authorize_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub oauth_token_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub oauth_scopes: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub catalog_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub market_source: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub enabled_tools: Vec<String>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub tool_timeout: i64,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub status: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ambient_mount: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub network: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub header_secrets: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct McpSpecServer {
    #[serde(rename = "type", default)]
    transport: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    command: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    args: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    cwd: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    auth: String,
    #[serde(
        rename = "catalogId",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    catalog_id: String,
    #[serde(
        rename = "marketSource",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    market_source: String,
    #[serde(
        rename = "ambientMount",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    ambient_mount: Option<bool>,
    #[serde(rename = "toolTimeout", default, skip_serializing_if = "is_zero_i64")]
    tool_timeout: i64,
}

fn serialize_null_if_empty_vec<S>(
    values: &Vec<McpToolDef>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    if values.is_empty() {
        serializer.serialize_none()
    } else {
        values.serialize(serializer)
    }
}

fn deserialize_null_default_vec<'de, D>(deserializer: D) -> Result<Vec<McpToolDef>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<Vec<McpToolDef>>::deserialize(deserializer).map(Option::unwrap_or_default)
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct McpSpecDoc {
    #[serde(rename = "$schema", default)]
    schema: String,
    #[serde(rename = "mcpServers", default)]
    mcp_servers: BTreeMap<String, McpSpecServer>,
}

#[async_trait]
pub trait McpDialer: Send + Sync {
    async fn dial(
        &self,
        config: McpTransportConfig,
        work_dir: Option<String>,
        cancellation: CancellationToken,
    ) -> Result<Arc<dyn McpSession>, RunError>;
}

struct DefaultMcpDialer;
#[async_trait]
impl McpDialer for DefaultMcpDialer {
    async fn dial(
        &self,
        config: McpTransportConfig,
        work_dir: Option<String>,
        cancellation: CancellationToken,
    ) -> Result<Arc<dyn McpSession>, RunError> {
        connect_mcp_session(&config, work_dir.as_deref(), cancellation).await
    }
}

#[derive(Clone)]
struct CachedSession {
    session: Arc<dyn McpSession>,
    root: Option<String>,
}

struct McpManagerInner {
    mcp_file: PathBuf,
    plugin_files: RwLock<Vec<PathBuf>>,
    servers: RwLock<BTreeMap<String, McpServer>>,
    secrets: Option<Arc<WorkSecretStore>>,
    catalog: RwLock<Option<Arc<ToolCatalog>>>,
    registered: Mutex<HashMap<String, Vec<String>>>,
    sessions: AsyncMutex<HashMap<String, CachedSession>>,
    dialer: RwLock<Arc<dyn McpDialer>>,
    sandbox: RwLock<Option<crate::sandbox::SandboxRuntime>>,
}

#[derive(Clone)]
pub struct McpManager {
    inner: Arc<McpManagerInner>,
}

impl McpManager {
    pub fn open(
        data_dir: impl AsRef<Path>,
        secrets: Option<Arc<WorkSecretStore>>,
    ) -> Result<Self, McpError> {
        let data_dir = data_dir.as_ref();
        std::fs::create_dir_all(data_dir).map_err(|error| McpError(error.to_string()))?;
        let inner = Arc::new(McpManagerInner {
            mcp_file: data_dir.join("mcp.json"),
            plugin_files: RwLock::new(vec![]),
            servers: RwLock::new(BTreeMap::new()),
            secrets,
            catalog: RwLock::new(None),
            registered: Mutex::new(HashMap::new()),
            sessions: AsyncMutex::new(HashMap::new()),
            dialer: RwLock::new(Arc::new(DefaultMcpDialer)),
            sandbox: RwLock::new(None),
        });
        let manager = Self { inner };
        manager.load_from_disk();
        Ok(manager)
    }

    pub fn with_catalog(self, catalog: Arc<ToolCatalog>) -> Self {
        *self.inner.catalog.write().expect("mcp catalog lock") = Some(catalog);
        self
    }

    pub fn with_dialer(self, dialer: Arc<dyn McpDialer>) -> Self {
        *self.inner.dialer.write().expect("mcp dialer lock") = dialer;
        self
    }

    pub fn set_sandbox(&self, manager: crate::product_config::ConfigManager) {
        self.set_sandbox_runtime(crate::sandbox::SandboxRuntime::new(manager));
    }

    pub fn set_sandbox_runtime(&self, runtime: crate::sandbox::SandboxRuntime) {
        *self.inner.sandbox.write().expect("mcp sandbox lock") = Some(runtime);
    }

    pub fn set_plugin_mcp_files(&self, files: Vec<PathBuf>) {
        *self.inner.plugin_files.write().expect("mcp plugin lock") = files;
        self.load_from_disk();
    }

    fn load_from_disk(&self) {
        let mut merged: BTreeMap<String, McpServer> = BTreeMap::new();
        let plugin_files = self
            .inner
            .plugin_files
            .read()
            .expect("mcp plugin lock")
            .clone();
        for path in plugin_files {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(doc) = serde_json::from_str::<McpSpecDoc>(&text) else {
                tracing::warn!(path = %path.display(), "failed to parse plugin mcp.json");
                continue;
            };
            let plugin_name = plugin_name_from_mcp_path(&path);
            for (id, spec) in doc.mcp_servers {
                let mut server = mcp_spec_to_domain(&id, spec);
                normalize_server(&mut server);
                resolve_codegraph_command(&mut server);
                server.enabled = true;
                if server.market_source.is_empty() {
                    server.market_source = format!("plugin:{plugin_name}");
                }
                merged.insert(id, server);
            }
        }
        if let Ok(text) = std::fs::read_to_string(&self.inner.mcp_file) {
            if let Ok(doc) = serde_json::from_str::<McpSpecDoc>(&text) {
                for (id, spec) in doc.mcp_servers {
                    let mut server = mcp_spec_to_domain(&id, spec);
                    normalize_server(&mut server);
                    if let Some(plugin_server) = merged.get(&id) {
                        if plugin_server.market_source.starts_with("plugin:") {
                            let mut kept = plugin_server.clone();
                            kept.enabled = server.enabled;
                            if !server.enabled_tools.is_empty() {
                                kept.enabled_tools = server.enabled_tools;
                            }
                            if !server.discovered_tools.is_empty() {
                                kept.discovered_tools = server.discovered_tools;
                            }
                            if !server.status.is_empty() {
                                kept.status = server.status;
                            }
                            merged.insert(id, kept);
                            continue;
                        }
                    }
                    merged.insert(id, server);
                }
            }
        }
        *self.inner.servers.write().expect("mcp servers lock") = merged;
    }

    fn save_to_disk(&self) -> Result<(), McpError> {
        let servers = self.inner.servers.read().expect("mcp servers lock").clone();
        let mut doc = McpSpecDoc {
            schema: MCP_SCHEMA_URL.into(),
            mcp_servers: BTreeMap::new(),
        };
        for (id, server) in servers {
            if server.market_source.starts_with("plugin:") {
                continue;
            }
            doc.mcp_servers.insert(id, domain_to_mcp_spec(&server));
        }
        let data =
            serde_json::to_string_pretty(&doc).map_err(|error| McpError(error.to_string()))?;
        if let Some(parent) = self.inner.mcp_file.parent() {
            std::fs::create_dir_all(parent).map_err(|error| McpError(error.to_string()))?;
        }
        std::fs::write(&self.inner.mcp_file, format!("{data}\n"))
            .map_err(|error| McpError(error.to_string()))
    }

    pub fn list(&self) -> Vec<McpServer> {
        self.inner
            .servers
            .read()
            .expect("mcp servers lock")
            .values()
            .cloned()
            .collect()
    }

    pub fn get(&self, id: &str) -> Result<McpServer, McpError> {
        self.inner
            .servers
            .read()
            .expect("mcp servers lock")
            .get(id)
            .cloned()
            .ok_or_else(|| McpError(format!("MCP server \"{id}\" not found")))
    }

    pub fn find_by_catalog_id(&self, catalog_id: &str) -> Option<McpServer> {
        let catalog_id = catalog_id.trim();
        if catalog_id.is_empty() {
            return None;
        }
        self.inner
            .servers
            .read()
            .expect("mcp servers lock")
            .values()
            .find(|server| server.id == catalog_id || server.catalog_id == catalog_id)
            .cloned()
    }

    pub async fn create(&self, req: UpsertMcpServerRequest) -> Result<McpServer, McpError> {
        if req.name.trim().is_empty() {
            return Err(McpError("MCP server name is required".into()));
        }
        let id = if req.id.trim().is_empty() {
            format!("mcp-{}", unix_nanos())
        } else {
            req.id.trim().to_string()
        };
        let mut server = McpServer {
            id: id.clone(),
            name: req.name,
            description: req.description,
            transport: req.transport,
            command: req.command,
            args: req.args,
            url: req.url,
            env: req.env,
            headers: req.headers,
            auth: req.auth,
            secret_headers_ref: req.secret_headers_ref.unwrap_or_default(),
            oauth_client_id: req.oauth_client_id,
            oauth_authorize_url: req.oauth_authorize_url,
            oauth_token_url: req.oauth_token_url,
            oauth_scopes: req.oauth_scopes,
            oauth_status: String::new(),
            catalog_id: req.catalog_id,
            market_source: req.market_source,
            enabled_tools: req.enabled_tools,
            discovered_tools: vec![],
            tool_timeout: req.tool_timeout,
            status: "disconnected".into(),
            enabled: req.enabled,
            ambient_mount: req.ambient_mount.unwrap_or(true),
            network: req.network,
        };
        normalize_server(&mut server);
        let server_id = server.id.clone();
        self.store_header_secrets(&server_id, &req.header_secrets, &mut server)?;
        self.inner
            .servers
            .write()
            .expect("mcp servers lock")
            .insert(id.clone(), server.clone());
        self.save_to_disk()?;
        self.sync_server_bindings(&server);
        if server.enabled {
            if let Err(error) = self.refresh_tools(&id).await {
                tracing::warn!(%error, server_id = %id, "mcp create tool discovery failed");
            }
            if let Ok(updated) = self.get(&id) {
                server = updated;
            }
        }
        Ok(server)
    }

    pub async fn update(
        &self,
        id: &str,
        req: UpsertMcpServerRequest,
    ) -> Result<McpServer, McpError> {
        let mut existing = self
            .get(id)
            .map_err(|_| McpError("MCP server not found".into()))?;
        if !req.name.trim().is_empty() {
            existing.name = req.name;
        }
        existing.description = req.description;
        existing.transport = req.transport;
        existing.command = req.command;
        existing.args = req.args;
        existing.url = req.url;
        existing.env = req.env;
        existing.headers = req.headers;
        if !req.auth.is_empty() {
            existing.auth = req.auth;
        }
        if let Some(secret_headers_ref) = req.secret_headers_ref {
            existing.secret_headers_ref = secret_headers_ref;
        }
        if !req.oauth_client_id.is_empty() {
            existing.oauth_client_id = req.oauth_client_id;
        }
        if !req.oauth_authorize_url.is_empty() {
            existing.oauth_authorize_url = req.oauth_authorize_url;
        }
        if !req.oauth_token_url.is_empty() {
            existing.oauth_token_url = req.oauth_token_url;
        }
        if !req.oauth_scopes.is_empty() {
            existing.oauth_scopes = req.oauth_scopes;
        }
        if !req.catalog_id.is_empty() {
            existing.catalog_id = req.catalog_id;
        }
        if !req.market_source.is_empty() {
            existing.market_source = req.market_source;
        }
        if !req.enabled_tools.is_empty() {
            existing.enabled_tools = req.enabled_tools;
        }
        if req.tool_timeout > 0 {
            existing.tool_timeout = req.tool_timeout;
        }
        if !req.status.is_empty() {
            existing.status = req.status;
        }
        if !req.network.is_empty() {
            existing.network = req.network;
        }
        if let Some(ambient_mount) = req.ambient_mount {
            existing.ambient_mount = ambient_mount;
        }
        existing.enabled = req.enabled;
        normalize_server(&mut existing);
        let existing_id = existing.id.clone();
        self.store_header_secrets(&existing_id, &req.header_secrets, &mut existing)?;
        self.close_session(id).await;
        self.inner
            .servers
            .write()
            .expect("mcp servers lock")
            .insert(id.to_string(), existing.clone());
        self.save_to_disk()?;
        self.sync_server_bindings(&existing);
        if existing.enabled {
            if let Err(error) = self.refresh_tools(id).await {
                tracing::warn!(%error, server_id = %id, "mcp update tool discovery failed");
            }
            if let Ok(updated) = self.get(id) {
                existing = updated;
            }
        }
        Ok(existing)
    }

    pub async fn delete(&self, id: &str) -> Result<(), McpError> {
        if let Ok(server) = self.get(id) {
            if server.market_source.starts_with("plugin:") {
                return Err(McpError(
                    "plugin connectors are removed by uninstalling the plugin".into(),
                ));
            }
        }
        self.close_session(id).await;
        if let Some(secrets) = &self.inner.secrets {
            let _ = secrets.delete_prefix(&format!("mcp/{id}/"));
        }
        self.unregister_server_tools(id);
        self.inner
            .servers
            .write()
            .expect("mcp servers lock")
            .remove(id);
        self.save_to_disk()
    }

    pub async fn refresh_tools(&self, id: &str) -> Result<Vec<McpToolDef>, McpError> {
        let server = self
            .get(id)
            .map_err(|error| McpError(format!("MCP server not found: {error}")))?;
        let timeout = if server.tool_timeout > 0 {
            server.tool_timeout as u64
        } else {
            30
        };
        let token = CancellationToken::new();
        let call_token = token.clone();
        let run = async move { self.refresh_tools_inner(server, call_token).await };
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(timeout)) => {
                token.cancel();
                Err(McpError("context deadline exceeded".into()))
            }
            result = run => result,
        }
    }

    async fn refresh_tools_inner(
        &self,
        mut server: McpServer,
        token: CancellationToken,
    ) -> Result<Vec<McpToolDef>, McpError> {
        self.close_session(&server.id).await;
        let mut dial_server = server.clone();
        let discovery_only = server.args.contains("${WORKDIR}");
        if discovery_only {
            dial_server.args = strip_unresolved_work_dir_roots(&server.args);
        }
        let config = self.transport_config(&dial_server);
        let dialer = self.inner.dialer.read().expect("mcp dialer lock").clone();
        let session = dialer
            .dial(config, None, token.clone())
            .await
            .map_err(|error| McpError(format!("connect: {error}")))?;
        let discovered_info = match session.list_tools(token.clone()).await {
            Ok(tools) => tools,
            Err(error) => {
                session.close().await;
                return Err(McpError(format!("discover tools: {error}")));
            }
        };
        if discovery_only {
            session.close().await;
        } else {
            self.inner.sessions.lock().await.insert(
                server.id.clone(),
                CachedSession {
                    session,
                    root: None,
                },
            );
        }
        let prev_enabled: HashMap<String, bool> = server
            .discovered_tools
            .iter()
            .map(|tool| (tool.name.clone(), tool.enabled))
            .collect();
        let discovered: Vec<McpToolDef> = discovered_info
            .into_iter()
            .map(|tool| {
                let enabled = prev_enabled.get(&tool.name).copied().unwrap_or(true);
                McpToolDef {
                    name: tool.name,
                    description: tool.description,
                    enabled,
                    input_schema: Some(if tool.input_schema.is_object() {
                        tool.input_schema
                    } else {
                        json!({"type":"object","properties":{}})
                    }),
                }
            })
            .collect();
        server.discovered_tools = discovered.clone();
        server.status = "connected".into();
        rebuild_enabled_tools(&mut server);
        self.inner
            .servers
            .write()
            .expect("mcp servers lock")
            .insert(server.id.clone(), server.clone());
        self.sync_server_bindings(&server);
        Ok(discovered)
    }

    pub async fn toggle_tool(
        &self,
        id: &str,
        tool_name: &str,
        enabled: bool,
    ) -> Result<McpServer, McpError> {
        let mut server = self
            .get(id)
            .map_err(|error| McpError(format!("MCP server not found: {error}")))?;
        let Some(tool) = server
            .discovered_tools
            .iter_mut()
            .find(|tool| tool.name == tool_name)
        else {
            return Err(McpError(format!("tool not found: {tool_name}")));
        };
        tool.enabled = enabled;
        rebuild_enabled_tools(&mut server);
        self.inner
            .servers
            .write()
            .expect("mcp servers lock")
            .insert(id.to_string(), server.clone());
        self.sync_server_bindings(&server);
        Ok(server)
    }

    pub async fn call_tool_for_client(
        &self,
        server_id: &str,
        tool_name: &str,
        arguments: Value,
        context: &ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let server = self
            .get(server_id)
            .map_err(|error| RunError::Tool(error.to_string()))?;
        if !server.enabled {
            return Err(RunError::Tool(format!(
                "MCP server {} is disabled",
                server.name
            )));
        }
        let timeout = if server.tool_timeout > 0 {
            server.tool_timeout as u64
        } else {
            300
        };
        let work_dir = context
            .workspace
            .as_ref()
            .map(|workspace| workspace.context().root.to_string_lossy().into_owned())
            .filter(|value| !value.trim().is_empty());
        let mut args = arguments;
        if !args.is_object() {
            args = json!({});
        }
        if server.id == CODE_GRAPH_SERVER_ID {
            let has_path = args
                .get("projectPath")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty());
            if !has_path {
                if let Some(work_dir) = &work_dir {
                    if let Some(object) = args.as_object_mut() {
                        object.insert("projectPath".into(), Value::String(work_dir.clone()));
                    }
                }
            }
        }
        let token = cancellation.child_token();
        let call_token = token.clone();
        let tool_name = tool_name.to_string();
        let run = async move {
            let session = self
                .open_session(&server, work_dir.as_deref(), &call_token)
                .await?;
            match session
                .call_tool(&tool_name, args.clone(), call_token.clone())
                .await
            {
                Ok(content) => Ok(content),
                Err(error) if is_stale_session_error(&error.to_string()) => {
                    self.close_session(&server.id).await;
                    let session = self
                        .open_session(&server, work_dir.as_deref(), &call_token)
                        .await?;
                    session
                        .call_tool(&tool_name, args, call_token.clone())
                        .await
                }
                Err(error) => Err(error),
            }
        };
        let content = tokio::select! {
            _ = cancellation.cancelled() => {
                token.cancel();
                return Err(RunError::Cancelled);
            }
            _ = tokio::time::sleep(Duration::from_secs(timeout)) => {
                token.cancel();
                return Err(RunError::Tool("context deadline exceeded".into()));
            }
            result = run => result?,
        };
        Ok(ToolResult {
            content,
            parts: vec![],
            meta: Value::Null,
        })
    }

    pub async fn auto_discover_all(&self) {
        for server in self.list() {
            if !server.enabled {
                continue;
            }
            if let Err(error) = self.refresh_tools(&server.id).await {
                tracing::warn!(%error, server_id = %server.id, "mcp startup discovery failed");
            }
        }
    }

    pub fn github_mcp_ready(&self) -> bool {
        let Ok(server) = self.get(crate::experts::GITHUB_EXPERT_ID) else {
            return false;
        };
        if !server.enabled {
            return false;
        }
        self.resolve_auth_headers(&server)
            .values()
            .any(|value| !value.trim().is_empty())
    }

    pub fn granted_tool_ids(&self, agent_mode: &str, mcp_servers: &[String]) -> Vec<String> {
        let registered = self.inner.registered.lock().expect("mcp registered lock");
        let servers = self.inner.servers.read().expect("mcp servers lock");
        let mut ids = vec![];
        for (server_id, tool_ids) in registered.iter() {
            let Some(server) = servers.get(server_id) else {
                continue;
            };
            let allowed = if agent_mode == "subagent" {
                mcp_servers.iter().any(|id| id == server_id)
            } else {
                server.ambient_mount
            };
            if !allowed {
                continue;
            }
            for id in tool_ids {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
        }
        ids.sort();
        ids
    }

    async fn open_session(
        &self,
        server: &McpServer,
        work_dir: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<Arc<dyn McpSession>, RunError> {
        let needs_work_dir = server.args.contains("${WORKDIR}");
        let work_dir = work_dir.map(|value| value.trim().to_string());
        if needs_work_dir {
            let cached = self
                .inner
                .sessions
                .lock()
                .await
                .get(&server.id)
                .filter(|cached| cached.root == work_dir)
                .map(|cached| cached.session.clone());
            if let Some(session) = cached {
                return Ok(session);
            }
            if work_dir.as_deref().unwrap_or("").is_empty() {
                return Err(RunError::Tool(format!(
                    "mcp server {}: ${{WORKDIR}} is unset",
                    server.id
                )));
            }
            self.close_session(&server.id).await;
        } else if let Some(cached) = self
            .inner
            .sessions
            .lock()
            .await
            .get(&server.id)
            .map(|cached| cached.session.clone())
        {
            return Ok(cached);
        }
        let config = self.transport_config(server);
        let dialer = self.inner.dialer.read().expect("mcp dialer lock").clone();
        let session = dialer
            .dial(
                config,
                if needs_work_dir {
                    work_dir.clone()
                } else {
                    None
                },
                cancellation.clone(),
            )
            .await
            .map_err(|error| RunError::Tool(error.to_string()))?;
        self.inner.sessions.lock().await.insert(
            server.id.clone(),
            CachedSession {
                session: session.clone(),
                root: if needs_work_dir { work_dir } else { None },
            },
        );
        Ok(session)
    }

    async fn close_session(&self, id: &str) {
        let cached = self.inner.sessions.lock().await.remove(id);
        if let Some(cached) = cached {
            cached.session.close().await;
        }
    }

    fn transport_config(&self, server: &McpServer) -> McpTransportConfig {
        let headers = self.resolve_auth_headers(server);
        let sandbox = self
            .inner
            .sandbox
            .read()
            .expect("mcp sandbox lock")
            .clone()
            .and_then(|runtime| runtime.sync().ok());
        let override_network = server.network.trim().to_lowercase();
        let network_policy = if matches!(override_network.as_str(), "deny" | "allow" | "allowlist")
        {
            override_network
        } else {
            sandbox
                .as_ref()
                .map(|synced| synced.config.network.clone())
                .unwrap_or_else(|| "deny".into())
        };
        let proxy_url = if network_policy == "allowlist" {
            sandbox
                .as_ref()
                .and_then(|synced| synced.proxy_url())
                .unwrap_or_default()
        } else {
            String::new()
        };
        McpTransportConfig {
            transport: server.transport.clone(),
            command: server.command.clone(),
            args: server.args.clone(),
            url: server.url.clone(),
            env: server.env.clone(),
            headers,
            network_policy,
            proxy_url,
        }
    }

    fn resolve_auth_headers(&self, server: &McpServer) -> BTreeMap<String, String> {
        let mut headers = server.headers.clone().unwrap_or_default();
        let Some(secrets) = &self.inner.secrets else {
            return headers;
        };
        if server.auth == MCP_AUTH_OAUTH || server.oauth_status == "connected" {
            if let Ok(Some(token)) = secrets.get(&secret_key_mcp_oauth_access(&server.id)) {
                if !token.is_empty() {
                    headers.insert("Authorization".into(), format!("Bearer {token}"));
                }
            }
        }
        for (header, key) in &server.secret_headers_ref {
            let key = if key.is_empty() {
                secret_key_mcp_header(&server.id, header)
            } else {
                key.clone()
            };
            if let Ok(Some(value)) = secrets.get(&key) {
                if !value.is_empty() {
                    headers.insert(header.clone(), value);
                }
            }
        }
        headers
    }

    fn store_header_secrets(
        &self,
        server_id: &str,
        secrets_to_store: &BTreeMap<String, String>,
        server: &mut McpServer,
    ) -> Result<(), McpError> {
        if secrets_to_store.is_empty() {
            return Ok(());
        }
        let Some(store) = &self.inner.secrets else {
            return Ok(());
        };
        if server.auth.is_empty() || server.auth == MCP_AUTH_NONE {
            server.auth = MCP_AUTH_HEADERS.into();
        }
        for (header, value) in secrets_to_store {
            if header.is_empty() || value.is_empty() {
                continue;
            }
            let key = secret_key_mcp_header(server_id, header);
            store
                .put(&key, value)
                .map_err(|error| McpError(error.to_string()))?;
            server.secret_headers_ref.insert(header.clone(), key);
            if let Some(headers) = server.headers.as_mut() {
                headers.remove(header);
            }
        }
        Ok(())
    }

    pub async fn begin_oauth(
        &self,
        id: &str,
        redirect_uri: &str,
    ) -> Result<(String, String), McpError> {
        let mut server = self
            .get(id)
            .map_err(|error| McpError(format!("MCP server not found: {error}")))?;
        if server.oauth_authorize_url.is_empty() {
            return Err(McpError("oauth authorize URL not configured".into()));
        }
        let state = format!("mcp-{id}-{}", unix_nanos());
        if let Some(secrets) = &self.inner.secrets {
            let _ = secrets.put(&secret_key_mcp_oauth_state(id), &state);
            if !redirect_uri.is_empty() {
                let _ = secrets.put(&secret_key_mcp_oauth_redirect(id), redirect_uri);
            }
        }
        server.auth = MCP_AUTH_OAUTH.into();
        server.oauth_status = "pending".into();
        self.inner
            .servers
            .write()
            .expect("mcp servers lock")
            .insert(id.to_string(), server.clone());
        let separator = if server.oauth_authorize_url.contains('?') {
            "&"
        } else {
            "?"
        };
        let mut url = format!(
            "{}{separator}response_type=code&state={state}",
            server.oauth_authorize_url
        );
        if !server.oauth_client_id.is_empty() {
            url.push_str(&format!("&client_id={}", server.oauth_client_id));
        }
        if !redirect_uri.is_empty() {
            url.push_str(&format!("&redirect_uri={redirect_uri}"));
        }
        if !server.oauth_scopes.is_empty() {
            url.push_str(&format!("&scope={}", server.oauth_scopes));
        }
        Ok((url, state))
    }

    pub async fn complete_oauth(
        &self,
        id: &str,
        code: &str,
        state: &str,
        access_token: &str,
    ) -> Result<McpServer, McpError> {
        let mut server = self
            .get(id)
            .map_err(|error| McpError(format!("MCP server not found: {error}")))?;
        if let Some(secrets) = &self.inner.secrets {
            if !state.is_empty() {
                if let Ok(Some(expected)) = secrets.get(&secret_key_mcp_oauth_state(id)) {
                    if !expected.is_empty() && expected != state {
                        return Err(McpError("oauth state mismatch".into()));
                    }
                }
            }
        }
        let mut token = access_token.to_string();
        if token.is_empty() && !code.is_empty() && !server.oauth_token_url.is_empty() {
            token = code.to_string();
        }
        if token.is_empty() {
            return Err(McpError("access token or code required".into()));
        }
        if let Some(secrets) = &self.inner.secrets {
            secrets
                .put(&secret_key_mcp_oauth_access(id), &token)
                .map_err(|error| McpError(error.to_string()))?;
        }
        server.auth = MCP_AUTH_OAUTH.into();
        server.oauth_status = "connected".into();
        self.close_session(id).await;
        self.inner
            .servers
            .write()
            .expect("mcp servers lock")
            .insert(id.to_string(), server.clone());
        self.sync_server_bindings(&server);
        if server.enabled {
            if let Err(error) = self.refresh_tools(id).await {
                tracing::warn!(%error, server_id = %id, "mcp oauth tool discovery failed");
            }
            if let Ok(updated) = self.get(id) {
                server = updated;
            }
        }
        Ok(server)
    }

    fn sync_server_bindings(&self, server: &McpServer) {
        let Some(catalog) = self.inner.catalog.read().expect("mcp catalog lock").clone() else {
            return;
        };
        let old = self
            .inner
            .registered
            .lock()
            .expect("mcp registered lock")
            .remove(&server.id)
            .unwrap_or_default();
        if !old.is_empty() {
            let _ = unregister_tools(&catalog, &old);
        }
        if !server.enabled {
            return;
        }
        let tools: Vec<McpTool> = server
            .discovered_tools
            .iter()
            .filter(|tool| tool.enabled)
            .map(|tool| McpTool {
                name: tool.name.clone(),
                description: tool.description.clone(),
                input_schema: tool
                    .input_schema
                    .clone()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}})),
                risk_level: "external".into(),
            })
            .collect();
        if tools.is_empty() {
            return;
        }
        let client: Arc<dyn McpClient> = Arc::new(ServerMcpClient {
            manager: self.clone(),
            server_id: server.id.clone(),
        });
        match mcp_sync_server(&catalog, &server.id, &server.name, client, tools) {
            Ok(ids) => {
                self.inner
                    .registered
                    .lock()
                    .expect("mcp registered lock")
                    .insert(server.id.clone(), ids);
            }
            Err(error) => {
                tracing::warn!(%error, server_id = %server.id, "mcp tool registration failed");
            }
        }
    }

    fn unregister_server_tools(&self, server_id: &str) {
        let old = self
            .inner
            .registered
            .lock()
            .expect("mcp registered lock")
            .remove(server_id)
            .unwrap_or_default();
        if old.is_empty() {
            return;
        }
        if let Some(catalog) = self.inner.catalog.read().expect("mcp catalog lock").clone() {
            let _ = unregister_tools(&catalog, &old);
        }
    }
}

struct ServerMcpClient {
    manager: McpManager,
    server_id: String,
}

#[async_trait]
impl McpClient for ServerMcpClient {
    async fn list_tools(&self) -> Result<Vec<McpTool>, RunError> {
        let server = self
            .manager
            .get(&self.server_id)
            .map_err(|error| RunError::Tool(error.to_string()))?;
        let cancellation = CancellationToken::new();
        let session = self
            .manager
            .open_session(&server, None, &cancellation)
            .await?;
        session.list_tools(cancellation).await
    }
    async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        context: &ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        self.manager
            .call_tool_for_client(&self.server_id, name, arguments, context, cancellation)
            .await
    }
}

fn resolve_codegraph_command(server: &mut McpServer) {
    let is_codegraph = server.id == CODE_GRAPH_SERVER_ID
        || server.catalog_id == CODE_GRAPH_SERVER_ID
        || server.command == "codegraph"
        || server.command == "codegraph.exe";
    if !is_codegraph {
        return;
    }
    let bin = crate::experts::resolve_codegraph_bin();
    if !bin.is_empty() {
        server.command = bin;
    }
    if server.env.trim().is_empty() {
        server.env = crate::experts::codegraph_mcp_env().to_string();
    }
}

fn normalize_server(server: &mut McpServer) {
    if server.transport.is_empty() {
        if !server.command.is_empty() {
            server.transport = "stdio".into();
        } else if !server.url.is_empty() {
            server.transport = "streamable-http".into();
        }
    }
    if server.tool_timeout <= 0 {
        server.tool_timeout = 300;
    }
    if server.enabled_tools.is_empty() {
        server.enabled_tools = vec!["*".into()];
    }
    if server.auth.is_empty() {
        server.auth = MCP_AUTH_NONE.into();
    }
}

fn rebuild_enabled_tools(server: &mut McpServer) {
    let enabled: Vec<String> = server
        .discovered_tools
        .iter()
        .filter(|tool| tool.enabled)
        .map(|tool| tool.name.clone())
        .collect();
    server.enabled_tools = if enabled.is_empty() {
        vec!["*".into()]
    } else {
        enabled
    };
}

fn mcp_spec_to_domain(id: &str, spec: McpSpecServer) -> McpServer {
    let env = spec
        .env
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n");
    let name = if spec.name.is_empty() {
        id.to_string()
    } else {
        spec.name
    };
    McpServer {
        id: id.to_string(),
        name,
        description: spec.description,
        transport: spec.transport,
        command: spec.command,
        args: spec.args,
        url: spec.url,
        env,
        headers: if spec.headers.is_empty() {
            None
        } else {
            Some(spec.headers)
        },
        auth: spec.auth,
        oauth_status: String::new(),
        catalog_id: spec.catalog_id,
        market_source: spec.market_source,
        enabled_tools: vec!["*".into()],
        discovered_tools: vec![],
        tool_timeout: spec.tool_timeout,
        status: String::new(),
        enabled: true,
        ambient_mount: spec.ambient_mount.unwrap_or(true),
        network: String::new(),
        ..Default::default()
    }
}

fn domain_to_mcp_spec(server: &McpServer) -> McpSpecServer {
    let mut env = BTreeMap::new();
    for line in server.env.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            env.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    McpSpecServer {
        transport: server.transport.clone(),
        command: server.command.clone(),
        args: server.args.clone(),
        url: server.url.clone(),
        env,
        headers: server.headers.clone().unwrap_or_default(),
        cwd: String::new(),
        name: server.name.clone(),
        description: server.description.clone(),
        auth: server.auth.clone(),
        catalog_id: server.catalog_id.clone(),
        market_source: server.market_source.clone(),
        ambient_mount: Some(server.ambient_mount),
        tool_timeout: server.tool_timeout,
    }
}

fn plugin_name_from_mcp_path(path: &Path) -> String {
    let parts: Vec<_> = path
        .to_string_lossy()
        .replace('\\', "/")
        .split('/')
        .map(String::from)
        .collect();
    for index in (0..parts.len()).rev() {
        if parts[index] == "plugins" && index + 1 < parts.len() {
            return parts[index + 1].clone();
        }
    }
    String::new()
}

fn strip_unresolved_work_dir_roots(args: &str) -> String {
    let fields: Vec<&str> = args.split_whitespace().collect();
    let mut out = vec![];
    let mut index = 0;
    while index < fields.len() {
        let field = fields[index];
        if (field == "--automation-read-root" || field == "--automation-write-root")
            && index + 1 < fields.len()
            && fields[index + 1] == "${WORKDIR}"
        {
            index += 2;
            continue;
        }
        out.push(field);
        index += 1;
    }
    out.join(" ")
}

fn is_stale_session_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "broken pipe",
        "connection closed",
        "connection reset",
        "eof",
        "session expired",
        "session invalid",
        "closed",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
}

fn secret_prefix_mcp(server_id: &str) -> String {
    format!("mcp/{server_id}/")
}
fn secret_key_mcp_header(server_id: &str, header: &str) -> String {
    format!("{}header/{header}", secret_prefix_mcp(server_id))
}
fn secret_key_mcp_oauth_access(server_id: &str) -> String {
    format!("{}oauth/access_token", secret_prefix_mcp(server_id))
}
fn secret_key_mcp_oauth_state(server_id: &str) -> String {
    format!("{}oauth/state", secret_prefix_mcp(server_id))
}
fn secret_key_mcp_oauth_redirect(server_id: &str) -> String {
    format!("{}oauth/redirect", secret_prefix_mcp(server_id))
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

// ---- connector catalog ----

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectorCatalogEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub transport: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub args: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub env: String,
    pub auth: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub docs_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_authorize_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_token_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub oauth_scopes: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub tool_timeout: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ambient_mount: Option<bool>,
}

pub fn default_connector_catalog() -> Vec<ConnectorCatalogEntry> {
    vec![
        ConnectorCatalogEntry {
            id: "composio".into(),
            name: "Composio Connect".into(),
            description: "1000+ apps via meta-tools (search → connect → execute). Managed OAuth.".into(),
            category: "gateway".into(),
            transport: "streamable-http".into(),
            url: "https://connect.composio.dev/mcp".into(),
            auth: MCP_AUTH_HEADERS.into(),
            docs_url: "https://docs.composio.dev/".into(),
            region: "global".into(),
            tags: vec!["slack".into(), "gmail".into(), "github".into(), "notion".into(), "gateway".into()],
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "openconnector".into(),
            name: "OpenConnector (self-hosted)".into(),
            description: "Open-source auth gateway. Point at your local OpenConnector MCP endpoint.".into(),
            category: "gateway".into(),
            transport: "streamable-http".into(),
            url: "http://localhost:3000/mcp".into(),
            auth: MCP_AUTH_NONE.into(),
            docs_url: "https://github.com/oomol-lab/open-connector".into(),
            region: "global".into(),
            tags: vec!["gateway".into(), "self-hosted".into()],
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "notion-mcp".into(),
            name: "Notion MCP".into(),
            description: "Notion workspace via remote MCP (OAuth).".into(),
            category: "saas".into(),
            transport: "streamable-http".into(),
            url: "https://mcp.notion.com/mcp".into(),
            auth: MCP_AUTH_OAUTH.into(),
            docs_url: "https://developers.notion.com/".into(),
            region: "global".into(),
            tags: vec!["notion".into(), "docs".into()],
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "feishu-docs".into(),
            name: "Feishu / Lark Docs MCP".into(),
            description: "Feishu documents & wiki via community/official MCP. Prefer outbound IM channel for chat; use MCP for doc actions.".into(),
            category: "china".into(),
            transport: "stdio".into(),
            command: "npx".into(),
            args: "-y @larksuiteoapi/lark-mcp".into(),
            auth: MCP_AUTH_HEADERS.into(),
            docs_url: "https://open.feishu.cn/".into(),
            region: "cn".into(),
            tags: vec!["feishu".into(), "lark".into(), "docs".into(), "bitable".into()],
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "feishu-bitable".into(),
            name: "Feishu Bitable (via OpenConnector/Composio)".into(),
            description: "Multidimensional tables — connect through a gateway MCP after Phase-0 wiring.".into(),
            category: "china".into(),
            transport: "streamable-http".into(),
            url: "http://localhost:3000/mcp".into(),
            auth: MCP_AUTH_NONE.into(),
            docs_url: "https://open.feishu.cn/document/server-docs/docs/bitable-v1/bitable-overview".into(),
            region: "cn".into(),
            tags: vec!["feishu".into(), "bitable".into(), "sheets".into()],
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "filesystem-mcp".into(),
            name: "Filesystem MCP (local)".into(),
            description: "Reference stdio MCP for local files — useful for testing CallTool wiring.".into(),
            category: "local".into(),
            transport: "stdio".into(),
            command: "npx".into(),
            args: "-y @modelcontextprotocol/server-filesystem".into(),
            auth: MCP_AUTH_NONE.into(),
            docs_url: "https://github.com/modelcontextprotocol/servers".into(),
            region: "global".into(),
            tags: vec!["local".into(), "files".into(), "test".into()],
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "danmo-make".into(),
            name: "Danmo Make".into(),
            description: "Local image/video/audio generation via Danmo Make MCP (bound-only; use with danmo-make expert).".into(),
            category: "local".into(),
            transport: "streamable-http".into(),
            url: resolve_local_mcp_url(".danmo-make", "7800"),
            auth: MCP_AUTH_NONE.into(),
            docs_url: "https://github.com/danmo-ai/danmo-make".into(),
            region: "global".into(),
            tags: vec!["danmo-make".into(), "image".into(), "video".into(), "audio".into(), "generation".into(), "local".into()],
            tool_timeout: 900,
            ambient_mount: Some(false),
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "danmo-novel".into(),
            name: "Danmo Novel".into(),
            description: "Local fiction production via Danmo Novel MCP (bound-only; use with danmo-novel expert). Candidate-accept only.".into(),
            category: "local".into(),
            transport: "streamable-http".into(),
            url: resolve_local_mcp_url(".danmo-novel", "7804"),
            auth: MCP_AUTH_NONE.into(),
            docs_url: "https://github.com/danmo-ai/danmo-novel".into(),
            region: "global".into(),
            tags: vec!["danmo-novel".into(), "novel".into(), "writing".into(), "local".into()],
            tool_timeout: 900,
            ambient_mount: Some(false),
            ..Default::default()
        },
        ConnectorCatalogEntry {
            id: "github".into(),
            name: "GitHub".into(),
            description: "Official GitHub remote MCP (bound-only; use with github expert + local gh CLI).".into(),
            category: "saas".into(),
            transport: "streamable-http".into(),
            url: "https://api.githubcopilot.com/mcp/".into(),
            auth: MCP_AUTH_HEADERS.into(),
            docs_url: "https://github.com/github/github-mcp-server".into(),
            region: "global".into(),
            tags: vec!["github".into(), "code".into(), "mcp".into(), "bound".into()],
            tool_timeout: 120,
            ambient_mount: Some(false),
            ..Default::default()
        },
    ]
}

fn resolve_local_mcp_url(home_subdir: &str, default_port: &str) -> String {
    let port = std::env::var("HOME")
        .ok()
        .and_then(|home| {
            std::fs::read_to_string(Path::new(&home).join(home_subdir).join("api.port")).ok()
        })
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default_port.to_string());
    format!("http://127.0.0.1:{port}/mcp/")
}

pub fn install_catalog_entry(entry: &ConnectorCatalogEntry, name: &str) -> UpsertMcpServerRequest {
    let name = if name.is_empty() {
        entry.name.clone()
    } else {
        name.to_string()
    };
    let timeout = if entry.tool_timeout > 0 {
        entry.tool_timeout
    } else {
        300
    };
    UpsertMcpServerRequest {
        name,
        description: entry.description.clone(),
        transport: entry.transport.clone(),
        command: entry.command.clone(),
        args: entry.args.clone(),
        url: entry.url.clone(),
        env: entry.env.clone(),
        auth: entry.auth.clone(),
        oauth_authorize_url: entry.oauth_authorize_url.clone(),
        oauth_token_url: entry.oauth_token_url.clone(),
        oauth_scopes: entry.oauth_scopes.clone(),
        catalog_id: entry.id.clone(),
        enabled: true,
        enabled_tools: vec!["*".into()],
        tool_timeout: timeout,
        ambient_mount: Some(entry.ambient_mount.unwrap_or(true)),
        ..Default::default()
    }
}

fn api_error_from_mcp(error: McpError) -> crate::ApiError {
    crate::ApiError::internal(error.to_string())
}

// ---- REST handlers ----

pub(crate) async fn list_servers(
    State(state): State<crate::AppState>,
) -> Result<Json<Vec<McpServer>>, crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    Ok(Json(manager.list()))
}

pub(crate) async fn create_server(
    State(state): State<crate::AppState>,
    Json(request): Json<UpsertMcpServerRequest>,
) -> Result<(StatusCode, Json<McpServer>), crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    let server = manager.create(request).await.map_err(api_error_from_mcp)?;
    Ok((StatusCode::CREATED, Json(server)))
}

pub(crate) async fn get_server(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<McpServer>, crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    manager
        .get(&id)
        .map(Json)
        .map_err(|error| crate::ApiError::new(StatusCode::NOT_FOUND, error.to_string()))
}

pub(crate) async fn update_server(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<UpsertMcpServerRequest>,
) -> Result<Json<McpServer>, crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    manager
        .update(&id, request)
        .await
        .map(Json)
        .map_err(api_error_from_mcp)
}

pub(crate) async fn delete_server(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    manager.delete(&id).await.map_err(api_error_from_mcp)?;
    Ok(Json(json!({"status":"ok"})))
}

pub(crate) async fn refresh_tools(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    let tools = manager
        .refresh_tools(&id)
        .await
        .map_err(api_error_from_mcp)?;
    Ok(Json(json!({"tools":tools})))
}

#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
pub(crate) struct ToggleToolRequest {
    #[serde(default)]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    enabled: bool,
}

pub(crate) async fn toggle_tool(
    State(state): State<crate::AppState>,
    AxumPath((id, tool_name)): AxumPath<(String, String)>,
    Json(request): Json<ToggleToolRequest>,
) -> Result<Json<McpServer>, crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    manager
        .toggle_tool(&id, &tool_name, request.enabled)
        .await
        .map(Json)
        .map_err(api_error_from_mcp)
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct BeginOAuthRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    redirect_uri: String,
}

pub(crate) async fn begin_oauth(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
    crate::json::LenientJson(request): crate::json::LenientJson<BeginOAuthRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let redirect_uri = request
        .map(|request| request.redirect_uri)
        .unwrap_or_default();
    let manager = crate::mcp_manager(&state)?;
    let (url, oauth_state) = manager
        .begin_oauth(&id, &redirect_uri)
        .await
        .map_err(|error| crate::ApiError::new(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(json!({"authorizeUrl":url,"state":oauth_state})))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct CompleteOAuthRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    code: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    state: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    access_token: String,
}

pub(crate) async fn complete_oauth(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<CompleteOAuthRequest>,
) -> Result<Json<McpServer>, crate::ApiError> {
    let manager = crate::mcp_manager(&state)?;
    manager
        .complete_oauth(&id, &request.code, &request.state, &request.access_token)
        .await
        .map(Json)
        .map_err(|error| crate::ApiError::new(StatusCode::BAD_REQUEST, error.to_string()))
}

pub(crate) async fn list_catalog() -> Json<Vec<ConnectorCatalogEntry>> {
    Json(default_connector_catalog())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct InstallCatalogRequest {
    #[serde(default)]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    name: String,
}

pub(crate) async fn install_catalog(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
    crate::json::LenientJson(body): crate::json::LenientJson<InstallCatalogRequest>,
) -> Result<(StatusCode, Json<McpServer>), crate::ApiError> {
    let entry = default_connector_catalog()
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| {
            crate::ApiError::new(StatusCode::NOT_FOUND, "catalog entry not found".into())
        })?;
    let manager = crate::mcp_manager(&state)?;
    let name = body.map(|body| body.name).unwrap_or_default();
    let request = install_catalog_entry(&entry, &name);
    let server = manager.create(request).await.map_err(api_error_from_mcp)?;
    Ok((StatusCode::CREATED, Json(server)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::{ProductManager, ProductStore};
    use crate::secrets::WorkSecretStore;
    use serde_json::json;

    struct MockSession {
        tools: Vec<McpTool>,
    }
    #[async_trait]
    impl McpSession for MockSession {
        async fn list_tools(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<Vec<McpTool>, RunError> {
            Ok(self.tools.clone())
        }
        async fn call_tool(
            &self,
            name: &str,
            arguments: Value,
            _cancellation: CancellationToken,
        ) -> Result<String, RunError> {
            Ok(format!("{name}:{arguments}"))
        }
        async fn close(&self) {}
    }

    struct MockDialer {
        tools: Vec<McpTool>,
        calls: Mutex<Vec<(McpTransportConfig, Option<String>)>>,
    }
    #[async_trait]
    impl McpDialer for MockDialer {
        async fn dial(
            &self,
            config: McpTransportConfig,
            work_dir: Option<String>,
            _cancellation: CancellationToken,
        ) -> Result<Arc<dyn McpSession>, RunError> {
            self.calls.lock().unwrap().push((config, work_dir));
            Ok(Arc::new(MockSession {
                tools: self.tools.clone(),
            }))
        }
    }

    fn tool(name: &str) -> McpTool {
        McpTool {
            name: name.into(),
            description: format!("{name} tool"),
            input_schema: json!({"type":"object"}),
            risk_level: "external".into(),
        }
    }

    #[tokio::test]
    async fn create_persists_ambient_auth_and_syncs_discovered_tools() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let secrets = Arc::new(WorkSecretStore::new(data.join("work.db")));
        let catalog = Arc::new(ToolCatalog::default());
        let dialer = Arc::new(MockDialer {
            tools: vec![tool("search"), tool("read")],
            calls: Mutex::new(vec![]),
        });
        let manager = McpManager::open(&data, Some(secrets.clone()))
            .unwrap()
            .with_catalog(catalog.clone())
            .with_dialer(dialer.clone());
        let server = manager
            .create(UpsertMcpServerRequest {
                id: "github".into(),
                name: "GitHub".into(),
                transport: "streamable-http".into(),
                url: "https://api.githubcopilot.com/mcp/".into(),
                auth: MCP_AUTH_HEADERS.into(),
                catalog_id: "github".into(),
                enabled: true,
                ambient_mount: Some(false),
                header_secrets: BTreeMap::from([(
                    "Authorization".to_string(),
                    "Bearer ghp_test".to_string(),
                )]),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(server.status, "connected");
        assert_eq!(server.discovered_tools.len(), 2);
        assert_eq!(
            server
                .secret_headers_ref
                .get("Authorization")
                .map(String::as_str),
            Some("mcp/github/header/Authorization")
        );
        assert_eq!(
            secrets
                .get("mcp/github/header/Authorization")
                .unwrap()
                .as_deref(),
            Some("Bearer ghp_test")
        );
        assert_eq!(manager.granted_tool_ids("primary", &[]).len(), 0);
        assert_eq!(
            manager
                .granted_tool_ids("subagent", &["github".into()])
                .len(),
            2
        );
        assert!(catalog.get("mcp_github_search").is_ok());
        assert!(catalog.get("mcp_github_read").is_ok());

        let raw = std::fs::read_to_string(data.join("mcp.json")).unwrap();
        let doc: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(doc["mcpServers"]["github"]["ambientMount"], false);
        assert_eq!(doc["mcpServers"]["github"]["auth"], "headers");
        assert_eq!(doc["mcpServers"]["github"]["catalogId"], "github");
        let reloaded = McpManager::open(&data, Some(secrets)).unwrap();
        let github = reloaded.get("github").unwrap();
        assert!(!github.ambient_mount);
        assert_eq!(github.auth, "headers");
        assert_eq!(github.catalog_id, "github");
    }

    #[tokio::test]
    async fn toggle_disabled_and_delete_update_catalog_and_tool_timeout() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(ToolCatalog::default());
        let dialer = Arc::new(MockDialer {
            tools: vec![tool("ping")],
            calls: Mutex::new(vec![]),
        });
        let manager = McpManager::open(&data, None)
            .unwrap()
            .with_catalog(catalog.clone())
            .with_dialer(dialer);
        manager
            .create(UpsertMcpServerRequest {
                id: "srv".into(),
                name: "My Server".into(),
                transport: "stdio".into(),
                command: "mock".into(),
                enabled: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(catalog.get("mcp_my_server_ping").is_ok());
        let toggled = manager.toggle_tool("srv", "ping", false).await.unwrap();
        assert_eq!(toggled.enabled_tools, vec!["*"]);
        assert!(catalog.get("mcp_my_server_ping").is_err());
        manager.delete("srv").await.unwrap();
        assert!(manager.get("srv").is_err());
        assert_eq!(manager.list().len(), 0);
    }

    #[tokio::test]
    async fn workdir_placeholder_is_stripped_for_discovery_and_resolved_for_calls() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(ToolCatalog::default());
        let dialer = Arc::new(MockDialer {
            tools: vec![tool("list_commands")],
            calls: Mutex::new(vec![]),
        });
        let manager = McpManager::open(&data, None)
            .unwrap()
            .with_catalog(catalog)
            .with_dialer(dialer.clone());
        manager
            .create(UpsertMcpServerRequest {
                id: "wordcraft".into(),
                name: "WordCraft".into(),
                transport: "stdio".into(),
                command: "wordcraft-cli".into(),
                args: "mcp --automation-read-root ${WORKDIR} --automation-write-root ${WORKDIR}"
                    .into(),
                enabled: true,
                ..Default::default()
            })
            .await
            .unwrap();
        {
            let calls = dialer.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0.args, "mcp");
        }
        let context = ToolContext {
            workspace: Some(
                crate::project::WorkWorkspaceResolver::new(crate::project::ProjectManager::new(
                    Arc::new(crate::product::ProductStore::in_memory().unwrap()),
                    temp.path(),
                ))
                .workspace_for_project("")
                .unwrap(),
            ),
            ..Default::default()
        };
        manager
            .call_tool_for_client(
                "wordcraft",
                "list_commands",
                json!({}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let calls = dialer.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[1].0.args.contains("${WORKDIR}"));
        assert!(calls[1].1.is_some());
    }

    struct Factory {
        provider: Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait]
    impl danmo_agent::RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &agent_core::SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<danmo_agent::ProviderPreparation, danmo_agent::AgentError> {
            Ok(danmo_agent::ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn product_turn_mounts_ambient_mcp_tools_and_executes_via_manager() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "mcp-call",
                        "mcp_my_server_ping",
                        json!({"value":1}),
                    )],
                    ..Default::default()
                },
                agent_runtime::trace::TraceChatProvider::text("done"),
            ],
        ));
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        let dialer = Arc::new(MockDialer {
            tools: vec![tool("ping")],
            calls: Mutex::new(vec![]),
        });
        let manager = McpManager::open(&data, None)
            .unwrap()
            .with_catalog(agent.tool_catalog())
            .with_dialer(dialer);
        manager
            .create(UpsertMcpServerRequest {
                id: "my-server".into(),
                name: "My Server".into(),
                transport: "stdio".into(),
                command: "mock".into(),
                enabled: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let products = ProductManager::new(store.clone(), agent.clone())
            .with_mcp(manager)
            .with_tool_grants(vec![]);
        let session = products
            .create_session(crate::product::CreateSessionRequest {
                content: "use mcp".into(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = store.list_turns(&session.id).unwrap().remove(0);
        let result = agent.wait_result(&turn.agent_run_id).await.unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(result.summary, "done");
        let events = crate::product::run_presentation_events(&agent, &turn.agent_run_id).unwrap();
        assert!(events.iter().any(|event| {
            event.kind == "tool.completed"
                && event.payload["name"] == "mcp_my_server_ping"
                && event.payload["output"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("ping:")
        }));
    }

    #[tokio::test]
    async fn mcp_rest_crud_refresh_toggle_and_catalog_contract() {
        use axum::body::Body;
        use tower::ServiceExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                data.join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = Arc::new(crate::model_settings::ModelSettingsManager::new(
            Arc::new(
                crate::model_settings::FileModelSettingsStore::new(data.join("settings")).unwrap(),
            ),
            catalog.clone(),
        ));
        let dialer = Arc::new(MockDialer {
            tools: vec![tool("ping")],
            calls: Mutex::new(vec![]),
        });
        let manager = McpManager::open(&data, None).unwrap().with_dialer(dialer);
        let app = crate::AppState::local(catalog, settings)
            .with_mcp_manager(manager)
            .router();
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/v1/mcp/servers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id":"my-server",
                            "name":"My Server",
                            "transport":"stdio",
                            "command":"mock",
                            "enabled":true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let server: McpServer = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(server.status, "connected");
        assert_eq!(server.discovered_tools.len(), 1);
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("PATCH")
                    .uri("/api/v1/mcp/servers/my-server/tools/ping")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"enabled":false}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let toggled: McpServer = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!toggled.discovered_tools[0].enabled);
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/v1/mcp/servers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let listed: Vec<McpServer> = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(listed.len(), 1);
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/v1/mcp/catalog")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let catalog: Vec<ConnectorCatalogEntry> = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(catalog.iter().any(|entry| entry.id == "github"));
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/mcp/servers/my-server")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/v1/mcp/servers/my-server")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn plugin_mcp_files_load_as_plugin_source_and_are_not_persisted() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let plugin_dir = temp.path().join("plugins/demo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let mcp_path = plugin_dir.join("mcp.json");
        std::fs::write(
            &mcp_path,
            json!({
                "mcpServers": {
                    "demo-srv": {
                        "type": "streamable-http",
                        "url": "http://127.0.0.1:9999/mcp/",
                        "name": "Demo Server",
                        "ambientMount": false,
                        "toolTimeout": 60
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let manager = McpManager::open(&data, None).unwrap();
        manager.set_plugin_mcp_files(vec![mcp_path]);
        let server = manager.get("demo-srv").unwrap();
        assert!(server.enabled);
        assert!(!server.ambient_mount);
        assert_eq!(server.market_source, "plugin:demo");
        assert_eq!(server.tool_timeout, 60);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("mcp.json"),
            json!({
                "mcpServers": {
                    "demo-srv": {
                        "type": "streamable-http",
                        "url": "http://127.0.0.1:1/mcp/",
                        "auth": "none"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        manager.set_plugin_mcp_files(vec![plugin_dir.join("mcp.json")]);
        let kept = manager.get("demo-srv").unwrap();
        assert_eq!(kept.market_source, "plugin:demo");
        assert_eq!(kept.url, "http://127.0.0.1:9999/mcp/");
        assert_eq!(kept.tool_timeout, 60);
        let delete_err = manager.delete("demo-srv").await.unwrap_err();
        assert!(delete_err.0.contains("uninstalling the plugin"));
        manager
            .create(UpsertMcpServerRequest {
                id: "local".into(),
                name: "Local".into(),
                transport: "stdio".into(),
                command: "mock".into(),
                enabled: false,
                ..Default::default()
            })
            .await
            .unwrap();
        let doc: Value =
            serde_json::from_str(&std::fs::read_to_string(data.join("mcp.json")).unwrap()).unwrap();
        assert!(doc["mcpServers"].get("local").is_some());
        assert!(doc["mcpServers"].get("demo-srv").is_none());
    }
}
