use std::path::Path;

use async_trait::async_trait;
use serde::Serialize;

pub const MAX_COMPUTER_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_SHOT_EDGE_DEFAULT: u32 = 1568;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComputerConfig {
    pub enabled: bool,
    pub display: String,
    pub max_shot_edge: i64,
    pub target: String,
}

impl ComputerConfig {
    pub fn from_runtime(runtime: &serde_json::Value) -> Self {
        let section = runtime
            .get("computer")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let target = section
            .get("target")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("auto")
            .trim()
            .to_lowercase();
        Self {
            enabled: section
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            display: section
                .get("display")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            max_shot_edge: section
                .get("maxShotEdge")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
            target: match target.as_str() {
                "host" | "sandbox" => target,
                _ => "auto".into(),
            },
        }
    }

    pub fn effective_target(&self, desktop_profile: bool) -> &'static str {
        match self.target.as_str() {
            "host" => "host",
            "sandbox" => "sandbox",
            _ if desktop_profile => "sandbox",
            _ => "host",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub pid: i64,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    #[serde(skip_serializing_if = "is_false")]
    pub active: bool,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Copy, Debug)]
pub struct ScreenRect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Clone, Debug)]
pub struct RawImage {
    pub mime_type: String,
    pub data: Vec<u8>,
    pub width: i64,
    pub height: i64,
    pub origin_x: i64,
    pub origin_y: i64,
    pub display_width: i64,
    pub display_height: i64,
}

#[derive(Clone, Debug, Default)]
pub struct BackendStatus {
    pub available: bool,
    pub platform: String,
    pub backend: String,
    pub display: String,
    pub degraded_reason: String,
}

#[derive(Clone, Copy, Debug)]
pub struct ComputerSession<'a> {
    pub session_id: &'a str,
    pub project_id: &'a str,
    pub work_dir: &'a str,
    pub turn_id: &'a str,
}

#[async_trait]
pub trait ComputerBackend: Send + Sync {
    async fn probe(
        &self,
        cfg: &ComputerConfig,
        session: Option<&ComputerSession<'_>>,
    ) -> BackendStatus;
    async fn list_windows(
        &self,
        session: &ComputerSession<'_>,
        query: &str,
    ) -> Result<Vec<WindowInfo>, String>;
    async fn focus_window(&self, session: &ComputerSession<'_>, id: &str) -> Result<(), String>;
    async fn window_bounds(
        &self,
        session: &ComputerSession<'_>,
        id: &str,
    ) -> Result<WindowInfo, String>;
    async fn screenshot(
        &self,
        session: &ComputerSession<'_>,
        window_id: &str,
        zoom: Option<ScreenRect>,
    ) -> Result<RawImage, String>;
    async fn mouse_move(
        &self,
        session: &ComputerSession<'_>,
        x: i64,
        y: i64,
        modifiers: &[String],
    ) -> Result<(), String>;
    async fn mouse_click(
        &self,
        session: &ComputerSession<'_>,
        button: &str,
        x: i64,
        y: i64,
        clicks: i64,
        modifiers: &[String],
    ) -> Result<(), String>;
    async fn mouse_drag(
        &self,
        session: &ComputerSession<'_>,
        x0: i64,
        y0: i64,
        x1: i64,
        y1: i64,
    ) -> Result<(), String>;
    async fn mouse_button(
        &self,
        session: &ComputerSession<'_>,
        pressed: bool,
    ) -> Result<(), String>;
    async fn scroll(
        &self,
        session: &ComputerSession<'_>,
        x: i64,
        y: i64,
        direction: &str,
        amount: i64,
    ) -> Result<(), String>;
    async fn type_text(&self, session: &ComputerSession<'_>, text: &str) -> Result<(), String>;
    async fn key(
        &self,
        session: &ComputerSession<'_>,
        key: &str,
        hold_seconds: Option<i64>,
    ) -> Result<(), String>;
    async fn cursor_position(&self, session: &ComputerSession<'_>) -> Result<(i64, i64), String>;
}

pub fn command_exists(name: &str) -> bool {
    if name.contains('/') {
        return Path::new(name).is_file();
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .any(|candidate| candidate.is_file())
}

pub async fn run_command(program: &str, args: &[String]) -> Result<String, String> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .output()
        .await
        .map_err(|error| format!("{program}: {error}"))?;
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
        return Err(format!("{program}: {message}"));
    }
    Ok(stdout)
}

pub fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".into();
    }
    if !value
        .chars()
        .any(|ch| matches!(ch, ' ' | '\t' | '\n' | '\'' | '"' | '\\' | '$' | '\x60'))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn png_dimensions(data: &[u8]) -> Option<(i64, i64)> {
    if data.len() >= 24 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]) as i64;
        let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]) as i64;
        return Some((width, height));
    }
    None
}
