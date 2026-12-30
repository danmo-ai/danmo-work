use std::sync::Arc;

use agent_core::ToolContext;
use agent_core::{SubmitRun, TurnPathEntry};
use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent, WeakEmbeddedAgent};
use model_client::Tool;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    agents::AgentManager,
    product::{new_id, project_agent_event, ProductError, ProductStore, ProductTurn},
};

const DEFAULT_MAX_DELEGATION_DEPTH: usize = 3;

struct DelegateAgentToolHandler {
    agent: WeakEmbeddedAgent,
    store: Arc<ProductStore>,
    agents: AgentManager,
    available_tools: Vec<String>,
    knowledge: Option<crate::knowledge::KnowledgeManager>,
    mcp: Option<crate::mcp::McpManager>,
    plugin_hooks: Vec<crate::hooks::ResolvedHook>,
    config_manager: Option<crate::product_config::ConfigManager>,
}
#[async_trait]
impl ToolHandler for DelegateAgentToolHandler {
    fn name(&self) -> &str {
        "delegate_agent"
    }
    fn describe(&self, arguments: &Value) -> String {
        let agent_id = string_arg(arguments, "agent_id");
        let goal = string_arg(arguments, "goal");
        let goal = if goal.chars().count() > 80 {
            format!("{}...", goal.chars().take(80).collect::<String>())
        } else {
            goal
        };
        format!("{agent_id}: {goal}")
    }
    fn schema(&self) -> Tool {
        Tool {
            name: "delegate_agent".into(),
            description: Some("Delegate a task to a subagent and get back a structured report.\n\n- agent_id: the ID of the agent to delegate to (see <available_agents> in your system prompt).\n- goal: a clear, specific description of what the subagent should accomplish.\n- context: optional additional background information.\n- Assign complete subtasks, not single actions — let subagents decide how to use their tools.\n- Launch multiple subagents in parallel when their work is independent.\n- Read subagent reports before deciding the next step.".into()),
            parameters: json!({"type":"object","properties":{
                "agent_id":{"type":"string"},"goal":{"type":"string"},"context":{"type":"string"}
            },"required":["agent_id","goal"]}),
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let worker_id = string_arg(&arguments, "agent_id");
        let worker = self
            .agents
            .get(&worker_id)
            .map_err(|_| RunError::Tool(format!("unknown agent \"{worker_id}\"")))?;
        let mut goal = string_arg(&arguments, "goal");
        let extra = string_arg(&arguments, "context");
        if !extra.is_empty() {
            goal.push_str("\nContext: ");
            goal.push_str(&extra);
        }
        let parent_turn_id = context.turn_id.clone();
        let call_id = context.call_id.clone();
        let session_id = context.session_id.clone();
        let project_id = context.project_id.clone();
        let mut turn_path: Vec<TurnPathEntry> = context.turn_path.clone();
        if turn_path.iter().any(|frame| frame.agent_id == worker_id) {
            return Err(RunError::Tool(format!("circular delegation: {worker_id}")));
        }
        let max_depth = self
            .config_manager
            .as_ref()
            .and_then(|manager| manager.runtime_config().ok())
            .and_then(|runtime| {
                runtime
                    .pointer("/team/maxDelegationDepth")
                    .and_then(Value::as_u64)
            })
            .unwrap_or(DEFAULT_MAX_DELEGATION_DEPTH as u64) as usize;
        if turn_path.len() > max_depth {
            return Err(RunError::Tool("max delegation depth reached".into()));
        }
        let worker_system_prompt = self
            .agents
            .child_system_prompt(&worker)
            .map_err(product_error)?;
        let workspace = context
            .workspace
            .as_ref()
            .map(|workspace| workspace.context());
        let work_dir = workspace
            .map(|workspace| workspace.root.to_string_lossy().into_owned())
            .unwrap_or_default();
        let model_ref = if context.provider_id.is_empty() {
            context.model_id.clone()
        } else {
            format!("{}/{}", context.provider_id, context.model_id)
        };
        if worker.id == crate::experts::CODEGRAPH_SERVER_ID {
            let state = crate::experts::ensure_codegraph_index(&work_dir);
            goal = format!(
                "{}\n\n{}",
                crate::experts::code_graph_index_hint(state, &work_dir),
                goal
            );
        }
        if worker.id == crate::experts::GITHUB_EXPERT_ID {
            let mcp_ready = self
                .mcp
                .as_ref()
                .map(|manager| manager.github_mcp_ready())
                .unwrap_or(false);
            let hint = crate::experts::github_access_hint(
                mcp_ready,
                &crate::experts::resolve_gh_bin(),
                &crate::experts::resolve_git_bin(),
            );
            goal = format!("{hint}\n\n{goal}");
        }
        let mut child_context = workspace
            .map(|workspace| crate::product::format_turn_context(workspace, &model_ref))
            .unwrap_or_default();
        let mut ephemeral_parts = Vec::new();
        if let Some(knowledge) = self.knowledge.as_ref() {
            let top_k = self
                .config_manager
                .as_ref()
                .and_then(|manager| manager.runtime_config().ok())
                .and_then(|runtime| {
                    runtime
                        .pointer("/knowledge/searchTopK")
                        .and_then(Value::as_u64)
                })
                .unwrap_or(3) as usize;
            let hits =
                knowledge.search(worker.knowledge_ids.as_deref().unwrap_or(&[]), &goal, top_k);
            if !hits.is_empty() {
                ephemeral_parts.push(hits.join("\n"));
            }
        }
        ephemeral_parts.push(
            crate::hooks::context_text(
                &self.plugin_hooks,
                crate::hooks::EVENT_SUBAGENT_START,
                &worker_id,
                &session_id,
                &project_id,
                &work_dir,
                &goal,
            )
            .await,
        );
        let extra_context = crate::hooks::join_ephemeral(ephemeral_parts);
        if !extra_context.is_empty() {
            if !child_context.is_empty() {
                child_context.push_str("\n\n");
            }
            child_context.push_str(&extra_context);
        }
        let parent = self.store.turn(&parent_turn_id).map_err(product_error)?;
        let parent_run_id = parent.agent_run_id;
        let child_turn_id = new_id("turn");
        turn_path.push(TurnPathEntry {
            turn_id: child_turn_id.clone(),
            agent_id: worker_id.clone(),
        });
        let runtime = self.agent.upgrade().map_err(agent_error)?;
        if context.provider_id.is_empty() || context.model_id.is_empty() {
            return Err(RunError::Tool("invalid parent model context".into()));
        }
        let mut tool_grants = self.agents.tool_grants(&worker, &self.available_tools);
        if let Some(mcp) = &self.mcp {
            for id in mcp.granted_tool_ids(&worker.mode, &worker.mcp_servers) {
                if !tool_grants.contains(&id) {
                    tool_grants.push(id);
                }
            }
        }
        let accepted = match runtime
            .submit_delegate(
                SubmitRun {
                    command_id: child_turn_id.clone(),
                    external_session_id: session_id,
                    external_turn_id: child_turn_id.clone(),
                    parent_run_id: parent_run_id.clone(),
                    agent_id: worker.id.clone(),
                    agent_mode: "subagent".into(),
                    model: agent_core::ModelSelection {
                        provider_config_id: context.provider_id.clone(),
                        model_id: context.model_id.clone(),
                        scope: context.settings_scope.clone(),
                    },
                    project_id,
                    skill_grants: worker.skill_ids.clone().unwrap_or_default(),
                    plan_mode: context.plan_mode,
                    goal: goal.clone(),
                    system_prompt: worker_system_prompt,
                    context: child_context,
                    max_steps: worker.steps.max(0) as usize,
                    tool_grants,
                    turn_path,
                    ..Default::default()
                },
                agent_store::Delegation {
                    slot: context.call_slot,
                    call_id: &call_id,
                    worker_name: &worker.name,
                },
            )
            .await
        {
            Ok(accepted) => accepted,
            Err(error) => return Err(agent_error(error)),
        };
        let child_run_id = accepted.run_id;
        let child_turn = ProductTurn {
            id: child_turn_id.clone(),
            session_id: parent.session_id,
            project_id: parent.project_id,
            status: "running".into(),
            agent_id: worker.id.clone(),
            goal: goal.clone(),
            nested: true,
            agent_run_id: child_run_id.clone(),
        };
        // A projection failure cannot revoke an already accepted child or
        // trigger a second submission. Its receipt remains available on restart.
        match self.store.create_turn(&child_turn) {
            Ok(()) => {
                if let Err(error) = runtime.runtime_store().ack_projection(&child_run_id) {
                    tracing::warn!(%error, %child_run_id,"child projection acknowledgement deferred");
                }
            }
            Err(error) => tracing::warn!(%error,%child_run_id,"child projection deferred"),
        }
        spawn_nested_projection(runtime, self.store.clone(), child_run_id.clone());
        let mut parent_cancelled = false;
        let result = tokio::select! {
            result = self.agent.wait_result(&child_run_id) => result.map_err(agent_error)?,
            _ = cancellation.cancelled() => {
                parent_cancelled = true;
                let _ = self.agent.cancel(&child_run_id);
                self.agent.wait_result(&child_run_id).await.map_err(agent_error)?
            }
        };
        self.wait_child_projection(&child_turn.session_id, &child_turn_id)
            .await;
        let completed_summary = if result.status == "cancelled" {
            ""
        } else {
            result.summary.as_str()
        };
        self.publish_completed(
            &parent_run_id,
            &call_id,
            &child_turn_id,
            &worker.id,
            &result.status,
            completed_summary,
        );
        if parent_cancelled || result.status == "cancelled" {
            return Err(RunError::Cancelled);
        }
        if result.status != "completed" {
            return Err(RunError::Tool(result.summary));
        }
        let report = json!({
            "status":"done",
            "summary":result.summary,
            "confidence":result.confidence,
            "stepsUsed":result.steps_used,
            "traceId":parent_turn_id,
            "workerId":worker.id,
            "workerName":worker.name,
            "maxPromptTokens":result.max_prompt_tokens,
        });
        Ok(ToolResult {
            content: format!("<session_result>{report}</session_result>"),
            parts: vec![],
            meta: Value::Null,
        })
    }
}

impl DelegateAgentToolHandler {
    /// Child turn.ended/turn.failed is emitted to the shared session stream
    /// before RunSubTurn publishes delegate.completed. Child agent events are
    /// projected asynchronously, so wait for the terminal child event and turn
    /// status before publishing delegate.completed.
    async fn wait_child_projection(&self, session_id: &str, child_turn_id: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let event_done = self
                .agent
                .upgrade()
                .map_err(|error| error.to_string())
                .and_then(|agent| {
                    crate::product::session_presentation_events(&agent, session_id)
                        .map_err(|error| error.to_string())
                })
                .map(|events| {
                    events.iter().any(|event| {
                        event.turn_id == child_turn_id
                            && matches!(
                                event.kind.as_str(),
                                "turn.ended" | "turn.failed" | "turn.cancelled"
                            )
                    })
                })
                .unwrap_or(false);
            let status_done = self
                .store
                .turn(child_turn_id)
                .map(|turn| turn.status != "running" && !turn.status.is_empty())
                .unwrap_or(true);
            if (event_done && status_done) || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    fn publish_completed(
        &self,
        parent_run_id: &str,
        call_id: &str,
        child_turn_id: &str,
        worker_id: &str,
        status: &str,
        summary: &str,
    ) {
        let mut payload = serde_json::Map::new();
        payload.insert("agentId".into(), json!(worker_id));
        payload.insert("status".into(), json!(status));
        if !summary.is_empty() {
            payload.insert("summary".into(), json!(summary));
        }
        payload.insert("childTurnId".into(), json!(child_turn_id));
        payload.insert("callId".into(), json!(call_id));
        if let Err(error) = self
            .agent
            .record_delegate_completed(parent_run_id, Value::Object(payload))
        {
            tracing::warn!(%error, %child_turn_id, "delegate completion publication failed");
        }
    }
}

fn spawn_nested_projection(agent: EmbeddedAgent, store: Arc<ProductStore>, run_id: String) {
    tokio::spawn(async move {
        match agent.subscribe_journal(&run_id, 0) {
            Ok(events) => {
                tokio::pin!(events);
                use futures_util::StreamExt;
                while let Some(event) = events.next().await {
                    match event {
                        Ok(event) => {
                            if let Err(error) = project_agent_event(&agent, &store, &event) {
                                tracing::warn!(%error, %run_id, "nested product projection failed");
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, %run_id, "nested event subscription failed")
                        }
                    }
                }
                match agent.wait_result(&run_id).await {
                    Ok(result) => {
                        if let Err(error) = store.update_turn_result(&run_id, &result) {
                            tracing::warn!(%error, %run_id, "nested turn result update failed");
                        }
                    }
                    Err(error) => tracing::warn!(%error, %run_id, "nested result read failed"),
                }
            }
            Err(error) => tracing::warn!(%error, %run_id, "nested projection setup failed"),
        }
    });
}

pub fn delegate_agent_tool_id() -> String {
    "delegate_agent".into()
}

pub fn register_delegate_agent_tool(
    agent: &EmbeddedAgent,
    store: Arc<ProductStore>,
    agents: AgentManager,
    available_tools: Vec<String>,
    mcp: Option<crate::mcp::McpManager>,
) -> Result<(), AgentError> {
    register_delegate_agent_tool_with_knowledge(agent, store, agents, available_tools, None, mcp)
}

pub fn register_delegate_agent_tool_with_knowledge(
    agent: &EmbeddedAgent,
    store: Arc<ProductStore>,
    agents: AgentManager,
    available_tools: Vec<String>,
    knowledge: Option<crate::knowledge::KnowledgeManager>,
    mcp: Option<crate::mcp::McpManager>,
) -> Result<(), AgentError> {
    register_delegate_agent_tool_with_hooks(
        agent,
        store,
        agents,
        available_tools,
        knowledge,
        mcp,
        Vec::new(),
    )
}

pub fn register_delegate_agent_tool_with_hooks(
    agent: &EmbeddedAgent,
    store: Arc<ProductStore>,
    agents: AgentManager,
    available_tools: Vec<String>,
    knowledge: Option<crate::knowledge::KnowledgeManager>,
    mcp: Option<crate::mcp::McpManager>,
    plugin_hooks: Vec<crate::hooks::ResolvedHook>,
) -> Result<(), AgentError> {
    register_delegate_agent_tool_with_config(
        agent,
        store,
        agents,
        available_tools,
        knowledge,
        mcp,
        plugin_hooks,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn register_delegate_agent_tool_with_config(
    agent: &EmbeddedAgent,
    store: Arc<ProductStore>,
    agents: AgentManager,
    available_tools: Vec<String>,
    knowledge: Option<crate::knowledge::KnowledgeManager>,
    mcp: Option<crate::mcp::McpManager>,
    plugin_hooks: Vec<crate::hooks::ResolvedHook>,
    config_manager: Option<crate::product_config::ConfigManager>,
) -> Result<(), AgentError> {
    let handler = Arc::new(DelegateAgentToolHandler {
        agent: agent.downgrade(),
        store,
        agents,
        available_tools,
        knowledge,
        mcp,
        plugin_hooks,
        config_manager,
    });
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: "delegate_agent".into(),
            name: "delegate_agent".into(),
            description: "Delegate a subtask to another agent".into(),
            parameters: handler.schema().parameters,
            risk_level: "low".into(),
            kind: agent_core::ToolKind::Delegate,
            access: vec![],
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: "local://delegate_agent".into(),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "external".into(),
        },
        handler,
    )?;
    Ok(())
}

fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into()
}
fn product_error(error: ProductError) -> RunError {
    RunError::Tool(error.to_string())
}
fn agent_error(error: AgentError) -> RunError {
    RunError::Tool(error.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::ProductManager;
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

    fn agents(temp: &tempfile::TempDir, worker_tools: &str) -> AgentManager {
        let agents = AgentManager::new(temp.path());
        let directory = temp.path().join("agents");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("main.md"),
            "---\nid: main\nname: Main\nmode: primary\ncan_delegate: true\ntools: []\n---\nMain system",
        )
        .unwrap();
        std::fs::write(
            directory.join("worker.md"),
            format!("---\nid: worker\nname: Worker\nmode: subagent\nsteps: 5\ntools:\n{worker_tools}---\nWorker system"),
        )
        .unwrap();
        agents
    }

    #[tokio::test]
    async fn delegation_creates_nested_run_events_result_and_excludes_child_from_parent_history() {
        let temp = tempfile::tempdir().unwrap();
        let agents = agents(&temp, "  - tool_id: read_file\n    risk_level: low\n");
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "delegate-1",
                    "delegate_agent",
                    json!({"agent_id":"worker","goal":"investigate","context":"details"}),
                )],
                ..Default::default()
            },
            TraceChatProvider::text("child summary"),
            TraceChatProvider::text("parent done"),
            TraceChatProvider::text("second done"),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory {
                provider: provider.clone(),
            }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let available = vec!["delegate_agent".into(), "read_file".into()];
        register_delegate_agent_tool(
            &agent,
            store.clone(),
            agents.clone(),
            available.clone(),
            None,
        )
        .unwrap();
        let manager = ProductManager::new(store.clone(), agent.clone())
            .with_agents(agents)
            .with_tool_grants(available);
        let session = manager
            .create_session(crate::product::CreateSessionRequest {
                content: "delegate".into(),
                agent_id: "main".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let parent = store
            .list_turns(&session.id)
            .unwrap()
            .into_iter()
            .find(|turn| !turn.nested)
            .unwrap();
        assert_eq!(
            agent
                .wait_result(&parent.agent_run_id)
                .await
                .unwrap()
                .summary,
            "parent done"
        );
        for _ in 0..100 {
            let turns = store.list_turns(&session.id).unwrap();
            if turns.len() == 2 && turns.iter().all(|turn| turn.status == "completed") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let turns = store.list_turns(&session.id).unwrap();
        let child = turns.iter().find(|turn| turn.nested).unwrap();
        assert_eq!(child.agent_id, "worker");
        assert!(child.goal.contains("Context: details"));
        assert_eq!(child.status, "completed");
        let parent_events =
            crate::product::run_presentation_events(&agent, &parent.agent_run_id).unwrap();
        assert!(parent_events.iter().any(|event| {
            event.kind == "delegate.started" && event.payload["childTurnId"] == child.id
        }));
        assert!(parent_events.iter().any(|event| {
            event.kind == "delegate.completed"
                && event.payload["childTurnId"] == child.id
                && event.payload["summary"] == "child summary"
        }));
        assert!(parent_events.iter().any(|event| {
            event.kind == "tool.completed"
                && event.payload["name"] == "delegate_agent"
                && event.payload["output"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("workerName")
        }));
        assert!(agent
            .journal(&child.agent_run_id, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "assistant" && event.payload["content"] == "child summary"));
        assert!(provider
            .exchanges()
            .iter()
            .any(|exchange| exchange.request.to_string().contains("Worker system")));
        assert!(provider.exchanges().iter().any(|exchange| {
            let request = exchange.request.to_string();
            request.contains("<available_agents>") && request.contains("<id>worker</id>")
        }));
        manager
            .send_message(
                &session.id,
                crate::product::SendMessageRequest {
                    user_input: "second".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let second = store
            .list_turns(&session.id)
            .unwrap()
            .into_iter()
            .rfind(|turn| !turn.nested)
            .unwrap();
        agent.wait_result(&second.agent_run_id).await.unwrap();
        let last = provider.exchanges().last().unwrap().request.to_string();
        assert!(!last.contains("Worker system"));
    }

    #[tokio::test]
    async fn parent_cancellation_cascades_to_child_and_publishes_delegate_completion() {
        let temp = tempfile::tempdir().unwrap();
        let agents = agents(&temp, "  - tool_id: wait\n    risk_level: low\n");
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "delegate-cancel",
                    "delegate_agent",
                    json!({"agent_id":"worker","goal":"wait"}),
                )],
                ..Default::default()
            },
            TraceChatProvider::tool_call("child-wait", "wait"),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        agent
            .register_tool(
                agent_tool_registry::ToolDescriptor {
                    id: "wait".into(),
                    name: "wait".into(),
                    description: "wait".into(),
                    parameters: json!({"type":"object"}),
                    risk_level: "low".into(),
                    kind: agent_core::ToolKind::Utility,
                    access: vec![],
                    trust: agent_core::ToolTrust::TrustedLocal,
                    executor_url: "local://wait".into(),
                    scope: "test".into(),
                    version: 1,
                    enabled: true,
                    source: "external".into(),
                },
                Arc::new(agent_runtime::trace::TraceToolHandler {
                    delay_ms: 5_000,
                    ..agent_runtime::trace::TraceToolHandler::new("wait")
                }),
            )
            .unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let available = vec!["delegate_agent".into(), "wait".into()];
        register_delegate_agent_tool(
            &agent,
            store.clone(),
            agents.clone(),
            available.clone(),
            None,
        )
        .unwrap();
        let manager = ProductManager::new(store.clone(), agent.clone())
            .with_agents(agents)
            .with_tool_grants(available);
        let session = manager
            .create_session(crate::product::CreateSessionRequest {
                content: "delegate".into(),
                agent_id: "main".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let parent = store
            .list_turns(&session.id)
            .unwrap()
            .into_iter()
            .find(|turn| !turn.nested)
            .unwrap();
        for _ in 0..100 {
            if agent
                .journal(&parent.agent_run_id, 0)
                .unwrap()
                .iter()
                .any(|event| event.kind == "delegate.started")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        for _ in 0..100 {
            let child = store
                .list_turns(&session.id)
                .unwrap()
                .into_iter()
                .find(|turn| turn.nested);
            if child.is_some_and(|child| {
                agent
                    .journal(&child.agent_run_id, 0)
                    .unwrap()
                    .iter()
                    .any(|event| event.kind == "tool.running" && event.payload["name"] == "wait")
            }) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(agent.result(&parent.agent_run_id).unwrap().is_none());
        manager.cancel_turn(&session.id, &parent.id).unwrap();
        let parent_result = agent.wait_result(&parent.agent_run_id).await.unwrap();
        assert_eq!(
            parent_result.status,
            "cancelled",
            "{:?}",
            crate::product::run_presentation_events(&agent, &parent.agent_run_id).unwrap()
        );
        let child = store
            .list_turns(&session.id)
            .unwrap()
            .into_iter()
            .find(|turn| turn.nested)
            .unwrap();
        assert_eq!(
            agent.wait_result(&child.agent_run_id).await.unwrap().status,
            "cancelled"
        );
        assert!(agent
            .journal(&parent.agent_run_id, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "delegate.completed"
                && event.payload["status"] == "cancelled"));
    }

    #[tokio::test]
    async fn delegation_rejects_cycles_before_starting_child() {
        let temp = tempfile::tempdir().unwrap();
        let agents = agents(&temp, "");
        let provider = Arc::new(TraceChatProvider::default());
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let handler = DelegateAgentToolHandler {
            agent: agent.downgrade(),
            store,
            agents,
            available_tools: vec![],
            knowledge: None,
            mcp: None,
            plugin_hooks: Vec::new(),
            config_manager: None,
        };
        let cycle_context = ToolContext {
            turn_path: vec![TurnPathEntry {
                turn_id: "turn-worker".into(),
                agent_id: "worker".into(),
            }],
            ..Default::default()
        };
        let error = handler
            .execute(
                json!({"agent_id":"worker","goal":"cycle"}),
                &cycle_context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "circular delegation: worker");
        let depth_context = ToolContext {
            turn_path: vec![
                TurnPathEntry {
                    turn_id: "root".into(),
                    agent_id: "main".into(),
                },
                TurnPathEntry {
                    turn_id: "one".into(),
                    agent_id: "one".into(),
                },
                TurnPathEntry {
                    turn_id: "two".into(),
                    agent_id: "two".into(),
                },
                TurnPathEntry {
                    turn_id: "three".into(),
                    agent_id: "three".into(),
                },
            ],
            ..Default::default()
        };
        let depth_error = handler
            .execute(
                json!({"agent_id":"worker","goal":"deep"}),
                &depth_context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(depth_error.to_string(), "max delegation depth reached");
    }
    #[tokio::test]
    async fn nested_ask_user_is_projected_on_child_and_answer_returns_through_parent() {
        let temp = tempfile::tempdir().unwrap();
        let agents = agents(&temp, "");
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "delegate-ask",
                    "delegate_agent",
                    json!({"agent_id":"worker","goal":"ask child"}),
                )],
                ..Default::default()
            },
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "child-ask",
                    "ask_user",
                    json!({"question":"Child question"}),
                )],
                ..Default::default()
            },
            TraceChatProvider::text("child answered"),
            TraceChatProvider::text("parent answered"),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        crate::asks::register_ask_user_tool(&agent, store.clone()).unwrap();
        let available = vec!["delegate_agent".into(), "ask_user".into()];
        register_delegate_agent_tool(
            &agent,
            store.clone(),
            agents.clone(),
            available.clone(),
            None,
        )
        .unwrap();
        let manager = ProductManager::new(store.clone(), agent.clone())
            .with_agents(agents)
            .with_tool_grants(available);
        let session = manager
            .create_session(crate::product::CreateSessionRequest {
                content: "delegate".into(),
                agent_id: "main".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let parent = store
            .list_turns(&session.id)
            .unwrap()
            .into_iter()
            .find(|turn| !turn.nested)
            .unwrap();
        for _ in 0..100 {
            if crate::product::session_presentation_events(&agent, &session.id)
                .unwrap()
                .iter()
                .any(|event| {
                    event.kind == "ask_user.pending" && event.payload["callId"] == "child-ask"
                })
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let child = store
            .list_turns(&session.id)
            .unwrap()
            .into_iter()
            .find(|turn| turn.nested)
            .unwrap();
        assert!(
            crate::product::session_presentation_events(&agent, &session.id)
                .unwrap()
                .iter()
                .any(|event| event.kind == "ask_user.pending" && event.turn_id == child.id)
        );
        assert!(agent.result(&parent.agent_run_id).unwrap().is_none());
        let pending = crate::product::session_presentation_events(&agent, &session.id)
            .unwrap()
            .into_iter()
            .find(|e| e.kind == "ask_user.pending" && e.turn_id == child.id)
            .unwrap();
        manager
            .resolve_ask_user(pending.payload["askId"].as_str().unwrap(), "child answer")
            .unwrap();
        assert_eq!(
            agent
                .wait_result(&parent.agent_run_id)
                .await
                .unwrap()
                .summary,
            "parent answered"
        );
        assert!(agent
            .journal(&child.agent_run_id, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "tool_result"
                && event.payload["name"] == "ask_user"
                && event.payload["output"] == "child answer"));
    }
    #[tokio::test]
    async fn startup_recovery_fails_nested_run_and_closes_parent_delegate_once() {
        let run_store = Arc::new(SqliteRunStore::in_memory().unwrap());
        let timestamp = agent_store::now_millis();
        let parent_request = SubmitRun {
            command_id: "parent-command".into(),
            external_session_id: "session-1".into(),
            external_turn_id: "parent-turn".into(),
            agent_id: "main".into(),
            model: agent_core::ModelSelection {
                provider_config_id: "mock".into(),
                model_id: "model".into(),
                scope: String::new(),
            },
            goal: "parent".into(),
            turn_path: vec![TurnPathEntry {
                turn_id: "parent-turn".into(),
                agent_id: "main".into(),
            }],
            ..Default::default()
        };
        run_store
            .create_run(&agent_core::RunRecord {
                id: "parent-run".into(),
                command_id: parent_request.command_id.clone(),
                request: parent_request,
                provider_snapshot: None,
                model_profile: Default::default(),
                status: "completed".into(),
                result: Some(agent_core::RunResult {
                    run_id: "parent-run".into(),
                    status: "completed".into(),
                    summary: "done".into(),
                    confidence: 0.8,
                    steps_used: 1,
                    max_prompt_tokens: 0,
                }),
                created_at: timestamp,
                updated_at: timestamp,
            })
            .unwrap();
        run_store
            .append_ui_event(
                "parent-run",
                "delegate.started",
                &json!({"agentId":"worker","goal":"child","childTurnId":"child-turn","callId":"call-1"}),
            )
            .unwrap();
        let child_request = SubmitRun {
            command_id: "child-command".into(),
            external_session_id: "session-1".into(),
            external_turn_id: "child-turn".into(),
            agent_id: "worker".into(),
            agent_mode: "subagent".into(),
            model: agent_core::ModelSelection {
                provider_config_id: "mock".into(),
                model_id: "model".into(),
                scope: String::new(),
            },
            goal: "child".into(),
            turn_path: vec![
                TurnPathEntry {
                    turn_id: "parent-turn".into(),
                    agent_id: "main".into(),
                },
                TurnPathEntry {
                    turn_id: "child-turn".into(),
                    agent_id: "worker".into(),
                },
            ],
            ..Default::default()
        };
        run_store
            .create_run(&agent_core::RunRecord {
                id: "child-run".into(),
                command_id: child_request.command_id.clone(),
                request: child_request,
                provider_snapshot: None,
                model_profile: Default::default(),
                status: "running".into(),
                result: None,
                created_at: timestamp,
                updated_at: timestamp,
            })
            .unwrap();
        run_store
            .append_model("child-run", "user", &json!({"content":"child"}))
            .unwrap();
        let provider = Arc::new(TraceChatProvider::default());
        let agent = EmbeddedAgent::new(
            run_store.clone(),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        assert_eq!(agent.recover_running().await.unwrap(), 1);
        assert_eq!(agent.result("child-run").unwrap().unwrap().status, "failed");
        let completed: Vec<_> = run_store
            .journal("parent-run", 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "delegate.completed")
            .collect();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].payload["status"], "failed");
        assert_eq!(completed[0].payload["callId"], "call-1");
        assert_eq!(agent.recover_running().await.unwrap(), 0);
        assert_eq!(run_store.journal("parent-run", 0).unwrap().len(), 2);
    }
}
