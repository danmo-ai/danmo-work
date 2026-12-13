//! Self-update for the native desktop shell.
//!
//! The manifest is the **same** `latest.json` the Tauri shell used (kept on
//! purpose: existing Tauri installs keep auto-updating onto the native app), and
//! signatures are the same minisign key:
//!
//! - macOS:   `Danmo.Work_<v>_<arch>.app.tar.gz` → replace `Danmo Work.app`
//! - Linux:   `Danmo.Work_<v>_<arch>.AppImage`    → replace the running AppImage
//! - Windows: `Danmo.Work_<v>_x64.nsis.zip`       → run the bundled setup silently
//!
//! Flow: `check()` (manifest) → `install()` (download, verify, apply, exit).
//! Applying always hands the swap to a detached helper that waits for this
//! process to exit, so the running binary is never overwritten under itself.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Version baked in by `build.rs` from `DQ_APP_VERSION`.
pub const APP_VERSION: &str = env!("DANMO_APP_VERSION");

/// minisign public key, base64 of the `updater.key.pub` file content.
/// Same value as `desktop/src-tauri/tauri.conf.json` → `plugins.updater.pubkey`;
/// rotating it means updating both places.
const PUBLIC_KEY_B64: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEE3NjFEOUQ3RUQzQkNEOUUKUldTZXpUdnQxOWxocHdya3Y3OVhXTzRESUV3WVc3enZwcUsvTkNQZTRJaUppNmNkdjJrYTMvbksK";

/// Same endpoints as the Tauri updater config (GitHub first, Gitee mirror second).
const ENDPOINTS: [&str; 2] = [
    "https://github.com/danmo-ai/danmo-work/releases/latest/download/latest.json",
    "https://gitee.com/danmo-ai/danmo-work/releases/download/updater/latest.json",
];

/// Downloads above this are refused (runaway/malicious manifest).
const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;

/// Updater state rendered by the About page.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Downloading,
    Installing,
    Available(Update),
    UpToDate,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub signature: String,
}

#[derive(Debug, serde::Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    platforms: std::collections::HashMap<String, Platform>,
}

#[derive(Debug, serde::Deserialize)]
struct Platform {
    signature: String,
    url: String,
}

/// Manifest platform key (`darwin-aarch64`, `linux-x86_64`, …).
pub fn platform_key() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
    #[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
    {
        "linux-x86_64"
    }
    #[cfg(target_os = "windows")]
    {
        "windows-x86_64"
    }
}

fn endpoints() -> Vec<String> {
    // Local/manual testing: point at any latest.json URL.
    if let Ok(url) = std::env::var("DQ_UPDATE_MANIFEST") {
        let url = url.trim().to_owned();
        if !url.is_empty() {
            return vec![url];
        }
    }
    ENDPOINTS.iter().map(|e| (*e).to_owned()).collect()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(20))
        .build()
}

/// Fetch the newest manifest that answers and return an update if it is newer.
pub fn check() -> Result<Option<Update>, String> {
    let mut errors = Vec::new();
    for endpoint in endpoints() {
        match agent().get(&endpoint).call() {
            Ok(resp) => {
                let mut body = String::new();
                resp.into_reader()
                    .take(1024 * 1024)
                    .read_to_string(&mut body)
                    .map_err(|e| format!("读取更新清单失败：{e}"))?;
                return select(&body, platform_key(), APP_VERSION);
            }
            Err(e) => errors.push(format!("{endpoint}: {e}")),
        }
    }
    Err(format!("无法获取更新清单：{}", errors.join("；")))
}

/// Pick the platform entry; `None` when the manifest is not newer than `current`.
fn select(body: &str, platform: &str, current: &str) -> Result<Option<Update>, String> {
    let manifest: Manifest =
        serde_json::from_str(body).map_err(|e| format!("更新清单格式错误：{e}"))?;
    if !is_newer(&manifest.version, current) {
        return Ok(None);
    }
    let Some(platform) = manifest.platforms.get(platform) else {
        return Err(format!(
            "更新清单没有 {} 的安装包（当前版本 {}）",
            platform, manifest.version
        ));
    };
    Ok(Some(Update {
        version: manifest.version,
        notes: manifest.notes,
        url: platform.url.clone(),
        signature: platform.signature.clone(),
    }))
}

/// Numeric semver-ish comparison; a suffix (`-rc1`, `-dirty`) is ignored.
fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches('v')
            .split('-')
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(candidate), parse(current));
    let len = a.len().max(b.len());
    for i in 0..len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

fn verify(data: &[u8], signature: &str) -> Result<(), String> {
    use base64::Engine as _;
    let key_file = base64::engine::general_purpose::STANDARD
        .decode(PUBLIC_KEY_B64)
        .map_err(|e| format!("公钥解码失败：{e}"))?;
    let key_file = String::from_utf8(key_file).map_err(|e| format!("公钥格式错误：{e}"))?;
    let public_key =
        minisign_verify::PublicKey::decode(&key_file).map_err(|e| format!("公钥无效：{e}"))?;
    // latest.json carries base64(minisign `.sig` file), exactly like Tauri.
    let signature_file = base64::engine::general_purpose::STANDARD
        .decode(signature.trim())
        .map_err(|e| format!("签名解码失败：{e}"))?;
    let signature_file =
        String::from_utf8(signature_file).map_err(|e| format!("签名格式错误：{e}"))?;
    let signature = minisign_verify::Signature::decode(&signature_file)
        .map_err(|e| format!("签名无效：{e}"))?;
    public_key
        .verify(data, &signature, false)
        .map_err(|e| format!("签名校验失败：{e}"))
}

fn staging_dir() -> PathBuf {
    std::env::temp_dir().join(format!("danmo-work-update-{APP_VERSION}"))
}

/// Download the artifact for `update` and verify its signature.
pub fn download(update: &Update) -> Result<PathBuf, String> {
    let name = update
        .url
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty() && !n.contains('?'))
        .unwrap_or("danmo-work-update.bin");
    let dir = staging_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建更新目录：{e}"))?;
    let path = dir.join(name);

    let resp = agent()
        .get(&update.url)
        .call()
        .map_err(|e| format!("下载更新失败：{e}"))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(MAX_ARTIFACT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("下载更新失败：{e}"))?;
    if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err("更新包过大，已中止".to_owned());
    }
    verify(&bytes, &update.signature)?;
    std::fs::write(&path, &bytes).map_err(|e| format!("写入更新包失败：{e}"))?;
    Ok(path)
}

/// Apply a verified artifact and restart. Returns an error instead of exiting
/// when this build cannot replace itself (dev builds, distro installs).
pub fn apply(artifact: &Path) -> Result<(), String> {
    platform::apply(artifact)?;
    crate::backend::shutdown();
    std::process::exit(0);
}

/// Run a detached helper and let it wait for this process to be gone.
fn spawn_detached(mut command: Command) -> Result<(), String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn().map(|_| ()).map_err(|e| e.to_string())
}

fn wait_script(pid: u32, body: &str) -> Result<PathBuf, String> {
    let dir = staging_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("apply-update.sh");
    let script = format!(
        "#!/bin/sh\nset -e\npid=\"{pid}\"\nwhile kill -0 \"$pid\" 2>/dev/null; do\n  sleep 0.2\ndone\nsleep 0.3\n{body}\n"
    );
    std::fs::write(&path, script).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path)
            .map_err(|e| e.to_string())?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

fn sh(script: &Path, args: &[String]) -> Result<(), String> {
    let mut cmd = Command::new("sh");
    cmd.arg(script);
    for arg in args {
        cmd.arg(arg);
    }
    spawn_detached(cmd).map_err(|e| format!("启动安装脚本失败：{e}"))
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    /// `.../Danmo Work.app/Contents/MacOS/danmo-work-native` → `Danmo Work.app`.
    fn app_bundle() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let contents = exe.parent()?.parent()?;
        if contents.file_name()? != "Contents" {
            return None;
        }
        let app = contents.parent()?;
        (app.extension()? == "app").then(|| app.to_path_buf())
    }

    /// Swaps the bundle after this process exits and reopens it.
    pub(super) fn swap_body(dest: &Path, new_app: &Path) -> String {
        format!(
            "rm -rf \"{dest}.old\"\nif [ -d \"{dest}\" ]; then mv \"{dest}\" \"{dest}.old\"; fi\nditto \"{new}\" \"{dest}\"\nxattr -cr \"{dest}\" 2>/dev/null || true\nopen \"{dest}\"\nrm -rf \"{dest}.old\"",
            dest = dest.display(),
            new = new_app.display(),
        )
    }

    pub fn apply(artifact: &Path) -> Result<(), String> {
        let dest = app_bundle().ok_or_else(|| {
            "自升级只支持安装到「应用程序」的 .app；开发构建请用 make pack-native-macos".to_owned()
        })?;
        let dir = staging_dir().join("extracted");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("解压目录创建失败：{e}"))?;
        let status = Command::new("tar")
            .arg("-xzf")
            .arg(artifact)
            .arg("-C")
            .arg(&dir)
            .status()
            .map_err(|e| format!("解压更新包失败：{e}"))?;
        if !status.success() {
            return Err("解压更新包失败（tar 返回错误）".to_owned());
        }
        let new_app = std::fs::read_dir(&dir)
            .map_err(|e| format!("读取解压结果失败：{e}"))?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .ok_or_else(|| "更新包里没有 .app".to_owned())?;

        let script = wait_script(std::process::id(), &swap_body(&dest, &new_app))?;
        sh(&script, &[])
    }
}

#[cfg(all(test, target_os = "macos"))]
mod mac_tests {
    use super::*;

    #[test]
    fn swap_body_replaces_the_bundle_and_reopens_it() {
        let root = std::env::temp_dir().join("danmo-work-swap-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // Old bundle, new bundle, and a stub `open` that records the call.
        let dest = root.join("Danmo Work.app");
        let new_app = root.join("staging").join("Danmo Work.app");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::create_dir_all(&new_app).unwrap();
        std::fs::write(dest.join("version"), "0.9.99").unwrap();
        std::fs::write(new_app.join("version"), "9.9.9").unwrap();

        let stub_dir = root.join("stub");
        std::fs::create_dir_all(&stub_dir).unwrap();
        let marker = root.join("opened.txt");
        let stub = stub_dir.join("open");
        std::fs::write(
            &stub,
            format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", marker.display()),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&stub).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&stub, perms).unwrap();
        }

        // A pid that is already gone, so the wait loop returns immediately.
        let dead_pid = {
            let mut child = Command::new("sh").arg("-c").arg("exit 0").spawn().unwrap();
            let pid = child.id();
            let _ = child.wait();
            pid
        };

        let script = wait_script(dead_pid, &platform::swap_body(&dest, &new_app)).unwrap();
        let path_env = format!(
            "{}:{}",
            stub_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let status = Command::new("sh")
            .arg(&script)
            .env("PATH", path_env)
            .status()
            .expect("run swap script");
        assert!(status.success(), "swap script failed: {status:?}");

        let installed = std::fs::read_to_string(dest.join("version")).unwrap();
        assert_eq!(installed, "9.9.9");
        assert!(
            !root.join("Danmo Work.app.old").exists(),
            "backup left behind"
        );
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            dest.to_string_lossy()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
#[cfg(target_os = "linux")]
mod platform {
    use super::*;

    /// The AppImage file the user actually launched (set by the AppImage runtime).
    fn appimage_path() -> Option<PathBuf> {
        let path = std::env::var_os("APPIMAGE").map(PathBuf::from)?;
        path.is_file().then_some(path)
    }

    pub fn apply(artifact: &Path) -> Result<(), String> {
        let dest = appimage_path()
            .ok_or_else(|| "自升级只支持 AppImage；deb 安装请用新的安装包升级".to_owned())?;
        let body = format!(
            "rm -f \"{dest}.old\"\nif [ -f \"{dest}\" ]; then mv \"{dest}\" \"{dest}.old\"; fi\ncp -f \"{src}\" \"{dest}\"\nchmod +x \"{dest}\"\nexec \"{dest}\"\n",
            dest = dest.display(),
            src = artifact.display(),
        );
        let script = wait_script(std::process::id(), &body)?;
        sh(&script, &[])
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;

    pub fn apply(artifact: &Path) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
        let dir = exe
            .parent()
            .ok_or_else(|| "无法定位安装目录".to_owned())?
            .to_path_buf();
        if !dir.join("danmo-work-backend.exe").exists() {
            return Err("自升级只支持安装版；开发构建请用 make pack-native-windows".to_owned());
        }

        let extracted = staging_dir().join("extracted");
        let _ = std::fs::remove_dir_all(&extracted);
        std::fs::create_dir_all(&extracted).map_err(|e| e.to_string())?;
        let status = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                    artifact.display(),
                    extracted.display()
                ),
            ])
            .status()
            .map_err(|e| format!("解压更新包失败：{e}"))?;
        if !status.success() {
            return Err("解压更新包失败（Expand-Archive 返回错误）".to_owned());
        }
        let setup = std::fs::read_dir(&extracted)
            .map_err(|e| format!("读取解压结果失败：{e}"))?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.extension().is_some_and(|ext| ext == "exe")
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.contains("setup"))
            })
            .ok_or_else(|| "更新包里没有安装器".to_owned())?;

        // The NSIS installer is per-user and silent (`/S`); it relaunches the app
        // itself and taskkills leftovers during install.
        let mut cmd = Command::new(&setup);
        cmd.arg("/S");
        spawn_detached(cmd).map_err(|e| format!("启动安装器失败：{e}"))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod platform {
    pub fn apply(_: &std::path::Path) -> Result<(), String> {
        Err("当前平台不支持自升级".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signed with the real `updater.key` over `TEST_VECTOR` (signatures are
    /// public; the private key never leaves the maintainer's machine).
    const TEST_VECTOR: &[u8] = b"danmo-work updater test vector\n";
    const TEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTZXpUdnQxOWxocDN4ZUtaQWVsbWNqdWx2aGc3QVJzb1EyWUV2Y3JoU0gyclY3Rm9Ucm9FbjJwR3hiaXBBTGNGamd1Mkl4NmRnUG0vRExFRVVJYU1kTW55Q1U2UWNNa3dNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3MTM3ODM3CWZpbGU6dXBkYXRlci10ZXN0LXZlY3Rvci50eHQKK2xuSjZ6aEkwRmVUQnBKTEx3ZDdaT3FjSXZFR1dFWFA5ZjJRZFd2ZTFjTWlsRGtsbnN2NUhrR0pJckpncnR0djJoWkg5dFNPL2lyeEI5OUlNT0g1QkE9PQo=";

    #[test]
    fn verifies_a_real_signature() {
        verify(TEST_VECTOR, TEST_SIGNATURE).expect("signature should verify");
    }

    #[test]
    fn rejects_tampered_payload() {
        assert!(verify(b"danmo-work updater test vector!\n", TEST_SIGNATURE).is_err());
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.10.0", "0.9.86"));
        assert!(is_newer("0.9.87", "0.9.86"));
        assert!(is_newer("1.0", "0.99.99"));
        assert!(!is_newer("0.9.86", "0.9.86"));
        assert!(!is_newer("0.9.85", "0.9.86"));
        assert!(!is_newer("v0.9.86-dirty", "0.9.86"));
        assert!(is_newer("0.9.87-rc1", "0.9.86"));
    }

    #[test]
    fn selects_newer_platform_entry() {
        let body = r#"{"version":"9.9.9","notes":"n","platforms":{"darwin-aarch64":{"signature":"sig","url":"https://x/y.app.tar.gz"}}}"#;
        let update = select(body, "darwin-aarch64", "0.9.86")
            .unwrap()
            .expect("newer version");
        assert_eq!(update.version, "9.9.9");
        assert_eq!(update.url, "https://x/y.app.tar.gz");
        assert_eq!(update.signature, "sig");
        assert!(select(body, "linux-x86_64", "0.9.86").is_err());
        assert!(select(body, "darwin-aarch64", "9.9.9").unwrap().is_none());
    }
}
