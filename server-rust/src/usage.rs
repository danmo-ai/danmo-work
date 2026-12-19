use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;
use time::{format_description::well_known::Rfc3339, Duration, OffsetDateTime, Time};

use crate::product::{ProductError, ProductStore};
use danmo_agent::EmbeddedAgent;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_read_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_creation_tokens: i64,
    pub call_count: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub max_prompt_tokens: i64,
    pub turn_count: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub avg_turn_tokens: i64,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRow {
    pub grain: String,
    pub ref_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub project_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_read_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_creation_tokens: i64,
    pub call_count: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub max_prompt_tokens: i64,
    pub updated_at: String,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBreakdown {
    pub summary: UsageSummary,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<UsageRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<UsageRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<UsageRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<UsageRow>,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePoint {
    pub period_start: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_read_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_creation_tokens: i64,
    pub call_count: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActivity {
    pub session_id: String,
    pub state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub running_turn_id: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub pending_approval_count: i64,
}

#[derive(Debug, Clone)]
struct UsageRecord {
    session_id: String,
    turn_id: String,
    project_id: String,
    agent_id: String,
    model: String,
    payload: Value,
    updated_at: String,
}

fn usage_records(
    store: &ProductStore,
    agent: &EmbeddedAgent,
) -> Result<Vec<UsageRecord>, ProductError> {
    let turns = {
        let conn = store.conn.lock().expect("product store lock");
        let mut statement =
            conn.prepare("SELECT id,session_id,project_id,agent_id FROM product_turns")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ),
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .collect::<BTreeMap<_, _>>()
    };
    let mut records = vec![];
    for entry in agent.journal_by_kind("llm.usage")? {
        let run = agent.get(&entry.run_id)?;
        let turn_id = run.request.external_turn_id;
        let Some((_, project_id, agent_id)) = turns.get(&turn_id) else {
            continue;
        };
        let updated_at =
            OffsetDateTime::from_unix_timestamp_nanos(entry.created_at as i128 * 1_000)
                .unwrap_or(OffsetDateTime::UNIX_EPOCH)
                .format(&Rfc3339)
                .map_err(|error| ProductError::Invalid(error.to_string()))?;
        records.push(UsageRecord {
            session_id: entry.session_id,
            turn_id,
            project_id: project_id.clone(),
            agent_id: agent_id.clone(),
            model: entry.payload["model"].as_str().unwrap_or_default().into(),
            payload: entry.payload,
            updated_at,
        });
    }
    Ok(records)
}

pub fn session_usage(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    session_id: &str,
) -> Result<UsageBreakdown, ProductError> {
    let records: Vec<UsageRecord> = usage_records(store, agent)?
        .into_iter()
        .filter(|record| record.session_id == session_id)
        .collect();
    let turns = aggregate(&records, "turn", "");
    let summary = summarize(&turns, turns.len());
    let (models, agents) =
        if let Some(project_id) = records.first().map(|record| record.project_id.clone()) {
            let project_records: Vec<UsageRecord> = usage_records(store, agent)?
                .into_iter()
                .filter(|record| record.project_id == project_id)
                .collect();
            let models = aggregate(&project_records, "model", &project_id);
            let agents = aggregate(&project_records, "agent", &project_id);
            (models, agents)
        } else {
            (vec![], vec![])
        };
    Ok(UsageBreakdown {
        summary,
        turns,
        models,
        agents,
        ..Default::default()
    })
}
pub fn project_usage(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    project_id: &str,
) -> Result<UsageBreakdown, ProductError> {
    let records: Vec<UsageRecord> = usage_records(store, agent)?
        .into_iter()
        .filter(|record| record.project_id == project_id)
        .collect();
    let sessions = aggregate(&records, "session", "");
    let turns = aggregate(&records, "turn", "");
    let models = aggregate(&records, "model", project_id);
    let agents = aggregate(&records, "agent", project_id);
    Ok(UsageBreakdown {
        summary: summarize(&sessions, turns.len()),
        sessions,
        models,
        agents,
        ..Default::default()
    })
}
pub fn summarize_scope(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    project_id: &str,
    model: &str,
) -> Result<UsageSummary, ProductError> {
    let records = filtered_records(store, agent, project_id, model, "")?;
    let turns = aggregate(&records, "turn", "");
    Ok(summarize(&turns, turns.len()))
}
pub fn usage_models(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    project_id: &str,
) -> Result<Vec<UsageRow>, ProductError> {
    Ok(aggregate(
        &filtered_records(store, agent, project_id, "", "")?,
        "model",
        project_id,
    ))
}
pub fn usage_agents(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    project_id: &str,
) -> Result<Vec<UsageRow>, ProductError> {
    Ok(aggregate(
        &filtered_records(store, agent, project_id, "", "")?,
        "agent",
        project_id,
    ))
}

#[derive(Debug, Default)]
pub struct UsageSeriesFilter {
    pub period: String,
    pub project_id: String,
    pub model: String,
    pub agent_id: String,
    pub grain: String,
    pub from: String,
    pub to: String,
}

pub fn usage_series(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    filter: &UsageSeriesFilter,
) -> Result<Vec<UsagePoint>, ProductError> {
    let grain = if filter.grain.is_empty() {
        "session"
    } else {
        &filter.grain
    };
    let records = filtered_records(
        store,
        agent,
        &filter.project_id,
        &filter.model,
        &filter.agent_id,
    )?;
    let rows = aggregate(&records, grain, &filter.project_id);
    let from = OffsetDateTime::parse(&filter.from, &Rfc3339).ok();
    let to = OffsetDateTime::parse(&filter.to, &Rfc3339).ok();
    let mut buckets: BTreeMap<i64, UsagePoint> = BTreeMap::new();
    for row in rows {
        let Ok(updated) = OffsetDateTime::parse(&row.updated_at, &Rfc3339) else {
            continue;
        };
        if from.is_some_and(|from| updated < from) || to.is_some_and(|to| updated >= to) {
            continue;
        }
        let start = period_start(updated, &filter.period);
        let point = buckets
            .entry(start.unix_timestamp())
            .or_insert_with(|| UsagePoint {
                period_start: start.format(&Rfc3339).unwrap_or_default(),
                model: filter.model.clone(),
                agent_id: filter.agent_id.clone(),
                ..Default::default()
            });
        point.prompt_tokens += row.prompt_tokens;
        point.completion_tokens += row.completion_tokens;
        point.total_tokens += row.total_tokens;
        point.cache_read_tokens += row.cache_read_tokens;
        point.cache_creation_tokens += row.cache_creation_tokens;
        point.call_count += row.call_count;
    }
    Ok(buckets.into_values().collect())
}

pub fn session_activity(store: &ProductStore) -> Result<Vec<SessionActivity>, ProductError> {
    let mut activities = BTreeMap::new();
    for turn in store
        .running_turns()?
        .into_iter()
        .filter(|turn| !turn.nested)
    {
        activities
            .entry(turn.session_id.clone())
            .or_insert_with(|| SessionActivity {
                session_id: turn.session_id,
                state: "running".into(),
                running_turn_id: turn.id,
                ..Default::default()
            });
    }
    for approval in store.pending_approvals()? {
        let activity = activities
            .entry(approval.session_id.clone())
            .or_insert_with(|| SessionActivity {
                session_id: approval.session_id,
                state: "running".into(),
                ..Default::default()
            });
        activity.state = "awaiting_approval".into();
        activity.pending_approval_count += 1;
    }
    Ok(activities.into_values().collect())
}

fn filtered_records(
    store: &ProductStore,
    agent: &EmbeddedAgent,
    project_id: &str,
    model: &str,
    agent_id: &str,
) -> Result<Vec<UsageRecord>, ProductError> {
    Ok(usage_records(store, agent)?
        .into_iter()
        .filter(|record| {
            (project_id.is_empty() || record.project_id == project_id)
                && (model.is_empty() || record.model == model)
                && (agent_id.is_empty() || record.agent_id == agent_id)
        })
        .collect())
}
fn aggregate(records: &[UsageRecord], grain: &str, project_ref: &str) -> Vec<UsageRow> {
    let mut rows: BTreeMap<String, UsageRow> = BTreeMap::new();
    for record in records {
        let base = match grain {
            "turn" => record.turn_id.clone(),
            "session" => record.session_id.clone(),
            "model" => record.model.clone(),
            "agent" => record.agent_id.clone(),
            _ => String::new(),
        };
        if base.is_empty() {
            continue;
        }
        let ref_id = if matches!(grain, "model" | "agent") && !project_ref.is_empty() {
            format!("{project_ref}\x1f{base}")
        } else {
            base
        };
        let row = rows.entry(ref_id.clone()).or_insert_with(|| UsageRow {
            grain: grain.into(),
            ref_id,
            project_id: if matches!(grain, "model" | "agent") {
                project_ref.to_string()
            } else {
                record.project_id.clone()
            },
            session_id: record.session_id.clone(),
            model: record.model.clone(),
            agent_id: record.agent_id.clone(),
            ..Default::default()
        });
        add_record(row, record);
    }
    let mut out: Vec<UsageRow> = rows.into_values().collect();
    if grain == "turn" {
        out.sort_by(|left, right| {
            left.updated_at
                .cmp(&right.updated_at)
                .then_with(|| left.ref_id.cmp(&right.ref_id))
        });
    } else {
        out.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.ref_id.cmp(&right.ref_id))
        });
    }
    out
}
fn add_record(row: &mut UsageRow, record: &UsageRecord) {
    let prompt = number(&record.payload, "promptTokens");
    let completion = number(&record.payload, "completionTokens");
    let mut total = number(&record.payload, "totalTokens");
    if total <= 0 {
        total = prompt + completion;
    }
    row.prompt_tokens += prompt;
    row.completion_tokens += completion;
    row.total_tokens += total;
    row.cache_read_tokens += number(&record.payload, "cacheReadTokens");
    row.cache_creation_tokens += number(&record.payload, "cacheCreationTokens");
    row.call_count += 1;
    row.max_prompt_tokens = row.max_prompt_tokens.max(prompt);
    if record.updated_at > row.updated_at {
        row.updated_at = record.updated_at.clone();
    }
    if !matches!(row.grain.as_str(), "model" | "agent") {
        row.project_id = record.project_id.clone();
    }
    row.session_id = record.session_id.clone();
    row.model = record.model.clone();
    row.agent_id = record.agent_id.clone();
}
fn summarize(rows: &[UsageRow], turn_count: usize) -> UsageSummary {
    let mut summary = UsageSummary {
        turn_count: turn_count as i64,
        ..Default::default()
    };
    for row in rows {
        summary.prompt_tokens += row.prompt_tokens;
        summary.completion_tokens += row.completion_tokens;
        summary.total_tokens += row.total_tokens;
        summary.cache_read_tokens += row.cache_read_tokens;
        summary.cache_creation_tokens += row.cache_creation_tokens;
        summary.call_count += row.call_count;
        summary.max_prompt_tokens = summary.max_prompt_tokens.max(row.max_prompt_tokens);
    }
    if summary.turn_count > 0 {
        summary.avg_turn_tokens = summary.total_tokens / summary.turn_count;
    }
    summary
}
fn period_start(value: OffsetDateTime, period: &str) -> OffsetDateTime {
    let day = value.replace_time(Time::MIDNIGHT);
    match period {
        "week" => day - Duration::days(value.weekday().number_days_from_monday() as i64),
        "month" => day.replace_day(1).unwrap_or(day),
        _ => day,
    }
}
fn number(payload: &Value, key: &str) -> i64 {
    payload.get(key).and_then(Value::as_i64).unwrap_or(0)
}
fn is_zero(value: &i64) -> bool {
    *value == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::{ProductApproval, ProductSession, ProductTurn};
    use agent_core::{RunRecord, SubmitRun};
    use agent_runtime::trace::TraceChatProvider;
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use danmo_agent::{ProviderPreparation, RunProviderFactory};
    use serde_json::json;
    use std::sync::Arc;

    struct Factory;
    #[async_trait::async_trait]
    impl RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _: &SubmitRun,
            _: Option<&Value>,
        ) -> Result<ProviderPreparation, danmo_agent::AgentError> {
            Ok(ProviderPreparation {
                provider: Arc::new(TraceChatProvider::default()),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[test]
    fn usage_rollups_series_and_activity_come_from_journal() {
        let store = ProductStore::in_memory().unwrap();
        store
            .create_session(&ProductSession {
                id: "s".into(),
                project_id: "p".into(),
                status: "active".into(),
                ..Default::default()
            })
            .unwrap();
        for (id, status) in [("t1", "completed"), ("t2", "running")] {
            store
                .create_turn(&ProductTurn {
                    id: id.into(),
                    session_id: "s".into(),
                    project_id: "p".into(),
                    agent_id: "agent-1".into(),
                    status: status.into(),
                    agent_run_id: format!("run-{id}"),
                    ..Default::default()
                })
                .unwrap();
        }
        let run_store = Arc::new(SqliteRunStore::in_memory().unwrap());
        let agent = EmbeddedAgent::new(
            run_store.clone(),
            Arc::new(Factory),
            Arc::new(ToolCatalog::default()),
        );
        for id in ["t1", "t2"] {
            run_store
                .create_run(&RunRecord {
                    id: format!("run-{id}"),
                    command_id: id.into(),
                    request: SubmitRun {
                        command_id: id.into(),
                        external_session_id: "s".into(),
                        external_turn_id: id.into(),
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
        }
        run_store.append_journal("run-t1", "llm.usage", json!({"promptTokens":10,"completionTokens":5,"totalTokens":15,"cacheReadTokens":1,"cacheCreationTokens":2,"model":"mock/model"}), false, true).unwrap();
        run_store.append_journal("run-t2", "llm.usage", json!({"promptTokens":20,"completionTokens":10,"totalTokens":0,"model":"mock/model"}), false, true).unwrap();
        let session = session_usage(&store, &agent, "s").unwrap();
        assert_eq!(session.summary.total_tokens, 45);
        assert_eq!(session.summary.call_count, 2);
        assert_eq!(session.summary.turn_count, 2);
        assert_eq!(session.summary.avg_turn_tokens, 22);
        assert_eq!(session.summary.max_prompt_tokens, 20);
        assert_eq!(session.turns.len(), 2);
        let project = project_usage(&store, &agent, "p").unwrap();
        assert_eq!(project.summary.total_tokens, 45);
        assert_eq!(project.sessions.len(), 1);
        assert_eq!(project.models[0].ref_id, "p\x1fmock/model");
        assert_eq!(project.agents[0].agent_id, "agent-1");
        assert_eq!(
            summarize_scope(&store, &agent, "", "mock/model")
                .unwrap()
                .total_tokens,
            45
        );
        assert_eq!(usage_models(&store, &agent, "").unwrap().len(), 1);
        assert_eq!(usage_agents(&store, &agent, "").unwrap().len(), 1);
        let points = usage_series(
            &store,
            &agent,
            &UsageSeriesFilter {
                period: "day".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].total_tokens, 45);
        store
            .create_approval(&ProductApproval {
                id: "approval".into(),
                session_id: "s".into(),
                turn_id: "t2".into(),
                agent_run_id: "run-t2".into(),
                status: "pending".into(),
                ..Default::default()
            })
            .unwrap();
        let activity = session_activity(&store).unwrap();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0].state, "awaiting_approval");
        assert_eq!(activity[0].running_turn_id, "t2");
        assert_eq!(activity[0].pending_approval_count, 1);
    }
}
