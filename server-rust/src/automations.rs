use std::{
    path::Path,
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::json::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::{format_description::well_known::Rfc3339, Duration, OffsetDateTime};

#[derive(Debug)]
pub enum AutomationError {
    Invalid(String),
    NotFound(String),
    Internal(String),
}
impl std::fmt::Display for AutomationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) | Self::NotFound(message) | Self::Internal(message) => {
                f.write_str(message)
            }
        }
    }
}
impl std::error::Error for AutomationError {}
impl From<rusqlite::Error> for AutomationError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal(error.to_string())
    }
}
impl From<std::io::Error> for AutomationError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Automation {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub trigger: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub schedule: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub event_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub webhook_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub project_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model_id: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_run_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub next_run_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_turn_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub deliver_channel: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub deliver_peer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub deliver_receive_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_delivered_turn: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub created_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpsertAutomationRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub description: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub enabled: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub trigger: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub schedule: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub event_type: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub webhook_path: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub project_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub model_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub prompt: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub deliver_channel: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub deliver_peer: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub deliver_receive_type: String,
}

pub(crate) fn ensure_automation_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    for column in [
        "deliver_channel TEXT NOT NULL DEFAULT ''",
        "deliver_peer TEXT NOT NULL DEFAULT ''",
        "deliver_receive_type TEXT NOT NULL DEFAULT ''",
        "last_delivered_turn TEXT NOT NULL DEFAULT ''",
    ] {
        // Existing databases: ignore duplicate-column errors.
        let _ = conn.execute(
            &format!("ALTER TABLE product_automations ADD COLUMN {column}"),
            [],
        );
    }
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 5000;
        CREATE TABLE IF NOT EXISTS product_automations (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            enabled INTEGER NOT NULL DEFAULT 0,
            trigger TEXT NOT NULL,
            schedule TEXT NOT NULL DEFAULT '',
            event_type TEXT NOT NULL DEFAULT '',
            webhook_path TEXT NOT NULL DEFAULT '',
            agent_id TEXT NOT NULL DEFAULT '',
            project_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            prompt TEXT NOT NULL,
            last_run_at TEXT NOT NULL DEFAULT '',
            next_run_at TEXT NOT NULL DEFAULT '',
            last_turn_id TEXT NOT NULL DEFAULT '',
            last_status TEXT NOT NULL DEFAULT '',
            deliver_channel TEXT NOT NULL DEFAULT '',
            deliver_peer TEXT NOT NULL DEFAULT '',
            deliver_receive_type TEXT NOT NULL DEFAULT '',
            last_delivered_turn TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        "#,
    )
}

struct Inner {
    db: Mutex<Connection>,
    products: RwLock<Option<crate::product::ProductManager>>,
    projects: RwLock<Option<crate::project::ProjectManager>>,
    config: RwLock<Option<crate::product_config::ConfigManager>>,
}

#[derive(Clone)]
pub struct AutomationManager {
    inner: Arc<Inner>,
}

impl AutomationManager {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AutomationError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        ensure_automation_schema(&conn)?;
        Ok(Self {
            inner: Arc::new(Inner {
                db: Mutex::new(conn),
                products: RwLock::new(None),
                projects: RwLock::new(None),
                config: RwLock::new(None),
            }),
        })
    }
    pub fn in_memory() -> Result<Self, AutomationError> {
        Self::open(":memory:")
    }
    pub fn set_products(&self, products: crate::product::ProductManager) {
        *self
            .inner
            .products
            .write()
            .expect("automation products lock") = Some(products);
    }
    pub fn set_config(&self, config: crate::product_config::ConfigManager) {
        *self.inner.config.write().expect("automation config lock") = Some(config);
    }
    pub fn set_projects(&self, projects: crate::project::ProjectManager) {
        *self
            .inner
            .projects
            .write()
            .expect("automation projects lock") = Some(projects);
    }
    pub fn list(&self) -> Result<Vec<Automation>, AutomationError> {
        let conn = self.inner.db.lock().expect("automation db lock");
        query_automations(
            &conn,
            "SELECT id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at,deliver_channel,deliver_peer,deliver_receive_type,last_delivered_turn FROM product_automations ORDER BY updated_at DESC",
            [],
        )
    }
    pub fn list_enabled(&self) -> Result<Vec<Automation>, AutomationError> {
        let conn = self.inner.db.lock().expect("automation db lock");
        query_automations(
            &conn,
            "SELECT id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at,deliver_channel,deliver_peer,deliver_receive_type,last_delivered_turn FROM product_automations WHERE enabled=1 ORDER BY updated_at DESC",
            [],
        )
    }
    pub fn get(&self, id: &str) -> Result<Automation, AutomationError> {
        let conn = self.inner.db.lock().expect("automation db lock");
        get_conn(&conn, id)
    }
    pub fn create(&self, request: UpsertAutomationRequest) -> Result<Automation, AutomationError> {
        if request.name.trim().is_empty() {
            return Err(AutomationError::Invalid("name is required".into()));
        }
        if request.prompt.trim().is_empty() {
            return Err(AutomationError::Invalid("prompt is required".into()));
        }
        let conn = self.inner.db.lock().expect("automation db lock");
        let id = unique_automation_id(&conn)?;
        let trigger = if request.trigger.is_empty() {
            "manual".into()
        } else {
            request.trigger
        };
        let now = crate::product_config::now_rfc3339();
        let mut automation = Automation {
            id,
            name: request.name,
            description: request.description,
            enabled: request.enabled,
            trigger,
            schedule: request.schedule,
            event_type: request.event_type,
            webhook_path: request.webhook_path,
            agent_id: request.agent_id,
            project_id: request.project_id,
            model_id: request.model_id,
            prompt: request.prompt,
            deliver_channel: request.deliver_channel,
            deliver_peer: request.deliver_peer,
            deliver_receive_type: request.deliver_receive_type,
            created_at: now.clone(),
            updated_at: now,
            ..Default::default()
        };
        if automation.trigger == "schedule" && !automation.schedule.is_empty() {
            automation.next_run_at = next_recorded_run(&automation.schedule);
        }
        if automation.trigger == "webhook" && automation.webhook_path.is_empty() {
            automation.webhook_path = format!("/hooks/{}", automation.id);
        }
        upsert_conn(&conn, &automation)?;
        Ok(automation)
    }
    pub fn update(
        &self,
        id: &str,
        request: UpsertAutomationRequest,
    ) -> Result<Automation, AutomationError> {
        let conn = self.inner.db.lock().expect("automation db lock");
        let mut existing = get_conn(&conn, id)?;
        if !request.name.is_empty() {
            existing.name = request.name;
        }
        existing.description = request.description;
        existing.enabled = request.enabled;
        if !request.trigger.is_empty() {
            existing.trigger = request.trigger;
        }
        existing.schedule = request.schedule;
        existing.event_type = request.event_type;
        if !request.webhook_path.is_empty() {
            existing.webhook_path = request.webhook_path;
        }
        existing.agent_id = request.agent_id;
        existing.project_id = request.project_id;
        existing.model_id = request.model_id;
        if !request.prompt.is_empty() {
            existing.prompt = request.prompt;
        }
        existing.deliver_channel = request.deliver_channel;
        existing.deliver_peer = request.deliver_peer;
        existing.deliver_receive_type = request.deliver_receive_type;
        existing.updated_at = crate::product_config::now_rfc3339();
        if existing.trigger == "schedule" && !existing.schedule.is_empty() {
            existing.next_run_at = next_recorded_run(&existing.schedule);
        }
        upsert_conn(&conn, &existing)?;
        Ok(existing)
    }
    pub fn delete(&self, id: &str) -> Result<(), AutomationError> {
        let conn = self.inner.db.lock().expect("automation db lock");
        conn.execute("DELETE FROM product_automations WHERE id=?1", [id])?;
        Ok(())
    }
    pub fn toggle(&self, id: &str) -> Result<Automation, AutomationError> {
        let conn = self.inner.db.lock().expect("automation db lock");
        let mut automation = get_conn(&conn, id)?;
        automation.enabled = !automation.enabled;
        automation.updated_at = crate::product_config::now_rfc3339();
        upsert_conn(&conn, &automation)?;
        Ok(automation)
    }
    pub fn find_by_webhook_path(&self, path: &str) -> Result<Automation, AutomationError> {
        let path = path.trim().trim_end_matches('/').to_string();
        for automation in self.list_enabled()? {
            if automation.trigger == "webhook"
                && automation
                    .webhook_path
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case(&path)
            {
                return Ok(automation);
            }
        }
        Err(AutomationError::NotFound(
            "webhook automation not found".into(),
        ))
    }
    pub async fn run_now(&self, id: &str) -> Result<Automation, AutomationError> {
        let automation = self.get(id)?;
        self.execute(automation).await
    }
    async fn execute(&self, mut automation: Automation) -> Result<Automation, AutomationError> {
        let products = self
            .inner
            .products
            .read()
            .expect("automation products lock")
            .clone()
            .ok_or_else(|| {
                AutomationError::Internal("automation sessions not configured".into())
            })?;
        let mut project_id = automation.project_id.clone();
        if project_id.is_empty() {
            if let Some(projects) = self
                .inner
                .projects
                .read()
                .expect("automation projects lock")
                .as_ref()
            {
                if let Ok(list) = projects.list() {
                    if let Some(first) = list.first() {
                        project_id = first.id.clone();
                    }
                }
            }
        }
        let agent_id = if automation.agent_id.is_empty() {
            "team".into()
        } else {
            automation.agent_id.clone()
        };
        let title = format!("Automation: {}", automation.name);
        automation.last_run_at = crate::product_config::now_rfc3339();
        let created = products
            .create_session(crate::product::CreateSessionRequest {
                title,
                project_id,
                agent_id: agent_id.clone(),
                model_id: automation.model_id.clone(),
                content: automation.prompt.clone(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await;
        match created {
            Ok(session) => {
                automation.last_status = "started".into();
                automation.last_turn_id = session.id;
                if automation.trigger == "schedule" && !automation.schedule.is_empty() {
                    automation.next_run_at = next_recorded_run(&automation.schedule);
                }
                if let Ok(conn) = self.inner.db.lock() {
                    let _ = upsert_conn(&conn, &automation);
                }
                Ok(automation)
            }
            Err(error) => {
                automation.last_status = "error".into();
                if let Ok(conn) = self.inner.db.lock() {
                    let _ = upsert_conn(&conn, &automation);
                }
                Err(AutomationError::Internal(error.to_string()))
            }
        }
    }
    pub fn start_scheduler(&self) {
        let manager = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                manager.tick().await;
            }
        });
    }
    pub async fn tick(&self) {
        let Ok(list) = self.list_enabled() else {
            return;
        };
        let now = OffsetDateTime::now_utc();
        for mut automation in list {
            if automation.trigger != "schedule" || automation.schedule.is_empty() {
                continue;
            }
            if automation.next_run_at.is_empty() {
                automation.next_run_at =
                    format_rfc3339(next_cron_approx(&automation.schedule, now));
                if let Ok(conn) = self.inner.db.lock() {
                    let _ = upsert_conn(&conn, &automation);
                }
                continue;
            }
            let Ok(due) = OffsetDateTime::parse(&automation.next_run_at, &Rfc3339) else {
                continue;
            };
            if now < due {
                continue;
            }
            let id = automation.id.clone();
            if let Err(error) = self.run_now(&id).await {
                tracing::warn!(%error, automation_id = %id, "automation run failed");
            }
        }
        self.deliver_completed().await;
    }
    /// Queue completed automation results for channel delivery via the outbox
    /// (the runtime flusher handles per-channel send + retries).
    async fn deliver_completed(&self) {
        let Some(products) = self
            .inner
            .products
            .read()
            .expect("automation products lock")
            .clone()
        else {
            return;
        };
        let Some(config) = self
            .inner
            .config
            .read()
            .expect("automation config lock")
            .clone()
        else {
            return;
        };
        let Ok(list) = self.list_enabled() else {
            return;
        };
        for mut automation in list {
            if automation.deliver_channel.is_empty() || automation.deliver_peer.is_empty() {
                continue;
            }
            if automation.last_turn_id.is_empty()
                || automation.last_delivered_turn == automation.last_turn_id
            {
                continue;
            }
            let Ok(session) = products.store().session(&automation.last_turn_id) else {
                continue;
            };
            let Ok(turns) = products.store().list_turns(&session.id) else {
                continue;
            };
            let Some(turn) = turns.iter().rev().find(|turn| !turn.nested) else {
                continue;
            };
            if !matches!(turn.status.as_str(), "completed" | "failed" | "cancelled") {
                continue;
            }
            let text = crate::product::session_presentation_events(products.agent(), &session.id)
                .ok()
                .and_then(|events| {
                    events
                        .iter()
                        .rev()
                        .find(|event| event.kind == "agent.message")
                        .and_then(|event| {
                            event
                                .payload
                                .get("text")
                                .and_then(Value::as_str)
                                .map(String::from)
                        })
                })
                .unwrap_or_default();
            if text.trim().is_empty() {
                continue;
            }
            let account_id = delivery_account(&products, &config, &automation.deliver_channel);
            let receive_type = if automation.deliver_receive_type.trim().is_empty() {
                match automation.deliver_channel.as_str() {
                    "feishu" => "chat_id",
                    "qq" => "c2c",
                    "wecom" => "single",
                    _ => "user",
                }
                .to_string()
            } else {
                automation.deliver_receive_type.clone()
            };
            let body = format!("【自动化：{}】\n\n{}", automation.name, text.trim());
            let enqueued = products.store().enqueue_channel_outbox(
                &crate::product::ChannelTarget {
                    channel_type: automation.deliver_channel.clone(),
                    account_id,
                    receive_id: automation.deliver_peer.clone(),
                    receive_type,
                    context: json!({}),
                },
                &body,
            );
            if enqueued.is_ok() {
                automation.last_delivered_turn = automation.last_turn_id.clone();
                automation.last_status = "delivered".into();
                if let Ok(conn) = self.inner.db.lock() {
                    let _ = upsert_conn(&conn, &automation);
                }
                tracing::info!(automation = %automation.name, channel = %automation.deliver_channel, "automation result queued for channel delivery");
            }
        }
    }
}

fn delivery_account(
    products: &crate::product::ProductManager,
    config: &crate::product_config::ConfigManager,
    channel: &str,
) -> String {
    let cfg = config.get_config().unwrap_or(Value::Null);
    let section = cfg
        .pointer(&format!("/channels/{channel}"))
        .cloned()
        .unwrap_or(json!({}));
    let key = match channel {
        "feishu" | "qq" => "appId",
        "wecom" => "botId",
        _ => "",
    };
    if !key.is_empty() {
        return section
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
    }
    products
        .store()
        .list_weixin_accounts()
        .ok()
        .and_then(|accounts| accounts.first().map(|account| account.account_id.clone()))
        .unwrap_or_default()
}
fn query_automations<P: rusqlite::Params>(
    conn: &Connection,
    query: &str,
    params: P,
) -> Result<Vec<Automation>, AutomationError> {
    let mut statement = conn.prepare(query)?;
    let rows = statement.query_map(params, row_to_automation)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}
fn row_to_automation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Automation> {
    Ok(Automation {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        enabled: row.get::<_, i64>(3)? != 0,
        trigger: row.get(4)?,
        schedule: row.get(5)?,
        event_type: row.get(6)?,
        webhook_path: row.get(7)?,
        agent_id: row.get(8)?,
        project_id: row.get(9)?,
        model_id: row.get(10)?,
        prompt: row.get(11)?,
        last_run_at: row.get(12)?,
        next_run_at: row.get(13)?,
        last_turn_id: row.get(14)?,
        last_status: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
        deliver_channel: row.get(18)?,
        deliver_peer: row.get(19)?,
        deliver_receive_type: row.get(20)?,
        last_delivered_turn: row.get(21)?,
    })
}
fn get_conn(conn: &Connection, id: &str) -> Result<Automation, AutomationError> {
    conn.query_row(
        "SELECT id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at,deliver_channel,deliver_peer,deliver_receive_type,last_delivered_turn FROM product_automations WHERE id=?1",
        [id],
        row_to_automation,
    )
    .optional()?
    .ok_or_else(|| AutomationError::NotFound("record not found".into()))
}
fn upsert_conn(conn: &Connection, automation: &Automation) -> Result<(), AutomationError> {
    conn.execute(
        "INSERT INTO product_automations(id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at,deliver_channel,deliver_peer,deliver_receive_type,last_delivered_turn) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22) ON CONFLICT(id) DO UPDATE SET name=excluded.name,description=excluded.description,enabled=excluded.enabled,trigger=excluded.trigger,schedule=excluded.schedule,event_type=excluded.event_type,webhook_path=excluded.webhook_path,agent_id=excluded.agent_id,project_id=excluded.project_id,model_id=excluded.model_id,prompt=excluded.prompt,last_run_at=excluded.last_run_at,next_run_at=excluded.next_run_at,last_turn_id=excluded.last_turn_id,last_status=excluded.last_status,deliver_channel=excluded.deliver_channel,deliver_peer=excluded.deliver_peer,deliver_receive_type=excluded.deliver_receive_type,last_delivered_turn=excluded.last_delivered_turn,updated_at=excluded.updated_at",
        params![
            automation.id,
            automation.name,
            automation.description,
            automation.enabled as i64,
            automation.trigger,
            automation.schedule,
            automation.event_type,
            automation.webhook_path,
            automation.agent_id,
            automation.project_id,
            automation.model_id,
            automation.prompt,
            automation.last_run_at,
            automation.next_run_at,
            automation.last_turn_id,
            automation.last_status,
            automation.created_at,
            automation.updated_at,
            automation.deliver_channel,
            automation.deliver_peer,
            automation.deliver_receive_type,
            automation.last_delivered_turn
        ],
    )?;
    Ok(())
}
fn unique_automation_id(conn: &Connection) -> Result<String, AutomationError> {
    let mut nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    loop {
        let candidate = format!("auto-{nanos}");
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM product_automations WHERE id=?1",
                [&candidate],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Ok(candidate);
        }
        nanos += 1;
    }
}

fn format_rfc3339(value: OffsetDateTime) -> String {
    value
        .replace_nanosecond(0)
        .unwrap_or(value)
        .format(&Rfc3339)
        .unwrap_or_default()
}
fn next_recorded_run(schedule: &str) -> String {
    let local_now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    format_rfc3339(next_cron_approx(schedule, local_now).to_offset(time::UtcOffset::UTC))
}

pub fn next_cron_approx(expr: &str, from: OffsetDateTime) -> OffsetDateTime {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() < 5 {
        return from + Duration::hours(1);
    }
    let want_min = parse_cron_field(fields[0]);
    let want_hour = parse_cron_field(fields[1]);
    let mut current = from
        .replace_second(0)
        .unwrap_or(from)
        .replace_nanosecond(0)
        .unwrap_or(from)
        + Duration::minutes(1);
    for _ in 0..(60 * 24 * 8) {
        let minute_ok = want_min.is_none_or(|minute| current.minute() == minute);
        let hour_ok = want_hour.is_none_or(|hour| current.hour() == hour);
        if minute_ok && hour_ok {
            return current;
        }
        current += Duration::minutes(1);
    }
    from + Duration::hours(24)
}
fn parse_cron_field(field: &str) -> Option<u8> {
    if field == "*" {
        return None;
    }
    if field.is_empty() || !field.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    field.parse::<u8>().ok()
}

// ---------------------------------------------------------------------------
// REST handlers
// ---------------------------------------------------------------------------

fn manager_or_unavailable(state: &crate::AppState) -> Result<AutomationManager, crate::ApiError> {
    crate::automation_manager(state)
}
pub(crate) async fn list_automations(
    State(state): State<crate::AppState>,
) -> Result<Json<Vec<Automation>>, crate::ApiError> {
    let Some(manager) = crate::automation_manager_opt(&state) else {
        return Ok(Json(Vec::new()));
    };
    manager.list().map(Json).map_err(internal)
}
pub(crate) async fn create_automation(
    State(state): State<crate::AppState>,
    Json(request): Json<UpsertAutomationRequest>,
) -> Result<(StatusCode, Json<Automation>), crate::ApiError> {
    let manager = manager_or_unavailable(&state)?;
    manager
        .create(request)
        .map(|automation| (StatusCode::CREATED, Json(automation)))
        .map_err(bad_request)
}
pub(crate) async fn get_automation(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Automation>, crate::ApiError> {
    let manager = manager_or_unavailable(&state)?;
    manager.get(&id).map(Json).map_err(|error| match error {
        AutomationError::NotFound(message) => crate::ApiError::new(StatusCode::NOT_FOUND, message),
        other => internal(other),
    })
}
pub(crate) async fn update_automation(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<UpsertAutomationRequest>,
) -> Result<Json<Automation>, crate::ApiError> {
    let manager = manager_or_unavailable(&state)?;
    manager.update(&id, request).map(Json).map_err(bad_request)
}
pub(crate) async fn delete_automation(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = manager_or_unavailable(&state)?;
    manager.delete(&id).map_err(internal)?;
    Ok(Json(json!({"status": "ok"})))
}
pub(crate) async fn toggle_automation(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Automation>, crate::ApiError> {
    let manager = manager_or_unavailable(&state)?;
    manager.toggle(&id).map(Json).map_err(bad_request)
}
pub(crate) async fn run_automation(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Automation>, crate::ApiError> {
    let manager = manager_or_unavailable(&state)?;
    manager.run_now(&id).await.map(Json).map_err(bad_request)
}
async fn automation_webhook_impl(
    state: crate::AppState,
    path: &str,
) -> Result<Json<Automation>, crate::ApiError> {
    let manager = manager_or_unavailable(&state)?;
    let raw = path.trim_start_matches('/');
    let automation = manager
        .find_by_webhook_path(&format!("/hooks/{raw}"))
        .or_else(|_| manager.find_by_webhook_path(raw))
        .map_err(|error| match error {
            AutomationError::NotFound(message) => {
                crate::ApiError::new(StatusCode::NOT_FOUND, message)
            }
            other => internal(other),
        })?;
    manager
        .run_now(&automation.id)
        .await
        .map(Json)
        .map_err(internal)
}

pub(crate) async fn automation_webhook(
    State(state): State<crate::AppState>,
    AxumPath(path): AxumPath<String>,
) -> Result<Json<Automation>, crate::ApiError> {
    automation_webhook_impl(state, &path).await
}

pub(crate) async fn automation_webhook_empty(
    State(state): State<crate::AppState>,
) -> Result<Json<Automation>, crate::ApiError> {
    automation_webhook_impl(state, "").await
}
fn internal(error: AutomationError) -> crate::ApiError {
    crate::ApiError::internal(error.to_string())
}
fn bad_request(error: AutomationError) -> crate::ApiError {
    crate::ApiError::new(StatusCode::BAD_REQUEST, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::SubmitRun;
    use agent_runtime::trace::TraceChatProvider;
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use danmo_agent::{ProviderPreparation, RunProviderFactory};

    struct Factory;
    #[async_trait::async_trait]
    impl RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, danmo_agent::AgentError> {
            Ok(ProviderPreparation {
                provider: Arc::new(TraceChatProvider::with_responses(vec![
                    TraceChatProvider::text("done"),
                ])),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    fn manager() -> (tempfile::TempDir, AutomationManager) {
        let temp = tempfile::tempdir().unwrap();
        let manager = AutomationManager::open(temp.path().join("product.db")).unwrap();
        (temp, manager)
    }

    #[test]
    fn automation_crud_validation_cron_and_webhook_lookup() {
        let (_temp, manager) = manager();
        assert_eq!(
            manager
                .create(UpsertAutomationRequest::default())
                .unwrap_err()
                .to_string(),
            "name is required"
        );
        assert_eq!(
            manager
                .create(UpsertAutomationRequest {
                    name: "Task".into(),
                    ..Default::default()
                })
                .unwrap_err()
                .to_string(),
            "prompt is required"
        );
        let created = manager
            .create(UpsertAutomationRequest {
                name: "Daily".into(),
                description: "Daily task".into(),
                enabled: true,
                trigger: "schedule".into(),
                schedule: "0 9 * * *".into(),
                agent_id: "team".into(),
                prompt: "Summarize".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(created.id.starts_with("auto-"));
        assert!(!created.next_run_at.is_empty());
        let parsed = OffsetDateTime::parse(&created.next_run_at, &Rfc3339).unwrap();
        let local_offset = OffsetDateTime::now_local()
            .map(|value| value.offset())
            .unwrap_or(time::UtcOffset::UTC);
        let parsed_local = parsed.to_offset(local_offset);
        assert_eq!(parsed_local.hour(), 9);
        assert_eq!(parsed_local.minute(), 0);
        let listed = manager.list().unwrap();
        assert_eq!(listed.len(), 1);
        let updated = manager
            .update(
                &created.id,
                UpsertAutomationRequest {
                    name: "Daily v2".into(),
                    description: "Updated".into(),
                    enabled: false,
                    trigger: "".into(),
                    prompt: "New prompt".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.name, "Daily v2");
        assert_eq!(updated.prompt, "New prompt");
        assert_eq!(updated.trigger, "schedule");
        assert!(!updated.enabled);
        let toggled = manager.toggle(&created.id).unwrap();
        assert!(toggled.enabled);
        let webhook = manager
            .create(UpsertAutomationRequest {
                name: "Hook".into(),
                enabled: true,
                trigger: "webhook".into(),
                prompt: "Run hook".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(webhook.webhook_path, format!("/hooks/{}", webhook.id));
        let found = manager.find_by_webhook_path(&webhook.webhook_path).unwrap();
        assert_eq!(found.id, webhook.id);
        assert!(manager.find_by_webhook_path("/hooks/missing").is_err());
        manager.delete(&webhook.id).unwrap();
        assert!(manager.find_by_webhook_path(&webhook.webhook_path).is_err());
        assert_eq!(
            manager.get("missing").unwrap_err().to_string(),
            "record not found"
        );
    }

    #[tokio::test]
    async fn automation_run_now_creates_product_session_and_records_status() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir_all(data.join("agents")).unwrap();
        std::fs::write(
            data.join("agents/team.md"),
            "---\nid: team\nname: Team\nmode: primary\nsteps: 5\n---\nTeam prompt",
        )
        .unwrap();
        let manager = AutomationManager::open(data.join("product.db")).unwrap();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory),
            Arc::new(ToolCatalog::default()),
        );
        let agents = crate::agents::AgentManager::new(&data);
        let projects = crate::project::ProjectManager::new(store.clone(), &data);
        let products = crate::product::ProductManager::new(store.clone(), agent)
            .with_projects(projects.clone())
            .with_agents(agents);
        manager.set_products(products);
        manager.set_projects(projects);
        let automation = manager
            .create(UpsertAutomationRequest {
                name: "Run".into(),
                enabled: true,
                trigger: "manual".into(),
                agent_id: "team".into(),
                model_id: "mock/model".into(),
                prompt: "Do the task".into(),
                ..Default::default()
            })
            .unwrap();
        let run = manager.run_now(&automation.id).await.unwrap();
        assert_eq!(run.last_status, "started");
        assert!(!run.last_run_at.is_empty());
        assert!(!run.last_turn_id.is_empty());
        let sessions = store.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Automation: Run");
        assert_eq!(sessions[0].content, "Do the task");
        assert_eq!(sessions[0].agent_id, "team");
        assert_eq!(run.last_turn_id, sessions[0].id);
        let stored = manager.get(&automation.id).unwrap();
        assert_eq!(stored.last_status, "started");
    }

    #[tokio::test]
    async fn automations_rest_crud_toggle_run_and_webhook_contract() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir_all(data.join("agents")).unwrap();
        std::fs::write(
            data.join("agents/team.md"),
            "---\nid: team\nname: Team\nmode: primary\nsteps: 5\n---\nTeam prompt",
        )
        .unwrap();
        let manager = AutomationManager::open(data.join("product.db")).unwrap();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory),
            Arc::new(ToolCatalog::default()),
        );
        let agents = crate::agents::AgentManager::new(&data);
        let projects = crate::project::ProjectManager::new(store.clone(), &data);
        let products = crate::product::ProductManager::new(store, agent)
            .with_projects(projects.clone())
            .with_agents(agents.clone());
        manager.set_products(products);
        manager.set_projects(projects.clone());
        let catalog = Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                temp.path().join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = Arc::new(crate::model_settings::ModelSettingsManager::new(
            Arc::new(
                crate::model_settings::FileModelSettingsStore::new(temp.path().join("settings"))
                    .unwrap(),
            ),
            catalog.clone(),
        ));
        let state = crate::AppState::local(catalog, settings)
            .with_automations(manager)
            .with_agent_manager(agents)
            .with_project_manager(projects);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, state.router()).await;
        });
        let client = reqwest::Client::new();
        let base = format!("http://{address}/api/v1/automations");
        let invalid = client
            .post(&base)
            .json(&json!({"prompt": "x"}))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(invalid.text().await.unwrap().contains("name is required"));
        let created = client
            .post(&base)
            .json(&json!({
                "name": "Daily",
                "description": "Desc",
                "enabled": true,
                "trigger": "webhook",
                "agentId": "team",
                "modelId": "mock/model",
                "prompt": "Run the job"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), reqwest::StatusCode::CREATED);
        let created = created.json::<Automation>().await.unwrap();
        assert!(created.webhook_path.starts_with("/hooks/auto-"));
        let listed = client
            .get(&base)
            .send()
            .await
            .unwrap()
            .json::<Vec<Automation>>()
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        let updated = client
            .put(format!("{base}/{}", created.id))
            .json(&json!({
                "name": "Daily v2",
                "description": "Desc2",
                "enabled": true,
                "agentId": "team",
                "modelId": "mock/model",
                "prompt": "Updated prompt"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(updated.status(), reqwest::StatusCode::OK);
        assert_eq!(updated.json::<Automation>().await.unwrap().name, "Daily v2");
        let toggled = client
            .post(format!("{base}/{}/toggle", created.id))
            .send()
            .await
            .unwrap()
            .json::<Automation>()
            .await
            .unwrap();
        assert!(!toggled.enabled);
        let missing = client.get(format!("{base}/missing")).send().await.unwrap();
        assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
        // Re-enable and run through webhook.
        client
            .post(format!("{base}/{}/toggle", created.id))
            .send()
            .await
            .unwrap();
        let hook_path = created.webhook_path.trim_start_matches('/').to_string();
        let hooked = client
            .post(format!("http://{address}/api/v1/{hook_path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(hooked.status(), reqwest::StatusCode::OK);
        let hooked = hooked.json::<Automation>().await.unwrap();
        assert_eq!(hooked.last_status, "started");
        let unknown_hook = client
            .post(format!("http://{address}/api/v1/hooks/missing"))
            .send()
            .await
            .unwrap();
        assert_eq!(unknown_hook.status(), reqwest::StatusCode::NOT_FOUND);
        let run = client
            .post(format!("{base}/{}/run", created.id))
            .send()
            .await
            .unwrap();
        assert_eq!(run.status(), reqwest::StatusCode::OK);
        assert_eq!(
            run.json::<Automation>().await.unwrap().last_status,
            "started"
        );
        let deleted = client
            .delete(format!("{base}/{}", created.id))
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status(), reqwest::StatusCode::OK);
        let listed = client
            .get(&base)
            .send()
            .await
            .unwrap()
            .json::<Vec<Automation>>()
            .await
            .unwrap();
        assert!(listed.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn automation_result_delivered_to_channel_outbox() {
        let (_temp, manager) = manager();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory),
            Arc::new(ToolCatalog::default()),
        );
        let products = crate::product::ProductManager::new(store.clone(), agent);
        manager.set_products(products.clone());
        let config_temp = tempfile::tempdir().unwrap();
        let config =
            crate::product_config::ConfigManager::open(config_temp.path().join("config.yaml"))
                .unwrap();
        config
            .update_config(&json!({
                "channels": {"feishu": {"appId": "app-1", "appSecret": "sec"}}
            }))
            .unwrap();
        manager.set_config(config);
        let automation = manager
            .create(UpsertAutomationRequest {
                name: "Report".into(),
                enabled: true,
                trigger: "manual".into(),
                prompt: "generate report".into(),
                model_id: "mock/model".into(),
                deliver_channel: "feishu".into(),
                deliver_peer: "oc_1".into(),
                ..Default::default()
            })
            .unwrap();
        manager.run_now(&automation.id).await.unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let current = manager.get(&automation.id).unwrap();
            let turns = products.store().list_turns(&current.last_turn_id).unwrap();
            if turns.iter().any(|turn| turn.status == "completed") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "turn did not finish"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        manager.deliver_completed().await;
        let due = products
            .store()
            .list_due_channel_outbox("9999-12-31T00:00:00Z", 10)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].channel_type, "feishu");
        assert_eq!(due[0].receive_id, "oc_1");
        assert_eq!(due[0].account_id, "app-1");
        assert!(due[0].text.contains("自动化：Report"), "{}", due[0].text);
        assert!(due[0].text.contains("done"), "{}", due[0].text);
        let current = manager.get(&automation.id).unwrap();
        assert_eq!(current.last_status, "delivered");
        // Idempotent: a second pass does not enqueue again.
        manager.deliver_completed().await;
        let again = products
            .store()
            .list_due_channel_outbox("9999-12-31T00:00:00Z", 10)
            .unwrap();
        assert_eq!(again.len(), 1);
    }
}
