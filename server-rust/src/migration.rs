use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use agent_core::{AgentCheckpoint, RunRecord, RunResult, SubmitRun};
use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::product::{new_id, ProductError, ProductStore};

pub const MIGRATION_VERSION: i64 = 2;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationReport {
    pub version: i64,
    pub checksum: String,
    pub already_migrated: bool,
    pub projects: usize,
    pub sessions: usize,
    pub turns: usize,
    pub pending_messages: usize,
    pub approvals: usize,
    pub turn_log_entries: usize,
    pub stream_events: usize,
    pub checkpoints: usize,
    pub providers: usize,
    pub enabled_models: usize,
    pub memories: usize,
    pub file_changes: usize,
    pub knowledge_bases: usize,
    pub knowledge_docs: usize,
    pub automations: usize,
    pub mcp_servers: usize,
    pub channel_bindings: usize,
    pub weixin_accounts: usize,
    pub weixin_bindings: usize,
    pub warnings: Vec<String>,
    pub backup_dir: String,
}

#[derive(Debug, Clone)]
pub struct MigrationPaths {
    pub work_db: PathBuf,
    pub history_db: PathBuf,
    pub product_db: PathBuf,
    pub agent_db: PathBuf,
    pub settings_file: PathBuf,
    pub backup_dir: PathBuf,
}

#[derive(Debug, Default, Serialize)]
struct SourceData {
    projects: Vec<ProjectRow>,
    sessions: Vec<SessionRow>,
    turns: Vec<TurnRow>,
    pending: Vec<PendingRow>,
    approvals: Vec<ApprovalRow>,
    events: Vec<EventRow>,
    entries: Vec<EntryRow>,
    checkpoints: Vec<CheckpointRow>,
    llm_configs: Vec<LlmConfigRow>,
    memories: Vec<MemoryRow>,
    file_changes: Vec<FileChangeRow>,
    knowledge_bases: Vec<KnowledgeBaseRow>,
    knowledge_docs: Vec<KnowledgeDocRow>,
    automations: Vec<AutomationRow>,
    mcp_config: Option<Value>,
    mcp_invalid: bool,
    channel_bindings: Vec<ChannelBindingRow>,
    weixin_accounts: Vec<WeixinAccountRow>,
    weixin_bindings: Vec<WeixinBindingRow>,
}
#[derive(Debug, Serialize)]
struct ProjectRow {
    id: String,
    name: String,
    directory: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct SessionRow {
    id: String,
    title: String,
    project_id: String,
    agent_id: String,
    model_id: String,
    plan_mode: bool,
    content: String,
    status: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct TurnRow {
    id: String,
    session_id: String,
    project_id: String,
    agent_id: String,
    status: String,
    goal: String,
    nested: bool,
}
#[derive(Debug, Serialize)]
struct PendingRow {
    id: String,
    session_id: String,
    content: String,
    attachments_json: String,
    position: i64,
    status: String,
    agent_id: String,
    model_id: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct ApprovalRow {
    id: String,
    session_id: String,
    turn_id: String,
    tool_name: String,
    summary: String,
    status: String,
    created_at: String,
}
#[derive(Debug, Serialize)]
struct EventRow {
    id: i64,
    session_id: String,
    turn_id: String,
    seq: i64,
    kind: String,
    payload: String,
    created_at: String,
}
#[derive(Debug, Serialize)]
struct EntryRow {
    turn_id: String,
    seq: i64,
    kind: String,
    data: String,
}
#[derive(Debug, Serialize)]
struct CheckpointRow {
    session_id: String,
    data: String,
}
#[derive(Debug, Serialize)]
struct FileChangeRow {
    session_id: String,
    seq: i64,
    turn_id: String,
    call_id: String,
    tool: String,
    path: String,
    op: String,
    at: String,
    diff: String,
    bytes: i64,
    created_at: String,
}
#[derive(Debug, Serialize)]
struct MemoryRow {
    id: String,
    scope: String,
    scope_id: String,
    key: String,
    content: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct KnowledgeBaseRow {
    id: String,
    name: String,
    description: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct KnowledgeDocRow {
    id: String,
    kb_id: String,
    title: String,
    rel_path: String,
    content: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct AutomationRow {
    id: String,
    name: String,
    description: String,
    enabled: bool,
    trigger: String,
    schedule: String,
    event_type: String,
    webhook_path: String,
    agent_id: String,
    project_id: String,
    model_id: String,
    prompt: String,
    last_run_at: String,
    next_run_at: String,
    last_turn_id: String,
    last_status: String,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, Serialize)]
struct ChannelBindingRow {
    channel_type: String,
    account_id: String,
    peer_id: String,
    session_id: String,
    meta_json: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct WeixinAccountRow {
    account_id: String,
    token: String,
    base_url: String,
    user_id: String,
    project_id: String,
    sync_buf: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct WeixinBindingRow {
    id: String,
    account_id: String,
    peer_user_id: String,
    session_id: String,
    context_token: String,
    meta_json: String,
    created_at: String,
    updated_at: String,
}
#[derive(Debug, Serialize)]
struct LlmConfigRow {
    id: String,
    provider: String,
    base_url: String,
    default_dialect: String,
    models: String,
    has_api_key: bool,
}

pub fn inspect(paths: &MigrationPaths) -> Result<MigrationReport, ProductError> {
    let source = read_source(paths)?;
    Ok(report(&source, checksum(&source)?, String::new()))
}

pub fn migrate(paths: &MigrationPaths) -> Result<MigrationReport, ProductError> {
    let source = read_source(paths)?;
    let checksum = checksum(&source)?;
    std::fs::create_dir_all(paths.product_db.parent().unwrap_or_else(|| Path::new(".")))?;
    std::fs::create_dir_all(paths.agent_db.parent().unwrap_or_else(|| Path::new(".")))?;
    drop(ProductStore::open(&paths.product_db)?);
    drop(
        agent_store::SqliteRunStore::open(&paths.agent_db).map_err(|error| {
            ProductError::Invalid(format!("initialize agent migration database: {error}"))
        })?,
    );
    if migration_completed(&paths.product_db, MIGRATION_VERSION)? {
        let mut result = report(&source, checksum, String::new());
        result.already_migrated = true;
        return Ok(result);
    }
    if migration_completed(&paths.product_db, 1)? {
        let backup = create_backups(paths)?;
        let upgraded = migrate_mcp_config(&source, paths)
            .and_then(|_| import_automations_upgrade(&source, paths, &checksum));
        if let Err(error) = upgraded {
            restore_destination(&paths.product_db, &backup.product);
            restore_mcp(paths, &backup);
            return Err(ProductError::Invalid(format!(
                "migration upgrade failed and destinations were rolled back: {error}. Backups: {}",
                backup.directory.display()
            )));
        }
        return Ok(report(
            &source,
            checksum,
            backup.directory.to_string_lossy().into_owned(),
        ));
    }
    ensure_empty_destinations(paths)?;
    let backup = create_backups(paths)?;
    let result = import(&source, paths, &checksum);
    if let Err(error) = result {
        restore_destination(&paths.product_db, &backup.product);
        restore_destination(&paths.agent_db, &backup.agent);
        match &backup.settings {
            Some(settings) => {
                let _ = std::fs::copy(settings, &paths.settings_file);
            }
            None => {
                let _ = std::fs::remove_file(&paths.settings_file);
            }
        }
        restore_knowledge(paths, &backup);
        restore_mcp(paths, &backup);
        return Err(ProductError::Invalid(format!(
            "migration failed and destinations were rolled back: {error}. Backups: {}",
            backup.directory.display()
        )));
    }
    Ok(report(
        &source,
        checksum,
        backup.directory.to_string_lossy().into_owned(),
    ))
}

fn report(source: &SourceData, checksum: String, backup_dir: String) -> MigrationReport {
    MigrationReport {
        version: MIGRATION_VERSION,
        checksum,
        projects: source.projects.len(),
        sessions: source.sessions.len(),
        turns: source.turns.len(),
        pending_messages: source.pending.len(),
        approvals: source.approvals.len(),
        turn_log_entries: source.entries.len(),
        stream_events: source.events.len(),
        checkpoints: source.checkpoints.len(),
        memories: source.memories.len(),
        file_changes: source.file_changes.len(),
        knowledge_bases: source.knowledge_bases.len(),
        knowledge_docs: source.knowledge_docs.len(),
        automations: source.automations.len(),
        mcp_servers: source
            .mcp_config
            .as_ref()
            .and_then(|value| value.get("mcpServers").and_then(Value::as_object))
            .map(|servers| servers.len())
            .unwrap_or(0),
        channel_bindings: source.channel_bindings.len(),
        weixin_accounts: source.weixin_accounts.len(),
        weixin_bindings: source.weixin_bindings.len(),
        providers: source.llm_configs.len(),
        enabled_models: source
            .llm_configs
            .iter()
            .filter(|config| config.provider != "mock")
            .map(|config| {
                serde_json::from_str::<Value>(&config.models)
                    .ok()
                    .and_then(|value| value.as_array().cloned())
                    .unwrap_or_default()
                    .iter()
                    .filter(|model| model["enabled"].as_bool().unwrap_or(false))
                    .count()
            })
            .sum(),
        warnings: migration_warnings(source),
        backup_dir,
        ..Default::default()
    }
}
fn migration_warnings(source: &SourceData) -> Vec<String> {
    let mut warnings = vec![];
    if source.mcp_invalid {
        warnings.push("source data/mcp.json is invalid JSON and was not migrated".into());
    }
    for config in &source.llm_configs {
        if config.provider == "mock" {
            warnings.push(format!(
                "provider {} uses mock protocol and was not migrated",
                config.id
            ));
        }
        if config.has_api_key {
            warnings.push(format!(
                "provider {} credential remains in read-only work.db secret storage",
                config.id
            ));
        }
        if let Ok(models) = serde_json::from_str::<Value>(&config.models) {
            for model in models.as_array().into_iter().flatten() {
                let dialect = model["protocolDialect"]
                    .as_str()
                    .or_else(|| model["reasoningDialect"].as_str())
                    .unwrap_or_default();
                if !dialect.is_empty() && dialect != config.default_dialect {
                    warnings.push(format!(
                        "provider {} model {} dialect override {:?} requires manual review",
                        config.id,
                        model["name"].as_str().unwrap_or_default(),
                        dialect
                    ));
                }
            }
        }
    }
    warnings
}

fn checksum(source: &SourceData) -> Result<String, ProductError> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(source)?)))
}

fn read_source(paths: &MigrationPaths) -> Result<SourceData, ProductError> {
    let work =
        Connection::open_with_flags(&paths.work_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let history = Connection::open_with_flags(
        &paths.history_db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut data = SourceData::default();
    if table_exists(&work, "projects")? {
        let mut statement = work.prepare(
            "SELECT id, name, directory, created_at, updated_at FROM projects ORDER BY id",
        )?;
        data.projects = statement
            .query_map([], |row| {
                Ok(ProjectRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    directory: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "sessions")? {
        let mut statement = work.prepare("SELECT id, title, project_id, agent_id, model_id, plan_mode, content, status, created_at, updated_at FROM sessions ORDER BY id")?;
        data.sessions = statement
            .query_map([], |row| {
                Ok(SessionRow {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    project_id: row.get(2)?,
                    agent_id: row.get(3)?,
                    model_id: row.get(4)?,
                    plan_mode: row.get(5)?,
                    content: row.get(6)?,
                    status: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "turns")? {
        let mut statement = work.prepare("SELECT id, session_id, project_id, agent_id, status, goal, nested FROM turns ORDER BY id")?;
        data.turns = statement
            .query_map([], |row| {
                Ok(TurnRow {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    project_id: row.get(2)?,
                    agent_id: row.get(3)?,
                    status: row.get(4)?,
                    goal: row.get(5)?,
                    nested: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "pending_messages")? {
        let mut statement = work.prepare("SELECT id, session_id, content, attachments_json, position, status, agent_id, model_id, created_at, updated_at FROM pending_messages ORDER BY id")?;
        data.pending = statement
            .query_map([], |row| {
                Ok(PendingRow {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    content: row.get(2)?,
                    attachments_json: row.get(3)?,
                    position: row.get(4)?,
                    status: row.get(5)?,
                    agent_id: row.get(6)?,
                    model_id: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "approvals")? {
        let mut statement = work.prepare("SELECT id, session_id, turn_id, tool_name, summary, status, created_at FROM approvals ORDER BY id")?;
        data.approvals = statement
            .query_map([], |row| {
                Ok(ApprovalRow {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    turn_id: row.get(2)?,
                    tool_name: row.get(3)?,
                    summary: row.get(4)?,
                    status: row.get(5)?,
                    created_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&history, "stream_events")? {
        let mut statement = history.prepare("SELECT id, session_id, turn_id, seq, type, payload, created_at FROM stream_events ORDER BY session_id, seq, id")?;
        data.events = statement
            .query_map([], |row| {
                Ok(EventRow {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    turn_id: row.get(2)?,
                    seq: row.get(3)?,
                    kind: row.get(4)?,
                    payload: row.get(5)?,
                    created_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&history, "file_changes")? {
        let mut statement = history.prepare("SELECT session_id,seq,turn_id,call_id,tool,path,op,at,diff,bytes,created_at FROM file_changes ORDER BY session_id,seq,id")?;
        data.file_changes = statement
            .query_map([], |row| {
                Ok(FileChangeRow {
                    session_id: row.get(0)?,
                    seq: row.get(1)?,
                    turn_id: row.get(2)?,
                    call_id: row.get(3)?,
                    tool: row.get(4)?,
                    path: row.get(5)?,
                    op: row.get(6)?,
                    at: row.get(7)?,
                    diff: row.get(8)?,
                    bytes: row.get(9)?,
                    created_at: row.get(10)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&history, "turn_log_entries")? {
        let mut statement = history.prepare(
            "SELECT turn_id, seq, type, data FROM turn_log_entries ORDER BY turn_id, seq, id",
        )?;
        data.entries = statement
            .query_map([], |row| {
                Ok(EntryRow {
                    turn_id: row.get(0)?,
                    seq: row.get(1)?,
                    kind: row.get(2)?,
                    data: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "knowledge_bases")? {
        let mut statement = work.prepare(
            "SELECT id, COALESCE(name,''), COALESCE(description,''), COALESCE(created_at,''), COALESCE(updated_at,'') FROM knowledge_bases ORDER BY id",
        )?;
        data.knowledge_bases = statement
            .query_map([], |row| {
                Ok(KnowledgeBaseRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "knowledge_docs")? {
        let rel_path = if column_exists(&work, "knowledge_docs", "rel_path")? {
            "COALESCE(rel_path,'')"
        } else {
            "''"
        };
        let content = if column_exists(&work, "knowledge_docs", "content")? {
            "COALESCE(content,'')"
        } else {
            "''"
        };
        let query = format!(
            "SELECT COALESCE(id,''), COALESCE(kb_id,''), COALESCE(title,''), {rel_path}, {content}, COALESCE(created_at,''), COALESCE(updated_at,'') FROM knowledge_docs ORDER BY id"
        );
        let mut statement = work.prepare(&query)?;
        data.knowledge_docs = statement
            .query_map([], |row| {
                Ok(KnowledgeDocRow {
                    id: row.get(0)?,
                    kb_id: row.get(1)?,
                    title: row.get(2)?,
                    rel_path: row.get(3)?,
                    content: row.get(4)?,
                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "memories")? {
        let mut statement = work
            .prepare("SELECT id,scope,scope_id,key,content,updated_at FROM memories ORDER BY id")?;
        data.memories = statement
            .query_map([], |row| {
                Ok(MemoryRow {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    scope_id: row.get(2)?,
                    key: row.get(3)?,
                    content: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "llm_configs")? {
        let mut statement = work.prepare("SELECT id, provider, base_url, default_dialect, models, api_key FROM llm_configs ORDER BY id")?;
        data.llm_configs = statement
            .query_map([], |row| {
                let api_key: String = row.get(5)?;
                Ok(LlmConfigRow {
                    id: row.get(0)?,
                    provider: row.get(1)?,
                    base_url: row.get(2)?,
                    default_dialect: row.get(3)?,
                    models: row.get(4)?,
                    has_api_key: !api_key.is_empty(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "channel_bindings")? {
        let mut statement = work.prepare(
            "SELECT COALESCE(channel_type,''), COALESCE(account_id,''), COALESCE(peer_id,''), COALESCE(session_id,''), COALESCE(meta_json,'{}'), COALESCE(created_at,''), COALESCE(updated_at,'') FROM channel_bindings ORDER BY channel_type, account_id, peer_id",
        )?;
        data.channel_bindings = statement
            .query_map([], |row| {
                Ok(ChannelBindingRow {
                    channel_type: row.get(0)?,
                    account_id: row.get(1)?,
                    peer_id: row.get(2)?,
                    session_id: row.get(3)?,
                    meta_json: row.get(4)?,
                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "weixin_accounts")? {
        let mut statement = work.prepare(
            "SELECT COALESCE(account_id,''), COALESCE(token,''), COALESCE(base_url,''), COALESCE(user_id,''), COALESCE(project_id,''), COALESCE(sync_buf,''), COALESCE(created_at,''), COALESCE(updated_at,'') FROM weixin_accounts ORDER BY account_id",
        )?;
        data.weixin_accounts = statement
            .query_map([], |row| {
                Ok(WeixinAccountRow {
                    account_id: row.get(0)?,
                    token: row.get(1)?,
                    base_url: row.get(2)?,
                    user_id: row.get(3)?,
                    project_id: row.get(4)?,
                    sync_buf: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "weixin_bindings")? {
        let mut statement = work.prepare(
            "SELECT COALESCE(id,''), COALESCE(account_id,''), COALESCE(peer_user_id,''), COALESCE(session_id,''), COALESCE(context_token,''), COALESCE(meta_json,'{}'), COALESCE(created_at,''), COALESCE(updated_at,'') FROM weixin_bindings ORDER BY id",
        )?;
        data.weixin_bindings = statement
            .query_map([], |row| {
                Ok(WeixinBindingRow {
                    id: row.get(0)?,
                    account_id: row.get(1)?,
                    peer_user_id: row.get(2)?,
                    session_id: row.get(3)?,
                    context_token: row.get(4)?,
                    meta_json: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "automations")? {
        let mut statement = work.prepare(
            "SELECT COALESCE(id,''), COALESCE(name,''), COALESCE(description,''), COALESCE(enabled,0), COALESCE(trigger,''), COALESCE(schedule,''), COALESCE(event_type,''), COALESCE(webhook_path,''), COALESCE(agent_id,''), COALESCE(project_id,''), COALESCE(model_id,''), COALESCE(prompt,''), COALESCE(last_run_at,''), COALESCE(next_run_at,''), COALESCE(last_turn_id,''), COALESCE(last_status,''), COALESCE(created_at,0), COALESCE(updated_at,0) FROM automations ORDER BY id",
        )?;
        data.automations = statement
            .query_map([], |row| {
                let created_at: i64 = row.get(16)?;
                let updated_at: i64 = row.get(17)?;
                Ok(AutomationRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    enabled: row.get(3)?,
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
                    created_at: format_unix_time(created_at),
                    updated_at: format_unix_time(updated_at),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    if table_exists(&work, "compaction_checkpoints")? {
        let mut statement = work
            .prepare("SELECT session_id, data FROM compaction_checkpoints ORDER BY session_id")?;
        data.checkpoints = statement
            .query_map([], |row| {
                Ok(CheckpointRow {
                    session_id: row.get(0)?,
                    data: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }
    let mcp_path = mcp_source_path(paths);
    if mcp_path.is_file() {
        match std::fs::read_to_string(&mcp_path)
            .map_err(ProductError::from)
            .and_then(|text| serde_json::from_str::<Value>(&text).map_err(ProductError::from))
        {
            Ok(value) => data.mcp_config = Some(value),
            Err(_) => data.mcp_invalid = true,
        }
    }
    Ok(data)
}

fn import(source: &SourceData, paths: &MigrationPaths, checksum: &str) -> Result<(), ProductError> {
    let run_ids: HashMap<String, String> = source
        .turns
        .iter()
        .map(|turn| (turn.id.clone(), format!("migrated-run-{}", turn.id)))
        .collect();
    let sessions: HashMap<String, &SessionRow> = source
        .sessions
        .iter()
        .map(|session| (session.id.clone(), session))
        .collect();
    import_settings(source, paths)?;
    migrate_mcp_config(source, paths)?;
    import_product(source, paths, &run_ids, checksum)?;
    copy_knowledge_files(source, paths)?;
    import_agent(source, paths, &run_ids, &sessions, checksum)?;
    Ok(())
}

fn import_settings(source: &SourceData, paths: &MigrationPaths) -> Result<(), ProductError> {
    let mut settings = agent_settings::ModelSettings {
        version: 1,
        ..Default::default()
    };
    for config in &source.llm_configs {
        if config.provider == "mock" {
            continue;
        }
        let provider_id = config
            .id
            .strip_prefix("llm-")
            .unwrap_or(&config.id)
            .to_owned();
        let protocol = match config.provider.as_str() {
            "local" => "openai",
            other => other,
        };
        settings.providers.insert(
            provider_id.clone(),
            agent_settings::ProviderSettings {
                base_url: (!config.base_url.is_empty()).then(|| config.base_url.clone()),
                secret_ref: config
                    .has_api_key
                    .then(|| format!("llm_config:{}", config.id)),
                protocol: (!protocol.is_empty()).then(|| protocol.into()),
                dialect: (!config.default_dialect.is_empty())
                    .then(|| config.default_dialect.clone()),
                upstream_model_id: None,
                auth_style: None,
            },
        );
        let models = if config.models.trim().is_empty() {
            Value::Array(vec![])
        } else {
            serde_json::from_str::<Value>(&config.models)?
        };
        for model in models.as_array().into_iter().flatten() {
            if model["enabled"].as_bool().unwrap_or(false) {
                if let Some(name) = model["name"].as_str() {
                    settings
                        .enabled_models
                        .insert(agent_settings::ModelSettings::key(&provider_id, name));
                }
            }
        }
    }
    if let Some(parent) = paths.settings_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = paths.settings_file.with_extension("json.migrating");
    std::fs::write(&temporary, serde_json::to_vec_pretty(&settings)?)?;
    std::fs::rename(temporary, &paths.settings_file)?;
    Ok(())
}

fn import_product(
    source: &SourceData,
    paths: &MigrationPaths,
    run_ids: &HashMap<String, String>,
    checksum: &str,
) -> Result<(), ProductError> {
    let mut conn = Connection::open(&paths.product_db)?;
    crate::knowledge::ensure_knowledge_schema(&conn)
        .map_err(|error| ProductError::Invalid(error.to_string()))?;
    crate::automations::ensure_automation_schema(&conn)?;
    let tx = conn.transaction()?;
    for row in &source.projects {
        tx.execute("INSERT INTO product_projects(id, name, directory, created_at, updated_at) VALUES (?1,?2,?3,?4,?5)", params![row.id,row.name,row.directory,row.created_at,row.updated_at])?;
    }
    for row in &source.channel_bindings {
        let meta =
            serde_json::from_str::<std::collections::BTreeMap<String, String>>(&row.meta_json)
                .unwrap_or_default();
        tx.execute(
            "INSERT INTO product_channel_bindings(channel_type, account_id, peer_id, session_id, meta_json, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                row.channel_type,
                row.account_id,
                row.peer_id,
                row.session_id,
                serde_json::to_string(&meta)?,
                row.created_at,
                row.updated_at
            ],
        )?;
    }
    for row in &source.weixin_accounts {
        tx.execute(
            "INSERT INTO weixin_accounts(account_id, token, base_url, user_id, project_id, sync_buf, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                row.account_id,
                row.token,
                row.base_url,
                row.user_id,
                row.project_id,
                row.sync_buf,
                row.created_at,
                row.updated_at
            ],
        )?;
    }
    for row in &source.weixin_bindings {
        let meta =
            serde_json::from_str::<std::collections::BTreeMap<String, String>>(&row.meta_json)
                .unwrap_or_default();
        tx.execute(
            "INSERT INTO weixin_bindings(id, account_id, peer_user_id, session_id, context_token, meta_json, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                row.id,
                row.account_id,
                row.peer_user_id,
                row.session_id,
                row.context_token,
                serde_json::to_string(&meta)?,
                row.created_at,
                row.updated_at
            ],
        )?;
    }
    for row in &source.sessions {
        tx.execute("INSERT INTO product_sessions(id,title,project_id,agent_id,model_id,plan_mode,content,status,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)", params![row.id,row.title,row.project_id,row.agent_id,row.model_id,row.plan_mode,row.content,row.status,row.created_at,row.updated_at])?;
    }
    for row in &source.turns {
        let session = source
            .sessions
            .iter()
            .find(|session| session.id == row.session_id);
        let status = if row.status == "running" {
            "failed"
        } else {
            &row.status
        };
        tx.execute("INSERT INTO product_turns(id,session_id,project_id,agent_id,goal,status,nested,agent_run_id,created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)", params![row.id,row.session_id,row.project_id,row.agent_id,row.goal,status,row.nested,run_ids[&row.id],session.map(|value| value.created_at.clone()).unwrap_or_default()])?;
    }
    for row in &source.file_changes {
        tx.execute("INSERT INTO product_file_changes(session_id,seq,turn_id,call_id,tool,path,op,at,diff,bytes,created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)", params![row.session_id,row.seq,row.turn_id,row.call_id,row.tool,row.path,row.op,row.at,row.diff,row.bytes,row.created_at])?;
    }
    for row in &source.memories {
        tx.execute("INSERT INTO product_memories(id,scope,scope_id,key,content,updated_at) VALUES (?1,?2,?3,?4,?5,?6)", params![row.id,row.scope,row.scope_id,row.key,row.content,row.updated_at])?;
    }
    for row in &source.knowledge_bases {
        tx.execute("INSERT INTO knowledge_bases(id,name,description,created_at,updated_at) VALUES (?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET name=excluded.name,description=excluded.description,updated_at=excluded.updated_at", params![row.id,row.name,row.description,row.created_at,row.updated_at])?;
    }
    for row in &source.knowledge_docs {
        let rel_path = if row.rel_path.is_empty() {
            format!("{}/{}.md", row.kb_id, row.id)
        } else {
            row.rel_path.clone()
        };
        tx.execute("INSERT INTO knowledge_docs(id,kb_id,title,rel_path,content,created_at,updated_at) VALUES (?1,?2,?3,?4,'',?5,?6)", params![row.id,row.kb_id,row.title,rel_path,row.created_at,row.updated_at])?;
    }
    for row in &source.pending {
        tx.execute("INSERT INTO product_pending_messages(id,session_id,content,attachments_json,position,status,agent_id,model_id,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)", params![row.id,row.session_id,row.content,row.attachments_json,row.position,row.status,row.agent_id,row.model_id,row.created_at,row.updated_at])?;
    }
    for row in &source.approvals {
        tx.execute("INSERT INTO product_approvals(id,session_id,turn_id,agent_run_id,tool_name,description,status,created_at,decided_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,NULL)", params![row.id,row.session_id,row.turn_id,run_ids.get(&row.turn_id).cloned().unwrap_or_default(),row.tool_name,row.summary,row.status,row.created_at])?;
    }
    for row in &source.automations {
        insert_automation_row(&tx, row)?;
    }
    tx.execute("CREATE TABLE IF NOT EXISTS product_data_migrations(version INTEGER PRIMARY KEY, checksum TEXT NOT NULL, applied_at TEXT NOT NULL)", [])?;
    tx.execute(
        "INSERT INTO product_data_migrations(version,checksum,applied_at) VALUES (?1,?2,?3)",
        params![MIGRATION_VERSION, checksum, crate::product::now()],
    )?;
    tx.commit()?;
    Ok(())
}

fn insert_automation_row(
    tx: &rusqlite::Transaction<'_>,
    row: &AutomationRow,
) -> Result<(), ProductError> {
    tx.execute(
        "INSERT INTO product_automations(id,name,description,enabled,trigger,schedule,event_type,webhook_path,agent_id,project_id,model_id,prompt,last_run_at,next_run_at,last_turn_id,last_status,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
        params![
            row.id,
            row.name,
            row.description,
            row.enabled,
            row.trigger,
            row.schedule,
            row.event_type,
            row.webhook_path,
            row.agent_id,
            row.project_id,
            row.model_id,
            row.prompt,
            row.last_run_at,
            row.next_run_at,
            row.last_turn_id,
            row.last_status,
            row.created_at,
            row.updated_at
        ],
    )?;
    Ok(())
}

fn import_automations_upgrade(
    source: &SourceData,
    paths: &MigrationPaths,
    checksum: &str,
) -> Result<(), ProductError> {
    let mut conn = Connection::open(&paths.product_db)?;
    crate::automations::ensure_automation_schema(&conn)?;
    let tx = conn.transaction()?;
    for row in &source.automations {
        tx.execute("DELETE FROM product_automations WHERE id=?1", [&row.id])?;
        insert_automation_row(&tx, row)?;
    }
    tx.execute(
        "INSERT INTO product_data_migrations(version,checksum,applied_at) VALUES (?1,?2,?3)",
        params![MIGRATION_VERSION, checksum, crate::product::now()],
    )?;
    tx.commit()?;
    Ok(())
}

fn mcp_source_path(paths: &MigrationPaths) -> PathBuf {
    let candidate = paths
        .work_db
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("data")
        .join("mcp.json");
    if candidate.is_file() {
        return candidate;
    }
    mcp_target_path(paths)
}

fn mcp_target_path(paths: &MigrationPaths) -> PathBuf {
    paths
        .product_db
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("mcp.json")
}

fn migrate_mcp_config(source: &SourceData, paths: &MigrationPaths) -> Result<(), ProductError> {
    let from = mcp_source_path(paths);
    let to = mcp_target_path(paths);
    if from == to || !from.is_file() || source.mcp_config.is_none() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&from, &to)?;
    Ok(())
}

fn format_unix_time(value: i64) -> String {
    if value <= 0 {
        return String::new();
    }
    time::OffsetDateTime::from_unix_timestamp(value)
        .ok()
        .and_then(|value| {
            value
                .format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

fn turn_session(source: &SourceData, turn_id: &str) -> String {
    source
        .turns
        .iter()
        .find(|turn| turn.id == turn_id)
        .map(|turn| turn.session_id.clone())
        .unwrap_or_default()
}
fn parse_rfc3339_micros(value: &str) -> Option<u64> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|value| value.unix_timestamp_nanos().max(0) as u64 / 1_000)
}

fn import_agent(
    source: &SourceData,
    paths: &MigrationPaths,
    run_ids: &HashMap<String, String>,
    sessions: &HashMap<String, &SessionRow>,
    checksum: &str,
) -> Result<(), ProductError> {
    let mut conn = Connection::open(&paths.agent_db)?;
    let tx = conn.transaction()?;
    let timestamp = agent_store::now_millis();
    for turn in &source.turns {
        let run_id = &run_ids[&turn.id];
        let session = sessions.get(&turn.session_id).copied();
        let (provider_id, model_id) = session
            .and_then(|value| value.model_id.split_once('/'))
            .map(|(provider, model)| (provider.to_owned(), model.to_owned()))
            .unwrap_or_default();
        let migrated_running = turn.status == "running";
        let status = if migrated_running {
            "failed".into()
        } else {
            turn.status.clone()
        };
        let report = source
            .events
            .iter()
            .rev()
            .find(|event| event.turn_id == turn.id && event.kind == "report")
            .and_then(|event| parse_json(&event.payload));
        let summary = if migrated_running {
            "migrated from Go while running; original execution was not resumed".into()
        } else {
            report
                .as_ref()
                .and_then(|value| value["summary"].as_str())
                .unwrap_or(&turn.goal)
                .to_owned()
        };
        let result = RunResult {
            run_id: run_id.clone(),
            status: status.clone(),
            summary,
            confidence: report
                .as_ref()
                .and_then(|value| value["confidence"].as_f64())
                .unwrap_or(0.0),
            steps_used: report
                .as_ref()
                .and_then(|value| value["stepsUsed"].as_u64())
                .unwrap_or(0) as usize,
            max_prompt_tokens: report
                .as_ref()
                .and_then(|value| value["maxPromptTokens"].as_u64())
                .unwrap_or(0),
        };
        let request = SubmitRun {
            command_id: turn.id.clone(),
            external_session_id: turn.session_id.clone(),
            external_turn_id: turn.id.clone(),
            agent_id: turn.agent_id.clone(),
            agent_mode: if turn.nested {
                "subagent".into()
            } else {
                "primary".into()
            },
            provider_id,
            model_id,
            project_id: turn.project_id.clone(),
            plan_mode: session.map(|value| value.plan_mode).unwrap_or(false),
            goal: turn.goal.clone(),
            ..Default::default()
        };
        let record = RunRecord {
            id: run_id.clone(),
            command_id: turn.id.clone(),
            request,
            provider_snapshot: None,
            status,
            result: Some(result),
            created_at: timestamp,
            updated_at: timestamp,
        };
        tx.execute("INSERT INTO runs(id,command_id,request_json,status,result_json,created_at,updated_at,provider_snapshot_json) VALUES (?1,?2,?3,?4,?5,?6,?7,NULL)", params![record.id,record.command_id,serde_json::to_string(&record.request)?,record.status,serde_json::to_string(&record.result)?,record.created_at,record.updated_at])?;
    }
    let mut journal_seq: HashMap<String, u64> = HashMap::new();
    for entry in &source.entries {
        let Some(run_id) = run_ids.get(&entry.turn_id) else {
            continue;
        };
        let seq = journal_seq.entry(entry.turn_id.clone()).or_insert(0);
        *seq += 1;
        tx.execute(
            "INSERT INTO event_journal(session_id,run_id,run_seq,model_ordinal,type,schema_version,flags,payload_json,created_at) VALUES (?1,?2,?3,?4,?5,1,1,?6,?7)",
            params![
                turn_session(source, &entry.turn_id),
                run_id,
                *seq,
                entry.seq,
                entry.kind,
                normalized_json(&entry.data),
                timestamp
            ],
        )?;
    }
    for event in &source.events {
        let Some(run_id) = run_ids.get(&event.turn_id) else {
            continue;
        };
        let seq = journal_seq.entry(event.turn_id.clone()).or_insert(0);
        *seq += 1;
        let created_at =
            parse_rfc3339_micros(&event.created_at).unwrap_or(timestamp * 1_000 + *seq);
        let journal_id: u64 = tx.query_row(
            "INSERT INTO event_journal(session_id,run_id,run_seq,model_ordinal,type,schema_version,flags,payload_json,created_at) VALUES (?1,?2,?3,NULL,?4,1,2,?5,?6) RETURNING id",
            params![event.session_id,run_id,*seq,event.kind,normalized_json(&event.payload),created_at],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO journal_outbox(journal_id,run_id,event_seq,published_at) VALUES (?1,?2,?3,?4)",
            params![journal_id,run_id,*seq,timestamp],
        )?;
    }
    for checkpoint in &source.checkpoints {
        let mut value: AgentCheckpoint = serde_json::from_str(&checkpoint.data)?;
        if value.session_id.is_empty() {
            value.session_id = checkpoint.session_id.clone();
        }
        let run_id = run_ids.get(&value.turn_id).cloned().unwrap_or_default();
        tx.execute("INSERT INTO compaction_checkpoints(session_id,run_id,data_json,updated_at) VALUES (?1,?2,?3,?4)", params![checkpoint.session_id,run_id,serde_json::to_string(&value)?,timestamp])?;
    }
    tx.execute("CREATE TABLE IF NOT EXISTS agent_data_migrations(version INTEGER PRIMARY KEY, checksum TEXT NOT NULL, applied_at INTEGER NOT NULL)", [])?;
    tx.execute(
        "INSERT INTO agent_data_migrations(version,checksum,applied_at) VALUES (?1,?2,?3)",
        params![MIGRATION_VERSION, checksum, timestamp],
    )?;
    tx.commit()?;
    Ok(())
}

fn normalized_json(value: &str) -> String {
    parse_json(value)
        .unwrap_or_else(|| Value::String(value.into()))
        .to_string()
}
fn parse_json(value: &str) -> Option<Value> {
    serde_json::from_str(value).ok()
}
fn table_exists(conn: &Connection, table: &str) -> Result<bool, ProductError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )?)
}
fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, ProductError> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}
fn migration_completed(path: &Path, version: i64) -> Result<bool, ProductError> {
    let conn = Connection::open(path)?;
    if !table_exists(&conn, "product_data_migrations")? {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM product_data_migrations WHERE version=?1)",
        [version],
        |row| row.get(0),
    )?)
}
fn ensure_empty_destinations(paths: &MigrationPaths) -> Result<(), ProductError> {
    let product = Connection::open(&paths.product_db)?;
    let sessions: i64 = product.query_row("SELECT COUNT(*) FROM product_sessions", [], |row| {
        row.get(0)
    })?;
    let agent = Connection::open(&paths.agent_db)?;
    let runs: i64 = agent.query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))?;
    let settings_nonempty = if paths.settings_file.exists() {
        let settings: agent_settings::ModelSettings =
            serde_json::from_slice(&std::fs::read(&paths.settings_file)?)?;
        !settings.providers.is_empty() || !settings.enabled_models.is_empty()
    } else {
        false
    };
    let knowledge_nonempty = if table_exists(&product, "knowledge_bases")? {
        let count: i64 =
            product.query_row("SELECT COUNT(*) FROM knowledge_bases", [], |row| row.get(0))?;
        count > 0
    } else {
        false
    };
    if sessions > 0 || runs > 0 || settings_nonempty || knowledge_nonempty {
        return Err(ProductError::Invalid(
            "migration destinations must be empty".into(),
        ));
    }
    Ok(())
}

struct Backups {
    directory: PathBuf,
    product: PathBuf,
    agent: PathBuf,
    settings: Option<PathBuf>,
    knowledge: Option<PathBuf>,
    mcp: Option<PathBuf>,
}
fn create_backups(paths: &MigrationPaths) -> Result<Backups, ProductError> {
    let directory = paths.backup_dir.join(new_id("go-migration"));
    std::fs::create_dir_all(&directory)?;
    for (source, name) in [
        (&paths.work_db, "work.db"),
        (&paths.history_db, "history.db"),
        (&paths.product_db, "product.db"),
        (&paths.agent_db, "agent.db"),
    ] {
        let destination = directory.join(name);
        let conn = Connection::open(source)?;
        conn.execute("VACUUM INTO ?1", [destination.to_string_lossy()])?;
    }
    let settings = if paths.settings_file.exists() {
        let backup = directory.join("settings-default.json");
        std::fs::copy(&paths.settings_file, &backup)?;
        Some(backup)
    } else {
        None
    };
    let knowledge = if knowledge_source_dir(paths) != knowledge_target_dir(paths)
        && knowledge_target_dir(paths).exists()
    {
        let backup = directory.join("knowledge");
        copy_dir_all(&knowledge_target_dir(paths), &backup)?;
        Some(backup)
    } else {
        None
    };
    let mcp =
        if mcp_source_path(paths) != mcp_target_path(paths) && mcp_target_path(paths).is_file() {
            let backup = directory.join("mcp.json");
            std::fs::copy(mcp_target_path(paths), &backup)?;
            Some(backup)
        } else {
            None
        };
    std::fs::create_dir_all(&directory)?;
    Ok(Backups {
        product: directory.join("product.db"),
        agent: directory.join("agent.db"),
        settings,
        knowledge,
        mcp,
        directory,
    })
}
fn restore_destination(path: &Path, backup: &Path) {
    let _ = std::fs::copy(backup, path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}
fn knowledge_source_dir(paths: &MigrationPaths) -> PathBuf {
    paths
        .work_db
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("knowledge")
}
fn knowledge_target_dir(paths: &MigrationPaths) -> PathBuf {
    paths
        .product_db
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("knowledge")
}
fn copy_dir_all(source: &Path, destination: &Path) -> Result<(), ProductError> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let target = destination.join(entry.file_name());
        if path.is_dir() {
            copy_dir_all(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}
fn copy_knowledge_files(source: &SourceData, paths: &MigrationPaths) -> Result<(), ProductError> {
    let from = knowledge_source_dir(paths);
    let to = knowledge_target_dir(paths);
    if from.exists() && from != to {
        copy_dir_all(&from, &to)?;
    }
    std::fs::create_dir_all(&to)?;
    for row in &source.knowledge_docs {
        if row.content.trim().is_empty() {
            continue;
        }
        let rel_path = if row.rel_path.is_empty() {
            format!("{}/{}.md", row.kb_id, row.id)
        } else {
            row.rel_path.clone()
        };
        let target = to.join(&rel_path);
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = if row.content.trim_start().starts_with("---") || row.title.trim().is_empty() {
            row.content.clone()
        } else {
            format!(
                "---\ntitle: {}\n---\n\n{}",
                row.title.trim(),
                row.content.trim_start_matches('\n')
            )
        };
        std::fs::write(target, body)?;
    }
    Ok(())
}
fn restore_knowledge(paths: &MigrationPaths, backup: &Backups) {
    let from = knowledge_source_dir(paths);
    let to = knowledge_target_dir(paths);
    if from == to {
        return;
    }
    if to.exists() {
        let _ = std::fs::remove_dir_all(&to);
    }
    if let Some(knowledge) = &backup.knowledge {
        let _ = copy_dir_all(knowledge, &to);
    }
}

fn restore_mcp(paths: &MigrationPaths, backup: &Backups) {
    if mcp_source_path(paths) == mcp_target_path(paths) {
        return;
    }
    let target = mcp_target_path(paths);
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    if let Some(mcp) = &backup.mcp {
        let _ = std::fs::copy(mcp, &target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> (tempfile::TempDir, MigrationPaths) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        (
            temp,
            MigrationPaths {
                work_db: root.join("work.db"),
                history_db: root.join("history.db"),
                product_db: root.join("product.db"),
                agent_db: root.join("agent.db"),
                settings_file: root.join("settings/default.json"),
                backup_dir: root.join("backups"),
            },
        )
    }
    fn source(paths: &MigrationPaths, checkpoint: &str) {
        let work = Connection::open(&paths.work_db).unwrap();
        work.execute_batch("CREATE TABLE projects(id TEXT PRIMARY KEY,name TEXT,directory TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE sessions(id TEXT PRIMARY KEY,title TEXT,project_id TEXT,agent_id TEXT,model_id TEXT,plan_mode INTEGER,content TEXT,status TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE turns(id TEXT PRIMARY KEY,session_id TEXT,project_id TEXT,agent_id TEXT,status TEXT,goal TEXT,nested INTEGER); CREATE TABLE pending_messages(id TEXT PRIMARY KEY,session_id TEXT,content TEXT,attachments_json TEXT,position INTEGER,status TEXT,agent_id TEXT,model_id TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE approvals(id TEXT PRIMARY KEY,session_id TEXT,turn_id TEXT,tool_name TEXT,summary TEXT,status TEXT,created_at TEXT); CREATE TABLE compaction_checkpoints(session_id TEXT PRIMARY KEY,data TEXT,updated_at TEXT); CREATE TABLE llm_configs(id TEXT PRIMARY KEY,provider TEXT,name TEXT,api_key TEXT,base_url TEXT,default_dialect TEXT,models TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE memories(id TEXT PRIMARY KEY,scope TEXT,scope_id TEXT,key TEXT,content TEXT,updated_at TEXT); CREATE TABLE knowledge_bases(id TEXT PRIMARY KEY,name TEXT,description TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE knowledge_docs(id TEXT PRIMARY KEY,kb_id TEXT,title TEXT,rel_path TEXT,content TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE channel_bindings(id TEXT PRIMARY KEY,channel_type TEXT,account_id TEXT,peer_id TEXT,session_id TEXT,meta_json TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE weixin_accounts(account_id TEXT PRIMARY KEY,token TEXT,base_url TEXT,user_id TEXT,project_id TEXT,sync_buf TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE weixin_bindings(id TEXT PRIMARY KEY,account_id TEXT,peer_user_id TEXT,session_id TEXT,context_token TEXT,meta_json TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE automations(id TEXT PRIMARY KEY,name TEXT,description TEXT,enabled INTEGER,trigger TEXT,schedule TEXT,event_type TEXT,webhook_path TEXT,agent_id TEXT,project_id TEXT,model_id TEXT,prompt TEXT,last_run_at TEXT,next_run_at TEXT,last_turn_id TEXT,last_status TEXT,created_at INTEGER,updated_at INTEGER);").unwrap();
        work.execute("INSERT INTO knowledge_bases VALUES('kb-team','Team KB','shared docs','2026-01-01','2026-01-01')", []).unwrap();
        work.execute("INSERT INTO knowledge_docs VALUES('doc-1','kb-team','Team Guide','kb-team/doc-1.md','','2026-01-01','2026-01-01')", []).unwrap();
        let knowledge_root = paths.work_db.parent().unwrap().join("knowledge/kb-team");
        std::fs::create_dir_all(&knowledge_root).unwrap();
        std::fs::write(
            knowledge_root.join("doc-1.md"),
            "---\ntitle: Team Guide\n---\n\n# Guide\n\nMigrated team knowledge about deployment.",
        )
        .unwrap();
        work.execute(
            "INSERT INTO projects VALUES('p','Project','/tmp/project','2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
        work.execute("INSERT INTO sessions VALUES('s','Session','p','agent','mock/model',0,'goal','completed','2026-01-01','2026-01-01')", []).unwrap();
        work.execute(
            "INSERT INTO turns VALUES('t','s','p','agent','completed','goal',0)",
            [],
        )
        .unwrap();
        work.execute(
            "INSERT INTO turns VALUES('running','s','p','agent','running','unsafe old run',0)",
            [],
        )
        .unwrap();
        work.execute(
            "INSERT INTO llm_configs VALUES('llm-deepseek','openai','DeepSeek','super-secret-key','https://api.example.com/v1','deepseek','[{\"name\":\"chat\",\"enabled\":true,\"protocolDialect\":\"qwen\"},{\"name\":\"disabled\",\"enabled\":false}]','2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
        work.execute(
            "INSERT INTO channel_bindings VALUES('chbind-1','wecom','bot-1','u1','s','{\"project_id\":\"p\"}','2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
        work.execute(
            "INSERT INTO weixin_accounts VALUES('bot_im','wx-token','https://ilink.example','wx-user','p','buf','2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
        work.execute(
            "INSERT INTO weixin_bindings VALUES('wxbind-1','bot_im','wx-peer','s','ctx-1','{\"project_id\":\"p\"}','2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
        work.execute(
            "INSERT INTO memories VALUES('memory','project','p','style','tabs','2026-01-01')",
            [],
        )
        .unwrap();
        work.execute("INSERT INTO pending_messages VALUES('pending','s','next','[]',1,'queued','','','2026-01-01','2026-01-01')", []).unwrap();
        work.execute("INSERT INTO approvals VALUES('approval','s','t','write','write','approved','2026-01-01')", []).unwrap();
        work.execute(
            "INSERT INTO compaction_checkpoints VALUES('s',?1,'2026-01-01')",
            [checkpoint],
        )
        .unwrap();
        work.execute(
            "INSERT INTO automations VALUES('auto-1','Nightly','desc',1,'schedule','0 9 * * *','','/hooks/nightly','team','p','openai/gpt','hello','2026-01-02T00:00:00Z','2026-01-03T00:00:00Z','t','completed',1767225600,1767225600)",
            [],
        )
        .unwrap();
        let mcp_source_dir = paths.work_db.parent().unwrap().join("data");
        std::fs::create_dir_all(&mcp_source_dir).unwrap();
        std::fs::write(
            mcp_source_dir.join("mcp.json"),
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"demo":{"type":"stdio","command":"echo","args":"hi"}}}"#,
        )
        .unwrap();
        let history = Connection::open(&paths.history_db).unwrap();
        history.execute_batch("CREATE TABLE turn_log_entries(id INTEGER PRIMARY KEY,turn_id TEXT,seq INTEGER,type TEXT,data TEXT,created_at TEXT); CREATE TABLE stream_events(id INTEGER PRIMARY KEY,session_id TEXT,turn_id TEXT,seq INTEGER,type TEXT,payload TEXT,created_at TEXT); CREATE TABLE file_changes(id INTEGER PRIMARY KEY,session_id TEXT,project_id TEXT,seq INTEGER,turn_id TEXT,call_id TEXT,tool TEXT,path TEXT,op TEXT,at TEXT,diff TEXT,bytes INTEGER,created_at TEXT);").unwrap();
        history.execute("INSERT INTO turn_log_entries VALUES(1,'t',1,'user','{\"content\":\"goal\"}','2026-01-01')", []).unwrap();
        history.execute("INSERT INTO file_changes VALUES(1,'s','p',1,'t','call','write','a.txt','create','2026-01-01','',3,'2026-01-01')", []).unwrap();
        history.execute("INSERT INTO stream_events VALUES(1,'s','t',1,'report','{\"status\":\"done\",\"summary\":\"done\",\"confidence\":0.8,\"stepsUsed\":1}','2026-01-01')", []).unwrap();
    }

    #[test]
    fn migration_imports_core_history_is_idempotent_and_acked() {
        let (_temp, paths) = paths();
        source(
            &paths,
            "{\"sessionId\":\"s\",\"turnId\":\"t\",\"summary\":\"checkpoint\",\"turnCount\":1}",
        );
        let inspected = inspect(&paths).unwrap();
        assert_eq!(inspected.sessions, 1);
        assert_eq!(inspected.knowledge_bases, 1);
        assert_eq!(inspected.knowledge_docs, 1);
        assert_eq!(inspected.automations, 1);
        assert_eq!(inspected.mcp_servers, 1);
        let report = migrate(&paths).unwrap();
        assert_eq!(report.knowledge_bases, 1);
        assert_eq!(report.knowledge_docs, 1);
        assert_eq!(report.turns, 2);
        assert_eq!(report.providers, 1);
        assert_eq!(report.memories, 1);
        assert_eq!(report.automations, 1);
        assert_eq!(report.mcp_servers, 1);
        assert_eq!(report.file_changes, 1);
        assert_eq!(report.enabled_models, 1);
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("dialect override")));
        assert_eq!(report.stream_events, 1);
        assert!(Path::new(&report.backup_dir).join("work.db").is_file());
        let products = ProductStore::open(&paths.product_db).unwrap();
        assert_eq!(products.session("s").unwrap().title, "Session");
        let turns = products.list_turns("s").unwrap();
        assert_eq!(
            turns
                .iter()
                .find(|turn| turn.id == "t")
                .unwrap()
                .agent_run_id,
            "migrated-run-t"
        );
        assert_eq!(products.turn("running").unwrap().status, "failed");
        assert_eq!(
            products
                .memory_by_key("project", "p", "style")
                .unwrap()
                .unwrap()
                .content,
            "tabs"
        );
        assert_eq!(products.file_changes("s", "", 0).unwrap()[0].path, "a.txt");
        assert_eq!(products.list_pending("s").unwrap().len(), 1);
        assert_eq!(
            products.approval("approval").unwrap().agent_run_id,
            "migrated-run-t"
        );
        let agent = agent_store::SqliteRunStore::open(&paths.agent_db).unwrap();
        assert_eq!(agent.model_history("migrated-run-t").unwrap().len(), 1);
        assert_eq!(agent.journal("migrated-run-t", 0).unwrap().len(), 1);
        assert!(agent.pending_outbox().unwrap().is_empty());
        assert_eq!(
            agent.checkpoint("s").unwrap().unwrap().summary,
            "checkpoint"
        );
        assert!(agent
            .get("migrated-run-running")
            .unwrap()
            .result
            .unwrap()
            .summary
            .contains("not resumed"));
        let settings_text = std::fs::read_to_string(&paths.settings_file).unwrap();
        assert!(!settings_text.contains("super-secret-key"));
        let settings: agent_settings::ModelSettings = serde_json::from_str(&settings_text).unwrap();
        assert_eq!(
            settings.providers["deepseek"].secret_ref.as_deref(),
            Some("llm_config:llm-deepseek")
        );
        assert_eq!(
            settings.providers["deepseek"].dialect.as_deref(),
            Some("deepseek")
        );
        assert!(settings.enabled_models.contains("deepseek/chat"));
        let knowledge_dir = paths.product_db.parent().unwrap().join("knowledge");
        let knowledge = crate::knowledge::KnowledgeManager::open(
            &paths.product_db,
            &knowledge_dir,
            crate::knowledge::KnowledgeConfig::default(),
        )
        .unwrap();
        let bases = knowledge.list_bases().unwrap();
        let team = bases
            .iter()
            .find(|base| base.id == "kb-team")
            .expect("migrated knowledge base");
        assert_eq!(team.document_count, 1);
        assert_eq!(knowledge.list_docs("kb-team").unwrap().len(), 1);
        assert!(!knowledge
            .search(&["kb-team".to_string()], "deployment", 3)
            .is_empty());
        let product_store = ProductStore::open(&paths.product_db).unwrap();
        let binding = product_store
            .channel_binding("wecom", "bot-1", "u1")
            .unwrap()
            .expect("migrated channel binding");
        assert_eq!(binding.session_id, "s");
        assert_eq!(
            binding.meta.get("project_id").map(String::as_str),
            Some("p")
        );
        let account = product_store
            .weixin_account("bot_im")
            .unwrap()
            .expect("migrated weixin account");
        assert_eq!(account.project_id, "p");
        assert_eq!(account.sync_buf, "buf");
        let wx_binding = product_store
            .weixin_binding("bot_im", "wx-peer")
            .unwrap()
            .expect("migrated weixin binding");
        assert_eq!(wx_binding.context_token, "ctx-1");
        assert_eq!(wx_binding.session_id, "s");
        let automations = crate::automations::AutomationManager::open(&paths.product_db)
            .unwrap()
            .list()
            .unwrap();
        assert_eq!(automations.len(), 1);
        assert_eq!(automations[0].id, "auto-1");
        assert_eq!(automations[0].name, "Nightly");
        assert!(automations[0].enabled);
        assert_eq!(automations[0].trigger, "schedule");
        assert_eq!(automations[0].schedule, "0 9 * * *");
        assert_eq!(automations[0].agent_id, "team");
        assert_eq!(automations[0].project_id, "p");
        assert_eq!(automations[0].last_status, "completed");
        assert!(automations[0].created_at.starts_with("2026-01-01T00:00:00"));
        assert_eq!(automations[0].updated_at, "2026-01-01T00:00:00Z");
        let target_mcp = paths.product_db.parent().unwrap().join("mcp.json");
        let migrated_mcp: Value =
            serde_json::from_str(&std::fs::read_to_string(&target_mcp).unwrap()).unwrap();
        assert!(migrated_mcp["mcpServers"]["demo"].is_object());
        assert!(migrate(&paths).unwrap().already_migrated);
    }

    #[test]
    fn migration_v1_upgrade_imports_automations_without_rejecting_nonempty_destinations() {
        let (_temp, paths) = paths();
        source(
            &paths,
            r#"{"sessionId":"s","turnId":"t","summary":"checkpoint","turnCount":1}"#,
        );
        migrate(&paths).unwrap();
        // Simulate a database migrated by the previous v1 migration (before automations existed).
        let product = Connection::open(&paths.product_db).unwrap();
        product
            .execute("DELETE FROM product_data_migrations WHERE version=2", [])
            .unwrap();
        product
            .execute(
                "INSERT INTO product_data_migrations(version,checksum,applied_at) VALUES (1,'old-checksum','2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        product
            .execute("DELETE FROM product_automations", [])
            .unwrap();
        drop(product);
        std::fs::remove_file(paths.product_db.parent().unwrap().join("mcp.json")).unwrap();
        let work = Connection::open(&paths.work_db).unwrap();
        work.execute(
            "INSERT INTO automations VALUES('auto-2','Weekly','second',0,'manual','','','','','','','world','','','','',1767312000,1767312000)",
            [],
        )
        .unwrap();
        let upgraded = migrate(&paths).unwrap();
        assert!(!upgraded.already_migrated);
        assert_eq!(upgraded.version, MIGRATION_VERSION);
        assert_eq!(upgraded.automations, 2);
        assert!(Path::new(&upgraded.backup_dir).join("product.db").is_file());
        let automations = crate::automations::AutomationManager::open(&paths.product_db)
            .unwrap()
            .list()
            .unwrap();
        assert_eq!(automations.len(), 2);
        assert!(automations.iter().any(|item| item.id == "auto-1"));
        assert!(automations.iter().any(|item| item.id == "auto-2"));
        assert!(paths
            .product_db
            .parent()
            .unwrap()
            .join("mcp.json")
            .is_file());
        let product = Connection::open(&paths.product_db).unwrap();
        let has_v2: bool = product
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM product_data_migrations WHERE version=?1)",
                [MIGRATION_VERSION],
                |row| row.get(0),
            )
            .unwrap();
        assert!(has_v2);
        assert!(migrate(&paths).unwrap().already_migrated);
    }

    #[test]
    fn failed_agent_import_rolls_back_product_destination() {
        let (_temp, paths) = paths();
        source(&paths, "not-json");
        let error = migrate(&paths).unwrap_err().to_string();
        assert!(error.contains("rolled back"));
        let products = ProductStore::open(&paths.product_db).unwrap();
        assert!(products.session("s").is_err());
        let agent = agent_store::SqliteRunStore::open(&paths.agent_db).unwrap();
        assert!(agent.list_runs().unwrap().is_empty());
        assert!(!paths.settings_file.exists());
        assert!(!paths.product_db.parent().unwrap().join("mcp.json").exists());
    }
}
