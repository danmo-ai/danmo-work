use std::path::PathBuf;

use crate::json::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::product::ProductError;
use crate::product_config::now_rfc3339;
use crate::project::ProjectManager;

pub const MAX_SNAPSHOT_BYTES: usize = 1 << 20;

#[derive(Debug, Clone)]
pub enum AiReviewError {
    NotFound(String),
    NoContent(String),
    Invalid(String),
    Internal(String),
}
impl std::fmt::Display for AiReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(message)
            | Self::NoContent(message)
            | Self::Invalid(message)
            | Self::Internal(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for AiReviewError {}
impl From<std::io::Error> for AiReviewError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.to_string())
    }
}
impl From<serde_json::Error> for AiReviewError {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal(error.to_string())
    }
}
impl From<ProductError> for AiReviewError {
    fn from(error: ProductError) -> Self {
        Self::Invalid(error.to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SnapshotMeta {
    pub turn_id: String,
    pub path: String,
    pub hash: String,
    pub bytes: usize,
    pub has_content: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStatus {
    pub turn_id: String,
    pub path: String,
    pub changed: bool,
    pub base_hash: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub current_hash: String,
    pub has_snapshot: bool,
    pub can_revert: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub hash_only: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub missing_file: bool,
}
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffResult {
    pub path: String,
    pub turn_id: String,
    pub patch: String,
    pub changed: bool,
    pub can_revert: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub hash_only: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Clone)]
pub struct SnapshotStore {
    projects: ProjectManager,
}

impl SnapshotStore {
    pub fn new(projects: ProjectManager) -> Self {
        Self { projects }
    }

    fn snap_dir(&self, project_id: &str, session_id: &str, turn_id: &str) -> PathBuf {
        let project_id = if project_id.is_empty() {
            "_default"
        } else {
            project_id
        };
        self.projects
            .project_dir(project_id)
            .join("sessions")
            .join(session_id)
            .join("snapshots")
            .join(sanitize_path_segment(turn_id))
    }

    pub fn save(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
        content: &[u8],
    ) -> Result<SnapshotMeta, AiReviewError> {
        let rel_path = normalize_rel_path(rel_path);
        if rel_path.is_empty() || turn_id.is_empty() || session_id.is_empty() {
            return Err(AiReviewError::Invalid(
                "sessionId, turnId, and path are required".into(),
            ));
        }
        let meta = SnapshotMeta {
            turn_id: turn_id.into(),
            path: rel_path.clone(),
            hash: sha256_hex(content),
            bytes: content.len(),
            has_content: content.len() <= MAX_SNAPSHOT_BYTES,
            created_at: now_rfc3339(),
        };
        let dir = self.snap_dir(project_id, session_id, turn_id);
        std::fs::create_dir_all(&dir)?;
        let key = path_key(&rel_path);
        std::fs::write(dir.join(format!("{key}.json")), serde_json::to_vec(&meta)?)?;
        if meta.has_content {
            std::fs::write(dir.join(format!("{key}.bin")), content)?;
        }
        Ok(meta)
    }

    pub fn get_meta(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
    ) -> Result<SnapshotMeta, AiReviewError> {
        let rel_path = normalize_rel_path(rel_path);
        let meta_path = self
            .snap_dir(project_id, session_id, turn_id)
            .join(format!("{}.json", path_key(&rel_path)));
        match std::fs::read(&meta_path) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(AiReviewError::NotFound("snapshot not found".into()))
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn read_content(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
    ) -> Result<(Vec<u8>, SnapshotMeta), AiReviewError> {
        let rel_path = normalize_rel_path(rel_path);
        let meta = self.get_meta(project_id, session_id, turn_id, &rel_path)?;
        if !meta.has_content {
            return Err(AiReviewError::NoContent(
                "snapshot has no content (hash-only)".into(),
            ));
        }
        let bin_path = self
            .snap_dir(project_id, session_id, turn_id)
            .join(format!("{}.bin", path_key(&rel_path)));
        match std::fs::read(&bin_path) {
            Ok(data) => Ok((data, meta)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
                AiReviewError::NoContent("snapshot has no content (hash-only)".into()),
            ),
            Err(error) => Err(error.into()),
        }
    }

    pub fn list_turn_paths(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Vec<SnapshotMeta>, AiReviewError> {
        let dir = self.snap_dir(project_id, session_id, turn_id);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error.into()),
        };
        let mut out = vec![];
        for entry in entries.filter_map(Result::ok) {
            if !entry.file_name().to_string_lossy().ends_with(".json") {
                continue;
            }
            if let Ok(data) = std::fs::read(entry.path()) {
                if let Ok(meta) = serde_json::from_slice::<SnapshotMeta>(&data) {
                    out.push(meta);
                }
            }
        }
        Ok(out)
    }
}

#[derive(Clone)]
pub struct AIReviewManager {
    projects: ProjectManager,
    snapshots: SnapshotStore,
}

enum ReadError {
    NotFound,
    Other(AiReviewError),
}

impl AIReviewManager {
    pub fn new(projects: ProjectManager) -> Self {
        Self {
            snapshots: SnapshotStore::new(projects.clone()),
            projects,
        }
    }

    pub fn delete_session_snapshots(&self, session: &str) -> std::io::Result<()> {
        use std::{fs, io};
        // A session can move projects. Scan the managed project roots only,
        // including the default project and directories of removed projects.
        let mut components = std::path::Path::new(session).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
            || session.contains(['/', '\\'])
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid snapshot session identifier",
            ));
        }
        let entries = match fs::read_dir(self.projects.data_dir.as_ref()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for project in entries {
            let project = project?;
            if !project.file_type()?.is_dir() {
                continue;
            }
            let mut directory = project.path();
            let mut exists = true;
            for child in ["sessions", session, "snapshots"] {
                directory.push(child);
                match fs::symlink_metadata(&directory) {
                    Ok(metadata) if metadata.is_dir() => (),
                    Ok(_) => {
                        exists = false;
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        exists = false;
                        break;
                    }
                    Err(error) => return Err(error),
                }
            }
            if exists {
                match fs::remove_dir_all(directory) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }

    pub fn snapshot_paths(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        paths: &[String],
    ) -> Result<Vec<SnapshotMeta>, AiReviewError> {
        let mut out = vec![];
        for raw in paths {
            let rel = normalize_rel_path(raw);
            if rel.is_empty() {
                continue;
            }
            let content = match self.read_project_bytes(project_id, &rel) {
                Ok(content) => content,
                Err(ReadError::NotFound) => {
                    out.push(
                        self.snapshots
                            .save(project_id, session_id, turn_id, &rel, &[])?,
                    );
                    continue;
                }
                Err(ReadError::Other(error)) => return Err(error),
            };
            out.push(
                self.snapshots
                    .save(project_id, session_id, turn_id, &rel, &content)?,
            );
        }
        Ok(out)
    }

    fn read_project_bytes(&self, project_id: &str, rel_path: &str) -> Result<Vec<u8>, ReadError> {
        let file = self
            .projects
            .read_file_content(project_id, rel_path)
            .map_err(|error| match error {
                ProductError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
                    ReadError::NotFound
                }
                other => ReadError::Other(AiReviewError::Invalid(other.to_string())),
            })?;
        if file.binary {
            return Err(ReadError::Other(AiReviewError::Invalid(
                "binary file not supported for AI review snapshot".into(),
            )));
        }
        Ok(file.content.into_bytes())
    }

    pub fn status(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
    ) -> Result<ReviewStatus, AiReviewError> {
        let rel_path = normalize_rel_path(rel_path);
        let meta = match self
            .snapshots
            .get_meta(project_id, session_id, turn_id, &rel_path)
        {
            Ok(meta) => meta,
            Err(AiReviewError::NotFound(_)) => {
                return Ok(ReviewStatus {
                    turn_id: turn_id.into(),
                    path: rel_path,
                    has_snapshot: false,
                    ..Default::default()
                })
            }
            Err(error) => return Err(error),
        };
        let mut status = ReviewStatus {
            turn_id: turn_id.into(),
            path: rel_path.clone(),
            has_snapshot: true,
            base_hash: meta.hash.clone(),
            can_revert: meta.has_content,
            hash_only: !meta.has_content,
            ..Default::default()
        };
        match self.read_project_bytes(project_id, &rel_path) {
            Ok(current) => {
                status.current_hash = sha256_hex(&current);
                status.changed = status.current_hash != meta.hash;
            }
            Err(ReadError::NotFound) => {
                status.missing_file = true;
                status.changed = meta.bytes > 0 || meta.hash != sha256_hex(&[]);
            }
            Err(ReadError::Other(error)) => return Err(error),
        }
        Ok(status)
    }

    pub fn diff(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
    ) -> Result<DiffResult, AiReviewError> {
        let rel_path = normalize_rel_path(rel_path);
        let (old, _) = match self
            .snapshots
            .read_content(project_id, session_id, turn_id, &rel_path)
        {
            Ok(value) => value,
            Err(AiReviewError::NotFound(_)) => {
                return Ok(DiffResult {
                    path: rel_path,
                    turn_id: turn_id.into(),
                    error: "snapshot_not_found".into(),
                    ..Default::default()
                })
            }
            Err(AiReviewError::NoContent(_)) => {
                let status = self.status(project_id, session_id, turn_id, &rel_path)?;
                return Ok(DiffResult {
                    path: rel_path,
                    turn_id: turn_id.into(),
                    changed: status.changed,
                    hash_only: true,
                    can_revert: false,
                    error: "hash_only".into(),
                    ..Default::default()
                });
            }
            Err(error) => return Err(error),
        };
        let current = match self.read_project_bytes(project_id, &rel_path) {
            Ok(content) => content,
            Err(ReadError::NotFound) => vec![],
            Err(ReadError::Other(error)) => return Err(error),
        };
        let old_text = String::from_utf8_lossy(&old);
        let current_text = String::from_utf8_lossy(&current);
        let patch = unified_diff(&rel_path, &old_text, &current_text);
        Ok(DiffResult {
            path: rel_path,
            turn_id: turn_id.into(),
            patch,
            changed: old != current,
            can_revert: true,
            ..Default::default()
        })
    }

    pub fn revert(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
    ) -> Result<(), AiReviewError> {
        let rel_path = normalize_rel_path(rel_path);
        let (old, meta) = self
            .snapshots
            .read_content(project_id, session_id, turn_id, &rel_path)?;
        if !meta.has_content {
            return Err(AiReviewError::NoContent(
                "snapshot has no content (hash-only)".into(),
            ));
        }
        if old.is_empty() {
            let target = self
                .projects
                .resolve_rest_file_path(project_id, &rel_path, true)
                .map_err(|error| AiReviewError::Invalid(error.to_string()))?;
            match std::fs::remove_file(&target) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            return Ok(());
        }
        let content = String::from_utf8_lossy(&old);
        self.projects
            .write_file_content(project_id, &rel_path, &content)
            .map_err(|error| AiReviewError::Invalid(error.to_string()))
    }

    pub fn apply_hunks(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        rel_path: &str,
        accept_all: bool,
        hunk_indexes: &[usize],
    ) -> Result<(), AiReviewError> {
        let rel_path = normalize_rel_path(rel_path);
        let diff = self.diff(project_id, session_id, turn_id, &rel_path)?;
        if diff.hash_only || !diff.error.is_empty() {
            return Err(AiReviewError::Invalid(format!(
                "cannot apply hunks: {}",
                diff.error
            )));
        }
        let (old, _) = self
            .snapshots
            .read_content(project_id, session_id, turn_id, &rel_path)?;
        let current = match self.read_project_bytes(project_id, &rel_path) {
            Ok(content) => content,
            Err(ReadError::Other(error)) => return Err(error),
            Err(ReadError::NotFound) => vec![],
        };
        let result = apply_selected_hunks(
            &String::from_utf8_lossy(&old),
            &String::from_utf8_lossy(&current),
            &diff.patch,
            accept_all,
            hunk_indexes,
        )?;
        self.projects
            .write_file_content(project_id, &rel_path, &result)
            .map_err(|error| AiReviewError::Invalid(error.to_string()))
    }
}

fn normalize_rel_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string()
}

fn sanitize_path_segment(value: &str) -> String {
    let value = value.trim().replace(['/', '\\'], "_").replace("..", "_");
    if value.is_empty() {
        "_empty".into()
    } else {
        value
    }
}

fn path_key(rel_path: &str) -> String {
    sha256_hex(rel_path.replace('\\', "/").as_bytes())
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn unified_diff(path: &str, old: &str, new: &str) -> String {
    agent_builtin_tools::diff::unified_diff(path, old, new)
}

pub fn paths_from_office_edit(user_input: &str) -> Vec<String> {
    if !user_input.contains("[office-edit]") {
        return vec![];
    }
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    for line in user_input.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("path:") else {
            continue;
        };
        let raw = rest.trim().trim_matches(['"', '\'']);
        if raw.is_empty() {
            continue;
        }
        let normalized = raw.replace('\\', "/");
        if seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

#[derive(Debug, Clone)]
struct ParsedHunk {
    new_start: usize,
    new_count: usize,
    old_lines: Vec<String>,
    new_lines: Vec<String>,
}

fn apply_selected_hunks(
    old_content: &str,
    current_content: &str,
    patch: &str,
    accept_all: bool,
    hunk_indexes: &[usize],
) -> Result<String, AiReviewError> {
    if accept_all {
        return Ok(current_content.to_string());
    }
    let hunks = parse_unified_hunks(patch)?;
    if hunk_indexes.is_empty() {
        return Ok(old_content.to_string());
    }
    let mut accept = std::collections::HashSet::new();
    for index in hunk_indexes {
        if *index >= hunks.len() {
            return Err(AiReviewError::Invalid(format!(
                "hunk index out of range: {index}"
            )));
        }
        accept.insert(*index);
    }
    let mut lines = split_keep_no_trailing_empty(current_content);
    for (index, hunk) in hunks.iter().enumerate().rev() {
        if accept.contains(&index) {
            continue;
        }
        let mut start = hunk.new_start.saturating_sub(1);
        let mut end = start + hunk.new_count;
        if start > lines.len() {
            start = lines.len();
            end = start;
        }
        if end > lines.len() {
            end = lines.len();
        }
        let mut next = vec![];
        next.extend_from_slice(&lines[..start]);
        next.extend(hunk.old_lines.iter().cloned());
        next.extend_from_slice(&lines[end..]);
        lines = next;
    }
    let trailing = old_content.ends_with('\n') || current_content.ends_with('\n');
    Ok(join_lines(&lines, trailing))
}

fn parse_unified_hunks(patch: &str) -> Result<Vec<ParsedHunk>, AiReviewError> {
    let normalized = patch.replace("\r\n", "\n");
    let mut hunks = vec![];
    let mut current: Option<ParsedHunk> = None;
    for line in normalized.split('\n') {
        if line.starts_with("@@") {
            if let Some(hunk) = current.take() {
                hunks.push(hunk);
            }
            current = Some(parse_hunk_header(line)?);
            continue;
        }
        let Some(hunk) = current.as_mut() else {
            continue;
        };
        if line == "\\ No newline at end of file" || line.is_empty() {
            continue;
        }
        match line.as_bytes()[0] {
            b' ' => {
                hunk.old_lines.push(line[1..].to_string());
                hunk.new_lines.push(line[1..].to_string());
            }
            b'-' => hunk.old_lines.push(line[1..].to_string()),
            b'+' => hunk.new_lines.push(line[1..].to_string()),
            _ => {}
        }
    }
    if let Some(hunk) = current {
        hunks.push(hunk);
    }
    Ok(hunks)
}

fn parse_hunk_header(line: &str) -> Result<ParsedHunk, AiReviewError> {
    let mut parts = line.split("@@");
    let _ = parts.next();
    let body = parts
        .next()
        .ok_or_else(|| AiReviewError::Invalid(format!("bad hunk header: {line}")))?
        .trim();
    let fields: Vec<&str> = body.split_whitespace().collect();
    if fields.len() < 2 {
        return Err(AiReviewError::Invalid(format!("bad hunk header: {line}")));
    }
    let (old_start, old_count) = parse_range(fields[0].trim_start_matches('-'))?;
    let (new_start, new_count) = parse_range(fields[1].trim_start_matches('+'))?;
    let _ = (old_start, old_count);
    Ok(ParsedHunk {
        new_start,
        new_count,
        old_lines: vec![],
        new_lines: vec![],
    })
}

fn parse_range(value: &str) -> Result<(usize, usize), AiReviewError> {
    if let Some((start, count)) = value.split_once(',') {
        Ok((
            start
                .parse()
                .map_err(|_| AiReviewError::Invalid("bad hunk range".into()))?,
            count
                .parse()
                .map_err(|_| AiReviewError::Invalid("bad hunk range".into()))?,
        ))
    } else {
        Ok((
            value
                .parse()
                .map_err(|_| AiReviewError::Invalid("bad hunk range".into()))?,
            1,
        ))
    }
}

fn split_keep_no_trailing_empty(value: &str) -> Vec<String> {
    if value.is_empty() {
        return vec![];
    }
    let mut lines: Vec<String> = value.split('\n').map(String::from).collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

fn join_lines(lines: &[String], trailing_newline: bool) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join("\n");
    if trailing_newline {
        out.push('\n');
    }
    out
}

fn api_error_from_ai(error: AiReviewError) -> crate::ApiError {
    match error {
        AiReviewError::Invalid(message) => crate::ApiError::new(StatusCode::BAD_REQUEST, message),
        AiReviewError::NotFound(message) | AiReviewError::NoContent(message) => {
            crate::ApiError::new(StatusCode::CONFLICT, message)
        }
        AiReviewError::Internal(message) => crate::ApiError::internal(message),
    }
}

fn session_project(state: &crate::AppState, session_id: &str) -> Result<String, crate::ApiError> {
    let products = crate::product_manager(state)?;
    products
        .get_session(session_id)
        .map(|session| session.project_id)
        .map_err(|_| crate::ApiError::new(StatusCode::NOT_FOUND, "session not found".into()))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SnapshotPathsRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    turn_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    paths: Vec<String>,
}

pub(crate) async fn create_turn_snapshots(
    State(state): State<crate::AppState>,
    AxumPath(session_id): AxumPath<String>,
    body: Result<Json<SnapshotPathsRequest>, crate::ApiError>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::ai_review_manager(&state)?;
    let products = crate::product_manager(&state)?;
    let _lifecycle = products
        .lifecycle_io
        .lock()
        .expect("session lifecycle lock");
    let project_id = products.require_open_session(&session_id)?.project_id;
    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid body".into(),
            ))
        }
    };
    if body.turn_id.trim().is_empty() || body.paths.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "turnId and paths required".into(),
        ));
    }
    let metas = manager
        .snapshot_paths(&project_id, &session_id, &body.turn_id, &body.paths)
        .map_err(api_error_from_ai)?;
    Ok(Json(json!({"snapshots": metas})))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct AiReviewQuery {
    turn_id: String,
    path: String,
}

pub(crate) async fn get_review_status(
    State(state): State<crate::AppState>,
    AxumPath(session_id): AxumPath<String>,
    crate::json::FirstValueQuery(query): crate::json::FirstValueQuery<AiReviewQuery>,
) -> Result<Json<ReviewStatus>, crate::ApiError> {
    let manager = crate::ai_review_manager(&state)?;
    let project_id = session_project(&state, &session_id)?;
    if query.turn_id.is_empty() || query.path.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "turnId and path required".into(),
        ));
    }
    manager
        .status(&project_id, &session_id, &query.turn_id, &query.path)
        .map(Json)
        .map_err(api_error_from_ai)
}

pub(crate) async fn get_review_diff(
    State(state): State<crate::AppState>,
    AxumPath(session_id): AxumPath<String>,
    crate::json::FirstValueQuery(query): crate::json::FirstValueQuery<AiReviewQuery>,
) -> Result<Json<DiffResult>, crate::ApiError> {
    let manager = crate::ai_review_manager(&state)?;
    let project_id = session_project(&state, &session_id)?;
    if query.turn_id.is_empty() || query.path.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "turnId and path required".into(),
        ));
    }
    manager
        .diff(&project_id, &session_id, &query.turn_id, &query.path)
        .map(Json)
        .map_err(api_error_from_ai)
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct AiReviewPathRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    path: String,
}

pub(crate) async fn revert_review_file(
    State(state): State<crate::AppState>,
    AxumPath((session_id, turn_id)): AxumPath<(String, String)>,
    body: Result<Json<AiReviewPathRequest>, crate::ApiError>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::ai_review_manager(&state)?;
    let project_id = session_project(&state, &session_id)?;
    let body = match body {
        Ok(Json(body)) if !body.path.trim().is_empty() => body,
        _ => {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "path required".into(),
            ))
        }
    };
    manager
        .revert(&project_id, &session_id, &turn_id, &body.path)
        .map_err(api_error_from_ai)?;
    Ok(Json(json!({"ok":true,"path":body.path})))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ApplyHunksRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    path: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    accept_all: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    hunk_indexes: Vec<usize>,
}

pub(crate) async fn apply_review_hunks(
    State(state): State<crate::AppState>,
    AxumPath((session_id, turn_id)): AxumPath<(String, String)>,
    body: Result<Json<ApplyHunksRequest>, crate::ApiError>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::ai_review_manager(&state)?;
    let project_id = session_project(&state, &session_id)?;
    let body = match body {
        Ok(Json(body)) if !body.path.trim().is_empty() => body,
        _ => {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "path required".into(),
            ))
        }
    };
    manager
        .apply_hunks(
            &project_id,
            &session_id,
            &turn_id,
            &body.path,
            body.accept_all,
            &body.hunk_indexes,
        )
        .map_err(api_error_from_ai)?;
    Ok(Json(json!({"ok":true,"path":body.path})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::ProductStore;
    use crate::project::CreateProjectRequest;
    use std::sync::Arc;

    fn setup() -> (tempfile::TempDir, AIReviewManager, String, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(store, temp.path());
        let project = projects
            .create(CreateProjectRequest {
                name: "Review".into(),
                directory: "project".into(),
                ..Default::default()
            })
            .unwrap();
        let root = PathBuf::from(&project.directory);
        std::fs::write(root.join("note.txt"), "one\ntwo\nthree\n").unwrap();
        (temp, AIReviewManager::new(projects), project.id, root)
    }

    #[test]
    fn snapshot_status_diff_revert_and_apply_hunks_work() {
        let (_temp, manager, project_id, root) = setup();
        let metas = manager
            .snapshot_paths(
                &project_id,
                "session-1",
                "turn-1",
                &["note.txt".into(), "new.txt".into()],
            )
            .unwrap();
        assert_eq!(metas.len(), 2);
        let status = manager
            .status(&project_id, "session-1", "turn-1", "note.txt")
            .unwrap();
        assert!(status.has_snapshot && !status.changed && status.can_revert);
        std::fs::write(root.join("note.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::write(root.join("new.txt"), "created\n").unwrap();
        assert!(
            manager
                .status(&project_id, "session-1", "turn-1", "note.txt")
                .unwrap()
                .changed
        );
        let diff = manager
            .diff(&project_id, "session-1", "turn-1", "note.txt")
            .unwrap();
        assert!(
            diff.changed
                && diff.can_revert
                && diff.patch.contains("-two")
                && diff.patch.contains("+TWO")
        );
        manager
            .revert(&project_id, "session-1", "turn-1", "note.txt")
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("note.txt")).unwrap(),
            "one\ntwo\nthree\n"
        );
        manager
            .revert(&project_id, "session-1", "turn-1", "new.txt")
            .unwrap();
        assert!(!root.join("new.txt").exists());
        let meta = manager
            .snapshots
            .get_meta(&project_id, "session-1", "turn-1", "new.txt")
            .unwrap();
        assert_eq!(meta.bytes, 0);
        assert_eq!(meta.hash, sha256_hex(b""));

        std::fs::write(root.join("multi.txt"), "a\n1\n2\n3\n4\n5\n6\n7\n8\nz\n").unwrap();
        manager
            .snapshot_paths(&project_id, "session-1", "turn-2", &["multi.txt".into()])
            .unwrap();
        std::fs::write(root.join("multi.txt"), "A\n1\n2\n3\n4\n5\n6\n7\n8\nZ\n").unwrap();
        manager
            .apply_hunks(&project_id, "session-1", "turn-2", "multi.txt", false, &[0])
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("multi.txt")).unwrap(),
            "A\n1\n2\n3\n4\n5\n6\n7\n8\nz\n"
        );
        std::fs::write(root.join("multi.txt"), "A\n1\n2\n3\n4\n5\n6\n7\n8\nZ\n").unwrap();
        manager
            .apply_hunks(
                &project_id,
                "session-1",
                "turn-2",
                "multi.txt",
                false,
                &[0, 1],
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("multi.txt")).unwrap(),
            "A\n1\n2\n3\n4\n5\n6\n7\n8\nZ\n"
        );
        let listed = manager
            .snapshots
            .list_turn_paths(&project_id, "session-1", "turn-1")
            .unwrap();
        assert_eq!(listed.len(), 2);
    }

    #[test]
    fn office_edit_paths_are_extracted() {
        let paths = paths_from_office_edit(
            "[office-edit]\npath: \"report.docx\"\npath: sub/data.xlsx\npath: report.docx",
        );
        assert_eq!(paths, vec!["report.docx", "sub/data.xlsx"]);
        assert!(paths_from_office_edit("no marker path: x").is_empty());
    }

    struct Factory {
        provider: Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl danmo_agent::RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &agent_core::SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<danmo_agent::ProviderPreparation, danmo_agent::AgentError> {
            Ok(danmo_agent::ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn product_turn_pre_snapshots_explicit_and_office_edit_paths() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let product_store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(product_store.clone(), data.clone());
        let project = projects
            .create(CreateProjectRequest {
                name: "Review Product".into(),
                directory: "project".into(),
                ..Default::default()
            })
            .unwrap();
        let root = PathBuf::from(&project.directory);
        std::fs::write(
            root.join("note.txt"),
            "before
",
        )
        .unwrap();
        std::fs::write(
            root.join("office.txt"),
            "office before
",
        )
        .unwrap();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![agent_runtime::trace::TraceChatProvider::text("done")],
        ));
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let ai_review = AIReviewManager::new(projects.clone());
        let products = crate::product::ProductManager::new(product_store.clone(), agent.clone())
            .with_projects(projects.clone())
            .with_ai_review(ai_review.clone());
        let session = products
            .create_session(crate::product::CreateSessionRequest {
                content: "[office-edit]
path: office.txt
update it"
                    .into(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                project_id: project.id.clone(),
                snapshot_paths: vec!["note.txt".into()],
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = product_store.list_turns(&session.id).unwrap().remove(0);
        agent.wait_result(&turn.agent_run_id).await.unwrap();
        let note = ai_review
            .status(&project.id, &session.id, &turn.id, "note.txt")
            .unwrap();
        assert!(note.has_snapshot);
        assert!(!note.changed);
        let office = ai_review
            .status(&project.id, &session.id, &turn.id, "office.txt")
            .unwrap();
        assert!(office.has_snapshot);
        assert_eq!(
            office.base_hash,
            sha256_hex(
                b"office before
"
            )
        );
    }
}
