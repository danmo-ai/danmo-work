use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::json::Json;
use axum::extract::State;
use axum::http::StatusCode;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use crate::mcp::{ConnectorCatalogEntry, McpManager};
use crate::plugins::PluginManager;
use crate::product_config::ConfigManager;
use crate::skill_library::SkillManager;

const DEFAULT_CLAWHUB_BASE: &str = "https://clawhub.ai";
const DEFAULT_TECHLEADS_PACKAGE: &str = "@tech-leads-club/skills-catalog";
const JSDELIVR_BASE: &str = "https://cdn.jsdelivr.net/npm/";
const UNPKG_BASE: &str = "https://unpkg.com/";
const NPM_LATEST_URL: &str = "https://registry.npmjs.org/%s/latest";
const MAX_FILE_BYTES: usize = 5 << 20;
const MAX_FILES: usize = 400;
const CONNECTOR_DEPS_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MarketSource {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub platform: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repo: String,
    #[serde(rename = "ref", skip_serializing_if = "String::is_empty")]
    pub ref_: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub catalog_path: String,
    #[serde(skip_serializing)]
    pub token: String,
    /// Presence marker for editor UIs; the token itself is never serialized.
    #[serde(skip_deserializing)]
    pub has_token: bool,
    pub enabled: bool,
    pub priority: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MarketItem {
    pub kind: String,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub author: String,
    pub path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_deps: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub connector_deps: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub deps: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub uninstall_deps: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub compatibility: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MarketCatalog {
    pub schema_version: i64,
    pub items: Vec<MarketItem>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MarketListing {
    #[serde(flatten)]
    pub item: MarketItem,
    pub source_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source_name: String,
    #[serde(skip_serializing_if = "is_false")]
    pub installed: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MarketCatalogResponse {
    pub items: Vec<MarketListing>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InstallMarketRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub source_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub id: String,
    #[serde(rename = "ref")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub ref_: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub overwrite: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectorDepsRun {
    pub connector_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub script: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub log: String,
    pub phase: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InstallMarketResult {
    pub kind: String,
    pub id: String,
    pub source_id: String,
    #[serde(rename = "ref", skip_serializing_if = "String::is_empty")]
    pub ref_: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub installed: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deps_runs: Vec<ConnectorDepsRun>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub deps_script: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub deps_log: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UninstallMarketRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub run_cleanup: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub source_id: String,
    #[serde(rename = "ref")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub ref_: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UninstallMarketResult {
    pub kind: String,
    pub id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cleanup_runs: Vec<ConnectorDepsRun>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cleanup_script: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cleanup_log: String,
}

struct PackageDir {
    path: PathBuf,
    temp_root: Option<PathBuf>,
}

impl PackageDir {
    fn leased(path: PathBuf) -> Self {
        Self {
            path,
            temp_root: None,
        }
    }
    fn temp(path: PathBuf, root: PathBuf) -> Self {
        Self {
            path,
            temp_root: Some(root),
        }
    }
}

impl Drop for PackageDir {
    fn drop(&mut self) {
        if let Some(root) = &self.temp_root {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

fn temp_market_dir(prefix: &str) -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    for attempt in 0..100u32 {
        let candidate = base.join(format!(
            "dq-{prefix}-{}-{}-{}",
            std::process::id(),
            agent_store_now_nanos(),
            attempt
        ));
        if !candidate.exists() {
            std::fs::create_dir_all(&candidate).map_err(|error| error.to_string())?;
            return Ok(candidate);
        }
    }
    Err("failed to create temp market directory".into())
}

fn agent_store_now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|error| error.to_string())
}

async fn http_get_bytes(
    client: &reqwest::Client,
    url: &str,
    headers: &[(&str, String)],
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut request = client.get(url);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    if status.as_u16() >= 300 {
        return Err(format!("GET {url}: HTTP {}", status.as_u16()));
    }
    let mut data = bytes.to_vec();
    if data.len() > limit {
        data.truncate(limit);
    }
    Ok(data)
}

fn split_owner_repo(repo: &str) -> Result<(String, String), String> {
    let mut repo = repo.trim();
    repo = repo.strip_suffix(".git").unwrap_or(repo);
    if repo.starts_with("https://") || repo.starts_with("http://") {
        let trimmed = repo
            .strip_prefix("https://")
            .or_else(|| repo.strip_prefix("http://"))
            .unwrap_or(repo);
        let parts: Vec<&str> = trimmed.split('/').collect();
        if parts.len() < 3 {
            return Err(format!("invalid repo URL {repo:?}"));
        }
        return Ok((parts[1].to_string(), parts[2].to_string()));
    }
    let parts: Vec<&str> = repo.split('/').collect();
    if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
        return Err(format!("invalid repo {repo:?} (want owner/name)"));
    }
    Ok((parts[0].to_string(), parts[1].to_string()))
}

fn assert_zip_archive(data: &[u8], url: &str) -> Result<(), String> {
    if data.len() >= 4 && data[0] == b'P' && data[1] == b'K' {
        return Ok(());
    }
    let mut snip = String::from_utf8_lossy(data).trim().to_string();
    if snip.len() > 120 {
        let mut end = 120;
        while !snip.is_char_boundary(end) {
            end -= 1;
        }
        snip = format!("{}…", &snip[..end]);
    }
    let lower = snip.to_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        return Err(format!(
            "download from {url} returned HTML instead of a zip (anti-bot or login page); try Official (GitHub) or check network"
        ));
    }
    Err(format!(
        "download from {url} is not a zip archive (got {snip:?})"
    ))
}

fn sanitize_relative_zip_path(name: &str) -> Option<PathBuf> {
    let clean = Path::new(name);
    if clean.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in clean.components() {
        match component {
            std::path::Component::Normal(part) => out.push(part),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn extract_zip_subset(
    data: &[u8],
    dest: &Path,
    filter: impl Fn(&str) -> Option<String>,
    per_file_limit: u64,
) -> Result<usize, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(data)).map_err(|error| error.to_string())?;
    let mut extracted = 0usize;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| error.to_string())?;
        let name = file.name().replace('\\', "/");
        let Some(rel) = filter(&name) else {
            continue;
        };
        let Some(rel_path) = sanitize_relative_zip_path(&rel) else {
            continue;
        };
        let target = dest.join(rel_path);
        if file.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut content = Vec::new();
        let mut limited = (&mut file).take(per_file_limit);
        limited
            .read_to_end(&mut content)
            .map_err(|error| error.to_string())?;
        std::fs::write(&target, content).map_err(|error| error.to_string())?;
        extracted += 1;
    }
    Ok(extracted)
}

fn unzip_all(data: &[u8], dest: &Path, per_file_limit: u64) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(data)).map_err(|error| error.to_string())?;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| error.to_string())?;
        let name = file.name().replace('\\', "/");
        let Some(rel_path) = sanitize_relative_zip_path(&name) else {
            continue;
        };
        let target = dest.join(rel_path);
        if file.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut content = Vec::new();
        (&mut file)
            .take(per_file_limit)
            .read_to_end(&mut content)
            .map_err(|error| error.to_string())?;
        std::fs::write(&target, content).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn find_skill_root(dir: &Path) -> Result<PathBuf, String> {
    for entry in std::fs::read_dir(dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        if !entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            continue;
        }
        let path = entry.path();
        if path.join("SKILL.md").is_file() {
            return Ok(path);
        }
    }
    Err("SKILL.md not found".into())
}

struct GitMarket {
    source: MarketSource,
}

impl GitMarket {
    fn kind(&self) -> String {
        if self.source.kind.is_empty() {
            "git".into()
        } else {
            self.source.kind.clone()
        }
    }
    fn catalog_path(&self) -> String {
        if self.source.catalog_path.is_empty() {
            "catalog/index.json".into()
        } else {
            self.source.catalog_path.trim_start_matches('/').to_string()
        }
    }
    fn ref_or(&self, reference: &str) -> String {
        if !reference.is_empty() {
            reference.to_string()
        } else if !self.source.ref_.is_empty() {
            self.source.ref_.clone()
        } else {
            "main".into()
        }
    }
    fn is_local(&self) -> bool {
        let platform = self.source.platform.to_lowercase();
        platform == "local"
            || platform == "file"
            || self.source.repo.starts_with('/')
            || self.source.repo.starts_with("file://")
    }
    fn local_root(&self) -> String {
        let repo = self
            .source
            .repo
            .strip_prefix("file://")
            .unwrap_or(&self.source.repo);
        repo.to_string()
    }
    fn raw_url(&self, rel_path: &str, reference: &str) -> Result<String, String> {
        let (owner, name) = split_owner_repo(&self.source.repo)?;
        let rel_path = rel_path.trim_start_matches('/');
        match self.source.platform.to_lowercase().as_str() {
            "gitee" => Ok(format!(
                "https://gitee.com/{owner}/{name}/raw/{reference}/{rel_path}"
            )),
            "github" | "" => Ok(format!(
                "https://raw.githubusercontent.com/{owner}/{name}/{reference}/{rel_path}"
            )),
            "generic" => {
                let base = self
                    .source
                    .repo
                    .trim_end_matches(".git")
                    .trim_end_matches('/');
                Ok(format!("{base}/-/raw/{reference}/{rel_path}"))
            }
            _ => Ok(format!(
                "https://raw.githubusercontent.com/{owner}/{name}/{reference}/{rel_path}"
            )),
        }
    }
    fn archive_url(&self, reference: &str) -> Result<String, String> {
        let (owner, name) = split_owner_repo(&self.source.repo)?;
        match self.source.platform.to_lowercase().as_str() {
            "gitee" => Ok(format!(
                "https://gitee.com/{owner}/{name}/repository/archive/{reference}.zip"
            )),
            "github" | "" => Ok(format!(
                "https://codeload.github.com/{owner}/{name}/zip/refs/heads/{reference}"
            )),
            "generic" => {
                let base = self
                    .source
                    .repo
                    .trim_end_matches(".git")
                    .trim_end_matches('/');
                Ok(format!(
                    "{base}/-/archive/{reference}/{name}-{reference}.zip"
                ))
            }
            _ => Ok(format!(
                "https://codeload.github.com/{owner}/{name}/zip/refs/heads/{reference}"
            )),
        }
    }
    async fn http_get(&self, url: &str) -> Result<Vec<u8>, String> {
        let client = http_client()?;
        let mut headers: Vec<(&str, String)> = vec![
            ("User-Agent", "curl/8.7.1".into()),
            ("Accept", "*/*".into()),
        ];
        if !self.source.token.is_empty() {
            let prefix = if url.contains("github.com")
                || url.contains("githubusercontent.com")
                || url.contains("codeload.github.com")
            {
                "token"
            } else {
                "Bearer"
            };
            headers.push(("Authorization", format!("{prefix} {}", self.source.token)));
        }
        http_get_bytes(&client, url, &headers, 64 << 20).await
    }
    async fn read_repo_file(&self, rel_path: &str, reference: &str) -> Result<Vec<u8>, String> {
        let rel_path = rel_path.trim_start_matches('/');
        if self.is_local() {
            let path = Path::new(&self.local_root()).join(rel_path);
            return std::fs::read(path).map_err(|error| error.to_string());
        }
        let url = self.raw_url(rel_path, reference)?;
        self.http_get(&url).await
    }
    async fn fetch_catalog(&self) -> Result<MarketCatalog, String> {
        let data = self
            .read_repo_file(&self.catalog_path(), &self.ref_or(""))
            .await?;
        let mut catalog: MarketCatalog =
            serde_json::from_slice(&data).map_err(|error| format!("parse catalog: {error}"))?;
        catalog.source_id = self.source.id.clone();
        Ok(catalog)
    }
    async fn fetch_package(
        &self,
        item: &MarketItem,
        reference: &str,
    ) -> Result<PackageDir, String> {
        let reference = self.ref_or(reference);
        let pkg_path = item.path.replace('\\', "/");
        let pkg_path = pkg_path.trim_matches('/').to_string();
        if pkg_path.is_empty() || pkg_path.contains("..") {
            return Err(format!("invalid package path {:?}", item.path));
        }
        if self.is_local() {
            let src = Path::new(&self.local_root()).join(&pkg_path);
            let metadata =
                std::fs::metadata(&src).map_err(|error| format!("local package: {error}"))?;
            if !metadata.is_dir() {
                return Err(format!(
                    "local package is not a directory: {}",
                    src.display()
                ));
            }
            return Ok(PackageDir::leased(src));
        }
        let url = self.archive_url(&reference)?;
        let data = match self.http_get(&url).await {
            Ok(data) => data,
            Err(error) => {
                if self.source.platform.to_lowercase() != "gitee" {
                    if let Ok((owner, name)) = split_owner_repo(&self.source.repo) {
                        let alt = format!(
                            "https://codeload.github.com/{owner}/{name}/zip/refs/tags/{reference}"
                        );
                        if let Ok(alt_data) = self.http_get(&alt).await {
                            let _ = error;
                            return self.extract_git_package(alt_data, &alt, &pkg_path).await;
                        }
                    }
                }
                return Err(format!("download archive: {error}"));
            }
        };
        assert_zip_archive(&data, &url)?;
        self.extract_git_package(data, &url, &pkg_path).await
    }
    async fn extract_git_package(
        &self,
        data: Vec<u8>,
        url: &str,
        pkg_path: &str,
    ) -> Result<PackageDir, String> {
        let tmp_root = temp_market_dir("market")?;
        let prefix = format!("{pkg_path}/");
        let pkg_path_owned = pkg_path.to_string();
        let extracted = extract_zip_subset(
            &data,
            &tmp_root,
            move |name| {
                let (_top, rel) = name.split_once('/')?;
                if rel == pkg_path_owned || rel.starts_with(&prefix) {
                    Some(rel.to_string())
                } else {
                    None
                }
            },
            u64::MAX,
        );
        let extracted = match extracted {
            Ok(count) => count,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&tmp_root);
                return Err(format!("open archive from {url}: {error}"));
            }
        };
        if extracted == 0 {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err(format!("no files extracted for path {pkg_path:?}"));
        }
        let dest = tmp_root.join(pkg_path);
        if !dest.is_dir() {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err(format!("package path {pkg_path:?} not found in archive"));
        }
        Ok(PackageDir::temp(dest, tmp_root))
    }
}

fn sanitize_id_part(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .filter(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_' | '.')
        })
        .collect()
}

fn clawhub_catalog_id(owner: &str, slug: &str) -> String {
    let owner = sanitize_id_part(owner);
    let slug = sanitize_id_part(slug);
    if !owner.is_empty() {
        format!("{owner}__{slug}")
    } else {
        format!("clawhub__{slug}")
    }
}

fn slug_from_catalog_id(id: &str) -> String {
    let id = id.trim();
    if let Some(rest) = id.strip_prefix("clawhub__") {
        return rest.to_string();
    }
    if let Some(index) = id.rfind("__") {
        if index + 2 < id.len() {
            return id[index + 2..].to_string();
        }
    }
    id.to_string()
}

fn compatibility_from_metadata_value(raw: &Value) -> String {
    let Some(meta) = raw.as_object() else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(os_value) = meta.get("os") {
        let oses = match os_value {
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>(),
            Value::String(value) if !value.is_empty() => vec![value.as_str()],
            _ => Vec::new(),
        };
        if !oses.is_empty() {
            parts.push(format!("os:{}", oses.join(",")));
        }
    }
    for key in ["openclaw", "clawdbot", "clawdis"] {
        let Some(nested) = meta.get(key).and_then(Value::as_object) else {
            continue;
        };
        if let Some(install) = nested.get("install").and_then(Value::as_array) {
            if !install.is_empty() {
                let mut seen = BTreeSet::new();
                let mut kinds = Vec::new();
                for item in install {
                    let Some(kind) = item
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|kind| !kind.is_empty())
                    else {
                        continue;
                    };
                    if seen.insert(kind.to_string()) {
                        kinds.push(kind.to_string());
                    }
                }
                if kinds.is_empty() {
                    parts.push("needs:deps".into());
                } else {
                    parts.push(format!("needs:{}", kinds.join(",")));
                }
            }
        }
        if nested.get("config").is_some_and(|value| !value.is_null()) {
            parts.push("openclaw-config".into());
        }
    }
    parts.join("; ")
}

fn compatibility_from_skill_metadata(meta: &BTreeMap<String, String>) -> String {
    let mut parts = Vec::new();
    for key in ["openclaw", "clawdbot", "clawdis"] {
        let Some(raw) = meta.get(key).filter(|value| !value.trim().is_empty()) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(nested) = value.as_object() else {
            continue;
        };
        if let Some(install) = nested.get("install").and_then(Value::as_array) {
            if !install.is_empty() {
                let mut seen = BTreeSet::new();
                let mut kinds = Vec::new();
                for item in install {
                    let Some(kind) = item
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|kind| !kind.is_empty())
                    else {
                        continue;
                    };
                    if seen.insert(kind.to_string()) {
                        kinds.push(kind.to_string());
                    }
                }
                if kinds.is_empty() {
                    parts.push("needs:deps".into());
                } else {
                    parts.push(format!("needs:{}", kinds.join(",")));
                }
            }
        }
        if nested.get("config").is_some_and(|value| !value.is_null()) {
            parts.push("openclaw-config".into());
        }
    }
    parts.join("; ")
}

struct ClawhubMarket {
    source: MarketSource,
}

impl ClawhubMarket {
    fn base_url(&self) -> String {
        let repo = self.source.repo.trim().trim_end_matches('/');
        if repo.is_empty() {
            DEFAULT_CLAWHUB_BASE.into()
        } else {
            repo.to_string()
        }
    }
    fn catalog_limit(&self) -> usize {
        if let Ok(limit) = self.source.catalog_path.trim().parse::<usize>() {
            if limit > 0 {
                return limit.min(500);
            }
        }
        200
    }
    fn headers(&self, accept: &str) -> Vec<(&'static str, String)> {
        let mut headers = vec![
            (
                "Accept",
                if accept.is_empty() {
                    "*/*".into()
                } else {
                    accept.into()
                },
            ),
            ("User-Agent", "danmo-work-clawhub-market/1.0".into()),
        ];
        if !self.source.token.trim().is_empty() {
            headers.push((
                "Authorization",
                format!("Bearer {}", self.source.token.trim()),
            ));
        }
        headers
    }
    async fn http_get(&self, endpoint: &str, accept: &str) -> Result<Vec<u8>, String> {
        let client = http_client()?;
        let mut request = client.get(endpoint);
        for (name, value) in self.headers(accept) {
            request = request.header(name, value);
        }
        let response = request.send().await.map_err(|error| error.to_string())?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        let data = bytes.to_vec();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err("clawhub rate limited (429)".into());
        }
        if !status.is_success() {
            let msg = String::from_utf8_lossy(&data).trim().to_string();
            let msg = if msg.is_empty() {
                status.to_string()
            } else {
                msg
            };
            return Err(format!("clawhub GET {endpoint}: {msg}"));
        }
        Ok(data)
    }
    async fn fetch_catalog(&self) -> Result<MarketCatalog, String> {
        let limit = self.catalog_limit();
        let mut items = Vec::new();
        let mut cursor = String::new();
        while items.len() < limit {
            let mut endpoint = reqwest::Url::parse(&format!("{}/api/v1/skills", self.base_url()))
                .map_err(|error| error.to_string())?;
            endpoint
                .query_pairs_mut()
                .append_pair("limit", "50")
                .append_pair("sort", "recommended")
                .append_pair("nonSuspiciousOnly", "true");
            if !cursor.is_empty() {
                endpoint.query_pairs_mut().append_pair("cursor", &cursor);
            }
            let body = self.http_get(endpoint.as_str(), "application/json").await?;
            let response: Value = serde_json::from_slice(&body)
                .map_err(|error| format!("parse clawhub skills list: {error}"))?;
            let batch: Vec<Value> = response
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for raw in &batch {
                if let Some(item) = map_skill_listing(raw) {
                    items.push(item);
                    if items.len() >= limit {
                        break;
                    }
                }
            }
            cursor = response
                .get("nextCursor")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if cursor.is_empty() || batch.is_empty() {
                break;
            }
        }
        Ok(MarketCatalog {
            schema_version: 1,
            items,
            source_id: self.source.id.clone(),
        })
    }
    async fn fetch_package(
        &self,
        item: &MarketItem,
        reference: &str,
    ) -> Result<PackageDir, String> {
        let mut slug = item.path.replace('\\', "/").trim_matches('/').to_string();
        if slug.is_empty() {
            slug = slug_from_catalog_id(&item.id);
        }
        if slug.is_empty() || slug.contains("..") || slug.contains('/') {
            return Err(format!("invalid clawhub slug {:?}", item.path));
        }
        let version = if reference.trim().is_empty() {
            item.version.trim()
        } else {
            reference.trim()
        };
        let mut endpoint = reqwest::Url::parse(&format!("{}/api/v1/download", self.base_url()))
            .map_err(|error| error.to_string())?;
        endpoint.query_pairs_mut().append_pair("slug", &slug);
        if !version.is_empty() {
            endpoint.query_pairs_mut().append_pair("version", version);
        } else {
            endpoint.query_pairs_mut().append_pair("tag", "latest");
        }
        let client = http_client()?;
        let mut request = client.get(endpoint.as_str());
        for (name, value) in self.headers("*/*") {
            request = request.header(name, value);
        }
        let response = request.send().await.map_err(|error| error.to_string())?;
        let status = response.status();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_lowercase();
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        let body = bytes.to_vec();
        if status == reqwest::StatusCode::GONE {
            return Err(format!("clawhub skill version gone (410): {slug}"));
        }
        if !status.is_success() {
            let msg = String::from_utf8_lossy(&body).trim().to_string();
            let msg = if msg.is_empty() {
                status.to_string()
            } else {
                msg
            };
            return Err(format!("clawhub download {slug}: {msg}"));
        }
        if content_type.contains("json") || body.first() == Some(&b'{') {
            return self.fetch_from_github_handoff(&body).await;
        }
        let tmp_root = temp_market_dir("clawhub")?;
        let dest = tmp_root.join("skill");
        if let Err(error) = std::fs::create_dir_all(&dest) {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err(error.to_string());
        }
        if let Err(error) = unzip_all(&body, &dest, 20 << 20) {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err(error);
        }
        if !dest.join("SKILL.md").is_file() {
            match find_skill_root(&dest) {
                Ok(nested) => return Ok(PackageDir::temp(nested, tmp_root)),
                Err(_) => {
                    let _ = std::fs::remove_dir_all(&tmp_root);
                    return Err("clawhub package missing SKILL.md".into());
                }
            }
        }
        Ok(PackageDir::temp(dest, tmp_root))
    }
    async fn fetch_from_github_handoff(&self, body: &[u8]) -> Result<PackageDir, String> {
        let handoff: Value = serde_json::from_slice(body)
            .map_err(|error| format!("parse clawhub github handoff: {error}"))?;
        let archive_url = handoff
            .get("archiveUrl")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if archive_url.is_empty() {
            return Err("clawhub github handoff missing archiveUrl".into());
        }
        let data = self
            .http_get(archive_url, "")
            .await
            .map_err(|error| format!("clawhub github archive: {error}"))?;
        let tmp_root = temp_market_dir("clawhub-gh")?;
        let extract_root = tmp_root.join("extract");
        std::fs::create_dir_all(&extract_root).map_err(|error| error.to_string())?;
        if let Err(error) = unzip_all(&data, &extract_root, 20 << 20) {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err(error);
        }
        let mut base = extract_root.clone();
        let entries: Vec<_> = std::fs::read_dir(&extract_root)
            .map_err(|error| error.to_string())?
            .filter_map(Result::ok)
            .collect();
        if entries.len() == 1 && entries[0].file_type().is_ok_and(|kind| kind.is_dir()) {
            base = entries[0].path();
        }
        let pkg_path = handoff
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .replace('\\', "/");
        let pkg_path = pkg_path.trim_matches('/');
        let dest = if pkg_path.is_empty() {
            base
        } else {
            base.join(pkg_path)
        };
        if !dest.is_dir() {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err(format!(
                "clawhub github path {:?} not found in archive",
                handoff
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ));
        }
        if !dest.join("SKILL.md").is_file() {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err("clawhub github package missing SKILL.md".into());
        }
        Ok(PackageDir::temp(dest, tmp_root))
    }
}

fn map_skill_listing(raw: &Value) -> Option<MarketItem> {
    let slug = raw
        .get("slug")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if slug.is_empty() || slug.contains("..") {
        return None;
    }
    let mut owner = raw
        .get("ownerHandle")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if owner.is_empty() {
        owner = raw
            .get("owner")
            .and_then(|value| value.get("handle"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
    }
    let id = clawhub_catalog_id(&owner, slug);
    let mut name = raw
        .get("displayName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if name.is_empty() {
        name = slug.to_string();
    }
    let mut description = raw
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if description.is_empty() {
        description = raw
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
    }
    let mut version = raw
        .get("latestVersion")
        .and_then(|value| value.get("version"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if version.is_empty() {
        version = raw
            .get("tags")
            .and_then(|value| value.get("latest"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
    }
    let updated_at = raw
        .get("updatedAt")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .map(|millis| {
            OffsetDateTime::from_unix_timestamp(millis / 1000)
                .ok()
                .and_then(|time| time.format(&Rfc3339).ok())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let keywords = raw
        .get("topics")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let compatibility = raw
        .get("metadata")
        .map(compatibility_from_metadata_value)
        .unwrap_or_default();
    Some(MarketItem {
        kind: "skill".into(),
        id,
        name,
        description,
        keywords,
        version,
        author: owner,
        path: slug.to_string(),
        updated_at,
        compatibility,
        ..Default::default()
    })
}

struct TechleadsMarket {
    source: MarketSource,
    cache: Mutex<Option<(String, Value)>>,
}

impl TechleadsMarket {
    fn new(source: MarketSource) -> Self {
        Self {
            source,
            cache: Mutex::new(None),
        }
    }
    fn package_name(&self) -> String {
        let repo = self.source.repo.trim();
        if repo.is_empty() {
            DEFAULT_TECHLEADS_PACKAGE.into()
        } else if repo.starts_with('@') {
            repo.into()
        } else {
            DEFAULT_TECHLEADS_PACKAGE.into()
        }
    }
    fn version_pin(&self) -> String {
        let reference = self.source.ref_.trim();
        if reference.is_empty() || reference == "main" || reference == "master" {
            "latest".into()
        } else {
            reference.into()
        }
    }
    async fn http_get(&self, endpoint: &str) -> Result<Vec<u8>, String> {
        let client = http_client()?;
        let response = client
            .get(endpoint)
            .header("Accept", "*/*")
            .header("User-Agent", "danmo-work-techleads-market/1.0")
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        let body = bytes.to_vec();
        if !status.is_success() {
            let mut msg = String::from_utf8_lossy(&body).trim().to_string();
            if msg.len() > 200 {
                let mut end = 200;
                while !msg.is_char_boundary(end) {
                    end -= 1;
                }
                msg.truncate(end);
            }
            let msg = if msg.is_empty() {
                status.to_string()
            } else {
                msg
            };
            return Err(format!("GET {endpoint}: {msg}"));
        }
        if body.len() > MAX_FILE_BYTES {
            return Err("response too large".into());
        }
        Ok(body)
    }
    async fn http_get_fallback(&self, primary: &str, fallback: &str) -> Result<Vec<u8>, String> {
        match self.http_get(primary).await {
            Ok(data) => Ok(data),
            Err(error) => {
                if fallback.is_empty() || fallback == primary {
                    Err(error)
                } else {
                    self.http_get(fallback).await
                }
            }
        }
    }
    async fn resolve_latest(&self) -> Result<String, String> {
        let pkg = self.package_name();
        let url = NPM_LATEST_URL.replace("%s", &pkg);
        let body = self.http_get(&url).await?;
        let meta: Value = serde_json::from_slice(&body).map_err(|error| error.to_string())?;
        Ok(meta
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string())
    }
    async fn load_registry(&self) -> Result<(String, Value), String> {
        if let Some(snapshot) = self.cache.lock().expect("techleads cache lock").clone() {
            if !snapshot.0.is_empty() && !snapshot.1.is_null() {
                return Ok(snapshot);
            }
        }
        let mut version = self.version_pin();
        if version == "latest" {
            if let Ok(resolved) = self.resolve_latest().await {
                if !resolved.is_empty() {
                    version = resolved;
                }
            }
        }
        let pkg = self.package_name();
        let primary = format!("{JSDELIVR_BASE}{pkg}@{version}/skills-registry.json");
        let fallback = format!("{UNPKG_BASE}{pkg}@{version}/skills-registry.json");
        let body = self.http_get_fallback(&primary, &fallback).await?;
        let reg: Value = serde_json::from_slice(&body)
            .map_err(|error| format!("parse techleads registry: {error}"))?;
        let snapshot = (version, reg);
        *self.cache.lock().expect("techleads cache lock") = Some(snapshot.clone());
        Ok(snapshot)
    }
    async fn fetch_catalog(&self) -> Result<MarketCatalog, String> {
        let (pkg_version, registry) = self.load_registry().await?;
        let deprecated: BTreeSet<String> = registry
            .get("deprecated")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("name").and_then(Value::as_str))
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mut items = Vec::new();
        if let Some(skills) = registry.get("skills").and_then(Value::as_array) {
            for skill in skills {
                let name = skill
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let path_raw = skill
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if name.is_empty()
                    || deprecated.contains(&name)
                    || name.contains("..")
                    || path_raw.contains("..")
                {
                    continue;
                }
                let path = path_raw.replace('\\', "/").trim_matches('/').to_string();
                if path.is_empty() {
                    continue;
                }
                let version = {
                    let value = skill
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if value.is_empty() {
                        pkg_version.clone()
                    } else {
                        value.to_string()
                    }
                };
                let author = skill
                    .get("author")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let category = skill
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let keywords = if category.is_empty() {
                    Vec::new()
                } else {
                    vec![category.clone()]
                };
                items.push(MarketItem {
                    kind: "skill".into(),
                    id: format!("tlc__{}", sanitize_techleads_id(&name)),
                    name,
                    description: skill
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    category,
                    version,
                    author,
                    path,
                    keywords,
                    ..Default::default()
                });
            }
        }
        Ok(MarketCatalog {
            schema_version: 1,
            items,
            source_id: self.source.id.clone(),
        })
    }
    async fn fetch_package(
        &self,
        item: &MarketItem,
        _reference: &str,
    ) -> Result<PackageDir, String> {
        let (pkg_version, registry) = self.load_registry().await?;
        let skill_name = if let Some(rest) = item.id.strip_prefix("tlc__") {
            rest.to_string()
        } else if !item.name.is_empty() {
            item.name.clone()
        } else {
            item.id.clone()
        };
        let skills = registry
            .get("skills")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut entry = skills
            .iter()
            .find(|skill| skill.get("name").and_then(Value::as_str) == Some(skill_name.as_str()))
            .cloned();
        if entry.is_none() {
            let path = item.path.replace('\\', "/");
            let path = path.trim_matches('/');
            entry = skills
                .iter()
                .find(|skill| {
                    skill
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim_matches('/')
                        == path
                })
                .cloned();
        }
        let Some(entry) = entry else {
            return Err(format!(
                "techleads skill {skill_name:?} not found in registry"
            ));
        };
        let entry_name = entry
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(deprecated) = registry
            .get("deprecated")
            .and_then(Value::as_array)
            .and_then(|items| {
                items.iter().find(|item| {
                    item.get("name").and_then(Value::as_str) == Some(entry_name.as_str())
                })
            })
        {
            let message = deprecated
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(format!(
                "techleads skill {entry_name:?} is deprecated: {message}"
            ));
        }
        let files: Vec<String> = entry
            .get("files")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if files.is_empty() {
            return Err(format!("techleads skill {entry_name:?} has no files"));
        }
        if files.len() > MAX_FILES {
            return Err(format!(
                "techleads skill {entry_name:?} has too many files ({})",
                files.len()
            ));
        }
        let mut version = self.version_pin();
        if version == "latest" && !pkg_version.is_empty() {
            version = pkg_version;
        }
        let tmp_root = temp_market_dir("techleads")?;
        let dest = tmp_root.join("skill");
        std::fs::create_dir_all(&dest).map_err(|error| error.to_string())?;
        let pkg = self.package_name();
        let entry_path = entry
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_matches('/');
        let base_primary = format!("{JSDELIVR_BASE}{pkg}@{version}/skills/{entry_path}");
        let base_fallback = format!("{UNPKG_BASE}{pkg}@{version}/skills/{entry_path}");
        for rel in files {
            let rel = rel.replace('\\', "/");
            let rel = rel.trim_matches('/');
            if rel.is_empty() || rel.contains("..") {
                let _ = std::fs::remove_dir_all(&tmp_root);
                return Err(format!("invalid skill file path {rel:?}"));
            }
            let data = match self
                .http_get_fallback(
                    &format!("{base_primary}/{rel}"),
                    &format!("{base_fallback}/{rel}"),
                )
                .await
            {
                Ok(data) => data,
                Err(error) => {
                    let _ = std::fs::remove_dir_all(&tmp_root);
                    return Err(format!("download {rel}: {error}"));
                }
            };
            let out = dest.join(rel);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&out, data).map_err(|error| error.to_string())?;
        }
        if !dest.join("SKILL.md").is_file() {
            let _ = std::fs::remove_dir_all(&tmp_root);
            return Err("techleads package missing SKILL.md".into());
        }
        Ok(PackageDir::temp(dest, tmp_root))
    }
}

fn sanitize_techleads_id(value: &str) -> String {
    let mut out = String::new();
    for ch in value.trim().to_lowercase().chars() {
        match ch {
            'a'..='z' | '0'..='9' | '-' | '_' | '.' => out.push(ch),
            ' ' => out.push('-'),
            _ => {}
        }
    }
    if out.is_empty() {
        "skill".into()
    } else {
        out
    }
}

enum MarketAdapter {
    Git(GitMarket),
    Clawhub(ClawhubMarket),
    Techleads(TechleadsMarket),
}

impl MarketAdapter {
    fn new(source: &MarketSource) -> Option<Self> {
        match source.kind.trim().to_lowercase().as_str() {
            "" | "git" => Some(Self::Git(GitMarket {
                source: source.clone(),
            })),
            "clawhub" => Some(Self::Clawhub(ClawhubMarket {
                source: source.clone(),
            })),
            "techleads" | "tlc" | "tech-leads-club" => {
                Some(Self::Techleads(TechleadsMarket::new(source.clone())))
            }
            _ => None,
        }
    }
    fn source_id(&self) -> &str {
        match self {
            Self::Git(market) => &market.source.id,
            Self::Clawhub(market) => &market.source.id,
            Self::Techleads(market) => &market.source.id,
        }
    }
    fn kind(&self) -> String {
        match self {
            Self::Git(market) => market.kind(),
            Self::Clawhub(market) => {
                if market.source.kind.is_empty() {
                    "clawhub".into()
                } else {
                    market.source.kind.clone()
                }
            }
            Self::Techleads(market) => {
                if market.source.kind.is_empty() {
                    "techleads".into()
                } else {
                    market.source.kind.clone()
                }
            }
        }
    }
    async fn fetch_catalog(&self) -> Result<MarketCatalog, String> {
        match self {
            Self::Git(market) => market.fetch_catalog().await,
            Self::Clawhub(market) => market.fetch_catalog().await,
            Self::Techleads(market) => market.fetch_catalog().await,
        }
    }
    async fn fetch_package(
        &self,
        item: &MarketItem,
        reference: &str,
    ) -> Result<PackageDir, String> {
        match self {
            Self::Git(market) => market.fetch_package(item, reference).await,
            Self::Clawhub(market) => market.fetch_package(item, reference).await,
            Self::Techleads(market) => market.fetch_package(item, reference).await,
        }
    }
}

#[derive(Clone)]
struct CatalogCache {
    items: Vec<MarketListing>,
    warnings: Vec<String>,
    at: Instant,
}

#[derive(Clone)]
pub struct MarketManager {
    config: ConfigManager,
    skills: SkillManager,
    mcp: McpManager,
    plugins: PluginManager,
    cache: std::sync::Arc<Mutex<Option<CatalogCache>>>,
}

impl MarketManager {
    pub fn new(
        config: ConfigManager,
        skills: SkillManager,
        mcp: McpManager,
        plugins: PluginManager,
    ) -> Self {
        Self {
            config,
            skills,
            mcp,
            plugins,
            cache: std::sync::Arc::new(Mutex::new(None)),
        }
    }

    fn config_sources(&self) -> Result<(Vec<MarketSource>, Duration), String> {
        let config = self
            .config
            .get_config()
            .map_err(|error| error.to_string())?;
        let market = config.get("market").cloned().unwrap_or_else(|| json!({}));
        let mut ttl_hours = market
            .get("cacheTtlHours")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if ttl_hours <= 0 {
            ttl_hours = 6;
        }
        let sources: Vec<MarketSource> = market
            .get("sources")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        Ok((sources, Duration::from_secs((ttl_hours as u64) * 3600)))
    }

    fn adapters(&self, sources: &[MarketSource]) -> Vec<MarketAdapter> {
        sources
            .iter()
            .filter(|source| source.enabled && !source.id.is_empty())
            .filter_map(MarketAdapter::new)
            .collect()
    }

    pub fn list_sources(&self) -> Result<Vec<MarketSource>, String> {
        let (mut sources, _) = self.config_sources()?;
        sources.sort_by_key(|source| source.priority);
        for source in &mut sources {
            source.has_token = !source.token.is_empty();
            source.token.clear();
        }
        Ok(sources)
    }

    pub async fn list_catalog(
        &self,
        refresh: bool,
    ) -> Result<(Vec<MarketListing>, Vec<String>), String> {
        let (sources, ttl) = self.config_sources()?;
        if !refresh {
            if let Some(cache) = self.cache.lock().expect("market cache lock").clone() {
                if cache.at.elapsed() < ttl {
                    let mut items = cache.items;
                    self.enrich_installed(&mut items);
                    return Ok((items, cache.warnings));
                }
            }
        }
        let mut source_priority = BTreeMap::new();
        let mut source_name = BTreeMap::new();
        for source in &sources {
            source_priority.insert(source.id.clone(), source.priority);
            source_name.insert(source.id.clone(), source.name.clone());
        }
        let adapters = self.adapters(&sources);
        let mut listings = Vec::new();
        let mut warnings = Vec::new();
        for adapter in &adapters {
            let name = source_name
                .get(adapter.source_id())
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| adapter.source_id().to_string());
            let catalog = match adapter.fetch_catalog().await {
                Ok(catalog) => catalog,
                Err(error) => {
                    warnings.push(format!("{name} 访问失败: {error}"));
                    continue;
                }
            };
            for item in catalog.items {
                if item.kind == "connector" && is_product_builtin_connector(&item.id) {
                    continue;
                }
                listings.push(MarketListing {
                    item,
                    source_id: adapter.source_id().to_string(),
                    source_name: name.clone(),
                    installed: false,
                });
            }
        }
        listings.sort_by(|left, right| {
            let lp = source_priority
                .get(&left.source_id)
                .copied()
                .unwrap_or_default();
            let rp = source_priority
                .get(&right.source_id)
                .copied()
                .unwrap_or_default();
            lp.cmp(&rp)
                .then_with(|| left.item.kind.cmp(&right.item.kind))
                .then_with(|| left.item.id.cmp(&right.item.id))
        });
        self.enrich_installed(&mut listings);
        *self.cache.lock().expect("market cache lock") = Some(CatalogCache {
            items: listings.clone(),
            warnings: warnings.clone(),
            at: Instant::now(),
        });
        Ok((listings, warnings))
    }

    fn enrich_installed(&self, list: &mut [MarketListing]) {
        for entry in list {
            match entry.item.kind.as_str() {
                "skill" => {
                    entry.installed = self.skills.get(&entry.item.id).is_ok();
                }
                "connector" => {
                    entry.installed = self.mcp.find_by_catalog_id(&entry.item.id).is_some();
                }
                "plugin" => {
                    entry.installed = self
                        .plugins
                        .list_installed()
                        .iter()
                        .any(|plugin| plugin.name == entry.item.id);
                }
                _ => {}
            }
        }
    }

    fn invalidate_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            *cache = None;
        }
    }

    pub async fn install(
        &self,
        request: &InstallMarketRequest,
    ) -> Result<InstallMarketResult, String> {
        if request.source_id.is_empty() || request.id.is_empty() || request.kind.is_empty() {
            return Err("sourceId, kind, and id are required".into());
        }
        let (sources, _) = self.config_sources()?;
        let adapters = self.adapters(&sources);
        let Some(adapter) = adapters
            .iter()
            .find(|adapter| adapter.source_id() == request.source_id)
        else {
            return Err(format!(
                "market source {:?} not found or disabled",
                request.source_id
            ));
        };
        let catalog = adapter.fetch_catalog().await?;
        let Some(item) = catalog
            .items
            .into_iter()
            .find(|item| item.id == request.id && item.kind == request.kind)
        else {
            return Err(format!(
                "item {}/{} not found in source {}",
                request.kind, request.id, request.source_id
            ));
        };
        let mut result = InstallMarketResult {
            kind: request.kind.clone(),
            id: request.id.clone(),
            source_id: request.source_id.clone(),
            ref_: request.ref_.clone(),
            version: item.version.clone(),
            ..Default::default()
        };
        match request.kind.as_str() {
            "skill" => {
                self.install_skill(
                    adapter,
                    &item,
                    &request.ref_,
                    request.overwrite,
                    &mut result,
                )
                .await?;
            }
            "connector" => {
                if is_product_builtin_connector(&request.id) {
                    return Err(format!(
                        "connector {:?} is a product builtin (auto-seeded); configure it under Connectors — not installable from the market",
                        request.id
                    ));
                }
                self.install_connector(
                    adapter,
                    &item,
                    &request.ref_,
                    request.overwrite,
                    &mut result,
                )
                .await?;
            }
            "plugin" => {
                self.install_plugin(adapter, &item, &request.ref_, &mut result)
                    .await?;
            }
            other => return Err(format!("unsupported kind {other:?}")),
        }
        self.invalidate_cache();
        Ok(result)
    }

    async fn install_skill(
        &self,
        adapter: &MarketAdapter,
        item: &MarketItem,
        reference: &str,
        overwrite: bool,
        result: &mut InstallMarketResult,
    ) -> Result<(), String> {
        if self.skills.get(&item.id).is_ok() && !overwrite {
            result.skipped.push(item.id.clone());
            return Ok(());
        }
        let package = adapter.fetch_package(item, reference).await?;
        let mut import = self
            .skills
            .import(&package.path.to_string_lossy())
            .map_err(|error| error.to_string())?;
        let previous_id = import.skill.id.clone();
        if !item.id.is_empty() && import.skill.id != item.id {
            import.skill.id = item.id.clone();
            for file in &mut import.files {
                file.skill_id = item.id.clone();
                file.id = format!("{}:{}", item.id, file.path);
            }
        }
        import.skill.body = crate::skill_library::normalize_skill_body_refs_after_id_change(
            &import.skill.body,
            &import.skill.id,
            &previous_id,
        );
        import.skill.source = "market".into();
        if !item.name.is_empty() {
            import.skill.name = item.name.clone();
        }
        if !item.description.is_empty() && import.skill.description.is_empty() {
            import.skill.description = item.description.clone();
        }
        if !item.compatibility.is_empty() && import.skill.compatibility.is_empty() {
            import.skill.compatibility = item.compatibility.clone();
        }
        let source_id = adapter.source_id().to_string();
        import.skill.market_source = source_id.clone();
        let metadata = import.skill.metadata.get_or_insert_with(BTreeMap::new);
        metadata.insert("market.source".into(), source_id);
        if !reference.is_empty() {
            metadata.insert("market.ref".into(), reference.to_string());
        } else {
            metadata.remove("market.ref");
        }
        if !item.version.is_empty() {
            metadata.insert("market.version".into(), item.version.clone());
            if metadata.get("version").is_none_or(|value| value.is_empty()) {
                metadata.insert("version".into(), item.version.clone());
            }
        }
        let kind = adapter.kind();
        if kind == "clawhub" {
            let mut slug = item.path.replace('\\', "/").trim_matches('/').to_string();
            if slug.is_empty() {
                slug = item.id.clone();
            }
            let owner = item.author.trim().to_string();
            if !owner.is_empty() {
                metadata.insert("clawhub.owner".into(), owner.clone());
            }
            metadata.insert("clawhub.slug".into(), slug.clone());
            metadata.insert(
                "clawhub.url".into(),
                if owner.is_empty() {
                    format!("https://clawhub.ai/skills/{slug}")
                } else {
                    format!("https://clawhub.ai/{owner}/skills/{slug}")
                },
            );
            if import.skill.compatibility.is_empty() {
                import.skill.compatibility = compatibility_from_skill_metadata(metadata);
            }
        }
        if matches!(kind.as_str(), "techleads" | "tlc" | "tech-leads-club") {
            let mut name = item.name.trim().to_string();
            if name.is_empty() {
                name = item.id.trim_start_matches("tlc__").to_string();
            }
            metadata.insert("techleads.name".into(), name);
            let path = item.path.replace('\\', "/");
            let path = path.trim_matches('/');
            if !path.is_empty() {
                metadata.insert("techleads.path".into(), path.to_string());
            }
            if !item.category.is_empty() {
                metadata.insert("techleads.category".into(), item.category.clone());
            }
            metadata.insert(
                "techleads.url".into(),
                "https://tech-leads-club.github.io/agent-skills/".into(),
            );
            if !item.author.is_empty() {
                metadata.insert("techleads.author".into(), item.author.clone());
            }
        }
        import.skill.dir.clear();
        import.skill.source_path.clear();
        if let Some(metadata) = import.skill.metadata.as_mut() {
            metadata.remove("real_path");
        }
        let skill = self
            .skills
            .upsert(import.skill)
            .map_err(|error| error.to_string())?;
        let _ = self.skills.delete_files(&skill.id);
        for mut file in import.files {
            let source_path = package.path.join(&file.path);
            let bytes = std::fs::read(&source_path).map_err(|error| error.to_string())?;
            file.size = bytes.len() as i64;
            file.content = Some(base64::engine::general_purpose::STANDARD.encode(&bytes));
            self.skills
                .upsert_file(file)
                .map_err(|error| error.to_string())?;
        }
        result.installed.push(skill.id);
        Ok(())
    }

    async fn install_connector(
        &self,
        adapter: &MarketAdapter,
        item: &MarketItem,
        reference: &str,
        overwrite: bool,
        result: &mut InstallMarketResult,
    ) -> Result<(), String> {
        let existing = self.mcp.find_by_catalog_id(&item.id);
        if let Some(existing) = &existing {
            if !overwrite {
                result.skipped.push(existing.id.clone());
                return Ok(());
            }
        }
        let package = adapter.fetch_package(item, reference).await?;
        if let Some((script_rel, log_out)) =
            run_connector_deps_for_package(&package.path, item).await?
        {
            result.deps_runs.push(ConnectorDepsRun {
                connector_id: item.id.clone(),
                script: script_rel.clone(),
                log: log_out.clone(),
                phase: "install".into(),
            });
            result.deps_script = script_rel;
            result.deps_log = log_out;
        }
        let entry = import_connector(&package.path)?;
        let mut entry = entry;
        if !item.id.is_empty() {
            entry.id = item.id.clone();
        }
        if !item.name.is_empty() {
            entry.name = item.name.clone();
        }
        if !item.description.is_empty() && entry.description.is_empty() {
            entry.description = item.description.clone();
        }
        if !item.category.is_empty() && entry.category.is_empty() {
            entry.category = item.category.clone();
        }
        if entry.transport.is_empty() || entry.transport == "stdio" {
            let is_codegraph_command = entry.id == crate::experts::CODEGRAPH_SERVER_ID
                || entry.command == "codegraph"
                || entry.command == "codegraph.exe";
            if is_codegraph_command {
                let bin = crate::experts::resolve_codegraph_bin();
                if !bin.is_empty()
                    && (entry.id == crate::experts::CODEGRAPH_SERVER_ID
                        || entry.command.is_empty()
                        || entry.command == "codegraph"
                        || entry.command == "codegraph.exe")
                {
                    entry.command = bin;
                }
            }
            if entry.id == crate::experts::CODEGRAPH_SERVER_ID && entry.env.trim().is_empty() {
                entry.env = crate::experts::codegraph_mcp_env().to_string();
            }
        }
        let source_id = adapter.source_id().to_string();
        let mut request = crate::mcp::install_catalog_entry(&entry, &entry.name);
        request.catalog_id = entry.id.clone();
        request.market_source = source_id;
        if entry.id == crate::experts::CODEGRAPH_SERVER_ID {
            request.network = "deny".into();
            if request.env.trim().is_empty() {
                request.env = crate::experts::codegraph_mcp_env().to_string();
            }
        }
        if let Some(existing) = existing {
            let server = self
                .mcp
                .update(&existing.id, request)
                .await
                .map_err(|error| error.to_string())?;
            result.installed.push(server.id.clone());
            let _ = self.mcp.refresh_tools(&server.id).await;
            return Ok(());
        }
        request.id = entry.id.clone();
        let server = self
            .mcp
            .create(request)
            .await
            .map_err(|error| error.to_string())?;
        result.installed.push(server.id.clone());
        let _ = self.mcp.refresh_tools(&server.id).await;
        Ok(())
    }

    async fn install_plugin(
        &self,
        adapter: &MarketAdapter,
        item: &MarketItem,
        reference: &str,
        result: &mut InstallMarketResult,
    ) -> Result<(), String> {
        let package = adapter.fetch_package(item, reference).await?;
        let deps_script = resolve_connector_deps_script(&package.path, &item.deps)?
            .map(|(rel, _)| rel)
            .unwrap_or_default();
        let installed = self
            .plugins
            .install_plugin_files(&package.path)
            .map_err(|error| format!("install plugin {}: {error}", item.id))?;
        self.plugins
            .set_market_source(&installed.name, adapter.source_id())
            .map_err(|error| format!("install plugin {}: {error}", item.id))?;
        if !deps_script.is_empty() {
            let root = PathBuf::from(&installed.root_path);
            let script_path = root.join(deps_script.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Err(error) = run_deps_script(&root, &script_path, &installed.name).await {
                return Err(format!("install plugin {}: {error}", item.id));
            }
        }
        let root = PathBuf::from(&installed.root_path);
        let skill_dir = root.join("skills");
        if skill_dir.is_dir() {
            self.skills.register_plugin_skill_dir(skill_dir);
        }
        self.mcp.set_plugin_mcp_files(self.plugins.mcp_files());
        if root.join("mcp.json").is_file() {
            self.mcp.auto_discover_all().await;
        }
        result.installed.push(item.id.clone());
        Ok(())
    }

    pub async fn uninstall(
        &self,
        request: &UninstallMarketRequest,
    ) -> Result<UninstallMarketResult, String> {
        if request.kind.is_empty() || request.id.is_empty() {
            return Err("kind and id are required".into());
        }
        let mut out = UninstallMarketResult {
            kind: request.kind.clone(),
            id: request.id.clone(),
            ..Default::default()
        };
        match request.kind.as_str() {
            "skill" => {
                let skill = self
                    .skills
                    .get(&request.id)
                    .map_err(|_| format!("skill {:?} not found", request.id))?;
                if skill.source != "market" || skill.market_source.is_empty() {
                    return Err(format!(
                        "skill {:?} was not installed from the market",
                        request.id
                    ));
                }
                self.skills
                    .delete(&request.id)
                    .map_err(|error| error.to_string())?;
                let _ = self.skills.delete_files(&request.id);
            }
            "connector" => {
                let Some(server) = self.mcp.find_by_catalog_id(&request.id) else {
                    return Err(format!("connector {:?} not found", request.id));
                };
                if server.market_source.is_empty() {
                    return Err(format!(
                        "connector {:?} was not installed from the market",
                        request.id
                    ));
                }
                if request.run_cleanup {
                    self.run_connector_cleanup(request, &server, &mut out)
                        .await?;
                }
                self.mcp
                    .delete(&server.id)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            "plugin" => {
                if let Some(plugin) = self
                    .plugins
                    .list_installed()
                    .into_iter()
                    .find(|plugin| plugin.name == request.id)
                {
                    if !plugin.builtin && plugin.market_source != "builtin" {
                        let root = PathBuf::from(&plugin.root_path);
                        if let Ok(Some((_, script_path))) =
                            resolve_connector_uninstall_script(&root, &item_empty_uninstall_deps())
                        {
                            let _ = run_deps_script(&root, &script_path, &request.id).await;
                        }
                    }
                }
                self.plugins
                    .uninstall_plugin(&request.id)
                    .map_err(|error| error.to_string())?;
                self.mcp.set_plugin_mcp_files(self.plugins.mcp_files());
            }
            other => return Err(format!("unsupported kind {other:?}")),
        }
        self.invalidate_cache();
        Ok(out)
    }

    async fn run_connector_cleanup(
        &self,
        request: &UninstallMarketRequest,
        server: &crate::mcp::McpServer,
        out: &mut UninstallMarketResult,
    ) -> Result<(), String> {
        let source_id = if request.source_id.trim().is_empty() {
            server.market_source.clone()
        } else {
            request.source_id.clone()
        };
        let (sources, _) = self.config_sources()?;
        let adapters = self.adapters(&sources);
        let Some(adapter) = adapters
            .iter()
            .find(|adapter| adapter.source_id() == source_id)
        else {
            return Err(format!("market source {source_id:?} not found for cleanup"));
        };
        let catalog = adapter.fetch_catalog().await?;
        let item = catalog
            .items
            .into_iter()
            .find(|item| item.id == request.id && item.kind == "connector")
            .unwrap_or_else(|| MarketItem {
                kind: "connector".into(),
                id: request.id.clone(),
                path: format!("connectors/{}", request.id),
                ..Default::default()
            });
        let package = adapter
            .fetch_package(&item, &request.ref_)
            .await
            .map_err(|error| format!("fetch connector package for cleanup: {error}"))?;
        let script = resolve_connector_uninstall_script(&package.path, &item.uninstall_deps)?;
        let Some((script_rel, script_path)) = script else {
            return Ok(());
        };
        let log_out = run_deps_script(&package.path, &script_path, &item.id).await?;
        out.cleanup_runs.push(ConnectorDepsRun {
            connector_id: item.id.clone(),
            script: script_rel.clone(),
            log: log_out.clone(),
            phase: "uninstall".into(),
        });
        out.cleanup_script = script_rel;
        out.cleanup_log = log_out;
        Ok(())
    }
}

fn item_empty_uninstall_deps() -> BTreeMap<String, String> {
    BTreeMap::new()
}

fn is_product_builtin_connector(id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() {
        return false;
    }
    if matches!(id, "github-mcp" | "github" | "danmo-make" | "danmo-novel") {
        return true;
    }
    crate::mcp::default_connector_catalog()
        .iter()
        .any(|entry| entry.id == id && matches!(entry.id.as_str(), "github"))
}

fn import_connector(dir: &Path) -> Result<ConnectorCatalogEntry, String> {
    let text = std::fs::read_to_string(dir.join("connector.json"))
        .map_err(|error| format!("read connector.json: {error}"))?;
    let mut entry: ConnectorCatalogEntry =
        serde_json::from_str(&text).map_err(|error| format!("parse connector.json: {error}"))?;
    if entry.id.is_empty() {
        entry.id = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    if entry.name.is_empty() {
        return Err("connector.json: name is required".into());
    }
    entry.transport = entry.transport.trim().to_string();
    if entry.transport.is_empty() {
        return Err("connector.json: transport is required".into());
    }
    if entry.auth.is_empty() {
        entry.auth = "none".into();
    }
    Ok(entry)
}

fn deps_platform() -> String {
    match std::env::consts::OS {
        "macos" => "darwin".into(),
        "linux" => "linux".into(),
        "windows" => "windows".into(),
        other => other.into(),
    }
}

fn default_deps_rel_path(platform: &str) -> String {
    if platform == "windows" {
        "deps/windows.ps1".into()
    } else {
        format!("deps/{platform}.sh")
    }
}

fn default_uninstall_deps_rel_path(platform: &str) -> String {
    if platform == "windows" {
        "deps/uninstall-windows.ps1".into()
    } else {
        format!("deps/uninstall-{platform}.sh")
    }
}

fn resolve_package_relative_script(package_dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let normalized = rel.replace('\\', "/");
    let cleaned = normalized.trim_start_matches("./");
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.starts_with("../")
        || Path::new(cleaned).is_absolute()
        || cleaned.contains("..")
    {
        return Err(format!("deps script path {rel:?} escapes package"));
    }
    let abs = package_dir.join(cleaned);
    let metadata =
        std::fs::metadata(&abs).map_err(|error| format!("deps script {rel:?}: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("deps script {rel:?} is a directory"));
    }
    Ok(abs)
}

fn resolve_connector_deps_script(
    package_dir: &Path,
    catalog_deps: &BTreeMap<String, String>,
) -> Result<Option<(String, PathBuf)>, String> {
    let platform = deps_platform();
    if !catalog_deps.is_empty() {
        if let Some(path) = catalog_deps.get(&platform) {
            let path = path.trim();
            if path.is_empty() {
                return Err(format!("deps[{platform}] is empty"));
            }
            let abs = resolve_package_relative_script(package_dir, path)?;
            return Ok(Some((path.replace('\\', "/"), abs)));
        }
        let mut keys: Vec<&String> = catalog_deps.keys().collect();
        keys.sort();
        return Err(format!(
            "connector deps: no script for platform {platform:?} (have {keys:?})"
        ));
    }
    let deps_root = package_dir.join("deps");
    match std::fs::metadata(&deps_root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
        Ok(metadata) if !metadata.is_dir() => return Err("deps is not a directory".into()),
        Ok(_) => {}
    }
    let rel = default_deps_rel_path(&platform);
    let abs = package_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if !abs.is_file() {
        return Err(format!(
            "connector deps: {rel} missing for platform {platform:?}"
        ));
    }
    Ok(Some((rel, abs)))
}

fn resolve_connector_uninstall_script(
    package_dir: &Path,
    catalog_uninstall: &BTreeMap<String, String>,
) -> Result<Option<(String, PathBuf)>, String> {
    let platform = deps_platform();
    if !catalog_uninstall.is_empty() {
        if let Some(path) = catalog_uninstall.get(&platform) {
            let path = path.trim();
            if path.is_empty() {
                return Err(format!("uninstallDeps[{platform}] is empty"));
            }
            let abs = resolve_package_relative_script(package_dir, path)?;
            return Ok(Some((path.replace('\\', "/"), abs)));
        }
        let mut keys: Vec<&String> = catalog_uninstall.keys().collect();
        keys.sort();
        return Err(format!(
            "connector uninstallDeps: no script for platform {platform:?} (have {keys:?})"
        ));
    }
    let rel = default_uninstall_deps_rel_path(&platform);
    let abs = package_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if !abs.is_file() {
        return Ok(None);
    }
    Ok(Some((rel, abs)))
}

async fn run_deps_script(
    package_dir: &Path,
    script_abs: &Path,
    connector_id: &str,
) -> Result<String, String> {
    let home = crate::product_config::default_work_home()
        .to_string_lossy()
        .into_owned();
    let mut command = if cfg!(windows)
        || script_abs
            .to_string_lossy()
            .to_lowercase()
            .ends_with(".ps1")
    {
        let mut command = tokio::process::Command::new("powershell");
        command
            .arg("-NoProfile")
            .arg("-ExecutionPolicy")
            .arg("Bypass")
            .arg("-File")
            .arg(script_abs);
        command
    } else {
        let mut command = tokio::process::Command::new("/bin/bash");
        command.arg(script_abs);
        command
    };
    command
        .current_dir(package_dir)
        .env("DANMO_HOME", &home)
        .env("WORK_HOME", &home)
        .env("CONNECTOR_ID", connector_id)
        .env("GOARCH", crate::env_tar::linux_arch())
        .env("GOOS", deps_platform())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let output = match tokio::time::timeout(CONNECTOR_DEPS_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(format!("deps script failed: {error}")),
        Err(_) => return Err("deps script timed out after 30m0s".into()),
    };
    let mut combined = output.stdout;
    combined.extend_from_slice(&output.stderr);
    let log = String::from_utf8_lossy(&combined).trim().to_string();
    if !output.status.success() {
        if log.is_empty() {
            return Err(format!("deps script failed: {}", output.status));
        }
        return Err(format!("deps script failed: {}\n{log}", output.status));
    }
    Ok(log)
}

async fn run_connector_deps_for_package(
    package_dir: &Path,
    item: &MarketItem,
) -> Result<Option<(String, String)>, String> {
    let Some((rel, abs)) = resolve_connector_deps_script(package_dir, &item.deps)? else {
        return Ok(None);
    };
    let log = run_deps_script(package_dir, &abs, &item.id).await?;
    Ok(Some((rel, log)))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct MarketCatalogQuery {
    refresh: String,
}

fn market_error(error: String) -> crate::ApiError {
    crate::ApiError::new(StatusCode::BAD_REQUEST, error)
}

pub(crate) fn redact_config_tokens(config: &mut Value) {
    if let Some(sources) = config
        .get_mut("market")
        .and_then(|market| market.get_mut("sources"))
        .and_then(Value::as_array_mut)
    {
        for source in sources {
            let has_token = source
                .get("token")
                .and_then(Value::as_str)
                .is_some_and(|token| !token.trim().is_empty());
            source["hasToken"] = json!(has_token);
            source["token"] = json!("");
        }
    }
}

pub(crate) fn preserve_config_tokens(patch: &mut Value, existing: &Value) {
    let existing_tokens = existing
        .get("market")
        .and_then(|market| market.get("sources"))
        .and_then(Value::as_array)
        .map(|sources| {
            sources
                .iter()
                .filter_map(|source| {
                    let id = source.get("id").and_then(Value::as_str)?.trim();
                    let token = source.get("token").and_then(Value::as_str)?;
                    (!id.is_empty() && !token.is_empty()).then(|| (id.to_owned(), token.to_owned()))
                })
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let Some(sources) = patch
        .get_mut("market")
        .and_then(|market| market.get_mut("sources"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for source in sources {
        if let Some(object) = source.as_object_mut() {
            object.remove("hasToken");
            let id = object.get("id").and_then(Value::as_str).unwrap_or_default();
            let blank = object
                .get("token")
                .and_then(Value::as_str)
                .is_none_or(|token| token.trim().is_empty());
            if blank {
                if let Some(token) = existing_tokens.get(id) {
                    object.insert("token".into(), json!(token));
                }
            }
        }
    }
}

pub(crate) async fn list_sources(
    State(state): State<crate::AppState>,
) -> Result<Json<Vec<MarketSource>>, crate::ApiError> {
    let manager = crate::market_manager(&state)?;
    manager
        .list_sources()
        .map(Json)
        .map_err(crate::ApiError::internal)
}

pub(crate) async fn list_catalog(
    State(state): State<crate::AppState>,
    crate::json::FirstValueQuery(query): crate::json::FirstValueQuery<MarketCatalogQuery>,
) -> Result<Json<MarketCatalogResponse>, crate::ApiError> {
    let manager = crate::market_manager(&state)?;
    let refresh = query.refresh.eq_ignore_ascii_case("true") || query.refresh == "1";
    let (items, warnings) = manager
        .list_catalog(refresh)
        .await
        .map_err(crate::ApiError::internal)?;
    Ok(Json(MarketCatalogResponse { items, warnings }))
}

pub(crate) async fn install_item(
    State(state): State<crate::AppState>,
    Json(request): Json<InstallMarketRequest>,
) -> Result<Json<InstallMarketResult>, crate::ApiError> {
    let manager = crate::market_manager(&state)?;
    manager
        .install(&request)
        .await
        .map(Json)
        .map_err(market_error)
}

pub(crate) async fn uninstall_item(
    State(state): State<crate::AppState>,
    Json(request): Json<UninstallMarketRequest>,
) -> Result<Json<UninstallMarketResult>, crate::ApiError> {
    let manager = crate::market_manager(&state)?;
    manager
        .uninstall(&request)
        .await
        .map(Json)
        .map_err(market_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    fn setup_market() -> (
        tempfile::TempDir,
        MarketManager,
        McpManager,
        PluginManager,
        String,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("market");
        write_file(
            &repo.join("catalog/index.json"),
            &json!({
                "schemaVersion": 1,
                "items": [
                    {"kind":"skill","id":"skill-one","name":"Skill One","description":"Item desc","path":"skills/skill-one"},
                    {"kind":"skill","id":"github","name":"GitHub Builtin","path":"skills/github"},
                    {"kind":"connector","id":"conn-one","name":"Conn One","description":"Conn desc","path":"connectors/conn-one"},
                    {"kind":"connector","id":"github","name":"GitHub Builtin","path":"connectors/github"},
                    {"kind":"plugin","id":"plugin-one","name":"Plugin One","path":"plugins/plugin-one"}
                ]
            })
            .to_string(),
        );
        write_file(
            &repo.join("skills/skill-one/SKILL.md"),
            "---\nname: Original\ndescription: Original desc\n---\nSee `references/note.md`\n",
        );
        write_file(
            &repo.join("skills/skill-one/references/note.md"),
            "note body",
        );
        write_file(
            &repo.join("skills/github/SKILL.md"),
            "---\nname: github\ndescription: x\n---\nbody\n",
        );
        write_file(
            &repo.join("connectors/github/connector.json"),
            &json!({"id":"github","name":"GitHub","transport":"stdio","command":"gh"}).to_string(),
        );
        write_file(
            &repo.join("connectors/conn-one/connector.json"),
            &json!({
                "id":"conn-one","name":"Conn One","description":"Conn json desc",
                "transport":"stdio","command":"echo","args":"hi","auth":"none"
            })
            .to_string(),
        );
        write_file(
            &repo.join("plugins/plugin-one/plugin.json"),
            &json!({"name":"plugin-one","version":"1.0.0","description":"Plugin desc"}).to_string(),
        );
        write_file(
            &repo.join("plugins/plugin-one/skills/plugin-skill/SKILL.md"),
            "---\nname: plugin-skill\ndescription: inside plugin\n---\nbody\n",
        );

        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        config
            .update_config(&json!({
                "market": {
                    "cacheTtlHours": 6,
                    "sources": [
                        {"id":"disabled","name":"Disabled","kind":"git","enabled":false,"priority":0},
                        {
                            "id":"local","name":"Local Market","kind":"git","platform":"local",
                            "repo": repo.to_string_lossy(), "enabled": true, "priority": 1
                        }
                    ]
                }
            }))
            .unwrap();
        let data_dir = temp.path().join("work/data");
        let skills = SkillManager::new(&data_dir);
        let mcp = McpManager::open(&data_dir, None).unwrap();
        let plugins = PluginManager::new(&data_dir);
        let market = MarketManager::new(config, skills, mcp.clone(), plugins.clone());
        (
            temp,
            market,
            mcp,
            plugins,
            repo.to_string_lossy().into_owned(),
        )
    }

    #[tokio::test]
    async fn local_git_market_lists_and_installs_skill_connector_plugin() {
        let (_temp, market, mcp, plugins, _repo) = setup_market();
        let sources = market.list_sources().unwrap();
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].id, "disabled");
        assert_eq!(sources[1].id, "local");

        let (items, warnings) = market.list_catalog(true).await.unwrap();
        assert!(warnings.is_empty());
        assert_eq!(items.len(), 4);
        assert_eq!(
            items
                .iter()
                .map(|listing| listing.item.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["connector", "plugin", "skill", "skill"]
        );
        assert!(items.iter().all(|listing| !listing.installed));
        assert!(!items
            .iter()
            .any(|listing| listing.item.kind == "connector" && listing.item.id == "github"));

        let skill = items
            .iter()
            .find(|listing| listing.item.id == "skill-one")
            .unwrap();
        assert_eq!(skill.source_id, "local");
        assert_eq!(skill.source_name, "Local Market");

        let result = market
            .install(&InstallMarketRequest {
                source_id: "local".into(),
                kind: "skill".into(),
                id: "skill-one".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.installed, vec!["skill-one"]);
        assert!(result.skipped.is_empty());
        let installed = market.skills.get("skill-one").unwrap();
        assert_eq!(installed.source, "market");
        assert_eq!(installed.market_source, "local");
        assert!(installed.body.contains("skill-one/references/note.md"));
        assert_eq!(installed.name, "Skill One");
        let metadata = installed.metadata.as_ref().unwrap();
        assert_eq!(
            metadata.get("market.source").map(String::as_str),
            Some("local")
        );
        let file = market
            .skills
            .file("skill-one", "references/note.md")
            .unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(file.content.unwrap())
            .unwrap();
        assert_eq!(bytes, b"note body");

        let skipped = market
            .install(&InstallMarketRequest {
                source_id: "local".into(),
                kind: "skill".into(),
                id: "skill-one".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(skipped.skipped, vec!["skill-one"]);
        assert!(skipped.installed.is_empty());

        let (items, _) = market.list_catalog(true).await.unwrap();
        let skill = items
            .iter()
            .find(|listing| listing.item.id == "skill-one")
            .unwrap();
        assert!(skill.installed);

        let connector = market
            .install(&InstallMarketRequest {
                source_id: "local".into(),
                kind: "connector".into(),
                id: "conn-one".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(connector.installed, vec!["conn-one"]);
        let server = mcp.find_by_catalog_id("conn-one").unwrap();
        assert_eq!(server.market_source, "local");
        assert_eq!(server.command, "echo");

        let builtin_err = market
            .install(&InstallMarketRequest {
                source_id: "local".into(),
                kind: "connector".into(),
                id: "github".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(builtin_err.contains("product builtin"));

        let plugin = market
            .install(&InstallMarketRequest {
                source_id: "local".into(),
                kind: "plugin".into(),
                id: "plugin-one".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(plugin.installed, vec!["plugin-one"]);
        let installed_plugin = plugins
            .list_installed()
            .into_iter()
            .find(|plugin| plugin.name == "plugin-one")
            .unwrap();
        assert!(Path::new(&installed_plugin.root_path)
            .join("plugin.json")
            .is_file());
        assert_eq!(installed_plugin.components.skills, vec!["plugin-skill"]);
        assert_eq!(installed_plugin.market_source, "local");
        let (items, _) = market.list_catalog(true).await.unwrap();
        let plugin_listing = items
            .iter()
            .find(|listing| listing.item.kind == "plugin" && listing.item.id == "plugin-one")
            .unwrap();
        assert!(plugin_listing.installed);

        let uninstalled = market
            .uninstall(&UninstallMarketRequest {
                kind: "plugin".into(),
                id: "plugin-one".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(uninstalled.kind, "plugin");
        assert!(!plugins
            .list_installed()
            .iter()
            .any(|plugin| plugin.name == "plugin-one"));
        let (items, _) = market.list_catalog(true).await.unwrap();
        let plugin_listing = items
            .iter()
            .find(|listing| listing.item.kind == "plugin" && listing.item.id == "plugin-one")
            .unwrap();
        assert!(!plugin_listing.installed);

        market
            .uninstall(&UninstallMarketRequest {
                kind: "connector".into(),
                id: "conn-one".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(mcp.find_by_catalog_id("conn-one").is_none());

        market
            .uninstall(&UninstallMarketRequest {
                kind: "skill".into(),
                id: "skill-one".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(market.skills.get("skill-one").is_err());
    }

    #[test]
    fn adapters_map_metadata_and_urls() {
        let raw = json!({
            "slug":"my-skill",
            "displayName":"My Skill",
            "summary":"Summary",
            "topics":["a","b"],
            "ownerHandle":"Owner!",
            "updatedAt": 1700000000000i64,
            "latestVersion":{"version":"1.2.0"},
            "metadata":{"os":["darwin","linux"],"openclaw":{"install":[{"kind":"node"},{"kind":"node"},{"kind":"uv"}],"config":{"x":1}}}
        });
        let item = map_skill_listing(&raw).unwrap();
        assert_eq!(item.id, "owner__my-skill");
        assert_eq!(item.kind, "skill");
        assert_eq!(item.name, "My Skill");
        assert_eq!(item.version, "1.2.0");
        assert_eq!(item.author, "Owner!");
        assert_eq!(item.path, "my-skill");
        assert_eq!(item.keywords, vec!["a", "b"]);
        assert!(item.compatibility.contains("os:darwin,linux"));
        assert!(item.compatibility.contains("needs:node,uv"));
        assert!(item.compatibility.contains("openclaw-config"));
        assert!(item.updated_at.starts_with("2023-"));
        assert_eq!(slug_from_catalog_id("clawhub__abc"), "abc");
        assert_eq!(slug_from_catalog_id("owner__abc"), "abc");
        assert_eq!(sanitize_techleads_id("My Skill!"), "my-skill");
        assert_eq!(clawhub_catalog_id("Owner!", "My_Skill"), "owner__my_skill");
        assert!(is_product_builtin_connector("github"));
        assert!(is_product_builtin_connector("github-mcp"));
        assert!(!is_product_builtin_connector("composio"));

        let source = MarketSource {
            id: "git".into(),
            platform: "github".into(),
            repo: "https://github.com/owner/name.git".into(),
            ref_: "main".into(),
            ..Default::default()
        };
        let git = GitMarket { source };
        assert_eq!(
            git.raw_url("catalog/index.json", "main").unwrap(),
            "https://raw.githubusercontent.com/owner/name/main/catalog/index.json"
        );
        assert_eq!(
            git.archive_url("main").unwrap(),
            "https://codeload.github.com/owner/name/zip/refs/heads/main"
        );
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("deps")).unwrap();
        std::fs::write(temp.path().join("deps/darwin.sh"), "echo hi").unwrap();
        let script = resolve_connector_deps_script(temp.path(), &BTreeMap::new()).unwrap();
        if deps_platform() == "darwin" {
            assert_eq!(script.unwrap().0, "deps/darwin.sh");
        }
    }

    fn make_test_zip(entries: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, content) in entries {
                zip.start_file(*name, options).unwrap();
                zip.write_all(content.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[tokio::test]
    async fn clawhub_catalog_install_and_handoff_work_against_mock_server() {
        let server = wiremock::MockServer::start().await;
        let listing = json!({
            "items": [{
                "slug": "demo-skill",
                "displayName": "Demo Skill",
                "summary": "Clawhub summary",
                "ownerHandle": "ACME",
                "topics": ["demo"],
                "latestVersion": {"version": "1.0.0"},
                "metadata": {"os": ["darwin"]}
            }],
            "nextCursor": ""
        });
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/api/v1/skills"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_raw(listing.to_string(), "application/json"),
            )
            .mount(&server)
            .await;
        let archive = make_test_zip(&[
            (
                "SKILL.md",
                "---\nname: demo-skill\ndescription: From claw\n---\nSee `references/note.md`\n",
            ),
            ("references/note.md", "claw note"),
        ]);
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/api/v1/download"))
            .and(wiremock::matchers::query_param("slug", "demo-skill"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_raw(archive, "application/zip"),
            )
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        config
            .update_config(&json!({
                "market": {
                    "sources": [{
                        "id": "claw", "name": "ClawHub", "kind": "clawhub",
                        "repo": server.uri(), "enabled": true, "priority": 1
                    }]
                }
            }))
            .unwrap();
        let data_dir = temp.path().join("work/data");
        let skills = SkillManager::new(&data_dir);
        let mcp = McpManager::open(&data_dir, None).unwrap();
        let plugins = PluginManager::new(&data_dir);
        let market = MarketManager::new(config, skills, mcp, plugins);
        let (items, warnings) = market.list_catalog(true).await.unwrap();
        assert!(warnings.is_empty());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item.id, "acme__demo-skill");
        assert_eq!(items[0].item.kind, "skill");
        assert_eq!(items[0].source_name, "ClawHub");
        let result = market
            .install(&InstallMarketRequest {
                source_id: "claw".into(),
                kind: "skill".into(),
                id: "acme__demo-skill".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.installed, vec!["acme__demo-skill"]);
        let skill = market.skills.get("acme__demo-skill").unwrap();
        assert_eq!(skill.market_source, "claw");
        assert_eq!(skill.name, "Demo Skill");
        assert!(skill.body.contains("acme__demo-skill/references/note.md"));
        let metadata = skill.metadata.as_ref().unwrap();
        assert_eq!(
            metadata.get("market.source").map(String::as_str),
            Some("claw")
        );
        assert_eq!(
            metadata.get("clawhub.owner").map(String::as_str),
            Some("ACME")
        );
        assert_eq!(
            metadata.get("clawhub.slug").map(String::as_str),
            Some("demo-skill")
        );
        assert_eq!(
            metadata.get("clawhub.url").map(String::as_str),
            Some("https://clawhub.ai/ACME/skills/demo-skill")
        );
        assert_eq!(skill.compatibility, "os:darwin");
        let (items, _) = market.list_catalog(true).await.unwrap();
        assert!(items[0].installed);
    }

    #[tokio::test]
    async fn generic_git_remote_downloads_archive_and_extracts_package() {
        let server = wiremock::MockServer::start().await;
        let repo = format!("{}/owner/name", server.uri());
        let catalog = json!({
            "schemaVersion": 1,
            "items": [{"kind":"skill","id":"remote-skill","name":"Remote Skill","path":"skills/remote"}]
        });
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(
                "/owner/name/-/raw/main/catalog/index.json",
            ))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_raw(catalog.to_string(), "application/json"),
            )
            .mount(&server)
            .await;
        let archive = make_test_zip(&[
            (
                "name-main/skills/remote/SKILL.md",
                "---\nname: remote\ndescription: Remote desc\n---\nbody\n",
            ),
            ("name-main/skills/remote/scripts/run.sh", "echo hi"),
            (
                "name-main/skills/other/SKILL.md",
                "---\nname: other\ndescription: Other\n---\nother\n",
            ),
        ]);
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(
                "/owner/name/-/archive/main/name-main.zip",
            ))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_raw(archive, "application/zip"),
            )
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        config
            .update_config(&json!({
                "market": {
                    "sources": [{
                        "id": "generic", "name": "Generic", "kind": "git",
                        "platform": "generic", "repo": repo, "ref": "main",
                        "catalogPath": "catalog/index.json", "enabled": true, "priority": 2
                    }]
                }
            }))
            .unwrap();
        let data_dir = temp.path().join("work/data");
        let skills = SkillManager::new(&data_dir);
        let mcp = McpManager::open(&data_dir, None).unwrap();
        let plugins = PluginManager::new(&data_dir);
        let market = MarketManager::new(config, skills, mcp, plugins);
        let (items, warnings) = market.list_catalog(true).await.unwrap();
        assert!(warnings.is_empty());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item.id, "remote-skill");
        let result = market
            .install(&InstallMarketRequest {
                source_id: "generic".into(),
                kind: "skill".into(),
                id: "remote-skill".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.installed, vec!["remote-skill"]);
        let skill = market.skills.get("remote-skill").unwrap();
        assert_eq!(skill.description, "Remote desc");
        let paths: Vec<String> = market
            .skills
            .files("remote-skill")
            .unwrap()
            .into_iter()
            .map(|file| file.path)
            .collect();
        assert!(paths.contains(&"scripts/run.sh".to_string()));
    }

    #[test]
    fn config_editor_redacts_and_preserves_market_tokens() {
        let mut config = json!({"market":{"sources":[{
            "id":"private","token":"secret-token","enabled":true
        }]}});
        let mut patch = json!({"market":{"sources":[{
            "id":"private","name":"Renamed","token":"","hasToken":true
        }]}});
        preserve_config_tokens(&mut patch, &config);
        assert_eq!(patch["market"]["sources"][0]["token"], "secret-token");
        assert!(patch["market"]["sources"][0].get("hasToken").is_none());
        redact_config_tokens(&mut config);
        assert_eq!(config["market"]["sources"][0]["token"], "");
        assert_eq!(config["market"]["sources"][0]["hasToken"], true);
        let source = MarketSource {
            token: "secret-token".into(),
            has_token: true,
            ..Default::default()
        };
        let encoded = serde_json::to_value(source).unwrap();
        assert!(encoded.get("token").is_none());
        assert_eq!(encoded["hasToken"], true);
    }
}
