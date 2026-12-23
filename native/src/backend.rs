//! Backend sidecar bootstrap for the native desktop shell.
//!
//! The native shell only talks to `/api/v1` — it never links the engine. A
//! packaged app brings its own Rust backend sidecar:
//!
//! - reuse an already-listening backend (dev: `make dev-server` / `make dev`),
//! - otherwise install the bundled Rust backend binary out of the app bundle into
//!   `~/.danmo-work/bin` (macOS App Translocation / Gatekeeper kills helpers run
//!   straight from a quarantined bundle path). The install writes a sibling
//!   temp file and renames it into place so the copy keeps a fresh inode and
//!   its code signature; overwriting a previously executed Mach-O in place
//!   makes the kernel kill the next launch with Code Signature Invalid.
//! - spawn it with `WORK_HOME`-based env, in its own process group, log to
//!   `~/.danmo-work/backend.log`, record `backend.pid`,
//! - terminate the whole process group on exit — dropping a `Child` never kills it.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const READY_TIMEOUT: Duration = Duration::from_secs(45);
const READY_INTERVAL: Duration = Duration::from_millis(200);
const PID_FILE: &str = "backend.pid";
const BACKEND_PORT_ENV: &str = "DQ_BACKEND_PORT";

/// Sidecar diagnostics go to stderr (visible in dev) and to a persistent file
/// in the data home, because Finder-launched apps lose stderr.
macro_rules! sidecar_log {
    ($($arg:tt)*) => {
        log_sidecar(&format!($($arg)*))
    };
}

fn log_sidecar(message: &str) {
    eprintln!("{message}");
    let path = teams_home().join("sidecar.log");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(file, "[{stamp}] {message}");
    }
}

/// The process-wide sidecar (started once by `run`, stopped on exit or update).
static GUARD: OnceLock<BackendGuard> = OnceLock::new();

/// Start the sidecar for this process unless one is already serving.
pub fn start() {
    if let Some(guard) = BackendGuard::ensure() {
        let _ = GUARD.set(guard);
    }
}

/// Stop the sidecar (idempotent). Called on exit and before applying an update.
pub fn shutdown() {
    if let Some(guard) = GUARD.get() {
        guard.shutdown();
    }
}

/// Owns the spawned Rust backend for the lifetime of the app.
pub struct BackendGuard {
    child: Mutex<Option<Child>>,
    home: PathBuf,
    stopped: AtomicBool,
}

impl BackendGuard {
    /// Spawn the bundled backend unless one is already serving.
    ///
    /// Returns `None` when no spawn was needed (external backend, or nothing
    /// bundled); the UI still runs and reports the connection state itself.
    pub fn ensure() -> Option<Self> {
        let home = teams_home();
        prepare_bundled_helpers(&home);
        if external_backend_requested() {
            sidecar_log!("[sidecar] external backend mode — not spawning");
            return None;
        }
        let addr = backend_addr();
        if backend_version_ok(&addr) {
            // A backend we spawned in an earlier run (pidfile in the data home)
            // would keep serving the old version after an upgrade: reclaim it.
            // A backend started by scripts (dev) leaves no pidfile here — reuse it.
            let pid_path = home.join(PID_FILE);
            let previous = fs::read_to_string(&pid_path)
                .ok()
                .and_then(|raw| raw.trim().parse::<u32>().ok())
                .filter(|pid| pid_alive(*pid));
            if let Some(pid) = previous {
                sidecar_log!("[sidecar] reclaiming previous app backend pid={pid} on {addr}");
                stop_pid(pid);
                let _ = fs::remove_file(&pid_path);
                std::thread::sleep(Duration::from_millis(300));
            } else {
                sidecar_log!("[sidecar] backend already listening on {addr} — reusing it");
                return None;
            }
        }
        // A dev backend (make dev-server / make dev) can still be booting
        // when the window appears; do not reclaim its port while it comes up or
        // the dev flow fights itself.
        if port_listening(&addr) && wait_until_version_ok(&addr, Duration::from_secs(3)) {
            sidecar_log!("[sidecar] backend answered late on {addr} — reusing it");
            return None;
        }
        match spawn(&home, &addr) {
            Ok(guard) => Some(guard),
            Err(e) => {
                sidecar_log!("[sidecar] backend spawn failed: {e}");
                sidecar_log!("[sidecar] continuing without API; start one manually if needed");
                None
            }
        }
    }

    pub fn shutdown(&self) {
        if self
            .stopped
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let mut guard = match self.child.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(mut child) = guard.take() {
            terminate_child(&mut child);
        }
        let pid_path = self.home.join(PID_FILE);
        if let Ok(raw) = fs::read_to_string(&pid_path) {
            if let Ok(pid) = raw.trim().parse::<u32>() {
                sidecar_log!("[sidecar] exit: stopping pidfile backend pid={pid}");
                stop_pid(pid);
            }
        }
        let _ = fs::remove_file(&pid_path);
    }
}

impl Drop for BackendGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Unified data root: `WORK_HOME` or `~/.danmo-work` (same as server-rust).
fn teams_home() -> PathBuf {
    if let Some(home) = std::env::var_os("WORK_HOME") {
        if !home.is_empty() {
            return PathBuf::from(home);
        }
    }
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    user_home.join(".danmo-work")
}

fn backend_addr() -> String {
    let port = std::env::var(BACKEND_PORT_ENV)
        .ok()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| "7801".to_owned());
    format!("127.0.0.1:{port}")
}

fn flag_set(key: &str) -> bool {
    matches!(
        std::env::var(key).as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("YES")
    )
}

/// `DQ_BACKEND_URL` or an explicit opt-out means the caller owns the backend.
fn external_backend_requested() -> bool {
    if std::env::var("DQ_BACKEND_URL")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    flag_set("WORK_EXTERNAL_BACKEND") || flag_set("SKIP_BACKEND")
}

fn find_sidecar_binary() -> Result<PathBuf, String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .ok_or_else(|| "cannot determine exe directory".to_owned())?;

    // Keep the target-tripled names for parity with old Tauri sidecar layouts;
    // the packaging scripts ship the plain name next to the app binary.
    let names = [
        "danmo-work-backend-aarch64-apple-darwin",
        "danmo-work-backend-x86_64-apple-darwin",
        "danmo-work-backend-x86_64-unknown-linux-gnu",
        "danmo-work-backend-x86_64-pc-windows-msvc.exe",
        "danmo-work-backend-x86_64-pc-windows-msvc",
        "danmo-work-backend",
        "danmo-work-backend.exe",
        "danmo-work-server",
        "danmo-work-server.exe",
    ];
    for name in names {
        let candidate = exe_dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let candidate = exe_dir
        .join("..")
        .join("Resources")
        .join("bin")
        .join("danmo-work-backend");
    if candidate.is_file() {
        return Ok(candidate);
    }
    Err(format!("sidecar binary not found in {}", exe_dir.display()))
}

fn file_stamp(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("metadata {}: {e}", path.display()))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok(format!("{}:{}", meta.len(), mtime))
}

fn runtime_backend_name() -> &'static str {
    if cfg!(windows) {
        "danmo-work-backend.exe"
    } else {
        "danmo-work-backend"
    }
}

/// Install `src` at `dst` through a sibling temp file + rename.
///
/// macOS caches a Mach-O's code signature on the vnode. `fs::copy` onto an
/// existing path rewrites that inode, so the next `exec` is SIGKILL'd with
/// Code Signature Invalid even though `codesign --verify` still passes.
fn install_executable(src: &Path, dst: &Path) -> Result<(), String> {
    let file_name = dst
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("bin");
    let tmp = dst.with_file_name(format!(".{file_name}.installing"));
    let _ = fs::remove_file(&tmp);
    fs::copy(src, &tmp).map_err(|e| format!("copy {}: {e}", src.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&tmp)
            .map_err(|e| format!("chmod stat {}: {e}", tmp.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&tmp, perms).map_err(|e| format!("chmod {}: {e}", tmp.display()))?;
    }
    macos_prepare_executable(&tmp);
    #[cfg(windows)]
    {
        let _ = fs::remove_file(dst);
    }
    fs::rename(&tmp, dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {} -> {}: {e}", tmp.display(), dst.display())
    })?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_macho(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(
        magic,
        [0xfe, 0xed, 0xfa, 0xce]
            | [0xce, 0xfa, 0xed, 0xfe]
            | [0xfe, 0xed, 0xfa, 0xcf]
            | [0xcf, 0xfa, 0xed, 0xfe]
            | [0xca, 0xfe, 0xba, 0xbe]
            | [0xbe, 0xba, 0xfe, 0xca]
            | [0xca, 0xfe, 0xba, 0xbf]
            | [0xbf, 0xba, 0xfe, 0xca]
    )
}

fn macos_prepare_executable(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !is_macho(path) {
            return;
        }
        let verified = Command::new("codesign")
            .args(["--verify"])
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !verified {
            let signed = Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if signed {
                sidecar_log!("[sidecar] ad-hoc signed {}", path.display());
            } else {
                sidecar_log!("[sidecar] codesign failed for {}", path.display());
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}

fn staged_helper_path(home: &Path, name: &str) -> PathBuf {
    home.join("bin").join(name)
}

fn find_bundled_helper(relatives: &[&[&str]]) -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))?;
    for parts in relatives {
        let mut candidate = exe_dir.clone();
        for part in *parts {
            candidate.push(part);
        }
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Stage bundled helpers next to the runtime backend so the copied sidecar
/// can still find the signed `rg` / input helper that lives in the app bundle.
fn prepare_bundled_helpers(home: &Path) {
    let bin_dir = home.join("bin");
    if let Err(e) = fs::create_dir_all(&bin_dir) {
        sidecar_log!("[sidecar] create bin dir: {e}");
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(src) =
            find_bundled_helper(&[&["rg"], &["rg", "rg"], &["..", "Resources", "rg", "rg"]])
        {
            if let Err(e) = stage_helper_if_needed(&src, &staged_helper_path(home, "rg")) {
                sidecar_log!("[sidecar] stage rg: {e}");
            }
        }
        if let Some(src) = find_bundled_helper(&[&["dq-darwin-input"]]) {
            if let Err(e) =
                stage_helper_if_needed(&src, &staged_helper_path(home, "dq-darwin-input"))
            {
                sidecar_log!("[sidecar] stage dq-darwin-input: {e}");
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let name = if cfg!(windows) { "rg.exe" } else { "rg" };
        if let Some(src) = find_bundled_helper(&[&[name], &["rg", name]]) {
            if let Err(e) = stage_helper_if_needed(&src, &staged_helper_path(home, name)) {
                sidecar_log!("[sidecar] stage rg: {e}");
            }
        }
    }
}

fn stage_helper_if_needed(src: &Path, dst: &Path) -> Result<(), String> {
    let stamp_path = dst.with_extension("stamp");
    let wanted = file_stamp(src)?;
    let have = fs::read_to_string(&stamp_path).unwrap_or_default();
    if have.trim() != wanted || !dst.exists() {
        install_executable(src, dst)?;
        let _ = fs::write(&stamp_path, &wanted);
        sidecar_log!("[sidecar] staged helper {}", dst.display());
    } else {
        macos_prepare_executable(dst);
    }
    Ok(())
}

/// Copy the bundled sidecar into `~/.danmo-work/bin` before running it.
fn prepare_runtime_binary(bundled: &Path, home: &Path, force: bool) -> Result<PathBuf, String> {
    let bin_dir = home.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| format!("create bin dir: {e}"))?;
    let runtime_bin = bin_dir.join(runtime_backend_name());
    let stamp_path = bin_dir.join("danmo-work-backend.stamp");
    let wanted_stamp = file_stamp(bundled).map_err(|e| format!("sidecar {e}"))?;
    let have_stamp = fs::read_to_string(&stamp_path).unwrap_or_default();
    if force || have_stamp.trim() != wanted_stamp || !runtime_bin.exists() {
        install_executable(bundled, &runtime_bin).map_err(|e| format!("install sidecar: {e}"))?;
        let _ = fs::write(&stamp_path, &wanted_stamp);
        sidecar_log!("[sidecar] refreshed runtime binary ({wanted_stamp})");
    } else {
        macos_prepare_executable(&runtime_bin);
    }
    Ok(runtime_bin)
}

/// Install bundled Microsoft Coreutils into `~/.danmo-work/bin/coreutils`.
/// Windows ships no `ls`/`cat`; the shell tools need them.
fn prepare_coreutils(home: &Path) -> Option<(PathBuf, PathBuf)> {
    #[cfg(not(windows))]
    {
        let _ = home;
        None
    }
    #[cfg(windows)]
    {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))?;
        let bundled = [
            exe_dir.join("coreutils").join("coreutils.exe"),
            exe_dir
                .join("resources")
                .join("coreutils")
                .join("coreutils.exe"),
            exe_dir
                .join("..")
                .join("Resources")
                .join("coreutils")
                .join("coreutils.exe"),
        ]
        .into_iter()
        .find(|p| p.is_file())?;

        let root = home.join("bin").join("coreutils");
        let dst_exe = root.join("coreutils.exe");
        let bin_dir = root.join("bin");
        if let Err(e) = fs::create_dir_all(&bin_dir) {
            sidecar_log!("[coreutils] create dir: {e}");
            return None;
        }
        let need_copy = match (fs::metadata(&bundled), fs::metadata(&dst_exe)) {
            (Ok(src), Ok(dst)) => {
                src.len() != dst.len()
                    || src
                        .modified()
                        .ok()
                        .zip(dst.modified().ok())
                        .map(|(a, b)| a > b)
                        .unwrap_or(true)
            }
            (Ok(_), Err(_)) => true,
            (Err(e), _) => {
                sidecar_log!("[coreutils] metadata: {e}");
                return None;
            }
        };
        if need_copy {
            if let Err(e) = fs::copy(&bundled, &dst_exe) {
                sidecar_log!("[coreutils] copy: {e}");
                return None;
            }
        }
        let refreshed = Command::new(&dst_exe)
            .arg("coreutils-manager")
            .arg("refresh")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !refreshed {
            for name in [
                "ls",
                "cat",
                "grep",
                "find",
                "xargs",
                "head",
                "tail",
                "wc",
                "cp",
                "mv",
                "rm",
                "mkdir",
                "touch",
                "sort",
                "uniq",
                "cut",
                "tr",
                "tee",
                "pwd",
                "echo",
                "printf",
                "env",
                "base64",
                "sha256sum",
                "md5sum",
                "realpath",
                "dirname",
                "basename",
                "mktemp",
                "sleep",
                "true",
                "false",
            ] {
                let link = bin_dir.join(format!("{name}.exe"));
                if link.exists() {
                    continue;
                }
                if fs::hard_link(&dst_exe, &link).is_err() {
                    let _ = fs::copy(&dst_exe, &link);
                }
            }
        }
        if !bin_dir.join("ls.exe").is_file() {
            sidecar_log!("[coreutils] ls.exe missing after prepare");
            return None;
        }
        Some((dst_exe, bin_dir))
    }
}

/// Prepend common third-party bin dirs a Finder/Dock launch strips from PATH.
fn enriched_host_path(home: &Path) -> Option<String> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = home;
        None
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let sep = ':';
        let current = std::env::var("PATH").unwrap_or_default();
        let mut have: std::collections::HashSet<String> = current
            .split(sep)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        let user_home = std::env::var_os("HOME").map(PathBuf::from);
        let mut extras: Vec<PathBuf> = Vec::new();
        #[cfg(target_os = "macos")]
        {
            extras.extend([
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/opt/homebrew/sbin"),
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/local/sbin"),
                PathBuf::from("/opt/local/bin"),
                PathBuf::from("/opt/podman/bin"),
                PathBuf::from("/Applications/Docker.app/Contents/Resources/bin"),
            ]);
            if let Some(h) = &user_home {
                extras.push(h.join(".docker/bin"));
                extras.push(h.join(".orbstack/bin"));
                extras.push(h.join(".local/bin"));
                extras.push(h.join("bin"));
            }
        }
        #[cfg(target_os = "linux")]
        {
            extras.extend([
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/opt/podman/bin"),
            ]);
            if let Some(h) = &user_home {
                extras.push(h.join(".docker/bin"));
                extras.push(h.join(".local/bin"));
                extras.push(h.join("bin"));
            }
        }
        extras.push(home.join("bin"));

        let mut prepend = Vec::new();
        for dir in extras {
            let text = dir.to_string_lossy().into_owned();
            if have.contains(&text) || !dir.is_dir() {
                continue;
            }
            have.insert(text.clone());
            prepend.push(text);
        }
        if prepend.is_empty() {
            return None;
        }
        if current.is_empty() {
            Some(prepend.join(&sep.to_string()))
        } else {
            Some(format!("{}{sep}{current}", prepend.join(&sep.to_string())))
        }
    }
}

/// Stage the bundled first-launch hook into `~/.danmo-work/first_launch`.
fn prepare_first_launch(home: &Path) {
    let dest_dir = home.join("first_launch");
    if let Err(e) = fs::create_dir_all(&dest_dir) {
        sidecar_log!("[first-launch] create dir: {e}");
        return;
    }
    #[cfg(windows)]
    let names = ["post-install.ps1", "PLATFORM"];
    #[cfg(not(windows))]
    let names = ["post-install.sh", "PLATFORM"];

    for name in names {
        let Some(src) = resolve_first_launch(name) else {
            continue;
        };
        let dst = dest_dir.join(name);
        let need_copy = match (fs::metadata(&src), fs::metadata(&dst)) {
            (Ok(a), Ok(b)) => {
                a.len() != b.len()
                    || a.modified()
                        .ok()
                        .zip(b.modified().ok())
                        .map(|(x, y)| x > y)
                        .unwrap_or(true)
            }
            (Ok(_), Err(_)) => true,
            (Err(e), _) => {
                sidecar_log!("[first-launch] metadata {}: {e}", src.display());
                continue;
            }
        };
        if !need_copy {
            continue;
        }
        if let Err(e) = fs::copy(&src, &dst) {
            sidecar_log!("[first-launch] copy {}: {e}", name);
            continue;
        }
        #[cfg(unix)]
        if name.ends_with(".sh") {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::metadata(&dst) {
                let mut perms = meta.permissions();
                perms.set_mode(0o755);
                let _ = fs::set_permissions(&dst, perms);
            }
        }
        sidecar_log!("[first-launch] staged {}", dst.display());
    }
}

fn resolve_first_launch(name: &str) -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))?;
    [
        exe_dir.join("first_launch").join(name),
        exe_dir.join("resources").join("first_launch").join(name),
        exe_dir
            .join("..")
            .join("Resources")
            .join("first_launch")
            .join(name),
        exe_dir
            .join("..")
            .join("resources")
            .join("first_launch")
            .join(name),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

fn spawn_runtime_backend(
    binary: &Path,
    home: &Path,
    addr: &str,
    config_path: &Path,
    work_dir: &Path,
    log_path: &Path,
    coreutils: &Option<(PathBuf, PathBuf)>,
) -> Result<Child, String> {
    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| format!("open backend log: {e}"))?;
    let log_err = log_file
        .try_clone()
        .map_err(|e| format!("clone backend log: {e}"))?;
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "\n--- native sidecar spawn ---");
        let _ = writeln!(f, "binary={}", binary.display());
    }

    let mut cmd = Command::new(binary);
    cmd.current_dir(home)
        .env("WORK_HOME", home)
        .env("WORK_ADDR", addr)
        .env("WORK_REST_LISTEN", addr)
        .env("WORK_DB_PATH", home.join("work.db"))
        .env("WORK_STORE_DB_PATH", home.join("store.db"))
        .env("WORK_CONFIG", config_path)
        .env("WORK_DATA_DIR", work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));
    if let Some(path) = enriched_host_path(home) {
        cmd.env("PATH", path);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    if let Some((exe, bin)) = coreutils {
        cmd.env("WORK_COREUTILS_EXE", exe);
        cmd.env("WORK_COREUTILS_BIN", bin);
    }
    let rg_name = if cfg!(windows) { "rg.exe" } else { "rg" };
    let staged_rg = staged_helper_path(home, rg_name);
    if staged_rg.is_file() {
        cmd.env("WORK_RIPGREP_BIN", &staged_rg);
    }
    #[cfg(target_os = "macos")]
    {
        let staged_input = staged_helper_path(home, "dq-darwin-input");
        if staged_input.is_file() {
            cmd.env("DQ_DARWIN_INPUT", &staged_input);
        }
    }
    cmd.spawn()
        .map_err(|e| format!("failed to spawn backend: {e}"))
}

fn wait_if_exited_immediately(
    child: &mut Child,
) -> Result<Option<std::process::ExitStatus>, String> {
    std::thread::sleep(Duration::from_millis(400));
    child
        .try_wait()
        .map_err(|e| format!("backend wait failed: {e}"))
}

fn spawn(home: &Path, addr: &str) -> Result<BackendGuard, String> {
    fs::create_dir_all(home).map_err(|e| format!("create {}: {e}", home.display()))?;
    let work_dir = home.join("data");
    fs::create_dir_all(&work_dir).map_err(|e| format!("create data dir: {e}"))?;

    let config_path = home.join("config.yaml");
    let log_path = home.join("backend.log");
    let pid_path = home.join(PID_FILE);

    // Look the sidecar up first: without one there is nothing to replace, and
    // reclaiming the port would kill a backend the app is about to connect to.
    let bundled = find_sidecar_binary()?;
    let mut binary = prepare_runtime_binary(&bundled, home, false)?;
    if backend_version_ok(addr) {
        // Lost the race against a backend that finished booting meanwhile.
        return Err(format!("{addr} already serving — not spawning"));
    }

    reclaim_backend_port(&pid_path, &log_path);
    sidecar_log!("[sidecar] home: {}", home.display());
    sidecar_log!("[sidecar] runtime: {}", binary.display());

    let coreutils = prepare_coreutils(home);
    prepare_first_launch(home);
    prepare_bundled_helpers(home);

    let mut child = spawn_runtime_backend(
        &binary,
        home,
        addr,
        &config_path,
        &work_dir,
        &log_path,
        &coreutils,
    )?;

    if let Err(e) = fs::write(&pid_path, child.id().to_string()) {
        sidecar_log!("[sidecar] write pid file: {e}");
    }

    // Fail fast if the process dies immediately (App Translocation, bad perms,
    // or a stale vnode signature after an in-place overwrite).
    if let Some(status) = wait_if_exited_immediately(&mut child)? {
        let _ = fs::remove_file(&pid_path);
        sidecar_log!(
            "[sidecar] backend exited immediately ({status}); reinstalling runtime binary"
        );
        binary = prepare_runtime_binary(&bundled, home, true)?;
        sidecar_log!("[sidecar] retry runtime: {}", binary.display());
        child = spawn_runtime_backend(
            &binary,
            home,
            addr,
            &config_path,
            &work_dir,
            &log_path,
            &coreutils,
        )?;
        if let Err(e) = fs::write(&pid_path, child.id().to_string()) {
            sidecar_log!("[sidecar] write pid file: {e}");
        }
        if let Some(status) = wait_if_exited_immediately(&mut child)? {
            let _ = fs::remove_file(&pid_path);
            let tail = tail_of(&log_path, 2000);
            return Err(format!(
                "backend exited immediately ({status}). log tail:\n{tail}"
            ));
        }
    }

    let child_pid = child.id();
    let guard = BackendGuard {
        child: Mutex::new(Some(child)),
        home: home.to_path_buf(),
        stopped: AtomicBool::new(false),
    };

    let addr_owned = addr.to_owned();
    let log_for_ready = log_path.clone();
    let pid_for_ready = pid_path.clone();
    std::thread::spawn(move || {
        if wait_for_our_backend(&addr_owned, child_pid, READY_TIMEOUT, READY_INTERVAL) {
            sidecar_log!("[sidecar] backend pid={child_pid} listening on {addr_owned}");
        } else {
            let _ = fs::remove_file(&pid_for_ready);
            let tail = tail_of(&log_for_ready, 2000);
            sidecar_log!("[sidecar] backend not ready within {READY_TIMEOUT:?}. log tail:\n{tail}");
        }
    });

    sidecar_log!(
        "[sidecar] backend spawned pid={child_pid} on {addr} (log: {})",
        log_path.display()
    );
    Ok(guard)
}

fn tail_of(path: &Path, chars: usize) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(chars)).collect()
}

/// Stop a previous sidecar and anything else listening on the port.
fn reclaim_backend_port(pid_path: &Path, log_path: &Path) {
    if let Ok(raw) = fs::read_to_string(pid_path) {
        if let Ok(pid) = raw.trim().parse::<u32>() {
            sidecar_log!("[sidecar] stopping previous backend pid={pid}");
            stop_pid(pid);
        }
        let _ = fs::remove_file(pid_path);
    }
    for pid in listeners_on_backend_port() {
        sidecar_log!("[sidecar] reclaiming backend port from pid={pid}");
        stop_pid(pid);
    }
    std::thread::sleep(Duration::from_millis(300));
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "--- reclaim backend port ---");
    }
}

/// True when the pid is a live process (best effort).
fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        // No cheap cross-platform probe; trust the pidfile on Windows.
        true
    }
}

fn stop_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let group = format!("-{pid}");
        let _ = Command::new("kill").args(["-TERM", &group]).status();
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
        std::thread::sleep(Duration::from_millis(200));
        let _ = Command::new("kill").args(["-KILL", &group]).status();
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status();
    }
}

fn terminate_child(child: &mut Child) {
    let pid = child.id();
    sidecar_log!("[sidecar] terminating backend pid={pid}");
    #[cfg(unix)]
    {
        let group = format!("-{pid}");
        let _ = Command::new("kill").args(["-TERM", &group]).status();
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
        std::thread::sleep(Duration::from_millis(250));
        match child.try_wait() {
            Ok(Some(status)) => {
                sidecar_log!("[sidecar] backend pid={pid} exited ({status})");
            }
            _ => {
                let _ = Command::new("kill").args(["-KILL", &group]).status();
                let _ = child.kill();
                let _ = child.wait();
                sidecar_log!("[sidecar] backend pid={pid} force-killed");
            }
        }
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status();
        let _ = child.wait();
        sidecar_log!("[sidecar] backend pid={pid} taskkilled");
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn listeners_on_backend_port() -> Vec<u32> {
    let port = backend_addr()
        .rsplit(':')
        .next()
        .unwrap_or("7801")
        .to_owned();
    #[cfg(unix)]
    {
        let filter = format!("-iTCP:{port}");
        let output = Command::new("lsof")
            .args(["-nP", &filter, "-sTCP:LISTEN", "-t"])
            .output();
        let Ok(out) = output else {
            return Vec::new();
        };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| line.trim().parse::<u32>().ok())
            .collect()
    }
    #[cfg(windows)]
    {
        let output = Command::new("netstat").args(["-ano"]).output();
        let Ok(out) = output else {
            return Vec::new();
        };
        let needle = format!(":{port}");
        let mut pids = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let lower = line.to_ascii_lowercase();
            if !(lower.contains(&needle) && lower.contains("listen")) {
                continue;
            }
            if let Some(pid) = line.split_whitespace().last().and_then(|s| s.parse().ok()) {
                if pid > 0 && !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        pids
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = port;
        Vec::new()
    }
}

/// True when our child (not a stale listener) answers `/api/v1/version`.
fn wait_for_our_backend(addr: &str, child_pid: u32, timeout: Duration, interval: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !wait_for_listen(addr, Duration::from_millis(100), Duration::from_millis(20)) {
            std::thread::sleep(interval);
            continue;
        }
        let listeners = listeners_on_backend_port();
        if listeners.is_empty() || listeners.contains(&child_pid) {
            if backend_version_ok(addr) {
                return true;
            }
        } else {
            sidecar_log!("[sidecar] {addr} held by {listeners:?}, expected pid={child_pid}");
            for pid in listeners {
                if pid != child_pid {
                    stop_pid(pid);
                }
            }
        }
        std::thread::sleep(interval);
    }
    false
}

/// Minimal HTTP/1.0 GET — enough to prove the API backend (not a random TCP
/// service) answers.
pub fn backend_version_ok(addr: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect(addr) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let req = "GET /api/v1/version HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    let body = String::from_utf8_lossy(&buf);
    body.contains("\"version\"") || body.contains("HTTP/1.0 200") || body.contains("HTTP/1.1 200")
}

fn port_listening(addr: &str) -> bool {
    wait_for_listen(addr, Duration::from_millis(150), Duration::from_millis(20))
}

fn wait_until_version_ok(addr: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if backend_version_ok(addr) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

fn wait_for_listen(addr: &str, timeout: Duration, interval: Duration) -> bool {
    let targets: Vec<SocketAddr> = addr
        .to_socket_addrs()
        .map(|iter| iter.collect())
        .unwrap_or_default();
    if targets.is_empty() {
        return false;
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for target in &targets {
            if TcpStream::connect_timeout(target, Duration::from_millis(150)).is_ok() {
                return true;
            }
        }
        std::thread::sleep(interval);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("danmo-backend-{label}-{nanos}"));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn install_executable_replaces_destination_inode() {
        let dir = temp_dir("inode");
        let src_a = dir.join("src-a");
        let src_b = dir.join("src-b");
        let dst = dir.join("tool");
        fs::write(&src_a, b"binary-a").unwrap();
        fs::write(&src_b, b"binary-b").unwrap();
        install_executable(&src_a, &dst).unwrap();
        #[cfg(unix)]
        let inode_before = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(&dst).unwrap().ino()
        };
        install_executable(&src_b, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"binary-b");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let inode_after = fs::metadata(&dst).unwrap().ino();
            assert_ne!(inode_before, inode_after);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_runtime_binary_installs_and_stamps() {
        let dir = temp_dir("stamp");
        let bundled = dir.join("bundled-backend");
        fs::write(&bundled, b"sidecar-bytes").unwrap();
        let home = dir.join("home");
        let runtime = prepare_runtime_binary(&bundled, &home, false).unwrap();
        assert_eq!(runtime, home.join("bin").join(runtime_backend_name()));
        assert_eq!(fs::read(&runtime).unwrap(), b"sidecar-bytes");
        let stamp = fs::read_to_string(home.join("bin").join("danmo-work-backend.stamp")).unwrap();
        assert!(!stamp.trim().is_empty());
        let again = prepare_runtime_binary(&bundled, &home, false).unwrap();
        assert_eq!(again, runtime);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn atomic_install_keeps_upgraded_helper_runnable() {
        if Command::new("clang").arg("--version").status().is_err() {
            return;
        }
        let dir = temp_dir("codesign");
        let src_a = dir.join("helper-a.c");
        let src_b = dir.join("helper-b.c");
        fs::write(&src_a, "int main(void){return 0;}\n").unwrap();
        fs::write(&src_b, "int main(void){return 1;}\n").unwrap();
        let bin_a = dir.join("helper-a");
        let bin_b = dir.join("helper-b");
        assert!(Command::new("clang")
            .args(["-O2", "-o"])
            .arg(&bin_a)
            .arg(&src_a)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("clang")
            .args(["-O2", "-o"])
            .arg(&bin_b)
            .arg(&src_b)
            .status()
            .unwrap()
            .success());
        let _ = Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bin_a)
            .status();
        let _ = Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bin_b)
            .status();

        let dest = dir.join("helper");
        install_executable(&bin_a, &dest).unwrap();
        assert!(Command::new(&dest).status().unwrap().success());

        install_executable(&bin_b, &dest).unwrap();
        let upgraded = Command::new(&dest).status().unwrap();
        assert_eq!(upgraded.code(), Some(1));
        let _ = fs::remove_dir_all(&dir);
    }
}
