use std::sync::Arc;

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent};
use model_client::Tool;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy)]
enum PlanOperation {
    Create,
    Update,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PlanTodo {
    id: String,
    content: String,
    status: String,
}
struct PlanToolHandler {
    operation: PlanOperation,
}
#[async_trait]
impl ToolHandler for PlanToolHandler {
    fn name(&self) -> &str {
        match self.operation {
            PlanOperation::Create => "create_plan",
            PlanOperation::Update => "update_plan",
        }
    }
    fn describe(&self, arguments: &Value) -> String {
        let name = string_arg(arguments, "name");
        if name.is_empty() {
            return self.name().into();
        }
        if name.chars().count() > 80 {
            format!("{}...", name.chars().take(80).collect::<String>())
        } else {
            name
        }
    }
    fn schema(&self) -> Tool {
        let todo = json!({"type":"array","items":{"type":"object","properties":{
            "id":{"type":"string","description":"Stable todo id (e.g. todo-1)"},
            "content":{"type":"string","description":"Brief description of the task"},
            "status":{"type":"string","description":"pending | in_progress | completed | cancelled"}
        },"required":["id","content","status"]},"description":"Bite-sized implementation todos derived from the plan"});
        let properties = json!({
            "name":{"type":"string","description":"Short plan title"},
            "overview":{"type":"string","description":"One-sentence summary of the approach"},
            "plan":{"type":"string","description":"Full markdown plan: goal, architecture, tasks with files/steps/done-when"},
            "todos":todo,
        });
        Tool {
            name: self.name().into(),
            description: Some(match self.operation {
                PlanOperation::Create => "Publish an implementation plan for the Plan panel (review + Execute → composer).".into(),
                PlanOperation::Update => "Revise the implementation plan in the Plan panel after user feedback or new findings.".into(),
            }),
            parameters: json!({
                "type":"object","properties":properties,
                "required":if matches!(self.operation, PlanOperation::Create) { json!(["name", "plan"]) } else { json!([]) }
            }),
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let name = string_arg(&arguments, "name");
        let plan = string_arg(&arguments, "plan");
        let overview = string_arg(&arguments, "overview");
        if matches!(self.operation, PlanOperation::Create) {
            if name.is_empty() {
                return Err(RunError::Tool("name is required".into()));
            }
            if plan.is_empty() {
                return Err(RunError::Tool("plan is required".into()));
            }
        } else if name.is_empty()
            && plan.is_empty()
            && overview.is_empty()
            && arguments
                .get("todos")
                .and_then(Value::as_array)
                .is_none_or(|todos| todos.is_empty())
        {
            return Err(RunError::Tool(
                "provide at least one of name, overview, plan, or todos".into(),
            ));
        }
        let todos = parse_todos(&arguments)?;
        let action = match self.operation {
            PlanOperation::Create => "created",
            PlanOperation::Update => "updated",
        };
        Ok(ToolResult {
            content: format_plan_result(action, &name, &overview, &plan, &todos),
            parts: vec![],
            meta: Value::Null,
        })
    }
}

pub fn plan_tool_ids() -> Vec<String> {
    vec!["create_plan".into(), "update_plan".into()]
}
pub fn register_plan_tools(agent: &EmbeddedAgent) -> Result<(), AgentError> {
    for operation in [PlanOperation::Create, PlanOperation::Update] {
        let handler = Arc::new(PlanToolHandler { operation });
        let name = handler.name().to_owned();
        crate::tool_schemas::register_tool(
            agent,
            agent_tool_registry::ToolDescriptor {
                id: name.clone(),
                name: name.clone(),
                description: name.clone(),
                parameters: handler.schema().parameters,
                risk_level: "low".into(),
                kind: agent_core::ToolKind::Plan,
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

fn parse_todos(arguments: &Value) -> Result<Vec<PlanTodo>, RunError> {
    let Some(raw) = arguments.get("todos") else {
        return Ok(vec![]);
    };
    let raw = raw
        .as_array()
        .ok_or_else(|| RunError::Tool("todos must be an array".into()))?;
    let mut output = vec![];
    for value in raw {
        let Some(value) = value.as_object() else {
            continue;
        };
        let content = value
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if content.is_empty() {
            continue;
        }
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let status = value
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        output.push(PlanTodo {
            id: if id.is_empty() {
                format!("todo-{}", output.len() + 1)
            } else {
                id
            },
            content,
            status: if matches!(
                status.as_str(),
                "pending" | "in_progress" | "completed" | "cancelled"
            ) {
                status
            } else {
                "pending".into()
            },
        });
    }
    Ok(output)
}
fn format_plan_result(
    action: &str,
    name: &str,
    overview: &str,
    plan: &str,
    todos: &[PlanTodo],
) -> String {
    let mut output = if name.is_empty() {
        format!("Plan ({action})\n")
    } else {
        format!("Plan ({action}): {name}\n")
    };
    if !overview.is_empty() {
        output.push_str(&format!("Overview: {overview}\n"));
    }
    if !plan.is_empty() {
        output.push_str(&format!("\n{plan}\n"));
    }
    if !todos.is_empty() {
        output.push_str("\nTodos:\n");
        let (mut pending, mut in_progress, mut completed, mut cancelled) = (0, 0, 0, 0);
        for (index, todo) in todos.iter().enumerate() {
            let icon = match todo.status.as_str() {
                "completed" => {
                    completed += 1;
                    "[x]"
                }
                "in_progress" => {
                    in_progress += 1;
                    "[>]"
                }
                "cancelled" => {
                    cancelled += 1;
                    "[-]"
                }
                _ => {
                    pending += 1;
                    "[ ]"
                }
            };
            output.push_str(&format!(
                "  {}. {} {} ({})\n",
                index + 1,
                icon,
                todo.content,
                todo.id
            ));
        }
        output.push_str(&format!(
            "\nSummary: {} total | {} pending | {} in-progress | {} completed | {} cancelled",
            todos.len(),
            pending,
            in_progress,
            completed,
            cancelled
        ));
    }
    output
}
fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .into()
}

struct TodoWriteToolHandler;
#[async_trait]
impl ToolHandler for TodoWriteToolHandler {
    fn name(&self) -> &str {
        "todowrite"
    }
    fn schema(&self) -> Tool {
        Tool {
            name: "todowrite".into(),
            description: Some("Maintain the execution-progress checklist in normal mode. Do not use in Plan Mode; use create_plan/update_plan for implementation plans.".into()),
            parameters: json!({"type":"object","properties":{"todos":{"type":"array","items":{"type":"object","properties":{
                "content":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","completed","cancelled"]},
                "priority":{"type":"string","enum":["high","medium","low"]}
            },"required":["content","status","priority"]}}},"required":["todos"]}),
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let todos = arguments
            .get("todos")
            .ok_or_else(|| RunError::Tool("todos is required".into()))?;
        let todos = todos
            .as_array()
            .ok_or_else(|| RunError::Tool("todos must be an array".into()))?;
        let mut counts = [0usize; 4];
        let mut output = String::from("Todo list:\n");
        for (index, todo) in todos.iter().enumerate() {
            let Some(todo) = todo.as_object() else {
                continue;
            };
            let content = todo
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if content.is_empty() {
                continue;
            }
            let status = todo
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let (icon, count) = match status {
                "completed" => ("[x]", &mut counts[2]),
                "in_progress" => ("[>]", &mut counts[1]),
                "cancelled" => ("[-]", &mut counts[3]),
                _ => ("[ ]", &mut counts[0]),
            };
            *count += 1;
            let priority = match todo
                .get("priority")
                .and_then(Value::as_str)
                .unwrap_or_default()
            {
                "high" => " 🔴",
                "medium" => " 🟡",
                "low" => " 🟢",
                _ => "",
            };
            output.push_str(&format!("  {}. {icon} {content}{priority}\n", index + 1));
        }
        output.push_str(&format!(
            "\nSummary: {} total | {} pending | {} in-progress | {} completed | {} cancelled",
            todos.len(),
            counts[0],
            counts[1],
            counts[2],
            counts[3]
        ));
        Ok(ToolResult {
            content: output,
            parts: vec![],
            meta: Value::Null,
        })
    }
}

pub fn todo_tool_id() -> String {
    "todowrite".into()
}
pub fn register_todo_tool(agent: &EmbeddedAgent) -> Result<(), AgentError> {
    let handler = Arc::new(TodoWriteToolHandler);
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: "todowrite".into(),
            name: "todowrite".into(),
            description: "Maintain execution progress".into(),
            parameters: handler.schema().parameters,
            risk_level: "low".into(),
            kind: agent_core::ToolKind::Write,
            access: vec![],
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: "local://todowrite".into(),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "external".into(),
        },
        handler,
    )?;
    Ok(())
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
    #[async_trait]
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

    #[tokio::test]
    async fn todowrite_formats_progress_counts_and_priorities() {
        let handler = TodoWriteToolHandler;
        let result = handler
            .execute(
                json!({"todos":[
                    {"content":"pending task","status":"pending","priority":"low"},
                    {"content":"active task","status":"in_progress","priority":"high"},
                    {"content":"done task","status":"completed","priority":"medium"},
                    {"content":"cancelled task","status":"cancelled","priority":"low"}
                ]}),
                &ToolContext::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.content.contains("[ ] pending task 🟢"));
        assert!(result.content.contains("[>] active task 🔴"));
        assert!(result.content.contains("[x] done task 🟡"));
        assert!(result
            .content
            .contains("Summary: 4 total | 1 pending | 1 in-progress | 1 completed | 1 cancelled"));
    }
    #[tokio::test]
    async fn update_plan_accepts_partial_revision_and_rejects_empty_update() {
        let handler = PlanToolHandler {
            operation: PlanOperation::Update,
        };
        let result = handler
            .execute(
                json!({"overview":"Revised approach"}),
                &ToolContext::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.content.contains("Plan (updated)"));
        assert!(result.content.contains("Overview: Revised approach"));
        assert!(handler
            .execute(json!({}), &ToolContext::default(), CancellationToken::new())
            .await
            .is_err());
    }
    #[tokio::test]
    async fn create_plan_publishes_plan_and_todos_through_tool_stream() {
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "plan-id",
                    "create_plan",
                    json!({
                        "name":"Migration","overview":"Move gradually","plan":"# Plan",
                        "todos":[{"content":"Implement"},{"content":"Verify","status":"completed"}]
                    }),
                )],
                ..Default::default()
            },
            TraceChatProvider::text("ready"),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        register_plan_tools(&agent).unwrap();
        let result = agent
            .submit_and_wait(SubmitRun {
                command_id: "plan-run".into(),
                external_session_id: "session-1".into(),
                external_turn_id: "turn-1".into(),
                agent_id: "agent-1".into(),
                model: agent_core::ModelSelection {
                    provider_config_id: "mock".into(),
                    model_id: "mock/model".into(),
                    scope: String::new(),
                },
                goal: "plan".into(),
                plan_mode: true,
                max_steps: 5,
                tool_grants: plan_tool_ids(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.status, "completed");
        let events = crate::product::run_presentation_events(&agent, &result.run_id).unwrap();
        assert!(events.iter().any(
            |event| event.kind == "tool.pending" && event.payload["input"]["plan"] == "# Plan"
        ));
        let completed = events
            .iter()
            .find(|event| event.kind == "tool.completed")
            .unwrap();
        let output = completed.payload["output"].as_str().unwrap();
        assert!(output.contains("Plan (created): Migration"));
        assert!(output
            .contains("Summary: 2 total | 1 pending | 0 in-progress | 1 completed | 0 cancelled"));
    }
}
