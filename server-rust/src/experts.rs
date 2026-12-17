use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub const CODEGRAPH_SERVER_ID: &str = "codegraph";
pub const GITHUB_EXPERT_ID: &str = "github";
const CODEGRAPH_BIN_NAME: &str = "codegraph";
const GH_BIN_NAME: &str = "gh";
const GIT_BIN_NAME: &str = "git";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeGraphIndexState {
    Idle,
    Indexing,
    Ready,
    Failed,
}

#[derive(Clone, Debug, Default)]
struct CodeGraphJob {
    state: Option<CodeGraphIndexState>,
    error: String,
}

fn codegraph_jobs() -> &'static Mutex<HashMap<String, CodeGraphJob>> {
    static JOBS: OnceLock<Mutex<HashMap<String, CodeGraphJob>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn codegraph_extract_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn home_danmo_bin_dir() -> PathBuf {
    std::env::var("HOME")
        .ok()
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".danmo-work")
        .join("bin")
}

fn executable_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn archive_name() -> &'static str {
    if cfg!(windows) {
        "codegraph.zip"
    } else {
        "codegraph.tar.gz"
    }
}

fn codegraph_bin_usable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut file) = std::fs::File::open(path) {
            let mut header = [0u8; 2];
            if file.read_exact(&mut header).is_ok() && &header == b"#!" {
                return false;
            }
        }
    }
    true
}

fn find_codegraph_archive() -> Option<PathBuf> {
    let name = archive_name();
    let mut candidates = vec![home_danmo_bin_dir().join(name)];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(name));
            candidates.push(dir.join("codegraph").join(name));
            candidates.push(dir.join("resources").join("codegraph").join(name));
        }
    }
    candidates.into_iter().find(|path| {
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && meta.len() > 0)
            .unwrap_or(false)
    })
}

fn extract_tar_gz_binary(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    let mut data = Vec::new();
    decoder
        .read_to_end(&mut data)
        .map_err(|error| error.to_string())?;
    let mut offset = 0usize;
    while offset + 512 <= data.len() {
        let header = &data[offset..offset + 512];
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let raw_name = &header[0..100];
        let name_end = raw_name.iter().position(|byte| *byte == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&raw_name[..name_end]).into_owned();
        let size_field = &header[124..136];
        let size_text = String::from_utf8_lossy(size_field);
        let size_text = size_text.trim_matches(|ch: char| ch == '\0' || ch == ' ');
        let size = usize::from_str_radix(size_text, 8).unwrap_or(0);
        let typeflag = header[156];
        offset += 512;
        if offset + size > data.len() {
            break;
        }
        let base = Path::new(&name)
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        if (typeflag == 0 || typeflag == b'0') && (base == "codegraph" || base == "codegraph.exe") {
            return Ok(data[offset..offset + size].to_vec());
        }
        offset += size.div_ceil(512) * 512;
    }
    Err("codegraph binary not found in tar.gz archive".into())
}

fn extract_zip_binary(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|error| error.to_string())?;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| error.to_string())?;
        let name = file.name().to_string();
        let base = Path::new(&name)
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        if base == "codegraph" || base == "codegraph.exe" {
            let mut out = Vec::new();
            file.read_to_end(&mut out)
                .map_err(|error| error.to_string())?;
            return Ok(out);
        }
    }
    Err("codegraph binary not found in zip archive".into())
}

fn write_executable(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    file.write_all(data).map_err(|error| error.to_string())?;
    file.flush().map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

fn extract_codegraph_bin(archive: &Path, destination: &Path) -> Result<(), String> {
    let data = std::fs::read(archive).map_err(|error| error.to_string())?;
    let binary = if archive
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(".zip")
    {
        extract_zip_binary(&data)?
    } else {
        extract_tar_gz_binary(&data)?
    };
    let temporary = destination.with_extension("tmp");
    let _ = std::fs::remove_file(&temporary);
    write_executable(&temporary, &binary)?;
    std::fs::rename(&temporary, destination).map_err(|error| error.to_string())?;
    if let Some(source_dir) = archive.parent() {
        if source_dir != home_danmo_bin_dir() {
            if let Ok(version) = std::fs::read_to_string(source_dir.join("CODEGRAPH_VERSION")) {
                let _ = std::fs::write(
                    home_danmo_bin_dir().join("CODEGRAPH_VERSION"),
                    format!("{}\n", version.trim()),
                );
            }
        }
    }
    Ok(())
}

fn ensure_codegraph_bin_extracted() -> Result<String, String> {
    let _guard = codegraph_extract_lock().lock().expect("codegraph lock");
    let home = home_danmo_bin_dir();
    let destination = home.join(executable_name(CODEGRAPH_BIN_NAME));
    if codegraph_bin_usable(&destination) {
        return Ok(destination.to_string_lossy().into_owned());
    }
    let Some(archive) = find_codegraph_archive() else {
        if destination.is_file() {
            return Ok(destination.to_string_lossy().into_owned());
        }
        return Err("codegraph archive not found".into());
    };
    extract_codegraph_bin(&archive, &destination)?;
    Ok(destination.to_string_lossy().into_owned())
}

fn find_in_path(name: &str) -> Option<String> {
    let executable = executable_name(name);
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(&executable);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

pub fn resolve_codegraph_bin() -> String {
    if let Ok(value) = std::env::var("WORK_CODEGRAPH_BIN") {
        let trimmed = value.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return trimmed.to_string();
        }
    }
    if let Ok(bin) = ensure_codegraph_bin_extracted() {
        if !bin.is_empty() {
            return bin;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(executable_name(CODEGRAPH_BIN_NAME));
            if sibling.is_file() {
                return sibling.to_string_lossy().into_owned();
            }
        }
    }
    find_in_path(CODEGRAPH_BIN_NAME).unwrap_or_default()
}

pub fn resolve_gh_bin() -> String {
    if let Ok(value) = std::env::var("WORK_GH_BIN") {
        let trimmed = value.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return trimmed.to_string();
        }
    }
    let home_bin = home_danmo_bin_dir().join(executable_name(GH_BIN_NAME));
    if home_bin.is_file() {
        return home_bin.to_string_lossy().into_owned();
    }
    find_in_path(GH_BIN_NAME).unwrap_or_default()
}

pub fn resolve_git_bin() -> String {
    if let Ok(value) = std::env::var("WORK_GIT_BIN") {
        let trimmed = value.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return trimmed.to_string();
        }
    }
    find_in_path(GIT_BIN_NAME).unwrap_or_default()
}

pub fn codegraph_index_dir(work_dir: &str) -> PathBuf {
    Path::new(work_dir).join(".codegraph")
}

fn codegraph_index_ready(work_dir: &Path) -> bool {
    codegraph_index_dir(&work_dir.to_string_lossy()).is_dir()
}

pub fn codegraph_index_status(work_dir: &str) -> CodeGraphIndexState {
    let cleaned = Path::new(work_dir).clean_string();
    if cleaned.is_empty() || cleaned == "." {
        return CodeGraphIndexState::Failed;
    }
    if codegraph_index_ready(Path::new(&cleaned)) {
        return CodeGraphIndexState::Ready;
    }
    let jobs = codegraph_jobs().lock().expect("codegraph jobs lock");
    jobs.get(&cleaned)
        .and_then(|job| job.state)
        .unwrap_or(CodeGraphIndexState::Idle)
}

trait CleanPath {
    fn clean_string(&self) -> String;
}
impl CleanPath for Path {
    fn clean_string(&self) -> String {
        let joined: PathBuf = self.components().collect();
        joined.to_string_lossy().into_owned()
    }
}

pub fn ensure_codegraph_index(work_dir: &str) -> CodeGraphIndexState {
    let cleaned = Path::new(work_dir).clean_string();
    if cleaned.is_empty() || cleaned == "." {
        return CodeGraphIndexState::Failed;
    }
    if codegraph_index_ready(Path::new(&cleaned)) {
        return CodeGraphIndexState::Ready;
    }
    let bin = resolve_codegraph_bin();
    if bin.is_empty() {
        let mut jobs = codegraph_jobs().lock().expect("codegraph jobs lock");
        jobs.insert(
            cleaned,
            CodeGraphJob {
                state: Some(CodeGraphIndexState::Failed),
                error: "codegraph binary not found".into(),
            },
        );
        return CodeGraphIndexState::Failed;
    }
    {
        let mut jobs = codegraph_jobs().lock().expect("codegraph jobs lock");
        if let Some(job) = jobs.get(&cleaned) {
            match job.state {
                Some(CodeGraphIndexState::Indexing) => return CodeGraphIndexState::Indexing,
                Some(CodeGraphIndexState::Failed) => return CodeGraphIndexState::Failed,
                _ => {}
            }
        }
        jobs.insert(
            cleaned.clone(),
            CodeGraphJob {
                state: Some(CodeGraphIndexState::Indexing),
                error: String::new(),
            },
        );
    }
    let job_key = cleaned.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut child = match Command::new(&bin)
            .arg("init")
            .arg(&cleaned)
            .current_dir(&cleaned)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                update_codegraph_job(&job_key, CodeGraphIndexState::Failed, error.to_string());
                return;
            }
        };
        let timeout = Duration::from_secs(30 * 60);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(Some(status)),
                Ok(None) => {
                    if started.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err("codegraph init timed out after 30m0s".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => break Err(error.to_string()),
            }
        };
        match status {
            Ok(Some(status)) if status.success() => {
                if codegraph_index_ready(Path::new(&cleaned)) {
                    update_codegraph_job(&job_key, CodeGraphIndexState::Ready, String::new());
                } else {
                    update_codegraph_job(
                        &job_key,
                        CodeGraphIndexState::Failed,
                        "init finished but .codegraph missing".into(),
                    );
                }
            }
            Ok(Some(status)) => update_codegraph_job(
                &job_key,
                CodeGraphIndexState::Failed,
                format!("codegraph init failed: {status}"),
            ),
            Ok(None) => {}
            Err(error) => update_codegraph_job(&job_key, CodeGraphIndexState::Failed, error),
        }
    });
    CodeGraphIndexState::Indexing
}

fn update_codegraph_job(work_dir: &str, state: CodeGraphIndexState, error: String) {
    let mut jobs = codegraph_jobs().lock().expect("codegraph jobs lock");
    let job = jobs.entry(work_dir.to_string()).or_default();
    job.state = Some(state);
    job.error = error;
}

pub fn code_graph_index_hint(state: CodeGraphIndexState, work_dir: &str) -> String {
    match state {
        CodeGraphIndexState::Ready => format!(
            "[codegraph-index: ready] projectPath={work_dir} — prefer mcp_codegraph_* tools."
        ),
        CodeGraphIndexState::Indexing => format!(
            "[codegraph-index: indexing] projectPath={work_dir} — index is building; do NOT wait; degrade to read_file/grep this turn."
        ),
        CodeGraphIndexState::Failed => format!(
            "[codegraph-index: failed] projectPath={work_dir} — no usable index; degrade to read_file/grep."
        ),
        CodeGraphIndexState::Idle => format!(
            "[codegraph-index: idle] projectPath={work_dir} — check status; degrade if not ready."
        ),
    }
}

pub fn github_access_hint(mcp_ready: bool, gh_bin: &str, git_bin: &str) -> String {
    let gh_bin = gh_bin.trim();
    let git_bin = git_bin.trim();
    if mcp_ready {
        let mut msg =
            "[github-access: mcp] bound github MCP auth is configured — prefer mcp_github_* tools."
                .to_string();
        if !gh_bin.is_empty() {
            msg.push_str(" fallbacks: gh bin=");
            msg.push_str(gh_bin);
            if !git_bin.is_empty() {
                msg.push_str(", git bin=");
                msg.push_str(git_bin);
            }
            msg.push('.');
        } else if !git_bin.is_empty() {
            msg.push_str(" fallbacks: git bin=");
            msg.push_str(git_bin);
            msg.push_str(" (no gh).");
        } else {
            msg.push_str(" no gh/git fallback on PATH.");
        }
        return msg;
    }
    if !gh_bin.is_empty() {
        return format!(
            "[github-access: gh] MCP not configured — use exec_shell → gh (bin={gh_bin}); verify with gh auth status before mutating. Configure the builtin github connector (PAT/OAuth) to enable MCP."
        );
    }
    if !git_bin.is_empty() {
        return format!(
            "[github-access: git] MCP and gh unavailable — degrade to exec_shell → git (bin={git_bin}) for remotes/fetch/push/branch only. Issues/PRs/Actions/releases need MCP or gh; report those as blockers. Do not invent GitHub API results."
        );
    }
    "[github-access: none] Neither github MCP auth, gh, nor git is available. Configure the builtin github connector and/or install gh/git. Do not invent GitHub results.".into()
}

pub fn codegraph_mcp_env() -> &'static str {
    "CODEGRAPH_MCP_TOOLS=explore,impact,callers,status,search,node"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_match_go_text() {
        assert_eq!(
            code_graph_index_hint(CodeGraphIndexState::Failed, "/p"),
            "[codegraph-index: failed] projectPath=/p — no usable index; degrade to read_file/grep."
        );
        assert_eq!(
            github_access_hint(false, "/bin/gh", "/bin/git"),
            "[github-access: gh] MCP not configured — use exec_shell → gh (bin=/bin/gh); verify with gh auth status before mutating. Configure the builtin github connector (PAT/OAuth) to enable MCP."
        );
        assert_eq!(
            github_access_hint(true, "/bin/gh", "/bin/git"),
            "[github-access: mcp] bound github MCP auth is configured — prefer mcp_github_* tools. fallbacks: gh bin=/bin/gh, git bin=/bin/git."
        );
        assert!(github_access_hint(false, "", "/bin/git").starts_with("[github-access: git]"));
        assert!(github_access_hint(false, "", "").starts_with("[github-access: none]"));
        assert_eq!(
            codegraph_mcp_env(),
            "CODEGRAPH_MCP_TOOLS=explore,impact,callers,status,search,node"
        );
    }

    #[test]
    fn archive_extractors_find_codegraph_binary() {
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("codegraph.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("bundle/codegraph", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"#!/bin/sh\necho hi\n").unwrap();
            writer.finish().unwrap();
        }
        let dest = temp.path().join("codegraph");
        extract_codegraph_bin(&zip_path, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"#!/bin/sh\necho hi\n");
    }
}
