use std::sync::Arc;

use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use model_client::Tool;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub fn recall_tool_result_tool_id() -> String {
    "recall_tool_result".into()
}

pub fn register_recall_tool(
    agent: &danmo_agent::EmbeddedAgent,
) -> Result<(), danmo_agent::AgentError> {
    for name in ["recall_tool_result", "recall_history"] {
        let handler = Arc::new(RecallHandler {
            store: agent.runtime_store(),
            name,
        });
        let schema = handler.schema();
        crate::tool_schemas::register_tool(
            agent,
            agent_tool_registry::ToolDescriptor {
                id: name.into(),
                name: name.into(),
                description: schema.description.unwrap_or_default(),
                parameters: schema.parameters,
                risk_level: "low".into(),
                kind: agent_core::ToolKind::Read,
                access: vec![],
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

struct RecallHandler {
    store: Arc<agent_store::SqliteRunStore>,
    name: &'static str,
}

#[async_trait]
impl ToolHandler for RecallHandler {
    fn name(&self) -> &str {
        self.name
    }
    fn describe(&self, args: &Value) -> String {
        match args["call_id"].as_str() {
            Some(id) if !id.trim().is_empty() => format!("{} {}", self.name, id.trim()),
            _ => self.name.into(),
        }
    }
    fn schema(&self) -> Tool {
        crate::tool_schemas::canonical_schema(self.name).expect("registered recall schema")
    }
    async fn execute(
        &self,
        args: Value,
        ctx: &agent_core::ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let history = self.name == "recall_history";
        let call = if history {
            ""
        } else {
            args["call_id"].as_str().unwrap_or_default().trim()
        };
        if !history && call.is_empty() {
            return Err(RunError::Tool("call_id is required".into()));
        }
        let entry = if history {
            args["entry_id"].as_u64()
        } else {
            None
        };
        let arguments_for = if history {
            args["arguments_for"].as_str().unwrap_or_default().trim()
        } else {
            ""
        };
        if !arguments_for.is_empty() && entry.is_none() {
            return Err(RunError::Tool(
                "arguments_for requires an exact assistant entry_id".into(),
            ));
        }
        let hits = self
            .store
            .recall_history(agent_store::HistoryQuery {
                session: &ctx.session_id,
                current_turn: &ctx.turn_id,
                turn: args["turn_id"].as_str().unwrap_or_default(),
                query: if history && entry.is_none() {
                    args["query"].as_str().unwrap_or_default()
                } else {
                    ""
                },
                call_id: call,
                entry,
                arguments_for,
                before: if history && entry.is_none() {
                    args["before_id"].as_u64()
                } else {
                    None
                },
            })
            .map_err(|e| RunError::Tool(e.to_string()))?;
        if history {
            let exact = entry.is_some();
            let offset = if exact {
                args["offset"].as_u64().unwrap_or_default() as usize
            } else {
                0
            };
            let limit = if exact { 4000 } else { 600 };
            let mut results = Vec::new();
            for hit in &hits {
                let mut chars = hit.text.chars().skip(offset);
                let text: String = chars.by_ref().take(limit).collect();
                let next = chars.next().is_some().then(|| offset + limit);
                results.push(
                    json!({"entry_id":hit.id,"turn_id":hit.turn,"role":hit.kind,"name":hit.name,
                    "call_id":hit.call_id,"text":text,"archived":hit.archived,"next_offset":next}),
                );
            }
            let before = if !exact && hits.len() == 5 {
                hits.last().map(|h| h.id)
            } else {
                None
            };
            let content = json!({"entries":results,"before_id":before}).to_string();
            return Ok(ToolResult {
                content,
                parts: vec![],
                meta: json!({"count":hits.len()}),
            });
        }
        let Some(hit) = hits.first() else {
            return Err(RunError::Tool(format!(
                "tool result not found for call_id {call:?}"
            )));
        };
        let mut header = format!(
            "Recalled tool result [{}] call_id={} turn={}",
            hit.name, hit.call_id, hit.turn
        );
        if hit.archived {
            header.push_str(" (archived text)");
        }
        let offset = args["offset"].as_u64().unwrap_or_default() as usize;
        let limit = args["limit"].as_u64().unwrap_or(10000).clamp(1, 10000) as usize;
        let mut chars = hit.text.chars().skip(offset);
        let mut page: String = chars.by_ref().take(limit).collect();
        // Leave room for the header even when every character is four bytes.
        if page.len() > 32000 {
            page.truncate(page.floor_char_boundary(32000));
        }
        if offset + page.chars().count() < hit.text.chars().count() {
            header.push_str(&format!(" (next offset {})", offset + page.chars().count()));
        }
        Ok(ToolResult {
            content: format!("{header}\n\n{page}"),
            parts: vec![],
            meta: json!({"call_id":hit.call_id,"turn_id":hit.turn,"tool_name":hit.name,"ingest_truncated":hit.archived}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::{RunRecord, RunResult, SubmitRun};
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use async_trait::async_trait;
    use danmo_agent::{AgentError, ProviderPreparation, RunProviderFactory};
    use serde_json::json;
    use std::sync::Arc;

    struct Factory;
    #[async_trait]
    impl RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, AgentError> {
            Err(AgentError::Provider("not used".into()))
        }
    }

    fn run(store: &SqliteRunStore, id: &str, turn: &str, nested: bool) {
        store
            .create_run(&RunRecord {
                id: id.into(),
                command_id: format!("cmd-{id}"),
                request: SubmitRun {
                    command_id: format!("cmd-{id}"),
                    external_session_id: "session-1".into(),
                    external_turn_id: turn.into(),
                    agent_id: "agent-1".into(),
                    agent_mode: if nested {
                        "subagent".into()
                    } else {
                        String::new()
                    },
                    model: agent_core::ModelSelection {
                        provider_config_id: "mock".into(),
                        model_id: "model".into(),
                        scope: String::new(),
                    },
                    goal: "goal".into(),
                    ..Default::default()
                },
                provider_snapshot: None,
                model_profile: Default::default(),
                status: "completed".into(),
                result: Some(RunResult {
                    run_id: id.into(),
                    status: "completed".into(),
                    summary: "done".into(),
                    confidence: 0.8,
                    steps_used: 1,
                    max_prompt_tokens: 0,
                }),
                created_at: 1,
                updated_at: 1,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn recalls_completed_file_arguments_by_exact_assistant_entry() {
        let store = Arc::new(SqliteRunStore::in_memory().unwrap());
        run(&store, "run-old", "turn-1", false);
        run(&store, "run-current", "turn-2", false);
        run(&store, "run-future", "turn-3", false);
        run(&store, "run-child", "child-turn", true);
        let assistant = |run: &str, name: &str, content: &str| {
            store.append_visible_model(run, "assistant", &json!({
                "reasoning_content":"private history",
                "tool_calls":[{"id":"same","name":name,"arguments":{"path":"a","content":content}}]
            })).unwrap().entry_id
        };
        let complete = |run: &str| {
            store
                .append_model(run, "tool_result", &json!({"call_id":"same","output":"ok"}))
                .unwrap();
        };
        let old = assistant("run-old", "write", "first 🐱");
        complete("run-old");
        let later = assistant("run-old", "write", "second");
        complete("run-old");
        let unfinished = assistant("run-old", "write", "pending");
        let unsupported = assistant("run-old", "exec", "credentials");
        complete("run-old");
        let child = assistant("run-child", "write", "child");
        complete("run-child");
        store
            .append_visible_model("run-current", "user", &json!({"content":"goal"}))
            .unwrap();
        let future = assistant("run-future", "write", "future");
        complete("run-future");

        let handler = RecallHandler {
            store,
            name: "recall_history",
        };
        let ctx = agent_core::ToolContext {
            session_id: "session-1".into(),
            turn_id: "turn-2".into(),
            ..Default::default()
        };
        for (id, content) in [(old, "first 🐱"), (later, "second")] {
            let result = handler
                .execute(
                    json!({"entry_id":id,"arguments_for":"same"}),
                    &ctx,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let page: Value = serde_json::from_str(&result.content).unwrap();
            let entry = &page["entries"][0];
            assert_eq!(entry["role"], "tool_arguments");
            let args: Value = serde_json::from_str(entry["text"].as_str().unwrap()).unwrap();
            assert_eq!(args, json!({"path":"a","content":content}));
        }
        for id in [unfinished, unsupported, future, child] {
            let result = handler
                .execute(
                    json!({"entry_id":id,"arguments_for":"same"}),
                    &ctx,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(result.meta["count"], 0);
        }
    }

    #[tokio::test]
    async fn recall_tool_handler_matches_turn_log_and_session_search() {
        let store = Arc::new(SqliteRunStore::in_memory().unwrap());
        run(&store, "run-old", "turn-1", false);
        run(&store, "run-new", "turn-2", false);
        store
            .append_model(
                "run-old",
                "tool_result",
                &json!({"call_id":"c1","name":"read_file","output":"old output"}),
            )
            .unwrap();
        store
            .append_model(
                "run-new",
                "tool_result",
                &json!({"call_id":"c1","name":"exec_shell","output":"hello\n...[truncated, 999 total chars]"}),
            )
            .unwrap();
        let agent = danmo_agent::EmbeddedAgent::new(
            store.clone(),
            Arc::new(Factory),
            Arc::new(ToolCatalog::default()),
        );
        let recalled = agent
            .recall_tool_result("session-1", "turn-2", "c1")
            .unwrap()
            .unwrap();
        assert_eq!(recalled.turn_id, "turn-2");
        assert_eq!(recalled.tool_name, "exec_shell");
        assert!(recalled.ingest_truncated);
        let session = agent
            .recall_tool_result_in_session("session-1", "c1")
            .unwrap()
            .unwrap();
        assert_eq!(session.turn_id, "turn-2");
        assert_eq!(session.tool_name, "exec_shell");
        assert!(agent
            .recall_tool_result("session-1", "missing", "c1")
            .unwrap()
            .is_none());

        let handler = RecallHandler {
            name: "recall_tool_result",
            store: store.clone(),
        };
        let context = agent_core::ToolContext {
            session_id: "session-1".into(),
            turn_id: "turn-1".into(),
            ..Default::default()
        };
        let output = handler
            .execute(json!({"call_id":"c1"}), &context, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            output.content,
            "Recalled tool result [read_file] call_id=c1 turn=turn-1\n\nold output"
        );
        assert_eq!(output.meta["ingest_truncated"], false);
        let error = handler
            .execute(
                json!({"call_id":"missing"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "tool result not found for call_id \"missing\""
        );
        assert_eq!(
            handler.describe(&json!({"call_id":"c9"})),
            "recall_tool_result c9"
        );
    }
    #[tokio::test]
    async fn history_pages_are_scoped_and_exact_even_for_reused_call_ids() {
        let store = Arc::new(SqliteRunStore::in_memory().unwrap());
        for (turn, nested) in [
            ("old", false),
            ("child", true),
            ("current", false),
            ("future", false),
        ] {
            run(&store, turn, turn, nested);
            store
                .append_visible_model(turn, "user", &json!({"content":format!("plan {turn}")}))
                .unwrap();
        }
        let archived = store.put_object("old", "完整输出".as_bytes()).unwrap();
        let id = store
            .append_journal(
                "old",
                "tool_result",
                json!({"call_id":"x","name":"read","output":"old","outputRef":archived}),
                true,
                true,
            )
            .unwrap()
            .id;
        store
            .append_visible_model(
                "current",
                "tool_result",
                &json!({"call_id":"x","name":"read","output":"new"}),
            )
            .unwrap();
        store
            .append_visible_model(
                "current",
                "assistant",
                &json!({"content":"visible","reasoning_content":"private"}),
            )
            .unwrap();
        store
            .append_model("current", "user", &json!({"content":"hidden"}))
            .unwrap();
        let handler = RecallHandler {
            store: store.clone(),
            name: "recall_history",
        };
        let ctx = agent_core::ToolContext {
            session_id: "session-1".into(),
            turn_id: "current".into(),
            ..Default::default()
        };
        let search = |args| handler.execute(args, &ctx, CancellationToken::new());
        let hits = search(json!({"query":"plan"})).await.unwrap().content;
        assert!(hits.contains("plan old") && hits.contains("plan current"));
        assert!(!hits.contains("future") && !hits.contains("child"));
        let exact = search(json!({"entry_id":id,"offset":2}))
            .await
            .unwrap()
            .content;
        assert!(exact.contains("输出") && !exact.contains("完整"));
        let page = search(json!({})).await.unwrap().content;
        assert!(page.contains("visible") && !page.contains("private") && !page.contains("hidden"));
        let older = search(json!({"before_id":id})).await.unwrap().content;
        assert!(!older.contains("visible"));
        let child = agent_core::ToolContext {
            turn_id: "child".into(),
            ..ctx.clone()
        };
        let isolated = handler
            .execute(json!({"entry_id":id}), &child, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(isolated.meta["count"], 0);
        let tool = RecallHandler {
            store,
            name: "recall_tool_result",
        };
        let out = tool
            .execute(
                json!({"call_id":"x","turn_id":"old","limit":2}),
                &ctx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.content.ends_with("完整") && out.content.contains("next offset 2"));
        assert!(tool
            .execute(
                json!({"call_id":"x","turn_id":"missing"}),
                &ctx,
                CancellationToken::new()
            )
            .await
            .is_err());
    }
}
