use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent};
use model_client::Tool;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TableRow {
    pub scope: String,
    pub scope_id: String,
    pub table: String,
    pub key: String,
    pub data: Map<String, Value>,
    pub created_at: String,
    pub updated_at: String,
    pub revision: u64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TableInfo {
    pub scope: String,
    pub scope_id: String,
    pub table: String,
    pub count: u64,
}
#[derive(Debug, Clone, Default)]
pub struct TableQuery {
    pub scope: String,
    pub scope_id: String,
    pub table: String,
    pub filter: Map<String, Value>,
    pub order: String,
    pub limit: usize,
    pub offset: usize,
}
#[derive(Debug, thiserror::Error)]
pub enum TableStoreError {
    #[error("row not found")]
    NotFound(String, String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("table sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("table JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TableWriteOptions {
    pub merge: bool,
    pub base_revision: Option<u64>,
}

pub struct TableStore {
    conn: Mutex<Connection>,
}
impl TableStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, TableStoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| rusqlite::Error::InvalidPath(error.to_string().into()))?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }
    pub fn in_memory() -> Result<Self, TableStoreError> {
        Self::init(Connection::open_in_memory()?)
    }
    fn init(conn: Connection) -> Result<Self, TableStoreError> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS store_rows (scope TEXT NOT NULL, scope_id TEXT NOT NULL, table_name TEXT NOT NULL, row_key TEXT NOT NULL, data TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1, PRIMARY KEY(scope, scope_id, table_name, row_key));",
        )?;
        let has_revision = conn
            .prepare("PRAGMA table_info(store_rows)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .any(|name| name == "revision");
        if !has_revision {
            conn.execute_batch(
                "ALTER TABLE store_rows ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;",
            )?;
        }
        // Early Rust builds used a private table_rows/data_json schema. Move
        // those rows into Go's store_rows schema so both engines share one DB.
        let legacy_exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='table_rows')",
            [],
            |row| row.get(0),
        )?;
        if legacy_exists {
            conn.execute_batch(
                "INSERT OR IGNORE INTO store_rows(scope, scope_id, table_name, row_key, data, created_at, updated_at) SELECT scope, scope_id, table_name, key, data_json, created_at, updated_at FROM table_rows; DROP TABLE table_rows;",
            )?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }
    pub fn upsert(
        &self,
        scope: &str,
        scope_id: &str,
        table: &str,
        key: &str,
        data: Map<String, Value>,
        merge: bool,
    ) -> Result<TableRow, TableStoreError> {
        self.upsert_cas(
            scope,
            scope_id,
            table,
            key,
            data,
            TableWriteOptions {
                merge,
                base_revision: None,
            },
        )
    }

    pub fn upsert_cas(
        &self,
        scope: &str,
        scope_id: &str,
        table: &str,
        key: &str,
        data: Map<String, Value>,
        options: TableWriteOptions,
    ) -> Result<TableRow, TableStoreError> {
        let TableWriteOptions {
            merge,
            base_revision,
        } = options;
        validate_scope(scope, scope_id)?;
        validate_table(table)?;
        validate_row_key(key)?;
        let conn = self.conn.lock().expect("table store lock");
        let existing = conn
            .query_row(
                "SELECT scope, scope_id, table_name, row_key, data, created_at, updated_at, revision FROM store_rows WHERE scope = ?1 AND scope_id = ?2 AND table_name = ?3 AND row_key = ?4",
                params![scope, scope_id, table, key],
                row_from_sql,
            )
            .optional()?;
        if let Some(expected) = base_revision {
            let current = existing.as_ref().ok_or_else(|| {
                TableStoreError::Conflict(format!("row changed or was deleted: {table}/{key}"))
            })?;
            if current.revision != expected {
                return Err(TableStoreError::Conflict(format!(
                    "row revision conflict: {table}/{key}"
                )));
            }
        }
        let data = if merge {
            let mut merged = existing
                .as_ref()
                .map(|row| row.data.clone())
                .unwrap_or_default();
            merged.extend(data);
            merged
        } else {
            data
        };
        let raw = serde_json::to_vec(&data)?;
        if raw.len() > 65_536 {
            return Err(TableStoreError::Invalid(
                "table_store_quota_exceeded: max_row_bytes=65536".into(),
            ));
        }
        let timestamp = crate::product::now();
        let created_at = existing
            .as_ref()
            .map(|row| row.created_at.clone())
            .unwrap_or_else(|| timestamp.clone());
        conn.execute(
            "INSERT INTO store_rows(scope, scope_id, table_name, row_key, data, created_at, updated_at, revision) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1) ON CONFLICT(scope, scope_id, table_name, row_key) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at, revision = store_rows.revision + 1",
            params![scope, scope_id, table, key, serde_json::to_string(&data)?, created_at, timestamp],
        )?;
        drop(conn);
        self.get(scope, scope_id, table, key)
    }
    pub fn get(
        &self,
        scope: &str,
        scope_id: &str,
        table: &str,
        key: &str,
    ) -> Result<TableRow, TableStoreError> {
        validate_identity(scope, scope_id, table, key)?;
        let conn = self.conn.lock().expect("table store lock");
        conn.query_row(
            "SELECT scope, scope_id, table_name, row_key, data, created_at, updated_at, revision FROM store_rows WHERE scope = ?1 AND scope_id = ?2 AND table_name = ?3 AND row_key = ?4",
            params![scope, scope_id, table, key],
            row_from_sql,
        )
        .optional()?
        .ok_or_else(|| TableStoreError::NotFound(table.into(), key.into()))
    }
    pub fn query(&self, query: &TableQuery) -> Result<Vec<TableRow>, TableStoreError> {
        validate_scope(&query.scope, &query.scope_id)?;
        validate_table(&query.table)?;
        let conn = self.conn.lock().expect("table store lock");
        let mut statement = conn.prepare(
            "SELECT scope, scope_id, table_name, row_key, data, created_at, updated_at, revision FROM store_rows WHERE scope = ?1 AND scope_id = ?2 AND table_name = ?3",
        )?;
        let rows = statement.query_map(
            params![query.scope, query.scope_id, query.table],
            row_from_sql,
        )?;
        let mut rows = rows.collect::<Result<Vec<_>, _>>()?;
        rows.retain(|row| {
            query
                .filter
                .iter()
                .all(|(key, value)| row.data.get(key) == Some(value))
        });
        match query.order.trim().to_ascii_lowercase().as_str() {
            "" | "updated_at_desc" => rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at)),
            "updated_at_asc" => rows.sort_by(|a, b| a.updated_at.cmp(&b.updated_at)),
            "key_asc" => rows.sort_by(|a, b| a.key.cmp(&b.key)),
            "key_desc" => rows.sort_by(|a, b| b.key.cmp(&a.key)),
            _ => {
                return Err(TableStoreError::Invalid(
                    "order must be updated_at_desc, updated_at_asc, key_asc, or key_desc".into(),
                ))
            }
        }
        let limit = query.limit.clamp(1, 200);
        Ok(rows.into_iter().skip(query.offset).take(limit).collect())
    }
    pub fn delete(
        &self,
        scope: &str,
        scope_id: &str,
        table: &str,
        key: &str,
    ) -> Result<(), TableStoreError> {
        validate_identity(scope, scope_id, table, key)?;
        let changed = self.conn.lock().expect("table store lock").execute(
            "DELETE FROM store_rows WHERE scope = ?1 AND scope_id = ?2 AND table_name = ?3 AND row_key = ?4",
            params![scope, scope_id, table, key],
        )?;
        if changed == 0 {
            return Err(TableStoreError::NotFound(table.into(), key.into()));
        }
        Ok(())
    }
    pub fn list_tables(
        &self,
        refs: &[(String, String)],
    ) -> Result<Vec<TableInfo>, TableStoreError> {
        let conn = self.conn.lock().expect("table store lock");
        let mut output = vec![];
        for (scope, scope_id) in refs {
            validate_scope(scope, scope_id)?;
            let mut statement = conn.prepare(
                "SELECT table_name, COUNT(*) FROM store_rows WHERE scope = ?1 AND scope_id = ?2 GROUP BY table_name ORDER BY table_name",
            )?;
            let rows = statement.query_map(params![scope, scope_id], |row| {
                Ok(TableInfo {
                    scope: scope.clone(),
                    scope_id: scope_id.clone(),
                    table: row.get(0)?,
                    count: row.get(1)?,
                })
            })?;
            output.extend(rows.collect::<Result<Vec<_>, _>>()?);
        }
        Ok(output)
    }
}

#[derive(Debug, Clone, Copy)]
enum TableOperation {
    Upsert,
    Get,
    Query,
    Delete,
    List,
}
struct TableToolHandler {
    operation: TableOperation,
    store: Arc<TableStore>,
}
#[async_trait]
impl ToolHandler for TableToolHandler {
    fn name(&self) -> &str {
        match self.operation {
            TableOperation::Upsert => "table_upsert",
            TableOperation::Get => "table_get",
            TableOperation::Query => "table_query",
            TableOperation::Delete => "table_delete",
            TableOperation::List => "table_list",
        }
    }
    fn describe(&self, arguments: &Value) -> String {
        let table = string_arg(arguments, "table");
        let key = string_arg(arguments, "key");
        match (self.operation, table.is_empty(), key.is_empty()) {
            (TableOperation::Upsert, false, false) => format!("table_upsert {table}/{key}"),
            (TableOperation::Upsert, false, true) => format!("table_upsert {table}"),
            (TableOperation::Get | TableOperation::Delete, false, false) => {
                format!("{} {table}/{key}", self.name())
            }
            (TableOperation::Query, false, _) => format!("table_query {table}"),
            (TableOperation::List, _, _) if !string_arg(arguments, "scope").is_empty() => {
                format!("table_list {}", string_arg(arguments, "scope"))
            }
            _ => self.name().into(),
        }
    }
    fn schema(&self) -> Tool {
        let (required, properties) = match self.operation {
            TableOperation::Upsert => (
                vec!["scope", "table", "key", "data"],
                json!({
                    "scope":{"type":"string","enum":["user","project","agent"]},"table":{"type":"string"},"key":{"type":"string"},
                    "data":{"type":"object","additionalProperties":true},"mode":{"type":"string","enum":["replace","merge"]},
                "baseRevision":{"type":"integer","minimum":1,"description":"Revision returned by table_get/table_query; required by revision-safe workflows before overwriting an existing row."}
                }),
            ),
            TableOperation::Get | TableOperation::Delete => (
                vec!["scope", "table", "key"],
                json!({
                    "scope":{"type":"string","enum":["user","project","agent"]},"table":{"type":"string"},"key":{"type":"string"}
                }),
            ),
            TableOperation::Query => (
                vec!["scope", "table"],
                json!({
                    "scope":{"type":"string","enum":["user","project","agent"]},"table":{"type":"string"},
                    "filter":{"type":"object","additionalProperties":true},
                    "order":{"type":"string","enum":["updated_at_desc","updated_at_asc","key_asc","key_desc"]},
                    "limit":{"type":"integer"},"offset":{"type":"integer"}
                }),
            ),
            TableOperation::List => (
                vec![],
                json!({"scope":{"type":"string","enum":["user","project","agent"]}}),
            ),
        };
        Tool {
            name: self.name().into(),
            description: Some(format!(
                "{} with scoped, schema-free JSON rows",
                self.name()
            )),
            parameters: json!({"type":"object","properties":properties,"required":required}),
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let content = match self.operation {
            TableOperation::Upsert => {
                let (scope, scope_id) = resolve_scope(&arguments, context)?;
                let table = required_arg(&arguments, "table")?;
                let key = required_arg(&arguments, "key")?;
                let data = arguments
                    .get("data")
                    .and_then(Value::as_object)
                    .cloned()
                    .ok_or_else(|| RunError::Tool("data must be a JSON object".into()))?;
                let mut mode = string_arg(&arguments, "mode").trim().to_lowercase();
                if mode.is_empty() {
                    mode = "replace".into();
                }
                let merge = mode == "merge";
                if !matches!(mode.as_str(), "replace" | "merge") {
                    return Err(RunError::Tool("mode must be replace or merge".into()));
                }
                let row = self
                    .store
                    .upsert_cas(
                        &scope,
                        &scope_id,
                        &table,
                        &key,
                        data,
                        TableWriteOptions {
                            merge,
                            base_revision: arguments.get("baseRevision").and_then(Value::as_u64),
                        },
                    )
                    .map_err(tool_error)?;
                Value::Object(
                    [
                        ("ok".to_string(), json!(true)),
                        ("table".to_string(), json!(row.table)),
                        ("key".to_string(), json!(row.key)),
                        ("scope".to_string(), json!(row.scope)),
                        (
                            "bytes".to_string(),
                            json!(serde_json::to_vec(&row.data).unwrap_or_default().len()),
                        ),
                        ("mode".to_string(), json!(mode)),
                        ("revision".to_string(), json!(row.revision)),
                    ]
                    .into_iter()
                    .collect(),
                )
            }
            TableOperation::Get => {
                let (scope, scope_id) = resolve_scope(&arguments, context)?;
                let row = self
                    .store
                    .get(
                        &scope,
                        &scope_id,
                        &required_arg(&arguments, "table")?,
                        &required_arg(&arguments, "key")?,
                    )
                    .map_err(tool_error)?;
                Value::Array(vec![encode_tool_row(row)])
            }
            TableOperation::Query => {
                let (scope, scope_id) = resolve_scope(&arguments, context)?;
                let table = required_arg(&arguments, "table")?;
                let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                let rows = self
                    .store
                    .query(&TableQuery {
                        scope,
                        scope_id,
                        table: table.clone(),
                        filter: arguments
                            .get("filter")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default(),
                        order: string_arg(&arguments, "order"),
                        limit,
                        offset: arguments.get("offset").and_then(Value::as_u64).unwrap_or(0)
                            as usize,
                    })
                    .map_err(tool_error)?;
                let truncated = rows.len() >= limit;
                let mut payload = Map::new();
                payload.insert("table".into(), json!(table));
                payload.insert("count".into(), json!(rows.len()));
                payload.insert("truncated".into(), json!(truncated));
                payload.insert(
                    "rows".into(),
                    Value::Array(rows.into_iter().map(encode_tool_row).collect()),
                );
                Value::Object(payload)
            }
            TableOperation::Delete => {
                let (scope, scope_id) = resolve_scope(&arguments, context)?;
                let table = required_arg(&arguments, "table")?;
                let key = required_arg(&arguments, "key")?;
                self.store
                    .delete(&scope, &scope_id, &table, &key)
                    .map_err(tool_error)?;
                json!({"ok":true,"table":table,"key":key,"scope":scope})
            }
            TableOperation::List => {
                let filter = string_arg(&arguments, "scope");
                let mut refs = vec![("user".into(), "default".into())];
                if !context.project_id.is_empty() {
                    refs.push(("project".into(), context.project_id.clone()));
                }
                if !context.agent_id.is_empty() {
                    refs.push(("agent".into(), context.agent_id.clone()));
                }
                refs.retain(|(scope, _)| filter.is_empty() || scope == &filter);
                let infos = self.store.list_tables(&refs).map_err(tool_error)?;
                json!(infos
                    .into_iter()
                    .map(|info| json!({"scope":info.scope,"table":info.table,"count":info.count}))
                    .collect::<Vec<_>>())
            }
        };
        let (content, meta) = match self.operation {
            TableOperation::Upsert | TableOperation::Delete => {
                let ordered = sort_object_keys(&content);
                let content = serde_json::to_string(&ordered).unwrap_or_default();
                (content, ordered)
            }
            TableOperation::Get => {
                let content = serde_json::to_string(&content).unwrap_or_default();
                let meta = json!({"count": 1, "truncated": false});
                (content, meta)
            }
            TableOperation::Query => {
                let ordered = sort_object_keys(&content);
                let content = serde_json::to_string(&ordered).unwrap_or_default();
                (content, ordered)
            }
            TableOperation::List => {
                let content = serde_json::to_string(&content).unwrap_or_default();
                let count = content
                    .parse::<Value>()
                    .ok()
                    .and_then(|v| v.as_array().map(Vec::len))
                    .unwrap_or(0);
                (content, json!({"count": count}))
            }
        };
        Ok(ToolResult {
            content,
            parts: vec![],
            meta,
        })
    }
}

pub fn table_tool_ids() -> Vec<String> {
    [
        "table_upsert",
        "table_get",
        "table_query",
        "table_delete",
        "table_list",
    ]
    .map(String::from)
    .into()
}
pub fn register_table_tools(
    agent: &EmbeddedAgent,
    store: Arc<TableStore>,
) -> Result<(), AgentError> {
    for operation in [
        TableOperation::Upsert,
        TableOperation::Get,
        TableOperation::Query,
        TableOperation::Delete,
        TableOperation::List,
    ] {
        let handler = Arc::new(TableToolHandler {
            operation,
            store: store.clone(),
        });
        let name = handler.name().to_owned();
        crate::tool_schemas::register_tool(
            agent,
            agent_tool_registry::ToolDescriptor {
                id: name.clone(),
                name: name.clone(),
                description: name.clone(),
                parameters: handler.schema().parameters,
                risk_level: "low".into(),
                kind: if matches!(name.as_str(), "table_upsert" | "table_delete") {
                    agent_core::ToolKind::Write
                } else {
                    agent_core::ToolKind::Read
                },
                access: vec![agent_core::ToolAccess::ExternalState],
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

fn row_from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<TableRow> {
    let data: String = row.get(4)?;
    Ok(TableRow {
        scope: row.get(0)?,
        scope_id: row.get(1)?,
        table: row.get(2)?,
        key: row.get(3)?,
        data: serde_json::from_str(&data).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
        revision: row.get(7)?,
    })
}
fn format_table_updated_at(value: &str) -> String {
    OffsetDateTime::parse(value, &Rfc3339)
        .map(|dt| {
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                dt.year(),
                u8::from(dt.month()),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        })
        .unwrap_or_else(|_| value.to_string())
}
fn encode_tool_row(row: TableRow) -> Value {
    json!({
        "key": row.key,
        "data": canonicalize(&Value::Object(row.data)),
        "updated_at": format_table_updated_at(&row.updated_at),
        "revision": row.revision,
    })
}
fn canonicalize(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for key in keys {
                out.insert(key.clone(), canonicalize(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize).collect()),
        other => other.clone(),
    }
}
fn sort_object_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for key in keys {
                out.insert(key.clone(), map[key].clone());
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}
fn resolve_scope(arguments: &Value, context: &ToolContext) -> Result<(String, String), RunError> {
    match string_arg(arguments, "scope").as_str() {
        "user" => Ok(("user".into(), "default".into())),
        "project" => {
            if context.project_id.is_empty() {
                Err(RunError::Tool("project_id is required".into()))
            } else {
                Ok(("project".into(), context.project_id.clone()))
            }
        }
        "agent" => {
            if context.agent_id.is_empty() {
                Err(RunError::Tool("agent_id is required".into()))
            } else {
                Ok(("agent".into(), context.agent_id.clone()))
            }
        }
        _ => Err(RunError::Tool(
            "scope must be user, project, or agent".into(),
        )),
    }
}
fn required_arg(arguments: &Value, key: &str) -> Result<String, RunError> {
    let value = string_arg(arguments, key);
    if value.is_empty() {
        Err(RunError::Tool(format!("{key} is required")))
    } else {
        Ok(value)
    }
}
fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .into()
}
fn validate_scope(scope: &str, scope_id: &str) -> Result<(), TableStoreError> {
    if !matches!(scope, "user" | "project" | "agent") {
        return Err(TableStoreError::Invalid(
            "scope must be user, project, or agent".into(),
        ));
    }
    if scope_id.trim().is_empty() {
        return Err(TableStoreError::Invalid("scope_id is required".into()));
    }
    Ok(())
}
fn validate_table(table: &str) -> Result<(), TableStoreError> {
    let table = table.trim();
    if table.is_empty() {
        return Err(TableStoreError::Invalid("table is required".into()));
    }
    if table.len() > 64 {
        return Err(TableStoreError::Invalid(
            "table name too long (max 64)".into(),
        ));
    }
    let mut bytes = table.bytes();
    if !bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        || !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.'))
        || table.contains("..")
        || table.ends_with('.')
    {
        return Err(TableStoreError::Invalid(
            "table must match [a-z][a-z0-9_.]{0,63} without empty segments".into(),
        ));
    }
    Ok(())
}
fn validate_row_key(key: &str) -> Result<(), TableStoreError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(TableStoreError::Invalid("key is required".into()));
    }
    if key.len() > 256 {
        return Err(TableStoreError::Invalid("key too long (max 256)".into()));
    }
    if key.contains(' ') {
        return Err(TableStoreError::Invalid(
            "key must not contain null bytes".into(),
        ));
    }
    Ok(())
}
fn validate_identity(
    scope: &str,
    scope_id: &str,
    table: &str,
    key: &str,
) -> Result<(), TableStoreError> {
    validate_scope(scope, scope_id)?;
    validate_table(table)?;
    validate_row_key(key)?;
    Ok(())
}
fn tool_error(error: TableStoreError) -> RunError {
    RunError::Tool(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::SubmitRun;
    use agent_runtime::trace::TraceChatProvider;
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use danmo_agent::{ProviderPreparation, RunProviderFactory};

    #[test]
    fn store_supports_merge_filter_order_and_delete() {
        let store = TableStore::in_memory().unwrap();
        store
            .upsert(
                "project",
                "p1",
                "notes",
                "k1",
                Map::from_iter([("a".into(), json!(1))]),
                false,
            )
            .unwrap();
        store
            .upsert(
                "project",
                "p1",
                "notes",
                "k1",
                Map::from_iter([("b".into(), json!(2))]),
                true,
            )
            .unwrap();
        let row = store.get("project", "p1", "notes", "k1").unwrap();
        assert_eq!(row.data["a"], 1);
        assert_eq!(row.data["b"], 2);
        let rows = store
            .query(&TableQuery {
                scope: "project".into(),
                scope_id: "p1".into(),
                table: "notes".into(),
                filter: Map::from_iter([("a".into(), json!(1))]),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            store
                .list_tables(&[("project".into(), "p1".into())])
                .unwrap()[0]
                .count,
            1
        );
        store.delete("project", "p1", "notes", "k1").unwrap();
        assert!(store.get("project", "p1", "notes", "k1").is_err());
    }

    #[test]
    fn revisioned_plugin_rows_reject_stale_updates() {
        let store = TableStore::in_memory().unwrap();
        let created = store
            .upsert_cas(
                "project",
                "p1",
                "novel.chapters",
                "chapter-1",
                Map::from_iter([("title".into(), json!("One"))]),
                TableWriteOptions::default(),
            )
            .unwrap();
        assert_eq!(created.revision, 1);
        let stale = store
            .upsert_cas(
                "project",
                "p1",
                "novel.chapters",
                "chapter-1",
                Map::from_iter([("title".into(), json!("Stale"))]),
                TableWriteOptions {
                    base_revision: Some(99),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(stale, TableStoreError::Conflict(_)));
        let updated = store
            .upsert_cas(
                "project",
                "p1",
                "novel.chapters",
                "chapter-1",
                Map::from_iter([("title".into(), json!("Two"))]),
                TableWriteOptions {
                    base_revision: Some(created.revision),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.data["title"], "Two");
    }

    #[test]
    fn opens_go_store_rows_schema_and_migrates_legacy_rust_rows() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("store.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                r#"CREATE TABLE store_rows(scope TEXT NOT NULL, scope_id TEXT NOT NULL, table_name TEXT NOT NULL, row_key TEXT NOT NULL, data TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY(scope, scope_id, table_name, row_key)); INSERT INTO store_rows VALUES('user','default','notes','go-key','{"from":"go"}','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'); CREATE TABLE table_rows(scope TEXT NOT NULL, scope_id TEXT NOT NULL, table_name TEXT NOT NULL, key TEXT NOT NULL, data_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, PRIMARY KEY(scope, scope_id, table_name, key)); INSERT INTO table_rows VALUES('user','default','notes','old-key','{"from":"rust"}','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');"#,
            )
            .unwrap();
        }
        let store = TableStore::open(&path).unwrap();
        assert_eq!(
            store
                .get("user", "default", "notes", "go-key")
                .unwrap()
                .data["from"],
            "go"
        );
        assert_eq!(
            store
                .get("user", "default", "notes", "old-key")
                .unwrap()
                .data["from"],
            "rust"
        );
        let conn = Connection::open(&path).unwrap();
        let legacy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='table_rows'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(legacy, 0);
    }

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
    async fn agent_table_tools_receive_project_scope_and_execute_locally() {
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "upsert-id",
                    "table_upsert",
                    json!({
                        "scope":"project","table":"notes","key":"k1","data":{"answer":42}
                    }),
                )],
                ..Default::default()
            },
            model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "get-id",
                    "table_get",
                    json!({
                        "scope":"project","table":"notes","key":"k1"
                    }),
                )],
                ..Default::default()
            },
            TraceChatProvider::text("done"),
        ]));
        let store = Arc::new(TableStore::in_memory().unwrap());
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(ToolCatalog::default()),
        );
        register_table_tools(&agent, store.clone()).unwrap();
        let result = agent
            .submit_and_wait(SubmitRun {
                command_id: "table-run".into(),
                external_session_id: "session-1".into(),
                external_turn_id: "turn-1".into(),
                agent_id: "agent-1".into(),
                model: agent_core::ModelSelection {
                    provider_config_id: "mock".into(),
                    model_id: "mock/model".into(),
                    scope: String::new(),
                },
                project_id: "p1".into(),
                goal: "save and read".into(),
                max_steps: 5,
                tool_grants: table_tool_ids(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(
            store.get("project", "p1", "notes", "k1").unwrap().data["answer"],
            42
        );
        let events = agent.journal(&result.run_id, 0).unwrap();
        assert!(events.iter().any(|event| event.kind == "tool_result"
            && event.payload["output"].to_string().contains("42")));
    }
}
