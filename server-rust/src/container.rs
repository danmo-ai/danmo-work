use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_core::WorkspaceContext;
use serde_json::{json, Map, Value};
use tokio::process::Command;

use crate::sandbox::{find_cli, SandboxConfig};

pub const DEFAULT_IMAGE_CLI: &str = "localhost/danmo-work-env:bundled";
pub const DEFAULT_IMAGE_DESKTOP: &str = "localhost/danmo-work-env:desktop";
pub const CONTAINER_PREFIX: &str = "danmo-wp3-";
pub const CONTAINER_PREFIX_DESKTOP: &str = "danmo-wp3d-";
const GIT_CRED_DIR: &str = "/root/.danmo-git-cred";
const GIT_CRED_FILE: &str = "/root/.danmo-git-cred/.git-credentials";
const DESKTOP_DISPLAY: &str = ":1";
const DESKTOP_CDP_PORT: u16 = 9222;
const DESKTOP_NOVNC_PORT: u16 = 6080;
const DESKTOP_SHM_SIZE: &str = "1g";
const DESKTOP_READY_WAIT: Duration = Duration::from_secs(45);

#[derive(Debug, Default)]
struct AppleRuntimeState {
    sys_ready: bool,
    host_dns_ok: bool,
    host_dns_tried: bool,
}

#[derive(Clone, Debug)]
pub struct ContainerEngine {
    pub name: String,
    pub binary: PathBuf,
    apple: Arc<Mutex<AppleRuntimeState>>,
}

impl ContainerEngine {
    fn new(name: String, binary: PathBuf) -> Self {
        Self {
            name,
            binary,
            apple: Arc::new(Mutex::new(AppleRuntimeState::default())),
        }
    }
}

const APPLE_HOST_DNS_NAME: &str = "host.container.internal";
const APPLE_HOST_DNS_IP: &str = "203.0.113.113";

pub fn default_image(profile: &str) -> &'static str {
    if crate::env_tar::normalize_profile(profile) == "desktop" {
        DEFAULT_IMAGE_DESKTOP
    } else {
        DEFAULT_IMAGE_CLI
    }
}

pub fn detect_engine(requested: &str) -> Result<ContainerEngine, String> {
    match requested.trim().to_lowercase().as_str() {
        "podman" | "docker" => {
            let name = requested.trim().to_lowercase();
            find_cli(&name)
                .map(|binary| ContainerEngine::new(name.clone(), binary))
                .ok_or_else(|| format!("container: {name} not in PATH"))
        }
        "apple-container" | "apple" | "container" => {
            let binary = find_cli("container")
                .ok_or_else(|| "apple-container: `container` not in PATH".to_string())?;
            if !is_apple_container_cli(&binary) {
                return Err("apple-container: PATH `container` is not Apple container CLI".into());
            }
            Ok(ContainerEngine::new("apple-container".into(), binary))
        }
        other => Err(format!(
            "container: unknown engine \"{other}\" (auto|podman|docker|apple-container)"
        )),
    }
}

fn is_apple_container_cli(binary: &Path) -> bool {
    let output = std::process::Command::new(binary).arg("--help").output();
    let Ok(output) = output else {
        return false;
    };
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() && combined.trim().is_empty() {
        return false;
    }
    apple_help_is_container_cli(&combined)
}

fn apple_help_is_container_cli(help: &str) -> bool {
    let value = help.to_lowercase();
    value.contains("image load")
        || value.contains("system start")
        || value.contains("containerization")
        || (value.contains("create") && value.contains("exec") && value.contains("image"))
}

pub fn rewrite_proxy_for_apple(proxy_addr: &str) -> String {
    let mut value = proxy_addr.trim();
    if let Some(rest) = value.strip_prefix("http://") {
        value = rest;
    } else if let Some(rest) = value.strip_prefix("https://") {
        value = rest;
    }
    if value.is_empty() {
        return String::new();
    }
    let (host, port) = match value.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (value, None),
    };
    if host == "127.0.0.1" || host == "localhost" || host == "::1" {
        return match port {
            Some(port) => format!("http://{APPLE_HOST_DNS_NAME}:{port}"),
            None => format!("http://{APPLE_HOST_DNS_NAME}"),
        };
    }
    format!("http://{value}")
}

pub fn normalize_proxy_url(proxy_addr: &str, engine: &str) -> String {
    let value = proxy_addr.trim();
    if value.is_empty() {
        return String::new();
    }
    if engine == "apple-container" {
        return rewrite_proxy_for_apple(value);
    }
    if !value.starts_with("http://") && !value.starts_with("https://") {
        format!("http://{value}")
    } else {
        value.to_string()
    }
}

pub fn resolve_workspace_mount(config_mount: &str, work_dir_abs: &str) -> String {
    let normalized = config_mount.trim().to_lowercase();
    if matches!(normalized.as_str(), "" | "same" | "host")
        || normalized == concat!("$", "{workdir}")
    {
        work_dir_abs.to_string()
    } else {
        config_mount.trim().to_string()
    }
}

pub fn container_network_mode(network: &str, engine: &str) -> String {
    match network {
        "allow" => String::new(),
        "allowlist" => {
            if engine == "apple-container" {
                String::new()
            } else {
                "host".into()
            }
        }
        _ => "none".into(),
    }
}

pub fn sanitize_id(id: &str) -> String {
    let mut out = String::new();
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        return "default".into();
    }
    if out.len() > 80 {
        out.truncate(80);
    }
    out
}

pub fn proxy_env_lines(proxy_url: &str, for_container: bool) -> Vec<String> {
    if proxy_url.trim().is_empty() {
        return Vec::new();
    }
    let no_proxy = if for_container {
        "localhost,127.0.0.1,host.container.internal"
    } else {
        ""
    };
    [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
    ]
    .into_iter()
    .map(|key| {
        let value = if key.eq_ignore_ascii_case("no_proxy") {
            no_proxy
        } else {
            proxy_url.trim()
        };
        format!("{key}={value}")
    })
    .collect()
}

fn ensure_work_home_env(env: &mut Vec<String>) {
    let home = crate::product_config::default_work_home();
    let home = home.to_string_lossy().into_owned();
    if home.is_empty() {
        return;
    }
    env.retain(|entry| !entry.starts_with("WORK_HOME="));
    env.push(format!("WORK_HOME={home}"));
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopEndpoints {
    pub display: String,
    pub container: String,
    pub cdp_port: u16,
    pub cdp_url: String,
    pub novnc_port: u16,
    pub novnc_url: String,
}

#[derive(Clone, Debug)]
pub struct ContainerSelection {
    pub requested: String,
    pub engine: ContainerEngine,
    pub profile: String,
    pub image: String,
    pub tar_path: String,
    pub tar_missing: bool,
    pub image_ready: bool,
    pub daemon_down: bool,
    pub daemon_message: String,
    pub active_projects: Vec<String>,
    pub endpoints: Option<DesktopEndpoints>,
}

impl ContainerSelection {
    pub fn degraded(&self) -> bool {
        self.tar_missing || self.daemon_down
    }

    pub fn degraded_reason(&self) -> String {
        if self.daemon_down {
            self.daemon_message.clone()
        } else if self.tar_missing {
            if self.profile == "desktop" {
                "desktop env tar not found — download danmo-work-env-desktop-linux-*.tar.gz from GitHub Releases into ~/.danmo-work/env/ (or set WORK_ENV_DESKTOP_TAR / DQ_ENV_PROFILE=desktop make build-env-tar)".into()
            } else {
                "env tar not found — download danmo-work-env-linux-*.tar.gz from GitHub Releases into ~/.danmo-work/env/ (or set WORK_ENV_TAR / make build-env-tar)".into()
            }
        } else {
            String::new()
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ContainerResources {
    pub cpus: String,
    pub memory: String,
    pub pids: u64,
}

#[derive(Clone, Debug)]
pub struct Bind {
    pub host: String,
    pub container: String,
    pub read_only: bool,
}

#[derive(Clone, Debug)]
pub struct PortPublish {
    pub host_ip: String,
    pub host_port: u16,
    pub container_port: u16,
    pub proto: String,
}

impl PortPublish {
    fn format(&self) -> String {
        let host_ip = if self.host_ip.trim().is_empty() {
            "127.0.0.1"
        } else {
            self.host_ip.trim()
        };
        let proto = if self.proto.trim().is_empty() {
            "tcp"
        } else {
            self.proto.trim()
        };
        if self.host_port > 0 {
            format!(
                "{host_ip}:{}:{}/{proto}",
                self.host_port, self.container_port
            )
        } else {
            format!("{host_ip}::{}/{proto}", self.container_port)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CreateOptions {
    pub name: String,
    pub image: String,
    pub work_dir: String,
    pub work_dir_read_only: bool,
    pub mount: String,
    pub network: String,
    pub env: Vec<String>,
    pub binds: Vec<Bind>,
    pub resources: ContainerResources,
    pub ports: Vec<PortPublish>,
    pub cmd: Vec<String>,
    pub keep_image_cmd: bool,
    pub shm_size: String,
}

impl CreateOptions {
    pub fn args(&self) -> Vec<String> {
        self.args_for("docker")
    }

    pub fn args_for(&self, engine: &str) -> Vec<String> {
        if engine == "apple-container" {
            return self.apple_args();
        }
        let mut args = vec![
            "create".into(),
            "--name".into(),
            self.name.clone(),
            "--workdir".into(),
            self.mount.clone(),
            "-v".into(),
            format!(
                "{}:{}:{}",
                self.work_dir,
                self.mount,
                if self.work_dir_read_only { "ro" } else { "rw" }
            ),
        ];
        if !self.network.trim().is_empty() {
            args.push("--network".into());
            args.push(self.network.clone());
        }
        for bind in &self.binds {
            let mode = if bind.read_only { "ro" } else { "rw" };
            args.push("-v".into());
            args.push(format!("{}:{}:{mode}", bind.host, bind.container));
        }
        if !self.resources.cpus.trim().is_empty() {
            args.push("--cpus".into());
            args.push(self.resources.cpus.trim().to_string());
        }
        if !self.resources.memory.trim().is_empty() {
            args.push("--memory".into());
            args.push(self.resources.memory.trim().to_string());
        }
        if self.resources.pids > 0 {
            args.push("--pids-limit".into());
            args.push(self.resources.pids.to_string());
        }
        if !self.shm_size.trim().is_empty() {
            args.push("--shm-size".into());
            args.push(self.shm_size.trim().to_string());
        }
        for port in &self.ports {
            args.push("-p".into());
            args.push(port.format());
        }
        for env in &self.env {
            args.push("-e".into());
            args.push(env.clone());
        }
        args.push(self.image.clone());
        if !self.keep_image_cmd {
            if !self.cmd.is_empty() {
                args.extend(self.cmd.clone());
            } else {
                args.push("sleep".into());
                args.push("infinity".into());
            }
        }
        args
    }

    fn apple_args(&self) -> Vec<String> {
        let mut args = vec![
            "create".into(),
            "--name".into(),
            self.name.clone(),
            "--workdir".into(),
            self.mount.clone(),
            "-v".into(),
            if self.work_dir_read_only {
                format!("{}:{}:ro", self.work_dir, self.mount)
            } else {
                format!("{}:{}", self.work_dir, self.mount)
            },
        ];
        for bind in &self.binds {
            let mode = if bind.read_only { "ro" } else { "rw" };
            args.push("-v".into());
            args.push(format!("{}:{}:{mode}", bind.host, bind.container));
        }
        match self.network.trim() {
            "" | "default" | "host" => {}
            "none" => {
                args.push("--network".into());
                args.push("none".into());
            }
            other => {
                args.push("--network".into());
                args.push(other.to_string());
            }
        }
        if !self.resources.cpus.trim().is_empty() {
            args.push("--cpus".into());
            args.push(self.resources.cpus.trim().to_string());
        }
        if !self.resources.memory.trim().is_empty() {
            args.push("--memory".into());
            args.push(self.resources.memory.trim().to_string());
        }
        if !self.shm_size.trim().is_empty() {
            args.push("--shm-size".into());
            args.push(self.shm_size.trim().to_string());
        }
        for port in &self.ports {
            args.push("-p".into());
            args.push(port.format());
        }
        for env in &self.env {
            args.push("-e".into());
            args.push(env.clone());
        }
        args.push(self.image.clone());
        if !self.keep_image_cmd {
            if !self.cmd.is_empty() {
                args.extend(self.cmd.clone());
            } else {
                args.push("sleep".into());
                args.push("infinity".into());
            }
        }
        args
    }
}

struct ContainerState {
    engine_name: String,
    engine_binary: Option<PathBuf>,
    profile: String,
    image: String,
    tar_override: String,
    tar_path: String,
    tar_missing: bool,
    image_ready: bool,
    daemon_down: bool,
    daemon_msg: String,
    active: BTreeSet<String>,
    endpoints: BTreeMap<String, DesktopEndpoints>,
    configuration_fingerprints: BTreeMap<String, u64>,
    credential_dir: Option<String>,
}

impl Default for ContainerState {
    fn default() -> Self {
        Self {
            engine_name: String::new(),
            engine_binary: None,
            profile: String::new(),
            image: String::new(),
            tar_override: String::new(),
            tar_path: String::new(),
            tar_missing: true,
            image_ready: false,
            daemon_down: false,
            daemon_msg: String::new(),
            active: BTreeSet::new(),
            endpoints: BTreeMap::new(),
            configuration_fingerprints: BTreeMap::new(),
            credential_dir: None,
        }
    }
}

#[derive(Clone)]
pub struct ContainerManager {
    state: Arc<Mutex<ContainerState>>,
    operations: Arc<tokio::sync::Mutex<()>>,
}

impl Default for ContainerManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ContainerManager {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ContainerState::default())),
            operations: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn set_credential_dir(&self, dir: String) {
        if let Ok(mut state) = self.state.lock() {
            state.credential_dir = if dir.trim().is_empty() {
                None
            } else {
                Some(dir)
            };
        }
    }

    pub fn configure(&self, engine: &ContainerEngine, cfg: &SandboxConfig) -> ContainerSelection {
        let profile = crate::env_tar::normalize_profile(&cfg.profile);
        let image = if cfg.image.trim().is_empty() {
            default_image(&profile).to_string()
        } else {
            cfg.image.trim().to_string()
        };
        let tar_path = crate::env_tar::resolve_tar_path_profile(&cfg.tar_path, &profile);
        let mut state = self.state.lock().expect("container state lock");
        let engine_changed = !state.engine_name.is_empty() && state.engine_name != engine.name;
        let profile_changed = !state.profile.is_empty() && state.profile != profile;
        let image_changed = !state.image.is_empty() && state.image != image;
        if engine_changed || profile_changed || image_changed {
            state.image_ready = false;
            state.endpoints.clear();
        }
        state.engine_name = engine.name.clone();
        state.engine_binary = Some(engine.binary.clone());
        state.profile = profile.clone();
        state.image = image.clone();
        state.tar_override = cfg.tar_path.clone();
        let was_missing = state.tar_missing;
        let tar_missing = tar_path.is_empty();
        state.tar_path = tar_path.clone();
        state.tar_missing = tar_missing;
        if !tar_missing && was_missing {
            state.daemon_down = false;
            state.daemon_msg.clear();
            state.image_ready = false;
        }
        let endpoints = state.endpoints.values().next().cloned();
        ContainerSelection {
            requested: engine.name.clone(),
            engine: engine.clone(),
            profile,
            image,
            tar_path,
            tar_missing,
            image_ready: state.image_ready,
            daemon_down: state.daemon_down,
            daemon_message: state.daemon_msg.clone(),
            active_projects: state.active.iter().cloned().collect(),
            endpoints,
        }
    }

    pub fn notify_tar_installed(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.profile.is_empty() {
            return;
        }
        let tar_path =
            crate::env_tar::resolve_tar_path_profile(&state.tar_override, &state.profile);
        state.tar_path = tar_path.clone();
        state.tar_missing = tar_path.is_empty();
        if !state.tar_missing {
            state.daemon_down = false;
            state.daemon_msg.clear();
            state.image_ready = false;
        }
    }

    pub fn environment_fields(&self, selection: &ContainerSelection, cfg: &SandboxConfig) -> Value {
        let degraded = selection.degraded();
        let mut map = Map::new();
        map.insert(
            "backend".into(),
            json!(if degraded { "local" } else { "container" }),
        );
        map.insert("engine".into(), json!(selection.engine.name));
        map.insert("profile".into(), json!(selection.profile));
        map.insert("image".into(), json!(selection.image));
        map.insert("imageLoaded".into(), json!(selection.image_ready));
        if !selection.tar_path.is_empty() {
            map.insert("tarPath".into(), json!(selection.tar_path));
        }
        let workspace_mount = if cfg.workspace_mount.trim().is_empty() {
            "same-as-host"
        } else {
            cfg.workspace_mount.trim()
        };
        map.insert("workspaceMount".into(), json!(workspace_mount));
        let mut resources = Map::new();
        if !cfg.resources_cpus.trim().is_empty() {
            resources.insert("cpus".into(), json!(cfg.resources_cpus.trim()));
        }
        if !cfg.resources_memory.trim().is_empty() {
            resources.insert("memory".into(), json!(cfg.resources_memory.trim()));
        }
        if cfg.resources_pids > 0 {
            resources.insert("pids".into(), json!(cfg.resources_pids));
        }
        map.insert("resources".into(), Value::Object(resources));
        if !selection.active_projects.is_empty() {
            map.insert("activeProjects".into(), json!(selection.active_projects));
        }
        map.insert("degraded".into(), json!(degraded));
        if degraded {
            map.insert("degradedReason".into(), json!(selection.degraded_reason()));
        }
        if selection.profile == "desktop" {
            let width = if cfg.desktop_width > 0 {
                cfg.desktop_width
            } else {
                1024
            };
            let height = if cfg.desktop_height > 0 {
                cfg.desktop_height
            } else {
                768
            };
            map.insert("display".into(), json!(DESKTOP_DISPLAY));
            map.insert("desktopWidth".into(), json!(width));
            map.insert("desktopHeight".into(), json!(height));
            if let Some(endpoints) = &selection.endpoints {
                map.insert("display".into(), json!(endpoints.display));
                map.insert("cdpUrl".into(), json!(endpoints.cdp_url));
                map.insert("novncUrl".into(), json!(endpoints.novnc_url));
                map.insert("cdpPort".into(), json!(endpoints.cdp_port));
                map.insert("novncPort".into(), json!(endpoints.novnc_port));
            }
        }
        Value::Object(map)
    }

    pub async fn exec_command(
        &self,
        selection: &ContainerSelection,
        cfg: &SandboxConfig,
        command: &str,
        work_dir: &Path,
        project_id: &str,
        allowlist_proxy_url: Option<&str>,
    ) -> Result<(Command, Option<PathBuf>), String> {
        let workspace = WorkspaceContext {
            root: work_dir.to_path_buf(),
            accessible_directories: Vec::new(),
        };
        self.exec_command_with_workspace(
            selection,
            cfg,
            command,
            work_dir,
            &workspace,
            project_id,
            allowlist_proxy_url,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn exec_command_with_workspace(
        &self,
        selection: &ContainerSelection,
        cfg: &SandboxConfig,
        command: &str,
        work_dir: &Path,
        workspace: &WorkspaceContext,
        project_id: &str,
        allowlist_proxy_url: Option<&str>,
    ) -> Result<(Command, Option<PathBuf>), String> {
        let _guard = self.operations.lock().await;
        let setup = async {
            self.ensure_image(selection).await?;
            self.ensure_project_container(
                selection,
                cfg,
                work_dir,
                workspace,
                project_id,
                allowlist_proxy_url,
            )
            .await
        }
        .await;
        let (name, mount) = match setup {
            Ok(value) => {
                self.clear_daemon_down();
                value
            }
            Err(error) => {
                if is_fatal_engine_err(&error) {
                    self.mark_daemon_down(error.clone());
                }
                return Err(error);
            }
        };
        let mut env = Vec::new();
        if let Some(proxy_url) = allowlist_proxy_url {
            if cfg.network == "allowlist" {
                let proxy_url = normalize_proxy_url(proxy_url, &selection.engine.name);
                env.extend(proxy_env_lines(&proxy_url, true));
            }
        }
        ensure_work_home_env(&mut env);
        if selection.profile == "desktop" || cfg.profile == "desktop" {
            env.push(format!("DISPLAY={DESKTOP_DISPLAY}"));
        }
        let workdir_flag = if selection.engine.name == "apple-container" {
            "--workdir"
        } else {
            "-w"
        };
        let mut args: Vec<String> = vec!["exec".into(), workdir_flag.into(), mount];
        for entry in env {
            args.push("-e".into());
            args.push(entry);
        }
        args.push(name);
        args.push("sh".into());
        args.push("-c".into());
        args.push(command.to_string());
        let mut process = Command::new(&selection.engine.binary);
        process.args(args);
        Ok((process, None))
    }

    fn clear_daemon_down(&self) {
        if let Ok(mut state) = self.state.lock() {
            if state.daemon_down {
                state.daemon_down = false;
                state.daemon_msg.clear();
            }
        }
    }

    fn mark_daemon_down(&self, message: String) {
        if let Ok(mut state) = self.state.lock() {
            state.daemon_down = true;
            state.daemon_msg = message;
        }
    }

    fn image_ready(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.image_ready)
            .unwrap_or(false)
    }

    fn set_image_ready(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.image_ready = true;
        }
    }

    async fn ensure_image(&self, selection: &ContainerSelection) -> Result<(), String> {
        if self.image_ready() {
            return Ok(());
        }
        if !selection.engine.image_exists(&selection.image).await {
            if selection.tar_path.is_empty() {
                return Err(format!(
                    "execution: image \"{}\" missing and no tar to load",
                    selection.image
                ));
            }
            selection
                .engine
                .load_tar(&selection.tar_path)
                .await
                .map_err(|error| format!("execution: load tar: {error}"))?;
            selection.engine.ensure_tag(&selection.image).await?;
        }
        self.set_image_ready();
        Ok(())
    }

    async fn ensure_project_container(
        &self,
        selection: &ContainerSelection,
        cfg: &SandboxConfig,
        work_dir: &Path,
        workspace: &WorkspaceContext,
        project_id: &str,
        allowlist_proxy_url: Option<&str>,
    ) -> Result<(String, String), String> {
        let project_id = {
            let trimmed = project_id.trim();
            if trimmed.is_empty() {
                "default"
            } else {
                trimmed
            }
        };
        let profile = if selection.profile.is_empty() {
            "cli".to_string()
        } else {
            selection.profile.clone()
        };
        let prefix = if profile == "desktop" {
            CONTAINER_PREFIX_DESKTOP
        } else {
            CONTAINER_PREFIX
        };
        let name = format!("{prefix}{}", sanitize_id(project_id));
        let work_dir_abs = if work_dir.is_absolute() {
            work_dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|error| error.to_string())?
                .join(work_dir)
        };
        if !work_dir_abs.is_dir() {
            return Err(format!(
                "execution: workdir \"{}\" not a directory",
                work_dir_abs.display()
            ));
        }
        let root_abs = absolute_directory(&workspace.root)?;
        let mount =
            resolve_workspace_mount(&cfg.workspace_mount, root_abs.to_string_lossy().as_ref());
        let exec_workdir = if let Ok(relative) = work_dir_abs.strip_prefix(&root_abs) {
            if relative.as_os_str().is_empty() {
                mount.clone()
            } else {
                Path::new(&mount)
                    .join(relative)
                    .to_string_lossy()
                    .into_owned()
            }
        } else {
            work_dir_abs.to_string_lossy().into_owned()
        };
        let workspace_binds = accessible_binds(workspace)?;
        let fingerprint =
            configuration_fingerprint(&root_abs, &mount, cfg.mode == "read-only", &workspace_binds);
        let network = container_network_mode(&cfg.network, &selection.engine.name);

        let state = selection.engine.inspect_state(&name).await;
        if !state.is_empty() && !self.configuration_matches(&name, fingerprint) {
            let _ = selection.engine.stop(&name).await;
            selection.engine.rm(&name).await?;
            self.clear_configuration(&name);
        } else {
            match state.as_str() {
                "running" => {
                    self.mark_active(project_id, &name, &profile);
                    self.refresh_endpoints(selection, project_id, &name, &profile)
                        .await;
                    return Ok((name, exec_workdir));
                }
                "created" | "exited" | "paused" => {
                    if selection.engine.start(&name).await.is_ok() {
                        self.mark_active(project_id, &name, &profile);
                        self.refresh_endpoints(selection, project_id, &name, &profile)
                            .await;
                        if profile == "desktop" {
                            let _ = self.wait_desktop_ready(selection, &name, &mount).await;
                        }
                        return Ok((name, exec_workdir));
                    }
                    let _ = selection.engine.rm(&name).await;
                }
                _ => {}
            }
        }

        let mut env = Vec::new();
        if let Some(proxy_url) = allowlist_proxy_url {
            if cfg.network == "allowlist" {
                let proxy_url = normalize_proxy_url(proxy_url, &selection.engine.name);
                env.extend(proxy_env_lines(&proxy_url, true));
            }
        }
        ensure_work_home_env(&mut env);
        if profile == "desktop" {
            let width = if cfg.desktop_width > 0 {
                cfg.desktop_width
            } else {
                1024
            };
            let height = if cfg.desktop_height > 0 {
                cfg.desktop_height
            } else {
                768
            };
            env.push(format!("DISPLAY={DESKTOP_DISPLAY}"));
            env.push(format!("DISPLAY_WIDTH={width}"));
            env.push(format!("DISPLAY_HEIGHT={height}"));
        }
        let mut binds = workspace_binds;
        let home = crate::product_config::default_work_home()
            .to_string_lossy()
            .into_owned();
        if !home.is_empty() && Path::new(&home) != root_abs {
            binds.push(Bind {
                host: home.clone(),
                container: home,
                read_only: true,
            });
        }
        let credential_dir = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.credential_dir.clone());
        if let Some(dir) = credential_dir {
            if !dir.trim().is_empty() {
                binds.push(Bind {
                    host: dir,
                    container: GIT_CRED_DIR.into(),
                    read_only: true,
                });
                env.push("GIT_CONFIG_COUNT=2".into());
                env.push("GIT_CONFIG_KEY_0=credential.helper".into());
                env.push(format!("GIT_CONFIG_VALUE_0=store --file={GIT_CRED_FILE}"));
            }
        }
        let resources = ContainerResources {
            cpus: cfg.resources_cpus.clone(),
            memory: cfg.resources_memory.clone(),
            pids: cfg.resources_pids,
        };
        let mut create = CreateOptions {
            name: name.clone(),
            image: selection.image.clone(),
            work_dir: root_abs.to_string_lossy().into_owned(),
            work_dir_read_only: cfg.mode == "read-only",
            mount: mount.clone(),
            network,
            env,
            binds,
            resources,
            ..Default::default()
        };
        if profile == "desktop" {
            create.shm_size = DESKTOP_SHM_SIZE.into();
            create.ports = vec![
                PortPublish {
                    host_ip: "127.0.0.1".into(),
                    host_port: DESKTOP_CDP_PORT,
                    container_port: DESKTOP_CDP_PORT,
                    proto: "tcp".into(),
                },
                PortPublish {
                    host_ip: "127.0.0.1".into(),
                    host_port: DESKTOP_NOVNC_PORT,
                    container_port: DESKTOP_NOVNC_PORT,
                    proto: "tcp".into(),
                },
            ];
            create.keep_image_cmd = true;
        }
        selection.engine.create_detached(&create).await?;
        selection.engine.start(&name).await?;
        self.mark_active(project_id, &name, &profile);
        self.set_configuration_fingerprint(&name, fingerprint);
        self.refresh_endpoints(selection, project_id, &name, &profile)
            .await;
        if profile == "desktop" {
            let _ = self.wait_desktop_ready(selection, &name, &mount).await;
        }
        Ok((name, exec_workdir))
    }

    fn configuration_matches(&self, name: &str, fingerprint: u64) -> bool {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.configuration_fingerprints.get(name).copied())
            == Some(fingerprint)
    }

    fn set_configuration_fingerprint(&self, name: &str, fingerprint: u64) {
        if let Ok(mut state) = self.state.lock() {
            state
                .configuration_fingerprints
                .insert(name.into(), fingerprint);
        }
    }

    fn clear_configuration(&self, name: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.configuration_fingerprints.remove(name);
        }
    }

    fn mark_active(&self, project_id: &str, name: &str, profile: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.active.insert(project_id.to_string());
            if profile == "desktop" {
                state.endpoints.insert(
                    project_id.to_string(),
                    DesktopEndpoints {
                        display: DESKTOP_DISPLAY.into(),
                        container: name.into(),
                        cdp_port: DESKTOP_CDP_PORT,
                        cdp_url: format!("http://127.0.0.1:{DESKTOP_CDP_PORT}"),
                        novnc_port: DESKTOP_NOVNC_PORT,
                        novnc_url: format!("http://127.0.0.1:{DESKTOP_NOVNC_PORT}/vnc.html"),
                    },
                );
            }
        }
    }

    async fn refresh_endpoints(
        &self,
        selection: &ContainerSelection,
        project_id: &str,
        name: &str,
        profile: &str,
    ) {
        if profile != "desktop" {
            return;
        }
        let mut endpoints = DesktopEndpoints {
            display: DESKTOP_DISPLAY.into(),
            container: name.into(),
            cdp_port: DESKTOP_CDP_PORT,
            cdp_url: format!("http://127.0.0.1:{DESKTOP_CDP_PORT}"),
            novnc_port: DESKTOP_NOVNC_PORT,
            novnc_url: format!("http://127.0.0.1:{DESKTOP_NOVNC_PORT}/vnc.html"),
        };
        if let Ok(ports) = selection.engine.inspect_published_ports(name).await {
            if let Some(port) = ports
                .get(&DESKTOP_CDP_PORT)
                .copied()
                .filter(|port| *port > 0)
            {
                endpoints.cdp_port = port;
                endpoints.cdp_url = format!("http://127.0.0.1:{port}");
            }
            if let Some(port) = ports
                .get(&DESKTOP_NOVNC_PORT)
                .copied()
                .filter(|port| *port > 0)
            {
                endpoints.novnc_port = port;
                endpoints.novnc_url = format!("http://127.0.0.1:{port}/vnc.html");
            }
        }
        if let Ok(mut state) = self.state.lock() {
            state.endpoints.insert(project_id.to_string(), endpoints);
        }
    }

    async fn wait_desktop_ready(
        &self,
        selection: &ContainerSelection,
        name: &str,
        mount: &str,
    ) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + DESKTOP_READY_WAIT;
        let mut display_ok = false;
        while tokio::time::Instant::now() < deadline {
            if !display_ok {
                let env = vec![format!("DISPLAY={DESKTOP_DISPLAY}")];
                if let Ok(out) = selection
                    .engine
                    .exec_capture(name, mount, "xdpyinfo >/dev/null 2>&1 && echo OK", &env)
                    .await
                {
                    if out.contains("OK") {
                        display_ok = true;
                    }
                }
            }
            if display_ok {
                let env = vec![format!("DISPLAY={DESKTOP_DISPLAY}")];
                let cmd = format!(
                    "curl -fsS --max-time 1 http://127.0.0.1:{DESKTOP_CDP_PORT}/json/version >/dev/null && echo CDP_OK"
                );
                if let Ok(out) = selection.engine.exec_capture(name, mount, &cmd, &env).await {
                    if out.contains("CDP_OK") {
                        return Ok(());
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if !display_ok {
            return Err(format!(
                "desktop: display {DESKTOP_DISPLAY} not ready within {}s",
                DESKTOP_READY_WAIT.as_secs()
            ));
        }
        Err(format!(
            "desktop: Chromium CDP :{DESKTOP_CDP_PORT} not ready within {}s",
            DESKTOP_READY_WAIT.as_secs()
        ))
    }

    pub async fn teardown(&self, project_id: &str) -> Result<(), String> {
        let id = {
            let trimmed = project_id.trim();
            if trimmed.is_empty() {
                "default"
            } else {
                trimmed
            }
        };
        let (engine_name, binary) = match self.state.lock() {
            Ok(state) => (state.engine_name.clone(), state.engine_binary.clone()),
            Err(_) => (String::new(), None),
        };
        let Some(binary) = binary else {
            return Ok(());
        };
        let engine = ContainerEngine::new(engine_name, binary);
        let sanitized = sanitize_id(id);
        for prefix in [CONTAINER_PREFIX, CONTAINER_PREFIX_DESKTOP] {
            let name = format!("{prefix}{sanitized}");
            let _ = engine.stop(&name).await;
            let _ = engine.rm(&name).await;
        }
        if let Ok(mut state) = self.state.lock() {
            state.active.remove(id);
            state.endpoints.remove(id);
        }
        Ok(())
    }
}

fn absolute_directory(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(path)
    };
    if !absolute.is_dir() {
        return Err(format!(
            "execution: workspace \"{}\" not a directory",
            absolute.display()
        ));
    }
    Ok(absolute)
}

fn accessible_binds(workspace: &WorkspaceContext) -> Result<Vec<Bind>, String> {
    let mut binds = Vec::new();
    for directory in &workspace.accessible_directories {
        let path = absolute_directory(&directory.path)?;
        let path = path.to_string_lossy().into_owned();
        binds.push(Bind {
            host: path.clone(),
            container: path,
            read_only: !directory.access.is_writable(),
        });
    }
    binds.sort_by(|left, right| left.container.cmp(&right.container));
    Ok(binds)
}

fn configuration_fingerprint(root: &Path, mount: &str, read_only: bool, binds: &[Bind]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hasher);
    mount.hash(&mut hasher);
    read_only.hash(&mut hasher);
    for bind in binds {
        bind.host.hash(&mut hasher);
        bind.container.hash(&mut hasher);
        bind.read_only.hash(&mut hasher);
    }
    hasher.finish()
}

fn is_fatal_engine_err(error: &str) -> bool {
    let lower = error.to_lowercase();
    lower.contains("cannot connect") || lower.contains("permission denied")
}

impl ContainerEngine {
    async fn run(&self, args: &[String]) -> Result<String, String> {
        let output = Command::new(&self.binary)
            .args(args)
            .output()
            .await
            .map_err(|error| format!("{} {}: {error}", self.binary.display(), args.join(" ")))?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !output.status.success() {
            let message = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("exit status {:?}", output.status.code())
            };
            return Err(format!(
                "{} {}: {message}",
                self.binary.display(),
                args.join(" ")
            ));
        }
        Ok(stdout)
    }

    async fn ensure_system(&self) -> Result<(), String> {
        if self.name != "apple-container" {
            return Ok(());
        }
        if self
            .apple
            .lock()
            .map(|state| state.sys_ready)
            .unwrap_or(false)
        {
            return Ok(());
        }
        if let Ok(out) = self.run(&["system".into(), "status".into()]).await {
            let low = out.to_lowercase();
            if low.contains("running") || low.contains("ok") || low.contains("apiserver") {
                if let Ok(mut state) = self.apple.lock() {
                    state.sys_ready = true;
                }
                return Ok(());
            }
        }
        let start_args = vec![
            "system".to_string(),
            "start".to_string(),
            "--enable-kernel-install".to_string(),
        ];
        let started = match tokio::time::timeout(Duration::from_secs(120), self.run(&start_args))
            .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => {
                let fallback = vec!["system".to_string(), "start".to_string()];
                match tokio::time::timeout(Duration::from_secs(120), self.run(&fallback)).await {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(_)) => Err(format!("apple-container: system start failed: {error}")),
                    Err(_) => Err("apple-container: system start failed: timeout".into()),
                }
            }
            Err(_) => Err("apple-container: system start failed: timeout".into()),
        };
        if started.is_ok() {
            if let Ok(mut state) = self.apple.lock() {
                state.sys_ready = true;
            }
        }
        started
    }

    async fn ensure_host_dns(&self) {
        if self.name != "apple-container" {
            return;
        }
        {
            if let Ok(mut state) = self.apple.lock() {
                if state.host_dns_tried {
                    return;
                }
                state.host_dns_tried = true;
            }
        }
        let _ = self.ensure_system().await;
        if let Ok(out) = self
            .run(&["system".into(), "dns".into(), "list".into()])
            .await
        {
            if out.contains(APPLE_HOST_DNS_NAME) {
                if let Ok(mut state) = self.apple.lock() {
                    state.host_dns_ok = true;
                }
                return;
            }
        }
        let create = vec![
            "system".to_string(),
            "dns".to_string(),
            "create".to_string(),
            APPLE_HOST_DNS_NAME.to_string(),
            "--localhost".to_string(),
            APPLE_HOST_DNS_IP.to_string(),
        ];
        if self.run(&create).await.is_err() {
            let _ = Command::new("sudo")
                .arg("-n")
                .arg(&self.binary)
                .args(&create)
                .output()
                .await;
        }
        if let Ok(out) = self
            .run(&["system".into(), "dns".into(), "list".into()])
            .await
        {
            if out.contains(APPLE_HOST_DNS_NAME) {
                if let Ok(mut state) = self.apple.lock() {
                    state.host_dns_ok = true;
                }
            }
        }
    }

    pub(crate) async fn image_exists(&self, image: &str) -> bool {
        if self.name == "apple-container" {
            if self.ensure_system().await.is_err() {
                return false;
            }
            if self
                .run(&["image".into(), "inspect".into(), image.to_string()])
                .await
                .is_ok()
            {
                return true;
            }
            let alt = image.strip_prefix("localhost/");
            if let Some(alt) = alt {
                if alt != image
                    && self
                        .run(&["image".into(), "inspect".into(), alt.to_string()])
                        .await
                        .is_ok()
                {
                    return true;
                }
            }
            if let Ok(out) = self
                .run(&[
                    "image".into(),
                    "list".into(),
                    "--format".into(),
                    "json".into(),
                ])
                .await
            {
                return out.contains(image) || alt.is_some_and(|alt| out.contains(alt));
            }
            if let Ok(out) = self.run(&["image".into(), "list".into()]).await {
                return out.contains(image) || alt.is_some_and(|alt| out.contains(alt));
            }
            return false;
        }
        self.run(&["image".into(), "inspect".into(), image.to_string()])
            .await
            .is_ok()
    }

    async fn load_tar(&self, tar_path: &str) -> Result<(), String> {
        let lower = tar_path.to_lowercase();
        let mut temp_path: Option<PathBuf> = None;
        let load_path = if lower.ends_with(".gz") {
            let source = PathBuf::from(tar_path);
            let temp_dir = std::env::temp_dir();
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            let dest = temp_dir.join(format!("danmo-work-env-{stamp}.tar"));
            let src = source.clone();
            let dst = dest.clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let input = std::fs::File::open(&src)
                    .map_err(|error| format!("container: open env tar: {error}"))?;
                let mut decoder = flate2::read::GzDecoder::new(input);
                let mut output = std::fs::File::create(&dst).map_err(|error| error.to_string())?;
                std::io::copy(&mut decoder, &mut output)
                    .map_err(|error| format!("container: gunzip env tar: {error}"))?;
                Ok(())
            })
            .await
            .map_err(|error| error.to_string())??;
            temp_path = Some(dest.clone());
            dest
        } else {
            PathBuf::from(tar_path)
        };
        let load_path_string = load_path.to_string_lossy().into_owned();
        let result = if self.name == "apple-container" {
            if let Err(error) = self.ensure_system().await {
                if let Some(temp) = temp_path {
                    let _ = std::fs::remove_file(temp);
                }
                return Err(error);
            }
            self.run(&[
                "image".into(),
                "load".into(),
                "--input".into(),
                load_path_string,
            ])
            .await
            .map(|_| ())
        } else {
            self.run(&["load".into(), "-i".into(), load_path_string])
                .await
                .map(|_| ())
        };
        if let Some(temp) = temp_path {
            let _ = std::fs::remove_file(temp);
        }
        result
    }

    async fn ensure_tag(&self, image: &str) -> Result<(), String> {
        if self.image_exists(image).await {
            return Ok(());
        }
        if self.name == "apple-container" {
            if let Ok(out) = self
                .run(&[
                    "image".into(),
                    "list".into(),
                    "--format".into(),
                    "json".into(),
                ])
                .await
            {
                if let Ok(entries) = serde_json::from_str::<Vec<Value>>(&out) {
                    for entry in entries {
                        let Some(reference) =
                            first_string(&entry, &["reference", "name", "id", "ID"])
                        else {
                            continue;
                        };
                        if reference.contains("danmo-work-env") || reference.starts_with("sha256:")
                        {
                            let args = vec![
                                "image".to_string(),
                                "tag".to_string(),
                                reference,
                                image.to_string(),
                            ];
                            if self.run(&args).await.is_ok() && self.image_exists(image).await {
                                return Ok(());
                            }
                        }
                    }
                }
            } else if let Ok(out) = self
                .run(&["image".into(), "list".into(), "--quiet".into()])
                .await
            {
                for id in out.split_whitespace() {
                    if id.is_empty() {
                        continue;
                    }
                    let args = vec![
                        "image".to_string(),
                        "tag".to_string(),
                        id.to_string(),
                        image.to_string(),
                    ];
                    if self.run(&args).await.is_ok() && self.image_exists(image).await {
                        return Ok(());
                    }
                }
            }
            return Err(format!(
                "apple-container: image \"{image}\" not present after load"
            ));
        }
        if let Ok(out) = self
            .run(&[
                "image".into(),
                "list".into(),
                "--format".into(),
                "{{.Repository}}:{{.Tag}}".into(),
            ])
            .await
        {
            for reference in out.split_whitespace() {
                let reference = reference.trim_matches(['\'', '"']);
                if reference.is_empty() || reference == "<none>:<none>" {
                    continue;
                }
                if image.contains(":desktop") && !reference.contains("desktop") {
                    continue;
                }
                if !image.contains(":desktop") && reference.contains("desktop") {
                    continue;
                }
                if !reference.contains("danmo-work-env") {
                    continue;
                }
                if self
                    .run(&["tag".into(), reference.to_string(), image.to_string()])
                    .await
                    .is_ok()
                    && self.image_exists(image).await
                {
                    return Ok(());
                }
            }
        }
        if let Ok(out) = self
            .run(&["image".into(), "list".into(), "--quiet".into()])
            .await
        {
            for id in out.split_whitespace() {
                if self
                    .run(&["tag".into(), id.to_string(), image.to_string()])
                    .await
                    .is_ok()
                    && self.image_exists(image).await
                {
                    return Ok(());
                }
            }
        }
        Err(format!(
            "container: image \"{image}\" not present after load (build/save with that tag)"
        ))
    }

    async fn inspect_state(&self, name: &str) -> String {
        if self.name == "apple-container" {
            if self.ensure_system().await.is_err() {
                return String::new();
            }
            if let Ok(out) = self.run(&["inspect".into(), name.to_string()]).await {
                return parse_apple_status(&out);
            }
            if let Ok(out) = self
                .run(&[
                    "list".into(),
                    "--all".into(),
                    "--format".into(),
                    "json".into(),
                ])
                .await
            {
                if let Ok(entries) = serde_json::from_str::<Vec<Value>>(&out) {
                    for entry in entries {
                        let id =
                            first_string(&entry, &["id", "ID", "name", "Name"]).unwrap_or_default();
                        if id != name && !id.contains(name) {
                            continue;
                        }
                        let status = first_string(&entry, &["status", "Status", "state", "State"])
                            .unwrap_or_default();
                        return normalize_apple_state(&status);
                    }
                }
            }
            return String::new();
        }
        self.run(&[
            "inspect".into(),
            "-f".into(),
            "{{.State.Status}}".into(),
            name.to_string(),
        ])
        .await
        .map(|out| out.trim().to_string())
        .unwrap_or_default()
    }

    async fn create_detached(&self, opts: &CreateOptions) -> Result<(), String> {
        if self.name == "apple-container" {
            self.ensure_system().await?;
            let network = opts.network.trim();
            if network.is_empty() || network == "default" || network == "host" {
                self.ensure_host_dns().await;
            }
        }
        self.run(&opts.args_for(&self.name)).await.map(|_| ())
    }

    async fn start(&self, name: &str) -> Result<(), String> {
        if self.name == "apple-container" {
            self.ensure_system().await?;
        }
        self.run(&["start".into(), name.to_string()])
            .await
            .map(|_| ())
    }

    async fn stop(&self, name: &str) -> Result<(), String> {
        let args: Vec<String> = if self.name == "apple-container" {
            vec!["stop".into(), name.to_string()]
        } else {
            vec!["stop".into(), "-t".into(), "5".into(), name.to_string()]
        };
        match tokio::time::timeout(Duration::from_secs(20), self.run(&args)).await {
            Ok(result) => result.map(|_| ()),
            Err(_) => Err(format!(
                "{} {}: timed out",
                self.binary.display(),
                args.join(" ")
            )),
        }
    }

    async fn rm(&self, name: &str) -> Result<(), String> {
        if self.name == "apple-container" {
            let first = vec!["delete".to_string(), "-f".to_string(), name.to_string()];
            if self.run(&first).await.is_ok() {
                return Ok(());
            }
            let second = vec!["rm".to_string(), "-f".to_string(), name.to_string()];
            if self.run(&second).await.is_ok() {
                return Ok(());
            }
            let third = vec!["delete".to_string(), name.to_string()];
            return self.run(&third).await.map(|_| ());
        }
        self.run(&["rm".into(), "-f".into(), name.to_string()])
            .await
            .map(|_| ())
    }

    async fn inspect_published_ports(&self, name: &str) -> Result<BTreeMap<u16, u16>, String> {
        if self.name == "apple-container" && self.ensure_system().await.is_err() {
            return Ok(BTreeMap::new());
        }
        let out = match self
            .run(&[
                "inspect".into(),
                "-f".into(),
                "{{json .NetworkSettings.Ports}}".into(),
                name.to_string(),
            ])
            .await
        {
            Ok(out) => out,
            Err(_) if self.name == "apple-container" => return Ok(BTreeMap::new()),
            Err(error) => return Err(error),
        };
        let value: Value = serde_json::from_str(out.trim()).map_err(|error| error.to_string())?;
        let mut ports = BTreeMap::new();
        if let Some(object) = value.as_object() {
            for (key, bindings) in object {
                let container_port = key
                    .split('/')
                    .next()
                    .and_then(|port| port.parse::<u16>().ok());
                let Some(container_port) = container_port else {
                    continue;
                };
                let Some(binding) = bindings.as_array().and_then(|items| items.first()) else {
                    continue;
                };
                if let Some(host_port) = binding
                    .get("HostPort")
                    .and_then(Value::as_str)
                    .and_then(|port| port.parse::<u16>().ok())
                {
                    ports.insert(container_port, host_port);
                }
            }
        }
        Ok(ports)
    }

    async fn exec_capture(
        &self,
        name: &str,
        workdir: &str,
        command: &str,
        env: &[String],
    ) -> Result<String, String> {
        let workdir_flag = if self.name == "apple-container" {
            "--workdir"
        } else {
            "-w"
        };
        let mut args: Vec<String> = vec!["exec".into(), workdir_flag.into(), workdir.into()];
        for entry in env {
            args.push("-e".into());
            args.push(entry.clone());
        }
        args.extend([
            name.to_string(),
            "sh".into(),
            "-c".into(),
            command.to_string(),
        ]);
        let output = Command::new(&self.binary)
            .args(&args)
            .output()
            .await
            .map_err(|error| error.to_string())?;
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() {
            return Err(combined);
        }
        Ok(combined)
    }
}

fn first_string(value: &Value, keys: &[&str]) -> Option<String> {
    let object = value.as_object()?;
    for key in keys {
        if let Some(text) = object.get(*key).and_then(Value::as_str) {
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn dig_apple_status(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    for key in ["status", "Status", "state", "State"] {
        match object.get(key) {
            Some(Value::String(text)) if !text.is_empty() => return Some(text.clone()),
            Some(Value::Object(inner)) => {
                if let Some(text) = first_string(
                    &Value::Object(inner.clone()),
                    &["status", "state", "Status"],
                ) {
                    return Some(text);
                }
            }
            _ => {}
        }
    }
    for key in ["status", "State"] {
        if let Some(Value::Object(inner)) = object.get(key) {
            if let Some(text) = first_string(
                &Value::Object(inner.clone()),
                &["status", "state", "Status"],
            ) {
                return Some(text);
            }
        }
    }
    None
}

fn normalize_apple_state(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "running" | "run" => "running".into(),
        "exited" | "stopped" | "stop" => "exited".into(),
        "created" | "create" => "created".into(),
        "paused" => "paused".into(),
        other => other.to_string(),
    }
}

fn parse_apple_status(raw: &str) -> String {
    let low = raw.to_lowercase();
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        match &value {
            Value::Object(_) => {
                if let Some(status) = dig_apple_status(&value) {
                    return normalize_apple_state(&status);
                }
            }
            Value::Array(items) => {
                if let Some(Value::Object(_)) = items.first() {
                    if let Some(status) = dig_apple_status(&items[0]) {
                        return normalize_apple_state(&status);
                    }
                }
            }
            _ => {}
        }
    }
    if low.contains("running") {
        "running".into()
    } else if low.contains("exited") || low.contains("stopped") {
        "exited".into()
    } else if low.contains("created") || !raw.trim().is_empty() {
        "created".into()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_match_container_behavior() {
        assert_eq!(default_image(""), DEFAULT_IMAGE_CLI);
        assert_eq!(default_image("cli"), DEFAULT_IMAGE_CLI);
        assert_eq!(default_image("desktop"), DEFAULT_IMAGE_DESKTOP);
        assert_eq!(resolve_workspace_mount("", "/tmp/work"), "/tmp/work");
        assert_eq!(resolve_workspace_mount("Same", "/tmp/work"), "/tmp/work");
        let workdir_placeholder = concat!("$", "{WORKDIR}");
        assert_eq!(
            resolve_workspace_mount(workdir_placeholder, "/tmp/work"),
            "/tmp/work"
        );
        assert_eq!(
            resolve_workspace_mount("/workspace", "/tmp/work"),
            "/workspace"
        );
        assert_eq!(sanitize_id("proj 1/a"), "proj-1-a");
        assert_eq!(sanitize_id(""), "default");
        assert_eq!(container_network_mode("deny", "podman"), "none");
        assert_eq!(container_network_mode("allow", "podman"), "");
        assert_eq!(container_network_mode("allowlist", "podman"), "host");
        assert_eq!(container_network_mode("allowlist", "apple-container"), "");
        let lines = proxy_env_lines("http://127.0.0.1:9999", true);
        assert!(lines.contains(&"HTTP_PROXY=http://127.0.0.1:9999".to_string()));
        assert!(lines.contains(&"NO_PROXY=localhost,127.0.0.1,host.container.internal".to_string()));
    }

    #[test]
    fn workspace_mounts_and_fingerprint_cover_access_permissions() {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("main");
        let read = temp.path().join("read");
        let write = temp.path().join("write");
        for path in [&main, &read, &write] {
            std::fs::create_dir(path).unwrap();
        }
        let workspace = WorkspaceContext {
            root: main.clone(),
            accessible_directories: vec![
                agent_core::WorkspaceDirectory {
                    alias: "write".into(),
                    path: write,
                    access: agent_core::WorkspaceAccess::ReadWrite,
                    ..Default::default()
                },
                agent_core::WorkspaceDirectory {
                    alias: "read".into(),
                    path: read.clone(),
                    access: agent_core::WorkspaceAccess::ReadOnly,
                    ..Default::default()
                },
            ],
        };
        let binds = accessible_binds(&workspace).unwrap();
        assert_eq!(binds.len(), 2);
        assert_eq!(binds[0].container, read.to_string_lossy());
        assert!(binds[0].read_only);
        assert!(!binds[1].read_only);

        let options = CreateOptions {
            work_dir: main.to_string_lossy().into_owned(),
            mount: "/workspace".into(),
            binds: binds.clone(),
            ..Default::default()
        };
        let args = options.args().join(" ");
        assert!(args.contains(&format!("{}:/workspace:rw", main.display())));
        assert!(args.contains(&format!("{}:{}:ro", read.display(), read.display())));
        assert!(args.contains(&format!("{}:{}:rw", binds[1].host, binds[1].container)));
        let read_only = CreateOptions {
            work_dir_read_only: true,
            ..options
        };
        assert!(read_only
            .args()
            .join(" ")
            .contains(&format!("{}:/workspace:ro", main.display())));

        let fingerprint = configuration_fingerprint(&main, "/workspace", false, &binds);
        assert_eq!(
            fingerprint,
            configuration_fingerprint(&main, "/workspace", false, &binds)
        );
        let mut changed = binds;
        changed[0].read_only = false;
        assert_ne!(
            fingerprint,
            configuration_fingerprint(&main, "/workspace", false, &changed)
        );
    }

    #[test]
    fn create_args_include_binds_resources_ports_and_default_cmd() {
        let opts = CreateOptions {
            name: "danmo-wp3-demo".into(),
            image: "localhost/danmo-work-env:bundled".into(),
            work_dir: "/host/work".into(),
            mount: "/host/work".into(),
            network: "none".into(),
            env: vec!["WORK_HOME=/home/u".into()],
            binds: vec![Bind {
                host: "/home/u/.danmo-work".into(),
                container: "/home/u/.danmo-work".into(),
                read_only: true,
            }],
            resources: ContainerResources {
                cpus: "2".into(),
                memory: "2g".into(),
                pids: 128,
            },
            ports: vec![PortPublish {
                host_ip: "127.0.0.1".into(),
                host_port: 9222,
                container_port: 9222,
                proto: "tcp".into(),
            }],
            shm_size: "1g".into(),
            ..Default::default()
        };
        let args = opts.args();
        assert_eq!(args[0], "create");
        let joined = args.join(" ");
        assert!(joined.contains("--name danmo-wp3-demo"));
        assert!(joined.contains("-v /host/work:/host/work:rw"));
        assert!(joined.contains("--network none"));
        assert!(joined.contains("-v /home/u/.danmo-work:/home/u/.danmo-work:ro"));
        assert!(joined.contains("--cpus 2"));
        assert!(joined.contains("--memory 2g"));
        assert!(joined.contains("--pids-limit 128"));
        assert!(joined.contains("--shm-size 1g"));
        assert!(joined.contains("-p 127.0.0.1:9222:9222/tcp"));
        assert!(joined.contains("-e WORK_HOME=/home/u"));
        assert!(args.ends_with(&["sleep".into(), "infinity".into()]));
        let desktop = CreateOptions {
            keep_image_cmd: true,
            ..opts
        };
        let args = desktop.args();
        assert_eq!(args.last().unwrap(), "localhost/danmo-work-env:bundled");
    }

    #[test]
    fn apple_container_args_and_parsing() {
        assert_eq!(
            rewrite_proxy_for_apple("http://127.0.0.1:9999"),
            "http://host.container.internal:9999"
        );
        assert_eq!(
            rewrite_proxy_for_apple("localhost:8080"),
            "http://host.container.internal:8080"
        );
        assert_eq!(
            rewrite_proxy_for_apple("http://example.com:8080"),
            "http://example.com:8080"
        );
        assert_eq!(rewrite_proxy_for_apple(""), "");
        assert_eq!(
            normalize_proxy_url("127.0.0.1:9999", "apple-container"),
            "http://host.container.internal:9999"
        );
        assert_eq!(
            normalize_proxy_url("127.0.0.1:9999", "podman"),
            "http://127.0.0.1:9999"
        );
        assert!(apple_help_is_container_cli(
            "COMMANDS: image load, system start"
        ));
        assert!(apple_help_is_container_cli("create exec image"));
        assert!(!apple_help_is_container_cli("usage: container something"));

        let opts = CreateOptions {
            name: "danmo-wp3-demo".into(),
            image: "localhost/danmo-work-env:bundled".into(),
            work_dir: "/host/work".into(),
            mount: "/host/work".into(),
            network: "".into(),
            env: vec!["WORK_HOME=/home/u".into()],
            binds: vec![Bind {
                host: "/home/u/.danmo-work".into(),
                container: "/home/u/.danmo-work".into(),
                read_only: true,
            }],
            resources: ContainerResources {
                cpus: "2".into(),
                memory: "2g".into(),
                pids: 128,
            },
            ports: vec![PortPublish {
                host_ip: "127.0.0.1".into(),
                host_port: 9222,
                container_port: 9222,
                proto: "tcp".into(),
            }],
            shm_size: "1g".into(),
            ..Default::default()
        };
        let args = opts.args_for("apple-container");
        let joined = args.join(" ");
        assert!(joined.contains("-v /host/work:/host/work "));
        assert!(!joined.contains("/host/work:/host/work:rw"));
        assert!(!joined.contains("--network"));
        assert!(!joined.contains("--pids-limit"));
        assert!(joined.contains("--cpus 2 --memory 2g"));
        assert!(joined.contains("-v /home/u/.danmo-work:/home/u/.danmo-work:ro"));
        assert!(joined.contains("-p 127.0.0.1:9222:9222/tcp"));
        assert!(joined.contains("--shm-size 1g"));
        assert!(args.ends_with(&["sleep".into(), "infinity".into()]));
        let denied = CreateOptions {
            network: "none".into(),
            ..opts.clone()
        };
        assert!(denied
            .args_for("apple-container")
            .join(" ")
            .contains("--network none"));

        assert_eq!(parse_apple_status("{\"status\":\"running\"}"), "running");
        assert_eq!(
            parse_apple_status("[{\"status\":{\"state\":\"stopped\"}}]"),
            "exited"
        );
        assert_eq!(parse_apple_status("Created"), "created");
        assert_eq!(parse_apple_status("   "), "");
        assert_eq!(normalize_apple_state("running"), "running");
        assert_eq!(normalize_apple_state("stop"), "exited");
    }

    #[cfg(unix)]
    #[test]
    fn apple_container_runtime_drives_cli_commands() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("calls.log");
        let tagged = temp.path().join("tagged");
        let script = temp.path().join("container");
        let body = format!(
            r#"#!/bin/sh
echo "$*" >> "{}"
if [ "$1" = "--help" ]; then
  echo "COMMANDS: image load system start"
  exit 0
fi
if [ "$1" = "system" ] && [ "$2" = "status" ]; then
  echo "apiserver running"
  exit 0
fi
if [ "$1" = "system" ] && [ "$2" = "dns" ] && [ "$3" = "list" ]; then
  echo "host.container.internal"
  exit 0
fi
if [ "$1" = "image" ] && [ "$2" = "inspect" ]; then
  if [ -f "{}" ]; then
    echo "ok"
    exit 0
  fi
  exit 1
fi
if [ "$1" = "image" ] && [ "$2" = "list" ]; then
  echo '[{{"reference":"sha256:abc"}}]'
  exit 0
fi
if [ "$1" = "image" ] && [ "$2" = "tag" ]; then
  touch "{}"
  exit 0
fi
if [ "$1" = "inspect" ] && [ "$2" = "demo" ]; then
  echo '{{"status":"running"}}'
  exit 0
fi
if [ "$1" = "inspect" ]; then
  echo '{{}}'
  exit 0
fi
exit 0
"#,
            log.display(),
            tagged.display(),
            tagged.display()
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let engine = ContainerEngine::new("apple-container".into(), script);
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            assert!(
                !engine
                    .image_exists("localhost/danmo-work-env:bundled")
                    .await
            );
            engine
                .ensure_tag("localhost/danmo-work-env:bundled")
                .await
                .unwrap();
            assert_eq!(engine.inspect_state("demo").await, "running");
            engine
                .create_detached(&CreateOptions {
                    name: "demo".into(),
                    image: "localhost/danmo-work-env:bundled".into(),
                    work_dir: "/host/work".into(),
                    mount: "/host/work".into(),
                    network: "".into(),
                    ..Default::default()
                })
                .await
                .unwrap();
            let captured = engine
                .exec_capture("demo", "/host/work", "echo ok", &["A=1".into()])
                .await
                .unwrap();
            assert!(captured.is_empty());
        });
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.contains("system status"));
        assert!(calls.contains("system dns list"));
        assert!(calls.contains("image tag sha256:abc localhost/danmo-work-env:bundled"));
        assert!(calls.contains("create --name demo --workdir /host/work -v /host/work:/host/work localhost/danmo-work-env:bundled sleep infinity"));
        assert!(calls.contains("inspect demo"));
        assert!(calls.contains("exec --workdir /host/work -e A=1 demo sh -c echo ok"));
    }
}
