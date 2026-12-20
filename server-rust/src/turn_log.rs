use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Write};

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use danmo_agent::EmbeddedAgent;

use crate::product::{ProductStore, ProductStreamEvent};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TurnLogNode {
    turn_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    agent_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    goal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    file: String,
    #[serde(skip_serializing_if = "is_false")]
    missing: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<TurnLogNode>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_empty_str(value: &&str) -> bool {
    value.is_empty()
}

#[derive(Serialize)]
struct EntryJson<'a> {
    seq: u64,
    #[serde(rename = "type")]
    typ: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<&'a Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EventLine<'a> {
    seq: u64,
    #[serde(rename = "type")]
    typ: &'a str,
    session_id: &'a str,
    #[serde(skip_serializing_if = "is_empty_str")]
    turn_id: &'a str,
    payload: &'a Value,
    created_at: &'a str,
}

pub fn load_turn_log_zip(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    session_id: &str,
    turn_id: &str,
) -> Result<Vec<u8>, String> {
    let events: Vec<ProductStreamEvent> =
        crate::product::session_presentation_events(agent, session_id)
            .map_err(|error| error.to_string())?;
    let mut children_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut meta_by_turn: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut turns_with_events: BTreeSet<String> = BTreeSet::new();
    let mut seen_child: BTreeSet<String> = BTreeSet::new();
    for event in &events {
        if !event.turn_id.is_empty() {
            turns_with_events.insert(event.turn_id.clone());
        }
        match event.kind.as_str() {
            "turn.started" => {
                let agent_id = event.payload["agentId"].as_str().unwrap_or_default();
                let goal = event.payload["goal"].as_str().unwrap_or_default();
                let entry = meta_by_turn.entry(event.turn_id.clone()).or_default();
                if !agent_id.is_empty() {
                    entry.0 = agent_id.to_string();
                }
                if !goal.is_empty() {
                    entry.1 = goal.to_string();
                }
            }
            "delegate.started" => {
                let child = event.payload["childTurnId"].as_str().unwrap_or_default();
                if !child.is_empty() && seen_child.insert(child.to_string()) {
                    children_of
                        .entry(event.turn_id.clone())
                        .or_default()
                        .push(child.to_string());
                }
                if !child.is_empty() {
                    let agent_id = event.payload["agentId"].as_str().unwrap_or_default();
                    let goal = event.payload["goal"].as_str().unwrap_or_default();
                    let entry = meta_by_turn.entry(child.to_string()).or_default();
                    if !agent_id.is_empty() {
                        entry.0 = agent_id.to_string();
                    }
                    if !goal.is_empty() {
                        entry.1 = goal.to_string();
                    }
                }
            }
            _ => {}
        }
    }
    let root_turn = store.turn(turn_id).ok();
    let root_has_log = root_turn.is_some();
    let root_has_events = turns_with_events.contains(turn_id);
    if !root_has_log && !root_has_events {
        return Err("turn log not found".into());
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut turn_ids: BTreeSet<String> = BTreeSet::new();
    let root_node = collect_turn(
        store,
        agent,
        turn_id,
        true,
        &children_of,
        &meta_by_turn,
        &turns_with_events,
        &mut files,
        &mut turn_ids,
    );
    let related_events: Vec<&ProductStreamEvent> = events
        .iter()
        .filter(|event| turn_ids.contains(&event.turn_id))
        .collect();

    let nodes: Vec<TurnLogNode> = root_node.into_iter().collect();
    let manifest = serde_json::to_vec_pretty(&nodes).map_err(|error| error.to_string())?;

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("manifest.json", options)
            .map_err(|error| error.to_string())?;
        zip.write_all(&manifest)
            .map_err(|error| error.to_string())?;
        if !related_events.is_empty() {
            let mut body = String::new();
            for event in related_events {
                let line = EventLine {
                    seq: event.seq,
                    typ: &event.kind,
                    session_id: &event.session_id,
                    turn_id: &event.turn_id,
                    payload: &event.payload,
                    created_at: &event.created_at,
                };
                body.push_str(&serde_json::to_string(&line).map_err(|error| error.to_string())?);
                body.push('\n');
            }
            zip.start_file("events.jsonl", options)
                .map_err(|error| error.to_string())?;
            zip.write_all(body.as_bytes())
                .map_err(|error| error.to_string())?;
        }
        for (id, data) in &files {
            zip.start_file(format!("{id}.jsonl"), options)
                .map_err(|error| error.to_string())?;
            zip.write_all(data).map_err(|error| error.to_string())?;
        }
        zip.finish().map_err(|error| error.to_string())?;
    }
    Ok(cursor.into_inner())
}

#[allow(clippy::too_many_arguments)]
fn collect_turn(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    turn_id: &str,
    is_root: bool,
    children_of: &BTreeMap<String, Vec<String>>,
    meta_by_turn: &BTreeMap<String, (String, String)>,
    turns_with_events: &BTreeSet<String>,
    files: &mut BTreeMap<String, Vec<u8>>,
    turn_ids: &mut BTreeSet<String>,
) -> Option<TurnLogNode> {
    let turn = store.turn(turn_id).ok();
    let has_log = is_root && turn.is_some() || turn.is_some();
    let has_events = turns_with_events.contains(turn_id);
    if !has_log && !has_events && !is_root {
        return None;
    }
    turn_ids.insert(turn_id.to_string());
    let event_meta = meta_by_turn.get(turn_id);
    let mut node = TurnLogNode {
        turn_id: turn_id.to_string(),
        ..Default::default()
    };
    if let Some(turn) = &turn {
        let entries = agent.model_history(&turn.agent_run_id).unwrap_or_default();
        let mut rendered = String::new();
        let start_data = serde_json::json!({
            "agent_id": turn.agent_id,
            "goal": turn.goal,
        });
        push_entry(&mut rendered, 0, "start", Some(&start_data));
        let mut last_seq = 0u64;
        for entry in &entries {
            let seq = entry.ordinal;
            push_entry(&mut rendered, seq, &entry.kind, Some(&entry.data));
            if seq > last_seq {
                last_seq = seq;
            }
        }
        if !turn.status.is_empty() && turn.status != "running" {
            let end_data = serde_json::json!({"status": turn.status});
            push_entry(&mut rendered, last_seq + 1, "end", Some(&end_data));
        }
        files.insert(turn_id.to_string(), rendered.into_bytes());
        node.file = format!("{turn_id}.jsonl");
        node.agent_id = turn.agent_id.clone();
        node.goal = turn.goal.clone();
    } else {
        node.missing = true;
    }
    if let Some((agent_id, goal)) = event_meta {
        if node.agent_id.is_empty() {
            node.agent_id = agent_id.clone();
        }
        if node.goal.is_empty() {
            node.goal = goal.clone();
        }
    }
    if let Some(children) = children_of.get(turn_id) {
        for child in children {
            if let Some(node_child) = collect_turn(
                store,
                agent,
                child,
                false,
                children_of,
                meta_by_turn,
                turns_with_events,
                files,
                turn_ids,
            ) {
                node.children.push(node_child);
            }
        }
    }
    Some(node)
}

fn push_entry(out: &mut String, seq: u64, typ: &str, data: Option<&Value>) {
    let entry = EntryJson { seq, typ, data };
    if let Ok(line) = serde_json::to_string(&entry) {
        out.push_str(&line);
        out.push('\n');
    }
}

pub(crate) async fn download_turn_log(
    State(state): State<crate::AppState>,
    Path((session_id, turn_id)): Path<(String, String)>,
) -> Result<Response, crate::ApiError> {
    let manager = crate::product_manager(&state)?;
    let agent = crate::embedded_agent(&state)?;
    let bytes = load_turn_log_zip(manager.store(), &agent, &session_id, &turn_id)
        .map_err(|_| crate::ApiError::new(StatusCode::NOT_FOUND, "turn log not found".into()))?;
    let mut response = Response::new(axum::body::Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/zip"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&format!("attachment; filename={turn_id}.zip"))
    {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::{RunRecord, RunResult, SubmitRun};
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use danmo_agent::{AgentError, ProviderPreparation, RunProviderFactory};
    use serde_json::json;
    use std::sync::Arc;

    struct Factory;
    #[async_trait::async_trait]
    impl RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, AgentError> {
            Err(AgentError::Provider("not used".into()))
        }
    }

    fn agent(store: Arc<SqliteRunStore>) -> EmbeddedAgent {
        EmbeddedAgent::new(store, Arc::new(Factory), Arc::new(ToolCatalog::default()))
    }

    #[test]
    fn zip_contains_manifest_events_and_rendered_jsonl() {
        let store = ProductStore::in_memory().unwrap();
        store
            .create_session(&crate::product::ProductSession {
                id: "sess-1".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .create_turn(&crate::product::ProductTurn {
                id: "turn-z".into(),
                session_id: "sess-1".into(),
                project_id: "proj-a".into(),
                agent_id: "agent-1".into(),
                goal: "goal".into(),
                status: "completed".into(),
                agent_run_id: "run-z".into(),
                ..Default::default()
            })
            .unwrap();
        let run_store = Arc::new(SqliteRunStore::in_memory().unwrap());
        run_store
            .create_run(&RunRecord {
                id: "run-z".into(),
                command_id: "turn-z".into(),
                request: SubmitRun {
                    command_id: "turn-z".into(),
                    external_session_id: "sess-1".into(),
                    external_turn_id: "turn-z".into(),
                    goal: "goal".into(),
                    ..Default::default()
                },
                provider_snapshot: None,
                model_profile: Default::default(),
                status: "completed".into(),
                result: Some(RunResult {
                    run_id: "run-z".into(),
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
        run_store
            .append_journal(
                "run-z",
                "turn.started",
                json!({"turnId":"turn-z","agentId":"agent-1","goal":"goal"}),
                false,
                true,
            )
            .unwrap();
        run_store
            .append_model("run-z", "user", &json!({"content":"goal"}))
            .unwrap();
        run_store
            .append_model("run-z", "assistant", &json!({"content":"done"}))
            .unwrap();
        let agent = agent(run_store);
        let bytes = load_turn_log_zip(&store, &agent, "sess-1", "turn-z").unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut names = vec![];
        for index in 0..archive.len() {
            names.push(archive.by_index(index).unwrap().name().to_string());
        }
        assert!(names.contains(&"manifest.json".to_string()));
        assert!(names.contains(&"events.jsonl".to_string()));
        assert!(names.contains(&"turn-z.jsonl".to_string()));
        let mut text = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("turn-z.jsonl").unwrap(), &mut text)
            .unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let types: Vec<&str> = lines
            .iter()
            .map(|line| line["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, vec!["start", "user", "assistant", "end"]);
        assert_eq!(lines[0]["data"]["agent_id"], "agent-1");
        assert_eq!(lines[0]["data"]["goal"], "goal");
        assert_eq!(lines[3]["data"]["status"], "completed");
        let mut manifest_text = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("manifest.json").unwrap(),
            &mut manifest_text,
        )
        .unwrap();
        let manifest: Vec<TurnLogNode> = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest.len(), 1);
        assert_eq!(manifest[0].turn_id, "turn-z");
        assert_eq!(manifest[0].file, "turn-z.jsonl");
        assert!(!manifest[0].missing);
    }

    #[test]
    fn zip_events_keep_the_tail_beyond_500_timeline_entries() {
        let store = ProductStore::in_memory().unwrap();
        store
            .create_session(&crate::product::ProductSession {
                id: "sess-1".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .create_turn(&crate::product::ProductTurn {
                id: "turn-z".into(),
                session_id: "sess-1".into(),
                project_id: "proj-a".into(),
                agent_id: "agent-1".into(),
                goal: "goal".into(),
                status: "completed".into(),
                agent_run_id: "run-z".into(),
                ..Default::default()
            })
            .unwrap();
        let run_store = Arc::new(SqliteRunStore::in_memory().unwrap());
        run_store
            .create_run(&RunRecord {
                id: "run-z".into(),
                command_id: "turn-z".into(),
                request: SubmitRun {
                    command_id: "turn-z".into(),
                    external_session_id: "sess-1".into(),
                    external_turn_id: "turn-z".into(),
                    goal: "goal".into(),
                    ..Default::default()
                },
                provider_snapshot: None,
                model_profile: Default::default(),
                status: "completed".into(),
                result: None,
                created_at: 1,
                updated_at: 1,
            })
            .unwrap();
        run_store
            .append_journal(
                "run-z",
                "turn.started",
                json!({"turnId":"turn-z","agentId":"agent-1","goal":"goal"}),
                false,
                true,
            )
            .unwrap();
        for step in 0..503 {
            run_store
                .append_journal("run-z", "step.started", json!({"step": step}), false, true)
                .unwrap();
        }
        run_store
            .append_journal(
                "run-z",
                "turn.ended",
                json!({"turnId":"turn-z","status":"completed"}),
                false,
                true,
            )
            .unwrap();
        run_store
            .append_model("run-z", "user", &json!({"content":"goal"}))
            .unwrap();
        run_store
            .append_model("run-z", "assistant", &json!({"content":"done"}))
            .unwrap();
        let agent = agent(run_store);
        let bytes = load_turn_log_zip(&store, &agent, "sess-1", "turn-z").unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("events.jsonl").unwrap(), &mut text)
            .unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            lines.len(),
            505,
            "export must paginate past the first 500 timeline events"
        );
        assert_eq!(lines.last().unwrap()["type"], "turn.ended");
    }
}
