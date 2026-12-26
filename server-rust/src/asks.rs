use std::sync::Arc;

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent};
use model_client::Tool;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::product::{ProductError, ProductManager, ProductStore};

impl ProductStore {
    pub fn register_ask(
        &self,
        ask_id: &str,
    ) -> Result<tokio::sync::oneshot::Receiver<String>, ProductError> {
        let mut waiters = self.ask_waiters.lock().expect("ask waiter lock");
        if waiters.contains_key(ask_id) {
            return Err(ProductError::Conflict(format!(
                "ask_user already waiting: {ask_id}"
            )));
        }
        let (sender, receiver) = tokio::sync::oneshot::channel();
        waiters.insert(ask_id.into(), sender);
        Ok(receiver)
    }

    pub fn resolve_ask(&self, ask_id: &str, answer: &str) -> Result<(), ProductError> {
        let sender = self
            .ask_waiters
            .lock()
            .expect("ask waiter lock")
            .remove(ask_id)
            .ok_or_else(|| {
                ProductError::Conflict(format!("ask_user not found or already resolved: {ask_id}"))
            })?;
        sender
            .send(answer.into())
            .map_err(|_| ProductError::Conflict(format!("ask_user no longer waiting: {ask_id}")))
    }

    fn remove_ask(&self, ask_id: &str) {
        self.ask_waiters
            .lock()
            .expect("ask waiter lock")
            .remove(ask_id);
    }
}

impl ProductManager {
    pub fn resolve_ask_user(&self, ask_id: &str, answer: &str) -> Result<(), ProductError> {
        if self
            .agent
            .signal(ask_id, "input", json!({"answer":answer}))
            .map_err(|e| ProductError::Conflict(e.to_string()))?
        {
            return Ok(());
        }
        self.store.resolve_ask(ask_id, answer)
    }
}

struct AskRegistration {
    store: Arc<ProductStore>,
    ask_id: String,
}
impl Drop for AskRegistration {
    fn drop(&mut self) {
        self.store.remove_ask(&self.ask_id);
    }
}

struct AskUserToolHandler {
    store: Arc<ProductStore>,
}
#[async_trait]
impl ToolHandler for AskUserToolHandler {
    fn name(&self) -> &str {
        "ask_user"
    }

    fn describe(&self, arguments: &Value) -> String {
        let question = arguments
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if question.chars().count() > 80 {
            format!("{}...", question.chars().take(80).collect::<String>())
        } else {
            question.into()
        }
    }

    fn schema(&self) -> Tool {
        Tool {
            name: "ask_user".into(),
            description: Some("Ask the human user a question and block until they reply. REQUIRED for clarification, decisions, or missing inputs — never ask in a plain assistant message. Supports free text, options/defaultOption, and structured form_fields.".into()),
            parameters: json!({"type":"object","properties":{
                "question":{"type":"string","description":"The question to ask the user. Be clear and specific."},
                "options":{"type":"array","items":{"type":"string"},"description":"Predefined choices; the user can also type a custom reply."},
                "defaultOption":{"type":"string","description":"The default selected option."},
                "form_fields":{"type":"array","items":{"type":"object","properties":{
                    "name":{"type":"string"},"label":{"type":"string"},
                    "type":{"type":"string","enum":["text","number","select","boolean"]},
                    "required":{"type":"boolean"},"default":{},
                    "options":{"type":"array","items":{"type":"string"}},
                    "placeholder":{"type":"string"}
                },"required":["name","label","type"]},"description":"Structured form fields; when provided, options are ignored."}
            },"required":["question"]}),
        }
    }

    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let question = arguments
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if question.is_empty() {
            return Ok(ToolResult {
                content: "ask_user: question is required".into(),
                parts: vec![],
                meta: Value::Null,
            });
        }
        let ask_id = context.call_id.as_str();
        if ask_id.is_empty() {
            return Ok(ToolResult {
                content: "ask_user: not connected to user input channel".into(),
                parts: vec![],
                meta: Value::Null,
            });
        }
        let receiver = self.store.register_ask(ask_id).map_err(ask_error)?;
        let _registration = AskRegistration {
            store: self.store.clone(),
            ask_id: ask_id.into(),
        };
        let answer = tokio::select! {
            answer = receiver => {
                answer.map_err(|_| RunError::Tool("ask_user response channel closed".into()))?
            }
            _ = cancellation.cancelled() => return Err(RunError::Cancelled),
        };
        Ok(ToolResult {
            content: answer,
            parts: vec![],
            meta: Value::Null,
        })
    }
}

pub fn ask_user_tool_id() -> String {
    "ask_user".into()
}

pub fn register_ask_user_tool(
    agent: &EmbeddedAgent,
    store: Arc<ProductStore>,
) -> Result<(), AgentError> {
    let handler = Arc::new(AskUserToolHandler { store });
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: "ask_user".into(),
            name: "ask_user".into(),
            description: "Ask the user and wait for an answer".into(),
            parameters: handler.schema().parameters,
            risk_level: "low".into(),
            kind: agent_core::ToolKind::Interaction,
            access: vec![],
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: "local://ask_user".into(),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "external".into(),
        },
        handler,
    )?;
    Ok(())
}

fn ask_error(error: ProductError) -> RunError {
    RunError::Tool(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::SubmitRun;
    use agent_runtime::trace::TraceChatProvider;
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use danmo_agent::{ProviderPreparation, RunProviderFactory};

    struct Factory {
        provider: Arc<TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, AgentError> {
            Ok(ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    fn manager(
        responses: Vec<model_client::ChatResponse>,
    ) -> (ProductManager, Arc<ProductStore>, EmbeddedAgent) {
        let provider = Arc::new(TraceChatProvider::with_responses(responses));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        register_ask_user_tool(&agent, store.clone()).unwrap();
        let manager = ProductManager::new(store.clone(), agent.clone())
            .with_tool_grants(vec![ask_user_tool_id()]);
        (manager, store, agent)
    }

    #[tokio::test]
    async fn ask_user_waits_for_product_answer_and_projects_pending_and_completion() {
        let (manager, store, agent) = manager(vec![
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "ask-1",
                    "ask_user",
                    json!({"question":"Choose one","options":["A","B"],"defaultOption":"A"}),
                )],
                ..Default::default()
            },
            TraceChatProvider::text("answered"),
        ]);
        let session = manager
            .create_session(crate::product::CreateSessionRequest {
                content: "ask me".into(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = store.list_turns(&session.id).unwrap().remove(0);
        for _ in 0..100 {
            if crate::product::session_presentation_events(&agent, &session.id)
                .unwrap()
                .iter()
                .any(|event| event.kind == "ask_user.pending")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let pending: Vec<_> = crate::product::session_presentation_events(&agent, &session.id)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "ask_user.pending")
            .collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].payload["callId"], "ask-1");
        let wait_id = pending[0].payload["askId"].as_str().unwrap();
        assert_eq!(pending[0].payload["question"], "Choose one");
        assert_eq!(pending[0].payload["options"], json!(["A", "B"]));
        assert_eq!(pending[0].payload["defaultOption"], "A");
        manager.resolve_ask_user(wait_id, "B").unwrap();
        let result = agent.wait_result(&turn.agent_run_id).await.unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(result.summary, "answered");
        assert!(agent
            .journal(&turn.agent_run_id, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "tool_result"
                && event.payload["name"] == "ask_user"
                && event.payload["output"] == "B"));
        assert!(manager.resolve_ask_user(wait_id, "again").is_err());
    }

    #[tokio::test]
    async fn cancelling_ask_user_removes_waiter_and_rejects_late_answer() {
        let (manager, store, agent) = manager(vec![model_client::ChatResponse {
            tool_calls: vec![model_client::ToolCall::new(
                "ask-cancel",
                "ask_user",
                json!({"question":"Wait"}),
            )],
            ..Default::default()
        }]);
        let session = manager
            .create_session(crate::product::CreateSessionRequest {
                content: "ask me".into(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = store.list_turns(&session.id).unwrap().remove(0);
        for _ in 0..100 {
            if agent
                .journal(&turn.agent_run_id, 0)
                .unwrap()
                .iter()
                .any(|event| event.kind == "tool.running")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        manager.cancel_turn(&session.id, &turn.id).unwrap();
        assert_eq!(
            agent.wait_result(&turn.agent_run_id).await.unwrap().status,
            "cancelled"
        );
        assert!(manager.resolve_ask_user("ask-cancel", "late").is_err());
    }
}
