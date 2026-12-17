use agent_core::AgentEvent;
use std::collections::BTreeMap;

use danmo_agent::EmbeddedAgent;
use rusqlite::{params, Transaction};
use serde_json::json;
use serde_json::Value;

use crate::product::{now, ProductError, ProductFileChange, ProductStore, ProductTurn};

impl ProductStore {
    pub fn file_changes(
        &self,
        session_id: &str,
        turn_id: &str,
        after_seq: i64,
    ) -> Result<Vec<ProductFileChange>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare("SELECT seq,turn_id,call_id,tool,path,op,at,diff,bytes FROM product_file_changes WHERE session_id=?1 AND seq>?2 AND (?3='' OR turn_id=?3) ORDER BY seq")?;
        let rows = statement.query_map(params![session_id, after_seq, turn_id], |row| {
            Ok(ProductFileChange {
                seq: row.get(0)?,
                turn_id: row.get(1)?,
                call_id: row.get(2)?,
                tool: row.get(3)?,
                path: row.get(4)?,
                op: row.get(5)?,
                at: row.get(6)?,
                diff: row.get(7)?,
                bytes: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn record_tool_result_file_changes(
        &self,
        context: &agent_core::ToolContext,
        tool_name: &str,
        meta: &Value,
    ) -> Result<(), ProductError> {
        if !is_file_change_tool(tool_name)
            || meta.is_null()
            || meta["changed"].as_bool() == Some(false)
            || meta["write_type"].as_str() == Some("directory")
        {
            return Ok(());
        }
        let turn = match self.turn(&context.turn_id) {
            Ok(turn) => turn,
            Err(ProductError::NotFound(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut conn = self.conn.lock().expect("product store lock");
        let tx = conn.transaction()?;
        record_meta_changes(&tx, &turn, &context.call_id, tool_name, meta)?;
        tx.commit()?;
        Ok(())
    }
}

pub struct ProductToolResultObserver {
    store: std::sync::Arc<ProductStore>,
}

impl ProductToolResultObserver {
    pub fn new(store: std::sync::Arc<ProductStore>) -> Self {
        Self { store }
    }
}

impl agent_runtime::ToolResultObserver for ProductToolResultObserver {
    fn observe(
        &self,
        context: &agent_core::ToolContext,
        tool_name: &str,
        _arguments: &Value,
        result: &agent_runtime::ToolResult,
    ) {
        if let Err(error) =
            self.store
                .record_tool_result_file_changes(context, tool_name, &result.meta)
        {
            tracing::warn!(%error, %tool_name, "file change journal record failed");
        }
    }
}

pub(crate) fn update_checkpoint(
    agent: &EmbeddedAgent,
    store: &ProductStore,
    run_id: &str,
    checkpoint: &mut agent_core::AgentCheckpoint,
) -> Result<(), ProductError> {
    let prev_seq = checkpoint.file_change_log_seq;
    let delta = store.file_changes(&checkpoint.session_id, "", prev_seq)?;
    if delta.is_empty() {
        checkpoint.file_change_log_seq = prev_seq;
        agent.save_checkpoint(run_id, checkpoint.clone())?;
        return Ok(());
    }
    struct Entry {
        path: String,
        op: String,
        tools: Vec<String>,
        turn_ids: Vec<String>,
        touch_order: usize,
        created: bool,
    }
    let mut by_path: BTreeMap<String, Entry> = BTreeMap::new();
    let mut order = 0usize;
    for previous in checkpoint.file_changes.clone() {
        let path = previous
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if path.is_empty() {
            continue;
        }
        let op = previous
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("update")
            .to_string();
        let tools = previous
            .get("tools")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let turn_ids = previous
            .get("turnIds")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let created = op == "create";
        by_path.insert(
            path.clone(),
            Entry {
                path,
                op,
                tools,
                turn_ids,
                touch_order: order,
                created,
            },
        );
        order += 1;
    }
    for record in &delta {
        if record.path.is_empty() {
            continue;
        }
        let entry = by_path.entry(record.path.clone()).or_insert_with(|| Entry {
            path: record.path.clone(),
            op: record.op.clone(),
            tools: Vec::new(),
            turn_ids: Vec::new(),
            touch_order: order,
            created: false,
        });
        entry.touch_order = order;
        order += 1;
        if record.op == "create" {
            entry.created = true;
        }
        entry.op = record.op.clone();
        append_unique(&mut entry.tools, &record.tool);
        append_unique_capped(&mut entry.turn_ids, &record.turn_id, 5);
        if record.op == "delete" && entry.created {
            by_path.remove(&record.path);
        }
    }
    let mut entries: Vec<Entry> = by_path.into_values().collect();
    entries.sort_by_key(|entry| entry.touch_order);
    if entries.len() > 100 {
        entries = entries.split_off(entries.len() - 100);
    }
    checkpoint.file_changes = entries
        .into_iter()
        .map(|entry| {
            let mut map = serde_json::Map::new();
            map.insert("path".into(), json!(entry.path));
            map.insert("op".into(), json!(entry.op));
            if !entry.tools.is_empty() {
                map.insert("tools".into(), json!(entry.tools));
            }
            if !entry.turn_ids.is_empty() {
                map.insert("turnIds".into(), json!(entry.turn_ids));
            }
            Value::Object(map)
        })
        .collect();
    checkpoint.file_change_log_seq = delta
        .last()
        .map(|record| record.seq)
        .unwrap_or(prev_seq)
        .max(prev_seq);
    agent.save_checkpoint(run_id, checkpoint.clone())?;
    Ok(())
}

fn append_unique(list: &mut Vec<String>, value: &str) {
    if value.is_empty() || list.iter().any(|existing| existing == value) {
        return;
    }
    list.push(value.to_string());
}

fn append_unique_capped(list: &mut Vec<String>, value: &str, max: usize) {
    if value.is_empty() || list.iter().any(|existing| existing == value) {
        return;
    }
    list.push(value.to_string());
    if max > 0 && list.len() > max {
        let start = list.len() - max;
        list.drain(0..start);
    }
}

fn is_file_change_tool(name: &str) -> bool {
    matches!(
        name,
        "write"
            | "edit"
            | "edit_batch"
            | "apply_patch"
            | "office_edit"
            | "office_create"
            | "office_render"
    )
}

fn record_meta_changes(
    tx: &Transaction<'_>,
    turn: &ProductTurn,
    call_id: &str,
    tool_name: &str,
    meta: &Value,
) -> Result<(), ProductError> {
    let empty = vec![];
    let changes = meta["file_changes"].as_array().unwrap_or(&empty);
    if !changes.is_empty() {
        for change in changes {
            append_change(tx, turn, call_id, tool_name, change)?;
        }
    } else {
        append_change(tx, turn, call_id, tool_name, meta)?;
    }
    Ok(())
}

pub(crate) fn record_file_changes(
    tx: &Transaction<'_>,
    turn: &ProductTurn,
    event: &AgentEvent,
) -> Result<(), ProductError> {
    if event.kind != "tool.completed" {
        return Ok(());
    }
    let tool_name = event.payload["name"].as_str().unwrap_or_default();
    if !is_file_change_tool(tool_name) {
        return Ok(());
    }
    let meta = &event.payload["meta"];
    if meta.is_null()
        || meta["changed"].as_bool() == Some(false)
        || meta["write_type"].as_str() == Some("directory")
    {
        return Ok(());
    }
    record_meta_changes(
        tx,
        turn,
        event.payload["callId"].as_str().unwrap_or_default(),
        tool_name,
        meta,
    )
}

fn append_change(
    tx: &Transaction<'_>,
    turn: &ProductTurn,
    call_id: &str,
    tool_name: &str,
    change: &Value,
) -> Result<(), ProductError> {
    let path = change["path"].as_str().unwrap_or_default();
    if path.is_empty() || change["op"].as_str() == Some("noop") {
        return Ok(());
    }
    let op = match change["op"].as_str().unwrap_or("update") {
        "create" => "create",
        "delete" => "delete",
        _ => "update",
    };
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM product_file_changes WHERE session_id=?1",
        [&turn.session_id],
        |row| row.get(0),
    )?;
    let timestamp = now();
    tx.execute(
        "INSERT INTO product_file_changes(session_id,seq,turn_id,call_id,tool,path,op,at,diff,bytes,created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![turn.session_id,seq,turn.id,call_id,tool_name,path,op,timestamp,
            change["diff"].as_str().unwrap_or_default(),change["bytes_written"].as_i64().unwrap_or(0),timestamp],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_office_tool_event(store: &ProductStore, seq: u64, name: &str, meta: Value) {
        let event = AgentEvent {
            run_id: "run-office".into(),
            seq,
            kind: "tool.completed".into(),
            payload: json!({"callId": format!("call-{seq}"), "name": name, "meta": meta}),
            created_at: seq,
        };
        assert!(store.project_event(&event).unwrap());
    }

    #[test]
    fn office_write_tools_project_structured_meta_into_file_changes() {
        let store = ProductStore::in_memory().unwrap();
        store
            .create_session(&crate::product::ProductSession {
                id: "s".into(),
                project_id: "p".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .create_turn(&crate::product::ProductTurn {
                id: "t".into(),
                session_id: "s".into(),
                agent_run_id: "run-office".into(),
                ..Default::default()
            })
            .unwrap();
        project_office_tool_event(
            &store,
            1,
            "office_edit",
            json!({"changed": true, "path": "docs/report.docx", "op": "update", "bytes_written": 1200}),
        );
        project_office_tool_event(
            &store,
            2,
            "office_create",
            json!({"changed": true, "path": "docs/book.xlsx", "op": "create", "bytes_written": 800}),
        );
        project_office_tool_event(
            &store,
            3,
            "office_render",
            json!({"changed": true, "file_changes": [
                {"path": "docs/pages/page-001.png", "op": "create", "bytes_written": 400},
                {"path": "docs/pages/page-002.png", "op": "create", "bytes_written": 420}
            ]}),
        );
        let changes = store.file_changes("s", "", 0).unwrap();
        assert_eq!(changes.len(), 4);
        assert_eq!(changes[0].tool, "office_edit");
        assert_eq!(changes[0].path, "docs/report.docx");
        assert_eq!(changes[0].op, "update");
        assert_eq!(changes[0].bytes, 1200);
        assert_eq!(changes[1].op, "create");
        assert_eq!(changes[2].path, "docs/pages/page-001.png");
        assert_eq!(changes[3].bytes, 420);
    }
    use agent_core::{RunRecord, RunResult, SubmitRun};
    use agent_runtime::trace::TraceChatProvider;
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use danmo_agent::{ProviderPreparation, RunProviderFactory};
    use std::sync::Arc;

    struct Factory;
    #[async_trait::async_trait]
    impl RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, danmo_agent::AgentError> {
            Ok(ProviderPreparation {
                provider: Arc::new(TraceChatProvider::default()),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn projection_records_paths_once_and_aggregates_checkpoint() {
        let store = Arc::new(ProductStore::in_memory().unwrap());
        store
            .create_session(&crate::product::ProductSession {
                id: "s".into(),
                project_id: "p".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .create_turn(&crate::product::ProductTurn {
                id: "t".into(),
                session_id: "s".into(),
                agent_run_id: "run-t".into(),
                ..Default::default()
            })
            .unwrap();
        let event = AgentEvent {
            run_id: "run-t".into(),
            seq: 1,
            kind: "tool.completed".into(),
            payload: json!({"callId":"call-1","name":"edit_batch","meta":{"changed":true,"file_changes":[
                {"path":"b.rs","op":"update","diff":"b","bytes_written":4},
                {"path":"a.rs","op":"create","diff":"a","bytes_written":3}
            ]}}),
            created_at: 0,
        };
        assert!(store.project_event(&event).unwrap());
        assert!(!store.project_event(&event).unwrap());
        let changes = store.file_changes("s", "", 0).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].path, "b.rs");
        assert_eq!(changes[1].path, "a.rs");
        assert_eq!(changes[0].op, "update");
        assert_eq!(changes[1].op, "create");
        let noop = AgentEvent {
            run_id: "run-t".into(),
            seq: 2,
            kind: "tool.completed".into(),
            payload: json!({"callId":"call-2","name":"edit","meta":{"changed":false}}),
            created_at: 0,
        };
        store.project_event(&noop).unwrap();
        assert_eq!(store.file_changes("s", "", 0).unwrap().len(), 2);
        let run_store = Arc::new(SqliteRunStore::in_memory().unwrap());
        let request = SubmitRun {
            command_id: "t".into(),
            external_session_id: "s".into(),
            external_turn_id: "t".into(),
            agent_id: "a".into(),
            provider_id: "mock".into(),
            model_id: "model".into(),
            goal: "goal".into(),
            ..Default::default()
        };
        run_store
            .create_run(&RunRecord {
                id: "run-t".into(),
                command_id: "t".into(),
                request,
                provider_snapshot: None,
                status: "completed".into(),
                result: Some(RunResult {
                    run_id: "run-t".into(),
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
        let agent = EmbeddedAgent::new(
            run_store,
            Arc::new(Factory),
            Arc::new(ToolCatalog::default()),
        );
        let mut checkpoint = agent_core::AgentCheckpoint {
            session_id: "s".into(),
            turn_id: "t".into(),
            ..Default::default()
        };
        update_checkpoint(&agent, &store, "run-t", &mut checkpoint).unwrap();
        assert_eq!(checkpoint.file_change_log_seq, 2);
        assert_eq!(checkpoint.file_changes.len(), 2);
        // Go mergeFileChanges preserves first-touch order from the journal.
        assert_eq!(checkpoint.file_changes[0]["path"], "b.rs");
        assert_eq!(checkpoint.file_changes[1]["path"], "a.rs");
        assert_eq!(checkpoint.file_changes[0]["tools"], json!(["edit_batch"]));
        assert_eq!(checkpoint.file_changes[0]["turnIds"], json!(["t"]));
    }
}
