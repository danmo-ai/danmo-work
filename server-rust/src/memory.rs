use std::sync::Arc;

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent};
use llm_client::Tool;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::product::{new_id, now, ProductError, ProductStore};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductMemory {
    pub id: String,
    pub scope: String,
    pub scope_id: String,
    pub key: String,
    pub content: String,
    pub updated_at: String,
}

impl ProductStore {
    pub fn upsert_memory(&self, memory: &ProductMemory) -> Result<ProductMemory, ProductError> {
        let mut saved = memory.clone();
        if let Some(existing) = self.memory_by_key(&memory.scope, &memory.scope_id, &memory.key)? {
            saved.id = existing.id;
        } else if saved.id.is_empty() {
            saved.id = new_id("mem");
        }
        saved.updated_at = now();
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO product_memories(id,scope,scope_id,key,content,updated_at) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(scope,scope_id,key) DO UPDATE SET content=excluded.content,updated_at=excluded.updated_at",
            params![saved.id,saved.scope,saved.scope_id,saved.key,saved.content,saved.updated_at],
        )?;
        Ok(saved)
    }
    pub fn memory_by_key(
        &self,
        scope: &str,
        scope_id: &str,
        key: &str,
    ) -> Result<Option<ProductMemory>, ProductError> {
        self.conn.lock().expect("product store lock").query_row(
            "SELECT id,scope,scope_id,key,content,updated_at FROM product_memories WHERE scope=?1 AND scope_id=?2 AND key=?3",
            params![scope,scope_id,key], memory_from_row,
        ).optional().map_err(ProductError::from)
    }
    pub fn memories(&self) -> Result<Vec<ProductMemory>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare("SELECT id,scope,scope_id,key,content,updated_at FROM product_memories ORDER BY updated_at DESC,id")?;
        let rows = statement.query_map([], memory_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    pub fn search_memories(
        &self,
        scopes: &[(String, String)],
        include_all_agents: bool,
        scope: &str,
        key: &str,
        query: &str,
        top_k: usize,
    ) -> Result<Vec<ProductMemory>, ProductError> {
        let query = query.trim().to_lowercase();
        let mut output = vec![];
        for memory in self.memories()? {
            let visible = include_all_agents && memory.scope == "agent"
                || scopes
                    .iter()
                    .any(|(scope, id)| memory.scope == *scope && memory.scope_id == *id);
            if !visible
                || (!scope.is_empty() && memory.scope != scope)
                || (!key.is_empty() && memory.key != key)
            {
                continue;
            }
            if !query.is_empty() {
                let haystack = format!("{} {}", memory.key, memory.content).to_lowercase();
                if !query.split_whitespace().any(|word| haystack.contains(word))
                    && !haystack.contains(&query)
                {
                    continue;
                }
            }
            output.push(memory);
            if top_k > 0 && output.len() >= top_k {
                break;
            }
        }
        Ok(output)
    }
    pub fn delete_memory(
        &self,
        scope: &str,
        scope_id: &str,
        key: &str,
    ) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "DELETE FROM product_memories WHERE scope=?1 AND scope_id=?2 AND key=?3",
            params![scope, scope_id, key],
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum MemoryOperation {
    Read,
    Update,
}
struct MemoryToolHandler {
    operation: MemoryOperation,
    store: Arc<ProductStore>,
    config_manager: Option<crate::product_config::ConfigManager>,
}
#[async_trait]
impl ToolHandler for MemoryToolHandler {
    fn name(&self) -> &str {
        match self.operation {
            MemoryOperation::Read => "memory_read",
            MemoryOperation::Update => "memory_update",
        }
    }
    fn describe(&self, arguments: &Value) -> String {
        match self.operation {
            MemoryOperation::Update => {
                let key = string_arg(arguments, "key");
                let scope = string_arg(arguments, "scope");
                if key.is_empty() {
                    "memory_update".into()
                } else if scope.is_empty() {
                    format!("memory_update {key}")
                } else {
                    format!("memory_update {scope}/{key}")
                }
            }
            MemoryOperation::Read => {
                for field in ["key", "query", "scope"] {
                    let value = string_arg(arguments, field);
                    if !value.is_empty() {
                        return format!("memory_read {value}");
                    }
                }
                "memory_read".into()
            }
        }
    }
    fn schema(&self) -> Tool {
        match self.operation {
            MemoryOperation::Update => Tool {
                name: self.name().into(), description: Some("Write or append a durable user/project/agent memory. Do not store secrets, large files, or short-lived todos.".into()),
                parameters: json!({"type":"object","properties":{
                    "scope":{"type":"string","enum":["user","project","agent"]},"key":{"type":"string"},
                    "content":{"type":"string"},"mode":{"type":"string","enum":["set","append"],"default":"set"}
                },"required":["scope","key","content"]}),
            },
            MemoryOperation::Read => Tool {
                name: self.name().into(), description: Some("Read durable memories visible to the current user, project, and agent. Supports exact key and keyword query.".into()),
                parameters: json!({"type":"object","properties":{
                    "scope":{"type":"string","enum":["user","project","agent"]},"key":{"type":"string"},"query":{"type":"string"}
                }}),
            },
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        match self.operation {
            MemoryOperation::Update => self.update(arguments, context),
            MemoryOperation::Read => self.read(arguments, context),
        }
    }
}
impl MemoryToolHandler {
    fn update(&self, arguments: Value, context: &ToolContext) -> Result<ToolResult, RunError> {
        let scope = resolve_scope(&arguments, context, true)?;
        let key = string_arg(&arguments, "key").trim().to_owned();
        let mut content = string_arg(&arguments, "content").trim().to_owned();
        if key.is_empty() {
            return Err(RunError::Tool("key is required".into()));
        }
        if content.is_empty() {
            return Err(RunError::Tool("content is required".into()));
        }
        let mut mode = string_arg(&arguments, "mode").trim().to_lowercase();
        if mode.is_empty() {
            mode = "set".into();
        }
        if !matches!(mode.as_str(), "set" | "append") {
            return Err(RunError::Tool("mode must be set or append".into()));
        }
        if mode == "append" {
            if let Some(existing) = self
                .store
                .memory_by_key(&scope.0, &scope.1, &key)
                .map_err(tool_error)?
            {
                if !existing.content.trim().is_empty() {
                    content = format!("{}\n{content}", existing.content.trim());
                }
            }
        }
        let saved = self
            .store
            .upsert_memory(&ProductMemory {
                scope: scope.0,
                scope_id: scope.1,
                key,
                content,
                ..Default::default()
            })
            .map_err(tool_error)?;
        let summary = if saved.content.chars().count() > 200 {
            format!("{}…", saved.content.chars().take(200).collect::<String>())
        } else {
            saved.content.clone()
        };
        Ok(ToolResult {
            content: format!("Memory saved [{}] {}: {summary}", saved.scope, saved.key),
            parts: vec![],
            meta: Value::Null,
        })
    }
    fn read(&self, arguments: Value, context: &ToolContext) -> Result<ToolResult, RunError> {
        let mut scopes = vec![("user".into(), "default".into())];
        if !context.project_id.is_empty() {
            scopes.push(("project".into(), context.project_id.clone()));
        }
        if !context.agent_id.is_empty() {
            scopes.push(("agent".into(), context.agent_id.clone()));
        }
        let scope = string_arg(&arguments, "scope");
        if !scope.is_empty() {
            resolve_scope(&arguments, context, false)?;
        }
        let top_k = self
            .config_manager
            .as_ref()
            .and_then(|manager| manager.runtime_config().ok())
            .and_then(|runtime| runtime.pointer("/memory/readTopK").and_then(Value::as_u64))
            .filter(|value| *value > 0)
            .unwrap_or(10) as usize;
        let hits = self
            .store
            .search_memories(
                &scopes,
                false,
                &scope,
                string_arg(&arguments, "key").trim(),
                string_arg(&arguments, "query").trim(),
                top_k,
            )
            .map_err(tool_error)?;
        let items: Vec<Value> = hits
            .into_iter()
            .map(|memory| json!({"scope":memory.scope,"key":memory.key,"content":memory.content}))
            .collect();
        if items.is_empty() {
            return Ok(ToolResult {
                content: "[]".into(),
                parts: vec![],
                meta: Value::Null,
            });
        }
        let count = items.len();
        Ok(ToolResult {
            content: serde_json::to_string_pretty(&items)
                .map_err(|error| RunError::Tool(error.to_string()))?,
            parts: vec![],
            meta: json!({"count": count}),
        })
    }
}

fn resolve_scope(
    arguments: &Value,
    context: &ToolContext,
    required: bool,
) -> Result<(String, String), RunError> {
    let raw = string_arg(arguments, "scope");
    let scope = raw.trim().to_lowercase();
    match scope.as_str() {
        "user" => Ok((scope, "default".into())),
        "project" => {
            if context.project_id.is_empty() {
                Err(RunError::Tool(
                    "project scope requires an active project".into(),
                ))
            } else {
                Ok((scope, context.project_id.clone()))
            }
        }
        "agent" => {
            if context.agent_id.is_empty() {
                Err(RunError::Tool(
                    "agent scope requires an active agent".into(),
                ))
            } else {
                Ok((scope, context.agent_id.clone()))
            }
        }
        _ if !required && raw.is_empty() => Ok((String::new(), String::new())),
        _ => Err(RunError::Tool(
            "scope must be user, project, or agent".into(),
        )),
    }
}
fn memory_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProductMemory> {
    Ok(ProductMemory {
        id: row.get(0)?,
        scope: row.get(1)?,
        scope_id: row.get(2)?,
        key: row.get(3)?,
        content: row.get(4)?,
        updated_at: row.get(5)?,
    })
}
fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into()
}
fn tool_error(error: ProductError) -> RunError {
    RunError::Tool(error.to_string())
}

pub fn memory_tool_ids() -> Vec<String> {
    vec!["memory_read".into(), "memory_update".into()]
}
pub fn register_memory_tools(
    agent: &EmbeddedAgent,
    store: Arc<ProductStore>,
) -> Result<(), AgentError> {
    register_memory_tools_with_config(agent, store, None)
}

pub fn register_memory_tools_with_config(
    agent: &EmbeddedAgent,
    store: Arc<ProductStore>,
    config_manager: Option<crate::product_config::ConfigManager>,
) -> Result<(), AgentError> {
    for operation in [MemoryOperation::Read, MemoryOperation::Update] {
        let handler = Arc::new(MemoryToolHandler {
            operation,
            store: store.clone(),
            config_manager: config_manager.clone(),
        });
        let name = handler.name().to_owned();
        crate::tool_schemas::register_tool(
            agent,
            agent_tool_registry::ToolDescriptor {
                id: name.clone(),
                name: name.clone(),
                description: name.clone(),
                parameters: handler.schema().parameters,
                risk_level: "low".into(),
                kind: if matches!(operation, MemoryOperation::Read) {
                    agent_core::ToolKind::Read
                } else {
                    agent_core::ToolKind::Write
                },
                access: vec![agent_core::ToolAccess::ExternalState],
                trust: agent_core::ToolTrust::TrustedLocal,
                executor_url: format!("local://{name}"),
                scope: String::new(),
                version: 1,
                enabled: true,
                source: "external".into(),
            },
            handler,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn memory_scopes_append_search_and_delete_match_go_behavior() {
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let context = ToolContext {
            project_id: "project-1".into(),
            agent_id: "agent-1".into(),
            ..Default::default()
        };
        let other_context = ToolContext {
            project_id: "project-2".into(),
            agent_id: "agent-1".into(),
            ..Default::default()
        };
        let empty_context = ToolContext {
            agent_id: "agent-1".into(),
            ..Default::default()
        };
        let update = MemoryToolHandler {
            operation: MemoryOperation::Update,
            store: store.clone(),
            config_manager: None,
        };
        let read = MemoryToolHandler {
            operation: MemoryOperation::Read,
            store: store.clone(),
            config_manager: None,
        };
        update
            .execute(
                json!({"scope":"user","key":"language","content":"Rust"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        update
            .execute(
                json!({"scope":"user","key":"language","content":"Chinese","mode":"append"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        update
            .execute(
                json!({"scope":"project","key":"style","content":"Use tabs"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        update
            .execute(
                json!({"scope":"project","key":"other","content":"hidden"}),
                &other_context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let result = read
            .execute(json!({}), &context, CancellationToken::new())
            .await
            .unwrap();
        assert!(result.content.contains("Rust\\nChinese"));
        assert!(result.content.contains("Use tabs"));
        assert!(!result.content.contains("hidden"));
        let query = read
            .execute(json!({"query":"tabs"}), &context, CancellationToken::new())
            .await
            .unwrap();
        assert!(query.content.contains("style"));
        assert!(!query.content.contains("language"));
        store
            .delete_memory("project", "project-1", "style")
            .unwrap();
        assert!(store
            .memory_by_key("project", "project-1", "style")
            .unwrap()
            .is_none());
        assert!(update
            .execute(
                json!({"scope":"project","key":"x","content":"y"}),
                &empty_context,
                CancellationToken::new()
            )
            .await
            .is_err());
    }

    struct Factory {
        provider: Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl danmo_agent::RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &agent_core::SubmitRun,
            _snapshot: Option<&Value>,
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
    async fn memory_plan_filter_allows_read_and_denies_update_by_kind() {
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![
                agent_runtime::trace::TraceChatProvider::text("plan"),
                agent_runtime::trace::TraceChatProvider::text("execute"),
            ],
        ));
        let agent = EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory {
                provider: provider.clone(),
            }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        register_memory_tools(&agent, store).unwrap();
        for (command, plan_mode) in [("memory-plan", true), ("memory-execute", false)] {
            agent
                .submit_and_wait(agent_core::SubmitRun {
                    command_id: command.into(),
                    external_session_id: "s".into(),
                    external_turn_id: command.into(),
                    agent_id: "a".into(),
                    model: agent_core::ModelSelection {
                        provider_config_id: "mock".into(),
                        model_id: "model".into(),
                        scope: String::new(),
                    },
                    goal: "memory".into(),
                    max_steps: 1,
                    plan_mode,
                    tool_grants: memory_tool_ids(),
                    ..Default::default()
                })
                .await
                .unwrap();
        }
        let exchanges = provider.exchanges();
        let plan_tools = exchanges[0].request["Tools"].to_string();
        assert!(plan_tools.contains("memory_read"));
        assert!(!plan_tools.contains("memory_update"));
        let execute_tools = exchanges[1].request["Tools"].to_string();
        assert!(execute_tools.contains("memory_read"));
        assert!(execute_tools.contains("memory_update"));
    }
}
