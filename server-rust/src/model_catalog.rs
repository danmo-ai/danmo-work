use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::model_metadata::{ModelsDevV2Adapter, ModelsDevV2Input};
use model_client::{ResolveOptions, ResolvedModel, Resolver};
use reqwest::{header::ETAG, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

const DEFAULT_MODELS_DEV_BASE: &str = "https://models.dev/experimental/v2.0";
const DAILY_UPDATE_INTERVAL_SECS: u64 = 24 * 60 * 60;
const INDEX_CACHE_FILE: &str = "providers-index.json";
const INDEX_META_FILE: &str = "providers-index.meta.json";

#[derive(Debug, thiserror::Error)]
pub enum ModelCatalogError {
    #[error("invalid provider id: {0}")]
    InvalidProvider(String),
    #[error("metadata unavailable for provider {0}: {1}")]
    MetadataUnavailable(String, String),
    #[error("catalog HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("catalog IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("catalog JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Llm(#[from] model_client::Error),
}

#[derive(Debug, Clone)]
pub struct ProviderDocument {
    pub value: Value,
    pub stale: bool,
    pub retrieved_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CatalogProvider {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub doc: String,
    pub env: Vec<String>,
    pub hash: String,
    pub bytes: u64,
    #[serde(alias = "model_count")]
    pub model_count: usize,
    pub types: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ProviderIndex {
    version: u32,
    providers: BTreeMap<String, CatalogProvider>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheMeta {
    etag: Option<String>,
    retrieved_at: u64,
}

struct UpdateRunningGuard(Arc<std::sync::atomic::AtomicBool>);
impl Drop for UpdateRunningGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

pub struct ModelCatalog {
    cache_dir: PathBuf,
    update_lock: Arc<Mutex<()>>,
    update_running: Arc<std::sync::atomic::AtomicBool>,
    bundled_dir: Option<PathBuf>,
    base_url: Url,
    http: reqwest::Client,
    resolver: Resolver,
    locks: dashmap::DashMap<String, Arc<Mutex<()>>>,
}

impl ModelCatalog {
    pub fn new(
        cache_dir: impl Into<PathBuf>,
        bundled_dir: Option<PathBuf>,
    ) -> Result<Self, ModelCatalogError> {
        Self::with_base_url(cache_dir, bundled_dir, DEFAULT_MODELS_DEV_BASE)
    }
    pub fn with_base_url(
        cache_dir: impl Into<PathBuf>,
        bundled_dir: Option<PathBuf>,
        base_url: &str,
    ) -> Result<Self, ModelCatalogError> {
        let cache_dir = cache_dir.into();
        std::fs::create_dir_all(&cache_dir)?;
        let mut base_url = Url::parse(base_url)
            .map_err(|_| ModelCatalogError::InvalidProvider(base_url.into()))?;
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }
        Ok(Self {
            cache_dir,
            update_lock: Arc::new(Mutex::new(())),
            update_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bundled_dir,
            base_url,
            http: reqwest::Client::new(),
            resolver: Resolver::builtin(),
            locks: dashmap::DashMap::new(),
        })
    }

    pub async fn provider_models(
        &self,
        provider_id: &str,
        force_refresh: bool,
    ) -> Result<ProviderDocument, ModelCatalogError> {
        validate_provider(provider_id)?;
        let lock = self
            .locks
            .entry(provider_id.into())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = lock.lock().await;
        let cached = self.read_cached(provider_id)?;
        if !force_refresh {
            if let Some(document) = cached.clone() {
                return Ok(document);
            }
        }
        match self.fetch(provider_id, cached.as_ref()).await {
            Ok(document) => Ok(document),
            Err(error) => {
                if let Some(document) = cached {
                    let mut stale = document;
                    stale.stale = true;
                    Ok(stale)
                } else {
                    Err(ModelCatalogError::MetadataUnavailable(
                        provider_id.into(),
                        error.to_string(),
                    ))
                }
            }
        }
    }

    pub async fn list_providers(
        &self,
        force_refresh: bool,
    ) -> Result<Vec<CatalogProvider>, ModelCatalogError> {
        let lock = self
            .locks
            .entry("__index__".into())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = lock.lock().await;
        let cached = self.read_cached_index()?;
        if !force_refresh {
            if let Some((entries, _)) = cached.clone() {
                return Ok(entries);
            }
        }
        match self
            .fetch_index(
                cached.as_ref().map(|(entries, _)| entries),
                cached.as_ref().map(|(_, meta)| meta),
            )
            .await
        {
            Ok(entries) => Ok(entries),
            Err(error) => {
                if let Some((entries, _)) = cached {
                    Ok(entries)
                } else {
                    let synthesized = self.synthesize_providers()?;
                    if synthesized.is_empty() {
                        Err(error)
                    } else {
                        Ok(synthesized)
                    }
                }
            }
        }
    }

    fn read_cached_index(
        &self,
    ) -> Result<Option<(Vec<CatalogProvider>, CacheMeta)>, ModelCatalogError> {
        let path = self.cache_dir.join(INDEX_CACHE_FILE);
        if let Some(value) = read_document(&path)? {
            let meta = read_meta(&self.cache_dir.join(INDEX_META_FILE))?.unwrap_or(CacheMeta {
                etag: None,
                retrieved_at: 0,
            });
            return Ok(Some((parse_index(value)?, meta)));
        }
        if let Some(dir) = &self.bundled_dir {
            for name in [INDEX_CACHE_FILE, "index.json"] {
                if let Some(value) = read_document(&dir.join(name))? {
                    return Ok(Some((
                        parse_index(value)?,
                        CacheMeta {
                            etag: None,
                            retrieved_at: 0,
                        },
                    )));
                }
            }
        }
        Ok(None)
    }

    async fn fetch_index(
        &self,
        cached: Option<&Vec<CatalogProvider>>,
        meta: Option<&CacheMeta>,
    ) -> Result<Vec<CatalogProvider>, ModelCatalogError> {
        let url = self.base_url.join("index.json").map_err(|error| {
            ModelCatalogError::MetadataUnavailable("index".into(), error.to_string())
        })?;
        let mut request = self.http.get(url);
        if cached.is_some() {
            if let Some(etag) = meta.and_then(|meta| meta.etag.as_deref()) {
                request = request.header(reqwest::header::IF_NONE_MATCH, etag);
            }
        }
        let response = request.send().await?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            return cached.cloned().ok_or_else(|| {
                ModelCatalogError::MetadataUnavailable(
                    "index".into(),
                    "304 without cached index".into(),
                )
            });
        }
        let response = response.error_for_status()?;
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let bytes = response.bytes().await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        let entries = parse_index(value)?;
        let retrieved_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        atomic_write(&self.cache_dir.join(INDEX_CACHE_FILE), &bytes)?;
        atomic_write(
            &self.cache_dir.join(INDEX_META_FILE),
            &serde_json::to_vec(&CacheMeta { etag, retrieved_at })?,
        )?;
        Ok(entries)
    }

    fn synthesize_providers(&self) -> Result<Vec<CatalogProvider>, ModelCatalogError> {
        let mut directories = vec![self.cache_dir.clone()];
        if let Some(dir) = &self.bundled_dir {
            directories.insert(0, dir.clone());
        }
        let mut summaries: BTreeMap<String, CatalogProvider> = BTreeMap::new();
        for directory in directories {
            let Ok(read_dir) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in read_dir {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.ends_with(".json")
                    || name.ends_with(".meta.json")
                    || name.ends_with(".previous.json")
                    || matches!(
                        name.as_str(),
                        "sync-state.json" | INDEX_CACHE_FILE | INDEX_META_FILE | "index.json"
                    )
                {
                    continue;
                }
                let Some(id) = name.strip_suffix(".json") else {
                    continue;
                };
                let Some(Some(value)) = read_document(&entry.path()).ok() else {
                    continue;
                };
                let summary = CatalogProvider {
                    id: id.to_string(),
                    name: value
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_string(),
                    doc: value
                        .get("doc")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    env: value
                        .get("env")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    hash: String::new(),
                    bytes: entry.metadata().map(|metadata| metadata.len()).unwrap_or(0),
                    model_count: value
                        .get("models")
                        .and_then(Value::as_object)
                        .map(|models| models.len())
                        .unwrap_or(0),
                    types: Vec::new(),
                };
                summaries.insert(id.to_string(), summary);
            }
        }
        Ok(summaries.into_values().collect())
    }

    pub async fn resolve(
        &self,
        provider_id: &str,
        model_id: &str,
        options: ResolveOptions,
    ) -> Result<ResolvedModel, ModelCatalogError> {
        let document = self.provider_models(provider_id, false).await?;
        let input =
            ModelsDevV2Input::from_provider_json(&serde_json::to_vec(&document.value)?, model_id)?;
        self.resolver
            .resolve(&ModelsDevV2Adapter, input, options)
            .map_err(ModelCatalogError::Llm)
    }

    fn read_cached(
        &self,
        provider_id: &str,
    ) -> Result<Option<ProviderDocument>, ModelCatalogError> {
        if let Some(document) = read_document(&self.cache_dir.join(format!("{provider_id}.json")))?
        {
            let meta = read_meta(&self.cache_dir.join(format!("{provider_id}.meta.json")))?
                .unwrap_or(CacheMeta {
                    etag: None,
                    retrieved_at: 0,
                });
            return Ok(Some(ProviderDocument {
                value: document,
                stale: false,
                retrieved_at: meta.retrieved_at.to_string(),
            }));
        }
        if let Some(dir) = &self.bundled_dir {
            if let Some(document) = read_document(&dir.join(format!("{provider_id}.json")))? {
                return Ok(Some(ProviderDocument {
                    value: document,
                    stale: false,
                    retrieved_at: "bundled".into(),
                }));
            }
        }
        Ok(None)
    }

    async fn fetch(
        &self,
        provider_id: &str,
        cached: Option<&ProviderDocument>,
    ) -> Result<ProviderDocument, ModelCatalogError> {
        let url = self
            .base_url
            .join(&format!("providers/{provider_id}.json"))
            .map_err(|error| {
                ModelCatalogError::MetadataUnavailable(provider_id.into(), error.to_string())
            })?;
        let previous_meta = read_meta(&self.cache_dir.join(format!("{provider_id}.meta.json")))?;
        let mut request = self.http.get(url);
        if cached.is_some() {
            if let Some(etag) = previous_meta.as_ref().and_then(|meta| meta.etag.as_deref()) {
                request = request.header(reqwest::header::IF_NONE_MATCH, etag);
            }
        }
        let response = request.send().await?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            return cached.cloned().ok_or_else(|| {
                ModelCatalogError::MetadataUnavailable(
                    provider_id.into(),
                    "304 without cached document".into(),
                )
            });
        }
        let response = response.error_for_status()?;
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let bytes = response.bytes().await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        let retrieved_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        atomic_write(&self.cache_dir.join(format!("{provider_id}.json")), &bytes)?;
        atomic_write(
            &self.cache_dir.join(format!("{provider_id}.meta.json")),
            &serde_json::to_vec(&CacheMeta { etag, retrieved_at })?,
        )?;
        Ok(ProviderDocument {
            value,
            stale: false,
            retrieved_at: retrieved_at.to_string(),
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncState {
    pub last_attempt_at: u64,
    pub last_success_at: u64,
    pub last_error: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct UpdateReport {
    pub attempted: bool,
    pub providers_updated: u32,
    pub state: SyncState,
}
#[derive(Debug, Clone, Serialize)]
pub struct CatalogStatus {
    pub state: SyncState,
    pub provider_count: u32,
    pub update_running: bool,
}

impl ModelCatalog {
    pub async fn update_metadata(&self, force: bool) -> Result<UpdateReport, ModelCatalogError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.update_metadata_at(force, now).await
    }

    pub async fn update_metadata_at(
        &self,
        force: bool,
        now: u64,
    ) -> Result<UpdateReport, ModelCatalogError> {
        let _guard = self.update_lock.lock().await;
        let mut state = self.sync_state()?;
        if !force
            && state.last_attempt_at > 0
            && now.saturating_sub(state.last_attempt_at) < DAILY_UPDATE_INTERVAL_SECS
        {
            return Ok(UpdateReport {
                attempted: false,
                providers_updated: 0,
                state,
            });
        }
        let _running = UpdateRunningGuard(self.update_running.clone());
        state.last_attempt_at = now;
        state.last_error.clear();
        self.write_sync_state(&state)?;
        let cached_index = self.read_cached_index()?;
        let (provider_ids, index_error) = match self
            .fetch_index(
                cached_index.as_ref().map(|(entries, _)| entries),
                cached_index.as_ref().map(|(_, meta)| meta),
            )
            .await
        {
            Ok(entries) => (
                entries
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect::<Vec<_>>(),
                None,
            ),
            Err(error) => (
                cached_index
                    .map(|(entries, _)| entries.into_iter().map(|entry| entry.id).collect())
                    .unwrap_or_else(|| self.cached_provider_ids().unwrap_or_default()),
                Some(error.to_string()),
            ),
        };
        let mut updated = 0;
        let mut errors = vec![];
        if let Some(error) = index_error {
            errors.push(format!("index: {error}"));
        }
        for provider_id in provider_ids {
            let cached = self.read_cached(&provider_id)?;
            match self.fetch(&provider_id, cached.as_ref()).await {
                Ok(_) => updated += 1,
                Err(error) => errors.push(format!("{provider_id}: {error}")),
            }
        }
        if errors.is_empty() {
            state.last_success_at = now;
        } else {
            state.last_error = errors.join("; ");
        }
        self.write_sync_state(&state)?;
        Ok(UpdateReport {
            attempted: true,
            providers_updated: updated,
            state,
        })
    }

    pub fn status(&self) -> Result<CatalogStatus, ModelCatalogError> {
        let provider_count = self
            .read_cached_index()?
            .map(|(entries, _)| entries.len())
            .unwrap_or_else(|| self.cached_provider_ids().map(|ids| ids.len()).unwrap_or(0));
        Ok(CatalogStatus {
            state: self.sync_state()?,
            provider_count: provider_count as u32,
            update_running: self
                .update_running
                .load(std::sync::atomic::Ordering::Acquire),
        })
    }

    fn sync_state(&self) -> Result<SyncState, ModelCatalogError> {
        let path = self.cache_dir.join("sync-state.json");
        if !path.exists() {
            return Ok(SyncState::default());
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }
    fn write_sync_state(&self, state: &SyncState) -> Result<(), ModelCatalogError> {
        atomic_write(
            &self.cache_dir.join("sync-state.json"),
            &serde_json::to_vec(state)?,
        )
    }
    fn cached_provider_ids(&self) -> Result<Vec<String>, ModelCatalogError> {
        let mut ids = vec![];
        for entry in std::fs::read_dir(&self.cache_dir)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if name.ends_with(".meta.json")
                || name.ends_with(".previous.json")
                || name == "sync-state.json"
                || name.starts_with('.')
            {
                continue;
            }
            if let Some(id) = name.strip_suffix(".json") {
                ids.push(id.to_string());
            }
        }
        ids.sort();
        Ok(ids)
    }
}
fn parse_index(value: Value) -> Result<Vec<CatalogProvider>, ModelCatalogError> {
    let index: ProviderIndex = serde_json::from_value(value)?;
    let mut entries: Vec<CatalogProvider> = index
        .providers
        .into_iter()
        .map(|(key, mut entry)| {
            if entry.id.is_empty() {
                entry.id = key;
            }
            entry
        })
        .collect();
    entries.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(entries)
}
fn validate_provider(provider_id: &str) -> Result<(), ModelCatalogError> {
    if provider_id.is_empty()
        || !provider_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(ModelCatalogError::InvalidProvider(provider_id.into()));
    }
    Ok(())
}
fn read_document(path: &Path) -> Result<Option<Value>, ModelCatalogError> {
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&std::fs::read(path)?)?))
}
fn read_meta(path: &Path) -> Result<Option<CacheMeta>, ModelCatalogError> {
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&std::fs::read(path)?)?))
}
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), ModelCatalogError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("catalog");
    let temp = path.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&temp, bytes)?;
    if path.exists() {
        let previous = path.with_extension("previous.json");
        let _ = std::fs::copy(path, previous);
    }
    std::fs::rename(temp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn lists_providers_from_v2_index_and_caches_manifest() {
        let server = MockServer::start().await;
        let index = json!({
            "version": 1,
            "providers": {
                "deepseek": {
                    "id": "deepseek",
                    "name": "DeepSeek",
                    "doc": "https://api-docs.deepseek.com",
                    "env": ["DEEPSEEK_API_KEY"],
                    "hash": "abc123",
                    "bytes": 42,
                    "model_count": 3,
                    "types": ["chat"]
                },
                "openai": {
                    "id": "openai",
                    "name": "OpenAI",
                    "doc": "https://platform.openai.com/docs",
                    "env": ["OPENAI_API_KEY"],
                    "hash": "def456",
                    "bytes": 21,
                    "model_count": 1,
                    "types": ["chat", "image"]
                }
            }
        });
        Mock::given(method("GET"))
            .and(path("/index.json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(index)
                    .insert_header("etag", "index-1"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let catalog = ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap();
        let providers = catalog.list_providers(false).await.unwrap();
        assert_eq!(providers.len(), 2);
        assert_eq!(providers[0].id, "deepseek");
        assert_eq!(providers[0].name, "DeepSeek");
        assert_eq!(providers[0].env, vec!["DEEPSEEK_API_KEY"]);
        assert_eq!(providers[0].model_count, 3);
        assert_eq!(providers[0].types, vec!["chat"]);
        assert_eq!(providers[1].id, "openai");
        let cached = catalog.list_providers(false).await.unwrap();
        assert_eq!(cached.len(), 2);
        assert_eq!(catalog.status().unwrap().provider_count, 2);
    }

    #[tokio::test]
    async fn daily_update_fetches_provider_index_then_shards() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/index.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "version": 1,
                "providers": {
                    "deepseek": {
                        "id": "deepseek",
                        "name": "DeepSeek",
                        "env": [],
                        "hash": "abc",
                        "bytes": 1,
                        "model_count": 1,
                        "types": ["chat"]
                    }
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":"deepseek","name":"DeepSeek","models":{}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let catalog = ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap();
        let report = catalog.update_metadata_at(false, 100).await.unwrap();
        assert!(report.attempted);
        assert_eq!(report.providers_updated, 1);
        assert_eq!(report.state.last_success_at, 100);
        assert!(report.state.last_error.is_empty());
        assert!(temp.path().join("deepseek.json").is_file());
    }

    #[tokio::test]
    async fn fetches_once_and_uses_cached_provider() {
        let server = MockServer::start().await;
        let provider = json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{}});
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(provider)
                    .insert_header("etag", "v1"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let catalog = ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap();
        let first = catalog.provider_models("deepseek", false).await.unwrap();
        let second = catalog.provider_models("deepseek", false).await.unwrap();
        assert_eq!(first.value["id"], "deepseek");
        assert_eq!(second.value["id"], "deepseek");
        assert!(!second.stale);
    }

    #[tokio::test]
    async fn failed_refresh_keeps_last_known_good() {
        let server = MockServer::start().await;
        let provider = json!({"id":"deepseek","name":"DeepSeek","models":{}});
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("deepseek.json"),
            serde_json::to_vec(&provider).unwrap(),
        )
        .unwrap();
        let catalog = ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap();
        let document = catalog.provider_models("deepseek", true).await.unwrap();
        assert!(document.stale);
        assert_eq!(document.value["id"], "deepseek");
    }

    #[tokio::test]
    async fn daily_update_is_skipped_until_interval_expires() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id":"deepseek","models":{}})),
            )
            .expect(0)
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("deepseek.json"),
            serde_json::to_vec(&json!({"id":"deepseek","models":{}})).unwrap(),
        )
        .unwrap();
        std::fs::write(
            temp.path().join("sync-state.json"),
            serde_json::to_vec(&SyncState {
                last_attempt_at: 1_000,
                last_success_at: 900,
                last_error: String::new(),
            })
            .unwrap(),
        )
        .unwrap();
        let catalog = ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap();
        let report = catalog.update_metadata_at(false, 1_100).await.unwrap();
        assert!(!report.attempted);
        assert_eq!(report.state.last_success_at, 900);
    }

    #[tokio::test]
    async fn daily_update_records_success_and_failure_without_losing_cache() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("deepseek.json"),
            serde_json::to_vec(&json!({"id":"deepseek","models":{}})).unwrap(),
        )
        .unwrap();
        let catalog = ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap();
        let report = catalog.update_metadata_at(false, 100_000).await.unwrap();
        assert!(report.attempted);
        assert!(!report.state.last_error.is_empty());
        assert_eq!(report.state.last_success_at, 0);
        let cached = catalog.provider_models("deepseek", false).await.unwrap();
        assert_eq!(cached.value["id"], "deepseek");
    }
}
