use std::{
    collections::{BTreeMap, HashSet},
    convert::Infallible,
    io::BufRead,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::json::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, Sse};
use path_clean::PathClean;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{product::ProductError, project::ProjectManager};

const MAX_GIT_DIFF_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChanges {
    pub branch: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub ahead: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub behind: i64,
    #[serde(skip_serializing_if = "is_false")]
    pub has_remote: bool,
    #[serde(serialize_with = "serialize_null_if_empty_changes")]
    pub changes: Vec<GitFileChange>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
}
fn serialize_null_if_empty_changes<S>(
    values: &Vec<GitFileChange>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    if values.is_empty() {
        serializer.serialize_none()
    } else {
        values.serialize(serializer)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileChange {
    pub status: String,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_file: Option<String>,
    pub staged: bool,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitBranches {
    pub current: String,
    pub branches: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitDiff {
    pub path: String,
    pub staged: bool,
    pub patch: String,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub binary: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub untracked: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRemotes {
    pub remotes: Vec<GitRemote>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRemote {
    pub name: String,
    pub fetch_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub push_url: String,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLog {
    pub commits: Vec<GitCommitInfo>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitInfo {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}

struct GitRepo {
    root: PathBuf,
    work_dir: PathBuf,
}
enum GitEnsure {
    Ready(GitRepo),
    Unavailable { code: String, error: String },
}

impl ProjectManager {
    pub fn git_changes(&self, project_id: &str) -> Result<GitChanges, ProductError> {
        let repo = match self.ensure_git_repo(project_id)? {
            GitEnsure::Ready(repo) => repo,
            GitEnsure::Unavailable { code, error } => {
                return Ok(GitChanges {
                    code,
                    error,
                    ..Default::default()
                });
            }
        };
        let output = git(&repo.root, &["status", "--porcelain", "-b"])?;
        if !output.status.success() {
            return Ok(GitChanges::default());
        }
        let prefix = repo
            .work_dir
            .strip_prefix(&repo.root)
            .ok()
            .filter(|path| !path.as_os_str().is_empty())
            .map(|path| format!("{}/", path.to_string_lossy().replace('\\', "/")))
            .unwrap_or_default();
        Ok(parse_git_status(
            &String::from_utf8_lossy(&output.stdout),
            &repo.root,
            &repo.work_dir,
            &prefix,
        ))
    }

    pub fn git_branches(&self, project_id: &str) -> Result<GitBranches, ProductError> {
        let repo = match self.ensure_git_repo(project_id)? {
            GitEnsure::Ready(repo) => repo,
            GitEnsure::Unavailable { code, error } => {
                return Ok(GitBranches {
                    code,
                    error,
                    ..Default::default()
                });
            }
        };
        let mut result = GitBranches::default();
        let output = git(&repo.root, &["branch", "--format=%(refname:short)"])?;
        if output.status.success() {
            result.branches = String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(String::from)
                .collect();
        }
        result.current = git_current_branch(&repo.root)?;
        if !result.current.is_empty() && !result.branches.contains(&result.current) {
            result.branches.insert(0, result.current.clone());
        }
        Ok(result)
    }

    pub fn git_checkout(
        &self,
        project_id: &str,
        branch: &str,
    ) -> Result<GitBranches, ProductError> {
        let branch = branch.trim();
        if branch.is_empty() {
            return Err(ProductError::Invalid("branch required".into()));
        }
        if branch.starts_with('-')
            || branch
                .chars()
                .any(|character| " \t\r\n~^:?*[\\".contains(character))
        {
            return Err(ProductError::Invalid("invalid branch name".into()));
        }
        let repo = self.ready_git_repo(project_id)?;
        run_git_checked(&repo.root, &["checkout", branch])?;
        self.git_branches(project_id)
    }

    pub fn git_diff(
        &self,
        project_id: &str,
        sub_path: &str,
        staged: bool,
    ) -> Result<GitDiff, ProductError> {
        let sub_path = sub_path.trim().replace('\\', "/");
        if sub_path.is_empty() || sub_path.contains("..") {
            return Err(ProductError::Invalid("invalid path".into()));
        }
        let repo = match self.ensure_git_repo(project_id)? {
            GitEnsure::Ready(repo) => repo,
            GitEnsure::Unavailable { code, error } => {
                return Ok(GitDiff {
                    path: sub_path,
                    staged,
                    code,
                    error,
                    ..Default::default()
                });
            }
        };
        let absolute = repo.work_dir.join(&sub_path).clean();
        if !absolute.starts_with(&repo.work_dir) {
            return Err(ProductError::Invalid(
                "path escapes project directory".into(),
            ));
        }
        let git_path = absolute
            .strip_prefix(&repo.root)
            .map_err(|_| ProductError::Invalid("invalid path".into()))?
            .to_string_lossy()
            .replace('\\', "/");
        let mut result = GitDiff {
            path: sub_path,
            staged,
            ..Default::default()
        };
        if !staged {
            let status = git(&repo.root, &["status", "--porcelain", "--", &git_path])?;
            if status.status.success()
                && String::from_utf8_lossy(&status.stdout)
                    .trim()
                    .starts_with("??")
            {
                result.untracked = true;
                let data = match std::fs::read(&absolute) {
                    Ok(data) => data,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        result.code = "not_found".into();
                        result.error = "file not found".into();
                        return Ok(result);
                    }
                    Err(error) => return Err(error.into()),
                };
                if data.iter().take(8000).any(|byte| *byte == 0) {
                    result.binary = true;
                    result.patch = "Binary file (untracked)\n".into();
                    return Ok(result);
                }
                let patch = synthesize_add_patch(&git_path, &String::from_utf8_lossy(&data));
                let (patch, truncated) = truncate_patch(&patch, MAX_GIT_DIFF_BYTES);
                result.patch = patch;
                result.truncated = truncated;
                return Ok(result);
            }
        }
        let mut args = vec!["diff", "--no-color", "--find-renames"];
        if staged {
            args.push("--cached");
        }
        args.extend(["--", &git_path]);
        let output = git(&repo.root, &args)?;
        if !output.status.success() {
            result.error = command_error(&output);
            return Ok(result);
        }
        let patch = String::from_utf8_lossy(&output.stdout).into_owned();
        result.binary = patch.contains("Binary files ") || patch.contains("GIT binary patch");
        let (patch, truncated) = truncate_patch(&patch, MAX_GIT_DIFF_BYTES);
        result.patch = patch;
        result.truncated = truncated;
        Ok(result)
    }

    pub fn git_remotes(&self, project_id: &str) -> Result<GitRemotes, ProductError> {
        let repo = match self.ensure_git_repo(project_id)? {
            GitEnsure::Ready(repo) => repo,
            GitEnsure::Unavailable { code, error } => {
                return Ok(GitRemotes {
                    code,
                    error,
                    ..Default::default()
                });
            }
        };
        let output = git(&repo.root, &["remote", "-v"])?;
        let mut result = GitRemotes::default();
        if !output.status.success() {
            return Ok(result);
        }
        let mut by_name = BTreeMap::new();
        let mut names = vec![];
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() != 3 {
                continue;
            }
            let name = fields[0];
            let remote = by_name.entry(name.to_owned()).or_insert_with(|| {
                names.push(name.to_owned());
                GitRemote {
                    name: name.into(),
                    ..Default::default()
                }
            });
            if fields[2].trim_matches(['(', ')']) == "push" {
                remote.push_url = mask_remote_url(fields[1]);
            } else {
                remote.fetch_url = mask_remote_url(fields[1]);
            }
        }
        result.remotes = names
            .into_iter()
            .filter_map(|name| by_name.remove(&name))
            .collect();
        Ok(result)
    }

    pub fn git_add_remote(
        &self,
        project_id: &str,
        name: &str,
        remote_url: &str,
    ) -> Result<GitRemotes, ProductError> {
        let name = name.trim();
        let remote_url = remote_url.trim();
        if name.is_empty()
            || name.len() > 64
            || name.starts_with('-')
            || !name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character))
        {
            return Err(ProductError::Invalid("invalid remote name".into()));
        }
        if remote_url.starts_with('-') {
            return Err(ProductError::Invalid("invalid remote url".into()));
        }
        let parsed = url::Url::parse(remote_url)
            .map_err(|_| ProductError::Invalid("remote url must be http(s)".into()))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(ProductError::Invalid("remote url must be http(s)".into()));
        }
        let repo = self.ready_git_repo(project_id)?;
        run_git_checked(&repo.root, &["remote", "add", "--", name, remote_url])?;
        self.git_remotes(project_id)
    }

    pub fn git_stage(
        &self,
        project_id: &str,
        files: &[String],
        staged: bool,
    ) -> Result<GitChanges, ProductError> {
        let repo = self.ready_git_repo(project_id)?;
        let mut clean = vec![];
        for file in files {
            let file = file.trim().replace('\\', "/");
            if file.is_empty()
                || file == "."
                || file.contains("..")
                || file.starts_with(['/', '-'])
                || file.contains('\0')
            {
                return Err(ProductError::Invalid("invalid file path".into()));
            }
            clean.push(file);
        }
        if clean.is_empty() {
            return Err(ProductError::Invalid("no files".into()));
        }
        let mut args = if staged {
            vec!["add", "--"]
        } else {
            vec!["restore", "--staged", "--"]
        };
        args.extend(clean.iter().map(String::as_str));
        let output = git(&repo.root, &args)?;
        if !output.status.success() {
            if !staged {
                let mut fallback = vec!["reset", "-q", "HEAD", "--"];
                fallback.extend(clean.iter().map(String::as_str));
                let fallback_output = git(&repo.root, &fallback)?;
                if fallback_output.status.success() {
                    return self.git_changes(project_id);
                }
            }
            return Err(ProductError::Invalid(command_error(&output)));
        }
        self.git_changes(project_id)
    }

    pub fn git_commit(&self, project_id: &str, message: &str) -> Result<GitLog, ProductError> {
        let message = message.trim();
        if message.is_empty() {
            return Err(ProductError::Invalid("commit message required".into()));
        }
        let repo = self.ready_git_repo(project_id)?;
        run_git_checked(&repo.root, &["commit", "-m", message])?;
        self.git_log(project_id, 1)
    }

    pub fn git_log(&self, project_id: &str, limit: usize) -> Result<GitLog, ProductError> {
        let limit = if limit == 0 || limit > 100 { 20 } else { limit };
        let repo = match self.ensure_git_repo(project_id)? {
            GitEnsure::Ready(repo) => repo,
            GitEnsure::Unavailable { code, error } => {
                return Ok(GitLog {
                    code,
                    error,
                    ..Default::default()
                });
            }
        };
        let limit = limit.to_string();
        let output = git(
            &repo.root,
            &[
                "log",
                "--pretty=format:%H%x1f%h%x1f%an%x1f%ad%x1f%s",
                "--date=short",
                "-n",
                &limit,
            ],
        )?;
        let mut result = GitLog::default();
        if !output.status.success() {
            return Ok(result);
        }
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let fields: Vec<&str> = line.splitn(5, '\x1f').collect();
            if fields.len() == 5 {
                result.commits.push(GitCommitInfo {
                    hash: fields[0].into(),
                    short: fields[1].into(),
                    author: fields[2].into(),
                    date: fields[3].into(),
                    subject: fields[4].into(),
                });
            }
        }
        Ok(result)
    }

    fn ready_git_repo(&self, project_id: &str) -> Result<GitRepo, ProductError> {
        match self.ensure_git_repo(project_id)? {
            GitEnsure::Ready(repo) => Ok(repo),
            GitEnsure::Unavailable { error, .. } => Err(ProductError::Invalid(error)),
        }
    }

    fn ensure_git_repo(&self, project_id: &str) -> Result<GitEnsure, ProductError> {
        let project = self.store.project(project_id)?;
        let work_dir = if project.directory.is_empty() {
            self.project_dir(project_id).join("files")
        } else {
            PathBuf::from(project.directory)
        };
        std::fs::create_dir_all(&work_dir)?;
        let work_dir = work_dir.canonicalize().unwrap_or(work_dir);
        let output = match git(&work_dir, &["rev-parse", "--show-toplevel"]) {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(GitEnsure::Unavailable {
                    code: "git_missing".into(),
                    error: "git 未安装或不在 PATH 中".into(),
                });
            }
            Err(error) => return Err(error.into()),
        };
        if output.status.success() {
            return Ok(GitEnsure::Ready(GitRepo {
                root: PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
                work_dir,
            }));
        }
        let initialized = git(&work_dir, &["init"])?;
        if !initialized.status.success() {
            return Ok(GitEnsure::Unavailable {
                code: "init_failed".into(),
                error: command_error(&initialized),
            });
        }
        let root = git(&work_dir, &["rev-parse", "--show-toplevel"])?;
        if !root.status.success() {
            return Ok(GitEnsure::Unavailable {
                code: "init_failed".into(),
                error: "git init 后仍无法识别仓库".into(),
            });
        }
        Ok(GitEnsure::Ready(GitRepo {
            root: PathBuf::from(String::from_utf8_lossy(&root.stdout).trim().to_owned()),
            work_dir,
        }))
    }
}

fn git(directory: &Path, arguments: &[&str]) -> Result<Output, std::io::Error> {
    Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .output()
}

fn run_git_checked(directory: &Path, arguments: &[&str]) -> Result<(), ProductError> {
    let output = git(directory, arguments)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(ProductError::Invalid(command_error(&output)))
    }
}

fn exit_status_text(status: &std::process::ExitStatus) -> String {
    status
        .code()
        .map(|code| format!("exit status {code}"))
        .unwrap_or_else(|| status.to_string())
}

fn command_error(output: &Output) -> String {
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if detail.is_empty() {
        exit_status_text(&output.status)
    } else {
        detail
    }
}

fn git_current_branch(root: &Path) -> Result<String, ProductError> {
    let current = git(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if current.status.success() {
        let branch = String::from_utf8_lossy(&current.stdout).trim().to_owned();
        if !branch.is_empty() && branch != "HEAD" {
            return Ok(branch);
        }
    }
    let symbolic = git(root, &["symbolic-ref", "--short", "HEAD"])?;
    if symbolic.status.success() {
        return Ok(String::from_utf8_lossy(&symbolic.stdout).trim().to_owned());
    }
    Ok(String::new())
}

fn parse_git_status(
    output: &str,
    git_root: &Path,
    project_root: &Path,
    prefix: &str,
) -> GitChanges {
    let mut result = GitChanges::default();
    for line in output.trim().lines() {
        if let Some(branch_info) = line.strip_prefix("## ") {
            result.branch = branch_info
                .split("...")
                .next()
                .unwrap_or_default()
                .to_owned();
            if let Some((_, remote)) = branch_info.split_once("...") {
                result.has_remote = true;
                if let Some(start) = remote.rfind('[') {
                    if remote.ends_with(']') {
                        for part in remote[start + 1..remote.len() - 1].split(',') {
                            let fields: Vec<&str> = part.split_whitespace().collect();
                            if fields.len() == 2 {
                                let count = fields[1].parse().unwrap_or(0);
                                match fields[0] {
                                    "ahead" => result.ahead = count,
                                    "behind" => result.behind = count,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }
        if line.len() < 3 {
            continue;
        }
        let staged_status = &line[0..1];
        let unstaged_status = &line[1..2];
        let rest = line[2..].trim();
        let parse_change = |status: &str, staged: bool| {
            let (orig_file, file) = if matches!(status, "R" | "C") {
                rest.split_once(" -> ")
                    .map(|(orig, file)| (Some(orig.to_owned()), file.to_owned()))
                    .unwrap_or((None, rest.to_owned()))
            } else {
                (None, rest.to_owned())
            };
            GitFileChange {
                status: status.into(),
                file,
                orig_file,
                staged,
            }
        };
        let mut append = |mut change: GitFileChange| {
            if !change_in_root(&change.file, git_root, project_root) {
                return;
            }
            if !prefix.is_empty() {
                change.file = change
                    .file
                    .strip_prefix(prefix)
                    .unwrap_or(&change.file)
                    .to_owned();
                change.orig_file = change
                    .orig_file
                    .map(|path| path.strip_prefix(prefix).unwrap_or(&path).to_owned());
            }
            result.changes.push(change);
        };
        if staged_status != " " && !(staged_status == "?" && unstaged_status == "?") {
            append(parse_change(staged_status, true));
        }
        if unstaged_status != " "
            && (unstaged_status != staged_status
                || (staged_status == "?" && unstaged_status == "?"))
        {
            let status = if staged_status == "?" && unstaged_status == "?" {
                "??"
            } else {
                unstaged_status
            };
            append(parse_change(status, false));
        }
    }
    result
}

fn change_in_root(file: &str, git_root: &Path, project_root: &Path) -> bool {
    git_root.join(file).clean().starts_with(project_root)
}

fn synthesize_add_patch(path: &str, content: &str) -> String {
    let normalized = content.replace("\r\n", "\n");
    let mut lines: Vec<&str> = normalized.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut patch = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for line in lines {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    patch
}

fn truncate_patch(patch: &str, max: usize) -> (String, bool) {
    if patch.len() <= max {
        return (patch.into(), false);
    }
    let mut end = max;
    while !patch.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(newline) = patch[..end].rfind('\n') {
        if newline > max / 2 {
            end = newline + 1;
        }
    }
    (format!("{}\n... (diff truncated)\n", &patch[..end]), true)
}

fn mask_remote_url(raw: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(raw.trim()) else {
        return raw.into();
    };
    if parsed.password().is_some() {
        let _ = parsed.set_password(Some("***"));
    }
    parsed.into()
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GitCredentialInfo {
    pub host: String,
    pub user: String,
    pub has_token: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStreamEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub data: String,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub exit: i32,
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

#[derive(Debug, Clone)]
pub struct GitError {
    pub status: StatusCode,
    pub message: String,
}
impl GitError {
    fn bad(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
    fn busy() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: "another git operation is in progress".into(),
        }
    }
    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
}

#[derive(Clone)]
pub struct GitManager {
    projects: ProjectManager,
    secrets: Arc<crate::secrets::WorkSecretStore>,
    cred_dir: PathBuf,
    ops: Arc<Mutex<HashSet<String>>>,
}

impl GitManager {
    pub fn new(
        projects: ProjectManager,
        secrets: Arc<crate::secrets::WorkSecretStore>,
        cred_dir: impl Into<PathBuf>,
    ) -> Self {
        let cred_dir = cred_dir.into();
        let manager = Self {
            projects,
            secrets,
            cred_dir,
            ops: Arc::new(Mutex::new(HashSet::new())),
        };
        let _ = std::fs::create_dir_all(&manager.cred_dir);
        manager.ensure_credential_file();
        manager
    }

    pub fn credential_dir(&self) -> &Path {
        &self.cred_dir
    }

    fn ensure_credential_file(&self) {
        let path = self.cred_dir.join(".git-credentials");
        if path.exists() {
            return;
        }
        let _ = std::fs::write(&path, "");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }

    fn host_list(&self) -> Vec<String> {
        let Ok(Some(raw)) = self.secrets.get("git.cred.hosts") else {
            return vec![];
        };
        serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default()
    }

    fn save_host_list(&self, mut hosts: Vec<String>) -> Result<(), GitError> {
        hosts.sort();
        let raw =
            serde_json::to_string(&hosts).map_err(|error| GitError::internal(error.to_string()))?;
        self.secrets
            .put("git.cred.hosts", &raw)
            .map_err(|error| GitError::internal(error.to_string()))
    }

    fn credential(&self, host: &str) -> Option<GitCredential> {
        let raw = self.secrets.get(&format!("git.cred.{host}")).ok()??;
        serde_json::from_str::<GitCredential>(&raw)
            .ok()
            .filter(|cred| !cred.token.is_empty())
    }

    pub fn credential_status(&self) -> Result<Vec<GitCredentialInfo>, GitError> {
        Ok(self
            .host_list()
            .into_iter()
            .map(|host| {
                if let Some(cred) = self.credential(&host) {
                    GitCredentialInfo {
                        host,
                        user: cred.user,
                        has_token: !cred.token.is_empty(),
                    }
                } else {
                    GitCredentialInfo {
                        host,
                        ..Default::default()
                    }
                }
            })
            .collect())
    }

    pub fn put_credential(
        &self,
        project_id: &str,
        host: &str,
        username: &str,
        token: &str,
    ) -> Result<(), GitError> {
        let host = normalize_git_host(host);
        if host.is_empty() {
            return Err(GitError::bad("invalid host"));
        }
        let username = {
            let trimmed = username.trim();
            if trimmed.is_empty() {
                "git"
            } else {
                trimmed
            }
        };
        let token = token.trim();
        if token.is_empty() {
            return Err(GitError::bad("token required"));
        }
        self.verify_credential(project_id, &host, username, token)?;
        let credential = GitCredential {
            user: username.to_string(),
            token: token.to_string(),
        };
        let raw = serde_json::to_string(&credential)
            .map_err(|error| GitError::internal(error.to_string()))?;
        self.secrets
            .put(&format!("git.cred.{host}"), &raw)
            .map_err(|error| GitError::internal(error.to_string()))?;
        let mut hosts = self.host_list();
        if !hosts.iter().any(|existing| existing == &host) {
            hosts.push(host);
            self.save_host_list(hosts)?;
        }
        self.rewrite_credential_file()
    }

    pub fn delete_credential(&self, host: &str) -> Result<(), GitError> {
        let host = normalize_git_host(host);
        if host.is_empty() {
            return Err(GitError::bad("invalid host"));
        }
        self.secrets
            .delete(&format!("git.cred.{host}"))
            .map_err(|error| GitError::internal(error.to_string()))?;
        let hosts: Vec<String> = self
            .host_list()
            .into_iter()
            .filter(|existing| existing != &host)
            .collect();
        let _ = self.save_host_list(hosts);
        self.rewrite_credential_file()
    }

    fn verify_credential(
        &self,
        project_id: &str,
        host: &str,
        username: &str,
        token: &str,
    ) -> Result<(), GitError> {
        if project_id.is_empty() {
            return Ok(());
        }
        let Ok(GitEnsure::Ready(repo)) = self.projects.ensure_git_repo(project_id) else {
            return Ok(());
        };
        let Some(target) = self
            .remote_urls(&repo.root)
            .into_values()
            .find(|url| host_of_url(url) == host)
        else {
            return Ok(());
        };
        let output = Command::new("git")
            .args([
                "-c",
                "credential.helper=",
                "ls-remote",
                &inject_creds(&target, username, token),
            ])
            .current_dir(&repo.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .output()
            .map_err(|error| {
                GitError::bad(format!("认证失败: {}", first_line(&error.to_string())))
            })?;
        if !output.status.success() {
            let mut detail = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if detail.is_empty() {
                detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            }
            if detail.is_empty() {
                detail = exit_status_text(&output.status);
            }
            return Err(GitError::bad(format!("认证失败: {}", first_line(&detail))));
        }
        Ok(())
    }

    fn rewrite_credential_file(&self) -> Result<(), GitError> {
        let mut content = String::new();
        for host in self.host_list() {
            let Some(cred) = self.credential(&host) else {
                continue;
            };
            if cred.token.is_empty() {
                continue;
            }
            content.push_str(&format!(
                "https://{}:{}@{}\n",
                query_escape(&cred.user),
                query_escape(&cred.token),
                host
            ));
        }
        let path = self.cred_dir.join(".git-credentials");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| GitError::internal(error.to_string()))?;
        }
        let temporary = path.with_extension("git-credentials.tmp");
        std::fs::write(&temporary, content)
            .map_err(|error| GitError::internal(error.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&temporary, &path).map_err(|error| GitError::internal(error.to_string()))
    }

    fn remote_urls(&self, git_root: &Path) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let Ok(output) = git(git_root, &["remote", "-v"]) else {
            return out;
        };
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 2 {
                continue;
            }
            out.entry(fields[0].to_string())
                .or_insert_with(|| fields[1].to_string());
        }
        out
    }

    pub fn start_git_op(
        &self,
        project_id: &str,
        op: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<GitStreamEvent>, GitError> {
        let op = op.trim();
        if !matches!(op, "pull" | "push" | "fetch") {
            return Err(GitError::bad("invalid op"));
        }
        {
            let mut ops = self.ops.lock().expect("git ops lock");
            if ops.contains(project_id) {
                return Err(GitError::busy());
            }
            ops.insert(project_id.to_string());
        }
        let (sender, receiver) = tokio::sync::mpsc::channel(256);
        let manager = self.clone();
        let project_id = project_id.to_string();
        let op = op.to_string();
        tokio::spawn(async move {
            manager.run_git_op(&project_id, &op, sender).await;
            manager
                .ops
                .lock()
                .expect("git ops lock")
                .remove(&project_id);
        });
        Ok(receiver)
    }

    async fn run_git_op(
        &self,
        project_id: &str,
        op: &str,
        sender: tokio::sync::mpsc::Sender<GitStreamEvent>,
    ) {
        let repo = match self.projects.ensure_git_repo(project_id) {
            Ok(GitEnsure::Ready(repo)) => repo,
            Ok(GitEnsure::Unavailable { error, .. }) => {
                let _ = sender
                    .send(GitStreamEvent {
                        kind: "error".into(),
                        data: error,
                        exit: 0,
                    })
                    .await;
                return;
            }
            Err(error) => {
                let _ = sender
                    .send(GitStreamEvent {
                        kind: "error".into(),
                        data: error.to_string(),
                        exit: 0,
                    })
                    .await;
                return;
            }
        };
        let (args, redactions) = match self.git_op_args(&repo.root, op) {
            Ok(result) => result,
            Err(error) => {
                let _ = sender
                    .send(GitStreamEvent {
                        kind: "error".into(),
                        data: error.message,
                        exit: 0,
                    })
                    .await;
                return;
            }
        };
        let (pipe_reader, pipe_writer) = match os_pipe::pipe() {
            Ok(pipe) => pipe,
            Err(error) => {
                let _ = sender
                    .send(GitStreamEvent {
                        kind: "error".into(),
                        data: error.to_string(),
                        exit: 0,
                    })
                    .await;
                return;
            }
        };
        let pipe_stderr = match pipe_writer.try_clone() {
            Ok(writer) => writer,
            Err(error) => {
                let _ = sender
                    .send(GitStreamEvent {
                        kind: "error".into(),
                        data: error.to_string(),
                        exit: 0,
                    })
                    .await;
                return;
            }
        };
        let mut command = tokio::process::Command::new("git");
        command
            .args(&args)
            .current_dir(&repo.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            /* Share one pipe between stdout and stderr so both streams keep a
             * single interleaved ordering. */
            .stdout(std::process::Stdio::from(pipe_writer))
            .stderr(std::process::Stdio::from(pipe_stderr));
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = sender
                    .send(GitStreamEvent {
                        kind: "error".into(),
                        data: error.to_string(),
                        exit: 0,
                    })
                    .await;
                return;
            }
        };
        drop(command);
        let token = CancellationToken::new();
        let reader_sender = sender.clone();
        let reader_token = token.clone();
        let reader_redactions = redactions.clone();
        let output_task = tokio::task::spawn_blocking(move || {
            let mut reader = std::io::BufReader::new(pipe_reader);
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let text = String::from_utf8_lossy(&raw);
                let text = text.trim_end_matches(['\n', '\r']);
                let data = sanitize_git_line(text, &reader_redactions);
                if reader_sender
                    .blocking_send(GitStreamEvent {
                        kind: "line".into(),
                        data,
                        exit: 0,
                    })
                    .is_err()
                {
                    reader_token.cancel();
                    break;
                }
            }
        });
        let status = tokio::select! {
            status = child.wait() => status.ok(),
            _ = token.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                None
            }
            _ = tokio::time::sleep(Duration::from_secs(600)) => {
                token.cancel();
                let _ = child.start_kill();
                let _ = child.wait().await;
                None
            }
        };
        let _ = output_task.await;
        let exit = status.and_then(|status| status.code()).unwrap_or(-1);
        let summary = if exit == 0 {
            format!("{op} done")
        } else {
            format!("{op} failed")
        };
        let _ = sender
            .send(GitStreamEvent {
                kind: "done".into(),
                data: summary,
                exit,
            })
            .await;
    }

    fn git_op_args(
        &self,
        git_root: &Path,
        op: &str,
    ) -> Result<(Vec<String>, Vec<String>), GitError> {
        let mut args = vec!["-c".to_string(), "credential.helper=".to_string()];
        let remotes = self.remote_urls(git_root);
        if remotes.is_empty() {
            return Err(GitError::bad("尚未配置远端仓库 — 请先添加 remote"));
        }
        let auth_hosts = remotes
            .values()
            .filter(|url| !host_of_url(url).is_empty())
            .count();
        let mut redactions = vec![];
        if auth_hosts > 0 {
            let mut credential_found = false;
            for (name, url) in &remotes {
                let host = host_of_url(url);
                if host.is_empty() {
                    continue;
                }
                let Some(credential) = self.credential(&host) else {
                    continue;
                };
                if credential.token.is_empty() {
                    continue;
                }
                credential_found = true;
                let rewritten = inject_creds(url, &credential.user, &credential.token);
                args.push("-c".into());
                args.push(format!("remote.{name}.url={rewritten}"));
                redactions.push(credential.token.clone());
                redactions.push(query_escape(&credential.token));
                redactions.push(rewritten);
            }
            if !credential_found {
                return Err(GitError::bad("远端主机尚未登录 — 请先在面板中配置凭据"));
            }
        }
        match op {
            "pull" => args.push("pull".into()),
            "fetch" => {
                args.push("fetch".into());
                args.push("--prune".into());
            }
            "push" => {
                args.push("push".into());
                let branch = git_current_branch(git_root).unwrap_or_default();
                if !branch.is_empty() && !git_has_upstream(git_root, &branch) {
                    args.push("-u".into());
                    args.push("origin".into());
                    args.push(branch);
                }
            }
            _ => return Err(GitError::bad("invalid op")),
        }
        Ok((args, redactions))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct GitCredential {
    #[serde(default)]
    user: String,
    #[serde(default)]
    token: String,
}

fn sanitize_git_line(line: &str, redactions: &[String]) -> String {
    let mut out = line.to_string();
    for redaction in redactions {
        if !redaction.is_empty() {
            out = out.replace(redaction, "***");
        }
    }
    out
}

fn git_has_upstream(git_root: &Path, branch: &str) -> bool {
    git(
        git_root,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            &format!("{branch}@{{u}}"),
        ],
    )
    .map(|output| output.status.success())
    .unwrap_or(false)
}

fn normalize_git_host(raw: &str) -> String {
    let mut host = raw.trim().to_lowercase();
    for prefix in ["https://", "http://", "ssh://"] {
        if let Some(rest) = host.strip_prefix(prefix) {
            host = rest.to_string();
            break;
        }
    }
    if let Some(index) = host.find('/') {
        host.truncate(index);
    }
    if let Ok(parsed) = url::Url::parse(&format!("//{host}")) {
        if let Some(hostname) = parsed.host_str() {
            host = hostname.to_string();
            if let Some(port) = parsed.port() {
                host.push_str(&format!(":{port}"));
            }
        }
    }
    let host = host.trim_end_matches('.').to_string();
    if host.is_empty() || host.chars().any(|ch| ch.is_whitespace()) {
        return String::new();
    }
    host
}

fn host_of_url(raw: &str) -> String {
    let raw = raw.trim();
    if let Ok(parsed) = url::Url::parse(raw) {
        if let Some(host) = parsed.host_str() {
            let mut out = host.to_string();
            if let Some(port) = parsed.port() {
                out.push_str(&format!(":{port}"));
            }
            return out;
        }
    }
    if let Some((_, rest)) = raw.split_once('@') {
        if let Some((host, _)) = rest.split_once(':') {
            if !host.is_empty() {
                return host.to_string();
            }
        }
    }
    String::new()
}

fn inject_creds(raw_url: &str, user: &str, token: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(raw_url.trim()) else {
        return raw_url.to_string();
    };
    if parsed.scheme().is_empty() {
        return raw_url.to_string();
    }
    let _ = parsed.set_username(user);
    let _ = parsed.set_password(Some(token));
    parsed.to_string()
}

fn query_escape(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn first_line(value: &str) -> &str {
    value.split('\n').next().unwrap_or(value).trim()
}

pub(crate) async fn get_credentials(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::git_manager(&state)?;
    let credentials = manager
        .credential_status()
        .map_err(|error| crate::ApiError::new(error.status, error.message))?;
    Ok(Json(json!({"credentials":credentials})))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct PutGitCredentialRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    host: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    username: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    token: String,
}

pub(crate) async fn put_credentials(
    State(state): State<crate::AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(request): Json<PutGitCredentialRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::git_manager(&state)?;
    if let Err(error) = manager.put_credential(
        &project_id,
        &request.host,
        &request.username,
        &request.token,
    ) {
        return Err(crate::ApiError::new(error.status, error.message));
    }
    let credentials = manager.credential_status().unwrap_or_default();
    Ok(Json(json!({"credentials":credentials})))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct DeleteGitCredentialQuery {
    host: String,
}

pub(crate) async fn delete_credentials(
    State(state): State<crate::AppState>,
    crate::json::FirstValueQuery(query): crate::json::FirstValueQuery<DeleteGitCredentialQuery>,
) -> Result<Json<Value>, crate::ApiError> {
    let host = query.host.trim();
    if host.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "host required".into(),
        ));
    }
    let manager = crate::git_manager(&state)?;
    if let Err(error) = manager.delete_credential(host) {
        return Err(crate::ApiError::new(error.status, error.message));
    }
    Ok(Json(json!({"ok":true})))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct GitStreamQuery {
    op: String,
}

pub(crate) async fn stream_git_op(
    State(state): State<crate::AppState>,
    AxumPath(project_id): AxumPath<String>,
    crate::json::FirstValueQuery(query): crate::json::FirstValueQuery<GitStreamQuery>,
) -> Result<Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>>, crate::ApiError> {
    let manager = crate::git_manager(&state)?;
    let receiver = manager
        .start_git_op(&project_id, &query.op)
        .map_err(|error| crate::ApiError::new(error.status, error.message))?;
    let stream = async_stream::stream! {
        let mut receiver = receiver;
        while let Some(event) = receiver.recv().await {
            let data = serde_json::to_string(&event).unwrap_or_else(|_| "{}".into());
            yield Ok(Event::default().data(data));
        }
    };
    Ok(Sse::new(stream))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        product::ProductStore,
        project::{CreateProjectRequest, ProjectManager},
    };
    use std::sync::Arc;

    #[test]
    fn local_git_stage_diff_commit_branch_remote_and_log_closed_loop() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(store, temp.path());
        let project = projects
            .create(CreateProjectRequest {
                name: "Git".into(),
                directory: "repo".into(),
                ..Default::default()
            })
            .unwrap();
        let root = PathBuf::from(&project.directory);
        std::fs::write(root.join("note.txt"), "one\n").unwrap();
        let changes = projects.git_changes(&project.id).unwrap();
        assert!(!changes.branch.is_empty());
        assert_eq!(changes.changes.len(), 1);
        assert_eq!(changes.changes[0].status, "??");
        let diff = projects.git_diff(&project.id, "note.txt", false).unwrap();
        assert!(diff.untracked);
        assert!(diff.patch.contains("+one"));
        let staged = projects
            .git_stage(&project.id, &["note.txt".into()], true)
            .unwrap();
        assert!(staged.changes.iter().any(|change| change.staged));
        let staged_diff = projects.git_diff(&project.id, "note.txt", true).unwrap();
        assert!(staged_diff.patch.contains("+one"));
        run_git_checked(&root, &["config", "user.email", "test@example.com"]).unwrap();
        run_git_checked(&root, &["config", "user.name", "Test User"]).unwrap();
        let committed = projects.git_commit(&project.id, "initial commit").unwrap();
        assert_eq!(committed.commits.len(), 1);
        assert_eq!(committed.commits[0].subject, "initial commit");
        std::fs::write(root.join("note.txt"), "one\ntwo\n").unwrap();
        let modified = projects.git_diff(&project.id, "note.txt", false).unwrap();
        assert!(modified.patch.contains("+two"));
        projects
            .git_stage(&project.id, &["note.txt".into()], true)
            .unwrap();
        let unstaged = projects
            .git_stage(&project.id, &["note.txt".into()], false)
            .unwrap();
        assert!(unstaged.changes.iter().any(|change| !change.staged));
        run_git_checked(&root, &["branch", "feature"]).unwrap();
        let branches = projects.git_checkout(&project.id, "feature").unwrap();
        assert_eq!(branches.current, "feature");
        assert!(branches.branches.contains(&"feature".into()));
        let remotes = projects
            .git_add_remote(
                &project.id,
                "origin",
                "https://user:secret@example.com/org/repo.git",
            )
            .unwrap();
        assert_eq!(remotes.remotes.len(), 1);
        assert_eq!(
            remotes.remotes[0].fetch_url,
            "https://user:***@example.com/org/repo.git"
        );
        assert_eq!(projects.git_log(&project.id, 20).unwrap().commits.len(), 1);
        assert!(projects.git_diff(&project.id, "../escape", false).is_err());
        assert!(projects
            .git_stage(&project.id, &["../escape".into()], true)
            .is_err());
    }

    #[tokio::test]
    async fn git_credentials_status_file_and_stream_ops_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(store, temp.path());
        let project = projects
            .create(CreateProjectRequest {
                name: "GitOps".into(),
                directory: "repo".into(),
                ..Default::default()
            })
            .unwrap();
        let secrets = Arc::new(crate::secrets::WorkSecretStore::new(
            temp.path().join("work.db"),
        ));
        let cred_dir = temp.path().join("git-cred");
        let manager = GitManager::new(projects.clone(), secrets.clone(), &cred_dir);
        assert!(manager.credential_status().unwrap().is_empty());
        assert!(cred_dir.join(".git-credentials").exists());
        assert!(manager
            .put_credential(&project.id, "https://user@evil", "", "")
            .is_err());
        manager
            .put_credential(
                &project.id,
                "https://github.com/org/repo",
                "alice",
                "tok en",
            )
            .unwrap();
        let status = manager.credential_status().unwrap();
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].host, "github.com");
        assert_eq!(status[0].user, "alice");
        assert!(status[0].has_token);
        assert!(secrets
            .get("git.cred.hosts")
            .unwrap()
            .unwrap()
            .contains("github.com"));
        let raw_secret = secrets.get("git.cred.github.com").unwrap().unwrap();
        assert!(raw_secret.contains("tok en"));
        let credentials_file = std::fs::read_to_string(cred_dir.join(".git-credentials")).unwrap();
        assert!(credentials_file.contains("@github.com"));
        assert!(!credentials_file.contains("tok en"));
        manager.delete_credential("github.com").unwrap();
        assert!(manager.credential_status().unwrap().is_empty());
        assert!(std::fs::read_to_string(cred_dir.join(".git-credentials"))
            .unwrap()
            .trim()
            .is_empty());

        // Local file remote: push/fetch streaming needs no credentials.
        let root = PathBuf::from(&project.directory);
        std::fs::write(
            root.join("note.txt"),
            "one
",
        )
        .unwrap();
        run_git_checked(&root, &["config", "user.email", "test@example.com"]).unwrap();
        run_git_checked(&root, &["config", "user.name", "Test User"]).unwrap();
        projects
            .git_stage(&project.id, &["note.txt".into()], true)
            .unwrap();
        projects.git_commit(&project.id, "initial").unwrap();
        let remote = temp.path().join("remote.git");
        let output = Command::new("git")
            .args(["init", "--bare", remote.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(output.status.success());
        let output = Command::new("git")
            .args(["remote", "add", "origin", remote.to_str().unwrap()])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(output.status.success());
        let mut receiver = manager.start_git_op(&project.id, "push").unwrap();
        let mut pushed = false;
        while let Some(event) = receiver.recv().await {
            if event.kind == "done" {
                assert_eq!(event.data, "push done");
                assert_eq!(event.exit, 0);
                pushed = true;
            }
        }
        assert!(pushed);
        let mut receiver = manager.start_git_op(&project.id, "fetch").unwrap();
        let mut fetched = false;
        while let Some(event) = receiver.recv().await {
            if event.kind == "done" {
                assert_eq!(event.data, "fetch done");
                fetched = true;
            }
        }
        assert!(fetched);
        let invalid = manager.start_git_op(&project.id, "status").unwrap_err();
        assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    }
}
