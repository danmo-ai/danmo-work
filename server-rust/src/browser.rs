use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use crate::json::Json;
use agent_core::ToolContext;
use agent_runtime::{RunError, ToolApprovalRequirement, ToolHandler, ToolResult};
use async_trait::async_trait;
use axum::extract::ws::{CloseFrame, Message as WsMessage, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use danmo_agent::{AgentError, EmbeddedAgent};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use model_client::{ContentPart, ImageSource, Tool};
use reqwest::Url;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, Mutex, RwLock as AsyncRwLock};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;

use crate::product_config::ConfigManager;
use crate::sandbox::SandboxRuntime;

const DEFAULT_CDP_URL: &str = "http://127.0.0.1:9222";
const DEFAULT_ACT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_NAV_TIMEOUT: Duration = Duration::from_secs(45);
const DEFAULT_SCROLL_AMOUNT: i64 = 600;
const SESSION_IDLE_TTL: Duration = Duration::from_secs(15 * 60);
const REF_ATTR: &str = "data-danmo-ref";

#[derive(Clone, Debug, Default)]
struct BrowserConfig {
    enabled: bool,
    executable_path: String,
    cdp_url: String,
}

impl BrowserConfig {
    fn from_runtime(runtime: &Value) -> Self {
        let section = runtime.get("browser").cloned().unwrap_or(Value::Null);
        Self {
            enabled: section
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            executable_path: section
                .get("executablePath")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            cdp_url: section
                .get("cdpUrl")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
        }
    }
}

fn file_exists(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| !metadata.is_dir())
        .unwrap_or(false)
}

fn engine_from_path(path: &str) -> String {
    let lower = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if lower.contains("edge") {
        "edge".into()
    } else if lower.contains("chromium") {
        "chromium".into()
    } else {
        "chrome".into()
    }
}

fn path_lookup(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| file_exists(candidate))
}

fn browser_candidates() -> Vec<(String, &'static str)> {
    if cfg!(target_os = "macos") {
        vec![
            (
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
                "chrome",
            ),
            (
                "/Applications/Chromium.app/Contents/MacOS/Chromium".into(),
                "chromium",
            ),
            (
                "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into(),
                "edge",
            ),
            ("google-chrome".into(), "chrome"),
            ("chromium".into(), "chromium"),
            ("microsoft-edge".into(), "edge"),
        ]
    } else if cfg!(target_os = "windows") {
        let mut out = Vec::new();
        for root in [
            std::env::var("ProgramFiles").unwrap_or_default(),
            std::env::var("ProgramFiles(x86)").unwrap_or_default(),
            std::env::var("LOCALAPPDATA").unwrap_or_default(),
        ] {
            if root.is_empty() {
                continue;
            }
            out.push((
                Path::new(&root)
                    .join("Google")
                    .join("Chrome")
                    .join("Application")
                    .join("chrome.exe")
                    .to_string_lossy()
                    .into_owned(),
                "chrome",
            ));
            out.push((
                Path::new(&root)
                    .join("Chromium")
                    .join("Application")
                    .join("chrome.exe")
                    .to_string_lossy()
                    .into_owned(),
                "chromium",
            ));
            out.push((
                Path::new(&root)
                    .join("Microsoft")
                    .join("Edge")
                    .join("Application")
                    .join("msedge.exe")
                    .to_string_lossy()
                    .into_owned(),
                "edge",
            ));
        }
        out.extend([
            ("chrome.exe".into(), "chrome"),
            ("msedge.exe".into(), "edge"),
            ("chromium.exe".into(), "chromium"),
        ]);
        out
    } else {
        vec![
            ("google-chrome-stable".into(), "chrome"),
            ("google-chrome".into(), "chrome"),
            ("chromium-browser".into(), "chromium"),
            ("chromium".into(), "chromium"),
            ("microsoft-edge-stable".into(), "edge"),
            ("microsoft-edge".into(), "edge"),
        ]
    }
}

fn discover_browser() -> Option<(PathBuf, String)> {
    for (candidate, engine) in browser_candidates() {
        let path = Path::new(&candidate);
        if path.is_absolute() {
            if file_exists(path) {
                return Some((path.to_path_buf(), engine.into()));
            }
            continue;
        }
        if let Some(found) = path_lookup(&candidate) {
            return Some((found, engine.into()));
        }
    }
    None
}

fn resolve_executable(configured: &str) -> Option<(PathBuf, String)> {
    if !configured.trim().is_empty() {
        let path = Path::new(configured.trim());
        if file_exists(path) {
            return Some((path.to_path_buf(), engine_from_path(configured)));
        }
        if let Some(found) = path_lookup(configured.trim()) {
            let engine = engine_from_path(&found.to_string_lossy());
            return Some((found, engine));
        }
    }
    discover_browser()
}

fn status_from_config(cfg: &BrowserConfig, desktop_profile: bool) -> Value {
    if !cfg.enabled {
        return json!({
            "available": false,
            "enabled": false,
            "engine": "none",
            "mode": "none",
            "degradedReason": "browser disabled in config"
        });
    }
    if !cfg.cdp_url.is_empty() {
        return json!({
            "available": true,
            "enabled": true,
            "engine": "cdp",
            "mode": "attach",
            "path": cfg.cdp_url
        });
    }
    if desktop_profile {
        return json!({
            "available": true,
            "enabled": true,
            "engine": "cdp-sandbox",
            "mode": "attach",
            "path": DEFAULT_CDP_URL
        });
    }
    match resolve_executable(&cfg.executable_path) {
        Some((path, engine)) => json!({
            "available": true,
            "enabled": true,
            "engine": engine,
            "mode": "launch",
            "path": path.to_string_lossy()
        }),
        None => json!({
            "available": false,
            "enabled": true,
            "engine": "none",
            "mode": "none",
            "degradedReason": "no Chrome/Edge/Chromium found; install a browser or set runtime.browser.executable_path / cdp_url"
        }),
    }
}

struct LaunchedBrowser {
    child: tokio::process::Child,
    base_url: String,
    dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct LiveEvent {
    pub state: String,
    pub url: String,
    pub title: String,
    pub error: String,
    pub frame: Option<Vec<u8>>,
}

struct BrowserInner {
    config: ConfigManager,
    sandbox: Option<SandboxRuntime>,
    pages: Mutex<HashMap<String, Arc<PageSession>>>,
    launch: Mutex<Option<LaunchedBrowser>>,
    last_frames: Mutex<HashMap<String, LiveEvent>>,
}

#[derive(Clone)]
pub struct BrowserManager {
    inner: Arc<BrowserInner>,
}

impl BrowserManager {
    pub fn new(config: ConfigManager, sandbox: Option<SandboxRuntime>) -> Self {
        Self {
            inner: Arc::new(BrowserInner {
                config,
                sandbox,
                pages: Mutex::new(HashMap::new()),
                launch: Mutex::new(None),
                last_frames: Mutex::new(HashMap::new()),
            }),
        }
    }

    fn config(&self) -> BrowserConfig {
        self.inner
            .config
            .runtime_config()
            .map(|runtime| BrowserConfig::from_runtime(&runtime))
            .unwrap_or_else(|_| BrowserConfig {
                enabled: false,
                executable_path: String::new(),
                cdp_url: String::new(),
            })
    }

    fn desktop_profile(&self) -> bool {
        self.inner
            .sandbox
            .as_ref()
            .and_then(|sandbox| sandbox.sync().ok())
            .map(|synced| synced.config.profile == "desktop")
            .unwrap_or(false)
    }

    pub fn status_value(&self) -> Value {
        status_from_config(&self.config(), self.desktop_profile())
    }

    async fn ensure_cdp_base(&self, cfg: &BrowserConfig) -> Result<String, String> {
        if !cfg.cdp_url.trim().is_empty() {
            return Ok(cfg.cdp_url.trim().trim_end_matches('/').to_string());
        }
        if self.desktop_profile() {
            return Ok(DEFAULT_CDP_URL.into());
        }
        let mut launch = self.inner.launch.lock().await;
        if let Some(browser) = launch.as_ref() {
            return Ok(browser.base_url.clone());
        }
        let (executable, _engine) = resolve_executable(&cfg.executable_path)
            .ok_or_else(|| "no Chrome/Edge/Chromium found; install a browser or set runtime.browser.executable_path / cdp_url".to_string())?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("danmo-work-browser-{stamp}"));
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let mut child = tokio::process::Command::new(&executable)
            .arg("--headless=new")
            .arg("--disable-gpu")
            // Use an in-memory mock keychain so macOS never blocks on a Safe
            // Storage authorization prompt (which stalls navigation until the
            // CDP timeout). The agent browser uses a throwaway user-data-dir,
            // so encrypted cookie persistence is not needed.
            .arg("--use-mock-keychain")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--remote-debugging-address=127.0.0.1")
            .arg("--remote-debugging-port=0")
            .arg(format!("--user-data-dir={}", dir.display()))
            .arg("--window-size=1280,900")
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("browser launch failed: {error}"))?;
        let port_file = dir.join("DevToolsActivePort");
        let mut port = None;
        for _ in 0..150 {
            if let Ok(text) = std::fs::read_to_string(&port_file) {
                if let Some(line) = text.lines().next() {
                    if let Ok(value) = line.trim().parse::<u16>() {
                        port = Some(value);
                        break;
                    }
                }
            }
            if let Ok(Some(status)) = child.try_wait() {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("browser exited before CDP was ready: {status}"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let Some(port) = port else {
            let _ = child.kill().await;
            let _ = std::fs::remove_dir_all(&dir);
            return Err("browser failed to open CDP port".into());
        };
        let base_url = format!("http://127.0.0.1:{port}");
        *launch = Some(LaunchedBrowser {
            child,
            base_url: base_url.clone(),
            dir,
        });
        Ok(base_url)
    }

    pub async fn acquire_page(&self, session_id: &str) -> Result<Arc<PageSession>, String> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Err("session id is required".into());
        }
        let cfg = self.config();
        if !cfg.enabled {
            return Err("browser rendering is disabled".into());
        }
        self.sweep_idle_pages().await;
        let base = self.ensure_cdp_base(&cfg).await?;
        let mut pages = self.inner.pages.lock().await;
        if let Some(page) = pages.get(session_id) {
            return Ok(page.clone());
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|error| error.to_string())?;
        let url = format!("{base}/json/new?about:blank");
        let mut response = client
            .put(&url)
            .send()
            .await
            .map_err(|error| format!("browser tab start failed: {error}"))?;
        if !response.status().is_success() {
            response = client
                .post(&url)
                .send()
                .await
                .map_err(|error| format!("browser tab start failed: {error}"))?;
        }
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(format!(
                "browser tab start failed: HTTP {status}: {}",
                body.chars().take(200).collect::<String>()
            ));
        }
        let target: Value = response
            .json()
            .await
            .map_err(|error| format!("browser tab start failed: {error}"))?;
        let ws_url = target
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| "browser tab start failed: missing webSocketDebuggerUrl".to_string())?
            .to_string();
        let target_id = target
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let (ws, _) = tokio::time::timeout(Duration::from_secs(10), connect_async(&ws_url))
            .await
            .map_err(|_| "browser tab connect timeout".to_string())?
            .map_err(|error| format!("browser tab connect failed: {error}"))?;
        let (sink, stream) = ws.split();
        let (live_tx, _) = broadcast::channel(64);
        let page = Arc::new(PageSession {
            id: session_id.to_string(),
            target_id,
            base_url: base,
            writer: Mutex::new(sink),
            pending: Arc::new(StdMutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            live_url: AsyncRwLock::new(String::new()),
            live_title: AsyncRwLock::new(String::new()),
            live_tx,
            live_started: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            last_frame: StdMutex::new(None),
            last_used: StdMutex::new(std::time::Instant::now()),
        });
        spawn_reader(page.clone(), stream);
        page.call("Page.enable", json!({})).await.ok();
        page.call("Runtime.enable", json!({})).await.ok();
        pages.insert(session_id.to_string(), page.clone());
        Ok(page)
    }

    pub async fn close_page(&self, session_id: &str) -> Result<(), String> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Ok(());
        }
        let page = self.inner.pages.lock().await.remove(session_id);
        let Some(page) = page else {
            return Ok(());
        };
        page.closed.store(true, Ordering::SeqCst);
        let url = page.live_url.read().await.clone();
        let title = page.live_title.read().await.clone();
        let last_frame = { page.last_frame.lock().expect("last frame lock").clone() };
        if let Some(mut last) = last_frame {
            last.state = "closed".into();
            last.url = url.clone();
            last.title = title.clone();
            self.inner
                .last_frames
                .lock()
                .await
                .insert(session_id.to_string(), last);
        }
        let _ = page.live_tx.send(LiveEvent {
            state: "closed".into(),
            url,
            title,
            error: String::new(),
            frame: None,
        });
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|error| error.to_string())?;
        let _ = client
            .get(format!("{}/json/close/{}", page.base_url, page.target_id))
            .send()
            .await;
        {
            let mut writer = page.writer.lock().await;
            let _ = writer.close().await;
        }
        let mut pages = self.inner.pages.lock().await;
        if pages.is_empty() {
            let mut launch = self.inner.launch.lock().await;
            if let Some(mut browser) = launch.take() {
                let _ = browser.child.kill().await;
                let _ = browser.child.wait().await;
                let _ = std::fs::remove_dir_all(&browser.dir);
            }
        }
        let _ = &mut pages;
        Ok(())
    }

    pub async fn close_all(&self) {
        let ids: Vec<String> = self.inner.pages.lock().await.keys().cloned().collect();
        for id in ids {
            let _ = self.close_page(&id).await;
        }
    }

    pub async fn page_status(&self, session_id: &str) -> Option<(String, String)> {
        let pages = self.inner.pages.lock().await;
        let page = pages.get(session_id)?.clone();
        drop(pages);
        let url = page.live_url.read().await.clone();
        let title = page.live_title.read().await.clone();
        Some((url, title))
    }

    pub async fn last_frame(&self, session_id: &str) -> Option<LiveEvent> {
        self.inner.last_frames.lock().await.get(session_id).cloned()
    }

    pub async fn latest_frame(&self, session_id: &str) -> Option<Vec<u8>> {
        let page = {
            let pages = self.inner.pages.lock().await;
            pages.get(session_id).cloned()
        }?;
        let frame = page
            .last_frame
            .lock()
            .expect("last frame lock")
            .as_ref()
            .and_then(|event| event.frame.clone());
        frame
    }

    pub async fn watch_page(
        &self,
        session_id: &str,
    ) -> Result<broadcast::Receiver<LiveEvent>, String> {
        let page = {
            let pages = self.inner.pages.lock().await;
            pages.get(session_id).cloned()
        };
        let Some(page) = page else {
            return Err("browser page not found for session".into());
        };
        if page.closed.load(Ordering::SeqCst) {
            return Err("browser page is closed".into());
        }
        page.touch();
        page.start_screencast().await?;
        Ok(page.live_tx.subscribe())
    }

    pub async fn sweep_idle_pages(&self) {
        let stale: Vec<String> = {
            let pages = self.inner.pages.lock().await;
            let now = std::time::Instant::now();
            pages
                .iter()
                .filter(|(_, page)| {
                    now.duration_since(*page.last_used.lock().expect("browser last used lock"))
                        >= SESSION_IDLE_TTL
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in stale {
            let _ = self.close_page(&id).await;
        }
    }

    pub async fn render_html(
        &self,
        url: &str,
        timeout: Duration,
    ) -> Result<(String, String), String> {
        if url.is_empty() {
            return Err("url is required".into());
        }
        let page = self
            .acquire_page(&format!("render-{}", unique_id()))
            .await?;
        let result = tokio::time::timeout(timeout, async {
            page.call("Page.navigate", json!({"url": url})).await?;
            page.wait_ready("networkidle", timeout).await?;
            let result = page
                .call(
                    "Runtime.evaluate",
                    json!({
                        "expression": "JSON.stringify({html: document.documentElement ? document.documentElement.outerHTML : '', url: location.href})",
                        "returnByValue": true
                    }),
                )
                .await?;
            let raw = result
                .pointer("/result/value")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
            let html = parsed.get("html").and_then(Value::as_str).unwrap_or("").to_string();
            let final_url = parsed.get("url").and_then(Value::as_str).unwrap_or("").to_string();
            Ok::<(String, String), String>((html, final_url))
        })
        .await
        .map_err(|_| "browser render timed out".to_string())??;
        let _ = self.close_page(page.id.as_str()).await;
        Ok(result)
    }
}

fn unique_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

type PendingSenderMap =
    Arc<StdMutex<HashMap<u64, tokio::sync::oneshot::Sender<Result<Value, String>>>>>;

pub struct PageSession {
    pub id: String,
    target_id: String,
    base_url: String,
    writer: Mutex<SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>>,
    pending: PendingSenderMap,
    next_id: Arc<AtomicU64>,
    live_url: AsyncRwLock<String>,
    live_title: AsyncRwLock<String>,
    live_tx: broadcast::Sender<LiveEvent>,
    live_started: AtomicBool,
    closed: AtomicBool,
    last_frame: StdMutex<Option<LiveEvent>>,
    last_used: StdMutex<std::time::Instant>,
}

fn spawn_reader(
    page: Arc<PageSession>,
    mut stream: SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>,
) {
    tokio::spawn(async move {
        while let Some(message) = stream.next().await {
            match message {
                Ok(Message::Text(text)) => {
                    handle_cdp_message(&page, text.as_bytes()).await;
                }
                Ok(Message::Binary(bytes)) => {
                    handle_cdp_message(&page, &bytes).await;
                }
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
        {
            let mut pending = page.pending.lock().expect("browser pending lock");
            for (_, sender) in pending.drain() {
                let _ = sender.send(Err("connection closed".into()));
            }
        }
        page.closed.store(true, Ordering::SeqCst);
        let url = page.live_url.read().await.clone();
        let title = page.live_title.read().await.clone();
        let _ = page.live_tx.send(LiveEvent {
            state: "closed".into(),
            url,
            title,
            error: String::new(),
            frame: None,
        });
    });
}

async fn handle_cdp_message(page: &Arc<PageSession>, bytes: &[u8]) {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return;
    };
    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        let sender = page
            .pending
            .lock()
            .expect("browser pending lock")
            .remove(&id);
        if let Some(sender) = sender {
            let result = if let Some(error) = value.get("error") {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("CDP error");
                Err(message.to_string())
            } else {
                Ok(value.get("result").cloned().unwrap_or(Value::Null))
            };
            let _ = sender.send(result);
        }
        return;
    }
    if value.get("method").and_then(Value::as_str) != Some("Page.screencastFrame") {
        return;
    }
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    if let Some(data) = params.get("data").and_then(Value::as_str) {
        if let Ok(frame) = base64::engine::general_purpose::STANDARD.decode(data) {
            let event = LiveEvent {
                state: "live".into(),
                url: page.live_url.read().await.clone(),
                title: page.live_title.read().await.clone(),
                error: String::new(),
                frame: Some(frame),
            };
            *page.last_frame.lock().expect("last frame lock") = Some(event.clone());
            let _ = page.live_tx.send(event);
        }
    }
    if let Some(frame_session) = params.get("sessionId").cloned() {
        let id = page.next_id.fetch_add(1, Ordering::SeqCst);
        let _ = page
            .send_message(json!({
                "id": id,
                "method": "Page.screencastFrameAck",
                "params": {"sessionId": frame_session}
            }))
            .await;
    }
}

#[derive(Clone, Debug)]
pub struct SnapshotResult {
    pub url: String,
    pub title: String,
    pub snapshot: String,
}

impl PageSession {
    fn touch(&self) {
        *self.last_used.lock().expect("browser last used lock") = std::time::Instant::now();
    }

    async fn send_message(&self, message: Value) -> Result<(), String> {
        let mut writer = tokio::time::timeout(DEFAULT_ACT_TIMEOUT, self.writer.lock())
            .await
            .map_err(|_| "browser busy".to_string())?;
        writer
            .send(Message::Text(message.to_string().into()))
            .await
            .map_err(|error| error.to_string())
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.pending
            .lock()
            .expect("browser pending lock")
            .insert(id, sender);
        if let Err(error) = self
            .send_message(json!({"id": id, "method": method, "params": params}))
            .await
        {
            self.pending
                .lock()
                .expect("browser pending lock")
                .remove(&id);
            return Err(format!("browser {method} failed: {error}"));
        }
        match tokio::time::timeout(DEFAULT_ACT_TIMEOUT, receiver).await {
            Err(_) => {
                self.pending
                    .lock()
                    .expect("browser pending lock")
                    .remove(&id);
                Err(format!("browser {method} timeout"))
            }
            Ok(Err(_)) => Err(format!("browser {method} failed: connection closed")),
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(message))) => Err(format!("browser {method} failed: {message}")),
        }
    }

    async fn start_screencast(&self) -> Result<(), String> {
        self.touch();
        if self.live_started.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let result = async {
            self.call(
                "Page.startScreencast",
                json!({
                    "format":"jpeg","quality":72,"maxWidth":1280,"maxHeight":800,"everyNthFrame":1
                }),
            )
            .await?;
            let shot = self
                .call(
                    "Page.captureScreenshot",
                    json!({"format":"jpeg","quality":72}),
                )
                .await?;
            if let Some(data) = shot.get("data").and_then(Value::as_str) {
                if let Ok(frame) = base64::engine::general_purpose::STANDARD.decode(data) {
                    let event = LiveEvent {
                        state: "live".into(),
                        url: self.live_url.read().await.clone(),
                        title: self.live_title.read().await.clone(),
                        error: String::new(),
                        frame: Some(frame),
                    };
                    *self.last_frame.lock().expect("last frame lock") = Some(event.clone());
                    let _ = self.live_tx.send(event);
                }
            }
            Ok::<(), String>(())
        }
        .await;
        if result.is_err() {
            self.live_started.store(false, Ordering::SeqCst);
        }
        result
    }

    async fn wait_visible(&self, selector: &str) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let script = format!(
            "(() => {{ const el = document.querySelector({}); if (!el) return false; const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; }})()",
            json!(selector)
        );
        loop {
            if matches!(self.evaluate(&script).await?, Value::Bool(true)) {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("context deadline exceeded".into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn evaluate(&self, expression: &str) -> Result<Value, String> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            )
            .await?;
        if let Some(details) = result.get("exceptionDetails") {
            let text = details
                .pointer("/exception/description")
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("page script error");
            return Err(text.to_string());
        }
        Ok(result
            .get("result")
            .and_then(|value| value.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn wait_ready(&self, wait_until: &str, timeout: Duration) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let raw = self
                .evaluate("JSON.stringify({href: location.href, state: document.readyState})")
                .await;
            if let Ok(Value::String(raw)) = raw {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                    let href = parsed.get("href").and_then(Value::as_str).unwrap_or("");
                    let state = parsed
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("loading");
                    let navigated = !href.is_empty() && href != "about:blank";
                    let ready = match wait_until {
                        "domcontentloaded" => state == "interactive" || state == "complete",
                        _ => state == "complete",
                    };
                    if navigated && ready {
                        if wait_until == "networkidle" {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                        return Ok(());
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("browser navigate wait timeout".into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn navigate(
        &self,
        url: &str,
        wait_until: &str,
        timeout: Duration,
    ) -> Result<SnapshotResult, String> {
        self.touch();
        if url.is_empty() {
            return Err("url is required".into());
        }
        let result = tokio::time::timeout(timeout, async {
            let result = self.call("Page.navigate", json!({"url": url})).await?;
            if let Some(error) = result.get("errorText").and_then(Value::as_str) {
                if !error.is_empty() {
                    return Err(format!("browser navigate failed: {error}"));
                }
            }
            self.wait_ready(wait_until, timeout).await?;
            self.snapshot().await
        })
        .await
        .map_err(|_| "browser navigate timed out".to_string())??;
        Ok(result)
    }

    pub async fn snapshot(&self) -> Result<SnapshotResult, String> {
        self.touch();
        let raw = self
            .evaluate(SNAPSHOT_JS)
            .await
            .map_err(|error| format!("browser snapshot failed: {error}"))?;
        let raw = raw
            .as_str()
            .ok_or_else(|| "browser snapshot parse failed: expected string".to_string())?;
        let parsed: Value = serde_json::from_str(raw)
            .map_err(|error| format!("browser snapshot parse failed: {error}"))?;
        let url = parsed
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = parsed
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let nodes = parsed
            .get("nodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out = String::new();
        let display_title = if title.trim().is_empty() {
            "(no title)"
        } else {
            title.as_str()
        };
        out.push_str(&format!("Page: {display_title}\nURL: {url}\n"));
        if nodes.is_empty() {
            out.push_str("(no interactive elements found)\n");
        } else {
            for node in &nodes {
                let reference = node.get("ref").and_then(Value::as_str).unwrap_or("");
                let role = node.get("role").and_then(Value::as_str).unwrap_or("");
                let name = node.get("name").and_then(Value::as_str).unwrap_or("");
                let value = node.get("value").and_then(Value::as_str).unwrap_or("");
                out.push_str(&format!("- {reference} {role}"));
                if !name.is_empty() {
                    out.push_str(&format!(" {}", json!(name)));
                }
                if !value.is_empty() && value != name {
                    out.push_str(&format!(" value={}", json!(value)));
                }
                out.push('\n');
            }
        }
        let snapshot = out.trim_end().to_string();
        let result = SnapshotResult {
            url: if url.is_empty() {
                self.live_url.read().await.clone()
            } else {
                url
            },
            title,
            snapshot,
        };
        self.update_live_status(&result.url, &result.title).await;
        Ok(result)
    }

    async fn update_live_status(&self, url: &str, title: &str) {
        *self.live_url.write().await = url.to_string();
        *self.live_title.write().await = title.to_string();
        let _ = self.live_tx.send(LiveEvent {
            state: "live".into(),
            url: url.to_string(),
            title: title.to_string(),
            error: String::new(),
            frame: None,
        });
    }

    fn require_ref(reference: &str) -> Result<String, String> {
        let reference = reference.trim();
        if reference.is_empty() {
            return Err(
                "ref is required (from the latest browser_snapshot / navigate result)".into(),
            );
        }
        Ok(reference.to_string())
    }

    fn selector(reference: &str) -> String {
        format!("[{REF_ATTR}={}]", json!(reference))
    }

    pub async fn act(&self, arguments: &Value) -> Result<SnapshotResult, String> {
        self.touch();
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if action.is_empty() {
            return Err("action is required".into());
        }
        let reference = arguments.get("ref").and_then(Value::as_str).unwrap_or("");
        let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
        let value = arguments.get("value").and_then(Value::as_str).unwrap_or("");
        let key = arguments.get("key").and_then(Value::as_str).unwrap_or("");
        let direction = arguments
            .get("direction")
            .and_then(Value::as_str)
            .unwrap_or("down");
        let amount = arguments
            .get("amount")
            .and_then(Value::as_i64)
            .filter(|amount| *amount > 0)
            .unwrap_or(DEFAULT_SCROLL_AMOUNT);
        match action.as_str() {
            "click" => {
                let reference = Self::require_ref(reference)?;
                let selector = Self::selector(&reference);
                self.wait_visible(&selector)
                    .await
                    .map_err(|error| format!("click {reference} failed: {error}"))?;
                let script = format!(
                    "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('ref not found'); el.scrollIntoView({{block:'center', inline:'center'}}); const r = el.getBoundingClientRect(); if (!(r.width > 0 && r.height > 0)) throw new Error('element is not visible'); return {{x: r.left + r.width / 2, y: r.top + r.height / 2}}; }})()",
                    json!(selector)
                );
                let point = self
                    .evaluate(&script)
                    .await
                    .map_err(|error| format!("click {reference} failed: {error}"))?;
                let x = point.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = point.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                for event_type in ["mousePressed", "mouseReleased"] {
                    self.call(
                        "Input.dispatchMouseEvent",
                        json!({"type": event_type, "x": x, "y": y, "button": "left", "clickCount": 1}),
                    )
                    .await
                    .map_err(|error| format!("click {reference} failed: {error}"))?;
                }
            }
            "type" => {
                let reference = Self::require_ref(reference)?;
                let selector = Self::selector(&reference);
                self.wait_visible(&selector)
                    .await
                    .map_err(|error| format!("type into {reference} failed: {error}"))?;
                let script = format!(
                    "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('ref not found'); const r = el.getBoundingClientRect(); if (!(r.width > 0 && r.height > 0)) throw new Error('element is not visible'); if (el.tagName === 'INPUT') {{ el.setAttribute('value', ''); }} else if ('value' in el) {{ el.value = ''; }} else {{ el.textContent = ''; }} el.focus(); return true; }})()",
                    json!(selector)
                );
                self.evaluate(&script)
                    .await
                    .map_err(|error| format!("type into {reference} failed: {error}"))?;
                for ch in text.chars() {
                    let text = ch.to_string();
                    let upper = ch.to_ascii_uppercase();
                    let code = if upper.is_ascii_alphabetic() {
                        format!("Key{upper}")
                    } else {
                        String::new()
                    };
                    self.dispatch_key(&text, &code, upper as u32, Some(&text))
                        .await
                        .map_err(|error| format!("type into {reference} failed: {error}"))?;
                }
            }
            "hover" => {
                let reference = Self::require_ref(reference)?;
                let selector = Self::selector(&reference);
                let script = format!(
                    "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('ref not found'); el.dispatchEvent(new MouseEvent('mouseover', {{bubbles:true}})); el.dispatchEvent(new MouseEvent('mouseenter', {{bubbles:true}})); return true; }})()",
                    json!(selector)
                );
                self.evaluate(&script)
                    .await
                    .map_err(|error| format!("hover {reference} failed: {error}"))?;
            }
            "select" => {
                let reference = Self::require_ref(reference)?;
                if value.trim().is_empty() {
                    return Err("value is required for select".into());
                }
                let selector = Self::selector(&reference);
                self.wait_visible(&selector)
                    .await
                    .map_err(|error| format!("select {reference} failed: {error}"))?;
                let script = format!(
                    "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('ref not found'); const want = {}; let option = Array.from(el.options || []).find(o => o.value === want || (o.textContent || '').trim() === want); if (!option) throw new Error('option not found'); el.value = option.value; el.dispatchEvent(new Event('input', {{bubbles:true}})); el.dispatchEvent(new Event('change', {{bubbles:true}})); return true; }})()",
                    json!(selector),
                    json!(value)
                );
                self.evaluate(&script)
                    .await
                    .map_err(|error| format!("select {reference} failed: {error}"))?;
            }
            "press" => {
                let key = key.trim();
                if key.is_empty() {
                    return Err("key is required for press".into());
                }
                self.press_key(key).await?;
            }
            "scroll" => {
                let delta = match direction.trim().to_lowercase().as_str() {
                    "down" | "" => amount,
                    "up" => -amount,
                    _ => return Err("direction must be up or down".into()),
                };
                self.evaluate(&format!("window.scrollBy(0, {delta})"))
                    .await
                    .map_err(|error| format!("scroll failed: {error}"))?;
            }
            other => {
                return Err(format!(
                    "unsupported action \"{other}\" (click|type|press|scroll|select|hover)"
                ))
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.snapshot().await
    }

    async fn press_key(&self, key: &str) -> Result<(), String> {
        let lower = key.to_lowercase();
        let (cdp_key, code, vk, text) = match lower.as_str() {
            "enter" | "return" => ("Enter", "Enter", 13u32, Some("\r")),
            "tab" => ("Tab", "Tab", 9, None),
            "escape" | "esc" => ("Escape", "Escape", 27, None),
            "backspace" => ("Backspace", "Backspace", 8, None),
            "space" => (" ", "Space", 32, Some(" ")),
            "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38, None),
            "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40, None),
            "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37, None),
            "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39, None),
            other => {
                let mut chars = other.chars();
                let ch = chars.next().unwrap_or(' ');
                let text = ch.to_string();
                let upper = text.to_uppercase();
                let vk = upper.chars().next().map(|ch| ch as u32).unwrap_or(0);
                return self
                    .dispatch_key(other, other, vk, Some(text.as_str()))
                    .await
                    .map_err(|error| format!("press \"{key}\" failed: {error}"));
            }
        };
        self.dispatch_key(cdp_key, code, vk, text)
            .await
            .map_err(|error| format!("press \"{key}\" failed: {error}"))
    }

    async fn dispatch_key(
        &self,
        key: &str,
        code: &str,
        vk: u32,
        text: Option<&str>,
    ) -> Result<(), String> {
        let mut down = serde_json::Map::new();
        down.insert("key".into(), json!(key));
        down.insert("code".into(), json!(code));
        down.insert("windowsVirtualKeyCode".into(), json!(vk));
        down.insert("nativeVirtualKeyCode".into(), json!(vk));
        if let Some(text) = text {
            down.insert("text".into(), json!(text));
            down.insert("unmodifiedText".into(), json!(text));
            down.insert("type".into(), json!("keyDown"));
        } else {
            down.insert("type".into(), json!("rawKeyDown"));
        }
        self.call("Input.dispatchKeyEvent", Value::Object(down))
            .await?;
        self.call(
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyUp",
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn screenshot(&self, full_page: bool) -> Result<Vec<u8>, String> {
        self.touch();
        let mut params = serde_json::Map::new();
        params.insert("format".into(), json!("png"));
        params.insert("fromSurface".into(), json!(true));
        if full_page {
            params.insert("captureBeyondViewport".into(), json!(true));
            if let Ok(metrics) = self.call("Page.getLayoutMetrics", json!({})).await {
                if let Some(size) = metrics
                    .get("cssContentSize")
                    .or_else(|| metrics.get("contentSize"))
                {
                    let width = size.get("width").and_then(Value::as_f64).unwrap_or(1280.0);
                    let height = size.get("height").and_then(Value::as_f64).unwrap_or(900.0);
                    params.insert(
                        "clip".into(),
                        json!({"x":0,"y":0,"width":width,"height":height,"scale":1}),
                    );
                }
            }
        }
        let result = self
            .call("Page.captureScreenshot", Value::Object(params))
            .await
            .map_err(|error| format!("browser screenshot failed: {error}"))?;
        let data = result
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "browser screenshot returned empty image".to_string())?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|error| format!("browser screenshot decode failed: {error}"))?;
        if bytes.is_empty() {
            return Err("browser screenshot returned empty image".into());
        }
        Ok(bytes)
    }
}

fn format_browser_snapshot(title: &str, url: &str, snapshot: &str) -> String {
    if !title.is_empty() || !url.is_empty() {
        format!("title: {title}\nurl: {url}\n\n{snapshot}")
    } else {
        snapshot.to_string()
    }
}

fn apply_context_grants(sandbox: &Option<SandboxRuntime>, context: &ToolContext) {
    let Some(sandbox) = sandbox else {
        return;
    };
    if context.network_approved && context.approval_scope == "session" {
        sandbox.grant_session_network(&context.session_id);
    }
    if !context.approved_domain.is_empty() {
        if context.approval_scope == "session" {
            sandbox.grant_session_domains(
                &context.session_id,
                std::slice::from_ref(&context.approved_domain),
            );
        } else {
            sandbox.grant_turn_domains(
                &context.turn_id,
                std::slice::from_ref(&context.approved_domain),
            );
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    let host = host
        .trim()
        .trim_matches(|ch| ch == '[' || ch == ']')
        .to_lowercase();
    if host == "localhost" {
        return true;
    }
    host.parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast())
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let o = v6.octets();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (o[0] & 0xfe) == 0xfc
                || (o[0] == 0xfe && (o[1] & 0xc0) == 0x80))
        }
    }
}

async fn assert_navigate_url(
    raw: &str,
    sandbox: &Option<SandboxRuntime>,
    context: &ToolContext,
) -> Result<(), String> {
    let url = Url::parse(raw.trim()).map_err(|error| format!("invalid url: {error}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("only http/https allowed".into());
    }
    let host = url.host_str().unwrap_or("");
    if host.is_empty() {
        return Err("missing host".into());
    }
    if is_loopback_host(host) {
        if let Some(sandbox) = sandbox {
            if !(context.network_approved || sandbox.has_session_network(&context.session_id)) {
                sandbox.check_host(host)?;
            }
        }
        return Ok(());
    }
    if let Some(sandbox) = sandbox {
        if !(context.network_approved || sandbox.has_session_network(&context.session_id)) {
            sandbox.check_host(host)?;
        }
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err("blocked: requests to private or local addresses are not allowed".into());
        }
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| format!("dns lookup failed: {error}"))?
        .collect();
    if addrs.is_empty() {
        return Err("dns lookup returned no addresses".into());
    }
    for addr in addrs {
        if !is_public_ip(addr.ip()) {
            return Err("blocked: host resolves to a private or local address".into());
        }
    }
    Ok(())
}

fn navigate_host(arguments: &Value) -> Option<String> {
    let raw = arguments.get("url").and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    let upgraded = crate::web_tools::upgrade_to_https(raw);
    Url::parse(&upgraded)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
}

fn navigate_requirement(
    sandbox: &Option<SandboxRuntime>,
    context: &ToolContext,
    arguments: &Value,
) -> Option<ToolApprovalRequirement> {
    let host = navigate_host(arguments)?;
    let sandbox = sandbox.as_ref()?;
    if sandbox.has_session_network(&context.session_id) {
        return None;
    }
    let synced = sandbox.sync().ok()?;
    let cfg = &synced.config;
    if !cfg.enabled || cfg.mode == "danger-full-access" {
        return None;
    }
    match cfg.network.as_str() {
        "allow" => None,
        "allowlist" => {
            if sandbox.check_host(&host).is_ok() {
                None
            } else {
                Some(ToolApprovalRequirement {
                    reason: "network_domain".into(),
                    domain: host,
                })
            }
        }
        _ => Some(ToolApprovalRequirement {
            reason: "network".into(),
            domain: String::new(),
        }),
    }
}

struct BrowserNavigateTool {
    browser: BrowserManager,
    sandbox: Option<SandboxRuntime>,
}

#[async_trait]
impl ToolHandler for BrowserNavigateTool {
    fn name(&self) -> &str {
        "browser_navigate"
    }
    fn describe(&self, arguments: &Value) -> String {
        let url = arguments.get("url").and_then(Value::as_str).unwrap_or("");
        if url.is_empty() {
            "browser_navigate".into()
        } else if url.chars().count() > 80 {
            format!("{}...", url.chars().take(80).collect::<String>())
        } else {
            url.to_string()
        }
    }
    fn approval_requirement(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Option<ToolApprovalRequirement> {
        navigate_requirement(&self.sandbox, context, arguments)
    }
    fn schema(&self) -> Tool {
        crate::web_tools::tool_schema(
            "browser_navigate",
            "Navigate the sticky browser tab for this session to a URL and return an interactive snapshot with refs (e1, e2, …).\n\n- Use for multi-step page interaction. For one-shot readable text extraction prefer web_fetch.\n- url: HTTP/HTTPS URL (required). file:// is not accepted.\n- Project files: http://127.0.0.1:7801/api/v1/projects/<projectId>/raw/<path> (path relative to the project files root). HTML gets a <base> so relative assets load.\n- Local dev servers: http://127.0.0.1:7801/api/v1/proxy/http/<host>-<port>/<path> (https → /proxy/https/...). Example: localhost:3000 → /api/v1/proxy/http/localhost-3000/.\n- Loopback (127.0.0.1, localhost, ::1) is allowed. Other private, link-local, and metadata addresses stay blocked.\n- wait_until: load | domcontentloaded | networkidle (default load).\n- After navigate, call browser_act with refs from the snapshot. Use browser_screenshot only when vision is needed.\n- Requires local Chrome/Edge/Chromium, runtime.browser.cdp_url, or sandbox profile=desktop (CDP http://127.0.0.1:9222).",
            json!({
                "type":"object",
                "properties":{
                    "url":{"type":"string","description":"URL to open"},
                    "wait_until":{"type":"string","description":"load | domcontentloaded | networkidle (default load)","enum":["load","domcontentloaded","networkidle"]}
                },
                "required":["url"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        apply_context_grants(&self.sandbox, context);
        let raw_url = arguments
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if raw_url.is_empty() {
            return Err(RunError::Tool("url is required".into()));
        }
        let url = crate::web_tools::upgrade_to_https(&raw_url);
        assert_navigate_url(&url, &self.sandbox, context)
            .await
            .map_err(RunError::Tool)?;
        let wait_until = match arguments
            .get("wait_until")
            .and_then(Value::as_str)
            .unwrap_or("load")
            .trim()
            .to_lowercase()
            .as_str()
        {
            "domcontentloaded" => "domcontentloaded",
            "networkidle" => "networkidle",
            _ => "load",
        };
        let page = self
            .browser
            .acquire_page(&context.session_id)
            .await
            .map_err(RunError::Tool)?;
        let result = page
            .navigate(&url, wait_until, DEFAULT_NAV_TIMEOUT)
            .await
            .map_err(RunError::Tool)?;
        Ok(ToolResult {
            content: format_browser_snapshot(&result.title, &result.url, &result.snapshot),
            parts: vec![],
            meta: json!({"op":"browser_navigate","url":result.url,"title":result.title}),
        })
    }
}

struct BrowserSnapshotTool {
    browser: BrowserManager,
}

#[async_trait]
impl ToolHandler for BrowserSnapshotTool {
    fn name(&self) -> &str {
        "browser_snapshot"
    }
    fn describe(&self, _arguments: &Value) -> String {
        "browser_snapshot".into()
    }
    fn schema(&self) -> Tool {
        crate::web_tools::tool_schema(
            "browser_snapshot",
            "Capture an interactive accessibility-oriented snapshot of the current sticky browser tab with refs (e1, e2, …).\n\n- Call after navigate or when the page may have changed outside browser_act.\n- Refs are only valid until the next snapshot/navigate/act.",
            json!({"type":"object","properties":{}}),
        )
    }
    async fn execute(
        &self,
        _arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let page = self
            .browser
            .acquire_page(&context.session_id)
            .await
            .map_err(RunError::Tool)?;
        let result = page.snapshot().await.map_err(RunError::Tool)?;
        Ok(ToolResult {
            content: format_browser_snapshot(&result.title, &result.url, &result.snapshot),
            parts: vec![],
            meta: json!({"op":"browser_snapshot","url":result.url,"title":result.title}),
        })
    }
}

struct BrowserActTool {
    browser: BrowserManager,
}

#[async_trait]
impl ToolHandler for BrowserActTool {
    fn name(&self) -> &str {
        "browser_act"
    }
    fn risk_high(&self) -> bool {
        true
    }
    fn describe(&self, arguments: &Value) -> String {
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("");
        let reference = arguments.get("ref").and_then(Value::as_str).unwrap_or("");
        if action.is_empty() {
            "browser_act".into()
        } else if reference.is_empty() {
            action.to_string()
        } else {
            format!("{action} {reference}")
        }
    }
    fn schema(&self) -> Tool {
        crate::web_tools::tool_schema(
            "browser_act",
            "Perform a semantic action on the sticky browser tab, then return a fresh snapshot.\n\n- action: click | type | press | scroll | select | hover.\n- ref: required for click/type/select/hover (from the latest snapshot).\n- text: for type (clears then types).\n- key: for press (Enter, Tab, Escape, Backspace, ArrowUp, …).\n- direction/amount: for scroll (up|down; amount in pixels, default 600).\n- value: for select (option value or visible text).\n- Prefer refs from the latest snapshot; do not guess selectors.",
            json!({
                "type":"object",
                "properties":{
                    "action":{"type":"string","enum":["click","type","press","scroll","select","hover"]},
                    "ref":{"type":"string","description":"Snapshot ref (e.g. e3)"},
                    "text":{"type":"string","description":"Text to type"},
                    "key":{"type":"string","description":"Key to press"},
                    "direction":{"type":"string","enum":["up","down"]},
                    "amount":{"type":"integer","description":"Scroll pixels (default 600)"},
                    "value":{"type":"string","description":"Select option value/text"}
                },
                "required":["action"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if action.is_empty() {
            return Err(RunError::Tool("action is required".into()));
        }
        let page = self
            .browser
            .acquire_page(&context.session_id)
            .await
            .map_err(RunError::Tool)?;
        let result = page.act(&arguments).await.map_err(RunError::Tool)?;
        Ok(ToolResult {
            content: format_browser_snapshot(&result.title, &result.url, &result.snapshot),
            parts: vec![],
            meta: json!({"op":"browser_act","action":action,"url":result.url,"title":result.title}),
        })
    }
}

struct BrowserScreenshotTool {
    browser: BrowserManager,
}

#[async_trait]
impl ToolHandler for BrowserScreenshotTool {
    fn name(&self) -> &str {
        "browser_screenshot"
    }
    fn describe(&self, arguments: &Value) -> String {
        if arguments
            .get("full_page")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "browser_screenshot full_page".into()
        } else {
            "browser_screenshot".into()
        }
    }
    fn schema(&self) -> Tool {
        crate::web_tools::tool_schema(
            "browser_screenshot",
            "Capture a PNG screenshot of the sticky browser tab and return it as an image for visual analysis.\n\n- Prefer browser_snapshot for structured interaction; use this when layout/visual state matters.\n- full_page: when true, capture the full scrollable page (default false = viewport).\n- The current model must accept image input.",
            json!({
                "type":"object",
                "properties":{"full_page":{"type":"boolean","description":"Capture full page (default false)"}}
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        if !context.model_id.trim().is_empty() && !crate::web_tools::model_supports_image(context) {
            return Err(RunError::Tool(format!(
                "the current model ({}) does not accept image input — browser_screenshot is unavailable",
                context.model_ref()
            )));
        }
        let full_page = arguments
            .get("full_page")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let page = self
            .browser
            .acquire_page(&context.session_id)
            .await
            .map_err(RunError::Tool)?;
        let png = page.screenshot(full_page).await.map_err(RunError::Tool)?;
        let content = if full_page {
            format!(
                "Browser full-page screenshot ({} bytes, image/png)",
                png.len()
            )
        } else {
            format!("Browser screenshot ({} bytes, image/png)", png.len())
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
        Ok(ToolResult {
            content,
            parts: vec![ContentPart::Image {
                image: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: encoded,
                },
            }],
            meta: json!({
                "op":"browser_screenshot",
                "mime_type":"image/png",
                "bytes": png.len(),
                "full_page": full_page
            }),
        })
    }
}

struct BrowserCloseTool {
    browser: BrowserManager,
}

#[async_trait]
impl ToolHandler for BrowserCloseTool {
    fn name(&self) -> &str {
        "browser_close"
    }
    fn describe(&self, _arguments: &Value) -> String {
        "browser_close".into()
    }
    fn schema(&self) -> Tool {
        crate::web_tools::tool_schema(
            "browser_close",
            "Close the sticky browser tab for this session (idempotent).\n\n- Call when the interactive browsing goal is finished, unless the parent asked to keep the session.\n- Idle tabs are also reclaimed automatically after ~15 minutes.",
            json!({"type":"object","properties":{}}),
        )
    }
    async fn execute(
        &self,
        _arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        if context.session_id.trim().is_empty() {
            return Err(RunError::Tool("session id is missing".into()));
        }
        self.browser
            .close_page(&context.session_id)
            .await
            .map_err(RunError::Tool)?;
        Ok(ToolResult {
            content: "Browser tab closed".into(),
            parts: vec![],
            meta: json!({"op":"browser_close"}),
        })
    }
}

fn register_descriptor(
    agent: &EmbeddedAgent,
    id: &str,
    description: &str,
    risk: &str,
    kind: agent_core::ToolKind,
    access: Vec<agent_core::ToolAccess>,
    handler: Arc<dyn ToolHandler>,
) -> Result<(), AgentError> {
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: id.into(),
            name: id.into(),
            description: description.into(),
            parameters: handler.schema().parameters,
            risk_level: risk.into(),
            kind,
            access,
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: format!("local://{id}"),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "builtin".into(),
        },
        handler,
    )?;
    Ok(())
}

pub fn browser_tool_ids() -> Vec<String> {
    [
        "browser_navigate",
        "browser_snapshot",
        "browser_act",
        "browser_screenshot",
        "browser_close",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

pub fn register_browser_tools(
    agent: &EmbeddedAgent,
    sandbox: SandboxRuntime,
    manager: BrowserManager,
) -> Result<(), AgentError> {
    register_descriptor(
        agent,
        "browser_navigate",
        "Navigate the sticky browser tab for this session",
        "medium",
        agent_core::ToolKind::External,
        vec![agent_core::ToolAccess::NetworkRead],
        Arc::new(BrowserNavigateTool {
            browser: manager.clone(),
            sandbox: Some(sandbox),
        }),
    )?;
    register_descriptor(
        agent,
        "browser_snapshot",
        "Capture an interactive snapshot of the sticky browser tab",
        "low",
        agent_core::ToolKind::Read,
        vec![],
        Arc::new(BrowserSnapshotTool {
            browser: manager.clone(),
        }),
    )?;
    register_descriptor(
        agent,
        "browser_act",
        "Perform a semantic action on the sticky browser tab",
        "high",
        agent_core::ToolKind::External,
        vec![agent_core::ToolAccess::ExternalState],
        Arc::new(BrowserActTool {
            browser: manager.clone(),
        }),
    )?;
    register_descriptor(
        agent,
        "browser_screenshot",
        "Capture a PNG screenshot of the sticky browser tab",
        "low",
        agent_core::ToolKind::Read,
        vec![],
        Arc::new(BrowserScreenshotTool {
            browser: manager.clone(),
        }),
    )?;
    register_descriptor(
        agent,
        "browser_close",
        "Close the sticky browser tab for this session",
        "low",
        agent_core::ToolKind::Utility,
        vec![],
        Arc::new(BrowserCloseTool { browser: manager }),
    )?;
    Ok(())
}

pub(crate) async fn browser_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    if let Some(manager) = state.browser.as_ref() {
        return Ok(Json(manager.status_value()));
    }
    let runtime = crate::config_manager(&state)?
        .runtime_config()
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    let cfg = BrowserConfig::from_runtime(&runtime);
    let desktop = runtime
        .pointer("/sandbox/profile")
        .and_then(Value::as_str)
        .map(|profile| profile == "desktop")
        .unwrap_or(false);
    Ok(Json(status_from_config(&cfg, desktop)))
}

const SNAPSHOT_JS: &str = r#"(() => {
  const ATTR = 'data-danmo-ref';
  document.querySelectorAll('[' + ATTR + ']').forEach(el => el.removeAttribute(ATTR));
  const sel = [
    'a[href]', 'button', 'input', 'textarea', 'select',
    '[role="button"]', '[role="link"]', '[role="textbox"]', '[role="checkbox"]',
    '[role="radio"]', '[role="menuitem"]', '[role="tab"]', '[role="switch"]',
    '[contenteditable="true"]', '[onclick]'
  ].join(',');
  const nodes = [];
  let i = 0;
  const seen = new Set();
  for (const el of document.querySelectorAll(sel)) {
    if (!el || seen.has(el)) continue;
    const style = window.getComputedStyle(el);
    if (style && (style.visibility === 'hidden' || style.display === 'none')) continue;
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) continue;
    seen.add(el);
    i += 1;
    const ref = 'e' + i;
    el.setAttribute(ATTR, ref);
    let role = (el.getAttribute('role') || el.tagName || 'element').toLowerCase();
    if (el.tagName === 'A') role = 'link';
    if (el.tagName === 'BUTTON') role = 'button';
    if (el.tagName === 'SELECT') role = 'combobox';
    if (el.tagName === 'TEXTAREA') role = 'textbox';
    if (el.tagName === 'INPUT') {
      const t = (el.type || 'text').toLowerCase();
      if (t === 'submit' || t === 'button') role = 'button';
      else if (t === 'checkbox') role = 'checkbox';
      else if (t === 'radio') role = 'radio';
      else role = 'textbox';
    }
    let name = (el.getAttribute('aria-label')
      || el.getAttribute('placeholder')
      || el.getAttribute('title')
      || el.getAttribute('name')
      || (el.innerText || el.textContent || '')).trim().replace(/\s+/g, ' ');
    if (name.length > 80) name = name.slice(0, 77) + '...';
    let value = '';
    if ('value' in el && el.value != null && String(el.value).length > 0) {
      value = String(el.value).slice(0, 80);
    }
    nodes.push({ ref, role, name, value });
    if (nodes.length >= 80) break;
  }
  return JSON.stringify({
    url: location.href,
    title: document.title || '',
    nodes
  });
})()"#;

fn live_counts() -> &'static StdMutex<HashMap<String, usize>> {
    static COUNTS: OnceLock<StdMutex<HashMap<String, usize>>> = OnceLock::new();
    COUNTS.get_or_init(|| StdMutex::new(HashMap::new()))
}

struct LiveViewerGuard {
    session_id: String,
}

impl LiveViewerGuard {
    fn acquire(session_id: &str) -> Option<Self> {
        let mut counts = live_counts().lock().expect("browser live counts lock");
        let count = counts.entry(session_id.to_string()).or_insert(0);
        if *count >= 4 {
            return None;
        }
        *count += 1;
        Some(Self {
            session_id: session_id.to_string(),
        })
    }
}

impl Drop for LiveViewerGuard {
    fn drop(&mut self) {
        if let Ok(mut counts) = live_counts().lock() {
            if let Some(count) = counts.get_mut(&self.session_id) {
                if *count > 1 {
                    *count -= 1;
                } else {
                    counts.remove(&self.session_id);
                }
            }
        }
    }
}

fn live_error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

async fn send_live_status(
    socket: &mut WebSocket,
    session_id: &str,
    state: &str,
    url: &str,
    title: &str,
    error: &str,
) -> Result<(), ()> {
    let mut map = serde_json::Map::new();
    map.insert("type".into(), json!("status"));
    map.insert("sessionId".into(), json!(session_id));
    map.insert("state".into(), json!(state));
    if !url.is_empty() {
        map.insert("url".into(), json!(url));
    }
    if !title.is_empty() {
        map.insert("title".into(), json!(title));
    }
    if !error.is_empty() {
        map.insert("error".into(), json!(error));
    }
    socket
        .send(WsMessage::Text(Value::Object(map).to_string().into()))
        .await
        .map_err(|_| ())
}

async fn send_live_close(socket: &mut WebSocket, reason: &str) {
    let _ = socket
        .send(WsMessage::Close(Some(CloseFrame {
            code: 1000,
            reason: Utf8Bytes::from(reason.to_string()),
        })))
        .await;
}

async fn run_live_socket(mut socket: WebSocket, browser: BrowserManager, session_id: String) {
    let mut rx = match browser.watch_page(&session_id).await {
        Ok(rx) => rx,
        Err(error) => {
            if let Some(last) = browser.last_frame(&session_id).await {
                let _ = send_live_status(
                    &mut socket,
                    &session_id,
                    "closed",
                    &last.url,
                    &last.title,
                    "",
                )
                .await;
                if let Some(frame) = last.frame {
                    let _ = socket.send(WsMessage::Binary(frame.into())).await;
                }
                send_live_close(&mut socket, "page closed").await;
            } else {
                let state = if error == "browser page not found for session"
                    || error == "browser page is closed"
                {
                    "closed"
                } else {
                    "error"
                };
                let _ = send_live_status(&mut socket, &session_id, state, "", "", &error).await;
                send_live_close(&mut socket, state).await;
            }
            return;
        }
    };
    if send_live_status(&mut socket, &session_id, "connecting", "", "", "")
        .await
        .is_err()
    {
        return;
    }
    let (mut last_url, mut last_title) = browser
        .page_status(&session_id)
        .await
        .unwrap_or_else(|| (String::new(), String::new()));
    if send_live_status(&mut socket, &session_id, "live", &last_url, &last_title, "")
        .await
        .is_err()
    {
        return;
    }
    if let Some(frame) = browser.latest_frame(&session_id).await {
        if !frame.is_empty() && socket.send(WsMessage::Binary(frame.into())).await.is_err() {
            return;
        }
    }
    loop {
        tokio::select! {
            event = rx.recv() => {
                let event = match event {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = send_live_status(&mut socket, &session_id, "closed", "", "", "").await;
                        send_live_close(&mut socket, "page closed").await;
                        return;
                    }
                };
                if event.state == "closed" {
                    let _ = send_live_status(&mut socket, &session_id, "closed", "", "", "").await;
                    send_live_close(&mut socket, "page closed").await;
                    return;
                }
                if event.state == "error" {
                    let _ = send_live_status(&mut socket, &session_id, "error", &event.url, &event.title, &event.error).await;
                    send_live_close(&mut socket, "error").await;
                    return;
                }
                if let Some(frame) = event.frame {
                    if !frame.is_empty()
                        && socket.send(WsMessage::Binary(frame.into())).await.is_err()
                    {
                        return;
                    }
                } else {
                    last_url = event.url;
                    last_title = event.title;
                    if send_live_status(&mut socket, &session_id, "live", &last_url, &last_title, "").await.is_err() {
                        return;
                    }
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    None => return,
                    Some(Err(_)) => return,
                    Some(Ok(WsMessage::Close(_))) => return,
                    _ => {}
                }
            }
        }
    }
}

pub(crate) async fn session_browser_live(
    State(state): State<crate::AppState>,
    AxumPath(session_id): AxumPath<String>,
    request: axum::extract::Request,
) -> Response {
    let Ok(manager) = crate::product_manager(&state) else {
        return live_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "session manager unavailable",
        );
    };
    if manager.get_session(&session_id).is_err() {
        return live_error_response(StatusCode::NOT_FOUND, "session not found");
    }
    let Some(browser) = state.browser.clone() else {
        return live_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "browser live view unavailable",
        );
    };
    let Some(guard) = LiveViewerGuard::acquire(&session_id) else {
        return live_error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "too many browser live viewers",
        );
    };
    let (mut parts, _) = request.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    ws.on_upgrade(move |socket| async move {
        let _guard = guard;
        run_live_socket(socket, browser, session_id).await;
    })
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_probe_rules() {
        let disabled = BrowserConfig {
            enabled: false,
            executable_path: String::new(),
            cdp_url: String::new(),
        };
        let status = status_from_config(&disabled, false);
        assert_eq!(status["available"], false);
        assert_eq!(status["degradedReason"], "browser disabled in config");
        let attach = BrowserConfig {
            enabled: true,
            executable_path: String::new(),
            cdp_url: "http://127.0.0.1:9333".into(),
        };
        let status = status_from_config(&attach, false);
        assert_eq!(status["available"], true);
        assert_eq!(status["mode"], "attach");
        assert_eq!(status["engine"], "cdp");
        assert_eq!(status["path"], "http://127.0.0.1:9333");
        let desktop = status_from_config(
            &BrowserConfig {
                enabled: true,
                executable_path: String::new(),
                cdp_url: String::new(),
            },
            true,
        );
        assert_eq!(desktop["engine"], "cdp-sandbox");
        assert_eq!(desktop["path"], DEFAULT_CDP_URL);
    }

    #[tokio::test]
    async fn browser_launch_navigate_act_screenshot_and_close_with_local_chrome() {
        if discover_browser().is_none() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let manager = BrowserManager::new(config, None);
        let page = manager.acquire_page("session-browser-test").await.unwrap();
        let mut live_rx = manager.watch_page("session-browser-test").await.unwrap();
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/app"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_raw(
                    r#"<html><head><title>Browser Test</title></head><body><button aria-label="Go" onclick="document.getElementById('out').textContent='clicked'">Go</button><input name="field" placeholder="Name" /><div id="out">init</div></body></html>"#,
                    "text/html",
                ),
            )
            .mount(&server)
            .await;
        let result = page
            .navigate(
                &format!("{}/app", server.uri()),
                "load",
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        assert_eq!(result.title, "Browser Test");
        assert!(
            result.snapshot.contains("button \"Go\""),
            "{}",
            result.snapshot
        );
        assert!(
            result.snapshot.contains("textbox \"Name\""),
            "{}",
            result.snapshot
        );
        let click = page
            .act(&json!({"action":"click","ref":"e1"}))
            .await
            .unwrap();
        assert!(click.snapshot.contains("button \"Go\""));
        let frame = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match live_rx.recv().await {
                    Ok(event) => {
                        if let Some(frame) = event.frame {
                            if !frame.is_empty() {
                                return Some(frame);
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        })
        .await
        .unwrap()
        .expect("screencast frame");
        assert_eq!(&frame[..2], &[0xff, 0xd8]);
        let typed = page
            .act(&json!({"action":"type","ref":"e2","text":"hello"}))
            .await
            .unwrap();
        assert!(
            typed.snapshot.contains("value=\"hello\""),
            "{}",
            typed.snapshot
        );
        let scroll = page
            .act(&json!({"action":"scroll","direction":"down","amount":100}))
            .await
            .unwrap();
        assert_eq!(scroll.title, "Browser Test");
        let png = page.screenshot(false).await.unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let html = page
            .evaluate("document.getElementById('out').textContent")
            .await
            .unwrap();
        assert_eq!(html.as_str(), Some("clicked"));
        let page2 = manager.acquire_page("session-browser-idle").await.unwrap();
        *page2.last_used.lock().unwrap() = std::time::Instant::now() - Duration::from_secs(16 * 60);
        manager.sweep_idle_pages().await;
        assert!(!manager
            .inner
            .pages
            .lock()
            .await
            .contains_key("session-browser-idle"));
        manager.close_page("session-browser-test").await.unwrap();
        assert!(manager.inner.pages.lock().await.is_empty());
        let last = manager.last_frame("session-browser-test").await.unwrap();
        assert_eq!(last.state, "closed");
    }
}
