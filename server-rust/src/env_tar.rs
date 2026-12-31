use std::path::{Path, PathBuf};

use crate::json::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

const DEFAULT_GITHUB_REPO: &str = "danmo-ai/danmo-work";

pub fn app_version() -> String {
    std::env::var("DANMO_APP_VERSION")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            option_env!("DANMO_APP_VERSION")
                .unwrap_or("dev")
                .to_string()
        })
}

pub fn env_dir() -> PathBuf {
    let dir = crate::product_config::default_work_home().join("env");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn linux_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" | "amd64" => "amd64".into(),
        "aarch64" | "arm64" => "arm64".into(),
        _ => "amd64".into(),
    }
}

pub fn normalize_arch(arch: &str) -> String {
    match arch.trim().to_lowercase().as_str() {
        "" => linux_arch(),
        "amd64" | "x86_64" | "x64" => "amd64".into(),
        "arm64" | "aarch64" => "arm64".into(),
        other => other.to_string(),
    }
}

pub fn normalize_profile(profile: &str) -> String {
    match profile.trim().to_lowercase().as_str() {
        "" | "cli" => "cli".into(),
        "desktop" => "desktop".into(),
        other => other.to_string(),
    }
}

pub fn asset_file_name_profile(profile: &str, arch: &str) -> String {
    let arch = normalize_arch(arch);
    match normalize_profile(profile).as_str() {
        "desktop" => format!("danmo-work-env-desktop-linux-{arch}.tar.gz"),
        _ => format!("danmo-work-env-linux-{arch}.tar.gz"),
    }
}

pub fn install_path_profile(dir: &Path, profile: &str, arch: &str) -> PathBuf {
    dir.join(asset_file_name_profile(profile, arch))
}

pub fn github_repo() -> String {
    std::env::var("WORK_GITHUB_REPO")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.into())
}

pub fn release_download_url_profile(version: &str, profile: &str, arch: &str) -> String {
    let repo = github_repo();
    let name = asset_file_name_profile(profile, arch);
    let version = version.trim().trim_start_matches('v');
    if version.is_empty()
        || version == "dev"
        || version.starts_with("dev-")
        || version.contains("dirty")
    {
        format!("https://github.com/{repo}/releases/latest/download/{name}")
    } else {
        format!("https://github.com/{repo}/releases/download/v{version}/{name}")
    }
}

fn file_exists(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| !metadata.is_dir())
        .unwrap_or(false)
}

fn arch_tar_names_profile(dir: &Path, profile: &str, arch: &str) -> Vec<PathBuf> {
    match normalize_profile(profile).as_str() {
        "desktop" => vec![
            dir.join(format!("danmo-work-env-desktop-linux-{arch}.tar.gz")),
            dir.join("danmo-work-env-desktop.tar.gz"),
            dir.join(format!("danmo-work-env-desktop-linux-{arch}.tar")),
            dir.join("danmo-work-env-desktop.tar"),
        ],
        _ => vec![
            dir.join(format!("danmo-work-env-linux-{arch}.tar.gz")),
            dir.join("danmo-work-env.tar.gz"),
            dir.join(format!("danmo-work-env-linux-{arch}.tar")),
            dir.join("danmo-work-env.tar"),
        ],
    }
}

pub fn resolve_tar_path_profile(override_path: &str, profile: &str) -> String {
    let profile = normalize_profile(profile);
    if !override_path.trim().is_empty() {
        let path = PathBuf::from(override_path.trim());
        return if file_exists(&path) {
            path.to_string_lossy().into_owned()
        } else {
            String::new()
        };
    }
    if profile == "cli" {
        if let Ok(value) = std::env::var("WORK_ENV_TAR") {
            let value = value.trim();
            if !value.is_empty() && file_exists(Path::new(value)) {
                return value.to_string();
            }
        }
    } else if profile == "desktop" {
        if let Ok(value) = std::env::var("WORK_ENV_DESKTOP_TAR") {
            let value = value.trim();
            if !value.is_empty() && file_exists(Path::new(value)) {
                return value.to_string();
            }
        }
    }
    let arch = linux_arch();
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        candidates.extend(arch_tar_names_profile(
            &PathBuf::from(home).join(".danmo-work").join("env"),
            &profile,
            &arch,
        ));
    }
    if let Ok(root) = std::env::var("DQ_ROOT") {
        let root = root.trim();
        if !root.is_empty() {
            candidates.extend(arch_tar_names_profile(
                &Path::new(root).join("out").join("env"),
                &profile,
                &arch,
            ));
        }
    }
    candidates.extend(arch_tar_names_profile(
        &Path::new(".").join("out").join("env"),
        &profile,
        &arch,
    ));
    for candidate in candidates {
        if file_exists(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }
    String::new()
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TarInfo {
    pub present: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub bytes: u64,
    pub arch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub profile: String,
    pub download_url: String,
    pub asset_name: String,
    #[serde(skip_serializing_if = "is_false")]
    pub recommended: bool,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}
fn is_false(value: &bool) -> bool {
    !*value
}

pub fn inspect_tar_profile_in(dir: &Path, version: &str, profile: &str, arch: &str) -> TarInfo {
    let profile = normalize_profile(profile);
    let arch = normalize_arch(arch);
    let mut info = TarInfo {
        arch: arch.clone(),
        profile: profile.clone(),
        download_url: release_download_url_profile(version, &profile, &arch),
        asset_name: asset_file_name_profile(&profile, &arch),
        recommended: arch == linux_arch(),
        path: install_path_profile(dir, &profile, &arch)
            .to_string_lossy()
            .into_owned(),
        ..Default::default()
    };
    let path = install_path_profile(dir, &profile, &arch);
    if let Ok(metadata) = std::fs::metadata(&path) {
        if !metadata.is_dir() {
            info.present = true;
            info.path = path.to_string_lossy().into_owned();
            info.bytes = metadata.len();
            return info;
        }
    }
    if arch == linux_arch() {
        let resolved = resolve_tar_path_profile("", &profile);
        if !resolved.is_empty() {
            if let Ok(metadata) = std::fs::metadata(&resolved) {
                if !metadata.is_dir() {
                    info.present = true;
                    info.path = resolved;
                    info.bytes = metadata.len();
                }
            }
        }
    }
    info
}

pub fn inspect_tar_profile(version: &str, profile: &str, arch: &str) -> TarInfo {
    inspect_tar_profile_in(&env_dir(), version, profile, arch)
}

pub fn list_tar_variants_profile_in(dir: &Path, version: &str, profile: &str) -> Vec<TarInfo> {
    ["amd64", "arm64"]
        .iter()
        .map(|arch| inspect_tar_profile_in(dir, version, profile, arch))
        .collect()
}

pub fn list_tar_variants_profile(version: &str, profile: &str) -> Vec<TarInfo> {
    list_tar_variants_profile_in(&env_dir(), version, profile)
}

pub async fn download_env_tar_to(
    dir: &Path,
    version: &str,
    profile: &str,
    arch: &str,
    url: &str,
) -> Result<TarInfo, String> {
    let profile = normalize_profile(profile);
    let arch = normalize_arch(arch);
    if arch != "amd64" && arch != "arm64" {
        return Err(format!(
            "download env tar: unsupported arch {arch:?} (amd64|arm64)"
        ));
    }
    let dest = install_path_profile(dir, &profile, &arch);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let tmp = PathBuf::from(format!("{}.partial", dest.to_string_lossy()));
    let _ = std::fs::remove_file(&tmp);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30 * 60))
        .build()
        .map_err(|error| format!("download env tar: {error}"))?;
    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "danmo-work-env-tar")
        .send()
        .await
        .map_err(|error| format!("download env tar: {error}"))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!(
            "download env tar: HTTP {} for {url}",
            response.status().as_u16()
        ));
    }
    let mut file = std::fs::File::create(&tmp).map_err(|error| error.to_string())?;
    let mut response = response;
    let mut bytes: u64 = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("download env tar: {error}"))?
    {
        use std::io::Write;
        if let Err(error) = file.write_all(&chunk) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error.to_string());
        }
        bytes += chunk.len() as u64;
    }
    drop(file);
    if bytes < 1024 {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("download env tar: file too small ({bytes} bytes)"));
    }
    if let Err(error) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error.to_string());
    }
    if arch == linux_arch() && profile == "cli" {
        let alias = dir.join("danmo-work-env.tar.gz");
        let _ = std::fs::remove_file(&alias);
        #[cfg(unix)]
        {
            if std::os::unix::fs::symlink(&dest, &alias).is_err() {
                let _ = std::fs::copy(&dest, &alias);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = std::fs::copy(&dest, &alias);
        }
    }
    let mut info = inspect_tar_profile_in(dir, version, &profile, &arch);
    info.present = true;
    info.path = dest.to_string_lossy().into_owned();
    info.bytes = bytes;
    info.download_url = url.to_string();
    Ok(info)
}

pub(crate) async fn environment_status_value(
    state: &crate::AppState,
) -> Result<Value, crate::ApiError> {
    let runtime = crate::config_manager(state)?
        .runtime_config()
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    let sandbox = runtime.get("sandbox").cloned().unwrap_or_else(|| json!({}));
    let profile = normalize_profile(
        sandbox
            .get("profile")
            .and_then(Value::as_str)
            .unwrap_or("cli"),
    );
    let desktop_width = sandbox
        .get("desktopWidth")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .unwrap_or(1024);
    let version = app_version();
    let arch = linux_arch();
    let info = inspect_tar_profile(&version, &profile, &arch);
    // tarVariants always describes the CLI image so clients can show both profiles.
    let tar_variants = list_tar_variants_profile(&version, "cli");
    let desktop_variants = list_tar_variants_profile(&version, "desktop");
    let mut map = serde_json::Map::new();
    map.insert("backend".into(), json!("local"));
    map.insert("imageLoaded".into(), json!(false));
    map.insert("tarPresent".into(), json!(info.present));
    if !info.path.is_empty() {
        map.insert("tarPath".into(), json!(info.path));
    }
    if info.bytes > 0 {
        map.insert("tarBytes".into(), json!(info.bytes));
    }
    if !info.arch.is_empty() {
        map.insert("tarArch".into(), json!(info.arch));
    }
    if !info.download_url.is_empty() {
        map.insert("downloadUrl".into(), json!(info.download_url));
    }
    if !info.asset_name.is_empty() {
        map.insert("assetName".into(), json!(info.asset_name));
    }
    if !tar_variants.is_empty() {
        map.insert("tarVariants".into(), json!(tar_variants));
    }
    if !desktop_variants.is_empty() {
        map.insert("desktopTarVariants".into(), json!(desktop_variants));
    }
    map.insert("resources".into(), json!({}));
    map.insert("degraded".into(), json!(false));
    let _ = (desktop_width, sandbox);
    let mut value = Value::Object(map);
    if let Some(runtime) = crate::sandbox_runtime(state) {
        if info.present {
            runtime.notify_tar_installed();
        }
        if let Ok(Some(fields)) = runtime.environment_status_fields() {
            if let (Some(target), Some(fields)) = (value.as_object_mut(), fields.as_object()) {
                for (key, field) in fields {
                    target.insert(key.clone(), field.clone());
                }
            }
        }
    }
    Ok(value)
}

pub(crate) async fn environment_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    Ok(Json(environment_status_value(&state).await?))
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct DownloadEnvironmentTarRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    arch: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    profile: String,
}

pub(crate) async fn download_environment_tar(
    State(state): State<crate::AppState>,
    crate::json::LenientJson(request): crate::json::LenientJson<DownloadEnvironmentTarRequest>,
) -> Response {
    let request = request.unwrap_or_default();
    let arch = normalize_arch(&request.arch);
    let profile = normalize_profile(&request.profile);
    let version = app_version();
    let url = release_download_url_profile(&version, &profile, &arch);
    let dir = env_dir();
    match download_env_tar_to(&dir, &version, &profile, &arch, &url).await {
        Ok(info) => {
            let status = environment_status_value(&state)
                .await
                .unwrap_or_else(|_| json!({}));
            Json(json!({"tar": info, "status": status})).into_response()
        }
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": error,
                "downloadUrl": url,
                "arch": arch,
                "profile": profile,
            })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_tar_names_urls_and_normalization() {
        assert_eq!(normalize_arch("x86_64"), "amd64");
        assert_eq!(normalize_arch("aarch64"), "arm64");
        assert_eq!(normalize_arch(""), linux_arch());
        assert_eq!(normalize_profile(""), "cli");
        assert_eq!(normalize_profile(" Desktop "), "desktop");
        assert_eq!(
            asset_file_name_profile("cli", "amd64"),
            "danmo-work-env-linux-amd64.tar.gz"
        );
        assert_eq!(
            asset_file_name_profile("desktop", "arm64"),
            "danmo-work-env-desktop-linux-arm64.tar.gz"
        );
        let url = release_download_url_profile("1.2.3", "cli", "amd64");
        assert!(url.ends_with("/releases/download/v1.2.3/danmo-work-env-linux-amd64.tar.gz"));
        let latest = release_download_url_profile("dev-rust", "desktop", "arm64");
        assert!(
            latest.ends_with("/releases/latest/download/danmo-work-env-desktop-linux-arm64.tar.gz")
        );
        let temp = tempfile::tempdir().unwrap();
        let p = install_path_profile(temp.path(), "desktop", "arm64");
        std::fs::write(&p, b"tar").unwrap();
        let info = inspect_tar_profile_in(temp.path(), "1.2.3", "desktop", "arm64");
        assert!(info.present);
        assert_eq!(info.bytes, 3);
        assert_eq!(info.path, p.to_string_lossy());
        let variants = list_tar_variants_profile_in(temp.path(), "1.2.3", "desktop");
        assert_eq!(variants.len(), 2);
    }

    #[tokio::test]
    async fn download_env_tar_writes_partial_atomically_and_rejects_small_files() {
        let server = wiremock::MockServer::start().await;
        let payload = vec![b'x'; 4096];
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/good.tar.gz"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(payload.clone()))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/small.tar.gz"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(b"tiny".to_vec()))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/missing.tar.gz"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let arch = linux_arch();
        let url = format!("{}/good.tar.gz", server.uri());
        let info = download_env_tar_to(temp.path(), "1.2.3", "cli", &arch, &url)
            .await
            .unwrap();
        assert!(info.present);
        assert_eq!(info.bytes, 4096);
        assert!(Path::new(&info.path).is_file());
        assert!(!temp.path().join(format!("{}.partial", info.path)).exists());
        assert!(temp.path().join("danmo-work-env.tar.gz").exists());

        let error = download_env_tar_to(
            temp.path(),
            "1.2.3",
            "cli",
            "arm64",
            &format!("{}/small.tar.gz", server.uri()),
        )
        .await
        .unwrap_err();
        assert!(error.contains("file too small"));
        let error = download_env_tar_to(
            temp.path(),
            "1.2.3",
            "desktop",
            "amd64",
            &format!("{}/missing.tar.gz", server.uri()),
        )
        .await
        .unwrap_err();
        assert!(error.contains("HTTP 404"));
        let error = download_env_tar_to(
            temp.path(),
            "1.2.3",
            "cli",
            "riscv64",
            &format!("{}/good.tar.gz", server.uri()),
        )
        .await
        .unwrap_err();
        assert!(error.contains("unsupported arch"));
    }
}
