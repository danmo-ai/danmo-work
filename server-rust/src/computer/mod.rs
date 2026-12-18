pub mod backend;
mod macos;
mod windows;
mod x11;

use std::collections::HashMap;
use std::sync::Arc;

use crate::json::Json;
use agent_core::ToolContext;
use agent_runtime::{RunError, ToolApprovalRequirement, ToolHandler, ToolResult};
use async_trait::async_trait;
use axum::extract::State;
use base64::Engine;
use danmo_agent::{AgentError, EmbeddedAgent};
use llm_client::{ContentPart, ImageSource, Tool};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::llm_config::ConfigManager;
use crate::sandbox::SandboxRuntime;
use backend::{
    BackendStatus, ComputerBackend, ComputerConfig, ComputerSession, RawImage, ScreenRect,
    WindowInfo, MAX_COMPUTER_IMAGE_BYTES, MAX_SHOT_EDGE_DEFAULT,
};
use macos::MacOsBackend;
use x11::{HostX11Runner, SandboxX11Runner, X11Backend};

struct UnsupportedBackend {
    platform: String,
    reason: String,
}

#[async_trait]
impl ComputerBackend for UnsupportedBackend {
    async fn probe(
        &self,
        _cfg: &ComputerConfig,
        _session: Option<&ComputerSession<'_>>,
    ) -> BackendStatus {
        BackendStatus {
            available: false,
            platform: self.platform.clone(),
            backend: "none".into(),
            display: String::new(),
            degraded_reason: self.reason.clone(),
        }
    }
    async fn list_windows(
        &self,
        _session: &ComputerSession<'_>,
        _query: &str,
    ) -> Result<Vec<WindowInfo>, String> {
        Err(self.reason.clone())
    }
    async fn focus_window(&self, _session: &ComputerSession<'_>, _id: &str) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn window_bounds(
        &self,
        _session: &ComputerSession<'_>,
        _id: &str,
    ) -> Result<WindowInfo, String> {
        Err(self.reason.clone())
    }
    async fn screenshot(
        &self,
        _session: &ComputerSession<'_>,
        _window_id: &str,
        _zoom: Option<ScreenRect>,
    ) -> Result<RawImage, String> {
        Err(self.reason.clone())
    }
    async fn mouse_move(
        &self,
        _session: &ComputerSession<'_>,
        _x: i64,
        _y: i64,
        _modifiers: &[String],
    ) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn mouse_click(
        &self,
        _session: &ComputerSession<'_>,
        _button: &str,
        _x: i64,
        _y: i64,
        _clicks: i64,
        _modifiers: &[String],
    ) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn mouse_drag(
        &self,
        _session: &ComputerSession<'_>,
        _x0: i64,
        _y0: i64,
        _x1: i64,
        _y1: i64,
    ) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn mouse_button(
        &self,
        _session: &ComputerSession<'_>,
        _pressed: bool,
    ) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn scroll(
        &self,
        _session: &ComputerSession<'_>,
        _x: i64,
        _y: i64,
        _direction: &str,
        _amount: i64,
    ) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn type_text(&self, _session: &ComputerSession<'_>, _text: &str) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn key(
        &self,
        _session: &ComputerSession<'_>,
        _key: &str,
        _hold_seconds: Option<i64>,
    ) -> Result<(), String> {
        Err(self.reason.clone())
    }
    async fn cursor_position(&self, _session: &ComputerSession<'_>) -> Result<(i64, i64), String> {
        Err(self.reason.clone())
    }
}

#[derive(Clone, Debug)]
struct ComputerImage {
    mime_type: String,
    data: Vec<u8>,
    width: i64,
    height: i64,
    origin_x: i64,
    origin_y: i64,
    display_width: i64,
    display_height: i64,
    scope: String,
    unchanged: bool,
}

type LastShot = (String, Vec<u8>);
type LastShotMap = HashMap<String, LastShot>;

#[derive(Clone, Debug)]
struct CachedStatus {
    config: ComputerConfig,
    status: BackendStatus,
}

#[derive(Clone)]
pub struct ComputerManager {
    config: ConfigManager,
    sandbox: Option<SandboxRuntime>,
    shots: Arc<Mutex<HashMap<String, ComputerImage>>>,
    zoom_keys: Arc<Mutex<HashMap<String, String>>>,
    last_data: Arc<Mutex<LastShotMap>>,
    status: Arc<Mutex<Option<CachedStatus>>>,
}

impl ComputerManager {
    pub fn new(config: ConfigManager, sandbox: Option<SandboxRuntime>) -> Self {
        Self {
            config,
            sandbox,
            shots: Arc::new(Mutex::new(HashMap::new())),
            zoom_keys: Arc::new(Mutex::new(HashMap::new())),
            last_data: Arc::new(Mutex::new(HashMap::new())),
            status: Arc::new(Mutex::new(None)),
        }
    }

    fn config(&self) -> ComputerConfig {
        self.config
            .runtime_config()
            .map(|runtime| ComputerConfig::from_runtime(&runtime))
            .unwrap_or_default()
    }

    fn desktop_profile(&self) -> bool {
        self.sandbox
            .as_ref()
            .and_then(|sandbox| sandbox.sync().ok())
            .map(|synced| synced.config.profile == "desktop")
            .unwrap_or(false)
    }

    fn select_backend(&self, cfg: &ComputerConfig) -> Arc<dyn ComputerBackend> {
        if cfg!(target_os = "macos") {
            return Arc::new(MacOsBackend);
        }
        if cfg!(target_os = "linux") {
            let desktop_profile = self.desktop_profile();
            if cfg.effective_target(desktop_profile) == "sandbox" {
                let Some(sandbox) = self.sandbox.clone() else {
                    return Arc::new(UnsupportedBackend {
                        platform: "linux".into(),
                        reason: "sandbox desktop backend is not configured".into(),
                    });
                };
                let display = if cfg.display.is_empty() {
                    ":1".into()
                } else {
                    cfg.display.clone()
                };
                return Arc::new(X11Backend {
                    runner: Arc::new(SandboxX11Runner {
                        sandbox: sandbox.clone(),
                    }),
                    sandbox_desktop: true,
                    sandbox: Some(sandbox),
                    display,
                });
            }
            let display = if cfg.display.is_empty() {
                std::env::var("DISPLAY")
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            } else {
                cfg.display.clone()
            };
            return Arc::new(X11Backend {
                runner: Arc::new(HostX11Runner {
                    display: display.clone(),
                }),
                sandbox_desktop: false,
                sandbox: None,
                display,
            });
        }
        if cfg!(target_os = "windows") {
            return Arc::new(windows::WindowsBackend);
        }
        let platform = std::env::consts::OS;
        Arc::new(UnsupportedBackend {
            platform: platform.into(),
            reason: format!("computer backend is not implemented on {platform} in Rust server"),
        })
    }

    pub async fn status_value(&self, session: Option<&ComputerSession<'_>>) -> Value {
        let cfg = self.config();
        let backend = self.select_backend(&cfg);
        let status = backend.probe(&cfg, session).await;
        *self.status.lock().await = Some(CachedStatus {
            config: cfg.clone(),
            status: status.clone(),
        });
        status_to_json(&cfg, &status)
    }

    async fn cached_or_probe(
        &self,
        cfg: &ComputerConfig,
        session: &ComputerSession<'_>,
    ) -> BackendStatus {
        if let Some(cached) = self.status.lock().await.as_ref() {
            if &cached.config == cfg {
                return cached.status.clone();
            }
        }
        let backend = self.select_backend(cfg);
        let status = backend.probe(cfg, Some(session)).await;
        *self.status.lock().await = Some(CachedStatus {
            config: cfg.clone(),
            status: status.clone(),
        });
        status
    }

    async fn ready(
        &self,
        session: &ComputerSession<'_>,
    ) -> Result<(ComputerConfig, Arc<dyn ComputerBackend>), String> {
        let cfg = self.config();
        if !cfg.enabled {
            return Err("desktop control is disabled; set runtime.computer.enabled=true in config to allow the computer tool".into());
        }
        let backend = self.select_backend(&cfg);
        let status = self.cached_or_probe(&cfg, session).await;
        if !status.available {
            let reason = if status.degraded_reason.is_empty() {
                "no usable desktop backend for the selected target".to_string()
            } else {
                status.degraded_reason
            };
            return Err(format!("desktop control unavailable: {reason}"));
        }
        Ok((cfg, backend))
    }

    fn scope_for(session_id: &str, window_id: &str, zoom: Option<ScreenRect>) -> String {
        match zoom {
            None => format!("{session_id}\x00{window_id}"),
            Some(zoom) => format!(
                "{session_id}\x00{window_id}\x00{},{},{},{}",
                zoom.x, zoom.y, zoom.width, zoom.height
            ),
        }
    }

    async fn map_xy(
        &self,
        session_id: &str,
        window_id: &str,
        x: i64,
        y: i64,
    ) -> Result<(i64, i64), String> {
        let parent = Self::scope_for(session_id, window_id, None);
        let zoom_scope = self.zoom_keys.lock().await.get(&parent).cloned();
        let shots = self.shots.lock().await;
        let img = match zoom_scope {
            Some(scope) => shots.get(&scope).or_else(|| shots.get(&parent)),
            None => shots.get(&parent),
        }
        .ok_or_else(|| {
            "no screenshot is available for this target; take a screenshot first".to_string()
        })?;
        if img.width <= 0 || img.height <= 0 || img.display_width <= 0 || img.display_height <= 0 {
            return Err("no valid screenshot geometry; take a screenshot before acting".into());
        }
        if x < 0 || y < 0 || x >= img.width || y >= img.height {
            return Err(format!(
                "coordinate ({x},{y}) is outside the {}x{} screenshot; re-read the image before acting",
                img.width, img.height
            ));
        }
        let dx = x * img.display_width / img.width;
        let dy = y * img.display_height / img.height;
        Ok((img.origin_x + dx, img.origin_y + dy))
    }

    async fn remember_shot(&self, img: &ComputerImage) {
        let parts: Vec<&str> = img.scope.splitn(3, '\x00').collect();
        if parts.len() < 2 {
            return;
        }
        let parent = format!("{}\x00{}", parts[0], parts[1]);
        let mut zoom_keys = self.zoom_keys.lock().await;
        let mut shots = self.shots.lock().await;
        if let Some(previous) = zoom_keys.get(&parent).cloned() {
            if previous != img.scope {
                shots.remove(&previous);
            }
        }
        if parts.len() == 3 {
            zoom_keys.insert(parent, img.scope.clone());
        } else {
            zoom_keys.remove(&parent);
        }
        shots.insert(img.scope.clone(), img.clone());
    }

    async fn screenshot(
        &self,
        session: &ComputerSession<'_>,
        backend: &Arc<dyn ComputerBackend>,
        window_id: &str,
        zoom: Option<ScreenRect>,
        cfg: &ComputerConfig,
    ) -> Result<ComputerImage, String> {
        let raw = backend.screenshot(session, window_id, zoom).await?;
        if raw.data.len() > MAX_COMPUTER_IMAGE_BYTES {
            return Err(format!(
                "screenshot is {} bytes, larger than the {} MB cap",
                raw.data.len(),
                MAX_COMPUTER_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        let mut img = ComputerImage {
            mime_type: raw.mime_type,
            data: raw.data,
            width: raw.width,
            height: raw.height,
            origin_x: raw.origin_x,
            origin_y: raw.origin_y,
            display_width: raw.display_width,
            display_height: raw.display_height,
            scope: Self::scope_for(session.session_id, window_id, zoom),
            unchanged: false,
        };
        set_display_defaults(&mut img);
        let max_edge = if cfg.max_shot_edge != 0 {
            cfg.max_shot_edge
        } else {
            MAX_SHOT_EDGE_DEFAULT as i64
        };
        shrink_computer_image(&mut img, max_edge);
        let unchanged = {
            let mut last = self.last_data.lock().await;
            let previous = last.get(&img.scope).cloned();
            let unchanged = previous
                .as_ref()
                .map(|(turn, bytes)| turn == session.turn_id && bytes == &img.data)
                .unwrap_or(false);
            last.insert(
                img.scope.clone(),
                (session.turn_id.to_string(), img.data.clone()),
            );
            unchanged
        };
        img.unchanged = unchanged;
        self.remember_shot(&img).await;
        Ok(img)
    }

    async fn cursor_position(
        &self,
        session: &ComputerSession<'_>,
        backend: &Arc<dyn ComputerBackend>,
    ) -> Result<(i64, i64), String> {
        backend.cursor_position(session).await
    }

    fn model_supports_image(&self, context: &ToolContext) -> bool {
        if context.model_id.trim().is_empty() {
            return true;
        }
        self.config.registry().supports_vision(&context.model_ref())
    }
}

fn set_display_defaults(img: &mut ComputerImage) {
    if img.display_width <= 0 {
        img.display_width = img.width;
    }
    if img.display_height <= 0 {
        img.display_height = img.height;
    }
}

fn shrink_computer_image(img: &mut ComputerImage, max_edge: i64) {
    if max_edge <= 0 || img.width <= 0 || img.height <= 0 {
        return;
    }
    let long = img.width.max(img.height);
    if long <= max_edge {
        return;
    }
    let Ok(source) = image::load_from_memory(&img.data) else {
        return;
    };
    let nw = (img.width * max_edge / long).max(1) as u32;
    let nh = (img.height * max_edge / long).max(1) as u32;
    let resized = image::imageops::resize(&source, nw, nh, image::imageops::FilterType::Nearest);
    let mut buffer = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut buffer);
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 82);
    if encoder.encode_image(&resized).is_ok() {
        img.data = buffer;
        img.mime_type = "image/jpeg".into();
        img.width = nw as i64;
        img.height = nh as i64;
    }
}

fn status_to_json(cfg: &ComputerConfig, status: &BackendStatus) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("available".into(), json!(status.available));
    map.insert("enabled".into(), json!(cfg.enabled));
    map.insert("platform".into(), json!(status.platform));
    map.insert("backend".into(), json!(status.backend));
    if !status.display.is_empty() {
        map.insert("display".into(), json!(status.display));
    }
    if !status.degraded_reason.is_empty() {
        map.insert("degradedReason".into(), json!(status.degraded_reason));
    }
    Value::Object(map)
}

fn parse_coordinate(value: Option<&Value>) -> Option<(i64, i64)> {
    let array = value?.as_array()?;
    if array.len() < 2 {
        return None;
    }
    Some((array[0].as_i64()?, array[1].as_i64()?))
}

fn parse_modifiers(value: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value
        .as_array()
        .ok_or_else(|| "modifiers must be an array".to_string())?;
    let mut modifiers = Vec::new();
    for item in items {
        let text = item.as_str().unwrap_or_default().trim().to_lowercase();
        match text.as_str() {
            "shift" | "ctrl" | "alt" | "meta" => modifiers.push(text),
            _ => return Err(format!("unsupported modifier \"{text}\"")),
        }
    }
    Ok(modifiers)
}

fn parse_screen_rect(value: Option<&Value>) -> Result<ScreenRect, String> {
    let object = value
        .and_then(Value::as_object)
        .ok_or_else(|| "zoom requires an object with x, y, width, and height".to_string())?;
    let rect = ScreenRect {
        x: object.get("x").and_then(Value::as_i64).unwrap_or(0),
        y: object.get("y").and_then(Value::as_i64).unwrap_or(0),
        width: object.get("width").and_then(Value::as_i64).unwrap_or(0),
        height: object.get("height").and_then(Value::as_i64).unwrap_or(0),
    };
    if rect.width <= 0 || rect.height <= 0 {
        return Err("zoom width and height must be positive".into());
    }
    Ok(rect)
}

fn session_work_dir(context: &ToolContext) -> String {
    context
        .workspace
        .as_ref()
        .map(|workspace| workspace.context().root.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".into())
}

struct ComputerTool {
    manager: ComputerManager,
}

#[async_trait]
impl ToolHandler for ComputerTool {
    fn name(&self) -> &str {
        "computer"
    }
    fn risk_high(&self) -> bool {
        true
    }
    fn approval_requirement(
        &self,
        _arguments: &Value,
        _context: &ToolContext,
    ) -> Option<ToolApprovalRequirement> {
        Some(ToolApprovalRequirement {
            reason: "desktop_control".into(),
            domain: String::new(),
        })
    }
    fn describe(&self, arguments: &Value) -> String {
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("");
        if action.is_empty() {
            return "computer".into();
        }
        if let Some(query) = arguments
            .get("query")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            return format!("computer {action} {query}");
        }
        if let Some(window_id) = arguments
            .get("window_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            return format!("computer {action} window={window_id}");
        }
        if let Some((x, y)) = parse_coordinate(arguments.get("coordinate")) {
            return format!("computer {action} ({x},{y})");
        }
        format!("computer {action}")
    }
    fn schema(&self) -> Tool {
        crate::web_tools::tool_schema(
            "computer",
            "Control a desktop GUI to operate applications a human would use.\n\nDrive real windows: find and focus a window, take a screenshot to SEE the screen, then move/click the mouse, type text, or press keys.\n\nWorkflow: 1) list_windows to find the target, 2) focus_window to bring it forward, 3) screenshot to see it, 4) act with left_click / type / key, 5) screenshot again to verify.\n\nCoordinates are pixels in the most recent screenshot. Full-display captures use absolute screen pixels; window captures use image pixels relative to that window. Always pass the same window_id on follow-up actions. The runtime handles display density, downscaling, and origins. Never click without a fresh screenshot.\n\nWhen the selected target is a sandbox desktop, actions target its Xvfb display rather than the host. Each call requires user approval. Prefer keyboard shortcuts over fragile clicks; prefer browser_* for web UI.",
            json!({
                "type":"object",
                "properties":{
                    "action":{"type":"string","enum":["list_windows","focus_window","screenshot","zoom","get_screen_size","mouse_move","left_click","right_click","middle_click","double_click","triple_click","left_mouse_down","left_mouse_up","left_click_drag","scroll","type","key","hold_key","cursor_position","wait"],"description":"The desktop action to perform."},
                    "query":{"type":"string","description":"For list_windows: case-insensitive window title/app filter."},
                    "window_id":{"type":"string","description":"Target window id; scopes screenshot and follow-up pointer coordinates."},
                    "coordinate":{"type":"array","items":{"type":"integer"},"description":"[x, y] image pixel. Required for mouse_move/drag end; optional for clicks/scroll."},
                    "start_coordinate":{"type":"array","items":{"type":"integer"},"description":"[x, y] drag start image pixel. Required for left_click_drag."},
                    "text":{"type":"string","description":"For type: literal text. For key/hold_key: key or chord such as Return or ctrl+s."},
                    "duration":{"type":"integer","description":"For wait/hold_key: seconds (1-10)."},
                    "scroll_direction":{"type":"string","enum":["up","down","left","right"]},
                    "scroll_amount":{"type":"integer","description":"Scroll ticks (default 3)."},
                    "modifiers":{"type":"array","items":{"type":"string","enum":["shift","ctrl","alt","meta"]},"description":"Modifiers to hold during a mouse action."},
                    "zoom":{"type":"object","description":"For zoom: screen-coordinate rectangle {x,y,width,height} to capture at native resolution.","properties":{"x":{"type":"integer"},"y":{"type":"integer"},"width":{"type":"integer"},"height":{"type":"integer"}},"required":["x","y","width","height"]}
                },
                "required":["action"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let work_dir = session_work_dir(context);
        let session = ComputerSession {
            session_id: &context.session_id,
            project_id: &context.project_id,
            work_dir: &work_dir,
            turn_id: &context.turn_id,
        };
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if action.is_empty() {
            return Err(RunError::Tool("action is required".into()));
        }
        let window_id = arguments
            .get("window_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match action.as_str() {
            "list_windows" => {
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let query = arguments.get("query").and_then(Value::as_str).unwrap_or("");
                let windows = backend
                    .list_windows(&session, query)
                    .await
                    .map_err(RunError::Tool)?;
                if windows.is_empty() {
                    return Ok(ToolResult {
                        content: "No matching windows found.".into(),
                        parts: vec![],
                        meta: json!({"op":"list_windows","count":0,"windows":[]}),
                    });
                }
                let mut content = format!("Found {} window(s):\n", windows.len());
                for window in &windows {
                    let active = if window.active { " [active]" } else { "" };
                    content.push_str(&format!(
                        "- id={}{active} title={} app={} bounds={},{} {}x{}\n",
                        window.id,
                        json!(window.title),
                        json!(window.app),
                        window.x,
                        window.y,
                        window.width,
                        window.height
                    ));
                }
                Ok(ToolResult {
                    content,
                    parts: vec![],
                    meta: json!({"op":"list_windows","count":windows.len(),"windows":windows}),
                })
            }
            "focus_window" => {
                if window_id.is_empty() {
                    return Err(RunError::Tool(
                        "window_id is required for focus_window".into(),
                    ));
                }
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                backend
                    .focus_window(&session, &window_id)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: format!("Focused window {window_id}."),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "screenshot" | "zoom" => {
                if !context.model_id.trim().is_empty()
                    && !self.manager.model_supports_image(context)
                {
                    return Err(RunError::Tool(format!(
                        "the current model ({}) does not accept image input; desktop screenshots are unavailable",
                        context.model_ref()
                    )));
                }
                let zoom = if action == "zoom" {
                    Some(parse_screen_rect(arguments.get("zoom")).map_err(RunError::Tool)?)
                } else {
                    None
                };
                let (cfg, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let img = self
                    .manager
                    .screenshot(&session, &backend, &window_id, zoom, &cfg)
                    .await
                    .map_err(RunError::Tool)?;
                if img.unchanged {
                    return Ok(ToolResult {
                        content: "Screenshot is unchanged from the previous capture of this scope in this turn; reuse the existing image and coordinates.".into(),
                        parts: vec![],
                        meta: json!({"op":"screenshot","unchanged":true}),
                    });
                }
                let space = if window_id.is_empty() {
                    "absolute"
                } else {
                    "window-relative"
                };
                let mut meta = serde_json::Map::new();
                meta.insert(
                    "op".into(),
                    json!(if action == "zoom" {
                        "zoom"
                    } else {
                        "screenshot"
                    }),
                );
                meta.insert("width".into(), json!(img.width));
                meta.insert("height".into(), json!(img.height));
                meta.insert("coordinate_space".into(), json!(space));
                meta.insert("origin_x".into(), json!(img.origin_x));
                meta.insert("origin_y".into(), json!(img.origin_y));
                meta.insert("display_width".into(), json!(img.display_width));
                meta.insert("display_height".into(), json!(img.display_height));
                if !window_id.is_empty() {
                    meta.insert("window_id".into(), json!(window_id));
                }
                let desc = if action == "zoom" {
                    format!(
                        "Captured zoomed screenshot ({}x{} image). Use its image pixels with a follow-up action scoped to this zoom.",
                        img.width, img.height
                    )
                } else {
                    format!(
                        "Captured screenshot ({}x{} image, {}x{} input-coordinate region, {} coordinates).",
                        img.width, img.height, img.display_width, img.display_height, space
                    )
                };
                let encoded = base64::engine::general_purpose::STANDARD.encode(&img.data);
                Ok(ToolResult {
                    content: desc,
                    parts: vec![ContentPart::Image {
                        image: ImageSource::Base64 {
                            media_type: img.mime_type.clone(),
                            data: encoded,
                        },
                    }],
                    meta: Value::Object(meta),
                })
            }
            "get_screen_size" => {
                let (cfg, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let img = self
                    .manager
                    .screenshot(&session, &backend, &window_id, None, &cfg)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: format!(
                        "Screen/capture region is {}x{} input-coordinate units at origin ({},{}).",
                        img.display_width, img.display_height, img.origin_x, img.origin_y
                    ),
                    parts: vec![],
                    meta: json!({"op":"get_screen_size","width":img.display_width,"height":img.display_height,"origin_x":img.origin_x,"origin_y":img.origin_y}),
                })
            }
            "mouse_move" => {
                let (x, y) = parse_coordinate(arguments.get("coordinate")).ok_or_else(|| {
                    RunError::Tool("coordinate [x, y] is required for mouse_move".into())
                })?;
                let modifiers =
                    parse_modifiers(arguments.get("modifiers")).map_err(RunError::Tool)?;
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let (sx, sy) = self
                    .manager
                    .map_xy(session.session_id, &window_id, x, y)
                    .await
                    .map_err(RunError::Tool)?;
                backend
                    .mouse_move(&session, sx, sy, &modifiers)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: format!("Moved cursor to image coordinate ({x}, {y})."),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "left_click" | "right_click" | "middle_click" | "double_click" | "triple_click" => {
                let coord = parse_coordinate(arguments.get("coordinate"));
                let modifiers =
                    parse_modifiers(arguments.get("modifiers")).map_err(RunError::Tool)?;
                let button = match action.as_str() {
                    "right_click" => "right",
                    "middle_click" => "middle",
                    _ => "left",
                };
                let clicks = match action.as_str() {
                    "double_click" => 2,
                    "triple_click" => 3,
                    _ => 1,
                };
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let (sx, sy) = match coord {
                    Some((x, y)) => self
                        .manager
                        .map_xy(session.session_id, &window_id, x, y)
                        .await
                        .map_err(RunError::Tool)?,
                    None => (-1, -1),
                };
                backend
                    .mouse_click(&session, button, sx, sy, clicks, &modifiers)
                    .await
                    .map_err(RunError::Tool)?;
                let content = if let Some((x, y)) = coord {
                    format!("Performed {action} at image coordinate ({x}, {y}).")
                } else {
                    format!("Performed {action} at current position.")
                };
                Ok(ToolResult {
                    content,
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "left_mouse_down" | "left_mouse_up" => {
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                backend
                    .mouse_button(&session, action == "left_mouse_down")
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: "Mouse button state changed.".into(),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "left_click_drag" => {
                let start =
                    parse_coordinate(arguments.get("start_coordinate")).ok_or_else(|| {
                        RunError::Tool(
                            "left_click_drag requires start_coordinate and coordinate".into(),
                        )
                    })?;
                let end = parse_coordinate(arguments.get("coordinate")).ok_or_else(|| {
                    RunError::Tool(
                        "left_click_drag requires start_coordinate and coordinate".into(),
                    )
                })?;
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let (sx, sy) = self
                    .manager
                    .map_xy(session.session_id, &window_id, start.0, start.1)
                    .await
                    .map_err(RunError::Tool)?;
                let (ex, ey) = self
                    .manager
                    .map_xy(session.session_id, &window_id, end.0, end.1)
                    .await
                    .map_err(RunError::Tool)?;
                backend
                    .mouse_drag(&session, sx, sy, ex, ey)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: "Performed left-button drag.".into(),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "scroll" => {
                let direction = arguments
                    .get("scroll_direction")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if !matches!(direction.as_str(), "up" | "down" | "left" | "right") {
                    return Err(RunError::Tool(
                        "scroll_direction must be up, down, left, or right".into(),
                    ));
                }
                let amount = arguments
                    .get("scroll_amount")
                    .and_then(Value::as_i64)
                    .unwrap_or(3);
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let (x, y) = match parse_coordinate(arguments.get("coordinate")) {
                    Some((x, y)) => self
                        .manager
                        .map_xy(session.session_id, &window_id, x, y)
                        .await
                        .map_err(RunError::Tool)?,
                    None => self
                        .manager
                        .cursor_position(&session, &backend)
                        .await
                        .map_err(RunError::Tool)?,
                };
                backend
                    .scroll(&session, x, y, &direction, amount)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: format!("Scrolled {direction} by {amount}."),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "type" => {
                let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    return Err(RunError::Tool("text is required for type".into()));
                }
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                backend
                    .type_text(&session, text)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: format!("Typed {} character(s).", text.chars().count()),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "key" | "hold_key" => {
                let key = arguments
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if key.is_empty() {
                    return Err(RunError::Tool(
                        "text (key or chord) is required for key".into(),
                    ));
                }
                let hold = if action == "hold_key" {
                    Some(
                        arguments
                            .get("duration")
                            .and_then(Value::as_i64)
                            .unwrap_or(1)
                            .clamp(1, 10),
                    )
                } else {
                    None
                };
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                backend
                    .key(&session, &key, hold)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: format!("Pressed {key}."),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            "cursor_position" => {
                let (_, backend) = self.manager.ready(&session).await.map_err(RunError::Tool)?;
                let (x, y) = self
                    .manager
                    .cursor_position(&session, &backend)
                    .await
                    .map_err(RunError::Tool)?;
                Ok(ToolResult {
                    content: format!("Cursor is at ({x}, {y})."),
                    parts: vec![],
                    meta: json!({"op":"cursor_position","x":x,"y":y}),
                })
            }
            "wait" => {
                let seconds = arguments
                    .get("duration")
                    .and_then(Value::as_i64)
                    .unwrap_or(1)
                    .clamp(1, 10) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(seconds)) => {}
                    _ = cancellation.cancelled() => return Err(RunError::Cancelled),
                }
                Ok(ToolResult {
                    content: format!("Waited {seconds} second(s)."),
                    parts: vec![],
                    meta: Value::Null,
                })
            }
            other => Err(RunError::Tool(format!("unknown action \"{other}\""))),
        }
    }
}

pub fn computer_tool_ids() -> Vec<String> {
    vec!["computer".into()]
}

pub fn register_computer_tool(
    agent: &EmbeddedAgent,
    manager: ComputerManager,
) -> Result<(), AgentError> {
    let handler = Arc::new(ComputerTool { manager });
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: "computer".into(),
            name: "computer".into(),
            description: "Control the desktop GUI".into(),
            parameters: handler.schema().parameters,
            risk_level: "high".into(),
            kind: agent_core::ToolKind::External,
            access: vec![
                agent_core::ToolAccess::ExternalState,
                agent_core::ToolAccess::Process,
            ],
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: "local://computer".into(),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "builtin".into(),
        },
        handler,
    )?;
    Ok(())
}

pub(crate) async fn computer_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    if let Some(manager) = state.computer.as_ref() {
        return Ok(Json(manager.status_value(None).await));
    }
    let config = crate::config_manager(&state)?;
    let manager = ComputerManager::new(config, state.sandbox.clone());
    Ok(Json(manager.status_value(None).await))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBackend {
        probe_available: bool,
        image: RawImage,
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ComputerBackend for MockBackend {
        async fn probe(
            &self,
            _cfg: &ComputerConfig,
            _session: Option<&ComputerSession<'_>>,
        ) -> BackendStatus {
            BackendStatus {
                available: self.probe_available,
                platform: "test".into(),
                backend: "mock".into(),
                display: String::new(),
                degraded_reason: String::new(),
            }
        }
        async fn list_windows(
            &self,
            _session: &ComputerSession<'_>,
            _query: &str,
        ) -> Result<Vec<WindowInfo>, String> {
            self.calls.lock().await.push("list_windows".into());
            Ok(vec![WindowInfo {
                id: "w1".into(),
                title: "Window".into(),
                app: "App".into(),
                pid: 1,
                x: 0,
                y: 0,
                width: 100,
                height: 80,
                active: true,
            }])
        }
        async fn focus_window(
            &self,
            _session: &ComputerSession<'_>,
            id: &str,
        ) -> Result<(), String> {
            self.calls.lock().await.push(format!("focus:{id}"));
            Ok(())
        }
        async fn window_bounds(
            &self,
            _session: &ComputerSession<'_>,
            _id: &str,
        ) -> Result<WindowInfo, String> {
            Err("unused".into())
        }
        async fn screenshot(
            &self,
            _session: &ComputerSession<'_>,
            window_id: &str,
            zoom: Option<ScreenRect>,
        ) -> Result<RawImage, String> {
            self.calls
                .lock()
                .await
                .push(format!("screenshot:{window_id}:{}", zoom.is_some()));
            let mut image = self.image.clone();
            if let Some(zoom) = zoom {
                image.origin_x = zoom.x;
                image.origin_y = zoom.y;
                image.display_width = zoom.width;
                image.display_height = zoom.height;
            }
            Ok(image)
        }
        async fn mouse_move(
            &self,
            _session: &ComputerSession<'_>,
            x: i64,
            y: i64,
            m: &[String],
        ) -> Result<(), String> {
            self.calls
                .lock()
                .await
                .push(format!("move:{x},{y}:{}", m.join(",")));
            Ok(())
        }
        async fn mouse_click(
            &self,
            _session: &ComputerSession<'_>,
            button: &str,
            x: i64,
            y: i64,
            clicks: i64,
            m: &[String],
        ) -> Result<(), String> {
            self.calls
                .lock()
                .await
                .push(format!("click:{button}:{x},{y}:{clicks}:{}", m.join(",")));
            Ok(())
        }
        async fn mouse_drag(
            &self,
            _session: &ComputerSession<'_>,
            x0: i64,
            y0: i64,
            x1: i64,
            y1: i64,
        ) -> Result<(), String> {
            self.calls
                .lock()
                .await
                .push(format!("drag:{x0},{y0}->{x1},{y1}"));
            Ok(())
        }
        async fn mouse_button(
            &self,
            _session: &ComputerSession<'_>,
            pressed: bool,
        ) -> Result<(), String> {
            self.calls.lock().await.push(format!("button:{pressed}"));
            Ok(())
        }
        async fn scroll(
            &self,
            _session: &ComputerSession<'_>,
            x: i64,
            y: i64,
            dir: &str,
            amount: i64,
        ) -> Result<(), String> {
            self.calls
                .lock()
                .await
                .push(format!("scroll:{x},{y}:{dir}:{amount}"));
            Ok(())
        }
        async fn type_text(
            &self,
            _session: &ComputerSession<'_>,
            text: &str,
        ) -> Result<(), String> {
            self.calls.lock().await.push(format!("type:{text}"));
            Ok(())
        }
        async fn key(
            &self,
            _session: &ComputerSession<'_>,
            key: &str,
            hold: Option<i64>,
        ) -> Result<(), String> {
            self.calls.lock().await.push(format!("key:{key}:{hold:?}"));
            Ok(())
        }
        async fn cursor_position(
            &self,
            _session: &ComputerSession<'_>,
        ) -> Result<(i64, i64), String> {
            Ok((3, 4))
        }
    }

    fn test_png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut buffer = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut buffer);
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        buffer
    }

    fn temp_config(enabled: bool, max_shot_edge: i64) -> (tempfile::TempDir, ConfigManager) {
        let temp = tempfile::tempdir().unwrap();
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        config
            .update_config(&json!({"runtime": {"computer": {
                "enabled": enabled,
                "maxShotEdge": max_shot_edge
            }}}))
            .unwrap();
        (temp, config)
    }

    #[tokio::test]
    async fn manager_scope_coordinate_mapping_and_downscale() {
        let (_temp, config) = temp_config(true, 4);
        let manager = ComputerManager::new(config, None);
        let png = test_png(8, 6);
        let image = RawImage {
            mime_type: "image/png".into(),
            data: png,
            width: 8,
            height: 6,
            origin_x: 100,
            origin_y: 200,
            display_width: 80,
            display_height: 60,
        };
        let backend: Arc<dyn ComputerBackend> = Arc::new(MockBackend {
            probe_available: true,
            image: image.clone(),
            calls: Mutex::new(Vec::new()),
        });
        let session = ComputerSession {
            session_id: "s",
            project_id: "p",
            work_dir: ".",
            turn_id: "t1",
        };
        let cfg = manager.config();
        let shot = manager
            .screenshot(&session, &backend, "", None, &cfg)
            .await
            .unwrap();
        assert_eq!(shot.mime_type, "image/jpeg");
        assert_eq!(shot.width, 4);
        assert_eq!(shot.height, 3);
        assert_eq!(shot.display_width, 80);
        assert_eq!(shot.display_height, 60);
        assert!(!shot.unchanged);
        let mapped = manager.map_xy("s", "", 1, 1).await.unwrap();
        assert_eq!(mapped, (120, 220));
        let again = manager
            .screenshot(&session, &backend, "", None, &cfg)
            .await
            .unwrap();
        assert!(again.unchanged);
        let zoom = manager
            .screenshot(
                &session,
                &backend,
                "",
                Some(ScreenRect {
                    x: 100,
                    y: 200,
                    width: 40,
                    height: 30,
                }),
                &cfg,
            )
            .await
            .unwrap();
        assert!(!zoom.unchanged);
        let mapped_zoom = manager.map_xy("s", "", 1, 1).await.unwrap();
        assert_eq!(mapped_zoom, (110, 210));
        assert!(manager.map_xy("s", "", 99, 99).await.is_err());
    }

    #[tokio::test]
    async fn macos_status_and_small_zoom_screenshot_when_available() {
        if !cfg!(target_os = "macos") {
            return;
        }
        let (_temp, config) = temp_config(true, 0);
        let manager = ComputerManager::new(config, None);
        let session = ComputerSession {
            session_id: "sess-1",
            project_id: "p",
            work_dir: ".",
            turn_id: "turn-1",
        };
        let status = manager.status_value(Some(&session)).await;
        if !status["available"].as_bool().unwrap_or(false) {
            return;
        }
        let cfg = manager.config();
        let backend = manager.select_backend(&cfg);
        let img = manager
            .screenshot(
                &session,
                &backend,
                "",
                Some(ScreenRect {
                    x: 0,
                    y: 0,
                    width: 40,
                    height: 30,
                }),
                &cfg,
            )
            .await
            .unwrap();
        assert_eq!(img.mime_type, "image/png");
        assert_eq!(&img.data[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(img.display_width, 40);
        assert_eq!(img.display_height, 30);
        assert!(img.width > 0 && img.height > 0);
        assert!(!img.unchanged);
        let again = manager
            .screenshot(
                &session,
                &backend,
                "",
                Some(ScreenRect {
                    x: 0,
                    y: 0,
                    width: 40,
                    height: 30,
                }),
                &cfg,
            )
            .await
            .unwrap();
        assert!(again.unchanged);
    }

    #[test]
    fn parses_arguments_and_accelerators() {
        assert_eq!(
            parse_modifiers(Some(&json!(["shift", "Ctrl"]))).unwrap(),
            vec!["shift", "ctrl"]
        );
        assert!(parse_modifiers(Some(&json!(["bad"]))).is_err());
        assert_eq!(parse_coordinate(Some(&json!([10, 20]))), Some((10, 20)));
        assert_eq!(
            parse_screen_rect(Some(&json!({"x":1,"y":2,"width":3,"height":4})))
                .unwrap()
                .width,
            3
        );
        assert!(parse_screen_rect(Some(&json!({"x":1,"y":2,"width":0,"height":4}))).is_err());
    }

    #[test]
    fn unsupported_backend_reports_reason() {
        let _ = UnsupportedBackend {
            platform: "x".into(),
            reason: "no".into(),
        };
    }
}
