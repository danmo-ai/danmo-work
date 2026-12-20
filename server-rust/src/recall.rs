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
    let handler = Arc::new(RecallToolResultHandler {
        agent: agent.clone(),
    });
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: "recall_tool_result".into(),
            name: "recall_tool_result".into(),
            description: "Recall full durable tool output from the turn log".into(),
            parameters: handler.schema().parameters,
            risk_level: "low".into(),
            kind: agent_core::ToolKind::Read,
            access: vec![],
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: "local://recall_tool_result".into(),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "external".into(),
        },
        handler,
    )?;
    Ok(())
}

struct RecallToolResultHandler {
    agent: danmo_agent::EmbeddedAgent,
}

#[async_trait]
impl ToolHandler for RecallToolResultHandler {
    fn name(&self) -> &str {
        "recall_tool_result"
    }

    fn describe(&self, arguments: &Value) -> String {
        let call_id = arguments
            .get("call_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if call_id.is_empty() {
            "recall_tool_result".into()
        } else {
            format!("recall_tool_result {call_id}")
        }
    }

    fn schema(&self) -> Tool {
        Tool {
            name: "recall_tool_result".into(),
            description: Some(
                "Recall the full durable output of a prior tool call from the turn log.\n\n\
Use when compaction pruned or truncated a tool result in the LLM context but you still \
need the original text. Does not inject into context automatically — returns the text \
as this tool's result.\n\n\
Provide call_id from the original tool invocation. turn_id is optional (defaults to the \
current turn); when not found, searches earlier non-nested turns in the session.\n\n\
Limitation: output is capped at runtime.tools.max_output_chars at execute time; \
ingest-truncated results cannot be recovered beyond that cap."
                    .into(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "call_id": {
                        "type": "string",
                        "description": "Tool call id to recall (required)"
                    },
                    "turn_id": {
                        "type": "string",
                        "description": "Turn id containing the tool result (optional; defaults to current turn)"
                    }
                },
                "required": ["call_id"]
            }),
        }
    }

    async fn execute(
        &self,
        arguments: Value,
        context: &agent_core::ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let call_id = arguments
            .get("call_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if call_id.is_empty() {
            return Err(RunError::Tool("call_id is required".into()));
        }
        let mut turn_id = arguments
            .get("turn_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if turn_id.is_empty() {
            turn_id = context.turn_id.trim().to_string();
        }
        let session_id = context.session_id.trim().to_string();
        let mut recalled = None;
        if !turn_id.is_empty() {
            recalled = self
                .agent
                .recall_tool_result(&session_id, &turn_id, &call_id)
                .map_err(|error| RunError::Tool(error.to_string()))?;
        }
        if recalled.is_none() && !session_id.is_empty() {
            recalled = self
                .agent
                .recall_tool_result_in_session(&session_id, &call_id)
                .map_err(|error| RunError::Tool(error.to_string()))?;
        }
        let Some(recalled) = recalled else {
            return Err(RunError::Tool(format!(
                "tool result not found for call_id {call_id:?}"
            )));
        };
        let mut header = format!(
            "Recalled tool result [{}] call_id={} turn={}",
            recalled.tool_name, recalled.call_id, recalled.turn_id
        );
        if recalled.ingest_truncated {
            header.push_str(" (ingest-truncated at execute time; full durable text below)");
        }
        header.push_str("\n\n");
        Ok(ToolResult {
            content: format!("{header}{}", recalled.output),
            parts: vec![],
            meta: json!({
                "call_id": recalled.call_id,
                "turn_id": recalled.turn_id,
                "tool_name": recalled.tool_name,
                "ingest_truncated": recalled.ingest_truncated,
            }),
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

        let handler = RecallToolResultHandler {
            agent: agent.clone(),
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
}
