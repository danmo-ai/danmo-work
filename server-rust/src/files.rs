use std::{
    io::Write,
    path::{Path, PathBuf},
};

use agent_core::{WorkspaceAccess, WorkspaceContext};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use danmo_agent::{AgentError, EmbeddedAgent};
use path_clean::PathClean;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{product::ProductError, project::ProjectManager};

const MAX_TEXT_BYTES: usize = 8 << 20;
pub const MAX_UPLOAD_BYTES: usize = 50 << 20;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileNode {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub size: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<FileNode>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileContent {
    pub name: String,
    pub path: String,
    pub size: u64,
    /// Last modification time, milliseconds since the Unix epoch (0 if unknown).
    pub modified: u64,
    pub content_type: String,
    pub content: String,
    pub binary: bool,
    /// Content hash used for optimistic-concurrency checks on write.
    pub revision: String,
}

impl ProjectManager {
    pub fn list_files(
        &self,
        project_id: &str,
        sub_path: &str,
    ) -> Result<Vec<FileNode>, ProductError> {
        let context = self
            .workspace_context(project_id)
            .ok_or_else(|| ProductError::NotFound(format!("project {project_id}")))?;
        let target = resolve_rest_workspace_path(&context, sub_path, false)?;
        let (root, prefix) = display_root(&context, &target);
        let mut nodes = vec![];
        let entries = std::fs::read_dir(&target).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ProductError::Invalid(format!(
                "open {}: no such file or directory",
                target.display()
            )),
            _ => ProductError::Io(error),
        })?;
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let metadata = entry.metadata()?;
            nodes.push(FileNode {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: format!(
                    "{}{}",
                    prefix,
                    path.strip_prefix(&root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/")
                ),
                is_dir: metadata.is_dir(),
                size: if metadata.is_file() {
                    metadata.len()
                } else {
                    0
                },
                children: vec![],
            });
        }
        nodes.sort_by(|left, right| {
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.name.cmp(&right.name))
        });
        Ok(nodes)
    }

    pub fn read_file_raw(
        &self,
        project_id: &str,
        sub_path: &str,
    ) -> Result<(Vec<u8>, String), ProductError> {
        let context = self
            .workspace_context(project_id)
            .ok_or_else(|| ProductError::NotFound(format!("project {project_id}")))?;
        let target = resolve_rest_workspace_path(&context, sub_path, false)?;
        if target.is_dir() {
            return Err(ProductError::Invalid(
                "cannot read directory as file".into(),
            ));
        }
        let content_type = raw_content_type(&target);
        let data = std::fs::read(&target).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ProductError::Invalid(format!(
                "stat {}: no such file or directory",
                target.display()
            )),
            _ => ProductError::Io(error),
        })?;
        Ok((data, content_type))
    }

    pub fn read_file_content(
        &self,
        project_id: &str,
        sub_path: &str,
    ) -> Result<FileContent, ProductError> {
        let context = self
            .workspace_context(project_id)
            .ok_or_else(|| ProductError::NotFound(format!("project {project_id}")))?;
        let target = resolve_rest_workspace_path(&context, sub_path, false)?;
        let metadata = std::fs::metadata(&target)?;
        if metadata.is_dir() {
            return Err(ProductError::Invalid(
                "cannot read directory as file".into(),
            ));
        }
        let ext = target
            .extension()
            .map(|value| format!(".{}", value.to_string_lossy()))
            .unwrap_or_default();
        let mut content_type = mime_type_by_extension(&ext);
        if content_type.is_empty() {
            content_type = "text/plain".into();
        }
        let binary = !(content_type.starts_with("text/")
            || matches!(
                content_type.as_str(),
                "application/json" | "application/javascript" | "application/xml" | "image/svg+xml"
            ));
        let mut data = std::fs::read(&target)?;
        let revision = file_revision(&data);
        let truncated = !binary && data.len() > MAX_TEXT_BYTES;
        if truncated {
            data.truncate(MAX_TEXT_BYTES);
        }
        let content = if binary {
            format!("data:{content_type};base64,{}", STANDARD.encode(data))
        } else {
            let mut content = match decode_project_text_bytes(&data) {
                Ok(text) => text,
                Err(()) => String::from_utf8_lossy(&data).into_owned(),
            };
            if truncated {
                content.push_str("\n\n... (file truncated)");
            }
            content
        };
        Ok(FileContent {
            name: target
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path: sub_path.into(),
            size: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as u64)
                .unwrap_or(0),
            content_type,
            content,
            binary,
            revision,
        })
    }

    pub fn write_file_content(
        &self,
        project_id: &str,
        sub_path: &str,
        content: &str,
    ) -> Result<(), ProductError> {
        self.write_file_content_cas(project_id, sub_path, content, None)
            .map(|_| ())
    }

    pub fn write_file_content_cas(
        &self,
        project_id: &str,
        sub_path: &str,
        content: &str,
        base_revision: Option<&str>,
    ) -> Result<String, ProductError> {
        self.write_file_bytes_cas(project_id, sub_path, content.as_bytes(), base_revision)
    }

    /// Decode a base64 data URL (or bare base64) and write the bytes.
    pub fn write_file_data_url(
        &self,
        project_id: &str,
        sub_path: &str,
        content: &str,
    ) -> Result<(), ProductError> {
        self.write_file_data_url_cas(project_id, sub_path, content, None)
            .map(|_| ())
    }

    pub fn write_file_data_url_cas(
        &self,
        project_id: &str,
        sub_path: &str,
        content: &str,
        base_revision: Option<&str>,
    ) -> Result<String, ProductError> {
        let encoded = content
            .split_once(";base64,")
            .map(|(_, encoded)| encoded)
            .unwrap_or(content);
        let bytes = STANDARD
            .decode(encoded.trim())
            .map_err(|_| ProductError::Invalid("invalid base64 content".into()))?;
        self.write_file_bytes_cas(project_id, sub_path, &bytes, base_revision)
    }

    pub fn write_file_bytes(
        &self,
        project_id: &str,
        sub_path: &str,
        data: &[u8],
    ) -> Result<(), ProductError> {
        self.write_file_bytes_cas(project_id, sub_path, data, None)
            .map(|_| ())
    }

    pub fn write_file_bytes_cas(
        &self,
        project_id: &str,
        sub_path: &str,
        data: &[u8],
        base_revision: Option<&str>,
    ) -> Result<String, ProductError> {
        if sub_path.trim().is_empty() {
            return Err(ProductError::Invalid("path is required".into()));
        }
        let context = self
            .workspace_context(project_id)
            .ok_or_else(|| ProductError::NotFound(format!("project {project_id}")))?;
        let target = resolve_rest_workspace_path(&context, sub_path, true)?;
        if let Some(expected) = base_revision {
            let current = std::fs::read(&target).map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    ProductError::Conflict(format!("file changed or was deleted: {sub_path}"))
                } else {
                    ProductError::Io(error)
                }
            })?;
            if file_revision(&current) != expected {
                return Err(ProductError::Conflict(format!(
                    "file revision conflict: {sub_path}"
                )));
            }
        }
        let parent = target
            .parent()
            .ok_or_else(|| ProductError::Invalid("path is required".into()))?;
        std::fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(data)?;
        temporary
            .persist(&target)
            .map_err(|error| ProductError::Io(error.error))?;
        Ok(file_revision(data))
    }

    pub fn upload_file(
        &self,
        project_id: &str,
        filename: &str,
        data: &[u8],
    ) -> Result<String, ProductError> {
        let name = sanitize_upload_filename(filename);
        let root = self.resolve_files_root(project_id)?;
        let path = Path::new(&name);
        let extension = path
            .extension()
            .map(|value| format!(".{}", value.to_string_lossy()))
            .unwrap_or_default();
        let base = name.strip_suffix(&extension).unwrap_or(&name).to_owned();
        for index in 0..1000 {
            let candidate = if index == 0 {
                name.clone()
            } else {
                format!("{base}_{index}{extension}")
            };
            let relative = PathBuf::from("uploads").join(candidate);
            if !root.join(&relative).exists() {
                let relative = relative.to_string_lossy().replace('\\', "/");
                self.write_file_bytes(project_id, &relative, data)?;
                return Ok(relative);
            }
        }
        Err(ProductError::Invalid(
            "could not allocate unique upload path".into(),
        ))
    }

    pub(crate) fn resolve_file_path(
        &self,
        project_id: &str,
        sub_path: &str,
        mutable: bool,
    ) -> Result<PathBuf, ProductError> {
        let context = self
            .workspace_context(project_id)
            .ok_or_else(|| ProductError::NotFound(format!("project {project_id}")))?;
        resolve_workspace_path(&context, sub_path, mutable)
    }

    pub(crate) fn resolve_rest_file_path(
        &self,
        project_id: &str,
        sub_path: &str,
        mutable: bool,
    ) -> Result<PathBuf, ProductError> {
        let root = self.resolve_files_root(project_id)?;
        resolve_rest_project_path(&root, sub_path, mutable)
    }

    pub(crate) fn resolve_files_root(&self, project_id: &str) -> Result<PathBuf, ProductError> {
        let root = if project_id.is_empty() {
            (*self.data_dir).clone()
        } else {
            let project = self.store.project(project_id)?;
            if project.directory.is_empty() {
                self.project_dir(project_id).join("files")
            } else {
                PathBuf::from(project.directory)
            }
        }
        .clean();
        std::fs::create_dir_all(&root)?;
        Ok(root)
    }
}

fn file_revision(data: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(data))
}

fn resolve_rest_workspace_path(
    context: &WorkspaceContext,
    sub_path: &str,
    mutable: bool,
) -> Result<PathBuf, ProductError> {
    if sub_path.starts_with('@') || Path::new(sub_path).is_absolute() {
        if sub_path == "/" {
            return resolve_rest_project_path(&context.root, "", mutable);
        }
        resolve_workspace_path(context, sub_path, mutable)
    } else {
        resolve_rest_project_path(&context.root, sub_path, mutable)
    }
}

fn display_root(context: &WorkspaceContext, target: &Path) -> (PathBuf, String) {
    if let Some(directory) = context
        .accessible_directories
        .iter()
        .filter(|directory| target.starts_with(&directory.path))
        .max_by_key(|directory| directory.path.components().count())
    {
        (directory.path.clone(), format!("@{}/", directory.alias))
    } else {
        (context.root.clone(), String::new())
    }
}

fn resolve_rest_project_path(
    root: &Path,
    sub_path: &str,
    mutable: bool,
) -> Result<PathBuf, ProductError> {
    // Join REST paths under the project root, treating a leading slash as
    // project-relative.
    let relative = sub_path.trim_start_matches('/');
    let target = root.join(relative).clean();
    if !target.starts_with(root) {
        return Err(ProductError::Invalid(
            "path escapes project directory".into(),
        ));
    }
    if mutable {
        ensure_no_symlink_escape(root, &target)?;
    }
    Ok(target)
}

pub(crate) fn resolve_workspace_path(
    context: &WorkspaceContext,
    sub_path: &str,
    mutable: bool,
) -> Result<PathBuf, ProductError> {
    let aliased = sub_path.strip_prefix('@').map(|value| {
        let split = value.find(['/', '\\']).unwrap_or(value.len());
        (
            &value[..split],
            value[split..].trim_start_matches(['/', '\\']),
        )
    });
    let (root, access, relative) = if let Some((alias, relative)) = aliased {
        if alias.eq_ignore_ascii_case("main") {
            (&context.root, WorkspaceAccess::ReadWrite, relative)
        } else {
            let directory = context
                .accessible_directories
                .iter()
                .find(|directory| directory.alias.eq_ignore_ascii_case(alias))
                .ok_or_else(|| {
                    ProductError::Invalid(format!(
                        "unknown workspace alias @{alias}; use workspace_list to inspect available roots"
                    ))
                })?;
            (&directory.path, directory.access, relative)
        }
    } else {
        let path = Path::new(sub_path);
        if path.is_absolute() {
            let target = canonicalize_allow_missing(path);
            if let Some(directory) = context
                .accessible_directories
                .iter()
                .find(|directory| target.starts_with(&directory.path))
            {
                if mutable && !directory.access.is_writable() {
                    return Err(read_only_error(&directory.alias, sub_path));
                }
                ensure_no_symlink_escape(&directory.path, &target)?;
                return Ok(target);
            }
            let main = canonicalize_allow_missing(&context.root);
            if !target.starts_with(&main) {
                return Err(ProductError::Invalid(
                    "path is outside the configured workspace directories".into(),
                ));
            }
            ensure_no_symlink_escape(&main, &target)?;
            return Ok(target);
        } else {
            (&context.root, WorkspaceAccess::ReadWrite, sub_path)
        }
    };
    if mutable && !access.is_writable() {
        let alias = aliased.map(|(alias, _)| alias).unwrap_or_default();
        return Err(read_only_error(alias, sub_path));
    }
    let path = Path::new(relative);
    let target = if path.is_absolute() && aliased.is_none() {
        path.clean()
    } else {
        root.join(path).clean()
    };
    if !target.starts_with(root) {
        return Err(ProductError::Invalid(
            "path escapes the selected workspace directory".into(),
        ));
    }
    ensure_no_symlink_escape(root, &target)?;
    Ok(target)
}

fn canonicalize_allow_missing(path: &Path) -> PathBuf {
    let mut probe = path;
    let mut missing = Vec::new();
    while !probe.exists() {
        let Some(name) = probe.file_name() else {
            return path.clean();
        };
        missing.push(name.to_owned());
        let Some(parent) = probe.parent() else {
            return path.clean();
        };
        probe = parent;
    }
    let mut resolved = std::fs::canonicalize(probe).unwrap_or_else(|_| probe.clean());
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    resolved
}

fn read_only_error(alias: &str, path: &str) -> ProductError {
    ProductError::Invalid(format!(
        "accessible directory {alias} is read-only; cannot write {path:?}. Write in the main directory or ask the user to grant read_write access"
    ))
}

fn ensure_no_symlink_escape(root: &Path, target: &Path) -> Result<(), ProductError> {
    let Ok(real_root) = root.canonicalize() else {
        return Ok(());
    };
    let mut probe = target;
    loop {
        if let Ok(real) = probe.canonicalize() {
            if !real.starts_with(&real_root) {
                return Err(ProductError::Invalid(
                    "path escapes project directory via symlink".into(),
                ));
            }
            return Ok(());
        }
        let Some(parent) = probe.parent() else {
            return Ok(());
        };
        if parent == probe {
            return Ok(());
        }
        probe = parent;
    }
}

fn trim_trailing_incomplete_utf8(mut data: &[u8]) -> &[u8] {
    if data.is_empty() || std::str::from_utf8(data).is_ok() {
        return data;
    }
    for count in 1..=3usize {
        if count > data.len() {
            break;
        }
        let prefix = &data[..data.len() - count];
        if std::str::from_utf8(prefix).is_ok() {
            data = prefix;
            break;
        }
    }
    data
}

fn decode_utf16_project(data: &[u8], little_endian: bool) -> Result<String, ()> {
    if !data.len().is_multiple_of(2) {
        return Err(());
    }
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

fn decode_project_text_bytes(data: &[u8]) -> Result<String, ()> {
    if data.len() >= 2 {
        if data.starts_with(&[0xFF, 0xFE]) {
            return decode_utf16_project(&data[2..], true);
        }
        if data.starts_with(&[0xFE, 0xFF]) {
            return decode_utf16_project(&data[2..], false);
        }
    }
    let mut data = data;
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        data = &data[3..];
    }
    let data = trim_trailing_incomplete_utf8(data);
    if let Ok(text) = std::str::from_utf8(data) {
        return Ok(text.to_string());
    }
    let (decoded, _, _) = encoding_rs::GB18030.decode(data);
    Ok(decoded.into_owned())
}

fn raw_content_type(path: &Path) -> String {
    let ext = path
        .extension()
        .map(|value| format!(".{}", value.to_string_lossy()))
        .unwrap_or_default();
    let mut content_type = mime_type_by_extension(&ext);
    if content_type.is_empty() {
        content_type = match ext.as_str() {
            ".md" | ".markdown" => "text/markdown".into(),
            ".txt" | ".log" | ".csv" | ".tsv" => "text/plain".into(),
            ".xml" | ".rss" | ".atom" => "application/xml".into(),
            ".yml" | ".yaml" => "text/yaml".into(),
            _ => "application/octet-stream".into(),
        };
    }
    content_type
}

/// Resolve a MIME type from a built-in table augmented by system
/// mime.types/globs2 files (with the `text/*` charset default).
fn mime_type_by_extension(ext: &str) -> String {
    use std::sync::OnceLock;
    static TYPES: OnceLock<std::collections::HashMap<String, String>> = OnceLock::new();
    let types = TYPES.get_or_init(load_mime_types);
    types
        .get(&ext.to_ascii_lowercase())
        .cloned()
        .unwrap_or_default()
}

fn mime_types_builtin() -> Vec<(&'static str, &'static str)> {
    vec![
        (".ai", "application/postscript"),
        (".apk", "application/vnd.android.package-archive"),
        (".apng", "image/apng"),
        (".avif", "image/avif"),
        (".bin", "application/octet-stream"),
        (".bmp", "image/bmp"),
        (".com", "application/octet-stream"),
        (".css", "text/css; charset=utf-8"),
        (".csv", "text/csv; charset=utf-8"),
        (".doc", "application/msword"),
        (
            ".docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        (".ehtml", "text/html; charset=utf-8"),
        (".eml", "message/rfc822"),
        (".eps", "application/postscript"),
        (".exe", "application/octet-stream"),
        (".flac", "audio/flac"),
        (".gif", "image/gif"),
        (".gz", "application/gzip"),
        (".htm", "text/html; charset=utf-8"),
        (".html", "text/html; charset=utf-8"),
        (".ico", "image/vnd.microsoft.icon"),
        (".ics", "text/calendar; charset=utf-8"),
        (".jfif", "image/jpeg"),
        (".jpeg", "image/jpeg"),
        (".jpg", "image/jpeg"),
        (".js", "text/javascript; charset=utf-8"),
        (".json", "application/json"),
        (".m4a", "audio/mp4"),
        (".mjs", "text/javascript; charset=utf-8"),
        (".mp3", "audio/mpeg"),
        (".mp4", "video/mp4"),
        (".oga", "audio/ogg"),
        (".ogg", "audio/ogg"),
        (".ogv", "video/ogg"),
        (".opus", "audio/ogg"),
        (".pdf", "application/pdf"),
        (".pjp", "image/jpeg"),
        (".pjpeg", "image/jpeg"),
        (".png", "image/png"),
        (".ppt", "application/vnd.ms-powerpoint"),
        (
            ".pptx",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ),
        (".ps", "application/postscript"),
        (".rdf", "application/rdf+xml"),
        (".rtf", "application/rtf"),
        (".shtml", "text/html; charset=utf-8"),
        (".svg", "image/svg+xml"),
        (".text", "text/plain; charset=utf-8"),
        (".tif", "image/tiff"),
        (".tiff", "image/tiff"),
        (".txt", "text/plain; charset=utf-8"),
        (".vtt", "text/vtt; charset=utf-8"),
        (".wasm", "application/wasm"),
        (".wav", "audio/wav"),
        (".webm", "audio/webm"),
        (".webp", "image/webp"),
        (".xbl", "text/xml; charset=utf-8"),
        (".xbm", "image/x-xbitmap"),
        (".xht", "application/xhtml+xml"),
        (".xhtml", "application/xhtml+xml"),
        (".xls", "application/vnd.ms-excel"),
        (
            ".xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        (".xml", "text/xml; charset=utf-8"),
        (".xsl", "text/xml; charset=utf-8"),
        (".zip", "application/zip"),
    ]
}

fn set_mime_type(
    types: &mut std::collections::HashMap<String, String>,
    extension: &str,
    mime_type: &str,
) {
    let mut normalized = mime_type.to_string();
    if normalized.starts_with("text/") && !normalized.contains("charset=") {
        normalized.push_str("; charset=utf-8");
    }
    types.insert(extension.to_ascii_lowercase(), normalized);
}

fn load_mime_types() -> std::collections::HashMap<String, String> {
    let mut types = std::collections::HashMap::new();
    for (extension, mime_type) in mime_types_builtin() {
        set_mime_type(&mut types, extension, mime_type);
    }
    for globs in ["/usr/local/share/mime/globs2", "/usr/share/mime/globs2"] {
        if let Ok(text) = std::fs::read_to_string(globs) {
            for line in text.lines() {
                let fields: Vec<&str> = line.split(':').collect();
                if fields.len() < 3 || fields[0].is_empty() || fields[0].starts_with('#') {
                    continue;
                }
                let glob = fields[2];
                if !glob.starts_with("*.") {
                    continue;
                }
                let extension = &glob[1..];
                if !extension.contains(['?', '*', '['])
                    && !types.contains_key(&extension.to_ascii_lowercase())
                {
                    set_mime_type(&mut types, extension, fields[1]);
                }
            }
            return types;
        }
    }
    for filename in [
        "/etc/mime.types",
        "/etc/apache2/mime.types",
        "/etc/apache/mime.types",
        "/etc/httpd/conf/mime.types",
    ] {
        let Ok(text) = std::fs::read_to_string(filename) else {
            continue;
        };
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() <= 1 || fields[0].starts_with('#') {
                continue;
            }
            let mime_type = fields[0];
            for extension in &fields[1..] {
                if extension.starts_with('#') {
                    break;
                }
                set_mime_type(&mut types, &format!(".{extension}"), mime_type);
            }
        }
    }
    types
}

fn sanitize_upload_filename(filename: &str) -> String {
    let trimmed = filename.trim();
    let base = if trimmed.is_empty() {
        ".".to_string()
    } else {
        let stripped = trimmed.trim_end_matches('/');
        if stripped.is_empty() {
            "/".to_string()
        } else {
            stripped.rsplit('/').next().unwrap_or(stripped).to_string()
        }
    };
    let mut name = base.replace('\0', "").replace(['/', '\\'], "_");
    if name.is_empty() || name == "." || name == ".." {
        name = "file".into();
    }
    if name.len() > 180 {
        let path = Path::new(&name);
        let extension = path
            .extension()
            .map(|value| format!(".{}", value.to_string_lossy()))
            .unwrap_or_default();
        let extension = truncate_bytes(&extension, 40);
        let base = name.strip_suffix(&extension).unwrap_or(&name);
        name = format!(
            "{}{}",
            truncate_bytes(base, 180usize.saturating_sub(extension.len()).max(1)),
            extension
        );
    }
    name
}

fn truncate_bytes(value: &str, limit: usize) -> &str {
    if value.len() <= limit {
        return value;
    }
    let mut end = limit;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

pub fn file_tool_ids() -> Vec<String> {
    agent_builtin_tools::builtin_tool_ids()
}

pub fn register_file_tools(agent: &EmbeddedAgent) -> Result<(), AgentError> {
    for (descriptor, handler) in agent_builtin_tools::builtin_tool_definitions() {
        crate::tool_schemas::register_tool(agent, descriptor, handler)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{product::ProductStore, project::CreateProjectRequest};
    use serde_json::{json, Value};
    use std::sync::Arc;

    fn project() -> (tempfile::TempDir, ProjectManager, String) {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let manager = ProjectManager::new(store, temp.path());
        let id = manager
            .create(CreateProjectRequest {
                name: "Files".into(),
                directory: "files".into(),
                ..Default::default()
            })
            .unwrap()
            .id;
        (temp, manager, id)
    }

    #[test]
    fn file_revision_prevents_stale_overwrite_and_keeps_new_content() {
        let (_temp, manager, id) = project();
        let first = manager
            .write_file_content_cas(&id, "novel/book/chapter.md", "first", None)
            .unwrap();
        assert_eq!(
            manager
                .read_file_content(&id, "novel/book/chapter.md")
                .unwrap()
                .revision,
            first
        );
        let conflict = manager
            .write_file_content_cas(&id, "novel/book/chapter.md", "stale", Some("sha256:stale"))
            .unwrap_err();
        assert!(matches!(conflict, ProductError::Conflict(_)));
        let second = manager
            .write_file_content_cas(&id, "novel/book/chapter.md", "second", Some(&first))
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(
            manager
                .read_file_content(&id, "novel/book/chapter.md")
                .unwrap()
                .content,
            "second"
        );
    }

    #[test]
    fn project_file_rest_read_write_upload_and_binary_content() {
        let (_temp, manager, id) = project();
        manager
            .write_file_content(&id, "src/main.txt", "hello\n")
            .unwrap();
        manager.write_file_content(&id, "z.txt", "last").unwrap();
        let files = manager.list_files(&id, "").unwrap();
        assert_eq!(files[0].name, "src");
        assert!(files[0].is_dir);
        let file = manager.read_file_content(&id, "src/main.txt").unwrap();
        assert_eq!(file.content, "hello\n");
        assert!(!file.binary);
        manager
            .write_file_bytes(&id, "blob.pdf", &[0, 1, 2])
            .unwrap();
        let binary = manager.read_file_content(&id, "blob.pdf").unwrap();
        assert!(binary.binary);
        assert!(binary.content.starts_with("data:application/pdf;base64,"));
        manager
            .write_file_data_url(&id, "blob-copy.pdf", &binary.content)
            .unwrap();
        let (raw_copy, _) = manager.read_file_raw(&id, "blob-copy.pdf").unwrap();
        assert_eq!(raw_copy, vec![0, 1, 2]);
        assert!(manager
            .write_file_data_url(&id, "bad.bin", "not base64!!")
            .is_err());
        let (raw, content_type) = manager.read_file_raw(&id, "src/main.txt").unwrap();
        assert_eq!(raw, b"hello\n");
        assert_eq!(content_type, "text/plain; charset=utf-8");
        assert_eq!(
            manager.upload_file(&id, "../report.txt", b"one").unwrap(),
            "uploads/report.txt"
        );
        assert_eq!(
            manager.upload_file(&id, "report.txt", b"two").unwrap(),
            "uploads/report_1.txt"
        );
        assert!(manager.write_file_content(&id, "../escape", "bad").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn writes_reject_symlink_escape() {
        let (temp, manager, id) = project();
        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(
            &outside,
            Path::new(&manager.get(&id).unwrap().directory).join("link"),
        )
        .unwrap();
        assert!(manager
            .write_file_content(&id, "link/escape.txt", "bad")
            .is_err());
    }

    #[test]
    fn accessible_file_paths_support_aliases_absolute_paths_and_permissions() {
        let (temp, manager, id) = project();
        let docs = temp.path().join("docs");
        let sdk = temp.path().join("sdk");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&sdk).unwrap();
        std::fs::write(sdk.join("lib.txt"), "sdk\n").unwrap();
        manager
            .update(
                &id,
                crate::project::UpdateProjectRequest {
                    accessible_directories: Some(vec![
                        agent_core::WorkspaceDirectory {
                            alias: "docs".into(),
                            path: docs.clone(),
                            access: agent_core::WorkspaceAccess::ReadWrite,
                            ..Default::default()
                        },
                        agent_core::WorkspaceDirectory {
                            alias: "sdk".into(),
                            path: sdk.clone(),
                            access: agent_core::WorkspaceAccess::ReadOnly,
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
            )
            .unwrap();

        assert_eq!(
            manager
                .resolve_file_path(&id, "@docs/report.txt", true)
                .unwrap(),
            std::fs::canonicalize(&docs).unwrap().join("report.txt")
        );
        manager
            .write_file_content(&id, "@docs/report.txt", "report\n")
            .unwrap();
        assert!(docs.join("report.txt").exists());
        assert_eq!(
            manager
                .read_file_content(&id, &docs.join("report.txt").to_string_lossy())
                .unwrap()
                .content,
            "report\n"
        );
        assert_eq!(
            manager
                .read_file_content(&id, "@sdk/lib.txt")
                .unwrap()
                .content,
            "sdk\n"
        );
        let error = manager
            .write_file_content(&id, "@sdk/lib.txt", "changed")
            .unwrap_err();
        assert!(error.to_string().contains("read-only"));
        assert!(manager
            .resolve_file_path(&id, "@unknown/file", false)
            .is_err());

        manager
            .write_file_content(&id, "report.txt", "main\n")
            .unwrap();
        assert!(docs.join("report.txt").exists());
        assert_eq!(
            manager
                .read_file_content(&id, "report.txt")
                .unwrap()
                .content,
            "main\n"
        );
        let nodes = manager.list_files(&id, "@docs").unwrap();
        assert_eq!(nodes[0].path, "@docs/report.txt");
    }
    struct Factory {
        provider: Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl danmo_agent::RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &agent_core::SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<danmo_agent::ProviderPreparation, AgentError> {
            Ok(danmo_agent::ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn embedded_agent_reads_then_writes_project_file_through_workspace_context() {
        let (_temp, projects, id) = project();
        std::fs::write(
            Path::new(&projects.get(&id).unwrap().directory).join("note.txt"),
            "old\n",
        )
        .unwrap();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "read-note",
                        "read_file",
                        json!({"path":"note.txt"}),
                    )],
                    ..Default::default()
                },
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "write-note",
                        "write",
                        json!({"path":"note.txt","content":"new\n"}),
                    )],
                    ..Default::default()
                },
                agent_runtime::trace::TraceChatProvider::text("file updated"),
            ],
        ));
        let agent = EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        agent.set_workspace_resolver(std::sync::Arc::new(
            crate::project::WorkWorkspaceResolver::new(projects.clone()),
        ));
        register_file_tools(&agent).unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let products = crate::product::ProductManager::new(store.clone(), agent.clone())
            .with_projects(projects.clone())
            .with_tool_grants(file_tool_ids());
        let session = products
            .create_session(crate::product::CreateSessionRequest {
                content: "update note".into(),
                project_id: id.clone(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turns = store.list_turns(&session.id).unwrap();
        let result = agent.wait_result(&turns[0].agent_run_id).await.unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(result.summary, "file updated");
        assert_eq!(
            projects.read_file_content(&id, "note.txt").unwrap().content,
            "new\n"
        );
        let events =
            crate::product::run_presentation_events(&agent, &turns[0].agent_run_id).unwrap();
        assert!(events.iter().any(|event| {
            event.kind == "tool.completed" && event.payload["name"] == "read_file"
        }));
        assert!(events.iter().any(|event| {
            event.kind == "tool.completed"
                && event.payload["name"] == "write"
                && event.payload.get("meta").is_none()
        }));
        let changes = store.file_changes(&session.id, "", 0).unwrap();
        assert!(changes
            .iter()
            .any(|change| change.path == "note.txt" && change.op == "update"));
    }
    #[tokio::test]
    async fn embedded_agent_lists_and_uses_accessible_workspaces() {
        let (temp, projects, id) = project();
        let docs = temp.path().join("agent-docs");
        let sdk = temp.path().join("agent-sdk");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&sdk).unwrap();
        std::fs::write(sdk.join("lib.txt"), "from sdk\n").unwrap();
        projects
            .update(
                &id,
                crate::project::UpdateProjectRequest {
                    accessible_directories: Some(vec![
                        agent_core::WorkspaceDirectory {
                            alias: "docs".into(),
                            path: docs.clone(),
                            access: agent_core::WorkspaceAccess::ReadWrite,
                            ..Default::default()
                        },
                        agent_core::WorkspaceDirectory {
                            alias: "sdk".into(),
                            path: sdk,
                            access: agent_core::WorkspaceAccess::ReadOnly,
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
            )
            .unwrap();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "list-workspaces",
                        "workspace_list",
                        json!({}),
                    )],
                    ..Default::default()
                },
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "read-sdk",
                        "read_file",
                        json!({"path":"@sdk/lib.txt"}),
                    )],
                    ..Default::default()
                },
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "write-docs",
                        "write",
                        json!({"path":"@docs/report.txt","content":"report\n"}),
                    )],
                    ..Default::default()
                },
                agent_runtime::trace::TraceChatProvider::text("cross-root complete"),
            ],
        ));
        let agent = EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        agent.set_workspace_resolver(std::sync::Arc::new(
            crate::project::WorkWorkspaceResolver::new(projects.clone()),
        ));
        register_file_tools(&agent).unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let products = crate::product::ProductManager::new(store.clone(), agent.clone())
            .with_projects(projects)
            .with_tool_grants(file_tool_ids());
        let session = products
            .create_session(crate::product::CreateSessionRequest {
                content: "inspect @sdk and write @docs".into(),
                project_id: id,
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turns = store.list_turns(&session.id).unwrap();
        let result = agent.wait_result(&turns[0].agent_run_id).await.unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(
            std::fs::read_to_string(docs.join("report.txt")).unwrap(),
            "report\n"
        );
        let events =
            crate::product::run_presentation_events(&agent, &turns[0].agent_run_id).unwrap();
        for tool in ["workspace_list", "read_file", "write"] {
            assert!(events
                .iter()
                .any(|event| { event.kind == "tool.completed" && event.payload["name"] == tool }));
        }
    }
}
