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
}

const PLAN_TOOLS: [&str; 2] = ["create_plan", "update_plan"];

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
            }
            None => {
                doc = Some(PlanDoc {
                    name: next_name,
                    overview: next_overview,
                    plan: next_plan,
                    todos: next_todos,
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
    fn ignores_unrelated_tools() {
        let events = vec![event(
            "tool.completed",
            serde_json::json!("read_file"),
            serde_json::json!({}),
        )];
        assert!(from_events(&events).is_none());
    }
}
