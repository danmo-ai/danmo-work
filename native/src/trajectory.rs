//! Trajectory rows derived from buffered stream events.
//!
//! The native UI builds its trajectory table on the client from the same SSE
//! events, so native does the same: no extra endpoint, no engine change.

use std::collections::HashMap;

use crate::api::{payload_text, EventDto};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    User,
    Think,
    Assistant,
    Tool,
    Ask,
    Permission,
    Delegate,
    Compacted,
    System,
    Error,
}

impl RowKind {
    pub fn tag(self) -> &'static str {
        match self {
            RowKind::User => "用户",
            RowKind::Think => "思考",
            RowKind::Assistant => "回复",
            RowKind::Tool => "工具",
            RowKind::Ask => "提问",
            RowKind::Permission => "审批",
            RowKind::Delegate => "委派",
            RowKind::Compacted => "压缩",
            RowKind::System => "系统",
            RowKind::Error => "错误",
        }
    }

    pub fn is_tool(self) -> bool {
        matches!(self, RowKind::Tool | RowKind::Delegate)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowState {
    Running,
    Ok,
    Pending,
    Error,
    Muted,
}

#[derive(Clone, Debug)]
pub struct TrajRow {
    pub seq: i64,
    pub kind: RowKind,
    pub state: RowState,
    pub text: String,
    pub detail: String,
    /// Tool call identity, used to merge pending → running → completed.
    pub call_id: Option<String>,
}

impl TrajRow {
    pub fn has_detail(&self) -> bool {
        !self.detail.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct TrajGroup {
    pub turn_id: String,
    pub rows: Vec<TrajRow>,
    /// Tool rows in the group, including the folded ones.
    pub tools: usize,
    pub start_ms: i64,
    pub end_ms: i64,
    pub status: String,
}

/// RFC3339 (`2026-12-08T12:04:00Z`) to epoch millis, UTC only.
pub fn parse_ms(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let num =
        |range: std::ops::Range<usize>| -> Option<i64> { value.get(range)?.parse::<i64>().ok() };
    let year = num(0..4)?;
    let month = num(5..7)?;
    let day = num(8..10)?;
    let hour = num(11..13)?;
    let minute = num(14..16)?;
    let second = num(17..19)?;
    let days = days_from_civil(year, month, day);
    Some(((days * 24 + hour) * 3600 + minute * 60 + second) * 1000)
}

/// Howard Hinnant's days_from_civil.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// One row per buffer event. Unknown kinds become muted system rows so the
/// table never silently drops information.
pub fn row(event: &EventDto) -> TrajRow {
    let payload = &event.payload;
    let text = |key: &str| value_text(&payload[key]);
    let (kind, state, body, detail) = match event.kind.as_str() {
        "user.message" => (
            RowKind::User,
            RowState::Ok,
            text("content"),
            text("content"),
        ),
        "agent.message" => (RowKind::Assistant, RowState::Ok, text("text"), text("text")),
        "agent.thinking" => (RowKind::Think, RowState::Ok, text("text"), text("text")),
        "tool.call" => (
            RowKind::Tool,
            RowState::Running,
            tool_label(event),
            tool_input(event),
        ),
        "tool.result" => (RowKind::Tool, RowState::Ok, tool_label(event), text("text")),
        "tool.pending" => {
            let name = tool_label(event);
            let desc = text("description");
            let body = if desc.is_empty() {
                name
            } else {
                format!("{name} · {desc}")
            };
            (RowKind::Tool, RowState::Pending, body, tool_input(event))
        }
        "tool.running" => (
            RowKind::Tool,
            RowState::Running,
            tool_label(event),
            tool_input(event),
        ),
        "tool.completed" => (
            RowKind::Tool,
            RowState::Ok,
            tool_label(event),
            text("output"),
        ),
        "tool.error" => {
            let error = text("error");
            let muted = error == "cancelled" || error.to_lowercase().contains("context canceled");
            (
                RowKind::Tool,
                if muted {
                    RowState::Muted
                } else {
                    RowState::Error
                },
                tool_label(event),
                error,
            )
        }
        "permission.ask" => (
            RowKind::Permission,
            RowState::Pending,
            text("tool"),
            pretty(payload),
        ),
        "permission.decided" => (
            RowKind::Permission,
            RowState::Muted,
            if payload["approved"].as_bool() == Some(true) {
                "已允许".to_owned()
            } else {
                "已拒绝".to_owned()
            },
            pretty(payload),
        ),
        "ask_user.pending" => (
            RowKind::Ask,
            RowState::Pending,
            text("question"),
            pretty(payload),
        ),
        "delegate.started" => (
            RowKind::Delegate,
            RowState::Running,
            format!("{} · {}", text("agentId"), text("goal")),
            pretty(payload),
        ),
        "delegate.completed" => (
            RowKind::Delegate,
            RowState::Ok,
            format!("{} · {}", text("agentId"), text("status")),
            {
                let summary = text("summary");
                if summary.is_empty() {
                    pretty(payload)
                } else {
                    summary
                }
            },
        ),
        "context.trimmed" => (
            RowKind::Compacted,
            RowState::Muted,
            format!(
                "整理上下文 · 移除 {} 条 · 释放 {} tokens",
                payload["messagesRemoved"].as_i64().unwrap_or(0),
                payload["tokensFreed"].as_i64().unwrap_or(0)
            ),
            pretty(payload),
        ),
        "context.compacted" => (
            RowKind::Compacted,
            RowState::Muted,
            format!(
                "深度摘要 · 压缩 {} 轮 · {} → {} tokens",
                payload["turnsCompacted"].as_i64().unwrap_or(0),
                payload["tokensBefore"].as_i64().unwrap_or(0),
                payload["tokensAfter"].as_i64().unwrap_or(0)
            ),
            {
                let summary = text("summary");
                if summary.is_empty() {
                    pretty(payload)
                } else {
                    summary
                }
            },
        ),
        "model.switched" => (
            RowKind::System,
            RowState::Muted,
            format!("模型切换 · {} → {}", text("fromModel"), text("toModel")),
            match payload["effectiveAt"].as_str() {
                Some("next_turn") => "下一轮生效".to_owned(),
                Some("current_retry") => "本轮重试生效".to_owned(),
                _ => String::new(),
            },
        ),
        "llm.usage" => {
            let input = payload["promptTokens"]
                .as_i64()
                .or_else(|| payload["inputTokens"].as_i64())
                .unwrap_or(0);
            let output = payload["completionTokens"]
                .as_i64()
                .or_else(|| payload["outputTokens"].as_i64())
                .unwrap_or(0);
            (
                RowKind::System,
                RowState::Muted,
                format!("{input} in / {output} out"),
                pretty(payload),
            )
        }
        "step.started" => (
            RowKind::System,
            RowState::Muted,
            {
                let title = text("title");
                if title.is_empty() {
                    format!("Step {}", text("step"))
                } else {
                    title
                }
            },
            String::new(),
        ),
        "step.ended" | "turn.started" => (
            RowKind::System,
            RowState::Muted,
            String::new(),
            String::new(),
        ),
        "turn.ended" => (
            RowKind::System,
            RowState::Muted,
            format!("回合结束 · {}", text("status")),
            text("summary"),
        ),
        "turn.failed" => (
            RowKind::Error,
            RowState::Error,
            format!("回合失败 · {}", text("message")),
            pretty(payload),
        ),
        "session.completed" => (
            RowKind::System,
            RowState::Ok,
            text("summary"),
            text("summary"),
        ),
        "error" => (
            RowKind::Error,
            RowState::Error,
            text("message"),
            pretty(payload),
        ),
        other => (
            RowKind::System,
            RowState::Muted,
            other.to_owned(),
            pretty(payload),
        ),
    };
    let call_id = value_text(&payload["callId"]);
    TrajRow {
        seq: event.seq,
        kind,
        state,
        text: body,
        detail,
        call_id: if call_id.is_empty() {
            None
        } else {
            Some(call_id)
        },
    }
}

/// Group rows by turn, keeping event order. `fold_tools` drops tool rows but
/// still counts them per group.
pub fn groups(events: &[EventDto], fold_tools: bool) -> Vec<TrajGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut by_turn: HashMap<String, TrajGroup> = HashMap::new();
    let mut tool_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for event in events {
        let row = row(event);
        if row.kind == RowKind::System && row.text.is_empty() && row.detail.is_empty() {
            continue;
        }
        let key = event
            .turn_id
            .clone()
            .filter(|turn| !turn.is_empty())
            .unwrap_or_else(|| "session".to_owned());
        let group = by_turn.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            TrajGroup {
                turn_id: key,
                rows: Vec::new(),
                tools: 0,
                start_ms: i64::MAX,
                end_ms: i64::MIN,
                status: String::new(),
            }
        });
        if let Some(ms) = event.created_at.as_deref().and_then(parse_ms) {
            group.start_ms = group.start_ms.min(ms);
            group.end_ms = group.end_ms.max(ms);
        }
        if event.kind == "turn.ended" || event.kind == "turn.failed" {
            group.status = payload_text(&event.payload["status"]).unwrap_or_default();
        }
        if row.kind.is_tool() && tool_seen.insert(group_key(&row)) {
            group.tools += 1;
        }
        if fold_tools && row.kind == RowKind::Tool {
            continue;
        }
        // Merge repeated events for one tool call (pending → running →
        // completed) into a single row, keeping the latest state.
        if row.kind == RowKind::Tool && row.call_id.is_some() {
            if let Some(last) = group.rows.last_mut() {
                if last.call_id == row.call_id {
                    *last = row;
                    continue;
                }
            }
        }
        group.rows.push(row);
    }
    order
        .into_iter()
        .filter_map(|key| by_turn.remove(&key))
        .filter(|group| !group.rows.is_empty())
        .collect()
}

fn group_key(row: &TrajRow) -> String {
    match &row.call_id {
        Some(call_id) => format!("call:{call_id}"),
        None => format!("seq:{}", row.seq),
    }
}

fn tool_label(event: &EventDto) -> String {
    let mut name = String::new();
    for key in ["tool", "name", "toolName"] {
        let value = value_text(&event.payload[key]);
        if !value.is_empty() {
            name = value;
            break;
        }
    }
    if name.is_empty() {
        "tool".to_owned()
    } else {
        name
    }
}

fn tool_input(event: &EventDto) -> String {
    for key in ["input", "arguments", "params", "description"] {
        if let Some(value) = event.payload.get(key) {
            match value {
                serde_json::Value::String(text) => {
                    if !text.is_empty() {
                        return text.clone();
                    }
                }
                serde_json::Value::Null => {}
                other => return pretty(other),
            }
        }
    }
    String::new()
}

fn value_text(value: &serde_json::Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    payload_text(value).unwrap_or_default()
}

fn pretty(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: &str, turn: &str, payload: serde_json::Value) -> EventDto {
        EventDto {
            seq,
            kind: kind.to_owned(),
            turn_id: Some(turn.to_owned()),
            payload,
            ..Default::default()
        }
    }

    #[test]
    fn maps_tool_events_to_rows() {
        let events = [
            event(
                1,
                "user.message",
                "t1",
                serde_json::json!({ "content": "hi" }),
            ),
            event(
                2,
                "tool.completed",
                "t1",
                serde_json::json!({ "tool": "read_file", "output": "ok" }),
            ),
            event(
                3,
                "tool.error",
                "t1",
                serde_json::json!({ "tool": "bash", "error": "cancelled" }),
            ),
        ];
        let rows: Vec<_> = events.iter().map(row).collect();
        assert_eq!(rows[0].kind, RowKind::User);
        assert_eq!(rows[1].text, "read_file");
        assert_eq!(rows[1].state, RowState::Ok);
        assert_eq!(rows[2].state, RowState::Muted);
    }

    #[test]
    fn context_and_model_events_have_friendly_rows() {
        let events = [
            event(
                1,
                "context.trimmed",
                "t1",
                serde_json::json!({"messagesRemoved":12,"tokensFreed":18400}),
            ),
            event(
                2,
                "context.compacted",
                "t1",
                serde_json::json!({"turnsCompacted":48,"tokensBefore":64000,"tokensAfter":6200,"summary":"保留关键决策"}),
            ),
            event(
                3,
                "model.switched",
                "t2",
                serde_json::json!({"fromModel":"mock/a","toModel":"mock/b","effectiveAt":"next_turn"}),
            ),
        ];
        let rows: Vec<_> = events.iter().map(row).collect();
        assert_eq!(rows[0].kind, RowKind::Compacted);
        assert!(rows[0].text.contains("移除 12 条"));
        assert_eq!(rows[1].detail, "保留关键决策");
        assert!(rows[1].text.starts_with("深度摘要"));
        assert_eq!(rows[2].text, "模型切换 · mock/a → mock/b");
        assert_eq!(rows[2].detail, "下一轮生效");
    }

    #[test]
    fn groups_by_turn_and_folds_tools() {
        let events = vec![
            event(
                1,
                "user.message",
                "t1",
                serde_json::json!({ "content": "a" }),
            ),
            event(
                2,
                "tool.completed",
                "t1",
                serde_json::json!({ "tool": "bash", "output": "ok" }),
            ),
            event(3, "agent.message", "t2", serde_json::json!({ "text": "b" })),
            event(4, "turn.started", "t2", serde_json::json!({})),
        ];
        let rows = groups(&events, false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].rows.len(), 2);
        assert_eq!(rows[0].tools, 1);

        let folded = groups(&events, true);
        assert_eq!(folded[0].rows.len(), 1);
        assert_eq!(folded[0].tools, 1);
        assert_eq!(folded.len(), 2);
    }

    #[test]
    fn merges_tool_events_for_one_call() {
        let events = vec![
            event(
                1,
                "tool.pending",
                "t1",
                serde_json::json!({ "callId": "c1", "name": "exec_shell" }),
            ),
            event(
                2,
                "tool.running",
                "t1",
                serde_json::json!({ "callId": "c1", "name": "exec_shell" }),
            ),
            event(
                3,
                "tool.completed",
                "t1",
                serde_json::json!({ "callId": "c1", "name": "exec_shell", "output": "done" }),
            ),
        ];
        let groups = groups(&events, false);
        assert_eq!(groups[0].tools, 1);
        assert_eq!(groups[0].rows.len(), 1);
        assert_eq!(groups[0].rows[0].state, RowState::Ok);
        assert_eq!(groups[0].rows[0].detail, "done");
    }
}
