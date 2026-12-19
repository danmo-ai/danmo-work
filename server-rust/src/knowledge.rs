use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolHandler, ToolResult};
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent};
use llm_client::Tool;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::agents::AgentManager;

pub const DEFAULT_KNOWLEDGE_BASE_ID: &str = "kb-default";
const DEFAULT_SEARCH_TOP_K: usize = 3;
const DEFAULT_CHAPTER_MAX_TOKENS: usize = 512;

#[derive(Clone, Debug)]
pub struct KnowledgeConfig {
    pub search_top_k: usize,
    pub chapter_max_tokens: usize,
    pub vector_hybrid: bool,
}
impl Default for KnowledgeConfig {
    fn default() -> Self {
        Self {
            search_top_k: DEFAULT_SEARCH_TOP_K,
            chapter_max_tokens: DEFAULT_CHAPTER_MAX_TOKENS,
            vector_hybrid: false,
        }
    }
}

#[derive(Debug)]
pub enum KnowledgeError {
    Invalid(String),
    NotFound(String),
    Internal(String),
}
impl std::fmt::Display for KnowledgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) | Self::NotFound(message) | Self::Internal(message) => {
                f.write_str(message)
            }
        }
    }
}
impl std::error::Error for KnowledgeError {}
impl From<rusqlite::Error> for KnowledgeError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal(error.to_string())
    }
}
impl From<std::io::Error> for KnowledgeError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KnowledgeBase {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub document_count: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KnowledgeDoc {
    pub id: String,
    pub kb_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CreateKnowledgeBaseRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub description: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateKnowledgeBaseRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub description: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpsertKnowledgeDocRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub title: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub content: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeDocSummary {
    pub id: String,
    pub kb_id: String,
    pub title: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeChapterHit {
    pub id: String,
    pub kb_id: String,
    pub doc_id: String,
    pub title: String,
    pub content: String,
    pub score: f64,
    pub source: String,
}

struct Inner {
    db: Mutex<Connection>,
    index: RwLock<KnowledgeIndex>,
    root_dir: PathBuf,
    config: KnowledgeConfig,
    plugin_kb_roots: RwLock<Vec<PathBuf>>,
}

#[derive(Clone)]
pub struct KnowledgeManager {
    inner: Arc<Inner>,
}

impl KnowledgeManager {
    pub fn open(
        db_path: impl AsRef<Path>,
        root_dir: impl Into<PathBuf>,
        config: KnowledgeConfig,
    ) -> Result<Self, KnowledgeError> {
        let db_path = db_path.as_ref();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let root_dir = root_dir.into();
        std::fs::create_dir_all(&root_dir)?;
        let mut conn = Connection::open(db_path)?;
        ensure_knowledge_schema(&conn)?;
        ensure_default_base_conn(&conn, &root_dir)?;
        let mut index = KnowledgeIndex::default();
        let docs = list_all_docs_conn(&conn)?;
        for doc in docs {
            let path = abs_doc_path(&root_dir, &doc);
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let _ = index_doc_conn(&mut conn, &mut index, &config, &doc, &content);
        }
        Ok(Self {
            inner: Arc::new(Inner {
                db: Mutex::new(conn),
                index: RwLock::new(index),
                root_dir,
                config,
                plugin_kb_roots: RwLock::new(Vec::new()),
            }),
        })
    }

    pub fn in_memory(root_dir: impl Into<PathBuf>) -> Result<Self, KnowledgeError> {
        Self::open(":memory:", root_dir, KnowledgeConfig::default())
    }

    pub fn root_dir(&self) -> &Path {
        &self.inner.root_dir
    }

    pub fn ensure_default_base(&self) -> Result<KnowledgeBase, KnowledgeError> {
        let conn = self.inner.db.lock().expect("knowledge db lock");
        ensure_default_base_conn(&conn, &self.inner.root_dir)
    }

    pub fn set_plugin_kb_roots(&self, roots: Vec<PathBuf>) {
        *self
            .inner
            .plugin_kb_roots
            .write()
            .expect("plugin kb roots lock") = roots;
    }

    pub fn register_plugin_kb(&self, root: impl Into<PathBuf>) {
        let root = root.into();
        let mut roots = self
            .inner
            .plugin_kb_roots
            .write()
            .expect("plugin kb roots lock");
        if !roots.contains(&root) {
            roots.push(root);
        }
    }

    pub fn scan_plugin_bases(&self) {
        let roots = self
            .inner
            .plugin_kb_roots
            .read()
            .expect("plugin kb roots lock")
            .clone();
        for root in roots {
            if let Err(error) = self.scan_plugin_base(&root) {
                tracing::warn!(%error, path = %root.display(), "plugin knowledge base scan failed");
            }
        }
    }

    fn scan_plugin_base(&self, root: &Path) -> Result<(), KnowledgeError> {
        let Some(kb_id) = plugin_knowledge_id(root) else {
            return Ok(());
        };
        let meta = read_kb_meta(root);
        let name = meta
            .get("name")
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_else(|| kb_id.clone());
        let description = meta.get("description").cloned().unwrap_or_default();
        let mut conn = self.inner.db.lock().expect("knowledge db lock");
        if get_base_conn(&conn, &kb_id).is_err() {
            let timestamp = crate::product_config::now_rfc3339();
            conn.execute(
                "INSERT INTO knowledge_bases(id,name,description,created_at,updated_at) VALUES (?1,?2,?3,?4,?5)",
                params![kb_id, name, description, timestamp, timestamp],
            )?;
        }
        let mut files = Vec::new();
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().into_owned();
                if fname.starts_with('.') || !fname.ends_with(".md") {
                    continue;
                }
                if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                    continue;
                }
                files.push((entry.path(), fname));
            }
        }
        files.sort_by(|left, right| left.1.cmp(&right.1));
        let mut live_ids = HashSet::new();
        let mut live_files = HashSet::new();
        for (path, fname) in files {
            let doc_id = format!(
                "doc-{kb_id}-{}",
                fname.strip_suffix(".md").unwrap_or(&fname)
            );
            live_ids.insert(doc_id.clone());
            live_files.insert(fname.clone());
            if get_doc_conn(&conn, &doc_id).is_ok() {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let title = extract_markdown_title(&content).unwrap_or_else(|| doc_id.clone());
            let timestamp = crate::product_config::now_rfc3339();
            let doc = KnowledgeDoc {
                id: doc_id,
                kb_id: kb_id.clone(),
                title,
                path: format!("{kb_id}/{fname}"),
                content: String::new(),
                created_at: timestamp.clone(),
                updated_at: timestamp,
            };
            upsert_doc_meta_conn(&conn, &doc)?;
            let mut index = self.inner.index.write().expect("knowledge index lock");
            index_doc_conn(&mut conn, &mut index, &self.inner.config, &doc, &content)?;
        }
        // Prune stale seed docs: missing files or docs ingested under an old id scheme.
        let docs = list_docs_by_kb_conn(&conn, &kb_id)?;
        for doc in docs {
            let base = knowledge_doc_filename(&doc);
            if live_files.contains(&base) {
                if !live_ids.contains(&doc.id) {
                    drop_doc_record(&mut conn, &self.inner.index, &doc.id)?;
                }
                continue;
            }
            if abs_doc_path(&self.inner.root_dir, &doc).is_file() {
                continue;
            }
            drop_doc_record(&mut conn, &self.inner.index, &doc.id)?;
        }
        Ok(())
    }

    pub fn list_bases(&self) -> Result<Vec<KnowledgeBase>, KnowledgeError> {
        let conn = self.inner.db.lock().expect("knowledge db lock");
        let mut statement = conn.prepare(
            "SELECT id,name,description,created_at,updated_at FROM knowledge_bases ORDER BY updated_at DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(KnowledgeBase {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                document_count: 0,
                created_at: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })?;
        let mut bases = Vec::new();
        for base in rows {
            let mut base = base?;
            base.document_count = count_docs_conn(&conn, &base.id)?;
            bases.push(base);
        }
        Ok(bases)
    }

    pub fn get_base(&self, id: &str) -> Result<KnowledgeBase, KnowledgeError> {
        let conn = self.inner.db.lock().expect("knowledge db lock");
        get_base_conn(&conn, id)
    }

    pub fn create_base(
        &self,
        request: CreateKnowledgeBaseRequest,
    ) -> Result<KnowledgeBase, KnowledgeError> {
        let name = request.name.trim();
        if name.is_empty() {
            return Err(KnowledgeError::Invalid("name required".into()));
        }
        let conn = self.inner.db.lock().expect("knowledge db lock");
        let id = unique_id(&conn, "knowledge_bases", "kb")?;
        let timestamp = crate::product_config::now_rfc3339();
        let base = KnowledgeBase {
            id,
            name: name.to_string(),
            description: request.description.trim().to_string(),
            document_count: 0,
            created_at: timestamp.clone(),
            updated_at: timestamp,
        };
        std::fs::create_dir_all(self.inner.root_dir.join(&base.id))?;
        conn.execute(
            "INSERT INTO knowledge_bases(id,name,description,created_at,updated_at) VALUES (?1,?2,?3,?4,?5)",
            params![base.id, base.name, base.description, base.created_at, base.updated_at],
        )?;
        Ok(base)
    }

    pub fn update_base(
        &self,
        id: &str,
        request: UpdateKnowledgeBaseRequest,
    ) -> Result<KnowledgeBase, KnowledgeError> {
        let conn = self.inner.db.lock().expect("knowledge db lock");
        let mut base = get_base_conn(&conn, id)?;
        let name = request.name.trim();
        if name.is_empty() {
            return Err(KnowledgeError::Invalid("name required".into()));
        }
        base.name = name.to_string();
        base.description = request.description.trim().to_string();
        base.updated_at = crate::product_config::now_rfc3339();
        conn.execute(
            "UPDATE knowledge_bases SET name=?2, description=?3, updated_at=?4 WHERE id=?1",
            params![base.id, base.name, base.description, base.updated_at],
        )?;
        base.document_count = count_docs_conn(&conn, id)?;
        Ok(base)
    }

    pub fn delete_base(&self, id: &str) -> Result<(), KnowledgeError> {
        let mut conn = self.inner.db.lock().expect("knowledge db lock");
        let docs = list_docs_by_kb_conn(&conn, id)?;
        for doc in &docs {
            let _ = std::fs::remove_file(abs_doc_path(&self.inner.root_dir, doc));
        }
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM knowledge_chapters WHERE kb_id=?1", [id])?;
        tx.execute("DELETE FROM knowledge_docs WHERE kb_id=?1", [id])?;
        tx.execute("DELETE FROM knowledge_bases WHERE id=?1", [id])?;
        tx.commit()?;
        {
            let mut index = self.inner.index.write().expect("knowledge index lock");
            index.delete_kb(id);
        }
        let base_dir = self.inner.root_dir.join(id);
        if base_dir.exists() {
            std::fs::remove_dir_all(base_dir)?;
        }
        ensure_default_base_conn(&conn, &self.inner.root_dir)?;
        Ok(())
    }

    pub fn list_docs(&self, kb_id: &str) -> Result<Vec<KnowledgeDoc>, KnowledgeError> {
        let conn = self.inner.db.lock().expect("knowledge db lock");
        list_docs_by_kb_conn(&conn, kb_id)
    }

    pub fn get_doc(&self, id: &str) -> Result<KnowledgeDoc, KnowledgeError> {
        let conn = self.inner.db.lock().expect("knowledge db lock");
        let mut doc = get_doc_conn(&conn, id)?;
        doc.content = self.read_content(&doc)?;
        Ok(doc)
    }

    fn read_content(&self, doc: &KnowledgeDoc) -> Result<String, KnowledgeError> {
        let path = abs_doc_path(&self.inner.root_dir, doc);
        if let Ok(content) = std::fs::read_to_string(&path) {
            return Ok(content);
        }
        let roots = self
            .inner
            .plugin_kb_roots
            .read()
            .expect("plugin kb roots lock")
            .clone();
        let mut names = Vec::new();
        if !doc.id.is_empty() {
            names.push(format!("{}.md", doc.id));
        }
        let base = knowledge_doc_filename(doc);
        if !base.is_empty() && base != format!("{}.md", doc.id) {
            names.push(base);
        }
        for root in roots {
            for name in &names {
                if let Ok(content) = std::fs::read_to_string(root.join(name)) {
                    return Ok(content);
                }
            }
        }
        Err(KnowledgeError::Internal(format!(
            "read knowledge doc {}: {}",
            doc.id,
            std::io::Error::new(std::io::ErrorKind::NotFound, "knowledge doc file missing")
        )))
    }

    pub fn create_doc(
        &self,
        kb_id: &str,
        request: UpsertKnowledgeDocRequest,
    ) -> Result<KnowledgeDoc, KnowledgeError> {
        let mut conn = self.inner.db.lock().expect("knowledge db lock");
        get_base_conn(&conn, kb_id)?;
        let title = request.title.trim();
        if title.is_empty() {
            return Err(KnowledgeError::Invalid("title required".into()));
        }
        let id = unique_id(&conn, "knowledge_docs", "doc")?;
        let timestamp = crate::product_config::now_rfc3339();
        let path = format!("{kb_id}/{id}.md");
        let doc = KnowledgeDoc {
            id,
            kb_id: kb_id.to_string(),
            title: title.to_string(),
            path,
            content: request.content.clone(),
            created_at: timestamp.clone(),
            updated_at: timestamp,
        };
        write_doc_file(&self.inner.root_dir, &doc, &request.content)?;
        upsert_doc_meta_conn(&conn, &doc)?;
        {
            let mut index = self.inner.index.write().expect("knowledge index lock");
            index_doc_conn(
                &mut conn,
                &mut index,
                &self.inner.config,
                &doc,
                &request.content,
            )?;
        }
        touch_base_conn(&conn, kb_id)?;
        Ok(doc)
    }

    pub fn update_doc(
        &self,
        id: &str,
        request: UpsertKnowledgeDocRequest,
    ) -> Result<KnowledgeDoc, KnowledgeError> {
        let mut conn = self.inner.db.lock().expect("knowledge db lock");
        let mut doc = get_doc_conn(&conn, id)?;
        let title = request.title.trim();
        if title.is_empty() {
            return Err(KnowledgeError::Invalid("title required".into()));
        }
        doc.title = title.to_string();
        doc.updated_at = crate::product_config::now_rfc3339();
        if doc.path.is_empty() {
            doc.path = format!("{}/{}.md", doc.kb_id, doc.id);
        }
        write_doc_file(&self.inner.root_dir, &doc, &request.content)?;
        upsert_doc_meta_conn(&conn, &doc)?;
        {
            let mut index = self.inner.index.write().expect("knowledge index lock");
            index_doc_conn(
                &mut conn,
                &mut index,
                &self.inner.config,
                &doc,
                &request.content,
            )?;
        }
        touch_base_conn(&conn, &doc.kb_id)?;
        doc.content = request.content;
        Ok(doc)
    }

    pub fn delete_doc(&self, id: &str) -> Result<(), KnowledgeError> {
        let mut conn = self.inner.db.lock().expect("knowledge db lock");
        let doc = get_doc_conn(&conn, id)?;
        let path = abs_doc_path(&self.inner.root_dir, &doc);
        let _ = std::fs::remove_file(path);
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM knowledge_chapters WHERE doc_id=?1", [id])?;
        tx.execute("DELETE FROM knowledge_docs WHERE id=?1", [id])?;
        tx.commit()?;
        {
            let mut index = self.inner.index.write().expect("knowledge index lock");
            index.delete_doc(id);
        }
        touch_base_conn(&conn, &doc.kb_id)?;
        Ok(())
    }

    pub fn reindex_all(&self) -> Result<(), KnowledgeError> {
        let mut conn = self.inner.db.lock().expect("knowledge db lock");
        let docs = list_all_docs_conn(&conn)?;
        let mut index = KnowledgeIndex::default();
        for doc in docs {
            let path = abs_doc_path(&self.inner.root_dir, &doc);
            if let Ok(content) = std::fs::read_to_string(path) {
                let _ = index_doc_conn(&mut conn, &mut index, &self.inner.config, &doc, &content);
            }
        }
        *self.inner.index.write().expect("knowledge index lock") = index;
        Ok(())
    }

    pub fn search(&self, kb_ids: &[String], query: &str, top_k: usize) -> Vec<String> {
        self.search_hits(kb_ids, query, top_k)
            .into_iter()
            .map(|hit| {
                let snippet = truncate_snippet(&hit.content, 4000);
                format!("[{}] {}\n{}", hit.id, hit.title, snippet)
            })
            .collect()
    }

    pub fn search_hits(
        &self,
        kb_ids: &[String],
        query: &str,
        top_k: usize,
    ) -> Vec<KnowledgeChapterHit> {
        let top_k = if top_k == 0 {
            DEFAULT_SEARCH_TOP_K
        } else {
            top_k
        };
        let query = query.trim();
        if query.is_empty() || kb_ids.is_empty() {
            return Vec::new();
        }
        let branch_limit = (top_k * 3).clamp(10, 50);
        let sorted = {
            let index = self.inner.index.read().expect("knowledge index lock");
            let bm25_hits = index.inverted.search(query, kb_ids, branch_limit);
            let vector_hits = if self.inner.config.vector_hybrid {
                index.search_vector(query, kb_ids, branch_limit)
            } else {
                Vec::new()
            };
            let mut aggregated: HashMap<String, (f64, f64)> = HashMap::new();
            for (chunk_id, score) in bm25_hits {
                if let Some(chapter_id) = chapter_id_from_chunk_id(&chunk_id) {
                    let entry = aggregated.entry(chapter_id).or_default();
                    entry.0 = score * 0.5;
                }
            }
            for (chunk_id, score) in vector_hits {
                if let Some(chapter_id) = chapter_id_from_chunk_id(&chunk_id) {
                    let entry = aggregated.entry(chapter_id).or_default();
                    entry.1 = score * 0.5;
                }
            }
            let mut scored: Vec<(String, f64, String)> = aggregated
                .into_iter()
                .map(|(chapter_id, (bm25, vector))| {
                    let source = if self.inner.config.vector_hybrid {
                        if bm25 > 0.0 && vector > 0.0 {
                            "hybrid"
                        } else if vector > 0.0 {
                            "vector"
                        } else {
                            "bm25"
                        }
                    } else {
                        "bm25"
                    };
                    (chapter_id, bm25 + vector, source.to_string())
                })
                .collect();
            scored.sort_by(|left, right| {
                right
                    .1
                    .partial_cmp(&left.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| left.0.cmp(&right.0))
            });
            scored.truncate(top_k);
            scored
        };
        let conn = self.inner.db.lock().expect("knowledge db lock");
        let mut out = Vec::new();
        for (chapter_id, score, source) in sorted {
            let row = conn
                .query_row(
                    "SELECT id,kb_id,doc_id,title,content FROM knowledge_chapters WHERE id=?1",
                    [&chapter_id],
                    |row| {
                        Ok(KnowledgeChapterHit {
                            id: row.get(0)?,
                            kb_id: row.get(1)?,
                            doc_id: row.get(2)?,
                            title: row.get(3)?,
                            content: row.get(4)?,
                            score,
                            source: source.clone(),
                        })
                    },
                )
                .optional()
                .ok()
                .flatten();
            if let Some(row) = row {
                out.push(row);
            }
        }
        out
    }

    pub fn list_document_summaries(&self, kb_ids: &[String]) -> Vec<KnowledgeDocSummary> {
        let mut out = Vec::new();
        for kb_id in kb_ids {
            let Ok(docs) = self.list_docs(kb_id) else {
                continue;
            };
            for doc in docs {
                out.push(KnowledgeDocSummary {
                    id: doc.id,
                    kb_id: doc.kb_id,
                    title: doc.title,
                    updated_at: doc.updated_at,
                });
            }
        }
        out
    }

    pub fn get_document_content(&self, doc_id: &str) -> Option<(String, String)> {
        let doc = self.get_doc(doc_id).ok()?;
        Some((doc.title, doc.content))
    }
}

pub(crate) fn ensure_knowledge_schema(conn: &Connection) -> Result<(), KnowledgeError> {
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 5000;
        CREATE TABLE IF NOT EXISTS knowledge_bases (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS knowledge_docs (
            id TEXT PRIMARY KEY,
            kb_id TEXT NOT NULL,
            title TEXT NOT NULL,
            rel_path TEXT NOT NULL DEFAULT '',
            content TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_knowledge_docs_kb ON knowledge_docs(kb_id);
        CREATE TABLE IF NOT EXISTS knowledge_chapters (
            id TEXT PRIMARY KEY,
            kb_id TEXT NOT NULL,
            doc_id TEXT NOT NULL,
            title TEXT NOT NULL,
            content TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_knowledge_chapters_doc ON knowledge_chapters(doc_id);
        CREATE INDEX IF NOT EXISTS idx_knowledge_chapters_kb ON knowledge_chapters(kb_id);
        "#,
    )?;
    Ok(())
}

fn ensure_default_base_conn(
    conn: &Connection,
    root_dir: &Path,
) -> Result<KnowledgeBase, KnowledgeError> {
    let bases = {
        let mut statement = conn.prepare(
            "SELECT id,name,description,created_at,updated_at FROM knowledge_bases ORDER BY updated_at DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(KnowledgeBase {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                document_count: 0,
                created_at: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })?;
        let mut bases = Vec::new();
        for base in rows {
            bases.push(base?);
        }
        bases
    };
    if !bases.is_empty() {
        let mut chosen = bases
            .iter()
            .find(|base| base.id == DEFAULT_KNOWLEDGE_BASE_ID)
            .cloned()
            .unwrap_or_else(|| bases[0].clone());
        chosen.document_count = count_docs_conn(conn, &chosen.id)?;
        return Ok(chosen);
    }
    let timestamp = crate::product_config::now_rfc3339();
    let base = KnowledgeBase {
        id: DEFAULT_KNOWLEDGE_BASE_ID.into(),
        name: "默认知识库".into(),
        description: String::new(),
        document_count: 0,
        created_at: timestamp.clone(),
        updated_at: timestamp,
    };
    std::fs::create_dir_all(root_dir.join(&base.id))?;
    conn.execute(
        "INSERT INTO knowledge_bases(id,name,description,created_at,updated_at) VALUES (?1,?2,?3,?4,?5)",
        params![base.id, base.name, base.description, base.created_at, base.updated_at],
    )?;
    Ok(base)
}

fn count_docs_conn(conn: &Connection, kb_id: &str) -> Result<usize, KnowledgeError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM knowledge_docs WHERE kb_id=?1",
        [kb_id],
        |row| row.get(0),
    )?;
    Ok(count as usize)
}

fn get_base_conn(conn: &Connection, id: &str) -> Result<KnowledgeBase, KnowledgeError> {
    let mut base = conn
        .query_row(
            "SELECT id,name,description,created_at,updated_at FROM knowledge_bases WHERE id=?1",
            [id],
            |row| {
                Ok(KnowledgeBase {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    document_count: 0,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| KnowledgeError::NotFound("knowledge base not found".into()))?;
    base.document_count = count_docs_conn(conn, id)?;
    Ok(base)
}

fn list_docs_by_kb_conn(
    conn: &Connection,
    kb_id: &str,
) -> Result<Vec<KnowledgeDoc>, KnowledgeError> {
    let mut statement = conn.prepare(
        "SELECT id,kb_id,title,rel_path,created_at,updated_at FROM knowledge_docs WHERE kb_id=?1 ORDER BY updated_at DESC",
    )?;
    let rows = statement.query_map([kb_id], |row| {
        Ok(KnowledgeDoc {
            id: row.get(0)?,
            kb_id: row.get(1)?,
            title: row.get(2)?,
            path: row.get(3)?,
            content: String::new(),
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;
    let mut docs = Vec::new();
    for doc in rows {
        docs.push(doc?);
    }
    Ok(docs)
}

fn list_all_docs_conn(conn: &Connection) -> Result<Vec<KnowledgeDoc>, KnowledgeError> {
    let mut statement = conn.prepare(
        "SELECT id,kb_id,title,rel_path,created_at,updated_at FROM knowledge_docs ORDER BY updated_at DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(KnowledgeDoc {
            id: row.get(0)?,
            kb_id: row.get(1)?,
            title: row.get(2)?,
            path: row.get(3)?,
            content: String::new(),
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;
    let mut docs = Vec::new();
    for doc in rows {
        docs.push(doc?);
    }
    Ok(docs)
}

fn get_doc_conn(conn: &Connection, id: &str) -> Result<KnowledgeDoc, KnowledgeError> {
    conn.query_row(
        "SELECT id,kb_id,title,rel_path,created_at,updated_at FROM knowledge_docs WHERE id=?1",
        [id],
        |row| {
            Ok(KnowledgeDoc {
                id: row.get(0)?,
                kb_id: row.get(1)?,
                title: row.get(2)?,
                path: row.get(3)?,
                content: String::new(),
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| KnowledgeError::NotFound("knowledge doc not found".into()))
}

fn upsert_doc_meta_conn(conn: &Connection, doc: &KnowledgeDoc) -> Result<(), KnowledgeError> {
    conn.execute(
        "INSERT INTO knowledge_docs(id,kb_id,title,rel_path,content,created_at,updated_at) VALUES (?1,?2,?3,?4,'',?5,?6) ON CONFLICT(id) DO UPDATE SET kb_id=excluded.kb_id,title=excluded.title,rel_path=excluded.rel_path,updated_at=excluded.updated_at",
        params![doc.id, doc.kb_id, doc.title, doc.path, doc.created_at, doc.updated_at],
    )?;
    Ok(())
}

fn touch_base_conn(conn: &Connection, kb_id: &str) -> Result<(), KnowledgeError> {
    let timestamp = crate::product_config::now_rfc3339();
    conn.execute(
        "UPDATE knowledge_bases SET updated_at=?2 WHERE id=?1",
        params![kb_id, timestamp],
    )?;
    Ok(())
}

fn unique_id(conn: &Connection, table: &str, prefix: &str) -> Result<String, KnowledgeError> {
    let mut nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    loop {
        let candidate = format!("{prefix}-{nanos}");
        let exists: Option<i64> = conn
            .query_row(
                &format!("SELECT 1 FROM {table} WHERE id=?1"),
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

fn plugin_knowledge_id(root: &Path) -> Option<String> {
    let meta = read_kb_meta(root);
    if let Some(id) = meta.get("id").filter(|value| !value.is_empty()) {
        return Some(id.clone());
    }
    let cleaned = root.to_string_lossy().replace('\\', "/");
    let parts: Vec<&str> = cleaned
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    for index in (0..parts.len()).rev() {
        if parts[index] == "plugins" && index + 1 < parts.len() {
            return Some(parts[index + 1].to_string());
        }
    }
    None
}

fn read_kb_meta(root: &Path) -> BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(root.join("_meta.json")) else {
        return BTreeMap::new();
    };
    serde_json::from_str::<BTreeMap<String, String>>(&text).unwrap_or_default()
}

fn extract_markdown_title(content: &str) -> Option<String> {
    for line in content.splitn(5, '\n') {
        let line = line.trim();
        if let Some(title) = line.strip_prefix("# ") {
            return Some(title.to_string());
        }
    }
    None
}

fn knowledge_doc_filename(doc: &KnowledgeDoc) -> String {
    if !doc.path.is_empty() {
        if let Some(base) = Path::new(&doc.path)
            .file_name()
            .and_then(|value| value.to_str())
        {
            if !base.is_empty() && base != "." && base != "/" {
                return base.to_string();
            }
        }
    }
    if !doc.id.is_empty() {
        return format!("{}.md", doc.id);
    }
    String::new()
}

fn drop_doc_record(
    conn: &mut Connection,
    index: &RwLock<KnowledgeIndex>,
    doc_id: &str,
) -> Result<(), KnowledgeError> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM knowledge_chapters WHERE doc_id=?1", [doc_id])?;
    tx.execute("DELETE FROM knowledge_docs WHERE id=?1", [doc_id])?;
    tx.commit()?;
    index
        .write()
        .expect("knowledge index lock")
        .delete_doc(doc_id);
    Ok(())
}

fn abs_doc_path(root: &Path, doc: &KnowledgeDoc) -> PathBuf {
    let relative = if doc.path.is_empty() {
        format!("{}/{}.md", doc.kb_id, doc.id)
    } else {
        doc.path.clone()
    };
    let mut path = root.to_path_buf();
    for segment in relative.split('/') {
        if !segment.is_empty() {
            path.push(segment);
        }
    }
    path
}

fn write_doc_file(root: &Path, doc: &KnowledgeDoc, content: &str) -> Result<(), KnowledgeError> {
    let path = abs_doc_path(root, doc);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = if content.trim_start().starts_with("---") {
        content.to_string()
    } else {
        let title = doc.title.trim();
        if title.is_empty() {
            content.to_string()
        } else {
            format!(
                "---\ntitle: {title}\n---\n\n{}",
                content.trim_start_matches('\n')
            )
        }
    };
    std::fs::write(path, body)?;
    Ok(())
}

fn truncate_snippet(content: &str, max_bytes: usize) -> String {
    if content.len() <= max_bytes {
        return content.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !content.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &content[..end])
}

// ---------------------------------------------------------------------------
// Markdown chapter splitter.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chapter {
    pub path: String,
    pub title: String,
    pub text: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub id: String,
    pub title: String,
    pub content: String,
}

#[derive(Clone, Debug)]
struct HeadingSpan {
    start: usize,
    end: usize,
    level: usize,
    title: String,
}

pub fn split_markdown(
    doc_id: &str,
    doc_title: &str,
    markdown: &str,
    max_tokens: usize,
) -> Vec<Chapter> {
    let max_tokens = if max_tokens == 0 {
        DEFAULT_CHAPTER_MAX_TOKENS
    } else {
        max_tokens
    };
    let md = strip_yaml_frontmatter(&normalize_eol(markdown));
    let spans = collect_heading_spans(&md);
    let nodes = build_tree(&md, &spans);
    let raw = extract_chapters(&nodes, 0, max_tokens);
    let mut out = Vec::new();
    for item in raw {
        let text = item.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let titles = if item.path_titles.is_empty() {
            vec!["__root__".to_string()]
        } else {
            item.path_titles
        };
        let path = format!("{doc_id}/{}", titles.join("/"));
        let mut title = titles.last().cloned().unwrap_or_default();
        if title == "__root__" || title.trim().is_empty() {
            title = doc_title.to_string();
        }
        if title.is_empty() {
            title = doc_id.to_string();
        }
        out.push(Chapter { path, title, text });
    }
    if out.is_empty() && !md.trim().is_empty() {
        out.push(Chapter {
            path: format!("{doc_id}/__root__"),
            title: doc_title.to_string(),
            text: md.trim().to_string(),
        });
    }
    out
}

pub fn split_chunks(
    chapter_path: &str,
    chapter_title: &str,
    chapter_text: &str,
    max_tokens: usize,
) -> Vec<Chunk> {
    let text = chapter_text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let max_tokens = if max_tokens == 0 {
        DEFAULT_CHAPTER_MAX_TOKENS
    } else {
        max_tokens
    };
    if estimate_tokens(text) <= max_tokens {
        return vec![Chunk {
            id: format!("{chapter_path}/01"),
            title: chapter_title.to_string(),
            content: text.to_string(),
        }];
    }
    let window = (max_tokens * 4).max(1);
    let runes: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut seq = 1usize;
    let mut start = 0usize;
    while start < runes.len() {
        let end = (start + window).min(runes.len());
        let content: String = runes[start..end].iter().collect();
        out.push(Chunk {
            id: format!("{chapter_path}/{seq:02}"),
            title: chapter_title.to_string(),
            content: content.trim().to_string(),
        });
        start = end;
        seq += 1;
    }
    out
}

pub fn estimate_tokens(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if is_cjk(ch) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    cjk + other.div_ceil(4)
}

pub fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{1100}'..='\u{11FF}'
            | '\u{2E80}'..='\u{2FFF}'
            | '\u{3000}'..='\u{303F}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

pub fn cjk_bigrams(text: &str) -> String {
    let mut out = String::new();
    let mut run: Vec<char> = Vec::new();
    let flush = |run: &mut Vec<char>, out: &mut String| {
        if run.is_empty() {
            return;
        }
        if run.len() == 1 {
            out.push(run[0]);
            out.push(' ');
        } else {
            for pair in run.windows(2) {
                out.push(pair[0]);
                out.push(pair[1]);
                out.push(' ');
            }
        }
        run.clear();
    };
    for ch in text.chars() {
        if is_cjk(ch) {
            run.push(ch);
            continue;
        }
        flush(&mut run, &mut out);
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        } else {
            out.push(' ');
        }
    }
    flush(&mut run, &mut out);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn fts_query(query: &str) -> String {
    let query = query.trim();
    if query.is_empty() {
        return String::new();
    }
    let expanded = cjk_bigrams(query);
    let parts: Vec<&str> = expanded.split_whitespace().collect();
    if parts.is_empty() {
        return format!("\"{}\"", query.replace('"', "\"\""));
    }
    parts
        .iter()
        .map(|part| format!("\"{}\"", part.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn normalize_eol(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn strip_yaml_frontmatter(text: &str) -> String {
    if !text.starts_with("---\n") {
        return text.to_string();
    }
    let rest = &text[4..];
    if let Some(index) = rest.find("\n---\n") {
        return rest[index + 5..].to_string();
    }
    if let Some(index) = rest.find("\n---") {
        let tail = &rest[index + 4..];
        if tail.is_empty() || tail.starts_with('\n') {
            return tail.trim_start_matches('\n').to_string();
        }
    }
    text.to_string()
}

fn fence_prefix(line: &str) -> Option<(char, usize)> {
    let ch = line.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = line.chars().take_while(|current| *current == ch).count();
    (count >= 3).then_some((ch, count))
}

fn fence_ranges(md: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut offset = 0usize;
    let mut open: Option<(char, usize, usize)> = None;
    for line in md.split('\n') {
        let line_start = offset;
        let line_end = offset + line.len();
        offset = line_end + 1;
        let Some((ch, len)) = fence_prefix(line) else {
            continue;
        };
        match open {
            None => open = Some((ch, len, line_start)),
            Some((open_ch, open_len, open_start)) => {
                if ch == open_ch && len >= open_len {
                    ranges.push((open_start, line_end));
                    open = None;
                }
            }
        }
    }
    if let Some((_, _, open_start)) = open {
        ranges.push((open_start, md.len()));
    }
    ranges
}

fn overlaps_any(start: usize, end: usize, ranges: &[(usize, usize)]) -> bool {
    ranges
        .iter()
        .any(|(range_start, range_end)| start < *range_end && end > *range_start)
}

fn parse_atx_heading(line: &str) -> Option<(usize, String)> {
    let hash_count = line.chars().take_while(|ch| *ch == '#').count();
    if hash_count == 0 || hash_count > 6 {
        return None;
    }
    let rest = &line[hash_count..];
    let first = rest.chars().next()?;
    if first != ' ' && first != '\t' {
        return None;
    }
    let mut title = rest[1..].trim();
    title = title.trim_end_matches('#').trim();
    if title.is_empty() {
        None
    } else {
        Some((hash_count, title.to_string()))
    }
}

fn chinese_prefix_ok(text: &str, allowed: &str) -> bool {
    !text.is_empty() && text.chars().all(|ch| allowed.contains(ch))
}

fn parse_chinese_heading(line: &str) -> Option<(usize, String)> {
    let trimmed = line.trim();
    if trimmed.starts_with('|') {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('（') {
        if let Some(index) = rest.find('）') {
            let marker = &rest[..index];
            let body = &rest[index + '）'.len_utf8()..];
            if chinese_prefix_ok(marker, "一二三四五六七八九十百") && !body.trim().is_empty()
            {
                return Some((3, trimmed.to_string()));
            }
        }
        return None;
    }
    let prefix_len = trimmed
        .chars()
        .take_while(|ch| "一二三四五六七八九十百".contains(*ch))
        .map(char::len_utf8)
        .sum::<usize>();
    if prefix_len > 0 {
        let rest = &trimmed[prefix_len..];
        if let Some(body) = rest.strip_prefix('、') {
            if !body.trim().is_empty() {
                return Some((2, trimmed.to_string()));
            }
        }
    }
    None
}

fn collect_heading_spans(md: &str) -> Vec<HeadingSpan> {
    let forbidden = fence_ranges(md);
    let mut gold = Vec::new();
    let mut offset = 0usize;
    for line in md.split('\n') {
        let line_start = offset;
        let line_end = offset + line.len();
        offset = line_end + 1;
        if overlaps_any(line_start, line_end, &forbidden) {
            continue;
        }
        if let Some((level, title)) = parse_atx_heading(line) {
            gold.push(HeadingSpan {
                start: line_start,
                end: line_end,
                level,
                title,
            });
        }
    }
    let gold_ranges: Vec<(usize, usize)> = gold.iter().map(|span| (span.start, span.end)).collect();
    let mut chinese = Vec::new();
    let mut offset = 0usize;
    for line in md.split('\n') {
        let line_start = offset;
        let line_end = offset + line.len();
        offset = line_end + 1;
        if overlaps_any(line_start, line_end, &forbidden)
            || overlaps_any(line_start, line_end, &gold_ranges)
        {
            continue;
        }
        if let Some((level, title)) = parse_chinese_heading(line) {
            chinese.push(HeadingSpan {
                start: line_start,
                end: line_end,
                level,
                title,
            });
        }
    }
    let mut spans = gold;
    spans.extend(chinese);
    spans.sort_by_key(|span| span.start);
    spans
}

struct TreeNode {
    level: usize,
    title: String,
    local_body: String,
    children: Vec<usize>,
}

fn build_tree(md: &str, spans: &[HeadingSpan]) -> Vec<TreeNode> {
    let mut nodes = vec![TreeNode {
        level: 0,
        title: String::new(),
        local_body: String::new(),
        children: Vec::new(),
    }];
    let mut stack = vec![0usize];
    let mut prev_end = 0usize;
    for span in spans {
        let current = *stack.last().unwrap_or(&0);
        if span.start > prev_end {
            nodes[current]
                .local_body
                .push_str(&md[prev_end..span.start]);
        }
        while stack.len() > 1 && nodes[*stack.last().unwrap()].level >= span.level {
            stack.pop();
        }
        let node_index = nodes.len();
        nodes.push(TreeNode {
            level: span.level,
            title: span.title.clone(),
            local_body: String::new(),
            children: Vec::new(),
        });
        let parent = *stack.last().unwrap_or(&0);
        nodes[parent].children.push(node_index);
        stack.push(node_index);
        prev_end = span.end;
        if prev_end < md.len() && md.as_bytes()[prev_end] == b'\n' {
            prev_end += 1;
        }
    }
    let current = *stack.last().unwrap_or(&0);
    if md.len() > prev_end {
        nodes[current].local_body.push_str(&md[prev_end..]);
    }
    nodes
}

struct RawChapter {
    path_titles: Vec<String>,
    text: String,
}

fn extract_chapters(nodes: &[TreeNode], index: usize, max_tokens: usize) -> Vec<RawChapter> {
    let node = &nodes[index];
    let mut child_chapters = Vec::new();
    for child in &node.children {
        child_chapters.extend(extract_chapters(nodes, *child, max_tokens));
    }
    let local = node.local_body.trim();
    if node.level == 0 {
        if child_chapters.is_empty() && !local.is_empty() {
            return vec![RawChapter {
                path_titles: Vec::new(),
                text: local.to_string(),
            }];
        }
        return child_chapters;
    }
    let level = node.level.clamp(1, 6);
    let heading_line = format!("{} {}", "#".repeat(level), node.title);
    let mut merged = heading_line.clone();
    if !local.is_empty() {
        merged.push_str("\n\n");
        merged.push_str(local);
    }
    for child in &child_chapters {
        if !child.text.is_empty() {
            merged.push_str("\n\n");
            merged.push_str(&child.text);
        }
    }
    let merged = merged.trim().to_string();
    let path = vec![node.title.clone()];
    if estimate_tokens(&merged) <= max_tokens {
        return vec![RawChapter {
            path_titles: path,
            text: merged,
        }];
    }
    let mut out = Vec::new();
    if !local.is_empty() {
        out.push(RawChapter {
            path_titles: path.clone(),
            text: format!("{heading_line}\n\n{local}").trim().to_string(),
        });
    }
    for child in child_chapters {
        let mut child_path = vec![node.title.clone()];
        child_path.extend(child.path_titles);
        out.push(RawChapter {
            path_titles: child_path,
            text: child.text,
        });
    }
    if out.is_empty() {
        return vec![RawChapter {
            path_titles: path,
            text: merged,
        }];
    }
    out
}

// ---------------------------------------------------------------------------
// BM25 and deterministic vector index
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ChunkMeta {
    kb_id: String,
    doc_id: String,
    length: usize,
}
#[derive(Clone, Debug)]
struct Posting {
    chunk_id: String,
    tf: f64,
}

#[derive(Default)]
struct InvertedIndex {
    chunks: HashMap<String, ChunkMeta>,
    inverted: HashMap<String, Vec<Posting>>,
    avg_len: f64,
}

impl InvertedIndex {
    fn index_doc(&mut self, doc_id: &str, entries: &[(String, String, String, String)]) {
        self.delete_doc(doc_id);
        for (chunk_id, kb_id, doc_id, text) in entries {
            let expanded = cjk_bigrams(text);
            let tokens: Vec<&str> = expanded.split_whitespace().collect();
            let mut freq: HashMap<String, f64> = HashMap::new();
            for token in &tokens {
                *freq.entry((*token).to_string()).or_default() += 1.0;
            }
            let length = tokens.len();
            self.chunks.insert(
                chunk_id.clone(),
                ChunkMeta {
                    kb_id: kb_id.clone(),
                    doc_id: doc_id.clone(),
                    length,
                },
            );
            for (token, tf) in freq {
                self.inverted.entry(token).or_default().push(Posting {
                    chunk_id: chunk_id.clone(),
                    tf,
                });
            }
        }
        self.recompute_avg_len();
    }

    fn delete_doc(&mut self, doc_id: &str) {
        let remove_ids: HashSet<String> = self
            .chunks
            .iter()
            .filter(|(_, meta)| meta.doc_id == doc_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &remove_ids {
            self.chunks.remove(id);
        }
        if !remove_ids.is_empty() {
            self.filter_postings(&remove_ids);
        }
    }

    fn delete_kb(&mut self, kb_id: &str) {
        let remove_ids: HashSet<String> = self
            .chunks
            .iter()
            .filter(|(_, meta)| meta.kb_id == kb_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &remove_ids {
            self.chunks.remove(id);
        }
        if !remove_ids.is_empty() {
            self.filter_postings(&remove_ids);
        }
    }

    fn filter_postings(&mut self, remove_ids: &HashSet<String>) {
        self.inverted.retain(|_, postings| {
            postings.retain(|posting| !remove_ids.contains(&posting.chunk_id));
            !postings.is_empty()
        });
        self.recompute_avg_len();
    }

    fn recompute_avg_len(&mut self) {
        let total: usize = self.chunks.values().map(|meta| meta.length).sum();
        self.avg_len = if self.chunks.is_empty() {
            1.0
        } else {
            total as f64 / self.chunks.len() as f64
        };
    }

    fn search(&self, query: &str, kb_ids: &[String], limit: usize) -> Vec<(String, f64)> {
        let limit = if limit == 0 { 5 } else { limit };
        let expanded_query = cjk_bigrams(query);
        let query_tokens: Vec<String> = expanded_query
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if query_tokens.is_empty() || self.chunks.is_empty() {
            return Vec::new();
        }
        let total_docs = self.chunks.len() as f64;
        let kb_set: HashSet<&str> = kb_ids.iter().map(String::as_str).collect();
        let mut idf: HashMap<String, f64> = HashMap::new();
        let mut unique_tokens = Vec::new();
        let mut seen = HashSet::new();
        for token in query_tokens {
            if !seen.insert(token.clone()) {
                continue;
            }
            let count = self.inverted.get(&token).map(Vec::len).unwrap_or(0) as f64;
            if count > 0.0 {
                idf.insert(
                    token.clone(),
                    ((total_docs - count + 0.5) / (count + 0.5) + 1.0).ln(),
                );
            }
            unique_tokens.push(token);
        }
        let mut scores: HashMap<String, f64> = HashMap::new();
        for token in unique_tokens {
            let Some(idf_value) = idf.get(&token).copied() else {
                continue;
            };
            let Some(postings) = self.inverted.get(&token) else {
                continue;
            };
            for posting in postings {
                let Some(meta) = self.chunks.get(&posting.chunk_id) else {
                    continue;
                };
                if !kb_set.contains(meta.kb_id.as_str()) {
                    continue;
                }
                let k1 = 1.2;
                let b = 0.75;
                let numerator = idf_value * posting.tf * (k1 + 1.0);
                let denominator = posting.tf
                    + k1 * (1.0 - b + b * meta.length as f64 / self.avg_len.max(f64::EPSILON));
                *scores.entry(posting.chunk_id.clone()).or_default() += numerator / denominator;
            }
        }
        let mut pairs: Vec<(String, f64)> = scores.into_iter().collect();
        pairs.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
        });
        pairs.truncate(limit);
        let max_score = pairs.iter().map(|(_, score)| *score).fold(0.0f64, f64::max);
        for pair in &mut pairs {
            if max_score > 0.0 {
                pair.1 /= max_score;
            }
        }
        pairs
    }
}

#[derive(Default)]
struct KnowledgeIndex {
    inverted: InvertedIndex,
    vectors: HashMap<String, Vec<f32>>,
}

impl KnowledgeIndex {
    fn replace_doc(
        &mut self,
        doc_id: &str,
        entries: &[(String, String, String, String)],
        vectors: HashMap<String, Vec<f32>>,
    ) {
        let old_ids: HashSet<String> = self
            .inverted
            .chunks
            .iter()
            .filter(|(_, meta)| meta.doc_id == doc_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in old_ids {
            self.vectors.remove(&id);
        }
        self.inverted.index_doc(doc_id, entries);
        self.vectors.extend(vectors);
    }

    fn delete_doc(&mut self, doc_id: &str) {
        let old_ids: Vec<String> = self
            .inverted
            .chunks
            .iter()
            .filter(|(_, meta)| meta.doc_id == doc_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in old_ids {
            self.vectors.remove(&id);
        }
        self.inverted.delete_doc(doc_id);
    }

    fn delete_kb(&mut self, kb_id: &str) {
        let old_ids: Vec<String> = self
            .inverted
            .chunks
            .iter()
            .filter(|(_, meta)| meta.kb_id == kb_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in old_ids {
            self.vectors.remove(&id);
        }
        self.inverted.delete_kb(kb_id);
    }

    fn search_vector(&self, query: &str, kb_ids: &[String], limit: usize) -> Vec<(String, f64)> {
        if limit == 0 || kb_ids.is_empty() || self.vectors.is_empty() {
            return Vec::new();
        }
        let query_vec = simple_embed(query);
        let kb_set: HashSet<&str> = kb_ids.iter().map(String::as_str).collect();
        let mut hits: Vec<(String, f64)> = self
            .vectors
            .iter()
            .filter_map(|(chunk_id, vector)| {
                let meta = self.inverted.chunks.get(chunk_id)?;
                if !kb_set.contains(meta.kb_id.as_str()) {
                    return None;
                }
                Some((chunk_id.clone(), cosine_similarity(&query_vec, vector)))
            })
            .collect();
        hits.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
        });
        hits.truncate(limit);
        hits
    }
}

fn index_doc_conn(
    conn: &mut Connection,
    index: &mut KnowledgeIndex,
    config: &KnowledgeConfig,
    doc: &KnowledgeDoc,
    content: &str,
) -> Result<(), KnowledgeError> {
    let max_tokens = if config.chapter_max_tokens == 0 {
        DEFAULT_CHAPTER_MAX_TOKENS
    } else {
        config.chapter_max_tokens
    };
    let chapters = split_markdown(&doc.id, &doc.title, content, max_tokens);
    let mut entries: Vec<(String, String, String, String)> = Vec::new();
    let mut vectors: HashMap<String, Vec<f32>> = HashMap::new();
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM knowledge_chapters WHERE doc_id=?1", [&doc.id])?;
    for chapter in &chapters {
        tx.execute(
            "INSERT INTO knowledge_chapters(id,kb_id,doc_id,title,content) VALUES (?1,?2,?3,?4,?5)",
            params![chapter.path, doc.kb_id, doc.id, chapter.title, chapter.text],
        )?;
        let chunks = split_chunks(&chapter.path, &chapter.title, &chapter.text, max_tokens);
        for chunk in chunks {
            if config.vector_hybrid {
                vectors.insert(
                    chunk.id.clone(),
                    simple_embed(&format!("{}\n{}", chunk.title, chunk.content)),
                );
            }
            entries.push((chunk.id, doc.kb_id.clone(), doc.id.clone(), chunk.content));
        }
    }
    tx.commit()?;
    index.replace_doc(&doc.id, &entries, vectors);
    Ok(())
}

fn chapter_id_from_chunk_id(chunk_id: &str) -> Option<String> {
    chunk_id
        .rsplit_once('/')
        .map(|(chapter, _)| chapter.to_string())
}

const SIMPLE_EMBEDDING_DIM: usize = 64;

fn simple_embed(text: &str) -> Vec<f32> {
    let mut vector = vec![0.0f32; SIMPLE_EMBEDDING_DIM];
    if text.is_empty() {
        return vector;
    }
    let expanded = cjk_bigrams(text);
    let mut tokens: Vec<&str> = expanded.split_whitespace().collect();
    if tokens.is_empty() {
        tokens = vec![text];
    }
    for token in tokens {
        let mut hash: u32 = 2166136261;
        for byte in token.as_bytes() {
            hash ^= *byte as u32;
            hash = hash.wrapping_mul(16777619);
        }
        let index = (hash as usize) % SIMPLE_EMBEDDING_DIM;
        let sign = if hash & 1 == 1 { -1.0 } else { 1.0 };
        vector[index] += sign;
    }
    let norm: f64 = vector
        .iter()
        .map(|value| f64::from(*value) * f64::from(*value))
        .sum::<f64>()
        .sqrt();
    if norm > 0.0 {
        for value in &mut vector {
            *value = (*value as f64 / norm) as f32;
        }
    }
    vector
}

fn cosine_similarity(left: &[f32], right: &[f32]) -> f64 {
    if left.is_empty() || left.len() != right.len() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_left = 0.0f64;
    let mut norm_right = 0.0f64;
    for (a, b) in left.iter().zip(right.iter()) {
        dot += f64::from(*a) * f64::from(*b);
        norm_left += f64::from(*a) * f64::from(*a);
        norm_right += f64::from(*b) * f64::from(*b);
    }
    if norm_left == 0.0 || norm_right == 0.0 {
        return 0.0;
    }
    let cosine = (dot / (norm_left.sqrt() * norm_right.sqrt())).clamp(-1.0, 1.0);
    (cosine + 1.0) / 2.0
}

// ---------------------------------------------------------------------------
// Agent tools
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum KnowledgeOperation {
    Search,
    ListDocs,
    GetDoc,
}
struct KnowledgeToolHandler {
    operation: KnowledgeOperation,
    knowledge: KnowledgeManager,
    agents: AgentManager,
}
#[async_trait]
impl ToolHandler for KnowledgeToolHandler {
    fn name(&self) -> &str {
        match self.operation {
            KnowledgeOperation::Search => "search_kb",
            KnowledgeOperation::ListDocs => "list_kb_docs",
            KnowledgeOperation::GetDoc => "get_kb_doc",
        }
    }
    fn describe(&self, arguments: &Value) -> String {
        match self.operation {
            KnowledgeOperation::Search => {
                let query = string_arg(arguments, "query");
                if query.chars().count() > 80 {
                    format!("{}...", query.chars().take(80).collect::<String>())
                } else {
                    query
                }
            }
            KnowledgeOperation::ListDocs => "list_kb_docs".into(),
            KnowledgeOperation::GetDoc => string_arg(arguments, "doc_id"),
        }
    }
    fn schema(&self) -> Tool {
        match self.operation {
            KnowledgeOperation::Search => Tool {
                name: "search_kb".into(),
                description: Some("Search internal knowledge bases for relevant chapter snippets. Searches across all knowledge bases assigned to the current agent and ranks chapters by relevance (BM25; optional vector hybrid).".into()),
                parameters: json!({
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                    "required": ["query"]
                }),
            },
            KnowledgeOperation::ListDocs => Tool {
                name: "list_kb_docs".into(),
                description: Some("List knowledge-base documents bound to the current agent (id, kbId, title, updatedAt).".into()),
                parameters: json!({"type": "object", "properties": {}}),
            },
            KnowledgeOperation::GetDoc => Tool {
                name: "get_kb_doc".into(),
                description: Some("Get the full Markdown content of a knowledge-base document by doc_id (from list_kb_docs).".into()),
                parameters: json!({
                    "type": "object",
                    "properties": {"doc_id": {"type": "string"}},
                    "required": ["doc_id"]
                }),
            },
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let kb_ids = self
            .agents
            .get(&context.agent_id)
            .map(|agent| agent.knowledge_ids.unwrap_or_default())
            .unwrap_or_default();
        match self.operation {
            KnowledgeOperation::Search => {
                let query = string_arg(&arguments, "query");
                let results = self.knowledge.search(&kb_ids, &query, 5);
                Ok(ToolResult {
                    content: results.join("\n\n---\n\n"),
                    parts: Vec::new(),
                    meta: json!({"hits": results.len()}),
                })
            }
            KnowledgeOperation::ListDocs => {
                let items = self.knowledge.list_document_summaries(&kb_ids);
                Ok(ToolResult {
                    content: serde_json::to_string(&items)
                        .map_err(|error| RunError::Tool(error.to_string()))?,
                    parts: Vec::new(),
                    meta: json!({"count": items.len()}),
                })
            }
            KnowledgeOperation::GetDoc => {
                let doc_id = string_arg(&arguments, "doc_id");
                let content = match self.knowledge.get_document_content(&doc_id) {
                    Some((title, content)) if !title.is_empty() => {
                        format!("# {title}\n\n{content}")
                    }
                    Some((_, content)) => content,
                    None => "document not found".into(),
                };
                Ok(ToolResult {
                    content,
                    parts: Vec::new(),
                    meta: Value::Null,
                })
            }
        }
    }
}

pub fn knowledge_tool_ids() -> Vec<String> {
    vec![
        "search_kb".into(),
        "list_kb_docs".into(),
        "get_kb_doc".into(),
    ]
}

pub fn register_knowledge_tools(
    agent: &EmbeddedAgent,
    knowledge: KnowledgeManager,
    agents: AgentManager,
) -> Result<(), AgentError> {
    for operation in [
        KnowledgeOperation::Search,
        KnowledgeOperation::ListDocs,
        KnowledgeOperation::GetDoc,
    ] {
        let handler = Arc::new(KnowledgeToolHandler {
            operation,
            knowledge: knowledge.clone(),
            agents: agents.clone(),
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
                kind: agent_core::ToolKind::Read,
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

fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into()
}

// ---------------------------------------------------------------------------
// REST handlers
// ---------------------------------------------------------------------------

pub(crate) async fn list_bases(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> Result<crate::json::Json<Vec<KnowledgeBase>>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .list_bases()
        .map(crate::json::Json)
        .map_err(|error| crate::ApiError::internal(error.to_string()))
}
pub(crate) async fn create_base(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    crate::json::Json(request): crate::json::Json<CreateKnowledgeBaseRequest>,
) -> Result<(axum::http::StatusCode, crate::json::Json<KnowledgeBase>), crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .create_base(request)
        .map(|base| (axum::http::StatusCode::CREATED, crate::json::Json(base)))
        .map_err(|error| {
            crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
        })
}
pub(crate) async fn get_base(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<KnowledgeBase>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .get_base(&id)
        .map(crate::json::Json)
        .map_err(|error| crate::ApiError::new(axum::http::StatusCode::NOT_FOUND, error.to_string()))
}
pub(crate) async fn update_base(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    crate::json::Json(request): crate::json::Json<UpdateKnowledgeBaseRequest>,
) -> Result<crate::json::Json<KnowledgeBase>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .update_base(&id, request)
        .map(crate::json::Json)
        .map_err(|error| {
            crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
        })
}
pub(crate) async fn delete_base(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Value>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .delete_base(&id)
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    Ok(crate::json::Json(json!({"status": "ok"})))
}
pub(crate) async fn list_docs(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Vec<KnowledgeDoc>>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .list_docs(&id)
        .map(crate::json::Json)
        .map_err(|error| crate::ApiError::internal(error.to_string()))
}
pub(crate) async fn create_doc(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    crate::json::Json(request): crate::json::Json<UpsertKnowledgeDocRequest>,
) -> Result<(axum::http::StatusCode, crate::json::Json<KnowledgeDoc>), crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .create_doc(&id, request)
        .map(|doc| (axum::http::StatusCode::CREATED, crate::json::Json(doc)))
        .map_err(|error| {
            crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
        })
}
pub(crate) async fn get_doc(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(doc_id): axum::extract::Path<String>,
) -> Result<crate::json::Json<KnowledgeDoc>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .get_doc(&doc_id)
        .map(crate::json::Json)
        .map_err(|error| crate::ApiError::new(axum::http::StatusCode::NOT_FOUND, error.to_string()))
}
pub(crate) async fn update_doc(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(doc_id): axum::extract::Path<String>,
    crate::json::Json(request): crate::json::Json<UpsertKnowledgeDocRequest>,
) -> Result<crate::json::Json<KnowledgeDoc>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .update_doc(&doc_id, request)
        .map(crate::json::Json)
        .map_err(|error| {
            crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
        })
}
pub(crate) async fn delete_doc(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(doc_id): axum::extract::Path<String>,
) -> Result<crate::json::Json<Value>, crate::ApiError> {
    let manager = crate::knowledge_manager(&state)?;
    manager
        .delete_doc(&doc_id)
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    Ok(crate::json::Json(json!({"status": "ok"})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::SubmitRun;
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
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    struct ProviderFactory(Arc<TraceChatProvider>);
    #[async_trait::async_trait]
    impl RunProviderFactory for ProviderFactory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, danmo_agent::AgentError> {
            Ok(ProviderPreparation {
                provider: self.0.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    fn create_manager() -> (tempfile::TempDir, KnowledgeManager) {
        let temp = tempfile::tempdir().unwrap();
        let manager = KnowledgeManager::open(
            temp.path().join("product.db"),
            temp.path().join("knowledge"),
            KnowledgeConfig::default(),
        )
        .unwrap();
        (temp, manager)
    }

    #[test]
    fn splitter_handles_markdown_headings_cjk_and_chunks() {
        let md = "# Intro\n\n第一段介绍内容。\n\n## Details\n\nDetails body with enough tokens.\n";
        let chapters = split_markdown("doc-1", "Doc Title", md, 512);
        assert!(!chapters.is_empty());
        assert!(chapters
            .iter()
            .any(|chapter| chapter.path.contains("doc-1/Intro")));
        assert!(chapters
            .iter()
            .any(|chapter| chapter.text.contains("第一段介绍内容")));
        let chunks = split_chunks("doc-1/Intro", "Intro", &"word ".repeat(200), 10);
        assert!(chunks.len() > 1);
        assert_eq!(chunks[0].id, "doc-1/Intro/01");
        assert_eq!(chunks[1].id, "doc-1/Intro/02");
        assert!(cjk_bigrams("知识库搜索").contains("知识 识库 库搜 搜索"));
        assert!(fts_query("知识 搜索").contains("OR"));
    }

    #[test]
    fn manager_crud_persists_markdown_and_searches_bound_bases() {
        let (temp, manager) = create_manager();
        let default = manager.ensure_default_base().unwrap();
        assert_eq!(default.id, DEFAULT_KNOWLEDGE_BASE_ID);
        let base = manager
            .create_base(CreateKnowledgeBaseRequest {
                name: "Team KB".into(),
                description: "docs".into(),
            })
            .unwrap();
        assert_eq!(base.name, "Team KB");
        assert_eq!(manager.get_base(&base.id).unwrap().document_count, 0);
        let doc = manager
            .create_doc(
                &base.id,
                UpsertKnowledgeDocRequest {
                    title: "Rust Guide".into(),
                    content: "# Ownership\n\nRust ownership and borrowing rules.\n\n## Search\n\nBM25 ranking for knowledge snippets.".into(),
                },
            )
            .unwrap();
        assert_eq!(doc.title, "Rust Guide");
        assert!(temp
            .path()
            .join("knowledge")
            .join(&base.id)
            .join(format!("{}.md", doc.id))
            .is_file());
        let listed = manager.list_docs(&base.id).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].content.is_empty());
        let loaded = manager.get_doc(&doc.id).unwrap();
        assert!(loaded.content.contains("title: Rust Guide"));
        let hits = manager.search_hits(std::slice::from_ref(&base.id), "ownership borrowing", 3);
        assert!(!hits.is_empty());
        assert!(hits[0].content.contains("Rust ownership"));
        assert_eq!(hits[0].source, "bm25");
        assert!(manager
            .search(std::slice::from_ref(&base.id), "knowledge ranking", 3)
            .join("\n")
            .contains("BM25 ranking"));
        assert!(manager
            .search(&[DEFAULT_KNOWLEDGE_BASE_ID.into()], "ownership", 3)
            .is_empty());
        let updated = manager
            .update_doc(
                &doc.id,
                UpsertKnowledgeDocRequest {
                    title: "Rust Guide v2".into(),
                    content: "# Updated\n\nNew content about async tasks.".into(),
                },
            )
            .unwrap();
        assert_eq!(updated.title, "Rust Guide v2");
        assert!(manager
            .search(std::slice::from_ref(&base.id), "ownership", 3)
            .is_empty());
        assert!(!manager
            .search(std::slice::from_ref(&base.id), "async tasks", 3)
            .is_empty());
        manager.delete_doc(&doc.id).unwrap();
        assert!(manager.list_docs(&base.id).unwrap().is_empty());
        manager.delete_base(&base.id).unwrap();
        assert!(manager.get_base(&base.id).is_err());
        assert!(manager
            .list_bases()
            .unwrap()
            .iter()
            .any(|base| base.id == DEFAULT_KNOWLEDGE_BASE_ID));
    }

    #[test]
    fn manager_reloads_index_from_disk_on_open() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("knowledge");
        let db = temp.path().join("product.db");
        let doc_id = {
            let manager = KnowledgeManager::open(&db, &root, KnowledgeConfig::default()).unwrap();
            let base = manager
                .create_base(CreateKnowledgeBaseRequest {
                    name: "Reload".into(),
                    description: String::new(),
                })
                .unwrap();
            let doc = manager
                .create_doc(
                    &base.id,
                    UpsertKnowledgeDocRequest {
                        title: "Persisted".into(),
                        content: "# Persisted\n\nQuantum entanglement notes.".into(),
                    },
                )
                .unwrap();
            (base.id, doc.id)
        };
        let manager = KnowledgeManager::open(&db, &root, KnowledgeConfig::default()).unwrap();
        assert!(!manager
            .search(&[doc_id.0], "quantum entanglement", 3)
            .is_empty());
        assert!(manager
            .get_doc(&doc_id.1)
            .unwrap()
            .content
            .contains("Quantum"));
    }

    #[test]
    fn vector_hybrid_search_returns_hybrid_or_vector_hits() {
        let temp = tempfile::tempdir().unwrap();
        let manager = KnowledgeManager::open(
            temp.path().join("product.db"),
            temp.path().join("knowledge"),
            KnowledgeConfig {
                search_top_k: 3,
                chapter_max_tokens: 512,
                vector_hybrid: true,
            },
        )
        .unwrap();
        let base = manager
            .create_base(CreateKnowledgeBaseRequest {
                name: "Vectors".into(),
                description: String::new(),
            })
            .unwrap();
        manager
            .create_doc(
                &base.id,
                UpsertKnowledgeDocRequest {
                    title: "Vector".into(),
                    content: "# Vector\n\nSemantic retrieval notes.".into(),
                },
            )
            .unwrap();
        let hits = manager.search_hits(std::slice::from_ref(&base.id), "semantic retrieval", 3);
        assert!(!hits.is_empty());
        assert!(matches!(
            hits[0].source.as_str(),
            "hybrid" | "vector" | "bm25"
        ));
    }

    #[tokio::test]
    async fn product_turn_auto_injects_bound_knowledge_hits() {
        let temp = tempfile::tempdir().unwrap();
        let manager = KnowledgeManager::open(
            temp.path().join("product.db"),
            temp.path().join("knowledge"),
            KnowledgeConfig::default(),
        )
        .unwrap();
        let base = manager
            .create_base(CreateKnowledgeBaseRequest {
                name: "Runbooks".into(),
                description: String::new(),
            })
            .unwrap();
        manager
            .create_doc(
                &base.id,
                UpsertKnowledgeDocRequest {
                    title: "Deploy".into(),
                    content: "# Deploy\n\nProduction deployment runbook uses blue green rollout."
                        .into(),
                },
            )
            .unwrap();
        let agents = AgentManager::new(temp.path());
        let dir = temp.path().join("agents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.md"),
            format!(
                "---\nid: main\nname: Main\nmode: primary\nsteps: 5\nknowledge:\n  - {}\n---\nMain agent",
                base.id
            ),
        )
        .unwrap();
        let provider = Arc::new(TraceChatProvider::with_responses(vec![
            TraceChatProvider::text("done"),
        ]));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(ProviderFactory(provider.clone())),
            Arc::new(ToolCatalog::default()),
        );
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let products = crate::product::ProductManager::new(store, agent)
            .with_agents(agents.clone())
            .with_knowledge(manager)
            .with_tool_grants(knowledge_tool_ids());
        products
            .create_session(crate::product::CreateSessionRequest {
                content: "How do we deploy production?".into(),
                agent_id: "main".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        for _ in 0..100 {
            if !provider.exchanges().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let exchanges = provider.exchanges();
        assert!(!exchanges.is_empty());
        assert!(exchanges[0]
            .request
            .to_string()
            .contains("deployment runbook"));
    }

    #[tokio::test]
    async fn knowledge_rest_crud_matches_go_status_and_json_contract() {
        let temp = tempfile::tempdir().unwrap();
        let manager = KnowledgeManager::open(
            temp.path().join("product.db"),
            temp.path().join("knowledge"),
            KnowledgeConfig::default(),
        )
        .unwrap();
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
        let state = crate::AppState::local(catalog, settings).with_knowledge(manager);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, state.router()).await;
        });
        let client = reqwest::Client::new();
        let bases_url = format!("http://{address}/api/v1/knowledge/bases");
        let bases = client
            .get(&bases_url)
            .send()
            .await
            .unwrap()
            .json::<Vec<KnowledgeBase>>()
            .await
            .unwrap();
        assert_eq!(bases.len(), 1);
        assert_eq!(bases[0].id, DEFAULT_KNOWLEDGE_BASE_ID);
        let invalid_base = client
            .post(&bases_url)
            .json(&json!({"name": "  "}))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid_base.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(invalid_base.text().await.unwrap().contains("name required"));
        let created_base = client
            .post(&bases_url)
            .json(&json!({"name": "HTTP KB", "description": "from rest"}))
            .send()
            .await
            .unwrap();
        assert_eq!(created_base.status(), reqwest::StatusCode::CREATED);
        let base = created_base.json::<KnowledgeBase>().await.unwrap();
        assert_eq!(base.name, "HTTP KB");
        assert_eq!(base.description, "from rest");
        assert_eq!(base.document_count, 0);
        let docs_url = format!("{bases_url}/{}/docs", base.id);
        let created_doc = client
            .post(&docs_url)
            .json(&json!({"title": "HTTP Doc", "content": "# HTTP\n\nSearchable HTTP knowledge body."}))
            .send()
            .await
            .unwrap();
        assert_eq!(created_doc.status(), reqwest::StatusCode::CREATED);
        let doc = created_doc.json::<KnowledgeDoc>().await.unwrap();
        assert_eq!(doc.kb_id, base.id);
        assert_eq!(doc.title, "HTTP Doc");
        assert!(doc.content.contains("Searchable HTTP knowledge"));
        assert_eq!(doc.path, format!("{}/{}.md", base.id, doc.id));
        let docs = client
            .get(&docs_url)
            .send()
            .await
            .unwrap()
            .json::<Vec<Value>>()
            .await
            .unwrap();
        assert_eq!(docs.len(), 1);
        assert!(docs[0].get("content").is_none());
        let doc_url = format!("http://{address}/api/v1/knowledge/docs/{}", doc.id);
        let loaded = client
            .get(&doc_url)
            .send()
            .await
            .unwrap()
            .json::<KnowledgeDoc>()
            .await
            .unwrap();
        assert!(loaded.content.contains("title: HTTP Doc"));
        let updated_doc = client
            .put(&doc_url)
            .json(&json!({"title": "HTTP Doc v2", "content": "# Updated\n\nUpdated body."}))
            .send()
            .await
            .unwrap();
        assert_eq!(updated_doc.status(), reqwest::StatusCode::OK);
        assert_eq!(
            updated_doc.json::<KnowledgeDoc>().await.unwrap().title,
            "HTTP Doc v2"
        );
        let loaded_base = client
            .get(format!("{bases_url}/{}", base.id))
            .send()
            .await
            .unwrap()
            .json::<KnowledgeBase>()
            .await
            .unwrap();
        assert_eq!(loaded_base.document_count, 1);
        let updated_base = client
            .put(format!("{bases_url}/{}", base.id))
            .json(&json!({"name": "HTTP KB Renamed", "description": ""}))
            .send()
            .await
            .unwrap();
        assert_eq!(updated_base.status(), reqwest::StatusCode::OK);
        assert_eq!(
            updated_base.json::<KnowledgeBase>().await.unwrap().name,
            "HTTP KB Renamed"
        );
        let missing_base = client
            .get(format!("{bases_url}/missing"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing_base.status(), reqwest::StatusCode::NOT_FOUND);
        assert!(missing_base
            .text()
            .await
            .unwrap()
            .contains("knowledge base not found"));
        let invalid_doc = client
            .post(&docs_url)
            .json(&json!({"title": "", "content": "x"}))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid_doc.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(invalid_doc.text().await.unwrap().contains("title required"));
        let deleted_doc = client.delete(&doc_url).send().await.unwrap();
        assert_eq!(deleted_doc.status(), reqwest::StatusCode::OK);
        let deleted_id = base.id.clone();
        let deleted_base = client
            .delete(format!("{bases_url}/{}", base.id))
            .send()
            .await
            .unwrap();
        assert_eq!(deleted_base.status(), reqwest::StatusCode::OK);
        let bases = client
            .get(&bases_url)
            .send()
            .await
            .unwrap()
            .json::<Vec<KnowledgeBase>>()
            .await
            .unwrap();
        assert!(bases
            .iter()
            .any(|base| base.id == DEFAULT_KNOWLEDGE_BASE_ID));
        assert!(!bases.iter().any(|base| base.id == deleted_id));
    }

    #[tokio::test]
    async fn knowledge_tools_scope_search_and_list_to_agent_bindings() {
        let temp = tempfile::tempdir().unwrap();
        let manager = KnowledgeManager::open(
            temp.path().join("product.db"),
            temp.path().join("knowledge"),
            KnowledgeConfig::default(),
        )
        .unwrap();
        let base = manager
            .create_base(CreateKnowledgeBaseRequest {
                name: "Bound".into(),
                description: String::new(),
            })
            .unwrap();
        let other = manager
            .create_base(CreateKnowledgeBaseRequest {
                name: "Other".into(),
                description: String::new(),
            })
            .unwrap();
        let bound_doc = manager
            .create_doc(
                &base.id,
                UpsertKnowledgeDocRequest {
                    title: "Bound Doc".into(),
                    content: "# Bound\n\nBound knowledge needle.".into(),
                },
            )
            .unwrap();
        manager
            .create_doc(
                &other.id,
                UpsertKnowledgeDocRequest {
                    title: "Other Doc".into(),
                    content: "# Other\n\nOther knowledge needle.".into(),
                },
            )
            .unwrap();
        let agents = AgentManager::new(temp.path());
        let dir = temp.path().join("agents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("worker.md"),
            format!(
                "---\nid: worker\nname: Worker\nmode: subagent\nknowledge:\n  - {}\n---\nWorker",
                base.id
            ),
        )
        .unwrap();
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory),
            Arc::new(ToolCatalog::default()),
        );
        register_knowledge_tools(&agent, manager.clone(), agents).unwrap();
        let context = ToolContext {
            agent_id: "worker".into(),
            ..Default::default()
        };
        let missing_context = ToolContext {
            agent_id: "missing".into(),
            ..Default::default()
        };
        let search = KnowledgeToolHandler {
            operation: KnowledgeOperation::Search,
            knowledge: manager.clone(),
            agents: AgentManager::new(temp.path()),
        };
        let result = search
            .execute(
                json!({"query": "knowledge needle"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.content.contains("Bound knowledge needle"));
        assert!(!result.content.contains("Other knowledge needle"));
        let unbound = search
            .execute(
                json!({"query": "knowledge needle"}),
                &missing_context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(unbound.content.is_empty());
        let list = KnowledgeToolHandler {
            operation: KnowledgeOperation::ListDocs,
            knowledge: manager.clone(),
            agents: AgentManager::new(temp.path()),
        };
        let listed = list
            .execute(json!({}), &context, CancellationToken::new())
            .await
            .unwrap();
        assert!(listed.content.contains(&bound_doc.id));
        assert!(!listed.content.contains("Other Doc"));
        let get = KnowledgeToolHandler {
            operation: KnowledgeOperation::GetDoc,
            knowledge: manager,
            agents: AgentManager::new(temp.path()),
        };
        let fetched = get
            .execute(
                json!({"doc_id": bound_doc.id}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(fetched.content.starts_with("# Bound Doc"));
        let missing = get
            .execute(
                json!({"doc_id": "missing"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(missing.content, "document not found");
    }
}
