use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;

use super::backend::{
    command_exists, png_dimensions, shell_quote, BackendStatus, ComputerBackend, ComputerConfig,
    ComputerSession, RawImage, ScreenRect, WindowInfo,
};

#[async_trait]
pub trait X11Runner: Send + Sync {
    async fn run(
        &self,
        session: &ComputerSession<'_>,
        name: &str,
        args: &[String],
    ) -> Result<String, String>;
}

pub struct HostX11Runner {
    pub display: String,
}

#[async_trait]
impl X11Runner for HostX11Runner {
    async fn run(
        &self,
        _session: &ComputerSession<'_>,
        name: &str,
        args: &[String],
    ) -> Result<String, String> {
        let mut command = tokio::process::Command::new(name);
        command.args(args);
        if !self.display.is_empty() {
            command.env("DISPLAY", &self.display);
        }
        let output = command
            .output()
            .await
            .map_err(|error| format!("{name}: {error}"))?;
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
            return Err(format!("{name}: {message}"));
        }
        Ok(stdout)
    }
}

pub struct SandboxX11Runner {
    pub sandbox: crate::sandbox::SandboxRuntime,
}

#[async_trait]
impl X11Runner for SandboxX11Runner {
    async fn run(
        &self,
        session: &ComputerSession<'_>,
        name: &str,
        args: &[String],
    ) -> Result<String, String> {
        let project_id = if session.project_id.trim().is_empty() {
            "default"
        } else {
            session.project_id.trim()
        };
        let work_dir = if session.work_dir.trim().is_empty() {
            "."
        } else {
            session.work_dir.trim()
        };
        let mut command = shell_quote(name);
        for arg in args {
            command.push(' ');
            command.push_str(&shell_quote(arg));
        }
        let (success, output) = self
            .sandbox
            .exec_desktop_capture(project_id, Path::new(work_dir), &command)
            .await?;
        let output = output.trim().to_string();
        if !success {
            let message = if output.is_empty() {
                "command failed".to_string()
            } else {
                output
            };
            return Err(format!("{name} failed: {message}"));
        }
        Ok(output)
    }
}

pub struct X11Backend {
    pub runner: Arc<dyn X11Runner>,
    pub sandbox_desktop: bool,
    pub sandbox: Option<crate::sandbox::SandboxRuntime>,
    pub display: String,
}

enum CaptureTool {
    Import,
    Scrot,
    Ffmpeg,
}

fn detect_capture_tool() -> Option<(CaptureTool, &'static str)> {
    if command_exists("import") {
        Some((CaptureTool::Import, "import"))
    } else if command_exists("scrot") {
        Some((CaptureTool::Scrot, "scrot"))
    } else if command_exists("ffmpeg") {
        Some((CaptureTool::Ffmpeg, "ffmpeg"))
    } else {
        None
    }
}

fn parse_wmctrl(output: &str, query: &str) -> Vec<WindowInfo> {
    let query = query.trim().to_lowercase();
    let mut windows = Vec::new();
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 9 || !fields[0].starts_with("0x") {
            continue;
        }
        let id = if let Ok(value) = i64::from_str_radix(fields[0].trim_start_matches("0x"), 16) {
            value.to_string()
        } else {
            fields[0].trim_start_matches("0x").to_string()
        };
        let info = WindowInfo {
            id,
            title: fields[8..].join(" "),
            app: fields[7].to_string(),
            pid: fields[2].parse().unwrap_or(0),
            x: fields[3].parse().unwrap_or(0),
            y: fields[4].parse().unwrap_or(0),
            width: fields[5].parse().unwrap_or(0),
            height: fields[6].parse().unwrap_or(0),
            active: false,
        };
        if !query.is_empty()
            && !info.title.to_lowercase().contains(&query)
            && !info.app.to_lowercase().contains(&query)
        {
            continue;
        }
        windows.push(info);
    }
    windows
}

fn parse_shell_key_values(output: &str, keys: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if keys.contains(&key) {
            out.push((key.to_string(), value.trim().to_string()));
        }
    }
    out
}

fn parse_gear_string(line: &str) -> Option<(i64, i64)> {
    let token = line.split_whitespace().find(|part| part.contains('x'))?;
    let (w, h) = token.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

fn parse_xdpyinfo_dimensions(output: &str) -> Option<(i64, i64)> {
    for line in output.lines() {
        if !line.contains("dimensions:") {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        for index in 0..fields.len() {
            if fields[index] == "dimensions:" {
                if let Some(value) = fields.get(index + 1) {
                    if let Some((w, h)) = parse_gear_string(value) {
                        return Some((w, h));
                    }
                }
            }
        }
    }
    None
}

async fn x11_list_windows(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    query: &str,
) -> Result<Vec<WindowInfo>, String> {
    let wmctrl = runner.run(session, "wmctrl", &["-lpGx".to_string()]).await;
    if let Ok(output) = wmctrl {
        let mut windows = parse_wmctrl(&output, query);
        if let Ok(active) = runner
            .run(session, "xdotool", &["getactivewindow".to_string()])
            .await
        {
            let active = active.trim().to_string();
            for window in &mut windows {
                window.active = window.id == active;
            }
        }
        return Ok(windows);
    }
    let output = runner
        .run(
            session,
            "xdotool",
            &[
                "search".into(),
                "--onlyvisible".into(),
                "--name".into(),
                String::new(),
            ],
        )
        .await?;
    let active = runner
        .run(session, "xdotool", &["getactivewindow".into()])
        .await
        .unwrap_or_default()
        .trim()
        .to_string();
    let query = query.trim().to_lowercase();
    let mut windows = Vec::new();
    for line in output.lines() {
        let id = line.trim();
        if id.is_empty() {
            continue;
        }
        let Ok(info) = x11_window_bounds(runner, session, id).await else {
            continue;
        };
        if info.title.is_empty() {
            continue;
        }
        if !query.is_empty()
            && !info.title.to_lowercase().contains(&query)
            && !info.app.to_lowercase().contains(&query)
        {
            continue;
        }
        let mut info = info;
        info.active = id == active;
        windows.push(info);
    }
    Ok(windows)
}

async fn x11_window_bounds(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    id: &str,
) -> Result<WindowInfo, String> {
    let geo = runner
        .run(
            session,
            "xdotool",
            &["getwindowgeometry".into(), "--shell".into(), id.to_string()],
        )
        .await?;
    let mut info = WindowInfo {
        id: id.to_string(),
        title: String::new(),
        app: String::new(),
        pid: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        active: false,
    };
    for (key, value) in parse_shell_key_values(&geo, &["X", "Y", "WIDTH", "HEIGHT"]) {
        let parsed = value.parse::<i64>().unwrap_or(0);
        match key.as_str() {
            "X" => info.x = parsed,
            "Y" => info.y = parsed,
            "WIDTH" => info.width = parsed,
            "HEIGHT" => info.height = parsed,
            _ => {}
        }
    }
    if let Ok(name) = runner
        .run(
            session,
            "xdotool",
            &["getwindowname".into(), id.to_string()],
        )
        .await
    {
        info.title = name;
    }
    if let Ok(pid) = runner
        .run(session, "xdotool", &["getwindowpid".into(), id.to_string()])
        .await
    {
        info.pid = pid.trim().parse().unwrap_or(0);
    }
    if let Ok(class) = runner
        .run(
            session,
            "xdotool",
            &["getwindowclassname".into(), id.to_string()],
        )
        .await
    {
        info.app = class;
    }
    Ok(info)
}

async fn x11_focus_window(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    id: &str,
) -> Result<(), String> {
    if runner
        .run(
            session,
            "xdotool",
            &["windowactivate".into(), "--sync".into(), id.to_string()],
        )
        .await
        .is_err()
    {
        runner
            .run(session, "xdotool", &["windowraise".into(), id.to_string()])
            .await?;
        let _ = runner
            .run(session, "xdotool", &["windowfocus".into(), id.to_string()])
            .await;
    }
    Ok(())
}

fn xdo_modifier_name(modifier: &str) -> Result<&'static str, String> {
    match modifier {
        "shift" => Ok("Shift_L"),
        "ctrl" => Ok("Control_L"),
        "alt" => Ok("Alt_L"),
        "meta" => Ok("Super_L"),
        other => Err(format!("unsupported modifier \"{other}\"")),
    }
}

async fn x11_modifiers(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    modifiers: &[String],
    down: bool,
) -> Result<(), String> {
    let action = if down { "keydown" } else { "keyup" };
    for modifier in modifiers {
        let key = xdo_modifier_name(modifier)?;
        runner
            .run(session, "xdotool", &[action.into(), key.into()])
            .await?;
    }
    Ok(())
}

async fn x11_mouse_move(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    x: i64,
    y: i64,
    modifiers: &[String],
) -> Result<(), String> {
    x11_modifiers(runner, session, modifiers, true).await?;
    let result = runner
        .run(
            session,
            "xdotool",
            &[
                "mousemove".into(),
                "--sync".into(),
                x.to_string(),
                y.to_string(),
            ],
        )
        .await;
    let release = x11_modifiers(runner, session, modifiers, false).await;
    result?;
    release
}

async fn x11_mouse_click(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    button: &str,
    x: i64,
    y: i64,
    clicks: i64,
    modifiers: &[String],
) -> Result<(), String> {
    if x >= 0 && y >= 0 {
        runner
            .run(
                session,
                "xdotool",
                &[
                    "mousemove".into(),
                    "--sync".into(),
                    x.to_string(),
                    y.to_string(),
                ],
            )
            .await?;
    }
    let button_code = match button {
        "right" => "3",
        "middle" => "2",
        _ => "1",
    };
    x11_modifiers(runner, session, modifiers, true).await?;
    let result = runner
        .run(
            session,
            "xdotool",
            &[
                "click".into(),
                "--repeat".into(),
                clicks.to_string(),
                "--delay".into(),
                "50".into(),
                button_code.into(),
            ],
        )
        .await;
    let release = x11_modifiers(runner, session, modifiers, false).await;
    result?;
    release
}

async fn x11_mouse_drag(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
) -> Result<(), String> {
    runner
        .run(
            session,
            "xdotool",
            &[
                "mousemove".into(),
                "--sync".into(),
                x0.to_string(),
                y0.to_string(),
            ],
        )
        .await?;
    runner
        .run(session, "xdotool", &["mousedown".into(), "1".into()])
        .await?;
    for step in 1..=8 {
        let x = x0 + (x1 - x0) * step / 8;
        let y = y0 + (y1 - y0) * step / 8;
        if let Err(error) = runner
            .run(
                session,
                "xdotool",
                &[
                    "mousemove".into(),
                    "--sync".into(),
                    x.to_string(),
                    y.to_string(),
                ],
            )
            .await
        {
            let _ = runner
                .run(session, "xdotool", &["mouseup".into(), "1".into()])
                .await;
            return Err(error);
        }
    }
    runner
        .run(session, "xdotool", &["mouseup".into(), "1".into()])
        .await
        .map(|_| ())
}

async fn x11_mouse_button(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    pressed: bool,
) -> Result<(), String> {
    let action = if pressed { "mousedown" } else { "mouseup" };
    runner
        .run(session, "xdotool", &[action.into(), "1".into()])
        .await
        .map(|_| ())
}

async fn x11_scroll(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    x: i64,
    y: i64,
    direction: &str,
    amount: i64,
) -> Result<(), String> {
    if x >= 0 && y >= 0 {
        runner
            .run(
                session,
                "xdotool",
                &[
                    "mousemove".into(),
                    "--sync".into(),
                    x.to_string(),
                    y.to_string(),
                ],
            )
            .await?;
    }
    let button = match direction {
        "up" => "4",
        "left" => "6",
        "right" => "7",
        _ => "5",
    };
    runner
        .run(
            session,
            "xdotool",
            &[
                "click".into(),
                "--repeat".into(),
                amount.to_string(),
                "--delay".into(),
                "40".into(),
                button.into(),
            ],
        )
        .await
        .map(|_| ())
}

async fn x11_type_text(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    text: &str,
) -> Result<(), String> {
    runner
        .run(
            session,
            "xdotool",
            &[
                "type".into(),
                "--clearmodifiers".into(),
                "--delay".into(),
                "12".into(),
                "--".into(),
                text.to_string(),
            ],
        )
        .await
        .map(|_| ())
}

async fn x11_key(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    key: &str,
    hold_seconds: Option<i64>,
) -> Result<(), String> {
    if let Some(seconds) = hold_seconds {
        let seconds = seconds.clamp(1, 10);
        runner
            .run(
                session,
                "xdotool",
                &["keydown".into(), "--clearmodifiers".into(), key.to_string()],
            )
            .await?;
        tokio::time::sleep(Duration::from_secs(seconds as u64)).await;
        runner
            .run(session, "xdotool", &["keyup".into(), key.to_string()])
            .await
            .map(|_| ())
    } else {
        runner
            .run(
                session,
                "xdotool",
                &["key".into(), "--clearmodifiers".into(), key.to_string()],
            )
            .await
            .map(|_| ())
    }
}

async fn x11_cursor_position(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
) -> Result<(i64, i64), String> {
    let output = runner
        .run(
            session,
            "xdotool",
            &["getmouselocation".into(), "--shell".into()],
        )
        .await?;
    let mut x = 0;
    let mut y = 0;
    for (key, value) in parse_shell_key_values(&output, &["X", "Y"]) {
        let parsed = value.parse::<i64>().unwrap_or(0);
        if key == "X" {
            x = parsed;
        } else if key == "Y" {
            y = parsed;
        }
    }
    Ok((x, y))
}

async fn capture_geometry(
    runner: &Arc<dyn X11Runner>,
    session: &ComputerSession<'_>,
    window_id: &str,
) -> Result<(i64, i64, i64, i64), String> {
    if !window_id.is_empty() {
        let info = x11_window_bounds(runner, session, window_id).await?;
        if info.width <= 0 || info.height <= 0 {
            return Err(format!("window \"{window_id}\" has invalid bounds"));
        }
        return Ok((info.x, info.y, info.width, info.height));
    }
    let output = runner.run(session, "xdpyinfo", &[]).await?;
    let (width, height) = parse_xdpyinfo_dimensions(&output)
        .ok_or_else(|| "could not read X11 display dimensions".to_string())?;
    Ok((0, 0, width, height))
}

fn decode_base64_output(output: &str) -> Result<Vec<u8>, String> {
    let clean: String = output
        .split_whitespace()
        .filter(|token| {
            token.len() >= 4
                && token
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '='))
        })
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(&clean)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean))
        .map_err(|error| format!("decode screenshot: {error}"))
}

fn capture_path() -> String {
    format!(
        "dq-computer-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    )
}

#[async_trait]
impl ComputerBackend for X11Backend {
    async fn probe(
        &self,
        cfg: &ComputerConfig,
        session: Option<&ComputerSession<'_>>,
    ) -> BackendStatus {
        let mut status = BackendStatus {
            platform: "linux".into(),
            ..Default::default()
        };
        if self.sandbox_desktop {
            status.backend = "sandbox-desktop".into();
            status.display = if cfg.display.is_empty() {
                ":1".into()
            } else {
                cfg.display.clone()
            };
            let Some(sandbox) = &self.sandbox else {
                status.backend = "none".into();
                status.degraded_reason = "sandbox desktop backend is not configured".into();
                return status;
            };
            let profile = sandbox
                .sync()
                .ok()
                .map(|synced| synced.config.profile.clone())
                .unwrap_or_default();
            if profile != "desktop" {
                status.degraded_reason = "sandbox desktop profile not active".into();
                return status;
            }
            let project_id = session
                .map(|value| value.project_id)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("default");
            let work_dir = session
                .map(|value| value.work_dir)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(".");
            let probe = sandbox
                .exec_desktop_capture(
                    project_id,
                    Path::new(work_dir),
                    "command -v xdotool && command -v import && command -v xdpyinfo",
                )
                .await;
            match probe {
                Ok((true, _)) => status.available = true,
                Ok((false, output)) => {
                    status.degraded_reason = format!(
                        "desktop tools missing in container (xdotool, imagemagick, xdpyinfo): {}",
                        output.trim()
                    );
                }
                Err(error) => {
                    status.degraded_reason = format!("sandbox desktop is not running: {error}");
                }
            }
            return status;
        }
        let display = if !cfg.display.is_empty() {
            cfg.display.clone()
        } else {
            std::env::var("DISPLAY")
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        status.display = display.clone();
        if display.is_empty() {
            if !std::env::var("WAYLAND_DISPLAY")
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                status.backend = "wayland".into();
                status.degraded_reason =
                    "Wayland session without X11 DISPLAY; xdotool-based control is not supported"
                        .into();
            } else {
                status.backend = "none".into();
                status.degraded_reason = "no X11 DISPLAY set".into();
            }
            return status;
        }
        status.backend = "x11".into();
        if !command_exists("xdotool") {
            status.degraded_reason = "xdotool not installed (apt-get install xdotool)".into();
            return status;
        }
        if !command_exists("xdpyinfo") {
            status.degraded_reason =
                "xdpyinfo not installed (needed to determine display geometry)".into();
            return status;
        }
        if detect_capture_tool().is_none() {
            status.degraded_reason =
                "no screenshot tool found (install imagemagick, scrot, or ffmpeg)".into();
            return status;
        }
        status.available = true;
        status
    }

    async fn list_windows(
        &self,
        session: &ComputerSession<'_>,
        query: &str,
    ) -> Result<Vec<WindowInfo>, String> {
        x11_list_windows(&self.runner, session, query).await
    }

    async fn focus_window(&self, session: &ComputerSession<'_>, id: &str) -> Result<(), String> {
        x11_focus_window(&self.runner, session, id).await
    }

    async fn window_bounds(
        &self,
        session: &ComputerSession<'_>,
        id: &str,
    ) -> Result<WindowInfo, String> {
        x11_window_bounds(&self.runner, session, id).await
    }

    async fn screenshot(
        &self,
        session: &ComputerSession<'_>,
        window_id: &str,
        zoom: Option<ScreenRect>,
    ) -> Result<RawImage, String> {
        let (mut x, mut y, mut width, mut height) =
            capture_geometry(&self.runner, session, window_id).await?;
        if let Some(zoom) = zoom {
            if zoom.x < x
                || zoom.y < y
                || zoom.x + zoom.width > x + width
                || zoom.y + zoom.height > y + height
            {
                return Err("zoom rectangle is outside the selected screen region".into());
            }
            x = zoom.x;
            y = zoom.y;
            width = zoom.width;
            height = zoom.height;
        }
        let crop = format!("{width}x{height}+{x}+{y}");
        let data = if self.sandbox_desktop {
            let path = format!("/tmp/{}", capture_path());
            let args = vec![
                "-silent".to_string(),
                "-window".into(),
                "root".into(),
                "-crop".into(),
                crop,
                "+repage".into(),
                path.clone(),
            ];
            let mut command = String::from("import");
            for arg in &args {
                command.push(' ');
                command.push_str(&shell_quote(arg));
            }
            command.push_str(&format!(
                " && (base64 -w0 {quoted} 2>/dev/null || base64 {quoted} | tr -d '\\n'); code=$?; rm -f {quoted}; exit $code",
                quoted = shell_quote(&path)
            ));
            let project_id = if session.project_id.trim().is_empty() {
                "default"
            } else {
                session.project_id.trim()
            };
            let work_dir = if session.work_dir.trim().is_empty() {
                "."
            } else {
                session.work_dir.trim()
            };
            let (success, output) = self
                .sandbox
                .as_ref()
                .ok_or_else(|| "sandbox desktop backend is not configured".to_string())?
                .exec_desktop_capture(project_id, Path::new(work_dir), &command)
                .await?;
            if !success {
                return Err(format!("capture sandbox screen: {}", output.trim()));
            }
            decode_base64_output(&output)?
        } else {
            let path = std::env::temp_dir().join(capture_path());
            let path_string = path.to_string_lossy().into_owned();
            let result = if let Some((tool, _)) = detect_capture_tool() {
                match tool {
                    CaptureTool::Import => self
                        .runner
                        .run(
                            session,
                            "import",
                            &[
                                "-silent".into(),
                                "-window".into(),
                                "root".into(),
                                "-crop".into(),
                                crop.clone(),
                                "+repage".into(),
                                path_string.clone(),
                            ],
                        )
                        .await
                        .map(|_| ()),
                    CaptureTool::Scrot => self
                        .runner
                        .run(
                            session,
                            "scrot",
                            &[
                                "-o".into(),
                                "-a".into(),
                                format!("{x},{y},{width},{height}"),
                                path_string.clone(),
                            ],
                        )
                        .await
                        .map(|_| ()),
                    CaptureTool::Ffmpeg => {
                        let display = if self.display.is_empty() {
                            ":0"
                        } else {
                            self.display.as_str()
                        };
                        self.runner
                            .run(
                                session,
                                "ffmpeg",
                                &[
                                    "-y".into(),
                                    "-loglevel".into(),
                                    "error".into(),
                                    "-f".into(),
                                    "x11grab".into(),
                                    "-video_size".into(),
                                    format!("{width}x{height}"),
                                    "-i".into(),
                                    format!("{display}+{x},{y}"),
                                    "-frames:v".into(),
                                    "1".into(),
                                    path_string.clone(),
                                ],
                            )
                            .await
                            .map(|_| ())
                    }
                }
            } else {
                Err("no screenshot tool available".to_string())
            };
            let data = std::fs::read(&path);
            let _ = std::fs::remove_file(&path);
            result?;
            data.map_err(|error| format!("read screenshot: {error}"))?
        };
        let (image_width, image_height) = png_dimensions(&data)
            .ok_or_else(|| "decode screenshot image: unsupported PNG".to_string())?;
        Ok(RawImage {
            mime_type: "image/png".into(),
            data,
            width: image_width,
            height: image_height,
            origin_x: x,
            origin_y: y,
            display_width: width,
            display_height: height,
        })
    }

    async fn mouse_move(
        &self,
        session: &ComputerSession<'_>,
        x: i64,
        y: i64,
        modifiers: &[String],
    ) -> Result<(), String> {
        x11_mouse_move(&self.runner, session, x, y, modifiers).await
    }

    async fn mouse_click(
        &self,
        session: &ComputerSession<'_>,
        button: &str,
        x: i64,
        y: i64,
        clicks: i64,
        modifiers: &[String],
    ) -> Result<(), String> {
        x11_mouse_click(&self.runner, session, button, x, y, clicks, modifiers).await
    }

    async fn mouse_drag(
        &self,
        session: &ComputerSession<'_>,
        x0: i64,
        y0: i64,
        x1: i64,
        y1: i64,
    ) -> Result<(), String> {
        x11_mouse_drag(&self.runner, session, x0, y0, x1, y1).await
    }

    async fn mouse_button(
        &self,
        session: &ComputerSession<'_>,
        pressed: bool,
    ) -> Result<(), String> {
        x11_mouse_button(&self.runner, session, pressed).await
    }

    async fn scroll(
        &self,
        session: &ComputerSession<'_>,
        x: i64,
        y: i64,
        direction: &str,
        amount: i64,
    ) -> Result<(), String> {
        x11_scroll(&self.runner, session, x, y, direction, amount).await
    }

    async fn type_text(&self, session: &ComputerSession<'_>, text: &str) -> Result<(), String> {
        x11_type_text(&self.runner, session, text).await
    }

    async fn key(
        &self,
        session: &ComputerSession<'_>,
        key: &str,
        hold_seconds: Option<i64>,
    ) -> Result<(), String> {
        x11_key(&self.runner, session, key, hold_seconds).await
    }

    async fn cursor_position(&self, session: &ComputerSession<'_>) -> Result<(i64, i64), String> {
        x11_cursor_position(&self.runner, session).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingRunner {
        outputs: Mutex<std::collections::VecDeque<Result<String, String>>>,
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl X11Runner for RecordingRunner {
        async fn run(
            &self,
            _session: &ComputerSession<'_>,
            name: &str,
            args: &[String],
        ) -> Result<String, String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{name} {}", args.join(" ")));
            self.outputs
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(String::new()))
        }
    }

    fn session() -> ComputerSession<'static> {
        ComputerSession {
            session_id: "s",
            project_id: "p",
            work_dir: "/tmp",
            turn_id: "t",
        }
    }

    #[test]
    fn x11_parsers_match_go_behavior() {
        let out = "0x03a00007  0 1234 10 20 800 600 firefox.Firefox Example Page\n";
        let windows = parse_wmctrl(out, "example");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "60817415");
        assert_eq!(windows[0].pid, 1234);
        assert_eq!(windows[0].app, "firefox.Firefox");
        assert_eq!(windows[0].title, "Example Page");
        assert_eq!(
            parse_xdpyinfo_dimensions(
                "  X.Org version: 1.0\n  dimensions:    1920x1080 pixels (508x285 millimeters)"
            ),
            Some((1920, 1080))
        );
        assert_eq!(parse_gear_string("1920x1080"), Some((1920, 1080)));
        let values =
            parse_shell_key_values("WINDOW=123\nX=10\nY=20\nWIDTH=30\nHEIGHT=40\n", &["X", "Y"]);
        assert_eq!(
            values,
            vec![("X".into(), "10".into()), ("Y".into(), "20".into())]
        );
        let encoded = base64::engine::general_purpose::STANDARD.encode(b"hello");
        assert_eq!(decode_base64_output(&encoded).unwrap(), b"hello");
    }

    #[tokio::test]
    async fn x11_shared_commands_follow_go_semantics() {
        let runner = Arc::new(RecordingRunner {
            outputs: Mutex::new(std::collections::VecDeque::from([
                Ok("WINDOW=1\nX=10\nY=20\nWIDTH=30\nHEIGHT=40\n".into()),
                Ok("Title".into()),
                Ok("42".into()),
                Ok("Firefox".into()),
            ])),
            calls: Mutex::new(Vec::new()),
        });
        let info = x11_window_bounds(&(runner.clone() as Arc<dyn X11Runner>), &session(), "1")
            .await
            .unwrap();
        assert_eq!(info.title, "Title");
        assert_eq!(info.app, "Firefox");
        assert_eq!(info.pid, 42);
        assert_eq!(info.width, 30);
        assert_eq!(
            runner.calls.lock().unwrap()[0],
            "xdotool getwindowgeometry --shell 1"
        );

        let runner = Arc::new(RecordingRunner {
            outputs: Mutex::new(std::collections::VecDeque::from([
                Ok("x".into()),
                Ok("x".into()),
                Ok("x".into()),
                Ok("x".into()),
                Ok("x".into()),
            ])),
            calls: Mutex::new(Vec::new()),
        });
        let typed: Arc<dyn X11Runner> = runner.clone();
        x11_type_text(&typed, &session(), "hello world")
            .await
            .unwrap();
        assert_eq!(
            runner.calls.lock().unwrap()[0],
            "xdotool type --clearmodifiers --delay 12 -- hello world"
        );
        x11_mouse_move(&typed, &session(), 5, 6, &["shift".into()])
            .await
            .unwrap();
        let calls = runner.calls.lock().unwrap().clone();
        assert!(calls.iter().any(|call| call == "xdotool keydown Shift_L"));
        assert!(calls
            .iter()
            .any(|call| call == "xdotool mousemove --sync 5 6"));
        assert!(calls.iter().any(|call| call == "xdotool keyup Shift_L"));
    }
}
