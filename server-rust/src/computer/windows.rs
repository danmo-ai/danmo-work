use async_trait::async_trait;

use super::backend::{
    command_exists, png_dimensions, BackendStatus, ComputerBackend, ComputerConfig,
    ComputerSession, RawImage, ScreenRect, WindowInfo,
};

pub struct WindowsBackend;

fn ps_shell() -> &'static str {
    if command_exists("pwsh") {
        "pwsh"
    } else {
        "powershell"
    }
}

async fn run_script(script: &str, win: bool) -> Result<String, String> {
    let shell = ps_shell();
    let mut full = String::from(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n$OutputEncoding = [System.Text.Encoding]::UTF8\n",
    );
    if win {
        full.push_str(WIN_USER32);
        full.push_str("\n[void][DQWin]::SetProcessDPIAware()\n");
    }
    full.push_str(script);
    let output = tokio::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &full])
        .output()
        .await
        .map_err(|error| format!("{shell}: {error}"))?;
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
        return Err(format!("{shell}: {message}"));
    }
    Ok(stdout)
}

fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn split_utf16_chunks(text: &str, max_units: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut chunk = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let n = if ch as u32 > 0xFFFF { 2 } else { 1 };
        if units + n > max_units && !chunk.is_empty() {
            chunks.push(std::mem::take(&mut chunk));
            units = 0;
        }
        chunk.push(ch);
        units += n;
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

fn parse_windows_windows(output: &str, query: &str) -> Vec<WindowInfo> {
    let query = query.trim().to_lowercase();
    let mut windows = Vec::new();
    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 7 {
            continue;
        }
        let info = WindowInfo {
            id: parts[0].to_string(),
            pid: parts[1].parse().unwrap_or(0),
            x: parts[2].parse().unwrap_or(0),
            y: parts[3].parse().unwrap_or(0),
            width: parts[4].parse().unwrap_or(0),
            height: parts[5].parse().unwrap_or(0),
            title: parts[6].to_string(),
            app: String::new(),
            active: false,
        };
        if !query.is_empty() && !info.title.to_lowercase().contains(&query) {
            continue;
        }
        windows.push(info);
    }
    windows
}

fn windows_native_chord(key: &str) -> String {
    let mut modifiers = Vec::new();
    let mut base = key;
    if key.ends_with("++") {
        base = "+";
        for modifier in key.trim_end_matches("++").split('+') {
            push_windows_modifier(&mut modifiers, modifier);
        }
    } else if let Some(index) = key.rfind('+') {
        if index > 0 {
            base = &key[index + 1..];
            for modifier in key[..index].split('+') {
                push_windows_modifier(&mut modifiers, modifier);
            }
        }
    }
    format!("{base}\t{}", modifiers.join(","))
}

fn push_windows_modifier(modifiers: &mut Vec<&'static str>, modifier: &str) {
    match modifier.to_lowercase().as_str() {
        "ctrl" | "control" => modifiers.push("ctrl"),
        "alt" | "option" => modifiers.push("alt"),
        "shift" => modifiers.push("shift"),
        "meta" | "cmd" | "command" | "super" => modifiers.push("meta"),
        _ => {}
    }
}

pub(crate) fn windows_virtual_keys(key: &str) -> Result<Vec<u8>, String> {
    let mut base = key;
    let mut mods = "";
    if key.ends_with("++") {
        base = "+";
        mods = key.trim_end_matches("++");
        mods = mods.trim_end_matches('+');
    } else if let Some(index) = key.rfind('+') {
        if index > 0 {
            base = &key[index + 1..];
            mods = &key[..index];
        }
    }
    let mut keys = Vec::new();
    for modifier in mods.split('+') {
        match modifier.to_lowercase().as_str() {
            "shift" => keys.push(0x10),
            "ctrl" | "control" => keys.push(0x11),
            "alt" | "option" => keys.push(0x12),
            "meta" | "cmd" | "command" | "super" => keys.push(0x5B),
            "" => {}
            other => return Err(format!("unsupported modifier \"{other}\"")),
        }
    }
    let lower = base.to_lowercase();
    let vk = match lower.as_str() {
        "return" | "enter" => 0x0D,
        "tab" => 0x09,
        "space" => 0x20,
        "escape" | "esc" => 0x1B,
        "delete" => 0x2E,
        "backspace" => 0x08,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        _ => {
            let bytes = base.as_bytes();
            if bytes.len() == 1 && bytes[0].is_ascii_lowercase() {
                bytes[0] - b'a' + b'A'
            } else if bytes.len() == 1 && bytes[0].is_ascii_digit() {
                bytes[0]
            } else if bytes.len() == 1 && bytes[0] == b'+' {
                0xBB
            } else if lower.len() == 2
                && lower.starts_with('f')
                && lower.as_bytes()[1].is_ascii_digit()
            {
                let digit = lower.as_bytes()[1] - b'0';
                if (1..=9).contains(&digit) {
                    0x70 + digit - 1
                } else {
                    0
                }
            } else {
                0
            }
        }
    };
    if vk == 0 {
        return Err(format!("unsupported hold key \"{base}\""));
    }
    keys.push(vk);
    Ok(keys)
}

fn win_modifiers(modifiers: &[String], down: bool) -> String {
    let mut script = String::new();
    for modifier in modifiers {
        let vk = match modifier.as_str() {
            "shift" => 0x10,
            "ctrl" => 0x11,
            "alt" => 0x12,
            "meta" => 0x5B,
            _ => continue,
        };
        let action = if down { "KeyDown" } else { "KeyUp" };
        script.push_str(&format!("[DQWin]::{action}({vk})\n"));
    }
    script
}

#[async_trait]
impl ComputerBackend for WindowsBackend {
    async fn probe(
        &self,
        _cfg: &ComputerConfig,
        _session: Option<&ComputerSession<'_>>,
    ) -> BackendStatus {
        let mut status = BackendStatus {
            platform: "windows".into(),
            backend: "windows".into(),
            ..Default::default()
        };
        if !command_exists("powershell") && !command_exists("pwsh") {
            status.degraded_reason = "PowerShell not found".into();
            return status;
        }
        status.available = true;
        status
    }

    async fn list_windows(
        &self,
        _session: &ComputerSession<'_>,
        query: &str,
    ) -> Result<Vec<WindowInfo>, String> {
        let script = r#"
$tab = [char]9
$sb = New-Object System.Text.StringBuilder
$cb = {
  param($h,$l)
  if ([DQWin]::IsWindowVisible($h)) {
    $len = [DQWin]::GetWindowTextLength($h)
    if ($len -gt 0) {
      $t = New-Object System.Text.StringBuilder ($len+1)
      [void][DQWin]::GetWindowText($h,$t,$t.Capacity)
      $r = New-Object DQWin+RECT
      [void][DQWin]::GetWindowRect($h,[ref]$r)
      $procId = 0
      [void][DQWin]::GetWindowThreadProcessId($h,[ref]$procId)
      $fields = @($h.ToInt64(),$procId,$r.Left,$r.Top,($r.Right-$r.Left),($r.Bottom-$r.Top),$t.ToString())
      [void]$sb.AppendLine(($fields -join $tab))
    }
  }
  return $true
}
[void][DQWin]::EnumWindows($cb,[IntPtr]::Zero)
$sb.ToString()
"#;
        let output = run_script(script, true).await?;
        Ok(parse_windows_windows(&output, query))
    }

    async fn window_bounds(
        &self,
        session: &ComputerSession<'_>,
        id: &str,
    ) -> Result<WindowInfo, String> {
        let windows = self.list_windows(session, "").await?;
        windows
            .into_iter()
            .find(|window| window.id == id)
            .ok_or_else(|| format!("window \"{id}\" not found"))
    }

    async fn focus_window(&self, _session: &ComputerSession<'_>, id: &str) -> Result<(), String> {
        let hwnd: i64 = id
            .parse()
            .map_err(|_| format!("invalid window id \"{id}\""))?;
        let script = format!(
            r#"
$h = [IntPtr]{hwnd}
[void][DQWin]::ShowWindow($h, 9)
$foreground = [DQWin]::GetForegroundWindow()
$currentThread = [DQWin]::GetCurrentThreadId()
$targetPid = [UInt32]0
$foregroundPid = [UInt32]0
$targetThread = [DQWin]::GetWindowThreadProcessId($h, [ref]$targetPid)
$foregroundThread = [DQWin]::GetWindowThreadProcessId($foreground, [ref]$foregroundPid)
[void][DQWin]::AttachThreadInput($currentThread, $foregroundThread, $true)
[void][DQWin]::BringWindowToTop($h)
[void][DQWin]::SetForegroundWindow($h)
[void][DQWin]::AttachThreadInput($currentThread, $foregroundThread, $false)
"#
        );
        run_script(&script, true).await.map(|_| ())
    }

    async fn screenshot(
        &self,
        session: &ComputerSession<'_>,
        window_id: &str,
        zoom: Option<ScreenRect>,
    ) -> Result<RawImage, String> {
        let mut origin = (0i64, 0i64);
        let mut rect: Option<(i64, i64, i64, i64)> = None;
        if !window_id.is_empty() {
            let info = self.window_bounds(session, window_id).await?;
            origin = (info.x, info.y);
            rect = Some((info.x, info.y, info.width, info.height));
        }
        if let Some(zoom) = zoom {
            origin = (zoom.x, zoom.y);
            rect = Some((zoom.x, zoom.y, zoom.width, zoom.height));
        }
        let path = std::env::temp_dir().join(format!(
            "dq-computer-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        let path_quoted = ps_quote(&path.to_string_lossy());
        let script = if let Some((x, y, w, h)) = rect {
            format!(
                "Add-Type -AssemblyName System.Windows.Forms,System.Drawing\n$bmp = New-Object System.Drawing.Bitmap {w}, {h}\n$g = [System.Drawing.Graphics]::FromImage($bmp)\n$g.CopyFromScreen({x}, {y}, 0, 0, $bmp.Size)\n$bmp.Save({path_quoted}, [System.Drawing.Imaging.ImageFormat]::Png)"
            )
        } else {
            format!(
                "Add-Type -AssemblyName System.Windows.Forms,System.Drawing\n$b = [System.Windows.Forms.SystemInformation]::VirtualScreen\n$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height\n$g = [System.Drawing.Graphics]::FromImage($bmp)\n$g.CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)\n$bmp.Save({path_quoted}, [System.Drawing.Imaging.ImageFormat]::Png)"
            )
        };
        let result = run_script(&script, true).await;
        let data = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        result?;
        let data = data.map_err(|error| format!("read screenshot: {error}"))?;
        let (width, height) = png_dimensions(&data)
            .ok_or_else(|| "decode screenshot: unsupported PNG".to_string())?;
        Ok(RawImage {
            mime_type: "image/png".into(),
            data,
            width,
            height,
            origin_x: origin.0,
            origin_y: origin.1,
            display_width: width,
            display_height: height,
        })
    }

    async fn mouse_move(
        &self,
        _session: &ComputerSession<'_>,
        x: i64,
        y: i64,
        modifiers: &[String],
    ) -> Result<(), String> {
        let script = format!(
            "{}[void][DQWin]::SetCursorPos({x},{y})\n{}",
            win_modifiers(modifiers, true),
            win_modifiers(modifiers, false)
        );
        run_script(&script, true).await.map(|_| ())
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
        let mut script = String::new();
        if x >= 0 && y >= 0 {
            script.push_str(&win_modifiers(modifiers, true));
            script.push_str(&format!("[void][DQWin]::SetCursorPos({x},{y})\n"));
        } else {
            script.push_str(&win_modifiers(modifiers, true));
        }
        let (down, up) = match button {
            "right" => ("0x0008", "0x0010"),
            "middle" => ("0x0020", "0x0040"),
            _ => ("0x0002", "0x0004"),
        };
        for _ in 0..clicks {
            script.push_str(&format!(
                "[DQWin]::mouse_event({down},0,0,0,[IntPtr]::Zero)\n[DQWin]::mouse_event({up},0,0,0,[IntPtr]::Zero)\nStart-Sleep -Milliseconds 45\n"
            ));
        }
        script.push_str(&win_modifiers(modifiers, false));
        run_script(&script, true).await.map(|_| ())
    }

    async fn mouse_drag(
        &self,
        _session: &ComputerSession<'_>,
        x0: i64,
        y0: i64,
        x1: i64,
        y1: i64,
    ) -> Result<(), String> {
        let mut script = format!(
            "[void][DQWin]::SetCursorPos({x0},{y0})\n[DQWin]::mouse_event(0x0002,0,0,0,[IntPtr]::Zero)\n"
        );
        for i in 1..=12 {
            let x = x0 + (x1 - x0) * i / 12;
            let y = y0 + (y1 - y0) * i / 12;
            script.push_str(&format!(
                "[void][DQWin]::SetCursorPos({x},{y})\nStart-Sleep -Milliseconds 12\n"
            ));
        }
        script.push_str("[DQWin]::mouse_event(0x0004,0,0,0,[IntPtr]::Zero)");
        run_script(&script, true).await.map(|_| ())
    }

    async fn mouse_button(
        &self,
        _session: &ComputerSession<'_>,
        pressed: bool,
    ) -> Result<(), String> {
        let action = if pressed { "0x0002" } else { "0x0004" };
        run_script(
            &format!("[DQWin]::mouse_event({action},0,0,0,[IntPtr]::Zero)"),
            true,
        )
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
        let mut script = String::new();
        if x >= 0 && y >= 0 {
            script.push_str(&format!("[void][DQWin]::SetCursorPos({x},{y})\n"));
        }
        let (flag, delta) = match direction {
            "up" => ("0x0800", 120 * amount),
            "left" => ("0x01000", -120 * amount),
            "right" => ("0x01000", 120 * amount),
            _ => ("0x0800", -120 * amount),
        };
        script.push_str(&format!(
            "[DQWin]::mouse_event({flag},0,0,{delta},[IntPtr]::Zero)"
        ));
        run_script(&script, true).await.map(|_| ())
    }

    async fn type_text(&self, _session: &ComputerSession<'_>, text: &str) -> Result<(), String> {
        for chunk in split_utf16_chunks(text, 256) {
            let script = format!(
                "$sent = [DQWin]::TypeUnicode({})\nif ($sent -eq 0) {{ throw 'SendInput failed' }}",
                ps_quote(&chunk)
            );
            run_script(&script, true).await?;
        }
        Ok(())
    }

    async fn key(
        &self,
        _session: &ComputerSession<'_>,
        key: &str,
        hold_seconds: Option<i64>,
    ) -> Result<(), String> {
        if let Some(seconds) = hold_seconds {
            let seconds = seconds.clamp(1, 10);
            let keys = windows_virtual_keys(key)?;
            let mut script = String::new();
            for vk in &keys {
                script.push_str(&format!("[DQWin]::ChordKey({vk},$true)\n"));
            }
            script.push_str(&format!("Start-Sleep -Seconds {seconds}\n"));
            for vk in keys.iter().rev() {
                script.push_str(&format!("[DQWin]::ChordKey({vk},$false)\n"));
            }
            run_script(&script, true).await.map(|_| ())
        } else {
            let chord = windows_native_chord(key);
            run_script(&format!("[DQWin]::Chord({})", ps_quote(&chord)), true)
                .await
                .map(|_| ())
        }
    }

    async fn cursor_position(&self, _session: &ComputerSession<'_>) -> Result<(i64, i64), String> {
        let script = r#"
$p = New-Object DQWin+POINT
[void][DQWin]::GetCursorPos([ref]$p)
"$($p.X),$($p.Y)"
"#;
        let output = run_script(script, true).await?;
        let (x, y) = output
            .trim()
            .split_once(',')
            .ok_or_else(|| format!("unexpected cursor output \"{output}\""))?;
        Ok((
            x.trim().parse().map_err(|error| format!("{error}"))?,
            y.trim().parse().map_err(|error| format!("{error}"))?,
        ))
    }
}

const WIN_USER32: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public class DQWin {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint from, uint to, bool attach);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr hWnd);
  [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
  public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int count);
  [DllImport("user32.dll")] public static extern int GetWindowTextLength(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, int dwData, IntPtr dwExtraInfo);
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern uint SendInput(uint count, INPUT[] inputs, int size);
  [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public INPUTUNION data; }
  [StructLayout(LayoutKind.Explicit)] public struct INPUTUNION { [FieldOffset(0)] public KEYBDINPUT keyboard; }
  [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort vk; public ushort scan; public uint flags; public uint time; public IntPtr extra; }
  public static uint TypeUnicode(string text) {
    var inputs = new INPUT[text.Length * 2];
    for (int i = 0; i < text.Length; i++) {
      inputs[i*2].type = 1;
      inputs[i*2].data.keyboard = new KEYBDINPUT { scan = text[i], flags = 0x0004 };
      inputs[i*2+1].type = 1;
      inputs[i*2+1].data.keyboard = new KEYBDINPUT { scan = text[i], flags = 0x0004 | 0x0002 };
    }
    return SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT)));
  }
  public static void KeyDown(byte vk) { keybd_event(vk, 0, 0, UIntPtr.Zero); }
  public static void KeyUp(byte vk) { keybd_event(vk, 0, 0x0002, UIntPtr.Zero); }
  [DllImport("user32.dll")] public static extern short VkKeyScan(char ch);
  public static void ChordKey(byte vk, bool down) { if (down) KeyDown(vk); else KeyUp(vk); }
  public static void Chord(string chord) {
    string[] parts = chord.Split('\t');
    if (parts.Length != 2) throw new ArgumentException("expected key and modifiers");
    var modifiers = new System.Collections.Generic.List<byte>();
    foreach (string mod in parts[1].Split(',')) {
      if (mod == "shift") modifiers.Add(0x10);
      else if (mod == "ctrl") modifiers.Add(0x11);
      else if (mod == "alt") modifiers.Add(0x12);
      else if (mod == "meta") modifiers.Add(0x5B);
    }
    var keys = new System.Collections.Generic.List<byte>();
    foreach (string name in parts[0].ToLowerInvariant().Split('+')) {
      byte vk = 0;
      switch (name) {
        case "return": case "enter": vk = 0x0D; break;
        case "tab": vk = 0x09; break; case "space": vk = 0x20; break;
        case "escape": case "esc": vk = 0x1B; break;
        case "delete": vk = 0x2E; break; case "backspace": vk = 0x08; break;
        case "up": vk = 0x26; break; case "down": vk = 0x28; break;
        case "left": vk = 0x25; break; case "right": vk = 0x27; break;
        case "home": vk = 0x24; break; case "end": vk = 0x23; break;
        case "pageup": vk = 0x21; break; case "pagedown": vk = 0x22; break;
        default:
          if (name.Length == 2 && name[0] == 'f' && name[1] >= '1' && name[1] <= '9') vk = (byte)(0x70 + name[1] - '1');
          else if (name.Length == 3 && name.StartsWith("f1") && name[2] <= '2') vk = (byte)(0x70 + 9 + name[2] - '0');
          else if (name.Length == 1) { short scan = VkKeyScan(name[0]); if (scan == -1) throw new ArgumentException("unknown key " + name); vk = (byte)(scan & 0xff); }
          else throw new ArgumentException("unknown key " + name);
          break;
      }
      keys.Add(vk);
    }
    foreach (byte vk in modifiers) KeyDown(vk);
    foreach (byte vk in keys) KeyDown(vk);
    System.Threading.Thread.Sleep(35);
    keys.Reverse(); foreach (byte vk in keys) KeyUp(vk);
    modifiers.Reverse(); foreach (byte vk in modifiers) KeyUp(vk);
  }
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
"@
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_helpers_match_go_behavior() {
        let output = "123\t77\t10\t20\t800\t600\tExample Window\r\n";
        let windows = parse_windows_windows(output, "example");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "123");
        assert_eq!(windows[0].pid, 77);
        assert_eq!(windows[0].title, "Example Window");
        assert_eq!(windows[0].width, 800);
        assert!(parse_windows_windows(output, "missing").is_empty());
        assert_eq!(windows_native_chord("ctrl+shift+s"), "s\tctrl,shift");
        assert_eq!(windows_native_chord("ctrl++"), "+\tctrl");
        assert_eq!(windows_virtual_keys("ctrl+a").unwrap(), vec![0x11, 0x41]);
        assert_eq!(windows_virtual_keys("Return").unwrap(), vec![0x0D]);
        assert_eq!(windows_virtual_keys("f5").unwrap(), vec![0x74]);
        assert!(windows_virtual_keys("ctrl+hyper").is_err());
        assert_eq!(ps_quote("a'b"), "'a''b'");
        let chunks = split_utf16_chunks("abcd", 2);
        assert_eq!(chunks, vec!["ab", "cd"]);
        let emoji_thunk = split_utf16_chunks("a\u{1F600}", 2);
        assert_eq!(emoji_thunk, vec!["a", "\u{1F600}"]);
    }
}
