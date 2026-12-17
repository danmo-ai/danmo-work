use std::path::Path;

use async_trait::async_trait;

use super::backend::{
    command_exists, png_dimensions, BackendStatus, ComputerBackend, ComputerConfig,
    ComputerSession, RawImage, ScreenRect, WindowInfo,
};

pub struct MacOsBackend;

fn darwin_input_path() -> String {
    if let Ok(override_path) = std::env::var("DQ_DARWIN_INPUT") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [
                dir.join("dq-darwin-input"),
                dir.join("..")
                    .join("Resources")
                    .join("darwin-input")
                    .join("dq-darwin-input"),
            ] {
                if candidate.is_file() {
                    return candidate.to_string_lossy().into_owned();
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let candidate = Path::new(&home)
            .join(".danmo-work")
            .join("bin")
            .join("dq-darwin-input");
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "dq-darwin-input".into()
}

async fn run_native(args: &[&str]) -> Result<String, String> {
    let helper = darwin_input_path();
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let output = tokio::process::Command::new(&helper)
        .args(&owned)
        .output()
        .await
        .map_err(|error| format!("{helper}: {error}"))?;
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
        return Err(format!("{helper}: {message}"));
    }
    Ok(stdout)
}

fn helper_available(helper: &str) -> bool {
    Path::new(helper).is_file() || command_exists(helper)
}

fn parse_probe_output(output: &str) -> Option<(i32, i32)> {
    let mut screen = None;
    let mut accessibility = None;
    for part in output.split_whitespace() {
        if let Some(value) = part.strip_prefix("screen=") {
            screen = value.parse().ok();
        } else if let Some(value) = part.strip_prefix("accessibility=") {
            accessibility = value.parse().ok();
        }
    }
    Some((screen?, accessibility?))
}

fn parse_darwin_windows(output: &str, query: &str) -> Vec<WindowInfo> {
    let query = query.trim().to_lowercase();
    let mut windows = Vec::new();
    for line in output.lines() {
        let parts: Vec<&str> = line.splitn(8, '\t').collect();
        if parts.len() != 8 {
            continue;
        }
        let info = WindowInfo {
            id: parts[0].to_string(),
            pid: parts[1].parse().unwrap_or(0),
            app: parts[2].to_string(),
            x: parts[3].parse().unwrap_or(0),
            y: parts[4].parse().unwrap_or(0),
            width: parts[5].parse().unwrap_or(0),
            height: parts[6].parse().unwrap_or(0),
            title: parts[7].to_string(),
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

fn split_key_chord(key: &str) -> Result<(String, Vec<String>), String> {
    let (parts, trailing_plus) = if let Some(rest) = key.strip_suffix("++") {
        (
            rest.split('+').map(str::to_string).collect::<Vec<_>>(),
            true,
        )
    } else {
        (
            key.split('+').map(str::to_string).collect::<Vec<_>>(),
            false,
        )
    };
    let mut parts = parts;
    if trailing_plus {
        parts.push("+".into());
    }
    let base = parts.last().cloned().unwrap_or_default();
    if base.is_empty() {
        return Err(format!("missing key in chord \"{key}\""));
    }
    let mut modifiers = Vec::new();
    for modifier in &parts[..parts.len().saturating_sub(1)] {
        match modifier.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" => modifiers.push("command down".to_string()),
            "ctrl" | "control" => modifiers.push("control down".to_string()),
            "alt" | "option" => modifiers.push("option down".to_string()),
            "shift" => modifiers.push("shift down".to_string()),
            other => return Err(format!("unsupported modifier \"{other}\"")),
        }
    }
    Ok((base, modifiers))
}

fn native_key_arg(key: &str) -> Result<String, String> {
    let (base, modifiers) = split_key_chord(key)?;
    let names: Vec<&str> = modifiers
        .iter()
        .map(|modifier| match modifier.as_str() {
            "command down" => "meta",
            "control down" => "ctrl",
            "option down" => "alt",
            _ => "shift",
        })
        .collect();
    Ok(format!("{base}\t{}", names.join(",")))
}

fn osascript_key_script(key: &str) -> Result<(String, String), String> {
    let (base, modifiers) = split_key_chord(key)?;
    let code = match base.to_lowercase().as_str() {
        "return" | "enter" => Some("36"),
        "tab" => Some("48"),
        "space" => Some("49"),
        "escape" | "esc" => Some("53"),
        "delete" | "backspace" => Some("51"),
        "up" => Some("126"),
        "down" => Some("125"),
        "left" => Some("123"),
        "right" => Some("124"),
        "home" => Some("115"),
        "end" => Some("119"),
        "pageup" => Some("116"),
        "pagedown" => Some("121"),
        "f1" => Some("122"),
        "f2" => Some("120"),
        "f3" => Some("99"),
        "f4" => Some("118"),
        "f5" => Some("96"),
        "f6" => Some("97"),
        "f7" => Some("98"),
        "f8" => Some("100"),
        "f9" => Some("101"),
        "f10" => Some("109"),
        "f11" => Some("103"),
        "f12" => Some("111"),
        _ => None,
    };
    let using = if modifiers.is_empty() {
        String::new()
    } else {
        format!(" using {{{}}}", modifiers.join(", "))
    };
    if let Some(code) = code {
        return Ok((
            format!("tell application \"System Events\" to key code {code}{using}"),
            base,
        ));
    }
    if base.chars().count() == 1 {
        return Ok((
            format!(
                "on run argv\ntell application \"System Events\" to keystroke (item 1 of argv){using}\nend run"
            ),
            base,
        ));
    }
    Err(format!("unsupported key \"{key}\" on macOS backend"))
}

async fn darwin_displays() -> Result<Vec<(i64, i64, i64, i64, i64)>, String> {
    let output = run_native(&["displays"]).await?;
    let mut displays = Vec::new();
    for line in output.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 5 {
            continue;
        }
        displays.push((
            parts[0].parse().unwrap_or(0),
            parts[1].parse().unwrap_or(0),
            parts[2].parse().unwrap_or(0),
            parts[3].parse().unwrap_or(0),
            parts[4].parse().unwrap_or(0),
        ));
    }
    if displays.is_empty() {
        return Err("no active macOS displays".into());
    }
    Ok(displays)
}

async fn darwin_list_windows(query: &str) -> Result<Vec<WindowInfo>, String> {
    let output = run_native(&["windows"]).await?;
    Ok(parse_darwin_windows(&output, query))
}

async fn darwin_window_bounds(id: &str) -> Result<WindowInfo, String> {
    let windows = darwin_list_windows("").await?;
    windows
        .into_iter()
        .find(|window| window.id == id)
        .ok_or_else(|| format!("window \"{id}\" not found"))
}

async fn darwin_focus_window(id: &str) -> Result<(), String> {
    let info = darwin_window_bounds(id).await?;
    let windows = darwin_list_windows("").await?;
    let mut index = 0;
    for window in &windows {
        if window.pid == info.pid {
            index += 1;
            if window.id == id {
                break;
            }
        }
    }
    let script = format!(
        "tell application \"System Events\" to tell process (name of (first process whose unix id is {}))\n\tset frontmost to true\n\ttry\n\t\tperform action \"AXRaise\" of window {}\n\tend try\nend tell",
        info.pid, index
    );
    super::backend::run_command("osascript", &["-e".into(), script])
        .await
        .map(|_| ())
}

async fn capture_region(
    window_id: &str,
    zoom: Option<ScreenRect>,
) -> Result<(ScreenRect, Vec<u8>, i64, i64), String> {
    let mut region = if !window_id.is_empty() {
        let info = darwin_window_bounds(window_id).await?;
        ScreenRect {
            x: info.x,
            y: info.y,
            width: info.width,
            height: info.height,
        }
    } else {
        let displays = darwin_displays().await?;
        let first = displays[0];
        let mut left = first.1;
        let mut top = first.2;
        let mut right = first.1 + first.3;
        let mut bottom = first.2 + first.4;
        for display in &displays[1..] {
            left = left.min(display.1);
            top = top.min(display.2);
            right = right.max(display.1 + display.3);
            bottom = bottom.max(display.2 + display.4);
        }
        ScreenRect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    };
    if let Some(zoom) = zoom {
        if zoom.x < region.x
            || zoom.y < region.y
            || zoom.x + zoom.width > region.x + region.width
            || zoom.y + zoom.height > region.y + region.height
        {
            return Err("zoom rectangle is outside the selected screen region".into());
        }
        region = zoom;
    }
    if region.width <= 0 || region.height <= 0 {
        return Err("invalid capture region".into());
    }
    let temp = std::env::temp_dir().join(format!(
        "dq-computer-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    ));
    let rect = format!(
        "{},{},{},{}",
        region.x, region.y, region.width, region.height
    );
    let result = super::backend::run_command(
        "screencapture",
        &[
            "-x".into(),
            "-o".into(),
            "-R".into(),
            rect,
            temp.to_string_lossy().into_owned(),
        ],
    )
    .await;
    let data = std::fs::read(&temp);
    let _ = std::fs::remove_file(&temp);
    result?;
    let data = data.map_err(|error| format!("read screenshot: {error}"))?;
    let (width, height) = png_dimensions(&data)
        .ok_or_else(|| "decode screenshot: unsupported or truncated PNG".to_string())?;
    Ok((region, data, width, height))
}

async fn cursor_position() -> Result<(i64, i64), String> {
    let out = run_native(&["cursor"]).await?;
    let (x, y) = out
        .split_once(',')
        .ok_or_else(|| format!("unexpected cursor output \"{out}\""))?;
    Ok((
        x.trim().parse().map_err(|error| format!("{error}"))?,
        y.trim().parse().map_err(|error| format!("{error}"))?,
    ))
}

async fn screenshot_displays(displays: &[(i64, i64, i64, i64, i64)]) -> Result<RawImage, String> {
    struct Capture {
        display: (i64, i64, i64, i64, i64),
        image: image::RgbaImage,
        width: i64,
        height: i64,
        display_width: i64,
        display_height: i64,
    }
    let mut captures = Vec::with_capacity(displays.len());
    for display in displays {
        let rect = ScreenRect {
            x: display.1,
            y: display.2,
            width: display.3,
            height: display.4,
        };
        let (region, data, width, height) = capture_region("", Some(rect)).await?;
        let decoded = image::load_from_memory(&data)
            .map_err(|error| format!("decode screenshot: {error}"))?
            .to_rgba8();
        captures.push(Capture {
            display: *display,
            image: decoded,
            width,
            height,
            display_width: region.width,
            display_height: region.height,
        });
    }
    let first = &captures[0];
    let mut left = first.display.1;
    let mut top = first.display.2;
    let mut right = left + first.display.3;
    let mut bottom = top + first.display.4;
    for capture in &captures[1..] {
        left = left.min(capture.display.1);
        top = top.min(capture.display.2);
        right = right.max(capture.display.1 + capture.display.3);
        bottom = bottom.max(capture.display.2 + capture.display.4);
    }
    let screen_w = right - left;
    let screen_h = bottom - top;
    if screen_w <= 0 || screen_h <= 0 {
        return Err("invalid display arrangement".into());
    }
    let scale = first.display_width;
    let pixels_w = if scale > 0 {
        first.width * screen_w / scale
    } else {
        0
    };
    let pixels_h = if first.display_height > 0 {
        first.height * screen_h / first.display_height
    } else {
        0
    };
    let mut canvas = image::RgbaImage::new(pixels_w.max(0) as u32, pixels_h.max(0) as u32);
    for capture in &captures {
        let x = (capture.display.1 - left) * pixels_w / screen_w;
        let y = (capture.display.2 - top) * pixels_h / screen_h;
        for (source_x, source_y, pixel) in capture.image.enumerate_pixels() {
            let dest_x = x + source_x as i64;
            let dest_y = y + source_y as i64;
            if dest_x >= 0 && dest_y >= 0 && dest_x < pixels_w && dest_y < pixels_h {
                canvas.put_pixel(dest_x as u32, dest_y as u32, *pixel);
            }
        }
    }
    let mut data = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut data);
    image::DynamicImage::ImageRgba8(canvas)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|error| format!("encode screenshot: {error}"))?;
    Ok(RawImage {
        mime_type: "image/png".into(),
        data,
        width: pixels_w,
        height: pixels_h,
        origin_x: left,
        origin_y: top,
        display_width: screen_w,
        display_height: screen_h,
    })
}

#[async_trait]
impl ComputerBackend for MacOsBackend {
    async fn probe(
        &self,
        _cfg: &ComputerConfig,
        _session: Option<&ComputerSession<'_>>,
    ) -> BackendStatus {
        let mut status = BackendStatus {
            platform: "darwin".into(),
            backend: "macos".into(),
            ..Default::default()
        };
        if !command_exists("screencapture") || !command_exists("osascript") {
            status.degraded_reason = "macOS screencapture and osascript are required".into();
            return status;
        }
        let helper = darwin_input_path();
        if !helper_available(&helper) {
            status.degraded_reason =
                "native input helper is missing; install cliclick for limited mouse fallback"
                    .into();
            return status;
        }
        let helper_for_probe = helper.clone();
        let result = tokio::task::spawn_blocking(move || {
            let output = std::process::Command::new(&helper_for_probe)
                .arg("probe")
                .output()
                .map_err(|error| error.to_string())?;
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if !output.status.success() {
                return Err(if stderr.is_empty() { stdout } else { stderr });
            }
            Ok(stdout)
        })
        .await;
        match result {
            Ok(Ok(out)) => match parse_probe_output(&out) {
                Some((1, 1)) => status.available = true,
                Some((screen, accessibility)) => {
                    let mut missing = Vec::new();
                    if screen != 1 {
                        missing.push("Screen Recording");
                    }
                    if accessibility != 1 {
                        missing.push("Accessibility");
                    }
                    status.degraded_reason = format!(
                        "grant {} permission to the Danmo Work process in System Settings → Privacy & Security",
                        missing.join(" and ")
                    );
                }
                None => {
                    status.degraded_reason = "unexpected native input probe output".into();
                }
            },
            Ok(Err(error)) => {
                status.degraded_reason = format!("native input helper failed: {error}");
            }
            Err(error) => {
                status.degraded_reason = format!("native input helper failed: {error}");
            }
        }
        status
    }

    async fn list_windows(
        &self,
        _session: &ComputerSession<'_>,
        query: &str,
    ) -> Result<Vec<WindowInfo>, String> {
        darwin_list_windows(query).await
    }

    async fn focus_window(&self, _session: &ComputerSession<'_>, id: &str) -> Result<(), String> {
        darwin_focus_window(id).await
    }

    async fn window_bounds(
        &self,
        _session: &ComputerSession<'_>,
        id: &str,
    ) -> Result<WindowInfo, String> {
        darwin_window_bounds(id).await
    }

    async fn screenshot(
        &self,
        _session: &ComputerSession<'_>,
        window_id: &str,
        zoom: Option<ScreenRect>,
    ) -> Result<RawImage, String> {
        if window_id.is_empty() && zoom.is_none() {
            let displays = darwin_displays().await?;
            if displays.len() == 1 {
                let (region, data, width, height) = capture_region("", None).await?;
                return Ok(RawImage {
                    mime_type: "image/png".into(),
                    data,
                    width,
                    height,
                    origin_x: region.x,
                    origin_y: region.y,
                    display_width: region.width,
                    display_height: region.height,
                });
            }
            return screenshot_displays(&displays).await;
        }
        let (region, data, width, height) = capture_region(window_id, zoom).await?;
        Ok(RawImage {
            mime_type: "image/png".into(),
            data,
            width,
            height,
            origin_x: region.x,
            origin_y: region.y,
            display_width: region.width,
            display_height: region.height,
        })
    }

    async fn mouse_move(
        &self,
        _session: &ComputerSession<'_>,
        x: i64,
        y: i64,
        modifiers: &[String],
    ) -> Result<(), String> {
        run_native(&["move", &x.to_string(), &y.to_string(), &modifiers.join(",")])
            .await
            .map(|_| ())
    }

    async fn mouse_click(
        &self,
        _session: &ComputerSession<'_>,
        button: &str,
        x: i64,
        y: i64,
        clicks: i64,
        modifiers: &[String],
    ) -> Result<(), String> {
        let (x, y) = if x < 0 || y < 0 {
            cursor_position().await?
        } else {
            (x, y)
        };
        run_native(&[
            "click",
            button,
            &x.to_string(),
            &y.to_string(),
            &clicks.to_string(),
            &modifiers.join(","),
        ])
        .await
        .map(|_| ())
    }

    async fn mouse_drag(
        &self,
        _session: &ComputerSession<'_>,
        x0: i64,
        y0: i64,
        x1: i64,
        y1: i64,
    ) -> Result<(), String> {
        run_native(&[
            "drag",
            &x0.to_string(),
            &y0.to_string(),
            &x1.to_string(),
            &y1.to_string(),
        ])
        .await
        .map(|_| ())
    }

    async fn mouse_button(
        &self,
        _session: &ComputerSession<'_>,
        pressed: bool,
    ) -> Result<(), String> {
        let (x, y) = cursor_position().await?;
        let state = if pressed { "down" } else { "up" };
        run_native(&["button", state, &x.to_string(), &y.to_string()])
            .await
            .map(|_| ())
    }

    async fn scroll(
        &self,
        _session: &ComputerSession<'_>,
        x: i64,
        y: i64,
        direction: &str,
        amount: i64,
    ) -> Result<(), String> {
        let (x, y) = if x < 0 || y < 0 {
            cursor_position().await?
        } else {
            (x, y)
        };
        run_native(&[
            "scroll",
            &x.to_string(),
            &y.to_string(),
            direction,
            &amount.to_string(),
        ])
        .await
        .map(|_| ())
    }

    async fn type_text(&self, _session: &ComputerSession<'_>, text: &str) -> Result<(), String> {
        run_native(&["type", text]).await.map(|_| ())
    }

    async fn key(
        &self,
        _session: &ComputerSession<'_>,
        key: &str,
        hold_seconds: Option<i64>,
    ) -> Result<(), String> {
        let helper = darwin_input_path();
        if helper_available(&helper) {
            let native = native_key_arg(key)?;
            if let Some(seconds) = hold_seconds {
                run_native(&["key", &native, &seconds.to_string()])
                    .await
                    .map(|_| ())
            } else {
                run_native(&["key", &native]).await.map(|_| ())
            }
        } else {
            let (script, base) = osascript_key_script(key)?;
            if let Some(seconds) = hold_seconds {
                super::backend::run_command(
                    "osascript",
                    &["-e".into(), script.clone(), base.clone()],
                )
                .await?;
                tokio::time::sleep(std::time::Duration::from_secs(seconds as u64)).await;
                super::backend::run_command("osascript", &["-e".into(), script, base])
                    .await
                    .map(|_| ())
            } else {
                super::backend::run_command("osascript", &["-e".into(), script, base])
                    .await
                    .map(|_| ())
            }
        }
    }

    async fn cursor_position(&self, _session: &ComputerSession<'_>) -> Result<(i64, i64), String> {
        cursor_position().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_parse_windows_chords_and_probe_output() {
        assert_eq!(parse_probe_output("screen=1 accessibility=1"), Some((1, 1)));
        assert_eq!(parse_probe_output("bad output"), None);
        let output = "101\t77\tSafari\t10\t20\t800\t600\tExample Page\n102\t88\tFinder\t0\t0\t100\t100\tDesktop\n";
        let windows = parse_darwin_windows(output, "safari");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "101");
        assert_eq!(windows[0].title, "Example Page");
        assert_eq!(windows[0].width, 800);
        assert_eq!(parse_darwin_windows(output, "").len(), 2);
        let (base, modifiers) = split_key_chord("cmd+shift+s").unwrap();
        assert_eq!(base, "s");
        assert_eq!(modifiers, vec!["command down", "shift down"]);
        assert_eq!(native_key_arg("cmd+s").unwrap(), "s\tmeta");
        assert!(split_key_chord("cmd+hyper+s").is_err());
        assert!(osascript_key_script("Return")
            .unwrap()
            .0
            .contains("key code 36"));
        assert!(osascript_key_script("f12")
            .unwrap()
            .0
            .contains("key code 111"));
    }
}
