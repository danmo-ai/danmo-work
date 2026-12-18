use std::ops::{Deref, DerefMut};

use axum::extract::{FromRequest, FromRequestParts, OptionalFromRequest, Request};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

/// Go Gin/ShouldBindJSON-compatible JSON extractor/response wrapper.
///
/// Request parsing returns a JSON {error} envelope with HTTP 400 on malformed
/// input, ignores missing Content-Type (Go ShouldBindJSON parses regardless),
/// and maps common serde errors to Go encoding/json wording.
pub struct Json<T>(pub T);

impl<T> Deref for Json<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for Json<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        let mut response = axum::Json(self.0).into_response();
        response.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json; charset=utf-8"),
        );
        response
    }
}

pub struct LenientJson<T>(pub Option<T>);

impl<T, S> FromRequest<S> for LenientJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = crate::ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes = read_body(req).await?;
        Ok(LenientJson(parse_json::<T>(&bytes).ok()))
    }
}

impl<T, S> FromRequest<S> for Json<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = crate::ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes = read_body(req).await?;
        parse_json::<T>(&bytes).map(Json)
    }
}

impl<T, S> OptionalFromRequest<S> for Json<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = crate::ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Option<Self>, Self::Rejection> {
        let bytes = read_body(req).await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        parse_json::<T>(&bytes).map(|value| Some(Json(value)))
    }
}

/// Go encoding/json-compatible null handling: unmarshalling JSON null into a
/// non-pointer field leaves it at its zero value instead of failing.
pub fn null_to_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value: Option<T> = serde::Deserialize::deserialize(deserializer)?;
    Ok(value.unwrap_or_default())
}

/// Go Gin-compatible query extractor: duplicate keys use the first value
/// (like net/url Values.Get) instead of serde rejecting duplicate fields.
pub struct GoQuery<T>(pub T);

impl<T, S> FromRequestParts<S> for GoQuery<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let raw = parts.uri.query().unwrap_or("");
        let mut seen = std::collections::HashSet::new();
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            let key = key.into_owned();
            if seen.insert(key.clone()) {
                serializer.append_pair(&key, &value);
            }
        }
        let encoded = serializer.finish();
        let uri: axum::http::Uri = format!("/?{encoded}")
            .parse()
            .map_err(|_| StatusCode::BAD_REQUEST.into_response())?;
        let axum::extract::Query(value) =
            axum::extract::Query::<T>::try_from_uri(&uri).map_err(IntoResponse::into_response)?;
        Ok(GoQuery(value))
    }
}

async fn read_body(req: Request) -> Result<axum::body::Bytes, crate::ApiError> {
    axum::body::to_bytes(req.into_body(), 32 * 1024 * 1024)
        .await
        .map_err(|error| {
            crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("failed to read request body: {error}"),
            )
        })
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, crate::ApiError> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(crate::ApiError::new(StatusCode::BAD_REQUEST, "EOF".into()));
    }
    let normalized;
    let bytes = if std::str::from_utf8(bytes).is_err() {
        normalized = String::from_utf8_lossy(bytes).into_owned().into_bytes();
        normalized.as_slice()
    } else {
        bytes
    };
    // Validate syntax first so serde_json's Go-compatible syntax wording is
    // mapped before type-directed deserialization.
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(error) => {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                go_syntax_error(bytes, &error),
            ))
        }
    };
    enforce_root_shape::<T>(&value)?;
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let parsed: T = match serde_path_to_error::deserialize(&mut deserializer) {
        Ok(parsed) => parsed,
        Err(error) if error.inner().to_string().contains("duplicate field") => {
            let Ok(deduped) = serde_json::to_vec(&value) else {
                return Err(crate::ApiError::new(
                    StatusCode::BAD_REQUEST,
                    go_deserialize_error::<T>(&error, bytes),
                ));
            };
            let mut retry = serde_json::Deserializer::from_slice(&deduped);
            match serde_path_to_error::deserialize(&mut retry) {
                Ok(parsed) => parsed,
                Err(error) => {
                    return Err(crate::ApiError::new(
                        StatusCode::BAD_REQUEST,
                        go_deserialize_error::<T>(&error, &deduped),
                    ))
                }
            }
        }
        Err(error) => {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                go_deserialize_error::<T>(&error, bytes),
            ))
        }
    };
    Ok(parsed)
}

fn enforce_root_shape<T>(value: &Value) -> Result<(), crate::ApiError> {
    let type_name = std::any::type_name::<T>();
    if type_name.ends_with("serde_json::value::Value")
        || type_name.ends_with("serde_json::map::Map<String, serde_json::value::Value>")
    {
        return Ok(());
    }
    let is_vec = type_name.contains("::Vec<")
        || type_name.starts_with("Vec<")
        || type_name.contains("::vec::Vec<");
    let is_map = type_name.contains("HashMap<") || type_name.contains("BTreeMap<");
    if is_vec {
        if !value.is_array() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "json: cannot unmarshal {} into Go value of type {}",
                    go_value_kind(value),
                    go_vec_type_name::<T>()
                ),
            ));
        }
        return Ok(());
    }
    if is_map {
        if !value.is_object() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                    go_value_kind(value)
                ),
            ));
        }
        return Ok(());
    }
    if !value.is_object() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "json: cannot unmarshal {} into Go value of type {}",
                go_value_kind(value),
                go_root_type_name::<T>()
            ),
        ));
    }
    Ok(())
}

pub(crate) fn go_value_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn rust_type_last_segment(type_name: &str) -> String {
    let last = type_name.rsplit("::").next().unwrap_or("object");
    let last = last.split('<').next().unwrap_or(last);
    last.trim_end_matches('>').to_string()
}

fn map_go_domain_name(last: &str) -> &str {
    match last {
        "ProductAgent" => "Agent",
        "ProductProject" => "Project",
        "ProductSession" => "Session",
        "ProductTurn" => "Turn",
        "ProductApproval" => "Approval",
        other => other,
    }
}

fn go_full_type_name(last: &str) -> String {
    match last {
        "FeishuConfigureRequest" => "v1.feishuConfigureRequest".into(),
        "WecomConfigureRequest" => "v1.wecomConfigureRequest".into(),
        "QQConfigureRequest" => "v1.qqConfigureRequest".into(),
        "WeixinConfigureRequest" => "v1.weixinEnableRequest".into(),
        "RemoteConfigureRequest" => "v1.remoteConfigureRequest".into(),
        "SearchConfig" => "domain.UpsertSearchConfigRequest".into(),
        "UpsertLlmProviderConfigRequest" => "domain.UpsertLLMProviderConfigRequest".into(),
        "UpsertMcpServerRequest" => "domain.UpsertMCPServerRequest".into(),
        "GitCheckoutRequest" => r#"struct { Branch string "json:\"branch\"" }"#.into(),
        "GitRemoteRequest" => r#"struct { Name string "json:\"name\""; URL string "json:\"url\"" }"#.into(),
        "GitStageRequest" => r#"struct { Files []string "json:\"files\""; Staged bool "json:\"staged\"" }"#.into(),
        "GitCommitRequest" => r#"struct { Message string "json:\"message\"" }"#.into(),
        "PutGitCredentialRequest" => r#"struct { Host string "json:\"host\""; Username string "json:\"username\""; Token string "json:\"token\"" }"#.into(),
        "DecideApprovalRequest" => r#"struct { Approved bool "json:\"approved\""; Scope string "json:\"scope\"" }"#.into(),
        "ResolveAskRequest" => r#"struct { Answer string "json:\"answer\"" }"#.into(),
        "ImportRequest" => r#"struct { Path string "json:\"path\"" }"#.into(),
        "UpsertTableRowRequest" => r#"struct { Data map[string]interface {} "json:\"data\"" }"#.into(),
        "UpsertFileRequest" => r#"struct { Content string "json:\"content\"" }"#.into(),
        "CompleteOAuthRequest" => r#"struct { Code string "json:\"code\""; State string "json:\"state\""; AccessToken string "json:\"accessToken\"" }"#.into(),
        other => format!("domain.{}", map_go_domain_name(other)),
    }
}

fn go_root_type_name<T>() -> String {
    let type_name = std::any::type_name::<T>();
    let last = rust_type_last_segment(type_name);
    let mapped = map_go_domain_name(&last);
    if matches!(
        mapped,
        "string" | "bool" | "u64" | "i64" | "u32" | "i32" | "usize" | "isize"
    ) {
        return go_scalar_name(mapped);
    }
    go_full_type_name(&last)
}

fn go_vec_type_name<T>() -> String {
    let type_name = std::any::type_name::<T>();
    let inner = type_name
        .split_once('<')
        .and_then(|(_, rest)| rest.rsplit_once('>').map(|(inner, _)| inner))
        .unwrap_or("interface {}");
    let last = rust_type_last_segment(inner);
    let mapped = map_go_domain_name(&last);
    if matches!(
        mapped,
        "string" | "bool" | "u64" | "i64" | "u32" | "i32" | "usize" | "isize"
    ) {
        return format!("[]{}", go_scalar_name(mapped));
    }
    format!("[]{}", go_full_type_name(&last))
}

fn go_scalar_name(name: &str) -> String {
    match name {
        "usize" | "u64" => "uint64".into(),
        "isize" | "i64" => "int64".into(),
        "u32" => "uint32".into(),
        "i32" => "int32".into(),
        other => other.to_string(),
    }
}

fn go_syntax_error(bytes: &[u8], error: &serde_json::Error) -> String {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return "EOF".into();
    }
    if error.classify() == serde_json::error::Category::Eof {
        return "unexpected EOF".into();
    }
    let message = error.to_string();
    let raw = message
        .split(" at line ")
        .next()
        .unwrap_or(message.as_str());
    let offending = offending_char(bytes, error.line(), error.column());
    let escaped = escape_go_char(offending);
    if raw.starts_with("expected value") {
        return format!("invalid character '{escaped}' looking for beginning of value");
    }
    if raw.starts_with("key must be a string") {
        return format!("invalid character '{escaped}' looking for beginning of object key string");
    }
    if raw.starts_with("trailing characters") {
        return format!("invalid character '{escaped}' after top-level value");
    }
    if raw.starts_with("trailing comma") {
        if offending == '}' {
            return "invalid character '}' after object key:value pair".into();
        }
        if offending == ']' {
            return "invalid character ']' after array element".into();
        }
    }
    if raw.starts_with("invalid escape") {
        return format!("invalid character '{escaped}' in string escape code");
    }
    if raw.starts_with("control character") {
        return format!("invalid character '{escaped}' in string literal");
    }
    raw.to_string()
}

fn offending_char(bytes: &[u8], line: usize, column: usize) -> char {
    let mut line_start = 0usize;
    let mut current_line = 1usize;
    for (index, byte) in bytes.iter().enumerate() {
        if current_line == line {
            line_start = index;
            break;
        }
        if *byte == b'\n' {
            current_line += 1;
            line_start = index + 1;
        }
    }
    let index = line_start.saturating_add(column.saturating_sub(1));
    if let Some(byte) = bytes.get(index) {
        return *byte as char;
    }
    bytes
        .iter()
        .rev()
        .find(|byte| !byte.is_ascii_whitespace())
        .map(|byte| *byte as char)
        .unwrap_or(' ')
}

fn escape_go_char(value: char) -> String {
    match value {
        '\'' => "\\'".into(),
        '\\' => "\\\\".into(),
        '\n' => "\\n".into(),
        '\r' => "\\r".into(),
        '\t' => "\\t".into(),
        other => other.to_string(),
    }
}

fn go_field_struct_name(rust_type: &str) -> &str {
    match rust_type {
        "ProductAgent" => "Agent",
        "UpsertMcpServerRequest" => "UpsertMCPServerRequest",
        "UpsertLlmProviderConfigRequest" => "UpsertLLMProviderConfigRequest",
        "SearchConfig" => "UpsertSearchConfigRequest",
        "FeishuConfigureRequest" => "feishuConfigureRequest",
        "WecomConfigureRequest" => "wecomConfigureRequest",
        "QQConfigureRequest" => "qqConfigureRequest",
        "WeixinConfigureRequest" => "weixinEnableRequest",
        "RemoteConfigureRequest" => "remoteConfigureRequest",
        "WeixinLoginStartRequest" => "weixinLoginStartRequest",
        "WeixinLoginWaitRequest" => "weixinLoginWaitRequest",
        "WeixinLogoutRequest" => "weixinLogoutRequest",
        "WeixinAccountUpdateRequest" => "weixinAccountUpdateRequest",
        "DecideApprovalRequest"
        | "ResolveAskRequest"
        | "ImportRequest"
        | "UpsertFileRequest"
        | "GitCheckoutRequest"
        | "GitRemoteRequest"
        | "GitStageRequest"
        | "GitCommitRequest"
        | "PutGitCredentialRequest"
        | "UpsertTableRowRequest"
        | "CompleteOAuthRequest"
        | "InstallCatalogRequest"
        | "ToggleLlmModelRequest"
        | "ToggleToolRequest"
        | "BeginOAuthRequest"
        | "SnapshotPathsRequest"
        | "AiReviewPathRequest"
        | "ApplyHunksRequest"
        | "WriteProjectFileRequest"
        | "DownloadEnvironmentTarRequest" => "",
        other => other,
    }
}

fn go_field_expected_override(rust_type: &str, field_path: &str) -> Option<&'static str> {
    match (rust_type, field_path) {
        ("ProductAgent", "steps") => Some("int"),
        ("ProductAgent", "tools") => Some("[]domain.ToolBinding"),
        ("ProductAgent", "skillIds" | "mcpServers" | "knowledgeIds") => Some("[]string"),
        ("ProductAgent", "tools.riskLevel") => Some("domain.RiskLevel"),
        (
            "CreateSessionRequest" | "SendMessageRequest" | "EnqueuePendingRequest",
            "attachments",
        ) => Some("[]domain.UserAttachment"),
        ("UpdatePendingRequest", "attachments") => Some("[]domain.UserAttachment"),
        ("SendMessageRequest", "snapshotPaths") => Some("[]string"),
        ("ReorderPendingRequest", "ids") => Some("[]string"),
        ("UpdateSessionRequest", "status") => Some("domain.SessionStatus"),
        ("UpsertAutomationRequest", "trigger") => Some("domain.AutomationTrigger"),
        ("SearchConfig", "provider") => Some("domain.SearchProvider"),
        ("SearchConfig", "timeoutMs" | "maxResults") => Some("int"),
        ("UpsertLlmProviderConfigRequest", "provider") => Some("domain.LLMProviderType"),
        ("UpsertLlmProviderConfigRequest", "models") => Some("[]domain.LLMModelRef"),
        ("UpsertMcpServerRequest", "headers" | "secretHeadersRef" | "headerSecrets") => {
            Some("map[string]string")
        }
        ("UpsertMcpServerRequest", "auth") => Some("domain.MCPAuthMode"),
        ("UpsertMcpServerRequest", "enabledTools") => Some("[]string"),
        ("UpsertMcpServerRequest", "toolTimeout") => Some("int"),
        ("QQConfigureRequest", "groupDenyTools") => Some("[]string"),
        ("SnapshotPathsRequest", "paths") => Some("[]string"),
        ("ApplyHunksRequest", "hunkIndexes") => Some("[]int"),
        ("GitStageRequest", "files") => Some("[]string"),
        ("UpsertTableRowRequest", "data") => Some("map[string]interface {}"),
        ("WeixinLoginWaitRequest", "timeoutMs") => Some("int"),
        ("ModelConfig", "context_window" | "max_output") => Some("int"),
        ("ModelConfig", "temperature" | "top_p" | "frequency_penalty" | "presence_penalty") => {
            Some("float64")
        }
        ("ModelConfig", "stop" | "available_efforts") => Some("[]string"),
        _ => None,
    }
}

fn go_field_element_override(rust_type: &str, field_path: &str) -> Option<&'static str> {
    match (rust_type, field_path) {
        ("ProductAgent", "tools") => Some("domain.ToolBinding"),
        ("ProductAgent", "skillIds" | "mcpServers" | "knowledgeIds") => Some("string"),
        (
            "CreateSessionRequest"
            | "SendMessageRequest"
            | "EnqueuePendingRequest"
            | "UpdatePendingRequest",
            "attachments",
        ) => Some("domain.UserAttachment"),
        ("ReorderPendingRequest", "ids") => Some("string"),
        ("UpsertLlmProviderConfigRequest", "models") => Some(
            r#"struct { Name string "json:\"name\""; Enabled bool "json:\"enabled\""; ProtocolDialect string "json:\"protocolDialect\""; ReasoningDialect string "json:\"reasoningDialect\"" }"#,
        ),
        ("UpsertMcpServerRequest", "enabledTools") => Some("string"),
        ("QQConfigureRequest", "groupDenyTools") => Some("string"),
        ("GitStageRequest", "files") => Some("string"),
        ("SnapshotPathsRequest", "paths") => Some("string"),
        ("ApplyHunksRequest", "hunkIndexes") => Some("int"),
        ("ModelConfig", "stop" | "available_efforts") => Some("string"),
        _ => None,
    }
}

fn go_map_value_override(rust_type: &str, field_path: &str) -> Option<&'static str> {
    match (rust_type, field_path) {
        ("UpsertMcpServerRequest", "headers" | "secretHeadersRef" | "headerSecrets") => {
            Some("string")
        }
        _ => None,
    }
}

fn is_mcp_map_field(path: &str) -> bool {
    matches!(path, "headers" | "secretHeadersRef" | "headerSecrets")
}

fn normalize_serde_path(rust_type: &str, raw: &str) -> (String, bool, bool) {
    let raw = raw.trim_start_matches('.');
    let mut cleaned = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '[' {
            for next in chars.by_ref() {
                if next == ']' {
                    break;
                }
            }
            continue;
        }
        cleaned.push(ch);
    }
    let cleaned = cleaned.trim_start_matches('.');
    let is_element = raw.contains('[') && !raw.starts_with('[') && raw.ends_with(']');
    let first = cleaned.split('.').next().unwrap_or(cleaned);
    let map_value =
        rust_type == "UpsertMcpServerRequest" && is_mcp_map_field(first) && cleaned.contains('.');
    let path = if map_value {
        first.to_string()
    } else {
        cleaned.to_string()
    };
    (path, is_element, map_value)
}

fn go_field_owner(rust_type: &str, field_path: &str) -> String {
    match (rust_type, field_path) {
        ("ProductAgent", path) if path.starts_with("tools.") => "ToolBinding".into(),
        (
            "CreateSessionRequest"
            | "SendMessageRequest"
            | "EnqueuePendingRequest"
            | "UpdatePendingRequest",
            path,
        ) if path.starts_with("attachments.") => "UserAttachment".into(),
        _ => go_field_struct_name(rust_type).to_string(),
    }
}

fn rust_root_type_name<T>() -> String {
    let full = std::any::type_name::<T>();
    let last = full.rsplit("::").next().unwrap_or(full);
    let base = last.split('<').next().unwrap_or(last).trim_end_matches('>');
    base.to_string()
}

fn raw_number_literal(bytes: &[u8], line: usize, column: usize) -> Option<String> {
    let mut line_start = 0usize;
    let mut current_line = 1usize;
    for (index, byte) in bytes.iter().enumerate() {
        if current_line == line {
            line_start = index;
            break;
        }
        if *byte == b'\n' {
            current_line += 1;
            line_start = index + 1;
        }
    }
    let is_number_byte =
        |byte: u8| byte.is_ascii_digit() || matches!(byte, b'e' | b'E' | b'+' | b'-' | b'.');
    let mut cursor = (line_start + column.saturating_sub(1)).min(bytes.len().saturating_sub(1));
    let mut scanned = 0usize;
    while cursor > 0 && !is_number_byte(bytes[cursor]) && scanned < 64 {
        cursor -= 1;
        scanned += 1;
    }
    if bytes.is_empty() || !is_number_byte(bytes[cursor]) {
        return None;
    }
    let mut start = cursor;
    while start > 0 && is_number_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = cursor;
    while end + 1 < bytes.len() && is_number_byte(bytes[end + 1]) {
        end += 1;
    }
    Some(String::from_utf8_lossy(&bytes[start..=end]).into_owned())
}

fn is_numeric_go_type(expected: &str) -> bool {
    matches!(
        expected,
        "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "float32"
            | "float64"
    )
}

fn go_deserialize_error<T>(
    error: &serde_path_to_error::Error<serde_json::Error>,
    bytes: &[u8],
) -> String {
    let message = error.inner().to_string();
    let path = error.path().to_string();
    let rust_type = rust_root_type_name::<T>();
    let rust_type = rust_type.as_str();
    if let Some(rest) = message.strip_prefix("invalid type: ") {
        let (actual, expected) = rest.split_once(", expected ").unwrap_or((rest, "value"));
        let expected = expected.split(" at line ").next().unwrap_or(expected);
        let (field_path, is_element, map_value) = normalize_serde_path(rust_type, &path);
        let override_type = if map_value {
            go_map_value_override(rust_type, &field_path)
        } else if is_element {
            go_field_element_override(rust_type, &field_path)
        } else {
            go_field_expected_override(rust_type, &field_path)
        };
        let expected_type = override_type
            .map(str::to_string)
            .unwrap_or_else(|| go_expected_type(expected));
        let kind = if actual.starts_with("integer") || actual.starts_with("floating") {
            if is_numeric_go_type(&expected_type) {
                let literal =
                    raw_number_literal(bytes, error.inner().line(), error.inner().column())
                        .or_else(|| actual.split('`').nth(1).map(str::to_string))
                        .unwrap_or_default();
                if literal.is_empty() {
                    "number".to_string()
                } else {
                    format!("number {literal}")
                }
            } else {
                "number".to_string()
            }
        } else if actual.starts_with("string") {
            "string".to_string()
        } else if actual.starts_with("boolean") {
            "bool".to_string()
        } else if actual.starts_with("sequence") || actual.starts_with("array") {
            "array".to_string()
        } else if actual.starts_with("map") || actual.starts_with("struct") {
            "object".to_string()
        } else if actual.starts_with("null") {
            "null".to_string()
        } else {
            "value".to_string()
        };
        if !field_path.is_empty() && !field_path.starts_with('[') {
            let struct_name = go_field_owner(rust_type, &field_path);
            return format!(
                "json: cannot unmarshal {kind} into Go struct field {struct_name}.{field_path} of type {expected_type}"
            );
        }
        return format!("json: cannot unmarshal {kind} into Go value of type {expected_type}");
    }
    if message.starts_with("missing field ") {
        return format!("json: {message}");
    }
    if message.starts_with("unknown variant ") || message.starts_with("invalid value") {
        return format!("json: {message}");
    }
    format!("json: {message}")
}

fn go_expected_type(expected: &str) -> String {
    let trimmed = expected.trim();
    let trimmed = trimmed
        .strip_prefix("a ")
        .or_else(|| trimmed.strip_prefix("an "))
        .unwrap_or(trimmed);
    if let Some(rest) = trimmed.strip_prefix("struct ") {
        let name = rest.split_whitespace().next().unwrap_or(rest);
        return format!("domain.{name}");
    }
    if trimmed.starts_with("string") {
        return "string".into();
    }
    if trimmed.starts_with("boolean") {
        return "bool".into();
    }
    if trimmed == "u64" || trimmed == "usize" {
        return "uint64".into();
    }
    if trimmed == "i64" || trimmed == "isize" {
        return "int64".into();
    }
    if trimmed == "u32" {
        return "uint32".into();
    }
    if trimmed == "i32" {
        return "int32".into();
    }
    if trimmed.starts_with("sequence") || trimmed.starts_with("array") {
        return "array".into();
    }
    trimmed.to_string()
}
