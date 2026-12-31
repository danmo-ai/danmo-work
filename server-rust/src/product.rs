use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use agent_core::{
    JournalEntry, RunResult, SubmitRun, TimelineItem, TimelineQuery, WorkspaceContext,
};
use danmo_agent::{AgentError, EmbeddedAgent};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductSession {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub project_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model_id: String,
    #[serde(skip_serializing_if = "is_false")]
    pub plan_mode: bool,
    pub content: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}
fn is_false(value: &bool) -> bool {
    !*value
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductTurn {
    pub id: String,
    pub session_id: String,
    pub project_id: String,
    pub status: String,
    pub agent_id: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub nested: bool,
    #[serde(skip_serializing)]
    pub agent_run_id: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductFileChange {
    pub seq: i64,
    pub turn_id: String,
    pub call_id: String,
    pub tool: String,
    pub path: String,
    pub op: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub diff: String,
    #[serde(skip_serializing_if = "is_zero_file_bytes")]
    pub bytes: i64,
}
fn is_zero_file_bytes(value: &i64) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductStreamEvent {
    pub seq: u64,
    #[serde(rename = "type")]
    pub kind: String,
    pub session_id: String,
    pub turn_id: String,
    pub payload: Value,
    pub created_at: String,
}
pub fn presentation_events(items: Vec<TimelineItem>) -> Vec<ProductStreamEvent> {
    let mut events = Vec::new();
    for item in items {
        let cursor = item.cursor.parse::<u64>().unwrap_or_default();
        let created_at = OffsetDateTime::from_unix_timestamp(item.occurred_at as i64 / 1_000_000)
            .unwrap_or(OffsetDateTime::UNIX_EPOCH)
            .format(&Rfc3339)
            .unwrap_or_default();
        let base = ProductStreamEvent {
            session_id: item.session_id,
            turn_id: item.turn_id,
            created_at,
            ..Default::default()
        };
        match item.kind.as_str() {
            "assistant" => {
                for block in item.blocks {
                    let kind = match block.kind.as_str() {
                        "thinking" => "agent.thinking",
                        "text" => "agent.message",
                        _ => continue,
                    };
                    let offset = if kind == "agent.thinking" { 0 } else { 1 };
                    events.push(ProductStreamEvent {
                        seq: cursor.saturating_mul(4).saturating_add(offset),
                        kind: kind.into(),
                        payload: serde_json::json!({"text":block.text.unwrap_or_default()}),
                        ..base.clone()
                    });
                }
            }
            "user" => events.push(ProductStreamEvent {
                seq: cursor.saturating_mul(4),
                kind: "user.message".into(),
                payload: item.payload.unwrap_or_default(),
                ..base
            }),
            _ => events.push(ProductStreamEvent {
                seq: cursor.saturating_mul(4),
                kind: item.kind,
                payload: item.payload.unwrap_or_default(),
                ..base
            }),
        }
    }
    events
}

pub fn session_presentation_events(
    agent: &EmbeddedAgent,
    session_id: &str,
) -> Result<Vec<ProductStreamEvent>, ProductError> {
    let mut after = Some(0);
    let mut items = Vec::new();
    loop {
        let page = agent.timeline(TimelineQuery {
            session_id: session_id.into(),
            after,
            before: None,
            limit: 500,
            run_id: None,
        })?;
        let count = page.items.len();
        items.extend(page.items);
        if !page.page.has_newer || count == 0 {
            break;
        }
        after = page
            .page
            .newer_cursor
            .and_then(|cursor| cursor.parse::<u64>().ok());
        if after.is_none() {
            break;
        }
    }
    Ok(presentation_events(items))
}

pub fn session_presentation_events_since(
    agent: &EmbeddedAgent,
    session_id: &str,
    since: u64,
) -> Result<Vec<ProductStreamEvent>, ProductError> {
    let mut after = Some(since / 4);
    let mut items = Vec::new();
    loop {
        let page = agent.timeline(TimelineQuery {
            session_id: session_id.into(),
            after,
            before: None,
            limit: 500,
            run_id: None,
        })?;
        let has_more = page.page.has_newer;
        let next = page
            .page
            .newer_cursor
            .and_then(|cursor| cursor.parse::<u64>().ok());
        items.extend(page.items);
        if !has_more || next.is_none() || next == after {
            break;
        }
        after = next;
    }
    Ok(presentation_events(items)
        .into_iter()
        .filter(|event| event.seq > since)
        .collect())
}

pub fn run_presentation_events(
    agent: &EmbeddedAgent,
    run_id: &str,
) -> Result<Vec<ProductStreamEvent>, ProductError> {
    let run = agent.get(run_id)?;
    let session_id = run.request.external_session_id;
    let mut after = Some(0);
    let mut items = Vec::new();
    loop {
        let page = agent.timeline(TimelineQuery {
            session_id: session_id.clone(),
            after,
            before: None,
            limit: 500,
            run_id: Some(run_id.into()),
        })?;
        let has_more = page.page.has_newer;
        let next = page
            .page
            .newer_cursor
            .and_then(|cursor| cursor.parse::<u64>().ok());
        items.extend(page.items);
        if !has_more || next.is_none() || next == after {
            break;
        }
        after = next;
    }
    Ok(presentation_events(items))
}

pub use danmo_agent::SessionCompactionConfig;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateSessionRequest {
    pub title: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub archived: Option<bool>,
    pub model_id: Option<String>,
    pub agent_id: Option<String>,
    pub plan_mode: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CreateSessionRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub content: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub project_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub model_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub title: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub plan_mode: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub skip_auto_title: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub attachments: Vec<agent_core::AgentAttachment>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    pub snapshot_paths: Vec<String>,
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendMessageRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub user_input: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub model_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub attachments: Vec<agent_core::AgentAttachment>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub snapshot_paths: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductWeixinAccount {
    pub account_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub project_id: String,
    #[serde(skip)]
    pub sync_buf: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductWeixinBinding {
    pub id: String,
    pub account_id: String,
    pub peer_user_id: String,
    pub session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub context_token: String,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub meta: std::collections::BTreeMap<String, String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductChannelBinding {
    pub channel_type: String,
    pub account_id: String,
    pub peer_id: String,
    pub session_id: String,
    pub meta: std::collections::BTreeMap<String, String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductApproval {
    pub id: String,
    pub session_id: String,
    pub turn_id: String,
    #[serde(skip_serializing)]
    pub agent_run_id: String,
    pub tool_name: String,
    pub description: String,
    pub status: String,
    pub created_at: String,
    pub decided_at: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProductError {
    #[error("{0}")]
    NotFound(String),
    #[error("a turn is already running for session {0}")]
    TurnRunning(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("product sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("product JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("product I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Agent(#[from] AgentError),
    #[error(transparent)]
    Runtime(agent_store::StoreError),
}

impl From<agent_store::StoreError> for ProductError {
    fn from(error: agent_store::StoreError) -> Self {
        match error {
            agent_store::StoreError::SessionUnavailable(message) => Self::Conflict(message),
            other => Self::Runtime(other),
        }
    }
}

pub struct ProductStore {
    pub(crate) conn: Mutex<Connection>,
    approval_notifications: tokio::sync::watch::Sender<u64>,
    pub(crate) runtime: std::sync::OnceLock<Arc<agent_store::SqliteRunStore>>,
    pub(crate) ask_waiters:
        Mutex<std::collections::HashMap<String, tokio::sync::oneshot::Sender<String>>>,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct ChannelTarget {
    pub channel_type: String,
    pub account_id: String,
    pub receive_id: String,
    pub receive_type: String,
    pub context: Value,
}

#[derive(Clone, Debug)]
pub(crate) struct ProductOutboxEntry {
    pub id: String,
    pub channel_type: String,
    pub account_id: String,
    pub receive_id: String,
    pub receive_type: String,
    pub context_json: String,
    pub text: String,
    pub attempts: i64,
    pub status: String,
    pub next_attempt_at: String,
}

impl ProductStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ProductError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| rusqlite::Error::InvalidPath(error.to_string().into()))?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS product_file_changes (
                session_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                turn_id TEXT NOT NULL,
                call_id TEXT NOT NULL,
                tool TEXT NOT NULL,
                path TEXT NOT NULL,
                op TEXT NOT NULL,
                at TEXT NOT NULL,
                diff TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY(session_id, seq)
            );
            CREATE TABLE IF NOT EXISTS product_memories (
                id TEXT PRIMARY KEY,
                scope TEXT NOT NULL,
                scope_id TEXT NOT NULL,
                key TEXT NOT NULL,
                content TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(scope, scope_id, key)
            );
            CREATE TABLE IF NOT EXISTS product_projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                directory TEXT NOT NULL,
                accessible_directories TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS product_sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                project_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                plan_mode INTEGER NOT NULL,
                content TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS product_turns (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                goal TEXT NOT NULL,
                status TEXT NOT NULL,
                nested INTEGER NOT NULL,
                agent_run_id TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL,
                FOREIGN KEY(session_id) REFERENCES product_sessions(id)
            );
            CREATE TABLE IF NOT EXISTS product_pending_messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                content TEXT NOT NULL,
                attachments_json TEXT NOT NULL,
                position INTEGER NOT NULL,
                status TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS product_pending_session_order ON product_pending_messages(session_id, status, position, created_at);
            CREATE TABLE IF NOT EXISTS product_approvals (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                turn_id TEXT NOT NULL,
                agent_run_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                description TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                decided_at TEXT
            );
            CREATE TABLE IF NOT EXISTS product_channel_bindings (
                channel_type TEXT NOT NULL,
                account_id TEXT NOT NULL,
                peer_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                meta_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY(channel_type, account_id, peer_id)
            );
            CREATE TABLE IF NOT EXISTS product_channel_outbox (
                id TEXT PRIMARY KEY,
                channel_type TEXT NOT NULL,
                account_id TEXT NOT NULL,
                receive_id TEXT NOT NULL,
                receive_type TEXT NOT NULL,
                context_json TEXT NOT NULL,
                text TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'pending',
                next_attempt_at TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS weixin_accounts (
                account_id TEXT PRIMARY KEY,
                token TEXT NOT NULL,
                base_url TEXT NOT NULL,
                user_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                sync_buf TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS weixin_bindings (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                peer_user_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                context_token TEXT NOT NULL,
                meta_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(account_id, peer_user_id)
            );
            "#,
        )?;
        ensure_column(
            &conn,
            "product_projects",
            "accessible_directories",
            "TEXT NOT NULL DEFAULT '[]'",
        )?;
        ensure_column(
            &conn,
            "product_approvals",
            "agent_run_id",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        ensure_column(
            &conn,
            "product_approvals",
            "scope",
            "TEXT NOT NULL DEFAULT 'once'",
        )?;
        let (approval_notifications, _) = tokio::sync::watch::channel(0);
        Ok(Self {
            conn: Mutex::new(conn),
            approval_notifications,
            runtime: Default::default(),
            ask_waiters: Mutex::new(std::collections::HashMap::new()),
        })
    }
    pub fn in_memory() -> Result<Self, ProductError> {
        let conn = Connection::open_in_memory()?;
        let (approval_notifications, _) = tokio::sync::watch::channel(0);
        let store = Self {
            conn: Mutex::new(conn),
            approval_notifications,
            runtime: Default::default(),
            ask_waiters: Mutex::new(std::collections::HashMap::new()),
        };
        store.init_memory()?;
        Ok(store)
    }
    fn init_memory(&self) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute_batch(
            r#"
            CREATE TABLE product_file_changes (session_id TEXT NOT NULL, seq INTEGER NOT NULL, turn_id TEXT NOT NULL, call_id TEXT NOT NULL, tool TEXT NOT NULL, path TEXT NOT NULL, op TEXT NOT NULL, at TEXT NOT NULL, diff TEXT NOT NULL, bytes INTEGER NOT NULL, created_at TEXT NOT NULL, PRIMARY KEY(session_id, seq));
            CREATE TABLE product_memories (id TEXT PRIMARY KEY, scope TEXT NOT NULL, scope_id TEXT NOT NULL, key TEXT NOT NULL, content TEXT NOT NULL, updated_at TEXT NOT NULL, UNIQUE(scope, scope_id, key));
            CREATE TABLE product_projects (id TEXT PRIMARY KEY, name TEXT NOT NULL, directory TEXT NOT NULL, accessible_directories TEXT NOT NULL DEFAULT '[]', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE product_sessions (id TEXT PRIMARY KEY, title TEXT NOT NULL, project_id TEXT NOT NULL, agent_id TEXT NOT NULL, model_id TEXT NOT NULL, plan_mode INTEGER NOT NULL, content TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE product_turns (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, project_id TEXT NOT NULL, agent_id TEXT NOT NULL, goal TEXT NOT NULL, status TEXT NOT NULL, nested INTEGER NOT NULL, agent_run_id TEXT NOT NULL UNIQUE, created_at TEXT NOT NULL);
            CREATE TABLE product_approvals (scope TEXT NOT NULL DEFAULT 'once',id TEXT PRIMARY KEY, session_id TEXT NOT NULL, turn_id TEXT NOT NULL, agent_run_id TEXT NOT NULL, tool_name TEXT NOT NULL, description TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL, decided_at TEXT);
            CREATE TABLE product_pending_messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, content TEXT NOT NULL, attachments_json TEXT NOT NULL, position INTEGER NOT NULL, status TEXT NOT NULL, agent_id TEXT NOT NULL, model_id TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE INDEX product_pending_session_order ON product_pending_messages(session_id, status, position, created_at);
            CREATE TABLE product_channel_bindings (channel_type TEXT NOT NULL, account_id TEXT NOT NULL, peer_id TEXT NOT NULL, session_id TEXT NOT NULL, meta_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY(channel_type, account_id, peer_id));
            CREATE TABLE product_channel_outbox (id TEXT PRIMARY KEY, channel_type TEXT NOT NULL, account_id TEXT NOT NULL, receive_id TEXT NOT NULL, receive_type TEXT NOT NULL, context_json TEXT NOT NULL, text TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL DEFAULT 'pending', next_attempt_at TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE weixin_accounts (account_id TEXT PRIMARY KEY, token TEXT NOT NULL, base_url TEXT NOT NULL, user_id TEXT NOT NULL, project_id TEXT NOT NULL, sync_buf TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE weixin_bindings (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, peer_user_id TEXT NOT NULL, session_id TEXT NOT NULL, context_token TEXT NOT NULL, meta_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, UNIQUE(account_id, peer_user_id));
            "#,
        )?;
        Ok(())
    }

    pub fn list_weixin_accounts(&self) -> Result<Vec<ProductWeixinAccount>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT account_id, token, base_url, user_id, project_id, sync_buf, created_at, updated_at FROM weixin_accounts ORDER BY updated_at DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ProductWeixinAccount {
                account_id: row.get(0)?,
                token: row.get(1)?,
                base_url: row.get(2)?,
                user_id: row.get(3)?,
                project_id: row.get(4)?,
                sync_buf: row.get(5)?,
                created_at: row.get(6)?,
                updated_at: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn weixin_account(
        &self,
        account_id: &str,
    ) -> Result<Option<ProductWeixinAccount>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let account = conn
            .query_row(
                "SELECT account_id, token, base_url, user_id, project_id, sync_buf, created_at, updated_at FROM weixin_accounts WHERE account_id = ?1",
                [account_id],
                |row| {
                    Ok(ProductWeixinAccount {
                        account_id: row.get(0)?,
                        token: row.get(1)?,
                        base_url: row.get(2)?,
                        user_id: row.get(3)?,
                        project_id: row.get(4)?,
                        sync_buf: row.get(5)?,
                        created_at: row.get(6)?,
                        updated_at: row.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(account)
    }

    pub fn upsert_weixin_account(
        &self,
        account: &ProductWeixinAccount,
    ) -> Result<(), ProductError> {
        let timestamp = now();
        let existing_created: Option<String> = self
            .conn
            .lock()
            .expect("product store lock")
            .query_row(
                "SELECT created_at FROM weixin_accounts WHERE account_id = ?1",
                [&account.account_id],
                |row| row.get(0),
            )
            .optional()?;
        let created_at = existing_created.unwrap_or_else(|| {
            if account.created_at.trim().is_empty() {
                timestamp.clone()
            } else {
                account.created_at.clone()
            }
        });
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO weixin_accounts(account_id, token, base_url, user_id, project_id, sync_buf, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(account_id) DO UPDATE SET token=excluded.token, base_url=excluded.base_url, user_id=excluded.user_id, project_id=excluded.project_id, sync_buf=excluded.sync_buf, updated_at=excluded.updated_at",
            params![
                account.account_id,
                account.token,
                account.base_url,
                account.user_id,
                account.project_id,
                account.sync_buf,
                created_at,
                timestamp
            ],
        )?;
        Ok(())
    }

    pub fn delete_weixin_account(&self, account_id: &str) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "DELETE FROM weixin_accounts WHERE account_id = ?1",
            [account_id],
        )?;
        Ok(())
    }

    pub fn update_weixin_sync_buf(
        &self,
        account_id: &str,
        sync_buf: &str,
    ) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE weixin_accounts SET sync_buf = ?2, updated_at = ?3 WHERE account_id = ?1",
            params![account_id, sync_buf, now()],
        )?;
        Ok(())
    }

    pub fn update_weixin_project(
        &self,
        account_id: &str,
        project_id: &str,
    ) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE weixin_accounts SET project_id = ?2, updated_at = ?3 WHERE account_id = ?1",
            params![account_id, project_id, now()],
        )?;
        Ok(())
    }

    pub fn list_weixin_bindings(&self) -> Result<Vec<ProductWeixinBinding>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, account_id, peer_user_id, session_id, context_token, meta_json, created_at, updated_at FROM weixin_bindings ORDER BY updated_at DESC",
        )?;
        let rows = statement.query_map([], |row| {
            let meta_json: String = row.get(5)?;
            Ok(ProductWeixinBinding {
                id: row.get(0)?,
                account_id: row.get(1)?,
                peer_user_id: row.get(2)?,
                session_id: row.get(3)?,
                context_token: row.get(4)?,
                meta: serde_json::from_str(&meta_json).unwrap_or_default(),
                created_at: row.get(6)?,
                updated_at: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn weixin_binding(
        &self,
        account_id: &str,
        peer_user_id: &str,
    ) -> Result<Option<ProductWeixinBinding>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let binding = conn
            .query_row(
                "SELECT id, account_id, peer_user_id, session_id, context_token, meta_json, created_at, updated_at FROM weixin_bindings WHERE account_id = ?1 AND peer_user_id = ?2",
                params![account_id, peer_user_id],
                |row| {
                    let meta_json: String = row.get(5)?;
                    Ok(ProductWeixinBinding {
                        id: row.get(0)?,
                        account_id: row.get(1)?,
                        peer_user_id: row.get(2)?,
                        session_id: row.get(3)?,
                        context_token: row.get(4)?,
                        meta: serde_json::from_str(&meta_json).unwrap_or_default(),
                        created_at: row.get(6)?,
                        updated_at: row.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(binding)
    }

    pub fn upsert_weixin_binding(
        &self,
        binding: &ProductWeixinBinding,
    ) -> Result<(), ProductError> {
        let timestamp = now();
        let existing = self.weixin_binding(&binding.account_id, &binding.peer_user_id)?;
        let id = existing
            .as_ref()
            .map(|value| value.id.clone())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| {
                if binding.id.trim().is_empty() {
                    new_id("wxbind")
                } else {
                    binding.id.clone()
                }
            });
        let created_at = existing
            .as_ref()
            .map(|value| value.created_at.clone())
            .unwrap_or_else(|| {
                if binding.created_at.trim().is_empty() {
                    timestamp.clone()
                } else {
                    binding.created_at.clone()
                }
            });
        let meta = if binding.meta.is_empty() {
            existing
                .as_ref()
                .map(|value| value.meta.clone())
                .unwrap_or_default()
        } else {
            binding.meta.clone()
        };
        let meta_json = serde_json::to_string(&meta)?;
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO weixin_bindings(id, account_id, peer_user_id, session_id, context_token, meta_json, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(account_id, peer_user_id) DO UPDATE SET session_id=excluded.session_id, context_token=excluded.context_token, meta_json=excluded.meta_json, updated_at=excluded.updated_at",
            params![
                id,
                binding.account_id,
                binding.peer_user_id,
                binding.session_id,
                binding.context_token,
                meta_json,
                created_at,
                timestamp
            ],
        )?;
        Ok(())
    }

    pub fn update_weixin_context_token(
        &self,
        account_id: &str,
        peer_user_id: &str,
        token: &str,
    ) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE weixin_bindings SET context_token = ?3, updated_at = ?4 WHERE account_id = ?1 AND peer_user_id = ?2",
            params![account_id, peer_user_id, token, now()],
        )?;
        Ok(())
    }

    pub fn count_weixin_bindings(&self) -> Result<usize, ProductError> {
        let count: i64 = self.conn.lock().expect("product store lock").query_row(
            "SELECT COUNT(*) FROM weixin_bindings",
            [],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn delete_weixin_bindings_by_account(&self, account_id: &str) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "DELETE FROM weixin_bindings WHERE account_id = ?1",
            [account_id],
        )?;
        Ok(())
    }

    pub fn channel_binding(
        &self,
        channel_type: &str,
        account_id: &str,
        peer_id: &str,
    ) -> Result<Option<ProductChannelBinding>, ProductError> {
        if channel_type == "weixin" {
            let Some(binding) = self.weixin_binding(account_id, peer_id)? else {
                return Ok(None);
            };
            let mut meta = binding.meta.clone();
            if !binding.context_token.is_empty() {
                meta.insert("context_token".into(), binding.context_token.clone());
            }
            return Ok(Some(ProductChannelBinding {
                channel_type: "weixin".into(),
                account_id: binding.account_id,
                peer_id: binding.peer_user_id,
                session_id: binding.session_id,
                meta,
                created_at: binding.created_at,
                updated_at: binding.updated_at,
            }));
        }
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT channel_type, account_id, peer_id, session_id, meta_json, created_at, updated_at FROM product_channel_bindings WHERE channel_type = ?1 AND account_id = ?2 AND peer_id = ?3",
        )?;
        let binding = statement
            .query_row(params![channel_type, account_id, peer_id], |row| {
                let meta_json: String = row.get(4)?;
                Ok(ProductChannelBinding {
                    channel_type: row.get(0)?,
                    account_id: row.get(1)?,
                    peer_id: row.get(2)?,
                    session_id: row.get(3)?,
                    meta: serde_json::from_str(&meta_json).unwrap_or_default(),
                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            })
            .optional()?;
        Ok(binding)
    }

    pub(crate) fn enqueue_channel_outbox(
        &self,
        target: &ChannelTarget,
        text: &str,
    ) -> Result<(), ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let timestamp = now();
        conn.execute(
            "INSERT INTO product_channel_outbox(id,channel_type,account_id,receive_id,receive_type,context_json,text,attempts,status,next_attempt_at,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,0,'pending',?8,?9,?10)",
            params![
                new_id("outbox"),
                target.channel_type,
                target.account_id,
                target.receive_id,
                target.receive_type,
                target.context.to_string(),
                text,
                timestamp,
                timestamp,
                timestamp
            ],
        )?;
        Ok(())
    }

    pub(crate) fn list_due_channel_outbox(
        &self,
        now: &str,
        limit: i64,
    ) -> Result<Vec<ProductOutboxEntry>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id,channel_type,account_id,receive_id,receive_type,context_json,text,attempts,status,next_attempt_at FROM product_channel_outbox WHERE status='pending' AND next_attempt_at<=?1 ORDER BY next_attempt_at LIMIT ?2",
        )?;
        let rows = statement.query_map(params![now, limit], |row| {
            Ok(ProductOutboxEntry {
                id: row.get(0)?,
                channel_type: row.get(1)?,
                account_id: row.get(2)?,
                receive_id: row.get(3)?,
                receive_type: row.get(4)?,
                context_json: row.get(5)?,
                text: row.get(6)?,
                attempts: row.get(7)?,
                status: row.get(8)?,
                next_attempt_at: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub(crate) fn update_channel_outbox(
        &self,
        id: &str,
        attempts: i64,
        status: &str,
        next_attempt_at: &str,
    ) -> Result<(), ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        conn.execute(
            "UPDATE product_channel_outbox SET attempts=?2, status=?3, next_attempt_at=?4, updated_at=?5 WHERE id=?1",
            params![id, attempts, status, next_attempt_at, now()],
        )?;
        Ok(())
    }

    pub fn list_channel_bindings(
        &self,
        channel_type: &str,
    ) -> Result<Vec<ProductChannelBinding>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT channel_type, account_id, peer_id, session_id, meta_json, created_at, updated_at FROM product_channel_bindings WHERE channel_type = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = statement.query_map(params![channel_type], |row| {
            let meta_json: String = row.get(4)?;
            Ok(ProductChannelBinding {
                channel_type: row.get(0)?,
                account_id: row.get(1)?,
                peer_id: row.get(2)?,
                session_id: row.get(3)?,
                meta: serde_json::from_str(&meta_json).unwrap_or_default(),
                created_at: row.get(5)?,
                updated_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn upsert_channel_binding(
        &self,
        binding: &ProductChannelBinding,
    ) -> Result<(), ProductError> {
        if binding.channel_type == "weixin" {
            let existing = self.weixin_binding(&binding.account_id, &binding.peer_id)?;
            let context_token = binding
                .meta
                .get("context_token")
                .cloned()
                .filter(|value| !value.is_empty())
                .or_else(|| existing.as_ref().map(|value| value.context_token.clone()))
                .unwrap_or_default();
            let session_id = if binding.session_id.is_empty() {
                existing
                    .as_ref()
                    .map(|value| value.session_id.clone())
                    .unwrap_or_default()
            } else {
                binding.session_id.clone()
            };
            let mut meta = existing
                .as_ref()
                .map(|value| value.meta.clone())
                .unwrap_or_default();
            meta.extend(binding.meta.clone());
            self.upsert_weixin_binding(&ProductWeixinBinding {
                id: existing.map(|value| value.id).unwrap_or_default(),
                account_id: binding.account_id.clone(),
                peer_user_id: binding.peer_id.clone(),
                session_id,
                context_token,
                meta,
                created_at: binding.created_at.clone(),
                updated_at: binding.updated_at.clone(),
            })?;
            return Ok(());
        }
        let timestamp = now();
        let created = if binding.created_at.trim().is_empty() {
            timestamp.clone()
        } else {
            binding.created_at.clone()
        };
        let meta_json = serde_json::to_string(&binding.meta)?;
        let conn = self.conn.lock().expect("product store lock");
        let existing_created: Option<String> = conn
            .query_row(
                "SELECT created_at FROM product_channel_bindings WHERE channel_type = ?1 AND account_id = ?2 AND peer_id = ?3",
                params![binding.channel_type, binding.account_id, binding.peer_id],
                |row| row.get(0),
            )
            .optional()?;
        let created_at = existing_created.unwrap_or(created);
        conn.execute(
            "INSERT INTO product_channel_bindings(channel_type, account_id, peer_id, session_id, meta_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(channel_type, account_id, peer_id) DO UPDATE SET session_id = excluded.session_id, meta_json = excluded.meta_json, updated_at = excluded.updated_at",
            params![binding.channel_type, binding.account_id, binding.peer_id, binding.session_id, meta_json, created_at, timestamp],
        )?;
        Ok(())
    }

    pub fn update_channel_binding_meta(
        &self,
        channel_type: &str,
        account_id: &str,
        peer_id: &str,
        meta: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), ProductError> {
        if channel_type == "weixin" {
            if let Some(existing) = self.weixin_binding(account_id, peer_id)? {
                let mut merged = existing.meta.clone();
                merged.extend(meta.clone());
                let context_token = meta
                    .get("context_token")
                    .cloned()
                    .unwrap_or(existing.context_token);
                self.upsert_weixin_binding(&ProductWeixinBinding {
                    id: existing.id,
                    account_id: account_id.to_string(),
                    peer_user_id: peer_id.to_string(),
                    session_id: existing.session_id,
                    context_token,
                    meta: merged,
                    created_at: existing.created_at,
                    updated_at: existing.updated_at,
                })?;
            }
            return Ok(());
        }
        let meta_json = serde_json::to_string(meta)?;
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_channel_bindings SET meta_json = ?4, updated_at = ?5 WHERE channel_type = ?1 AND account_id = ?2 AND peer_id = ?3",
            params![channel_type, account_id, peer_id, meta_json, now()],
        )?;
        Ok(())
    }

    pub fn delete_channel_bindings_by_account(
        &self,
        channel_type: &str,
        account_id: &str,
    ) -> Result<(), ProductError> {
        if channel_type == "weixin" {
            return self.delete_weixin_bindings_by_account(account_id);
        }
        self.conn.lock().expect("product store lock").execute(
            "DELETE FROM product_channel_bindings WHERE channel_type = ?1 AND account_id = ?2",
            params![channel_type, account_id],
        )?;
        Ok(())
    }

    pub fn create_approval(&self, approval: &ProductApproval) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO product_approvals(id, session_id, turn_id, agent_run_id, tool_name, description, status, created_at, decided_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
            params![approval.id, approval.session_id, approval.turn_id, approval.agent_run_id, approval.tool_name, approval.description, approval.status, approval.created_at],
        )?;
        Ok(())
    }
    pub fn approval_notifications(&self) -> tokio::sync::watch::Sender<u64> {
        self.approval_notifications.clone()
    }
    #[cfg(test)]
    pub fn set_approval_scope(&self, id: &str, scope: &str) {
        self.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE product_approvals SET scope=?2 WHERE id=?1 AND status='pending'",
                params![id, scope],
            )
            .unwrap();
    }
    pub fn approval_scope(&self, id: &str) -> String {
        self.conn
            .lock()
            .expect("product store lock")
            .query_row(
                "SELECT scope FROM product_approvals WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "once".to_string())
    }
    fn runtime_approvals(&self, id: Option<&str>) -> Result<Vec<ProductApproval>, ProductError> {
        let Some(runtime) = self.runtime.get() else {
            return Ok(vec![]);
        };
        let timestamp = |v: &Value| {
            v.as_u64()
                .and_then(|n| OffsetDateTime::from_unix_timestamp_nanos(n as i128 * 1_000_000).ok())
                .and_then(|t| t.format(&Rfc3339).ok())
        };
        Ok(runtime
            .waits("approval", id)
            .map_err(AgentError::from)?
            .into_iter()
            .map(|v| {
                let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
                let d = &v["decision"];
                ProductApproval {
                    id: text(&v["id"]),
                    agent_run_id: text(&v["runId"]),
                    session_id: text(&v["sessionId"]),
                    turn_id: text(&v["turnId"]),
                    tool_name: text(&v["payload"]["tool"]),
                    description: text(&v["payload"]["description"]),
                    created_at: timestamp(&v["created"]).unwrap_or_default(),
                    decided_at: timestamp(&v["decided"]),
                    status: if d.is_null() {
                        "pending"
                    } else if d["reason"].is_string() {
                        "expired"
                    } else if d["approved"] == true {
                        "approved"
                    } else {
                        "rejected"
                    }
                    .into(),
                }
            })
            .collect())
    }
    pub fn approval(&self, id: &str) -> Result<ProductApproval, ProductError> {
        if let Some(item) = self.runtime_approvals(Some(id))?.pop() {
            return Ok(item);
        }
        let conn = self.conn.lock().expect("product store lock");
        conn.query_row(
            "SELECT id, session_id, turn_id, agent_run_id, tool_name, description, status, created_at, decided_at FROM product_approvals WHERE id = ?1",
            [id],
            |row| Ok(ProductApproval {
                id: row.get(0)?, session_id: row.get(1)?, turn_id: row.get(2)?, agent_run_id: row.get(3)?, tool_name: row.get(4)?,
                description: row.get(5)?, status: row.get(6)?, created_at: row.get(7)?, decided_at: row.get(8)?,
            }),
        )
        .optional()?
        .ok_or_else(|| ProductError::NotFound(format!("approval {id}")))
    }
    pub fn update_approval_status(&self, id: &str, status: &str) -> Result<(), ProductError> {
        self.decide_once(id, status, None).map(|_| ())
    }
    pub fn decide_once(
        &self,
        id: &str,
        status: &str,
        scope: Option<&str>,
    ) -> Result<bool, ProductError> {
        let changed=self.conn.lock().expect("product store lock").execute("UPDATE product_approvals SET status=?2,decided_at=?3,scope=COALESCE(?4,scope) WHERE id=?1 AND status='pending'", params![id,status,now(),scope])?;
        if changed == 0 {
            return Ok(false);
        }
        let next = self.approval_notifications.borrow().wrapping_add(1);
        self.approval_notifications.send_replace(next);
        Ok(true)
    }
    pub fn pending_approvals(&self) -> Result<Vec<ProductApproval>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, session_id, turn_id, agent_run_id, tool_name, description, status, created_at, decided_at FROM product_approvals WHERE status = 'pending' ORDER BY created_at",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ProductApproval {
                id: row.get(0)?,
                session_id: row.get(1)?,
                turn_id: row.get(2)?,
                agent_run_id: row.get(3)?,
                tool_name: row.get(4)?,
                description: row.get(5)?,
                status: row.get(6)?,
                created_at: row.get(7)?,
                decided_at: row.get(8)?,
            })
        })?;
        let mut items = rows.collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(conn);
        items.extend(self.runtime_approvals(None)?);
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        Ok(items)
    }
    pub fn update_session(&self, session: &ProductSession) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_sessions SET title = ?2, project_id = ?3, agent_id = ?4, model_id = ?5, plan_mode = ?6, updated_at = ?7 WHERE id = ?1",
            params![session.id, session.title, session.project_id, session.agent_id, session.model_id, session.plan_mode, session.updated_at],
        )?;
        Ok(())
    }
    pub fn list_project_sessions(
        &self,
        project_id: &str,
    ) -> Result<Vec<ProductSession>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, title, project_id, agent_id, model_id, plan_mode, content, status, created_at, updated_at FROM product_sessions WHERE project_id = ?1 ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map([project_id], session_from_row)?;
        let rows = rows.collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(conn);
        self.project_session_lifecycle(rows)
    }
    pub fn delete_session_cascade(&self, id: &str) -> Result<(), ProductError> {
        let mut conn = self.conn.lock().expect("product store lock");
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM product_file_changes WHERE session_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM product_approvals WHERE session_id = ?1", [id])?;
        tx.execute(
            "DELETE FROM product_pending_messages WHERE session_id = ?1",
            [id],
        )?;
        tx.execute(
            "DELETE FROM product_channel_bindings WHERE session_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM weixin_bindings WHERE session_id = ?1", [id])?;
        tx.execute("DELETE FROM product_turns WHERE session_id = ?1", [id])?;
        let deleted = tx.execute("DELETE FROM product_sessions WHERE id = ?1", [id])?;
        tx.commit()?;
        if deleted == 0 {
            return Err(ProductError::NotFound(format!("session {id}")));
        }
        Ok(())
    }
    pub fn create_session(&self, session: &ProductSession) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO product_sessions(id, title, project_id, agent_id, model_id, plan_mode, content, status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![session.id, session.title, session.project_id, session.agent_id, session.model_id, session.plan_mode, session.content, session.status, session.created_at, session.updated_at],
        )?;
        Ok(())
    }
    pub fn session(&self, id: &str) -> Result<ProductSession, ProductError> {
        let mut session = self.session_record(id)?;
        if let Some(runtime) = self.runtime.get() {
            let state = runtime.session_lifecycle(id)?;
            if state.deleting_or_deleted {
                return Err(ProductError::NotFound(format!("session {id}")));
            }
            session.archived_at = state.archived_at;
        }
        Ok(session)
    }
    fn session_record(&self, id: &str) -> Result<ProductSession, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        conn.query_row(
            "SELECT id, title, project_id, agent_id, model_id, plan_mode, content, status, created_at, updated_at FROM product_sessions WHERE id = ?1",
            [id],
            session_from_row,
        )
        .optional()?
        .ok_or_else(|| ProductError::NotFound(format!("session {id}")))
    }
    pub fn list_sessions(&self) -> Result<Vec<ProductSession>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, title, project_id, agent_id, model_id, plan_mode, content, status, created_at, updated_at FROM product_sessions ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map([], session_from_row)?;
        let rows = rows.collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(conn);
        self.project_session_lifecycle(rows)
    }
    fn project_session_lifecycle(
        &self,
        mut sessions: Vec<ProductSession>,
    ) -> Result<Vec<ProductSession>, ProductError> {
        if let Some(runtime) = self.runtime.get() {
            let ids = sessions
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>();
            let states = runtime.session_lifecycles(&ids)?;
            sessions.retain_mut(|session| {
                if let Some(state) = states.get(&session.id) {
                    session.archived_at = state.archived_at.clone();
                    !state.deleting_or_deleted
                } else {
                    true
                }
            });
        }
        Ok(sessions)
    }
    pub fn update_session_title(&self, id: &str, title: &str) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, title, now()],
        )?;
        Ok(())
    }
    pub fn update_session_status(&self, id: &str, status: &str) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_sessions SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, status, now()],
        )?;
        Ok(())
    }
    pub fn create_turn(&self, turn: &ProductTurn) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO product_turns(id, session_id, project_id, agent_id, goal, status, nested, agent_run_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![turn.id, turn.session_id, turn.project_id, turn.agent_id, turn.goal, turn.status, turn.nested, turn.agent_run_id, now()],
        )?;
        Ok(())
    }
    pub fn active_turn(&self, session_id: &str) -> Result<Option<ProductTurn>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        Ok(conn.query_row(
            "SELECT id, session_id, project_id, agent_id, goal, status, nested, agent_run_id FROM product_turns WHERE session_id = ?1 AND status = 'running' AND nested = 0 ORDER BY created_at DESC LIMIT 1",
            [session_id],
            turn_from_row,
        ).optional()?)
    }
    pub fn turn(&self, id: &str) -> Result<ProductTurn, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        conn.query_row(
            "SELECT id, session_id, project_id, agent_id, goal, status, nested, agent_run_id FROM product_turns WHERE id = ?1",
            [id],
            turn_from_row,
        )
        .optional()?
        .ok_or_else(|| ProductError::NotFound(format!("turn {id}")))
    }
    pub fn running_turns(&self) -> Result<Vec<ProductTurn>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, session_id, project_id, agent_id, goal, status, nested, agent_run_id FROM product_turns WHERE status = 'running' ORDER BY id",
        )?;
        let rows = statement.query_map([], turn_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
    pub fn update_turn_status(&self, id: &str, status: &str) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_turns SET status = ?2 WHERE id = ?1",
            params![id, status],
        )?;
        Ok(())
    }
    pub fn turn_by_run(&self, run_id: &str) -> Result<ProductTurn, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        conn.query_row(
            "SELECT id, session_id, project_id, agent_id, goal, status, nested, agent_run_id FROM product_turns WHERE agent_run_id = ?1",
            [run_id],
            turn_from_row,
        )
        .optional()?
        .ok_or_else(|| ProductError::NotFound(format!("turn for run {run_id}")))
    }
    pub fn list_turns(&self, session_id: &str) -> Result<Vec<ProductTurn>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, session_id, project_id, agent_id, goal, status, nested, agent_run_id FROM product_turns WHERE session_id = ?1 ORDER BY created_at, id",
        )?;
        let rows = statement.query_map([session_id], turn_from_row)?;
        let mut turns = rows.collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(conn);
        if let Some(runtime) = self.runtime.get() {
            for turn in turns.iter_mut().filter(|t| t.status == "running") {
                if let Ok(r) = runtime.get(&turn.agent_run_id) {
                    if matches!(r.status.as_str(), "pausing" | "paused") {
                        turn.status = r.status
                    }
                }
            }
        }
        Ok(turns)
    }
    pub fn update_turn_result(&self, run_id: &str, result: &RunResult) -> Result<(), ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        conn.execute(
            "UPDATE product_turns SET status = ?2 WHERE agent_run_id = ?1",
            params![run_id, result.status],
        )?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct ProductManager {
    pub(crate) store: Arc<ProductStore>,
    pub(crate) agent: EmbeddedAgent,
    pub(crate) tool_grants: Vec<String>,
    pub(crate) pending_drain: Arc<tokio::sync::Mutex<()>>,
    // Serialize short local snapshot/projection writes with filesystem cleanup.
    pub(crate) lifecycle_io: Arc<Mutex<()>>,
    projects: Option<crate::project::ProjectManager>,
    agents: Option<crate::agents::AgentManager>,
    knowledge: Option<crate::knowledge::KnowledgeManager>,
    compaction: Arc<std::sync::RwLock<Option<SessionCompactionConfig>>>,
    mcp: Option<crate::mcp::McpManager>,
    ai_review: Option<crate::ai_review::AIReviewManager>,
    plugin_hooks: Vec<crate::hooks::ResolvedHook>,
    config_manager: Option<crate::product_config::ConfigManager>,
    channel_resolved_prompts: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}
impl ProductManager {
    pub fn new(store: Arc<ProductStore>, agent: EmbeddedAgent) -> Self {
        let _ = store.runtime.set(agent.runtime_store());
        agent.set_tool_result_observer(Arc::new(
            crate::file_changes::ProductToolResultObserver::new(store.clone()),
        ));
        Self {
            store,
            agent,
            tool_grants: vec![],
            pending_drain: Arc::new(tokio::sync::Mutex::new(())),
            lifecycle_io: Arc::new(Mutex::new(())),
            projects: None,
            agents: None,
            knowledge: None,
            compaction: Arc::new(std::sync::RwLock::new(None)),
            mcp: None,
            ai_review: None,
            plugin_hooks: Vec::new(),
            config_manager: None,
            channel_resolved_prompts: Arc::new(std::sync::Mutex::new(
                std::collections::HashSet::new(),
            )),
        }
    }
    pub fn agent(&self) -> &EmbeddedAgent {
        &self.agent
    }

    pub fn with_projects(mut self, projects: crate::project::ProjectManager) -> Self {
        self.projects = Some(projects);
        self
    }
    pub fn with_agents(mut self, agents: crate::agents::AgentManager) -> Self {
        self.agents = Some(agents);
        self
    }
    pub fn with_knowledge(mut self, knowledge: crate::knowledge::KnowledgeManager) -> Self {
        self.knowledge = Some(knowledge);
        self
    }
    pub fn with_compaction(self, config: SessionCompactionConfig) -> Self {
        self.set_compaction_config(config);
        self
    }
    pub fn set_compaction_config(&self, config: SessionCompactionConfig) {
        let store = self.store.clone();
        self.agent
            .configure_compaction(config.clone(), move |checkpoint| {
                crate::file_changes::update_checkpoint(&store, checkpoint)
                    .map_err(|e| AgentError::Provider(e.to_string()))
            });
        *self.compaction.write().expect("compaction config lock") = Some(config);
    }
    pub fn compaction_config(&self) -> Option<SessionCompactionConfig> {
        self.compaction
            .read()
            .expect("compaction config lock")
            .clone()
    }
    pub fn with_mcp(mut self, mcp: crate::mcp::McpManager) -> Self {
        self.mcp = Some(mcp);
        self
    }
    pub fn with_ai_review(mut self, manager: crate::ai_review::AIReviewManager) -> Self {
        self.ai_review = Some(manager);
        self
    }
    pub fn with_plugin_hooks(mut self, hooks: Vec<crate::hooks::ResolvedHook>) -> Self {
        self.plugin_hooks = hooks;
        self
    }
    pub fn with_config_manager(mut self, manager: crate::product_config::ConfigManager) -> Self {
        self.config_manager = Some(manager);
        self
    }
    pub(crate) fn mark_channel_prompt_resolved(&self, key: &str) {
        if let Ok(mut set) = self.channel_resolved_prompts.lock() {
            set.insert(key.to_string());
        }
    }
    pub(crate) fn channel_prompt_resolved(&self, key: &str) -> bool {
        self.channel_resolved_prompts
            .lock()
            .map(|set| set.contains(key))
            .unwrap_or(false)
    }
    pub fn with_tool_grants(mut self, grants: Vec<String>) -> Self {
        self.tool_grants = grants;
        self
    }
    pub fn store(&self) -> &Arc<ProductStore> {
        &self.store
    }
    pub async fn create_session(
        &self,
        mut request: CreateSessionRequest,
    ) -> Result<ProductSession, ProductError> {
        request.attachments = crate::attachments::normalize_user_attachments(&request.attachments)
            .map_err(ProductError::Invalid)?;
        if request.content.trim().is_empty() && request.attachments.is_empty() {
            return Err(ProductError::Invalid(
                "content or attachments required".into(),
            ));
        }
        if request.agent_id.is_empty() {
            return Err(ProductError::Invalid("agentId required".into()));
        }
        let content = if request.content.trim().is_empty() {
            "[Image attachment]".into()
        } else {
            request.content.clone()
        };
        let timestamp = now();
        let session = ProductSession {
            id: new_id("session"),
            title: request.title.trim().into(),
            project_id: request.project_id,
            agent_id: request.agent_id,
            model_id: request.model_id,
            plan_mode: request.plan_mode,
            content,
            status: "active".into(),
            archived_at: None,
            created_at: timestamp.clone(),
            updated_at: timestamp,
        };
        self.store.create_session(&session)?;
        let goal = session.content.clone();
        let attachments = request.attachments.clone();
        if let Err(error) = self
            .start_turn(
                &session.id,
                SendMessageRequest {
                    user_input: goal,
                    attachments,
                    snapshot_paths: request.snapshot_paths.clone(),
                    ..Default::default()
                },
            )
            .await
        {
            tracing::warn!(%error, session_id = %session.id, "initial turn start failed");
        }
        if !request.skip_auto_title && session.title.is_empty() {
            self.spawn_title(session.id.clone());
        }
        Ok(session)
    }
    pub fn get_session(&self, id: &str) -> Result<ProductSession, ProductError> {
        self.store.session(id)
    }
    pub fn update_session(
        &self,
        id: &str,
        request: UpdateSessionRequest,
    ) -> Result<ProductSession, ProductError> {
        let _lifecycle = self.lifecycle_io.lock().expect("session lifecycle lock");
        let mut session = self.store.session(id)?;
        if let Some(title) = request.title {
            session.title = title;
        }
        if let Some(project_id) = request.project_id {
            session.project_id = project_id;
        }
        let archive = request
            .archived
            .or_else(|| match request.status.as_deref() {
                Some("archived") => Some(true),
                Some("active") if session.archived_at.is_some() => Some(false),
                _ => None,
            });
        if let Some(model_id) = request.model_id {
            session.model_id = model_id;
        }
        if let Some(agent_id) = request.agent_id {
            session.agent_id = agent_id;
        }
        if let Some(plan_mode) = request.plan_mode {
            session.plan_mode = plan_mode;
        }
        session.updated_at = now();
        self.store.update_session(&session)?;
        if let Some(status) = request.status.as_deref().filter(|_| archive.is_none()) {
            self.store.update_session_status(id, status)?;
        }
        if let Some(archived) = archive {
            self.agent
                .runtime_store()
                .set_session_archived(id, archived.then_some(session.updated_at.as_str()))?;
            if !archived {
                if self.store.active_turn(id)?.is_none() {
                    self.store.demote_steering(id)?;
                }
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let this = self.clone();
                    let id = id.to_owned();
                    handle.spawn(async move {
                        this.drain_pending_queue(&id).await;
                    });
                }
            }
        }
        self.store.session(id)
    }

    pub(crate) fn require_open_session(&self, id: &str) -> Result<ProductSession, ProductError> {
        let session = self.store.session(id)?;
        if session.archived_at.is_some() {
            return Err(ProductError::Conflict(format!("session {id} is archived")));
        }
        Ok(session)
    }

    pub fn delete_session(&self, id: &str) -> Result<(), ProductError> {
        let _lifecycle = self.lifecycle_io.lock().expect("session lifecycle lock");
        let runtime = self.agent.runtime_store();
        if !runtime.session_lifecycle(id)?.deleting_or_deleted {
            self.store.session_record(id)?;
            runtime.begin_session_deletion(id)?;
        }
        if runtime
            .pending_session_deletions()?
            .iter()
            .any(|session| session == id)
        {
            self.purge_session(id)?;
        }
        Ok(())
    }

    fn purge_session(&self, id: &str) -> Result<(), ProductError> {
        let runtime = self.agent.runtime_store();
        runtime.purge_deleting_session(id)?;
        match self.store.delete_session_cascade(id) {
            Ok(()) | Err(ProductError::NotFound(_)) => (),
            Err(error) => return Err(error),
        }
        if let Some(review) = &self.ai_review {
            review.delete_session_snapshots(id)?;
        }
        runtime.collect_unreferenced()?;
        runtime.complete_session_deletion(id)?;
        Ok(())
    }

    pub fn recover_session_deletions(&self) -> Result<(), ProductError> {
        let _lifecycle = self.lifecycle_io.lock().expect("session lifecycle lock");
        for id in self.agent.runtime_store().pending_session_deletions()? {
            if let Err(error) = self.purge_session(&id) {
                tracing::warn!(%error, session_id=%id, "session cleanup will be retried");
            }
        }
        Ok(())
    }

    pub fn migrate_archived_sessions(&self) -> Result<(), ProductError> {
        let runtime = self.agent.runtime_store();
        for session in self.store.list_sessions()? {
            if session.status == "archived" {
                runtime.set_session_archived(&session.id, Some(&session.updated_at))?;
                let status = self
                    .store
                    .list_turns(&session.id)?
                    .into_iter()
                    .rev()
                    .find(|turn| !turn.nested)
                    .map_or_else(|| "active".into(), |turn| turn.status);
                self.store.update_session_status(&session.id, &status)?;
            }
        }
        Ok(())
    }

    pub fn list_sessions(&self) -> Result<Vec<ProductSession>, ProductError> {
        self.store.list_sessions()
    }
    pub async fn send_message(
        &self,
        session_id: &str,
        mut request: SendMessageRequest,
    ) -> Result<String, ProductError> {
        if request.model_id.trim().is_empty() {
            self.store
                .session(session_id)
                .map_err(|_| ProductError::NotFound("record not found".into()))?;
        }
        request.attachments = crate::attachments::normalize_user_attachments(&request.attachments)
            .map_err(ProductError::Invalid)?;
        if request.user_input.trim().is_empty() && request.attachments.is_empty() {
            return Err(ProductError::Invalid(
                "userInput or attachments required".into(),
            ));
        }
        self.start_turn(session_id, request).await
    }
    pub fn cancel_turn(&self, session_id: &str, turn_id: &str) -> Result<(), ProductError> {
        let turn = self.store.turn(turn_id)?;
        if turn.session_id != session_id {
            return Err(ProductError::NotFound(format!("turn {turn_id}")));
        }
        let _ = self.agent.cancel(&turn.agent_run_id)?;
        if let Some(result) = self.agent.result(&turn.agent_run_id)? {
            self.store.update_turn_result(&turn.agent_run_id, &result)?;
        }
        Ok(())
    }
    pub async fn retry_turn(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<String, ProductError> {
        let latest = self
            .store
            .list_turns(session_id)?
            .into_iter()
            .rev()
            .find(|t| !t.nested)
            .filter(|t| t.id == turn_id && matches!(t.status.as_str(), "failed" | "cancelled"))
            .ok_or_else(|| {
                ProductError::Conflict(
                    "retry requires the latest failed or cancelled root turn".into(),
                )
            })?;
        let original = self.agent.get(&latest.agent_run_id)?;
        self.start_turn(
            session_id,
            SendMessageRequest {
                user_input: original.request.goal,
                attachments: original.request.attachments,
                agent_id: original.request.agent_id,
                ..Default::default()
            },
        )
        .await
    }

    pub async fn resume_turn(&self, session_id: &str, turn_id: &str) -> Result<(), ProductError> {
        let turn = self.store.turn(turn_id)?;
        if turn.session_id != session_id {
            return Err(ProductError::NotFound(format!("turn {turn_id}")));
        }
        if turn.nested {
            return Err(ProductError::Invalid(
                "nested turns cannot be resumed independently".into(),
            ));
        }
        self.agent.resume(&turn.agent_run_id).await?;
        Ok(())
    }
    pub fn fork_session(
        &self,
        session: &str,
        turn: &str,
        command: &str,
        cursor: Option<u64>,
    ) -> Result<ProductSession, ProductError> {
        let anchor = self.store.turn(turn)?;
        if anchor.session_id != session || anchor.nested {
            return Err(ProductError::NotFound(format!("turn {turn}")));
        }
        if command.trim().is_empty() || command.len() > 256 {
            return Err(ProductError::Invalid(
                "commandId required (max 256 bytes)".into(),
            ));
        }
        let runtime = self.agent.runtime_store();
        let target = runtime
            .fork_session(session, &anchor.agent_run_id, command, cursor, new_id)
            .map_err(|e| match e {
                agent_store::StoreError::InvalidJournalEntry(_) => {
                    ProductError::Invalid(e.to_string())
                }
                agent_store::StoreError::CommandConflict(_) => {
                    ProductError::Conflict(e.to_string())
                }
                other => ProductError::Runtime(other),
            })?;
        let runs = runtime.session_runs(&target)?;
        if let Some(anchor) = runs
            .last()
            .filter(|_| matches!(self.store.session(&target), Err(ProductError::NotFound(_))))
        {
            let timestamp = now();
            self.store.create_session(&ProductSession {
                id: target.clone(),
                agent_id: anchor.request.agent_id.clone(),
                model_id: anchor.request.model.model_ref(),
                project_id: anchor.request.project_id.clone(),
                plan_mode: anchor.request.plan_mode,
                content: anchor.request.goal.clone(),
                status: anchor.status.clone(),
                created_at: timestamp.clone(),
                updated_at: timestamp,
                ..Default::default()
            })?;
        }
        for run in runs {
            self.ensure_projection(&run)?;
        }

        self.store.session(&target)
    }

    fn ensure_projection(&self, run: &agent_core::RunRecord) -> Result<(), ProductError> {
        let runtime = self.agent.runtime_store();
        let r = &run.request;
        if runtime
            .session_lifecycle(&r.external_session_id)?
            .deleting_or_deleted
        {
            return Ok(());
        }
        let status = run
            .result
            .as_ref()
            .map(|v| v.status.as_str())
            .unwrap_or("running");
        if matches!(
            self.store.session(&r.external_session_id),
            Err(ProductError::NotFound(_))
        ) {
            let timestamp = now();
            self.store.create_session(&ProductSession {
                id: r.external_session_id.clone(),
                agent_id: r.agent_id.clone(),
                model_id: r.model.model_ref(),
                project_id: r.project_id.clone(),
                content: r.goal.clone(),
                plan_mode: r.plan_mode,
                status: status.into(),
                created_at: timestamp.clone(),
                updated_at: timestamp,
                ..Default::default()
            })?;
        }
        if matches!(
            self.store.turn(&r.external_turn_id),
            Err(ProductError::NotFound(_))
        ) {
            self.store.create_turn(&ProductTurn {
                id: r.external_turn_id.clone(),
                session_id: r.external_session_id.clone(),
                project_id: r.project_id.clone(),
                status: status.into(),
                agent_id: r.agent_id.clone(),
                goal: r.goal.clone(),
                nested: r.agent_mode == "subagent",
                agent_run_id: run.id.clone(),
            })?;
        }
        if self.store.turn(&r.external_turn_id)?.agent_run_id != run.id {
            return Err(ProductError::Conflict("run projection collision".into()));
        }
        runtime.ack_projection(&run.id)?;

        Ok(())
    }

    pub fn recover_running(&self) -> Result<usize, ProductError> {
        self.recover_session_deletions()?;
        self.migrate_archived_sessions()?;

        // Admission and the Work projection are in different databases. The
        // runtime receipt owns the turn id, so this replay is idempotent.
        let runtime = self.agent.runtime_store();
        let known = {
            let conn = self.store.conn.lock().expect("product store lock");
            let mut stmt=conn.prepare("SELECT t.agent_run_id FROM product_turns t JOIN product_sessions s ON s.id=t.session_id")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<std::collections::HashSet<_>, _>>()?
        };
        let mut missing = runtime.unprojected()?;
        for id in runtime.projected_ids()? {
            if !known.contains(&id) {
                missing.push(runtime.get(&id)?)
            }
        }
        missing.sort_by_key(|r| r.created_at);
        for run in missing {
            self.ensure_projection(&run)?;
        }
        let turns = self.store.running_turns()?;
        for turn in &turns {
            self.spawn_projection(turn.id.clone(), turn.agent_run_id.clone());
        }
        for session in self.store.list_sessions()? {
            if session.archived_at.is_none() && self.store.active_turn(&session.id)?.is_none() {
                self.store.demote_steering(&session.id)?;
                if !self.store.list_pending(&session.id)?.is_empty() {
                    let this = self.clone();
                    tokio::spawn(async move {
                        this.drain_pending_queue(&session.id).await;
                    });
                }
            }
        }
        Ok(turns.len())
    }
    fn spawn_title(&self, session_id: String) {
        let this = self.clone();
        tokio::spawn(async move {
            let Ok(session) = this.store.session(&session_id) else {
                return;
            };
            let Some(parsed) = crate::composer_model::parse_composer_model_id(&session.model_id)
            else {
                return;
            };
            match this
                .agent
                .generate_title(
                    &parsed.provider_config_id,
                    &parsed.model_id,
                    &session.content,
                    "default",
                )
                .await
            {
                Ok(title) if !title.is_empty() => {
                    if let Err(error) = this.store.update_session_title(&session_id, &title) {
                        tracing::warn!(%error, %session_id, "session title update failed");
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, %session_id, "session title generation failed")
                }
            }
        });
    }
    pub fn start_compaction_scheduler(&self) {
        let manager = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(error) = manager.recover_session_deletions() {
                    tracing::warn!(%error, "cannot scan pending session deletions");
                }
                match manager.agent.runtime_store().due_compactions() {
                    Ok(sessions) => {
                        for id in sessions {
                            manager.schedule_compaction(&id).await;
                        }
                    }
                    Err(error) => tracing::warn!(%error,"cannot scan pending compactions"),
                }
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            }
        });
    }

    async fn schedule_compaction(&self, session: &str) {
        if let Err(error) = self.run_compaction_job(session).await {
            tracing::warn!(%error,session_id=%session,"session compaction deferred");
        }
    }

    async fn run_compaction_job(&self, session: &str) -> Result<(), ProductError> {
        let store = self.agent.runtime_store();
        let Some(job) = store.claim_compaction(session)? else {
            return Ok(());
        };
        let Some(config) = self.compaction_config().filter(|v| v.enabled) else {
            store.finish_compaction(&job, false)?;
            return Ok(());
        };
        let result = job
            .scope(async {
                let turn = self.store.turn_by_run(&job.run_id)?;
                if turn.status == "running" {
                    return Err(ProductError::Conflict(
                        "waiting for terminal projection".into(),
                    ));
                }
                tokio::time::timeout(
                    std::time::Duration::from_secs(150),
                    self.agent.compact_after_turn(session, &job.run_id, &config),
                )
                .await
                .map_err(|_| ProductError::Conflict("compaction timeout".into()))?
                .map_err(ProductError::from)
            })
            .await;
        store.finish_compaction(&job, result.is_err())?;
        result.map(|_| ())
    }

    pub(crate) async fn start_turn(
        &self,
        session_id: &str,
        request: SendMessageRequest,
    ) -> Result<String, ProductError> {
        self.start_queued_turn(session_id, None, request).await
    }
    pub(crate) async fn start_queued_turn(
        &self,
        session_id: &str,
        inbox_id: Option<String>,
        request: SendMessageRequest,
    ) -> Result<String, ProductError> {
        let session = self.require_open_session(session_id)?;
        if self.store.active_turn(session_id)?.is_some() {
            return Err(ProductError::TurnRunning(session_id.into()));
        }
        let plan_mode = session.plan_mode;
        let model_id = if request.model_id.is_empty() {
            session.model_id
        } else {
            request.model_id
        };
        let parsed = crate::composer_model::parse_composer_model_id(&model_id)
            .ok_or_else(|| ProductError::Invalid("modelId must use provider/model form".into()))?;
        let provider_id = parsed.provider_config_id;
        let model = parsed.model_id;
        let generation =
            crate::composer_model::generation_for_composer_effort(parsed.effort.as_deref());
        let workspace = self
            .projects
            .as_ref()
            .and_then(|projects| projects.workspace_context(&session.project_id));
        let mut context = workspace
            .as_ref()
            .map(|workspace| format_turn_context(workspace, &model_id));
        if let Some(projects) = self.projects.as_ref() {
            if let Some(mentions) =
                workspace_mention_context(projects, &session.project_id, &request.user_input)
            {
                context = Some(match context {
                    Some(mut existing) => {
                        existing.push_str("\n\n");
                        existing.push_str(&mentions);
                        existing
                    }
                    None => mentions,
                });
            }
        }
        let goal = if request.user_input.trim().is_empty() {
            "[Image attachment]".into()
        } else {
            request.user_input
        };
        let turn = ProductTurn {
            id: new_id("turn"),
            session_id: session.id,
            project_id: session.project_id,
            status: "running".into(),
            agent_id: if request.agent_id.is_empty() {
                session.agent_id
            } else {
                request.agent_id
            },
            goal: goal.clone(),
            nested: false,
            agent_run_id: String::new(),
        };
        let definition = self
            .agents
            .as_ref()
            .map(|agents| agents.get(&turn.agent_id))
            .transpose()?;
        if let Some(knowledge) = self.knowledge.as_ref() {
            let knowledge_ids = definition
                .as_ref()
                .map(|agent| agent.knowledge_ids.clone().unwrap_or_default())
                .unwrap_or_default();
            let top_k = self
                .config_manager
                .as_ref()
                .and_then(|manager| manager.runtime_config().ok())
                .and_then(|runtime| {
                    runtime
                        .pointer("/knowledge/searchTopK")
                        .and_then(serde_json::Value::as_u64)
                })
                .unwrap_or(3) as usize;
            let hits = knowledge.search(&knowledge_ids, &goal, top_k);
            if !hits.is_empty() {
                let injected = hits.join("\n");
                context = Some(match context {
                    Some(mut existing) => {
                        existing.push_str("\n\n");
                        existing.push_str(&injected);
                        existing
                    }
                    None => injected,
                });
            }
        }
        let work_dir_string = workspace
            .as_ref()
            .map(|workspace| workspace.root.to_string_lossy().into_owned())
            .unwrap_or_default();
        let hook_text = crate::hooks::context_text(
            &self.plugin_hooks,
            crate::hooks::EVENT_USER_PROMPT_SUBMIT,
            &turn.agent_id,
            &turn.session_id,
            &turn.project_id,
            &work_dir_string,
            &goal,
        )
        .await;
        if !hook_text.trim().is_empty() {
            context = Some(match context {
                Some(mut existing) => {
                    existing.push_str("\n\n");
                    existing.push_str(&hook_text);
                    existing
                }
                None => hook_text,
            });
        }
        let (mcp_mode, mcp_servers) = definition
            .as_ref()
            .map(|definition| (definition.mode.clone(), definition.mcp_servers.clone()))
            .unwrap_or_default();
        let mcp_grants = self
            .mcp
            .as_ref()
            .map(|mcp| mcp.granted_tool_ids(&mcp_mode, &mcp_servers))
            .unwrap_or_default();
        let (agent_mode, system_prompt, skill_grants, max_steps, mut tool_grants) =
            match (&self.agents, definition) {
                (Some(agents), Some(definition)) => (
                    definition.mode.clone(),
                    agents.system_prompt(&definition)?,
                    definition.skill_ids.clone().unwrap_or_default(),
                    definition.steps.max(0) as usize,
                    agents.tool_grants(&definition, &self.tool_grants),
                ),
                _ => {
                    let office_tools = crate::office::office_tool_ids();
                    (
                        String::new(),
                        String::new(),
                        vec![],
                        0,
                        self.tool_grants
                            .iter()
                            .filter(|tool| !office_tools.iter().any(|office| office == *tool))
                            .cloned()
                            .collect(),
                    )
                }
            };
        for tool_id in mcp_grants {
            if !tool_grants.contains(&tool_id) {
                tool_grants.push(tool_id);
            }
        }
        let turn_path = vec![agent_core::TurnPathEntry {
            turn_id: turn.id.clone(),
            agent_id: turn.agent_id.clone(),
        }];
        let checkpoint = self.agent.checkpoint_for_session(&turn.session_id)?;
        {
            let _lifecycle = self.lifecycle_io.lock().expect("session lifecycle lock");
            self.require_open_session(session_id)?;
            if let Some(review) = &self.ai_review {
                let mut paths = crate::ai_review::paths_from_office_edit(&goal);
                for path in &request.snapshot_paths {
                    let trimmed = path.trim();
                    if !trimmed.is_empty() && !paths.iter().any(|item| item == trimmed) {
                        paths.push(trimmed.to_string());
                    }
                }
                if !paths.is_empty() {
                    let _ =
                        review.snapshot_paths(&turn.project_id, &turn.session_id, &turn.id, &paths);
                }
            }
        }
        let accepted = self
            .agent
            .submit_product(
                SubmitRun {
                    command_id: inbox_id.clone().unwrap_or_else(|| turn.id.clone()),
                    external_session_id: turn.session_id.clone(),
                    external_turn_id: turn.id.clone(),
                    agent_id: turn.agent_id.clone(),
                    agent_mode,
                    model: agent_core::ModelSelection {
                        provider_config_id: provider_id,
                        model_id: model,
                        scope: String::new(),
                    },
                    generation,
                    project_id: turn.project_id.clone(),
                    context: context.unwrap_or_default(),
                    tool_grants,
                    turn_path,
                    system_prompt,
                    runtime_environment: crate::runtime_config::runtime_environment_prompt(
                        self.config_manager.as_ref(),
                    ),
                    checkpoint: checkpoint
                        .as_ref()
                        .map(|value| value.summary.clone())
                        .unwrap_or_default(),
                    checkpoint_todos: checkpoint
                        .as_ref()
                        .map(|value| value.todos.clone())
                        .unwrap_or_default(),
                    checkpoint_file_changes: checkpoint
                        .as_ref()
                        .map(|value| value.file_changes.clone())
                        .unwrap_or_default(),
                    skill_grants,
                    max_steps,
                    plan_mode,
                    goal,
                    attachments: request.attachments,
                    ..Default::default()
                },
                inbox_id.as_deref(),
            )
            .await
            .map_err(|error| match error {
                AgentError::Store(error) => ProductError::from(error),
                other => ProductError::from(other),
            })?;
        let _lifecycle = self.lifecycle_io.lock().expect("session lifecycle lock");
        self.store.session(session_id)?;
        let turn = ProductTurn {
            agent_run_id: accepted.run_id,
            ..turn
        };
        self.store.create_turn(&turn)?;
        self.agent
            .runtime_store()
            .ack_projection(&turn.agent_run_id)?;
        self.spawn_projection(turn.id.clone(), turn.agent_run_id.clone());
        Ok(turn.id)
    }
    fn project_event(&self, event: &JournalEntry) -> Result<bool, ProductError> {
        project_agent_event(&self.agent, &self.store, event)
    }
    fn spawn_projection(&self, _turn_id: String, run_id: String) {
        let this = self.clone();
        tokio::spawn(async move {
            match this.agent.subscribe_journal(&run_id, 0) {
                Ok(events) => {
                    tokio::pin!(events);
                    use futures_util::StreamExt;
                    while let Some(event) = events.next().await {
                        match event {
                            Ok(event) => {
                                if let Err(error) = this.project_event(&event) {
                                    tracing::warn!(%error, %run_id, "product event projection failed");
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, %run_id, "agent event subscription failed")
                            }
                        }
                    }
                    match this.agent.wait_result(&run_id).await {
                        Ok(result) => {
                            if let Err(error) = this.store.update_turn_result(&run_id, &result) {
                                tracing::warn!(%error, %run_id, "product turn result update failed");
                            }
                            if let Ok(turn) = this.store.turn_by_run(&run_id) {
                                if turn.nested {
                                    return;
                                }
                                if this
                                    .store
                                    .active_turn(&turn.session_id)
                                    .ok()
                                    .flatten()
                                    .is_some_and(|active| active.agent_run_id != run_id)
                                {
                                    return;
                                }
                                let session_status = if result.status == "failed" {
                                    "failed"
                                } else {
                                    "completed"
                                };
                                if let Err(error) = this
                                    .store
                                    .update_session_status(&turn.session_id, session_status)
                                {
                                    tracing::warn!(%error, %run_id, "product session result update failed");
                                }
                                if let Err(error) = this.store.demote_steering(&turn.session_id) {
                                    tracing::warn!(%error, %run_id, "pending steer demotion failed");
                                }
                                this.schedule_compaction(&turn.session_id).await;
                                this.drain_pending_queue(&turn.session_id).await;
                            }
                        }
                        Err(error) => tracing::warn!(%error, %run_id, "agent result read failed"),
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, %run_id, "agent event subscription setup failed")
                }
            }
        });
    }
}

pub(crate) fn project_agent_event(
    agent: &EmbeddedAgent,
    _store: &Arc<ProductStore>,
    event: &JournalEntry,
) -> Result<bool, ProductError> {
    // UI history is read directly from event_journal; delivery acknowledgement
    // is the only work left in the per-run projection task.
    agent.acknowledge_event(&event.run_id, event.run_seq)?;
    Ok(true)
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), rusqlite::Error> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
    let mut exists = false;
    for name in columns {
        if name? == column {
            exists = true;
        }
    }
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )?;
    }
    Ok(())
}
fn session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProductSession> {
    Ok(ProductSession {
        id: row.get(0)?,
        title: row.get(1)?,
        project_id: row.get(2)?,
        agent_id: row.get(3)?,
        model_id: row.get(4)?,
        plan_mode: row.get(5)?,
        content: row.get(6)?,
        status: row.get(7)?,
        archived_at: None,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}
fn turn_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProductTurn> {
    Ok(ProductTurn {
        id: row.get(0)?,
        session_id: row.get(1)?,
        project_id: row.get(2)?,
        agent_id: row.get(3)?,
        goal: row.get(4)?,
        status: row.get(5)?,
        nested: row.get(6)?,
        agent_run_id: row.get(7)?,
    })
}

fn workspace_mention_context(
    projects: &crate::project::ProjectManager,
    project_id: &str,
    input: &str,
) -> Option<String> {
    let workspace = projects.workspace_context(project_id)?;
    let mut roots = vec![("main".to_owned(), "@main".to_owned())];
    roots.extend(
        workspace
            .accessible_directories
            .iter()
            .map(|directory| (directory.alias.clone(), format!("@{}", directory.alias))),
    );
    let mut sections = Vec::new();
    for (alias, mention) in roots {
        let mentioned = input
            .split_whitespace()
            .any(|token| token == mention || token == format!("{mention}/"));
        if !mentioned {
            continue;
        }
        if let Ok(nodes) = projects.list_files(project_id, &mention) {
            let mut lines = vec![format!(
                "Workspace mention @{alias}: immediate entries only (not recursive)"
            )];
            for node in nodes.iter().take(100) {
                lines.push(format!(
                    "- {}{}",
                    node.name,
                    if node.is_dir { "/" } else { "" }
                ));
            }
            if nodes.len() > 100 {
                lines.push(format!("- … {} more entries", nodes.len() - 100));
            }
            sections.push(lines.join("\n"));
        }
    }
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

pub(crate) fn format_turn_context(workspace: &WorkspaceContext, model_id: &str) -> String {
    let current = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let date = current.date();
    let time = current.time();
    let offset = current.offset();
    let offset_seconds = offset.whole_seconds().abs();
    let mut roots = format!(
        "- @main — {} (read_write, default)",
        workspace.root.display()
    );
    for directory in &workspace.accessible_directories {
        roots.push_str(&format!(
            "\n- @{} — {} ({}){}",
            directory.alias,
            directory.path.display(),
            directory.access.as_str(),
            if directory.description.is_empty() {
                String::new()
            } else {
                format!(": {}", directory.description)
            }
        ));
    }
    format!(
        "Current time: {:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02} ({:?})
Working directory: {}
Model: {model_id}
Workspace roots:
{roots}
Workspace rules:
- Bare relative paths always resolve under @main. Use @alias/path for accessible directories; absolute paths inside configured roots are also accepted.
- Default file search, Shell, Git, AGENTS.md, skills and project configuration use @main only. Explicitly scope searches to an accessible alias when needed.
- Read-only roots reject writes. Do not use Shell to bypass permissions. Use workspace_list to refresh root availability and permissions.
- Accessible-directory AGENTS.md, skills and hooks are ordinary files, not automatic instructions. Inspect only task-relevant paths; do not recursively ingest whole roots.",
        date.year(),
        date.month() as u8,
        date.day(),
        time.hour(),
        time.minute(),
        time.second(),
        if offset_seconds == offset.whole_seconds() {
            '+'
        } else {
            '-'
        },
        offset_seconds / 3600,
        (offset_seconds % 3600) / 60,
        current.weekday(),
        workspace.root.display(),
    )
}
pub(crate) fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}
pub(crate) fn new_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{prefix}-{nanos}-{:06}",
        ID_COUNTER.fetch_add(1, Ordering::Relaxed) % 1_000_000
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn turn_context_lists_roots_and_expands_only_explicit_root_mentions() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = crate::project::ProjectManager::new(store, temp.path());
        let docs = temp.path().join("docs");
        std::fs::create_dir_all(docs.join("nested")).unwrap();
        std::fs::write(docs.join("root.txt"), "root").unwrap();
        std::fs::write(docs.join("nested/child.txt"), "child").unwrap();
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Workspace".into(),
                directory: "main".into(),
                accessible_directories: vec![agent_core::WorkspaceDirectory {
                    alias: "docs".into(),
                    path: docs,
                    description: "Shared reports".into(),
                    access: agent_core::WorkspaceAccess::ReadWrite,
                    ..Default::default()
                }],
            })
            .unwrap();
        let workspace = projects.workspace_context(&project.id).unwrap();
        let context = format_turn_context(&workspace, "mock/model");
        assert!(context.contains("@main"));
        assert!(context.contains("@docs"));
        assert!(context.contains("Shared reports"));
        let mentions =
            workspace_mention_context(&projects, &project.id, "inspect @docs and summarize it")
                .unwrap();
        assert!(mentions.contains("root.txt"));
        assert!(mentions.contains("nested/"));
        assert!(!mentions.contains("child.txt"));
        assert!(workspace_mention_context(&projects, &project.id, "inspect @docs/file").is_none());
    }
    #[tokio::test]
    async fn archive_survives_terminal_projection_and_holds_queued_turns_until_restore() {
        let (manager, _) = recording_manager(vec![TraceChatProvider::text("restored")]);
        let session = ProductSession {
            id: "session".into(),
            model_id: "mock/model".into(),
            agent_id: "team".into(),
            status: "running".into(),
            ..Default::default()
        };
        manager.store.create_session(&session).unwrap();
        let runtime = manager.agent.runtime_store();
        runtime
            .create_pending(&agent_store::ProductPendingMessage {
                id: "pending".into(),
                session_id: session.id.clone(),
                content: "retained".into(),
                status: "steering".into(),
                ..Default::default()
            })
            .unwrap();
        let archived = manager
            .update_session(
                &session.id,
                UpdateSessionRequest {
                    status: Some("archived".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        manager
            .store
            .update_session_status(&session.id, "completed")
            .unwrap();
        manager.drain_pending_queue(&session.id).await;
        assert_eq!(manager.store.list_pending(&session.id).unwrap().len(), 1);
        assert!(manager.store.list_turns(&session.id).unwrap().is_empty());
        let session = manager.get_session(&session.id).unwrap();
        assert_eq!(session.status, "completed");
        assert_eq!(session.archived_at, archived.archived_at);
        assert!(session.archived_at.is_some());
        assert!(matches!(
            manager
                .send_message(
                    &session.id,
                    SendMessageRequest {
                        user_input: "blocked".into(),
                        ..Default::default()
                    }
                )
                .await,
            Err(ProductError::Conflict(_))
        ));
        assert!(matches!(
            manager
                .enqueue_pending(
                    &session.id,
                    crate::pending::EnqueuePendingRequest {
                        content: "blocked".into(),
                        ..Default::default()
                    }
                )
                .await,
            Err(ProductError::Conflict(_))
        ));
        let restored = manager
            .update_session(
                &session.id,
                UpdateSessionRequest {
                    archived: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(restored.archived_at.is_none());
        wait_for_turns(&manager, &session.id, 1).await;
        assert!(manager.store.list_pending(&session.id).unwrap().is_empty());
    }

    #[tokio::test]
    async fn startup_finishes_pending_deletion_and_removes_snapshots_from_previous_projects() {
        let home = tempfile::tempdir().unwrap();
        let runtime_path = home.path().join("agent.db");
        let product_path = home.path().join("product.db");
        let project_path = home.path().join("projects");
        let boot = || {
            let runtime = Arc::new(SqliteRunStore::open(&runtime_path).unwrap());
            let store = Arc::new(ProductStore::open(&product_path).unwrap());
            let projects = crate::project::ProjectManager::new(store.clone(), &project_path);
            let agent = EmbeddedAgent::new(
                runtime.clone(),
                Arc::new(Factory {
                    provider: Arc::new(TraceChatProvider::with_responses(vec![])),
                }),
                Arc::new(ToolCatalog::default()),
            );
            (
                ProductManager::new(store, agent)
                    .with_ai_review(crate::ai_review::AIReviewManager::new(projects)),
                runtime,
            )
        };
        let session = ProductSession {
            id: "to-delete".into(),
            project_id: "new-project".into(),
            ..Default::default()
        };
        let old_snapshot = project_path.join("old-project/sessions/to-delete/snapshots/old-turn");
        let unrelated = project_path.join("old-project/sessions/keep/snapshots/turn");
        std::fs::create_dir_all(&old_snapshot).unwrap();
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(old_snapshot.join("content"), b"secret").unwrap();
        {
            let (manager, runtime) = boot();
            manager.store.create_session(&session).unwrap();
            runtime.begin_session_deletion(&session.id).unwrap();
            // Simulate exiting after the runtime transaction, before product and file cleanup.
            runtime.purge_deleting_session(&session.id).unwrap();
            assert!(manager.store.session_record(&session.id).is_ok());
        }
        let (manager, runtime) = boot();
        manager.recover_running().unwrap();
        assert!(matches!(
            manager.store.session_record(&session.id),
            Err(ProductError::NotFound(_))
        ));
        assert!(!old_snapshot.exists());
        assert!(unrelated.exists());
        assert!(runtime.pending_session_deletions().unwrap().is_empty());
        assert!(
            runtime
                .session_lifecycle(&session.id)
                .unwrap()
                .deleting_or_deleted
        );
        manager.delete_session(&session.id).unwrap();
    }

    #[tokio::test]
    async fn fork_keeps_only_the_selected_prefix_after_source_deletion() {
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            TraceChatProvider::text("early answer"),
            TraceChatProvider::text("future answer"),
            TraceChatProvider::text("branch answer"),
        ]));
        let runtime = Arc::new(SqliteRunStore::in_memory().unwrap());
        let agent = EmbeddedAgent::new(
            runtime.clone(),
            Arc::new(Factory {
                provider: provider.clone(),
            }),
            Arc::new(ToolCatalog::default()),
        );
        let manager =
            ProductManager::new(Arc::new(ProductStore::in_memory().unwrap()), agent.clone());
        let original = manager
            .create_session(CreateSessionRequest {
                content: "early question".into(),
                agent_id: "team".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let first = manager.store.list_turns(&original.id).unwrap().remove(0);
        agent.wait_result(&first.agent_run_id).await.unwrap();
        let digest = runtime.put_object(&first.agent_run_id, b"shared").unwrap();
        let next = manager
            .send_message(
                &original.id,
                SendMessageRequest {
                    user_input: "future question".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let second = manager.store.turn(&next).unwrap();
        agent.wait_result(&second.agent_run_id).await.unwrap();
        runtime
            .save_checkpoint(
                &second.agent_run_id,
                &agent_core::AgentCheckpoint {
                    session_id: original.id.clone(),
                    summary: "future summary".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let branch = manager
            .fork_session(&original.id, &first.id, "fork-1", None)
            .unwrap();
        assert_eq!(
            manager
                .fork_session(&original.id, &first.id, "fork-1", None)
                .unwrap()
                .id,
            branch.id
        );
        assert!(manager
            .fork_session(&original.id, &second.id, "fork-1", None)
            .is_err());
        assert_eq!(provider.exchanges().len(), 2);
        assert!(runtime.checkpoint(&branch.id).unwrap().is_none());
        let copied = runtime.session_runs(&branch.id).unwrap();
        assert_eq!(copied.len(), 1);
        assert!(copied[0].provider_snapshot.is_none());
        assert!(copied[0].request.tool_grants.is_empty());
        manager.delete_session(&original.id).unwrap();
        assert_eq!(
            runtime.read_object(&copied[0].id, &digest).unwrap(),
            b"shared"
        );
        let new_turn = manager
            .send_message(
                &branch.id,
                SendMessageRequest {
                    user_input: "branch question".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        agent
            .wait_result(&manager.store.turn(&new_turn).unwrap().agent_run_id)
            .await
            .unwrap();
        let request = provider.exchanges().last().unwrap().request.to_string();
        assert!(
            request.contains("early question")
                && request.contains("early answer")
                && request.contains("branch question")
        );
        assert!(!request.contains("future"));
    }

    #[tokio::test]
    async fn rebuilding_product_views_and_exporting_do_not_run_the_model() {
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            TraceChatProvider::text("only once"),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory {
                provider: provider.clone(),
            }),
            Arc::new(ToolCatalog::default()),
        );
        let manager =
            ProductManager::new(Arc::new(ProductStore::in_memory().unwrap()), agent.clone());
        let original = manager
            .create_session(CreateSessionRequest {
                content: "archived".into(),
                agent_id: "team".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = manager.store.list_turns(&original.id).unwrap().remove(0);
        agent.wait_result(&turn.agent_run_id).await.unwrap();
        let bytes = agent.export_session(&original.id).unwrap();
        assert!(String::from_utf8(bytes).unwrap().contains("only once"));
        let rebuilt = ProductManager::new(Arc::new(ProductStore::in_memory().unwrap()), agent);
        for _ in 0..2 {
            assert_eq!(rebuilt.recover_running().unwrap(), 0);
            assert_eq!(rebuilt.list_sessions().unwrap().len(), 1);
            let turns = rebuilt.store.list_turns(&original.id).unwrap();
            assert_eq!(turns.len(), 1);
            assert_eq!(turns[0].status, "completed");
        }
        assert_eq!(provider.exchanges().len(), 1);
    }

    #[tokio::test]
    async fn nested_resume_is_rejected_without_changing_session_status() {
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory {
                provider: Arc::new(TraceChatProvider::default()),
            }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        store
            .create_session(&ProductSession {
                id: "session-nested-resume".into(),
                status: "completed".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .create_turn(&ProductTurn {
                id: "child-turn".into(),
                session_id: "session-nested-resume".into(),
                agent_run_id: "child-run".into(),
                status: "failed".into(),
                nested: true,
                ..Default::default()
            })
            .unwrap();
        let manager = ProductManager::new(store.clone(), agent);
        let error = manager
            .resume_turn("session-nested-resume", "child-turn")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("nested turns cannot be resumed"));
        assert_eq!(
            store.session("session-nested-resume").unwrap().status,
            "completed"
        );
    }

    #[tokio::test]
    async fn automatic_compaction_summarizes_without_creating_extra_turn() {
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            TraceChatProvider::text("first answer"),
            TraceChatProvider::text("second answer"),
            TraceChatProvider::text("compact handoff"),
            TraceChatProvider::text("third answer"),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory {
                provider: provider.clone(),
            }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let manager = ProductManager::new(store.clone(), agent.clone()).with_compaction(
            SessionCompactionConfig {
                after_turn_ratio: 0.00008,
                cut_tokens: 1,
                ..Default::default()
            },
        );
        let session = manager
            .create_session(CreateSessionRequest {
                content: "first goal".into(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let first = store.list_turns(&session.id).unwrap().remove(0);
        agent.wait_result(&first.agent_run_id).await.unwrap();
        let second_id = manager
            .send_message(
                &session.id,
                SendMessageRequest {
                    user_input: "second goal".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let second = store.turn(&second_id).unwrap();
        agent.wait_result(&second.agent_run_id).await.unwrap();
        for _ in 0..200 {
            if agent.checkpoint_for_session(&session.id).unwrap().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let third_id = manager
            .send_message(
                &session.id,
                SendMessageRequest {
                    user_input: "third goal".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let third = store.turn(&third_id).unwrap();
        assert_eq!(
            agent
                .wait_result(&third.agent_run_id)
                .await
                .unwrap()
                .summary,
            "third answer"
        );
        assert_eq!(store.list_turns(&session.id).unwrap().len(), 3);
        let checkpoint = agent.checkpoint_for_session(&session.id).unwrap().unwrap();
        assert_eq!(checkpoint.summary, "compact handoff");
        assert_eq!(checkpoint.retain_from_turn_id, second.id);
        assert_eq!(checkpoint.turn_count, 2);
        assert!(provider.exchanges().iter().any(|exchange| {
            let request = exchange.request.to_string();
            request.contains("compaction handoff for an AI agent") && request.contains("first goal")
        }));
        let request = provider.exchanges().last().unwrap().request.to_string();
        assert!(request.contains("compact handoff"));
        assert!(request.contains("second goal"));
        assert!(!request.contains("first goal"));
        for _ in 0..100 {
            if crate::product::session_presentation_events(&agent, &session.id)
                .unwrap()
                .iter()
                .any(|event| event.kind == "context.compacted")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            crate::product::session_presentation_events(&agent, &session.id)
                .unwrap()
                .iter()
                .any(|event| { event.kind == "context.compacted" && event.turn_id == second.id })
        );
    }

    #[tokio::test]
    async fn compaction_failure_does_not_block_next_turn_and_history_respects_cursor() {
        let provider = Arc::new(TraceChatProvider::with_results(vec![
            Ok(TraceChatProvider::text("first answer")),
            Ok(TraceChatProvider::text("second answer")),
            Err(agent_runtime::RunError::Llm("summary failed".into())),
            Ok(TraceChatProvider::text("third answer")),
            Err(agent_runtime::RunError::Llm("summary failed again".into())),
            Ok(TraceChatProvider::text("fourth answer")),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory {
                provider: provider.clone(),
            }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let manager = ProductManager::new(store.clone(), agent.clone()).with_compaction(
            SessionCompactionConfig {
                after_turn_ratio: 0.00008,
                cut_tokens: 1,
                ..Default::default()
            },
        );
        let session = manager
            .create_session(CreateSessionRequest {
                content: "first goal".into(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let first = store.list_turns(&session.id).unwrap().remove(0);
        agent.wait_result(&first.agent_run_id).await.unwrap();
        let second_id = manager
            .send_message(
                &session.id,
                SendMessageRequest {
                    user_input: "second goal".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        agent
            .wait_result(&store.turn(&second_id).unwrap().agent_run_id)
            .await
            .unwrap();
        for _ in 0..200 {
            if provider.exchanges().len() >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let third_id = manager
            .send_message(
                &session.id,
                SendMessageRequest {
                    user_input: "third goal".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            agent
                .wait_result(&store.turn(&third_id).unwrap().agent_run_id)
                .await
                .unwrap()
                .summary,
            "third answer"
        );
        for _ in 0..200 {
            if provider.exchanges().len() >= 5 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(agent.checkpoint_for_session(&session.id).unwrap().is_none());
        let request = provider.exchanges().last().unwrap().request.to_string();
        assert!(request.contains("first goal"));
        assert!(request.contains("second goal"));

        let second = store.turn(&second_id).unwrap();
        let checkpoint = agent_core::AgentCheckpoint {
            session_id: session.id.clone(),
            turn_id: second.id.clone(),
            summary: "compact summary".into(),
            turn_count: 3,
            retain_from_turn_id: second.id.clone(),
            retain_from_ordinal: 2,
            ..Default::default()
        };
        agent
            .save_checkpoint(&second.agent_run_id, checkpoint)
            .unwrap();
        let fourth_id = manager
            .send_message(
                &session.id,
                SendMessageRequest {
                    user_input: "fourth goal".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            agent
                .wait_result(&store.turn(&fourth_id).unwrap().agent_run_id)
                .await
                .unwrap()
                .summary,
            "fourth answer"
        );
        let request = provider.exchanges().last().unwrap().request.to_string();
        assert!(request.contains("compact summary"));
        assert!(!request.contains("first goal"));
        // retainFromOrdinal=2 drops the retained turn's user message.
        assert!(!request.contains("second goal"));
        assert!(request.contains("second answer"));
        assert!(request.contains("fourth goal"));
    }

    #[derive(Clone)]
    struct SeenRun {
        command_id: String,
        model_id: String,
        generation: model_types::GenerationOptions,
    }

    struct RecordingFactory {
        provider: Arc<TraceChatProvider>,
        seen: Arc<Mutex<Vec<SeenRun>>>,
    }
    #[async_trait::async_trait]
    impl RunProviderFactory for RecordingFactory {
        async fn provider_for(
            &self,
            run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, AgentError> {
            self.seen.lock().unwrap().push(SeenRun {
                command_id: run.command_id.clone(),
                model_id: run.model.model_id.clone(),
                generation: run.generation.clone(),
            });
            Ok(ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    fn recording_manager(
        responses: Vec<model_types::ChatResponse>,
    ) -> (ProductManager, Arc<Mutex<Vec<SeenRun>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(RecordingFactory {
                provider: Arc::new(TraceChatProvider::with_responses(responses)),
                seen: seen.clone(),
            }),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        (ProductManager::new(store, agent), seen)
    }

    async fn wait_for_turns(manager: &ProductManager, session_id: &str, count: usize) {
        for _ in 0..200 {
            let turns = manager.store.list_turns(session_id).unwrap();
            if turns.len() == count
                && turns.iter().all(|turn| {
                    !turn.agent_run_id.is_empty()
                        && manager
                            .agent
                            .result(&turn.agent_run_id)
                            .ok()
                            .flatten()
                            .is_some()
                })
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("session {session_id} did not finish {count} turns");
    }

    #[tokio::test]
    async fn composer_effort_suffix_resolves_base_model_and_sets_generation() {
        let (manager, seen) = recording_manager(vec![
            TraceChatProvider::text("high answer"),
            TraceChatProvider::text("off answer"),
        ]);
        let high = manager
            .create_session(CreateSessionRequest {
                content: "use high".into(),
                agent_id: "agent-1".into(),
                model_id: "deepseek/deepseek-flash/high".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for_turns(&manager, &high.id, 1).await;
        let high_run = {
            let seen = seen.lock().unwrap();
            seen.iter()
                .find(|run| !run.command_id.is_empty())
                .cloned()
                .expect("high turn")
        };
        assert_eq!(high_run.model_id, "deepseek-flash");
        assert_eq!(
            high_run
                .generation
                .reasoning
                .as_ref()
                .and_then(|value| value.enabled),
            Some(true)
        );
        assert_eq!(
            high_run
                .generation
                .reasoning
                .as_ref()
                .and_then(|value| value.effort),
            Some(model_types::Effort::High)
        );

        let off = manager
            .create_session(CreateSessionRequest {
                content: "use off".into(),
                agent_id: "agent-1".into(),
                model_id: "deepseek/deepseek-flash".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for_turns(&manager, &off.id, 1).await;
        let off_run = {
            let seen = seen.lock().unwrap();
            seen.iter()
                .rev()
                .find(|run| !run.command_id.is_empty())
                .cloned()
                .expect("off turn")
        };
        assert_eq!(off_run.model_id, "deepseek-flash");
        assert_eq!(
            off_run
                .generation
                .reasoning
                .as_ref()
                .and_then(|value| value.enabled),
            Some(false)
        );
        assert_eq!(
            off_run
                .generation
                .reasoning
                .as_ref()
                .and_then(|value| value.effort),
            None
        );
    }

    #[tokio::test]
    async fn title_generation_and_pending_drain_use_base_model_id() {
        let (manager, seen) = recording_manager(vec![
            TraceChatProvider::text("DeepSeek title"),
            TraceChatProvider::text("first answer"),
            TraceChatProvider::text("queued answer"),
        ]);
        let session = manager
            .create_session(CreateSessionRequest {
                content: "title this deepseek session".into(),
                agent_id: "agent-1".into(),
                model_id: "deepseek/deepseek-flash/high".into(),
                skip_auto_title: false,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for_turns(&manager, &session.id, 1).await;
        for _ in 0..200 {
            if seen
                .lock()
                .unwrap()
                .iter()
                .any(|run| run.command_id.is_empty())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let title_run = seen
            .lock()
            .unwrap()
            .iter()
            .find(|run| run.command_id.is_empty())
            .cloned()
            .expect("title generation");
        assert_eq!(title_run.model_id, "deepseek-flash");

        manager
            .enqueue_pending(
                &session.id,
                crate::pending::EnqueuePendingRequest {
                    content: "queued with effort".into(),
                    model_id: "deepseek/deepseek-flash/max".into(),
                    agent_id: "agent-1".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        wait_for_turns(&manager, &session.id, 2).await;
        let queued = {
            let seen = seen.lock().unwrap();
            seen.iter()
                .rev()
                .find(|run| !run.command_id.is_empty())
                .cloned()
                .expect("queued turn")
        };
        assert_eq!(queued.model_id, "deepseek-flash");
        assert_eq!(
            queued
                .generation
                .reasoning
                .as_ref()
                .and_then(|value| value.effort),
            Some(model_types::Effort::Max)
        );
    }
}
