//! Plan artifacts parsed from `create_plan` / `update_plan` tool events.

use crate::api::EventDto;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanTodo {
    pub content: String,
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanDoc {
    pub name: String,
    pub overview: String,
    pub plan: String,
    pub todos: Vec<PlanTodo>,
    /// Created-at of the latest plan tool event, for the panel's update stamp.
    pub updated_at: String,
}

const PLAN_TOOLS: [&str; 2] = ["create_plan", "update_plan"];
/// Legacy todo source: the reference Plan panel falls back to the latest
/// `todowrite` call when no plan artifact carries todos.
const TODO_TOOL: &str = "todowrite";

/// Merge the latest plan from the session event stream.
pub fn from_events(events: &[EventDto]) -> Option<PlanDoc> {
    let mut doc: Option<PlanDoc> = None;
    for event in events {
        if event.kind != "tool.running" && event.kind != "tool.completed" {
            continue;
        }
        let name = event
            .payload
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !PLAN_TOOLS.contains(&name) {
            continue;
        }
        let Some(input) = event.payload.get("input") else {
            continue;
        };
        let next_name = input
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let next_overview = input
            .get("overview")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let next_plan = input
            .get("plan")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let next_todos = parse_todos(input.get("todos"));
        if name == "create_plan" {
            if next_name.is_empty() && next_plan.is_empty() {
                continue;
            }
            doc = Some(PlanDoc {
                name: next_name,
                overview: next_overview,
                plan: next_plan,
                todos: next_todos,
                updated_at: event.created_at.clone().unwrap_or_default(),
            });
            continue;
        }
        match &mut doc {
            Some(current) => {
                if !next_name.is_empty() {
                    current.name = next_name;
                }
                if !next_overview.is_empty() {
                    current.overview = next_overview;
                }
                if !next_plan.is_empty() {
                    current.plan = next_plan;
                }
                if !next_todos.is_empty() {
                    current.todos = next_todos;
                }
                if let Some(at) = &event.created_at {
                    current.updated_at = at.clone();
                }
            }
            None => {
                doc = Some(PlanDoc {
                    name: next_name,
                    overview: next_overview,
                    plan: next_plan,
                    todos: next_todos,
                    updated_at: event.created_at.clone().unwrap_or_default(),
                });
            }
        }
    }
    doc
}

pub fn parse_todos(value: Option<&serde_json::Value>) -> Vec<PlanTodo> {
    let Some(items) = value.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let content = item
                .get("content")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            if content.is_empty() {
                return None;
            }
            let status = item
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("pending")
                .to_owned();
            let status = match status.as_str() {
                "completed" | "in_progress" | "cancelled" => status,
                _ => "pending".to_owned(),
            };
            Some(PlanTodo { content, status })
        })
        .collect()
}

/// Completed and cancelled steps are finished; the rest still need work.
pub fn is_finished(status: &str) -> bool {
    matches!(status, "completed" | "cancelled")
}

/// The step the agent is on: in progress, else the next pending one, else the
/// last finished one (the reference todo pill's `current`).
pub fn current_todo(todos: &[PlanTodo]) -> Option<&PlanTodo> {
    todos
        .iter()
        .find(|todo| todo.status == "in_progress")
        .or_else(|| todos.iter().find(|todo| todo.status == "pending"))
        .or_else(|| todos.iter().rev().find(|todo| is_finished(&todo.status)))
        .or_else(|| todos.first())
}

/// Legacy todo source, scoped to a turn like the reference Plan panel: the
/// latest running `todowrite` call, used only when no plan artifact carries
/// todos.
pub fn latest_todowrite(events: &[EventDto], turn_id: Option<&str>) -> Vec<PlanTodo> {
    for event in events.iter().rev() {
        if let Some(turn) = turn_id {
            if event.turn_id.as_deref() != Some(turn) {
                continue;
            }
        }
        if event.kind != "tool.running" {
            continue;
        }
        let name = event
            .payload
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if name != TODO_TOOL {
            continue;
        }
        let items = parse_todos(
            event
                .payload
                .get("input")
                .and_then(|input| input.get("todos")),
        );
        if !items.is_empty() {
            return items;
        }
    }
    Vec::new()
}

/// Plan bookkeeping tools are rendered by the Plan panel, not as tool cards.
pub fn is_plan_tool(event: &EventDto) -> bool {
    let name = event
        .payload
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    PLAN_TOOLS.contains(&name) || name == "todowrite"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, name_value: serde_json::Value, input: serde_json::Value) -> EventDto {
        EventDto {
            kind: kind.to_owned(),
            payload: serde_json::json!({ "name": name_value, "input": input }),
            ..Default::default()
        }
    }

    #[test]
    fn merges_create_and_update() {
        let events = vec![
            event(
                "tool.completed",
                serde_json::json!("create_plan"),
                serde_json::json!({
                    "name": "Plan A",
                    "plan": "## step",
                    "todos": [{"content": "a", "status": "pending"}]
                }),
            ),
            event(
                "tool.completed",
                serde_json::json!("update_plan"),
                serde_json::json!({
                    "name": "Plan B",
                    "todos": [{"content": "a", "status": "completed"}]
                }),
            ),
        ];
        let doc = from_events(&events).expect("plan");
        assert_eq!(doc.name, "Plan B");
        assert_eq!(doc.plan, "## step");
        assert_eq!(doc.todos.len(), 1);
        assert_eq!(doc.todos[0].status, "completed");
    }

    #[test]
    fn tracks_the_latest_plan_update_time() {
        let mut create = event(
            "tool.completed",
            serde_json::json!("create_plan"),
            serde_json::json!({ "name": "A", "plan": "x" }),
        );
        create.created_at = Some("2026-12-08T12:00:00Z".to_owned());
        let mut update = event(
            "tool.completed",
            serde_json::json!("update_plan"),
            serde_json::json!({ "todos": [{"content": "a", "status": "pending"}] }),
        );
        update.created_at = Some("2026-12-08T12:05:00Z".to_owned());
        let doc = from_events(&[create, update]).expect("plan");
        assert_eq!(doc.updated_at, "2026-12-08T12:05:00Z");
    }

    #[test]
    fn current_todo_prefers_running_then_pending() {
        let todos = vec![
            PlanTodo {
                content: "a".into(),
                status: "completed".into(),
            },
            PlanTodo {
                content: "b".into(),
                status: "pending".into(),
            },
            PlanTodo {
                content: "c".into(),
                status: "in_progress".into(),
            },
        ];
        assert_eq!(current_todo(&todos).unwrap().content, "c");
        let pending_only = vec![
            PlanTodo {
                content: "a".into(),
                status: "completed".into(),
            },
            PlanTodo {
                content: "b".into(),
                status: "pending".into(),
            },
        ];
        assert_eq!(current_todo(&pending_only).unwrap().content, "b");
        assert!(is_finished("cancelled"));
        assert!(!is_finished("pending"));
    }

    #[test]
    fn todowrite_supplies_todos_without_a_plan_artifact() {
        let events = vec![event(
            "tool.running",
            serde_json::json!("todowrite"),
            serde_json::json!({
                "todos": [
                    {"content": "a", "status": "completed"},
                    {"content": "b", "status": "in_progress"}
                ]
            }),
        )];
        assert!(from_events(&events).is_none());
        let todos = latest_todowrite(&events, None);
        assert_eq!(todos.len(), 2);
        assert_eq!(current_todo(&todos).unwrap().content, "b");
    }

    #[test]
    fn plan_artifact_todos_win_over_later_todowrite() {
        let events = vec![
            event(
                "tool.completed",
                serde_json::json!("create_plan"),
                serde_json::json!({
                    "name": "A",
                    "plan": "x",
                    "todos": [{"content": "plan-step", "status": "pending"}]
                }),
            ),
            event(
                "tool.running",
                serde_json::json!("todowrite"),
                serde_json::json!({"todos": [{"content": "other", "status": "pending"}]}),
            ),
        ];
        let mut doc = from_events(&events).expect("plan");
        if doc.todos.is_empty() {
            doc.todos = latest_todowrite(&events, None);
        }
        assert_eq!(doc.todos[0].content, "plan-step");
    }

    #[test]
    fn ignores_unrelated_tools() {
        let events = vec![event(
            "tool.completed",
            serde_json::json!("read_file"),
            serde_json::json!({}),
        )];
        assert!(from_events(&events).is_none());
    }
}
