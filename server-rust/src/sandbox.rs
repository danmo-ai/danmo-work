use crate::json::Json;
use agent_core::WorkspaceContext;
use axum::extract::State;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::netproxy::AllowlistProxy;

use crate::product_config::ConfigManager;

#[cfg(any(target_os = "linux", feature = "sandbox_linux_check"))]
#[path = "sandbox_linux.rs"]
mod sandbox_linux;
#[cfg(any(target_os = "windows", feature = "sandbox_windows_check"))]
#[path = "sandbox_windows.rs"]
mod sandbox_windows;

#[cfg(target_os = "linux")]
pub fn maybe_reexec() -> bool {
    sandbox_linux::maybe_reexec()
}
#[cfg(target_os = "windows")]
pub fn maybe_reexec() -> bool {
    sandbox_windows::maybe_reexec_wintoken()
}
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub fn maybe_reexec() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn landlock_available() -> bool {
    sandbox_linux::landlock_available()
}
#[cfg(not(target_os = "linux"))]
fn landlock_available() -> bool {
    false
}
#[cfg(target_os = "windows")]
fn win_token_available() -> bool {
    sandbox_windows::token_available()
}
#[cfg(not(target_os = "windows"))]
fn win_token_available() -> bool {
    false
}
fn wsl_available() -> bool {
    find_cli("wsl").is_some() || find_cli("wsl.exe").is_some()
}

#[derive(Clone, Debug)]
pub struct SandboxConfig {
    pub enabled: bool,
    pub mode: String,
    pub network: String,
    pub allowlist_domains: Vec<String>,
    pub backend: String,
    pub profile: String,
    pub image: String,
    pub tar_path: String,
    pub workspace_mount: String,
    pub resources_cpus: String,
    pub resources_memory: String,
    pub resources_pids: u64,
    pub desktop_width: u32,
    pub desktop_height: u32,
    pub desktop_max_shot_edge: u32,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: "workspace-write".into(),
            network: "deny".into(),
            allowlist_domains: Vec::new(),
            backend: String::new(),
            profile: "cli".into(),
            image: String::new(),
            tar_path: String::new(),
            workspace_mount: String::new(),
            resources_cpus: String::new(),
            resources_memory: String::new(),
            resources_pids: 0,
            desktop_width: 0,
            desktop_height: 0,
            desktop_max_shot_edge: 0,
        }
    }
}

fn normalize_profile(profile: &str) -> String {
    match profile.trim().to_lowercase().as_str() {
        "" | "cli" => "cli".into(),
        "desktop" => "desktop".into(),
        other => other.into(),
    }
}

fn normalize_domains(domains: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for domain in domains {
        let value = domain.trim().to_lowercase();
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

impl SandboxConfig {
    pub fn from_sandbox_value(value: &Value) -> Self {
        let enabled = value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mode = value
            .get("mode")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("workspace-write")
            .trim()
            .to_string();
        let profile = normalize_profile(
            value
                .get("profile")
                .and_then(Value::as_str)
                .unwrap_or("cli"),
        );
        let network = value
            .get("network")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::trim)
            .map(str::to_string)
            .unwrap_or_else(|| {
                if profile == "desktop" {
                    "allow".into()
                } else {
                    "deny".into()
                }
            });
        let allowlist_domains = value
            .get("allowlistDomains")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Self {
            enabled,
            mode,
            network,
            allowlist_domains: normalize_domains(&allowlist_domains),
            backend: value
                .get("backend")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            profile,
            image: value
                .get("image")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            tar_path: value
                .get("tarPath")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            workspace_mount: value
                .get("workspaceMount")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            resources_cpus: value
                .get("resources")
                .and_then(|resources| resources.get("cpus"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            resources_memory: value
                .get("resources")
                .and_then(|resources| resources.get("memory"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            resources_pids: value
                .get("resources")
                .and_then(|resources| resources.get("pids"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            desktop_width: value
                .get("desktopWidth")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            desktop_height: value
                .get("desktopHeight")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            desktop_max_shot_edge: value
                .get("desktopMaxShotEdge")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
        }
    }

    pub fn from_manager(manager: &ConfigManager) -> Result<Self, String> {
        let runtime = manager
            .runtime_config()
            .map_err(|error| error.to_string())?;
        Ok(Self::from_sandbox_value(
            runtime.get("sandbox").unwrap_or(&Value::Null),
        ))
    }
}

fn normalize_backend(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "host" | "host-weak" | "direct" | "none" => "host-weak".into(),
        "seatbelt" | "sandbox-exec" => "seatbelt".into(),
        "landlock" => "landlock".into(),
        "bwrap" | "bubblewrap" => "bwrap".into(),
        "win-token" | "token" | "win_token" => "win-token".into(),
        "wsl2" | "wsl" => "wsl2".into(),
        "podman" => "podman".into(),
        "docker" => "docker".into(),
        "apple-container" | "apple" | "container" => "apple-container".into(),
        "" | "auto" => "auto".into(),
        other => other.into(),
    }
}

fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if metadata.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn cli_candidates(name: &str) -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    let mut dirs: Vec<String> = match std::env::consts::OS {
        "macos" => vec![
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
            "/opt/podman/bin".into(),
            "/Applications/Docker.app/Contents/Resources/bin".into(),
            format!("{home}/.docker/bin"),
            format!("{home}/.orbstack/bin"),
            format!("{home}/.local/bin"),
        ],
        "linux" => vec![
            "/usr/local/bin".into(),
            "/usr/bin".into(),
            "/opt/podman/bin".into(),
            format!("{home}/.docker/bin"),
            format!("{home}/.local/bin"),
        ],
        _ => Vec::new(),
    };
    if name == "docker" && std::env::consts::OS == "macos" {
        dirs.push("/Applications/OrbStack.app/Contents/MacOS/xbin".into());
    }
    for dir in dirs {
        let candidate = Path::new(&dir).join(name);
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

pub(crate) fn find_cli(name: &str) -> Option<PathBuf> {
    cli_candidates(name)
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

fn os_backend_info(platform: &str) -> Vec<Value> {
    match platform {
        "darwin" => {
            let available = find_cli("sandbox-exec").is_some();
            let mut info = Map::new();
            info.insert("name".into(), json!("seatbelt"));
            info.insert("available".into(), json!(available));
            info.insert(
                "capabilities".into(),
                json!(["fs-isolation", "network-control"]),
            );
            vec![Value::Object(info)]
        }
        "linux" => {
            let has_bwrap = find_cli("bwrap").is_some();
            let has_landlock = landlock_available();
            let mut landlock = Map::new();
            landlock.insert("name".into(), json!("landlock"));
            landlock.insert("available".into(), json!(has_landlock));
            if has_landlock {
                landlock.insert("autoPreferred".into(), json!(true));
            } else {
                landlock.insert(
                    "reason".into(),
                    json!("landlock unavailable (kernel < 5.13 or not enabled)"),
                );
            }
            landlock.insert("capabilities".into(), json!(["fs-isolation"]));
            let mut bwrap = Map::new();
            bwrap.insert("name".into(), json!("bwrap"));
            bwrap.insert("available".into(), json!(has_bwrap));
            if !has_bwrap {
                bwrap.insert("reason".into(), json!("bwrap not in PATH"));
            }
            bwrap.insert(
                "capabilities".into(),
                json!(["fs-isolation", "network-control", "seccomp-via-bwrap"]),
            );
            vec![Value::Object(landlock), Value::Object(bwrap)]
        }
        "windows" => {
            let token_ok = win_token_available();
            let wsl_ok = wsl_available();
            let mut token = Map::new();
            token.insert("name".into(), json!("win-token"));
            token.insert("available".into(), json!(token_ok));
            if token_ok {
                token.insert("autoPreferred".into(), json!(true));
            } else {
                token.insert(
                    "reason".into(),
                    json!("CreateRestrictedToken unavailable in this process"),
                );
            }
            token.insert("capabilities".into(), json!(["privilege-restricted"]));
            let mut wsl = Map::new();
            wsl.insert("name".into(), json!("wsl2"));
            wsl.insert("available".into(), json!(wsl_ok));
            if !wsl_ok {
                wsl.insert("reason".into(), json!("wsl.exe not found"));
            }
            wsl.insert("capabilities".into(), json!(["linux-userspace"]));
            vec![Value::Object(token), Value::Object(wsl)]
        }
        _ => Vec::new(),
    }
}

fn container_backend_infos() -> Vec<Value> {
    ["podman", "docker", "apple-container"]
        .into_iter()
        .map(|name| {
            let detect = crate::container::detect_engine(name);
            let available = detect.is_ok();
            let mut info = Map::new();
            info.insert("name".into(), json!(name));
            info.insert("available".into(), json!(available));
            if let Err(error) = detect {
                info.insert("reason".into(), json!(error));
            }
            info.insert(
                "capabilities".into(),
                json!(["container-isolation", "fs-isolation", "network-control"]),
            );
            info.insert("container".into(), json!(true));
            Value::Object(info)
        })
        .collect()
}

fn network_allowed(cfg: &SandboxConfig, allowlist_proxy_active: bool) -> bool {
    cfg.network == "allow" || (cfg.network == "allowlist" && allowlist_proxy_active)
}

pub struct SyncedSandbox {
    pub config: SandboxConfig,
    pub proxy: Option<Arc<AllowlistProxy>>,
    pub allowlist_reason: Option<String>,
    pub allowlist_domains: Vec<String>,
    pub container: Option<crate::container::ContainerSelection>,
    pub container_error: Option<String>,
}

impl SyncedSandbox {
    pub fn allowlist_active(&self) -> bool {
        self.proxy.is_some()
    }

    pub fn proxy_addr(&self) -> Option<String> {
        self.proxy.as_ref().map(|proxy| proxy.addr())
    }

    pub fn proxy_url(&self) -> Option<String> {
        self.proxy_addr().map(|addr| format!("http://{addr}"))
    }
}

struct ProxyRuntimeState {
    proxy: Option<Arc<AllowlistProxy>>,
    session_domains: std::collections::BTreeMap<String, Vec<String>>,
    turn_domains: std::collections::BTreeMap<String, Vec<String>>,
    session_network_grants: std::collections::BTreeSet<String>,
}

impl ProxyRuntimeState {
    fn effective_domains(&self, cfg: &SandboxConfig) -> Vec<String> {
        let mut out = cfg.allowlist_domains.clone();
        for domains in self
            .session_domains
            .values()
            .chain(self.turn_domains.values())
        {
            out.extend(domains.iter().cloned());
        }
        crate::netproxy::normalize_domains(&out)
    }
}

#[derive(Clone)]
pub struct SandboxRuntime {
    config: ConfigManager,
    state: Arc<Mutex<ProxyRuntimeState>>,
    containers: crate::container::ContainerManager,
}

impl SandboxRuntime {
    pub fn new(config: ConfigManager) -> Self {
        Self {
            config,
            state: Arc::new(Mutex::new(ProxyRuntimeState {
                proxy: None,
                session_domains: std::collections::BTreeMap::new(),
                turn_domains: std::collections::BTreeMap::new(),
                session_network_grants: std::collections::BTreeSet::new(),
            })),
            containers: crate::container::ContainerManager::new(),
        }
    }

    pub fn set_git_credential_dir(&self, dir: String) {
        self.containers.set_credential_dir(dir);
    }

    pub fn sync(&self) -> Result<SyncedSandbox, String> {
        let cfg = SandboxConfig::from_manager(&self.config)?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| "sandbox: state lock poisoned")?;
        let want = cfg.enabled && cfg.mode != "danger-full-access" && cfg.network == "allowlist";
        let allowlist_domains = state.effective_domains(&cfg);
        let mut allowlist_reason = None;
        if !want {
            if let Some(proxy) = state.proxy.take() {
                proxy.close();
            }
        } else if allowlist_domains.is_empty() {
            if let Some(proxy) = state.proxy.take() {
                proxy.close();
            }
            allowlist_reason = Some(
                "allowlist requested but allowlist_domains is empty; failing closed to deny".into(),
            );
        } else {
            let domains = allowlist_domains.clone();
            match &state.proxy {
                Some(proxy) if proxy.domains() == domains => {}
                Some(proxy) => proxy.update_domains(&domains),
                None => match AllowlistProxy::start(&domains) {
                    Ok(proxy) => state.proxy = Some(Arc::new(proxy)),
                    Err(error) => {
                        allowlist_reason = Some(format!(
                            "allowlist proxy failed to start; failing closed to deny: {error}"
                        ));
                    }
                },
            }
        }
        let proxy = state.proxy.clone();
        drop(state);
        let requested = normalize_backend(&cfg.backend);
        let mut container = None;
        let mut container_error = None;
        if cfg.enabled
            && cfg.mode != "danger-full-access"
            && matches!(requested.as_str(), "podman" | "docker" | "apple-container")
        {
            match crate::container::detect_engine(&requested) {
                Ok(engine) => {
                    container = Some(self.containers.configure(&engine, &cfg));
                }
                Err(error) => container_error = Some(error),
            }
        }
        Ok(SyncedSandbox {
            config: cfg,
            proxy,
            allowlist_reason,
            allowlist_domains,
            container,
            container_error,
        })
    }

    pub fn grant_session_domains(&self, session_id: &str, domains: &[String]) {
        let session_id = session_id.trim();
        let domains = crate::netproxy::normalize_domains(domains);
        if session_id.is_empty() || domains.is_empty() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            let entry = state
                .session_domains
                .entry(session_id.to_string())
                .or_default();
            entry.extend(domains);
            let mut merged = entry.clone();
            merged = crate::netproxy::normalize_domains(&merged);
            *entry = merged;
        }
        let _ = self.sync();
    }

    pub fn grant_session_network(&self, session_id: &str) {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.session_network_grants.insert(session_id.to_string());
        }
    }

    pub fn has_session_network(&self, session_id: &str) -> bool {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return false;
        }
        self.state
            .lock()
            .map(|state| state.session_network_grants.contains(session_id))
            .unwrap_or(false)
    }

    pub fn revoke_session_domains(&self, session_id: &str) {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.session_domains.remove(session_id);
        }
        let _ = self.sync();
    }

    pub fn grant_turn_domains(&self, turn_id: &str, domains: &[String]) {
        let turn_id = turn_id.trim();
        let domains = crate::netproxy::normalize_domains(domains);
        if turn_id.is_empty() || domains.is_empty() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            let entry = state.turn_domains.entry(turn_id.to_string()).or_default();
            entry.extend(domains);
            let mut merged = entry.clone();
            merged = crate::netproxy::normalize_domains(&merged);
            *entry = merged;
        }
        let _ = self.sync();
    }

    pub fn clear_turn_domains(&self, turn_id: &str) {
        let turn_id = turn_id.trim();
        if turn_id.is_empty() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.turn_domains.remove(turn_id);
        }
        let _ = self.sync();
    }

    pub fn check_host(&self, host: &str) -> Result<(), String> {
        let synced = self.sync()?;
        let host = host.trim().to_lowercase();
        if host.is_empty() {
            return Err("egress: empty host".into());
        }
        if !synced.config.enabled || synced.config.mode == "danger-full-access" {
            return Ok(());
        }
        match synced.config.network.as_str() {
            "allow" => Ok(()),
            "allowlist" => {
                if crate::netproxy::match_host(&host, &synced.allowlist_domains) {
                    Ok(())
                } else {
                    Err(format!("egress: host \"{host}\" not in allowlist"))
                }
            }
            _ => Err(format!("egress: network deny blocks host \"{host}\"")),
        }
    }

    pub fn status_value(&self) -> Result<Value, String> {
        let synced = self.sync()?;
        status_from_synced(&synced)
    }

    pub fn prepare_command(
        &self,
        command: &str,
        work_dir: &Path,
    ) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
        let synced = self.sync()?;
        prepare_command_synced(&synced, command, work_dir)
    }

    pub async fn prepare_command_async(
        &self,
        command: &str,
        work_dir: &Path,
        project_id: &str,
    ) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
        self.prepare_command_async_with_options(command, work_dir, project_id, false)
            .await
    }

    pub async fn prepare_command_async_with_options(
        &self,
        command: &str,
        work_dir: &Path,
        project_id: &str,
        allow_network: bool,
    ) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
        let workspace = WorkspaceContext {
            root: work_dir.to_path_buf(),
            accessible_directories: Vec::new(),
        };
        self.prepare_command_async_with_workspace_options(
            command,
            work_dir,
            &workspace,
            project_id,
            allow_network,
        )
        .await
    }

    pub async fn prepare_command_async_with_workspace_options(
        &self,
        command: &str,
        work_dir: &Path,
        workspace: &WorkspaceContext,
        project_id: &str,
        allow_network: bool,
    ) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
        let synced = self.sync()?;
        if let Some(selection) = &synced.container {
            if !selection.degraded() {
                let proxy_url = if allow_network {
                    None
                } else if synced.config.network == "allowlist" {
                    synced.proxy_url()
                } else {
                    None
                };
                let (mut command_process, cleanup) = self
                    .containers
                    .exec_command_with_workspace(
                        selection,
                        &synced.config,
                        command,
                        work_dir,
                        workspace,
                        project_id,
                        proxy_url.as_deref(),
                    )
                    .await?;
                if allow_network {
                    command_process.env_remove("HTTP_PROXY");
                }
                return Ok((command_process, cleanup));
            }
        }
        prepare_command_synced_with_workspace_network(
            &synced,
            command,
            work_dir,
            workspace,
            allow_network,
        )
    }

    pub fn notify_tar_installed(&self) {
        self.containers.notify_tar_installed();
    }

    pub fn environment_status_fields(&self) -> Result<Option<Value>, String> {
        let synced = self.sync()?;
        let Some(selection) = &synced.container else {
            return Ok(None);
        };
        Ok(Some(
            self.containers
                .environment_fields(selection, &synced.config),
        ))
    }

    pub async fn teardown(&self, project_id: &str) -> Result<(), String> {
        self.containers.teardown(project_id).await
    }

    pub async fn exec_desktop_command(
        &self,
        project_id: &str,
        work_dir: &Path,
        command: &str,
    ) -> Result<tokio::process::Command, String> {
        let synced = self.sync()?;
        let Some(selection) = &synced.container else {
            return Err("desktop: container sandbox backend required".into());
        };
        if crate::env_tar::normalize_profile(&synced.config.profile) != "desktop" {
            return Err("desktop: set runtime.sandbox.profile=desktop".into());
        }
        if selection.degraded() {
            return Err(format!("desktop: {}", selection.degraded_reason()));
        }
        let (command_process, _) = self
            .containers
            .exec_command(
                selection,
                &synced.config,
                command,
                work_dir,
                project_id,
                None,
            )
            .await?;
        Ok(command_process)
    }

    pub async fn exec_desktop_capture(
        &self,
        project_id: &str,
        work_dir: &Path,
        command: &str,
    ) -> Result<(bool, String), String> {
        let mut command_process = self
            .exec_desktop_command(project_id, work_dir, command)
            .await?;
        command_process
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let output =
            tokio::time::timeout(std::time::Duration::from_secs(30), command_process.output())
                .await
                .map_err(|_| "desktop exec timeout".to_string())?
                .map_err(|error| format!("desktop exec: {error}"))?;
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok((output.status.success(), combined))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveBackend {
    Host,
    Seatbelt,
    Bwrap,
    Landlock,
    WinToken,
    Wsl2,
}

pub struct EffectiveSelection {
    pub backend: EffectiveBackend,
    pub name: String,
    pub degraded: bool,
    pub reason: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Copy, Default)]
struct OsProbeCaps {
    has_sandbox_exec: bool,
    has_bwrap: bool,
    has_landlock: bool,
    has_win_token: bool,
    has_wsl: bool,
}

fn probe_os_caps(platform: &str) -> OsProbeCaps {
    match platform {
        "darwin" => OsProbeCaps {
            has_sandbox_exec: find_cli("sandbox-exec").is_some(),
            ..Default::default()
        },
        "linux" => OsProbeCaps {
            has_bwrap: find_cli("bwrap").is_some(),
            has_landlock: landlock_available(),
            ..Default::default()
        },
        "windows" => OsProbeCaps {
            has_win_token: win_token_available(),
            has_wsl: wsl_available(),
            ..Default::default()
        },
        _ => OsProbeCaps::default(),
    }
}

fn need_net_deny(cfg: &SandboxConfig, allowlist_active: bool) -> bool {
    match cfg.network.as_str() {
        "allow" => false,
        "allowlist" => !allowlist_active,
        _ => true,
    }
}

fn select_os_backend(
    force: &str,
    cfg: &SandboxConfig,
    allowlist_active: bool,
) -> EffectiveSelection {
    let platform = platform_name();
    let caps = probe_os_caps(platform);
    select_os_backend_for(platform, force, cfg, allowlist_active, caps)
}

fn select_os_backend_for(
    platform: &str,
    force: &str,
    cfg: &SandboxConfig,
    allowlist_active: bool,
    caps: OsProbeCaps,
) -> EffectiveSelection {
    match platform {
        "darwin" => match force {
            "host-weak" => EffectiveSelection {
                backend: EffectiveBackend::Host,
                name: "host-weak".into(),
                degraded: true,
                reason: "forced host-weak backend".into(),
                capabilities: vec!["host".into()],
            },
            "seatbelt" | "auto" => {
                if caps.has_sandbox_exec {
                    EffectiveSelection {
                        backend: EffectiveBackend::Seatbelt,
                        name: "seatbelt".into(),
                        degraded: false,
                        reason: String::new(),
                        capabilities: vec![
                            "seatbelt".into(),
                            "fs-isolation".into(),
                            "network-control".into(),
                        ],
                    }
                } else {
                    EffectiveSelection {
                        backend: EffectiveBackend::Host,
                        name: "host-weak".into(),
                        degraded: true,
                        reason: if force == "seatbelt" {
                            "seatbelt forced but sandbox-exec not found".into()
                        } else {
                            "sandbox-exec not found".into()
                        },
                        capabilities: vec!["host".into()],
                    }
                }
            }
            other => EffectiveSelection {
                backend: EffectiveBackend::Host,
                name: "host-weak".into(),
                degraded: true,
                reason: format!("unknown backend {other}; using host-weak"),
                capabilities: vec!["host".into()],
            },
        },
        "linux" => {
            let net_deny = need_net_deny(cfg, allowlist_active);
            let host_reason = |reason: &str| EffectiveSelection {
                backend: EffectiveBackend::Host,
                name: "host-weak".into(),
                degraded: true,
                reason: reason.into(),
                capabilities: vec!["host".into()],
            };
            match force {
                "host-weak" => host_reason("forced host-weak backend"),
                "bwrap" => {
                    if caps.has_bwrap {
                        EffectiveSelection {
                            backend: EffectiveBackend::Bwrap,
                            name: "bwrap".into(),
                            degraded: false,
                            reason: String::new(),
                            capabilities: vec![
                                "bwrap".into(),
                                "fs-isolation".into(),
                                "network-control".into(),
                            ],
                        }
                    } else {
                        host_reason("bwrap forced but not installed")
                    }
                }
                "landlock" => {
                    if caps.has_landlock {
                        let (degraded, reason) = if net_deny {
                            (
                                true,
                                "landlock backend does not isolate network; install bubblewrap for --unshare-net",
                            )
                        } else {
                            (false, "")
                        };
                        EffectiveSelection {
                            backend: EffectiveBackend::Landlock,
                            name: "landlock".into(),
                            degraded,
                            reason: reason.into(),
                            capabilities: vec!["landlock".into(), "fs-isolation".into()],
                        }
                    } else {
                        host_reason("landlock forced but unavailable")
                    }
                }
                "seatbelt" | "win-token" | "wsl2" => {
                    host_reason(&format!("{force} backend is not available on linux"))
                }
                "auto" => {
                    if net_deny && caps.has_bwrap {
                        EffectiveSelection {
                            backend: EffectiveBackend::Bwrap,
                            name: "bwrap".into(),
                            degraded: false,
                            reason: String::new(),
                            capabilities: vec![
                                "bwrap".into(),
                                "fs-isolation".into(),
                                "network-control".into(),
                                "seccomp-via-bwrap".into(),
                            ],
                        }
                    } else if caps.has_landlock {
                        let (degraded, reason) = if net_deny {
                            (
                                true,
                                "network deny requested but bubblewrap unavailable; FS-only landlock",
                            )
                        } else {
                            (false, "")
                        };
                        EffectiveSelection {
                            backend: EffectiveBackend::Landlock,
                            name: "landlock".into(),
                            degraded,
                            reason: reason.into(),
                            capabilities: vec!["landlock".into(), "fs-isolation".into()],
                        }
                    } else if caps.has_bwrap {
                        EffectiveSelection {
                            backend: EffectiveBackend::Bwrap,
                            name: "bwrap".into(),
                            degraded: false,
                            reason: String::new(),
                            capabilities: vec![
                                "bwrap".into(),
                                "fs-isolation".into(),
                                "network-control".into(),
                            ],
                        }
                    } else {
                        host_reason("neither landlock nor bubblewrap available")
                    }
                }
                other => host_reason(&format!("unknown backend {other}; using host-weak")),
            }
        }
        "windows" => {
            let host_reason = |reason: &str| EffectiveSelection {
                backend: EffectiveBackend::Host,
                name: "host-weak".into(),
                degraded: true,
                reason: reason.into(),
                capabilities: vec!["host".into()],
            };
            match force {
                "host-weak" => host_reason("forced host-weak backend"),
                "wsl2" => {
                    if caps.has_wsl {
                        EffectiveSelection {
                            backend: EffectiveBackend::Wsl2,
                            name: "wsl2".into(),
                            degraded: false,
                            reason: String::new(),
                            capabilities: vec!["wsl2".into(), "linux-userspace".into()],
                        }
                    } else {
                        host_reason("wsl2 forced but wsl.exe not found")
                    }
                }
                "seatbelt" | "landlock" | "bwrap" => {
                    host_reason(&format!("{force} backend is not available on windows"))
                }
                "win-token" | "auto" => {
                    if caps.has_win_token {
                        let (degraded, reason) = if need_net_deny(cfg, allowlist_active)
                            && cfg.network == "deny"
                        {
                            (
                                true,
                                "win-token unelevated mode does not enforce kernel network deny; set runtime.sandbox.backend=wsl2 for stronger isolation",
                            )
                        } else {
                            (false, "")
                        };
                        EffectiveSelection {
                            backend: EffectiveBackend::WinToken,
                            name: "win-token".into(),
                            degraded,
                            reason: reason.into(),
                            capabilities: vec!["win-token".into(), "privilege-restricted".into()],
                        }
                    } else if force != "auto" {
                        host_reason("win-token forced but restricted token unavailable")
                    } else if caps.has_wsl {
                        EffectiveSelection {
                            backend: EffectiveBackend::Wsl2,
                            name: "wsl2".into(),
                            degraded: true,
                            reason: "restricted token unavailable; falling back to WSL2".into(),
                            capabilities: vec!["wsl2".into(), "linux-userspace".into()],
                        }
                    } else {
                        host_reason("neither win-token nor WSL2 available")
                    }
                }
                other => host_reason(&format!("unknown backend {other}; using host-weak")),
            }
        }
        other => {
            if force == "host-weak" {
                EffectiveSelection {
                    backend: EffectiveBackend::Host,
                    name: "host-weak".into(),
                    degraded: true,
                    reason: "forced host-weak backend".into(),
                    capabilities: vec!["host".into()],
                }
            } else if force == "auto" {
                EffectiveSelection {
                    backend: EffectiveBackend::Host,
                    name: "host-weak".into(),
                    degraded: true,
                    reason: "unknown backend auto; using host-weak".into(),
                    capabilities: vec!["host".into()],
                }
            } else {
                EffectiveSelection {
                    backend: EffectiveBackend::Host,
                    name: "host-weak".into(),
                    degraded: true,
                    reason: format!("{force} backend is not available on {other}"),
                    capabilities: vec!["host".into()],
                }
            }
        }
    }
}

fn join_reason(left: &str, right: &str) -> String {
    if left.is_empty() {
        right.into()
    } else if right.is_empty() {
        left.into()
    } else {
        format!("{left}; {right}")
    }
}

fn effective_backend(cfg: &SandboxConfig, allowlist_active: bool) -> EffectiveSelection {
    if !cfg.enabled || cfg.mode == "danger-full-access" {
        return EffectiveSelection {
            backend: EffectiveBackend::Host,
            name: "host-weak".into(),
            degraded: true,
            reason: "sandbox disabled; direct host execution".into(),
            capabilities: vec!["host".into()],
        };
    }
    let requested = normalize_backend(&cfg.backend);
    if matches!(requested.as_str(), "podman" | "docker" | "apple-container") {
        return select_os_backend("auto", cfg, allowlist_active);
    }
    select_os_backend(&requested, cfg, allowlist_active)
}

fn status_selection(
    cfg: &SandboxConfig,
    container: Option<&crate::container::ContainerSelection>,
    container_error: Option<&str>,
    allowlist_active: bool,
) -> EffectiveSelection {
    if !cfg.enabled || cfg.mode == "danger-full-access" {
        return EffectiveSelection {
            backend: EffectiveBackend::Host,
            name: "host-weak".into(),
            degraded: true,
            reason: "sandbox disabled; direct host execution".into(),
            capabilities: vec!["host".into()],
        };
    }
    let requested = normalize_backend(&cfg.backend);
    if !matches!(requested.as_str(), "podman" | "docker" | "apple-container") {
        return select_os_backend(&requested, cfg, allowlist_active);
    }
    let os_auto = select_os_backend("auto", cfg, allowlist_active);
    let Some(selection) = container else {
        let detail = container_error.unwrap_or("container backend unavailable");
        return EffectiveSelection {
            backend: EffectiveBackend::Host,
            name: os_auto.name.clone(),
            degraded: true,
            reason: format!(
                "{requested} backend unavailable ({detail}); falling back to {}",
                os_auto.name
            ),
            capabilities: vec![os_auto.name],
        };
    };
    if selection.degraded() {
        return EffectiveSelection {
            backend: EffectiveBackend::Host,
            name: os_auto.name.clone(),
            degraded: true,
            reason: format!(
                "{}; falling back to {}",
                selection.degraded_reason(),
                os_auto.name
            ),
            capabilities: vec![
                requested.clone(),
                "container-isolation".into(),
                "fs-isolation".into(),
                "network-control".into(),
            ],
        };
    }
    EffectiveSelection {
        backend: EffectiveBackend::Host,
        name: requested.clone(),
        degraded: false,
        reason: String::new(),
        capabilities: vec![
            requested,
            "container-isolation".into(),
            "fs-isolation".into(),
            "network-control".into(),
        ],
    }
}

#[cfg(any(target_os = "windows", feature = "sandbox_windows_check"))]
fn resolve_shell_status(backend_name: &str) -> (String, String, String) {
    let (_kind, label, path, coreutils) = sandbox_windows::resolve_shell(backend_name == "wsl2");
    (label, path, coreutils)
}
#[cfg(all(not(target_os = "windows"), not(feature = "sandbox_windows_check")))]
fn resolve_shell_status(_backend_name: &str) -> (String, String, String) {
    ("sh".into(), String::new(), String::new())
}

pub fn status_from_synced(synced: &SyncedSandbox) -> Result<Value, String> {
    let cfg = &synced.config;
    let selection = status_selection(
        cfg,
        synced.container.as_ref(),
        synced.container_error.as_deref(),
        synced.allowlist_active(),
    );
    let mut degraded = selection.degraded;
    let mut reason = selection.reason.clone();
    let mut capabilities = selection.capabilities.clone();
    let allowlist_active = synced.allowlist_active();
    let allowlist_proxy = synced.proxy_addr().unwrap_or_default();
    let mut allowlist_domains: Vec<String> = Vec::new();
    if cfg.network == "allowlist" {
        allowlist_domains = synced.allowlist_domains.clone();
        if let Some(allowlist_reason) = &synced.allowlist_reason {
            degraded = true;
            reason = join_reason(&reason, allowlist_reason);
        }
    }
    if allowlist_active && !capabilities.iter().any(|item| item == "allowlist-proxy") {
        capabilities.push("allowlist-proxy".into());
    }
    let mut backends = os_backend_info(platform_name());
    backends.extend(container_backend_infos());
    let mut value = Map::new();
    value.insert("enabled".into(), json!(cfg.enabled));
    value.insert("mode".into(), json!(cfg.mode));
    value.insert("network".into(), json!(cfg.network));
    value.insert("backend".into(), json!(selection.name));
    value.insert("degraded".into(), json!(degraded));
    if !reason.is_empty() {
        value.insert("degradedReason".into(), json!(reason));
    }
    value.insert("platform".into(), json!(platform_name()));
    value.insert("capabilities".into(), json!(capabilities));
    if allowlist_active {
        value.insert("allowlistActive".into(), json!(true));
    }
    if !allowlist_proxy.is_empty() {
        value.insert("allowlistProxy".into(), json!(allowlist_proxy));
    }
    if !allowlist_domains.is_empty() {
        value.insert("allowlistDomains".into(), json!(allowlist_domains));
    }
    let (shell_label, shell_path, coreutils_bin) = resolve_shell_status(&selection.name);
    value.insert("shell".into(), json!(shell_label));
    if !shell_path.is_empty() {
        value.insert("shellPath".into(), json!(shell_path));
    }
    if !coreutils_bin.is_empty() {
        value.insert("coreutilsBin".into(), json!(coreutils_bin));
    }
    value.insert("backends".into(), json!(backends));
    Ok(Value::Object(value))
}

pub fn status_value(manager: &ConfigManager) -> Result<Value, String> {
    let runtime = SandboxRuntime::new(manager.clone());
    runtime.status_value()
}

fn work_home_path() -> PathBuf {
    crate::product_config::default_work_home()
}

fn safe_env() -> Vec<(String, String)> {
    const DENY_PREFIX: &[&str] = &[
        "AWS_SECRET",
        "AWS_ACCESS_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "WORK_LLM",
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "NPM_TOKEN",
    ];
    let mut env: Vec<(String, String)> = std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .filter(|(key, _)| {
            let upper = key.to_uppercase();
            !DENY_PREFIX
                .iter()
                .any(|prefix| upper.starts_with(prefix) || upper == *prefix)
        })
        .collect();
    env.retain(|(key, _)| key != "WORK_HOME");
    env.push((
        "WORK_HOME".into(),
        work_home_path().to_string_lossy().into_owned(),
    ));
    env.retain(|(key, _)| key != "PYTHONUTF8" && key != "PYTHONIOENCODING");
    env.push(("PYTHONUTF8".into(), "1".into()));
    env.push(("PYTHONIOENCODING".into(), "utf-8".into()));
    if !cfg!(windows) {
        let has_lang = env.iter().any(|(key, _)| key == "LANG");
        let has_lc_all = env.iter().any(|(key, _)| key == "LC_ALL");
        if !has_lang {
            env.push(("LANG".into(), "C.UTF-8".into()));
        }
        if !has_lc_all {
            env.push(("LC_ALL".into(), "C.UTF-8".into()));
        }
    }
    env
}

fn seatbelt_profile(
    workspace: &WorkspaceContext,
    cfg: &SandboxConfig,
    network_open: bool,
) -> String {
    let mut out = String::new();
    out.push_str("(version 1)\n");
    out.push_str("(allow default)\n");
    out.push_str("(deny file-write*)\n");
    out.push_str("(allow file-write-data (literal \"/dev/null\"))\n");
    out.push_str("(allow file-ioctl (literal \"/dev/null\"))\n");
    for path in [
        "/tmp",
        "/private/tmp",
        "/var/folders",
        "/private/var/folders",
    ] {
        out.push_str(&format!(
            "(allow file-write* (subpath {}))\n",
            serde_json::to_string(path).unwrap_or_else(|_| format!("\"{path}\""))
        ));
    }
    if cfg.mode != "read-only" {
        for path in std::iter::once(&workspace.root).chain(
            workspace
                .accessible_directories
                .iter()
                .filter(|directory| directory.access.is_writable())
                .map(|directory| &directory.path),
        ) {
            out.push_str(&format!(
                "(allow file-write* (subpath {}))\n",
                serde_json::to_string(&path.to_string_lossy())
                    .unwrap_or_else(|_| format!("\"{}\"", path.display()))
            ));
        }
    }
    if !network_open {
        out.push_str("(deny network*)\n");
    }
    out
}

pub fn prepare_command(
    cfg: &SandboxConfig,
    command: &str,
    work_dir: &Path,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    prepare_command_with_proxy(cfg, command, work_dir, None)
}

pub fn prepare_command_synced(
    synced: &SyncedSandbox,
    command: &str,
    work_dir: &Path,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let workspace = WorkspaceContext {
        root: work_dir.to_path_buf(),
        accessible_directories: Vec::new(),
    };
    prepare_command_synced_with_workspace_network(synced, command, work_dir, &workspace, false)
}

fn prepare_command_synced_with_workspace_network(
    synced: &SyncedSandbox,
    command: &str,
    work_dir: &Path,
    workspace: &WorkspaceContext,
    allow_network: bool,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let proxy_url = if allow_network {
        None
    } else {
        synced.proxy_url()
    };
    prepare_command_with_proxy_workspace_network(
        &synced.config,
        command,
        work_dir,
        workspace,
        proxy_url.as_deref(),
        allow_network,
    )
}

pub fn prepare_command_with_proxy(
    cfg: &SandboxConfig,
    command: &str,
    work_dir: &Path,
    allowlist_proxy_url: Option<&str>,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let workspace = WorkspaceContext {
        root: work_dir.to_path_buf(),
        accessible_directories: Vec::new(),
    };
    prepare_command_with_proxy_workspace_network(
        cfg,
        command,
        work_dir,
        &workspace,
        allowlist_proxy_url,
        false,
    )
}

fn prepare_command_with_proxy_workspace_network(
    cfg: &SandboxConfig,
    command: &str,
    work_dir: &Path,
    workspace: &WorkspaceContext,
    allowlist_proxy_url: Option<&str>,
    allow_network: bool,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let network_open = allow_network || network_allowed(cfg, allowlist_proxy_url.is_some());
    let allowlist_active = cfg.network == "allowlist" && allowlist_proxy_url.is_some();
    let selection = effective_backend(cfg, allowlist_active);
    let absolute_workdir = if work_dir.is_absolute() {
        work_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("sandbox: workdir: {error}"))?
            .join(work_dir)
    };
    let workspace = absolute_workspace(workspace, &absolute_workdir);
    for directory in &workspace.accessible_directories {
        if !directory.path.is_dir() {
            return Err(format!(
                "sandbox: accessible directory is not available: {}",
                directory.path.display()
            ));
        }
    }
    match selection.backend {
        EffectiveBackend::Seatbelt => {
            let profile = seatbelt_profile(&workspace, cfg, network_open);
            let path = std::env::temp_dir().join(format!(
                "dq-seatbelt-{}-{}.sb",
                std::process::id(),
                agent_store_now_nanos()
            ));
            std::fs::write(&path, profile)
                .map_err(|error| format!("sandbox: seatbelt profile: {error}"))?;
            let mut command_process = tokio::process::Command::new("sandbox-exec");
            command_process
                .arg("-f")
                .arg(&path)
                .arg("sh")
                .arg("-c")
                .arg(command);
            let mut process = command_process;
            apply_sandbox_env(&mut process, allowlist_proxy_url);
            process.current_dir(&absolute_workdir);
            Ok((process, Some(path)))
        }
        EffectiveBackend::Bwrap => {
            let mut process = tokio::process::Command::new("bwrap");
            let args: Vec<String> = vec![
                "--die-with-parent".into(),
                "--unshare-pid".into(),
                "--unshare-ipc".into(),
                "--unshare-uts".into(),
                "--proc".into(),
                "/proc".into(),
                "--dev".into(),
                "/dev".into(),
                "--ro-bind".into(),
                "/usr".into(),
                "/usr".into(),
                "--ro-bind".into(),
                "/bin".into(),
                "/bin".into(),
                "--ro-bind".into(),
                "/lib".into(),
                "/lib".into(),
                "--ro-bind-try".into(),
                "/lib64".into(),
                "/lib64".into(),
                "--ro-bind-try".into(),
                "/sbin".into(),
                "/sbin".into(),
                "--ro-bind-try".into(),
                "/etc".into(),
                "/etc".into(),
                "--tmpfs".into(),
                "/tmp".into(),
            ];
            let mut args = args;
            for (path, writable) in sandbox_bind_roots(&workspace, &absolute_workdir) {
                args.extend([
                    if writable && cfg.mode != "read-only" {
                        "--bind".into()
                    } else {
                        "--ro-bind".into()
                    },
                    path.to_string_lossy().into_owned(),
                    path.to_string_lossy().into_owned(),
                ]);
            }
            let home = work_home_path();
            if let Ok(home) = std::fs::canonicalize(&home) {
                if home != absolute_workdir {
                    args.extend([
                        "--ro-bind-try".into(),
                        home.to_string_lossy().into_owned(),
                        home.to_string_lossy().into_owned(),
                    ]);
                }
            }
            if !network_open {
                args.push("--unshare-net".into());
            }
            args.extend([
                "--chdir".into(),
                absolute_workdir.to_string_lossy().into_owned(),
                "sh".into(),
                "-c".into(),
                command.into(),
            ]);
            process.args(args);
            apply_sandbox_env(&mut process, allowlist_proxy_url);
            process.current_dir(&absolute_workdir);
            Ok((process, None))
        }
        EffectiveBackend::Landlock => {
            let executable =
                std::env::current_exe().map_err(|error| format!("sandbox: executable: {error}"))?;
            let mut process = tokio::process::Command::new(executable);
            process
                .arg("__dq-sandbox-landlock")
                .arg("--")
                .arg("sh")
                .arg("-c")
                .arg(command);
            apply_sandbox_env(&mut process, allowlist_proxy_url);
            process.env("WORK_SB_WORKDIR", workspace.root.to_string_lossy().as_ref());
            let write_paths = std::iter::once(&workspace.root)
                .chain(
                    workspace
                        .accessible_directories
                        .iter()
                        .filter(|directory| directory.access.is_writable())
                        .map(|directory| &directory.path),
                )
                .collect::<Vec<_>>();
            process.env(
                "WORK_SB_WRITE_PATHS",
                serde_json::to_string(&write_paths).map_err(|error| error.to_string())?,
            );
            process.env("WORK_SB_MODE", cfg.mode.as_str());
            process.current_dir(&absolute_workdir);
            Ok((process, None))
        }
        EffectiveBackend::WinToken => {
            prepare_win_token_command(&absolute_workdir, command, allowlist_proxy_url)
        }
        EffectiveBackend::Wsl2 => {
            prepare_wsl2_command(&absolute_workdir, command, allowlist_proxy_url)
        }
        EffectiveBackend::Host => {
            prepare_host_command(&absolute_workdir, command, allowlist_proxy_url)
        }
    }
}

fn absolute_workspace(workspace: &WorkspaceContext, absolute_workdir: &Path) -> WorkspaceContext {
    let mut workspace = workspace.clone();
    if !workspace.root.is_absolute() {
        workspace.root = absolute_workdir.to_path_buf();
    }
    workspace
}

fn sandbox_bind_roots<'a>(
    workspace: &'a WorkspaceContext,
    absolute_workdir: &'a Path,
) -> Vec<(&'a Path, bool)> {
    let mut roots = Vec::new();
    let main = if workspace.root.as_os_str().is_empty() {
        absolute_workdir
    } else {
        workspace.root.as_path()
    };
    roots.push((main, true));
    for directory in &workspace.accessible_directories {
        if !roots
            .iter()
            .any(|(path, _)| *path == directory.path.as_path())
        {
            roots.push((&directory.path, directory.access.is_writable()));
        }
    }
    roots
}

fn prepend_coreutils_path(env: &mut Vec<(String, String)>, coreutils_bin: &str) {
    if coreutils_bin.is_empty() {
        return;
    }
    let dir = coreutils_bin.trim_end_matches(['\\', '/']);
    if dir.is_empty() {
        return;
    }
    let separator = if cfg!(windows) { ";" } else { ":" };
    let mut found = false;
    for (key, value) in env.iter_mut() {
        if key.eq_ignore_ascii_case("PATH") {
            found = true;
            let first = value
                .split(separator)
                .next()
                .unwrap_or("")
                .trim_end_matches(['\\', '/']);
            if first.eq_ignore_ascii_case(dir) {
                break;
            }
            *value = format!("{dir}{separator}{value}");
            break;
        }
    }
    if !found {
        env.push(("PATH".into(), dir.to_string()));
    }
}

#[cfg(any(target_os = "windows", feature = "sandbox_windows_check"))]
fn prepare_host_command(
    absolute_workdir: &Path,
    command: &str,
    allowlist_proxy_url: Option<&str>,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let (kind, _label, path, coreutils_bin) = sandbox_windows::resolve_shell(false);
    let mut process = if kind == "git-bash" {
        let executable = if path.is_empty() { "bash.exe" } else { &path };
        let mut process = tokio::process::Command::new(executable);
        process.args(["-lc", command]);
        process
    } else {
        let mut process = tokio::process::Command::new("cmd");
        process.args(["/c", command]);
        process
    };
    let coreutils = if kind == "cmd" && !coreutils_bin.is_empty() {
        Some(coreutils_bin.as_str())
    } else {
        None
    };
    apply_sandbox_env_with_coreutils(&mut process, allowlist_proxy_url, coreutils);
    process.current_dir(absolute_workdir);
    Ok((process, None))
}

#[cfg(all(not(target_os = "windows"), not(feature = "sandbox_windows_check")))]
fn prepare_host_command(
    absolute_workdir: &Path,
    command: &str,
    allowlist_proxy_url: Option<&str>,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let mut process = tokio::process::Command::new("sh");
    process.args(["-c", command]);
    apply_sandbox_env(&mut process, allowlist_proxy_url);
    process.current_dir(absolute_workdir);
    Ok((process, None))
}

#[cfg(any(target_os = "windows", feature = "sandbox_windows_check"))]
fn prepare_win_token_command(
    absolute_workdir: &Path,
    command: &str,
    allowlist_proxy_url: Option<&str>,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let executable =
        std::env::current_exe().map_err(|error| format!("sandbox: executable: {error}"))?;
    let mut process = tokio::process::Command::new(executable);
    process
        .arg(sandbox_windows::WIN_TOKEN_REEXEC_ARG)
        .arg("--")
        .arg(absolute_workdir)
        .arg(command);
    apply_sandbox_env(&mut process, allowlist_proxy_url);
    process.current_dir(absolute_workdir);
    Ok((process, None))
}

#[cfg(all(not(target_os = "windows"), not(feature = "sandbox_windows_check")))]
fn prepare_win_token_command(
    _absolute_workdir: &Path,
    _command: &str,
    _allowlist_proxy_url: Option<&str>,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    Err("win-token backend is not available".into())
}

#[cfg(any(target_os = "windows", feature = "sandbox_windows_check"))]
fn prepare_wsl2_command(
    absolute_workdir: &Path,
    command: &str,
    allowlist_proxy_url: Option<&str>,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    let windows_path = absolute_workdir.to_string_lossy();
    let wsl_dir = sandbox_windows::to_wsl_path(&windows_path);
    let script = format!(
        "cd {} && {}",
        sandbox_windows::shell_quote(&wsl_dir),
        command
    );
    let mut process = tokio::process::Command::new("wsl");
    process.args(["-e", "bash", "-lc", &script]);
    apply_sandbox_env(&mut process, allowlist_proxy_url);
    Ok((process, None))
}

#[cfg(all(not(target_os = "windows"), not(feature = "sandbox_windows_check")))]
fn prepare_wsl2_command(
    _absolute_workdir: &Path,
    _command: &str,
    _allowlist_proxy_url: Option<&str>,
) -> Result<(tokio::process::Command, Option<PathBuf>), String> {
    Err("wsl2 backend is not available".into())
}

fn apply_sandbox_env(process: &mut tokio::process::Command, allowlist_proxy_url: Option<&str>) {
    apply_sandbox_env_with_coreutils(process, allowlist_proxy_url, None);
}

fn apply_sandbox_env_with_coreutils(
    process: &mut tokio::process::Command,
    allowlist_proxy_url: Option<&str>,
    coreutils_bin: Option<&str>,
) {
    let mut env = safe_env();
    if let Some(proxy_url) = allowlist_proxy_url {
        env.retain(|(key, _)| !crate::netproxy::PROXY_ENV_KEYS.contains(&key.as_str()));
        for key in crate::netproxy::PROXY_ENV_KEYS {
            let value = if key.eq_ignore_ascii_case("no_proxy") {
                ""
            } else {
                proxy_url
            };
            env.push((key.to_string(), value.to_string()));
        }
    }
    if let Some(coreutils_bin) = coreutils_bin {
        prepend_coreutils_path(&mut env, coreutils_bin);
    }
    process.env_clear();
    process.envs(env);
}

fn agent_store_now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

pub(crate) fn sandbox_status_value(state: &crate::AppState) -> Result<Value, crate::ApiError> {
    let runtime = state.sandbox.clone().unwrap_or_else(|| {
        SandboxRuntime::new(state.config.clone().unwrap_or_else(|| {
            ConfigManager::open(crate::product_config::default_work_home().join("config.yaml"))
                .expect("default config manager")
        }))
    });
    runtime.status_value().map_err(crate::ApiError::internal)
}

pub(crate) async fn sandbox_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    Ok(Json(sandbox_status_value(&state)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[tokio::test]
    async fn config_and_status_reflect_host_platform_and_policy() {
        let config = SandboxConfig::from_sandbox_value(&json!({
            "enabled": true,
            "mode": "read-only",
            "network": "allowlist",
            "allowlistDomains": ["Example.COM", "example.com", " api.test "],
            "backend": "auto"
        }));
        assert_eq!(config.mode, "read-only");
        assert_eq!(config.allowlist_domains, vec!["example.com", "api.test"]);
        let temp = tempfile::tempdir().unwrap();
        let manager = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let status = status_value(&manager).unwrap();
        assert_eq!(status["enabled"], true);
        assert_eq!(status["mode"], "workspace-write");
        assert_eq!(status["network"], "deny");
        assert_eq!(status["platform"], platform_name());
        assert!(status["backends"]
            .as_array()
            .is_some_and(|items| !items.is_empty()));
        let backends = status["backends"].as_array().unwrap();
        assert!(backends
            .iter()
            .any(|item| item["name"] == "podman" && item["container"] == true));
        if cfg!(target_os = "macos") && find_cli("sandbox-exec").is_some() {
            assert_eq!(status["backend"], "seatbelt");
            assert_eq!(status["degraded"], false);
            assert!(backends
                .iter()
                .any(|item| item["name"] == "seatbelt" && item["available"] == true));
        }

        manager
            .update_config(&json!({
                "runtime": {"sandbox": {
                    "enabled": true,
                    "mode": "read-only",
                    "network": "allowlist",
                    "allowlistDomains": ["example.com"],
                    "backend": "auto"
                }}
            }))
            .unwrap();
        let runtime = SandboxRuntime::new(manager.clone());
        let status = runtime.status_value().unwrap();
        assert_eq!(status["mode"], "read-only");
        assert_eq!(status["network"], "allowlist");
        assert_eq!(status["allowlistActive"], true);
        let proxy_url = status["allowlistProxy"].as_str().unwrap().to_string();
        assert!(proxy_url.starts_with("127.0.0.1:"), "{status}");
        assert!(status["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "allowlist-proxy"));
        assert_eq!(status["allowlistDomains"], json!(["example.com"]));
        let first_proxy_url = runtime.sync().unwrap().proxy_url().unwrap();
        assert_eq!(
            runtime.sync().unwrap().proxy_url().unwrap(),
            first_proxy_url
        );
        let workdir = temp.path().join("work");
        std::fs::create_dir_all(&workdir).unwrap();
        let mut command = runtime
            .prepare_command("printf '%s' \"$HTTP_PROXY\"", &workdir)
            .unwrap()
            .0;
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = command.output().await.unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), first_proxy_url);

        manager
            .update_config(&json!({"runtime": {"sandbox": {"enabled": true, "mode": "read-only", "network": "allowlist", "allowlistDomains": [], "backend": "auto"}}}))
            .unwrap();
        let status = runtime.status_value().unwrap();
        assert!(status.get("allowlistActive").is_none());
        assert_eq!(status["degraded"], true);
        assert!(status["degradedReason"]
            .as_str()
            .unwrap()
            .contains("allowlist_domains is empty"));

        manager
            .update_config(&json!({"runtime": {"sandbox": {"enabled": false}}}))
            .unwrap();
        let status = runtime.status_value().unwrap();
        assert_eq!(status["enabled"], false);
        assert_eq!(status["backend"], "host-weak");
        assert_eq!(status["degraded"], true);
        assert!(status["degradedReason"]
            .as_str()
            .unwrap()
            .contains("sandbox disabled"));
        assert!(runtime.sync().unwrap().proxy_url().is_none());
    }

    #[tokio::test]
    async fn podman_container_exec_status_and_environment_round_trip_when_available() {
        let engine = match crate::container::detect_engine("podman") {
            Ok(engine) => engine,
            Err(_) => return,
        };
        if !engine
            .image_exists(crate::container::DEFAULT_IMAGE_CLI)
            .await
        {
            return;
        }
        if crate::env_tar::resolve_tar_path_profile("", "cli").is_empty() {
            return;
        }
        let stamp = agent_store_now_nanos();
        let workdir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("podman-test-{stamp}"));
        std::fs::create_dir_all(&workdir).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let manager = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        manager
            .update_config(&json!({"runtime": {"sandbox": {
                "enabled": true,
                "mode": "workspace-write",
                "network": "deny",
                "backend": "podman",
                "profile": "cli"
            }}}))
            .unwrap();
        let runtime = SandboxRuntime::new(manager);
        let status = runtime.status_value().unwrap();
        assert_eq!(status["backend"], "podman", "{status}");
        assert_eq!(status["degraded"], false);
        assert!(status["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "container-isolation"));

        let project_id = format!("podman-test-{stamp}");
        let (mut command, cleanup) = runtime
            .prepare_command_async(
                "printf '%s' \"$WORK_HOME\"; printf '\\n'; pwd; echo container-ok > out.txt",
                &workdir,
                &project_id,
            )
            .await
            .unwrap();
        assert!(cleanup.is_none());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = tokio::time::timeout(std::time::Duration::from_secs(120), command.output())
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let canonical = std::fs::canonicalize(&workdir).unwrap();
        assert!(
            stdout.contains(&canonical.to_string_lossy().to_string()),
            "{stdout}"
        );
        assert_eq!(
            std::fs::read_to_string(workdir.join("out.txt")).unwrap(),
            "container-ok\n"
        );

        let fields = runtime.environment_status_fields().unwrap().unwrap();
        assert_eq!(fields["backend"], "container", "{fields}");
        assert_eq!(fields["engine"], "podman");
        assert_eq!(fields["imageLoaded"], true);
        assert!(fields["activeProjects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == project_id.as_str()));

        runtime.teardown(&project_id).await.unwrap();
        let fields = runtime.environment_status_fields().unwrap().unwrap();
        assert!(fields.get("activeProjects").is_none(), "{fields}");
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[test]
    fn container_backend_degrades_to_os_sandbox_when_env_tar_missing() {
        if crate::container::detect_engine("podman").is_err() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let manager = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        manager
            .update_config(&json!({"runtime": {"sandbox": {
                "enabled": true,
                "mode": "workspace-write",
                "network": "deny",
                "backend": "podman",
                "profile": "cli",
                "tarPath": "/nonexistent/danmo-work-env.tar.gz"
            }}}))
            .unwrap();
        let runtime = SandboxRuntime::new(manager);
        let status = runtime.status_value().unwrap();
        assert_ne!(status["backend"], "podman", "{status}");
        assert_eq!(status["degraded"], true);
        let reason = status["degradedReason"].as_str().unwrap();
        assert!(reason.contains("env tar not found"), "{reason}");
        assert!(reason.contains("falling back to"), "{reason}");
        assert!(status["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "container-isolation"));
        let fields = runtime.environment_status_fields().unwrap().unwrap();
        assert_eq!(fields["backend"], "local", "{fields}");
        assert_eq!(fields["degraded"], true);
        assert!(fields["degradedReason"]
            .as_str()
            .unwrap()
            .contains("env tar not found"));
    }

    #[test]
    fn session_and_turn_domain_grants_update_proxy_and_egress() {
        let temp = tempfile::tempdir().unwrap();
        let manager = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        manager
            .update_config(&json!({"runtime": {"sandbox": {
                "enabled": true,
                "mode": "workspace-write",
                "network": "allowlist",
                "allowlistDomains": ["config.example.com"],
                "backend": "auto"
            }}}))
            .unwrap();
        let runtime = SandboxRuntime::new(manager);
        runtime.sync().unwrap();
        assert!(runtime.check_host("config.example.com").is_ok());
        assert!(runtime.check_host("once.example.com").is_err());
        assert!(runtime.check_host("127.0.0.1").is_err());

        runtime.grant_turn_domains("turn-1", &["Once.Example.com".into()]);
        assert!(runtime.check_host("once.example.com").is_ok());
        assert_eq!(
            runtime.sync().unwrap().proxy.unwrap().domains(),
            vec!["config.example.com", "once.example.com"]
        );
        runtime.clear_turn_domains("turn-1");
        assert!(runtime.check_host("once.example.com").is_err());

        runtime.grant_session_domains("session-1", &["sess.example.com".into()]);
        assert!(runtime.check_host("sess.example.com").is_ok());
        runtime.revoke_session_domains("session-1");
        assert!(runtime.check_host("sess.example.com").is_err());
    }

    fn selection_cfg(backend: &str, network: &str) -> SandboxConfig {
        SandboxConfig {
            enabled: true,
            mode: "workspace-write".into(),
            network: network.into(),
            backend: backend.into(),
            ..SandboxConfig::default()
        }
    }

    #[test]
    fn cross_platform_backend_selection() {
        let linux_all = OsProbeCaps {
            has_bwrap: true,
            has_landlock: true,
            ..Default::default()
        };
        let selected = select_os_backend_for(
            "linux",
            "auto",
            &selection_cfg("auto", "deny"),
            false,
            linux_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::Bwrap);
        assert_eq!(selected.name, "bwrap");
        assert!(!selected.degraded);
        assert_eq!(
            selected.capabilities,
            vec![
                "bwrap",
                "fs-isolation",
                "network-control",
                "seccomp-via-bwrap"
            ]
        );

        let selected = select_os_backend_for(
            "linux",
            "auto",
            &selection_cfg("auto", "allow"),
            false,
            linux_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::Landlock);
        assert_eq!(selected.name, "landlock");
        assert!(!selected.degraded);
        assert_eq!(selected.capabilities, vec!["landlock", "fs-isolation"]);

        let landlock_only = OsProbeCaps {
            has_landlock: true,
            ..Default::default()
        };
        let selected = select_os_backend_for(
            "linux",
            "auto",
            &selection_cfg("auto", "deny"),
            false,
            landlock_only,
        );
        assert_eq!(selected.backend, EffectiveBackend::Landlock);
        assert!(selected.degraded);
        assert_eq!(
            selected.reason,
            "network deny requested but bubblewrap unavailable; FS-only landlock"
        );

        let selected = select_os_backend_for(
            "linux",
            "landlock",
            &selection_cfg("landlock", "allowlist"),
            false,
            linux_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::Landlock);
        assert!(selected.degraded);
        assert_eq!(
            selected.reason,
            "landlock backend does not isolate network; install bubblewrap for --unshare-net"
        );

        let selected = select_os_backend_for(
            "linux",
            "landlock",
            &selection_cfg("landlock", "allowlist"),
            true,
            linux_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::Landlock);
        assert!(!selected.degraded);

        let selected = select_os_backend_for(
            "linux",
            "landlock",
            &selection_cfg("landlock", "allow"),
            false,
            OsProbeCaps::default(),
        );
        assert_eq!(selected.backend, EffectiveBackend::Host);
        assert_eq!(selected.reason, "landlock forced but unavailable");

        let selected = select_os_backend_for(
            "linux",
            "bwrap",
            &selection_cfg("bwrap", "deny"),
            false,
            linux_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::Bwrap);
        assert_eq!(
            selected.capabilities,
            vec!["bwrap", "fs-isolation", "network-control"]
        );

        let selected = select_os_backend_for(
            "linux",
            "win-token",
            &selection_cfg("win-token", "deny"),
            false,
            linux_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::Host);
        assert_eq!(
            selected.reason,
            "win-token backend is not available on linux"
        );

        let windows_all = OsProbeCaps {
            has_win_token: true,
            has_wsl: true,
            ..Default::default()
        };
        let selected = select_os_backend_for(
            "windows",
            "auto",
            &selection_cfg("auto", "deny"),
            false,
            windows_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::WinToken);
        assert_eq!(selected.name, "win-token");
        assert!(selected.degraded);
        assert_eq!(
            selected.reason,
            "win-token unelevated mode does not enforce kernel network deny; set runtime.sandbox.backend=wsl2 for stronger isolation"
        );
        assert_eq!(
            selected.capabilities,
            vec!["win-token", "privilege-restricted"]
        );

        let selected = select_os_backend_for(
            "windows",
            "auto",
            &selection_cfg("auto", "allow"),
            false,
            windows_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::WinToken);
        assert!(!selected.degraded);

        let selected = select_os_backend_for(
            "windows",
            "auto",
            &selection_cfg("auto", "allowlist"),
            true,
            windows_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::WinToken);
        assert!(!selected.degraded);

        let wsl_only = OsProbeCaps {
            has_wsl: true,
            ..Default::default()
        };
        let selected = select_os_backend_for(
            "windows",
            "auto",
            &selection_cfg("auto", "deny"),
            false,
            wsl_only,
        );
        assert_eq!(selected.backend, EffectiveBackend::Wsl2);
        assert!(selected.degraded);
        assert_eq!(
            selected.reason,
            "restricted token unavailable; falling back to WSL2"
        );

        let selected = select_os_backend_for(
            "windows",
            "win-token",
            &selection_cfg("win-token", "deny"),
            false,
            wsl_only,
        );
        assert_eq!(selected.backend, EffectiveBackend::Host);
        assert_eq!(
            selected.reason,
            "win-token forced but restricted token unavailable"
        );

        let selected = select_os_backend_for(
            "windows",
            "wsl2",
            &selection_cfg("wsl2", "deny"),
            false,
            windows_all,
        );
        assert_eq!(selected.backend, EffectiveBackend::Wsl2);
        assert!(!selected.degraded);
        assert_eq!(selected.capabilities, vec!["wsl2", "linux-userspace"]);

        let selected = select_os_backend_for(
            "windows",
            "wsl2",
            &selection_cfg("wsl2", "deny"),
            false,
            OsProbeCaps::default(),
        );
        assert_eq!(selected.backend, EffectiveBackend::Host);
        assert_eq!(selected.reason, "wsl2 forced but wsl.exe not found");
    }

    #[test]
    fn seatbelt_profile_grants_only_configured_writable_roots() {
        let workspace = WorkspaceContext {
            root: "/work/main".into(),
            accessible_directories: vec![
                agent_core::WorkspaceDirectory {
                    path: "/work/read".into(),
                    access: agent_core::WorkspaceAccess::ReadOnly,
                    ..Default::default()
                },
                agent_core::WorkspaceDirectory {
                    path: "/work/write".into(),
                    access: agent_core::WorkspaceAccess::ReadWrite,
                    ..Default::default()
                },
            ],
        };
        let cfg = SandboxConfig {
            mode: "workspace-write".into(),
            ..Default::default()
        };
        let profile = seatbelt_profile(&workspace, &cfg, true);
        assert!(profile.contains("(subpath \"/work/main\")"));
        assert!(profile.contains("(subpath \"/work/write\")"));
        assert!(!profile.contains("(allow file-write* (subpath \"/work/read\")"));

        let readonly = SandboxConfig {
            mode: "read-only".into(),
            ..cfg
        };
        let profile = seatbelt_profile(&workspace, &readonly, true);
        assert!(!profile.contains("(allow file-write* (subpath \"/work/main\")"));
        assert!(!profile.contains("(allow file-write* (subpath \"/work/write\")"));
    }

    #[test]
    fn sandbox_bind_roots_include_every_accessible_directory() {
        let temp = tempfile::tempdir().unwrap();
        let read = temp.path().join("read");
        let write = temp.path().join("write");
        std::fs::create_dir(&read).unwrap();
        std::fs::create_dir(&write).unwrap();
        let workspace = WorkspaceContext {
            root: temp.path().to_path_buf(),
            accessible_directories: vec![
                agent_core::WorkspaceDirectory {
                    path: read.clone(),
                    access: agent_core::WorkspaceAccess::ReadOnly,
                    ..Default::default()
                },
                agent_core::WorkspaceDirectory {
                    path: write.clone(),
                    access: agent_core::WorkspaceAccess::ReadWrite,
                    ..Default::default()
                },
            ],
        };
        let roots = sandbox_bind_roots(&workspace, temp.path());
        assert_eq!(roots.len(), 3);
        assert!(roots.contains(&(read.as_path(), false)));
        assert!(roots.contains(&(write.as_path(), true)));
    }

    #[tokio::test]
    async fn seatbelt_blocks_writes_outside_workspace_and_read_only_blocks_workspace() {
        if !cfg!(target_os = "macos") || find_cli("sandbox-exec").is_none() {
            return;
        }
        let stamp = agent_store_now_nanos();
        let temp_root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("seatbelt-test-{stamp}"));
        let workdir = temp_root.join("work");
        std::fs::create_dir_all(&workdir).unwrap();
        let cfg = SandboxConfig {
            enabled: true,
            mode: "workspace-write".into(),
            network: "deny".into(),
            allowlist_domains: vec![],
            backend: "auto".into(),
            profile: "cli".into(),
            ..SandboxConfig::default()
        };
        let (mut command, cleanup) =
            prepare_command(&cfg, "printf ok; echo hi > out.txt", &workdir).unwrap();
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = command.output().await.unwrap();
        if let Some(path) = cleanup {
            let _ = std::fs::remove_file(path);
        }
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ok");
        assert_eq!(
            std::fs::read_to_string(workdir.join("out.txt")).unwrap(),
            "hi\n"
        );

        let outside = std::env::current_dir()
            .unwrap()
            .join(format!("seatbelt-outside-{}.txt", agent_store_now_nanos()));
        let cmd = format!("echo bad > \"{}\"", outside.display());
        let (mut command, cleanup) = prepare_command(&cfg, &cmd, &workdir).unwrap();
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = command.output().await.unwrap();
        if let Some(path) = cleanup {
            let _ = std::fs::remove_file(path);
        }
        assert!(!output.status.success());
        assert!(!outside.exists());

        let mut readonly = cfg.clone();
        readonly.mode = "read-only".into();
        let (mut command, cleanup) =
            prepare_command(&readonly, "echo no > out.txt", &workdir).unwrap();
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = command.output().await.unwrap();
        if let Some(path) = cleanup {
            let _ = std::fs::remove_file(path);
        }
        assert!(!output.status.success());
        assert_eq!(
            std::fs::read_to_string(workdir.join("out.txt")).unwrap(),
            "hi\n"
        );
        let _ = std::fs::remove_dir_all(&temp_root);
    }
}
