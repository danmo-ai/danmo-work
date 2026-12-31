use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::json::Json;
use axum::extract::State;
use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, Notify};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;

type WsSink = futures_util::stream::SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>;
type Writer = Arc<Mutex<WsSink>>;

const HEARTBEAT_INTERVAL_SEC: u64 = 15;
const HEARTBEAT_TIMEOUT_SEC: u64 = 90;
const MIN_BACKOFF_SEC: u64 = 1;
const MAX_BACKOFF_SEC: u64 = 30;
const TYPE_REGISTER: u8 = 1;
const TYPE_REGISTER_OK: u8 = 2;
const TYPE_HEARTBEAT: u8 = 3;
const TYPE_HTTP_OPEN: u8 = 10;
const TYPE_HTTP_BODY: u8 = 11;
const TYPE_HTTP_RESP_OPEN: u8 = 12;
const TYPE_STREAM_CLOSE: u8 = 13;
const TYPE_ERROR: u8 = 15;
const FLAG_BODY_FIN: u8 = 0x01;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RemoteConfig {
    pub enabled: bool,
    pub hub_url: String,
    pub local_base: String,
    pub tls_insecure: bool,
    #[serde(skip)]
    pub app_version: String,
    #[serde(skip)]
    pub identity_path: String,
}

impl RemoteConfig {
    pub fn with_env(mut self) -> Self {
        if let Ok(value) = std::env::var("WORK_HUB_URL") {
            let value = value.trim().to_string();
            if !value.is_empty() {
                self.hub_url = value;
                self.enabled = true;
            }
        }
        if let Ok(value) = std::env::var("WORK_REMOTE_ENABLED") {
            let value = value.trim().to_lowercase();
            if !value.is_empty() {
                self.enabled = value == "1" || value == "true";
            }
        }
        if let Ok(value) = std::env::var("WORK_REMOTE_TLS_INSECURE") {
            let value = value.trim().to_lowercase();
            if value == "1" || value == "true" {
                self.tls_insecure = true;
            }
        }
        if self.local_base.trim().is_empty() {
            self.local_base = "http://127.0.0.1:7801".into();
        }
        if self.app_version.trim().is_empty() {
            self.app_version = "dev".into();
        }
        self
    }

    pub fn from_api_value(value: &Value) -> Self {
        Self {
            enabled: value
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            hub_url: value
                .get("hubUrl")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string(),
            local_base: value
                .get("localBase")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("http://127.0.0.1:7801")
                .trim()
                .to_string(),
            tls_insecure: value
                .get("tlsInsecure")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            app_version: String::new(),
            identity_path: String::new(),
        }
    }
}

pub fn normalize_connector_url(raw: &str) -> String {
    let mut url = raw.trim().to_string();
    if url.is_empty() {
        return String::new();
    }
    if let Some(rest) = url.strip_prefix("https://") {
        url = format!("wss://{rest}");
    } else if let Some(rest) = url.strip_prefix("http://") {
        url = format!("ws://{rest}");
    }
    while url.ends_with('/') {
        url.pop();
    }
    if !url.ends_with("/v1/connector") {
        url.push_str("/v1/connector");
    }
    url
}

pub fn hub_https_base(connector_url: &str) -> String {
    let normalized = normalize_connector_url(connector_url);
    let trimmed = normalized
        .strip_suffix("/v1/connector")
        .unwrap_or(&normalized);
    if let Some(rest) = trimmed.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        trimmed.to_string()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteIdentity {
    pub device_id: String,
    pub device_secret: String,
}

fn random_hex(bytes: usize) -> String {
    let mut data = vec![0u8; bytes];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut data))
        .is_ok();
    if !filled {
        let mut hasher = Sha256::new();
        hasher.update(std::process::id().to_le_bytes());
        hasher.update(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
                .to_le_bytes(),
        );
        let digest = hasher.finalize();
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = digest[index % digest.len()];
        }
    }
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn load_or_create_identity(path: &Path) -> Result<RemoteIdentity, String> {
    if let Ok(raw) = std::fs::read_to_string(path) {
        let identity: RemoteIdentity =
            serde_json::from_str(&raw).map_err(|error| format!("remote identity: {error}"))?;
        if !identity.device_id.is_empty() && !identity.device_secret.is_empty() {
            return Ok(identity);
        }
    } else if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let identity = RemoteIdentity {
        device_id: random_hex(16),
        device_secret: random_hex(32),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let raw = serde_json::to_string_pretty(&identity).map_err(|error| error.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, raw).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|error| error.to_string())?;
    Ok(identity)
}

#[derive(Clone, Default)]
struct RuntimeStatus {
    connected: bool,
    last_error: String,
    connected_at: Option<String>,
}

struct RunHandle {
    cancel: CancellationToken,
    abort: tokio::task::AbortHandle,
}

#[derive(Clone, Debug)]
struct Frame {
    typ: u8,
    stream_id: u32,
    payload: Vec<u8>,
}

impl Frame {
    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 9 {
            return Err("tunnel: short frame".into());
        }
        let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if len > 16 << 20 {
            return Err(format!("tunnel: payload too large: {len}"));
        }
        let typ = bytes[4];
        let stream_id = u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]);
        if bytes.len() < 9 + len {
            return Err("tunnel: truncated frame".into());
        }
        Ok(Self {
            typ,
            stream_id,
            payload: bytes[9..9 + len].to_vec(),
        })
    }
}

fn encode_frame(typ: u8, stream_id: u32, payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.len() > 16 << 20 {
        return Err(format!("tunnel: payload too large: {}", payload.len()));
    }
    let mut out = Vec::with_capacity(9 + payload.len());
    out.extend((payload.len() as u32).to_be_bytes());
    out.push(typ);
    out.extend(stream_id.to_be_bytes());
    out.extend(payload);
    Ok(out)
}

async fn write_frame(
    writer: &Writer,
    typ: u8,
    stream_id: u32,
    payload: &[u8],
) -> Result<(), String> {
    let frame = encode_frame(typ, stream_id, payload)?;
    let mut sink = writer.lock().await;
    sink.send(Message::Binary(frame.into()))
        .await
        .map_err(|error| error.to_string())
}

fn canonical_header_name(name: &str) -> String {
    name.split('-')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = String::new();
                    out.extend(first.to_uppercase());
                    out.push_str(&chars.as_str().to_ascii_lowercase());
                    out
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

fn encode_http_body(data: &[u8], fin: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + data.len());
    out.push(if fin { FLAG_BODY_FIN } else { 0 });
    out.extend_from_slice(data);
    out
}

fn decode_http_body(payload: &[u8]) -> Result<(Vec<u8>, bool), String> {
    if payload.is_empty() {
        return Err("tunnel: empty HTTPBody".into());
    }
    Ok((payload[1..].to_vec(), payload[0] & FLAG_BODY_FIN != 0))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct HttpOpenPayload {
    #[serde(default)]
    method: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct StreamClosePayload {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    reason: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct ErrorPayload {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    stream_id: u32,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

struct StreamState {
    open: Option<HttpOpenPayload>,
    body: Vec<u8>,
    fin: bool,
    started: bool,
    cancel: CancellationToken,
    notify: Arc<Notify>,
}

struct Inner {
    identity: RemoteIdentity,
    cfg: RwLock<RemoteConfig>,
    status: RwLock<RuntimeStatus>,
    run: Mutex<Option<RunHandle>>,
    streams: Mutex<HashMap<u32, StreamState>>,
}

#[derive(Clone)]
pub struct RemoteConnector {
    inner: Arc<Inner>,
}

impl RemoteConnector {
    pub fn new(
        mut config: RemoteConfig,
        identity_path: impl Into<PathBuf>,
    ) -> Result<Self, String> {
        let identity_path = identity_path.into();
        if config.identity_path.is_empty() {
            config.identity_path = identity_path.to_string_lossy().into_owned();
        }
        config = config.with_env();
        let identity = load_or_create_identity(Path::new(&config.identity_path))?;
        Ok(Self {
            inner: Arc::new(Inner {
                identity,
                cfg: RwLock::new(config),
                status: RwLock::new(RuntimeStatus::default()),
                run: Mutex::new(None),
                streams: Mutex::new(HashMap::new()),
            }),
        })
    }

    pub fn config(&self) -> RemoteConfig {
        self.inner.cfg.read().unwrap().clone()
    }

    pub fn identity(&self) -> RemoteIdentity {
        self.inner.identity.clone()
    }

    pub fn status(&self) -> Value {
        let cfg = self.config();
        let status = self.inner.status.read().unwrap().clone();
        let mut map = serde_json::Map::new();
        map.insert("enabled".into(), json!(cfg.enabled));
        map.insert("connected".into(), json!(status.connected));
        map.insert("hubUrl".into(), json!(cfg.hub_url));
        map.insert("localBase".into(), json!(cfg.local_base));
        map.insert("tlsInsecure".into(), json!(cfg.tls_insecure));
        if !self.inner.identity.device_id.is_empty() {
            map.insert("deviceId".into(), json!(self.inner.identity.device_id));
        }
        if !status.last_error.is_empty() {
            map.insert("lastError".into(), json!(status.last_error));
        }
        if let Some(connected_at) = status.connected_at {
            map.insert("connectedAt".into(), json!(connected_at));
        }
        Value::Object(map)
    }

    pub async fn start(&self) {
        self.restart_loop().await;
    }

    pub async fn stop(&self) {
        let handle = self.inner.run.lock().await.take();
        if let Some(handle) = handle {
            handle.cancel.cancel();
            handle.abort.abort();
        }
        self.cancel_all_streams().await;
        self.set_connected(false, String::new());
    }

    pub async fn apply(&self, mut config: RemoteConfig) {
        {
            let current = self.config();
            if config.local_base.trim().is_empty() {
                config.local_base = current.local_base;
            }
            if config.app_version.trim().is_empty() {
                config.app_version = current.app_version;
            }
            if config.identity_path.trim().is_empty() {
                config.identity_path = current.identity_path;
            }
        }
        config = config.with_env();
        let handle = self.inner.run.lock().await.take();
        if let Some(handle) = handle {
            handle.cancel.cancel();
            handle.abort.abort();
        }
        *self.inner.cfg.write().unwrap() = config;
        self.cancel_all_streams().await;
        self.set_connected(false, String::new());
        self.restart_loop().await;
    }

    async fn restart_loop(&self) {
        let cfg = self.config();
        if !cfg.enabled || normalize_connector_url(&cfg.hub_url).is_empty() {
            return;
        }
        let mut slot = self.inner.run.lock().await;
        if slot.is_some() {
            return;
        }
        let cancel = CancellationToken::new();
        let connector = self.clone();
        let loop_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            connector.loop_forever(loop_cancel).await;
        });
        *slot = Some(RunHandle {
            cancel,
            abort: handle.abort_handle(),
        });
    }

    async fn loop_forever(&self, cancel: CancellationToken) {
        let mut backoff = MIN_BACKOFF_SEC;
        loop {
            if cancel.is_cancelled() {
                return;
            }
            let result = self.session(cancel.clone()).await;
            if cancel.is_cancelled() {
                return;
            }
            let error = result.err().unwrap_or_else(|| "disconnected".into());
            self.set_connected(false, error);
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
            }
            backoff = (backoff * 2).min(MAX_BACKOFF_SEC);
        }
    }

    async fn session(&self, cancel: CancellationToken) -> Result<(), String> {
        let cfg = self.config();
        let url = normalize_connector_url(&cfg.hub_url);
        let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(15), connect_async(url))
            .await
            .map_err(|_| "websocket handshake timeout".to_string())?
            .map_err(|error| error.to_string())?;
        let (sink, mut stream) = ws_stream.split();
        let writer: Writer = Arc::new(Mutex::new(sink));
        let register = serde_json::to_vec(&json!({
            "device_id": self.inner.identity.device_id,
            "device_secret": self.inner.identity.device_secret,
            "app_version": cfg.app_version
        }))
        .map_err(|error| error.to_string())?;
        write_frame(&writer, TYPE_REGISTER, 0, &register).await?;
        let first = tokio::time::timeout(Duration::from_secs(20), read_frame(&mut stream))
            .await
            .map_err(|_| "register timeout".to_string())??;
        if first.typ == TYPE_ERROR {
            let payload: ErrorPayload = serde_json::from_slice(&first.payload).unwrap_or_default();
            return Err(format!(
                "register rejected: {}: {}",
                payload.code, payload.message
            ));
        }
        if first.typ != TYPE_REGISTER_OK {
            return Err(format!("expected RegisterOK, got type={}", first.typ));
        }
        self.set_connected(true, String::new());
        let heartbeat_writer = writer.clone();
        let heartbeat_cancel = cancel.clone();
        let heartbeat = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SEC));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = heartbeat_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|duration| duration.as_millis() as i64)
                            .unwrap_or_default();
                        let payload = serde_json::to_vec(&json!({"ts_unix_ms": now})).unwrap_or_default();
                        if write_frame(&heartbeat_writer, TYPE_HEARTBEAT, 0, &payload).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let result = self
            .run_session_loop(&mut stream, &writer, cancel.clone())
            .await;
        heartbeat.abort();
        self.cancel_all_streams().await;
        result
    }

    async fn run_session_loop(
        &self,
        stream: &mut futures_util::stream::SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>,
        writer: &Writer,
        cancel: CancellationToken,
    ) -> Result<(), String> {
        loop {
            let next =
                tokio::time::timeout(Duration::from_secs(HEARTBEAT_TIMEOUT_SEC), stream.next());
            tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                message = next => {
                    match message {
                        Err(_) => return Err("read timeout".into()),
                        Ok(None) => return Err("connection closed".into()),
                        Ok(Some(Err(error))) => return Err(error.to_string()),
                        Ok(Some(Ok(message))) => {
                            let bytes = match message {
                                Message::Binary(bytes) => bytes.to_vec(),
                                Message::Text(text) => text.as_bytes().to_vec(),
                                Message::Close(_) => return Err("connection closed".into()),
                                _ => continue,
                            };
                            let frame = Frame::decode(&bytes)?;
                            self.dispatch(frame, writer.clone(), cancel.clone()).await;
                        }
                    }
                }
            }
        }
    }

    async fn dispatch(&self, frame: Frame, writer: Writer, session_cancel: CancellationToken) {
        match frame.typ {
            TYPE_HEARTBEAT => {}
            TYPE_HTTP_OPEN => {
                let open: HttpOpenPayload = match serde_json::from_slice(&frame.payload) {
                    Ok(open) => open,
                    Err(error) => {
                        let _ = self
                            .send_error(&writer, frame.stream_id, "bad_frame", &error.to_string())
                            .await;
                        return;
                    }
                };
                let start = {
                    let mut streams = self.inner.streams.lock().await;
                    let state = streams
                        .entry(frame.stream_id)
                        .or_insert_with(|| StreamState {
                            open: None,
                            body: Vec::new(),
                            fin: false,
                            started: false,
                            cancel: session_cancel.child_token(),
                            notify: Arc::new(Notify::new()),
                        });
                    state.open = Some(open);
                    if !state.started {
                        state.started = true;
                        true
                    } else {
                        false
                    }
                };
                if start {
                    let connector = self.clone();
                    let stream_writer = writer.clone();
                    let stream_id = frame.stream_id;
                    let stream_cancel = {
                        let streams = self.inner.streams.lock().await;
                        streams
                            .get(&stream_id)
                            .map(|state| state.cancel.clone())
                            .unwrap_or_else(|| session_cancel.child_token())
                    };
                    tokio::spawn(async move {
                        connector
                            .run_http_open(stream_id, stream_writer, stream_cancel)
                            .await;
                    });
                }
            }
            TYPE_HTTP_BODY => {
                let Ok((data, fin)) = decode_http_body(&frame.payload) else {
                    return;
                };
                let mut streams = self.inner.streams.lock().await;
                let state = streams
                    .entry(frame.stream_id)
                    .or_insert_with(|| StreamState {
                        open: None,
                        body: Vec::new(),
                        fin: false,
                        started: false,
                        cancel: session_cancel.child_token(),
                        notify: Arc::new(Notify::new()),
                    });
                state.body.extend_from_slice(&data);
                if fin {
                    state.fin = true;
                }
                state.notify.notify_waiters();
            }
            TYPE_STREAM_CLOSE => {
                let mut streams = self.inner.streams.lock().await;
                if let Some(state) = streams.remove(&frame.stream_id) {
                    state.cancel.cancel();
                    state.notify.notify_waiters();
                }
            }
            TYPE_ERROR => {
                if let Ok(payload) = serde_json::from_slice::<ErrorPayload>(&frame.payload) {
                    tracing::warn!(code = %payload.code, message = %payload.message, "remote hub error");
                }
            }
            _ => {}
        }
    }

    async fn run_http_open(&self, stream_id: u32, writer: Writer, cancel: CancellationToken) {
        let ready = loop {
            let notify = {
                let streams = self.inner.streams.lock().await;
                match streams.get(&stream_id) {
                    None => break None,
                    Some(state) => {
                        if state.cancel.is_cancelled() || cancel.is_cancelled() {
                            break None;
                        }
                        if state.fin {
                            if let Some(open) = &state.open {
                                break Some((open.clone(), state.body.clone()));
                            }
                        }
                        state.notify.clone()
                    }
                }
            };
            tokio::select! {
                _ = cancel.cancelled() => break None,
                _ = notify.notified() => {}
            }
        };
        let Some((open, body)) = ready else {
            let mut streams = self.inner.streams.lock().await;
            streams.remove(&stream_id);
            return;
        };
        if !open.path.starts_with('/') {
            let _ = self
                .send_error(&writer, stream_id, "bad_path", "path must start with /")
                .await;
            let _ = self
                .send_stream_close(&writer, stream_id, 400, "bad_path")
                .await;
            let mut streams = self.inner.streams.lock().await;
            streams.remove(&stream_id);
            return;
        }
        let cfg = self.config();
        let url = format!("{}{}", cfg.local_base.trim_end_matches('/'), open.path);
        let method = if open.method.is_empty() {
            "GET".to_string()
        } else {
            open.method.clone()
        };
        let parsed_method = match reqwest::Method::from_bytes(method.as_bytes()) {
            Ok(method) => method,
            Err(_) => {
                // Return the tunnel's invalid-method error text.
                let message = format!("net/http: invalid method {:?}", method);
                let _ = self
                    .send_error(&writer, stream_id, "bad_request", &message)
                    .await;
                let _ = self
                    .send_stream_close(&writer, stream_id, 400, "bad_request")
                    .await;
                let mut streams = self.inner.streams.lock().await;
                streams.remove(&stream_id);
                return;
            }
        };
        let client = match reqwest::Client::builder().build() {
            Ok(client) => client,
            Err(error) => {
                let _ = self
                    .send_error(&writer, stream_id, "proxy_error", &error.to_string())
                    .await;
                let _ = self
                    .send_stream_close(&writer, stream_id, 502, "proxy_error")
                    .await;
                let mut streams = self.inner.streams.lock().await;
                streams.remove(&stream_id);
                return;
            }
        };
        let mut request = client.request(parsed_method, &url);
        for (name, value) in &open.headers {
            if name.is_empty() {
                continue;
            }
            let lower = name.to_lowercase();
            if matches!(lower.as_str(), "host" | "connection" | "transfer-encoding") {
                continue;
            }
            if let (Ok(header_name), Ok(header_value)) = (
                reqwest::header::HeaderName::from_bytes(name.as_bytes()),
                reqwest::header::HeaderValue::from_str(value),
            ) {
                request = request.header(header_name, header_value);
            }
        }
        if !body.is_empty() {
            request = request.body(body);
        }
        let response = tokio::select! {
            _ = cancel.cancelled() => {
                let mut streams = self.inner.streams.lock().await;
                streams.remove(&stream_id);
                return;
            }
            sent = request.send() => sent,
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                let _ = self
                    .send_error(&writer, stream_id, "proxy_error", &error.to_string())
                    .await;
                let _ = self
                    .send_stream_close(&writer, stream_id, 502, "proxy_error")
                    .await;
                let mut streams = self.inner.streams.lock().await;
                streams.remove(&stream_id);
                return;
            }
        };
        let status = response.status().as_u16();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .filter(|(name, _)| !name.as_str().eq_ignore_ascii_case("transfer-encoding"))
            .map(|(name, value)| {
                (
                    canonical_header_name(name.as_str()),
                    value.to_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        let open_payload = serde_json::to_vec(&json!({
            "status": status,
            "headers": headers
        }))
        .unwrap_or_default();
        if write_frame(&writer, TYPE_HTTP_RESP_OPEN, stream_id, &open_payload)
            .await
            .is_err()
        {
            let mut streams = self.inner.streams.lock().await;
            streams.remove(&stream_id);
            return;
        }
        let mut body_stream = response.bytes_stream();
        let mut saw_error = false;
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => {
                    let mut streams = self.inner.streams.lock().await;
                    streams.remove(&stream_id);
                    return;
                }
                next = body_stream.next() => next,
            };
            match next {
                Some(Ok(chunk)) => {
                    let payload = encode_http_body(&chunk, false);
                    if write_frame(&writer, TYPE_HTTP_BODY, stream_id, &payload)
                        .await
                        .is_err()
                    {
                        let mut streams = self.inner.streams.lock().await;
                        streams.remove(&stream_id);
                        return;
                    }
                }
                Some(Err(_)) => {
                    saw_error = true;
                    break;
                }
                None => break,
            }
        }
        let fin = encode_http_body(&[], true);
        let _ = write_frame(&writer, TYPE_HTTP_BODY, stream_id, &fin).await;
        if !saw_error {
            let _ = self.send_stream_close(&writer, stream_id, 0, "ok").await;
        }
        let mut streams = self.inner.streams.lock().await;
        streams.remove(&stream_id);
    }

    async fn send_stream_close(
        &self,
        writer: &Writer,
        stream_id: u32,
        code: i64,
        reason: &str,
    ) -> Result<(), String> {
        let payload = serde_json::to_vec(&StreamClosePayload {
            code,
            reason: reason.into(),
        })
        .unwrap_or_default();
        write_frame(writer, TYPE_STREAM_CLOSE, stream_id, &payload).await
    }

    async fn send_error(
        &self,
        writer: &Writer,
        stream_id: u32,
        code: &str,
        message: &str,
    ) -> Result<(), String> {
        let payload = serde_json::to_vec(&ErrorPayload {
            code: code.into(),
            message: message.into(),
            stream_id,
        })
        .unwrap_or_default();
        write_frame(writer, TYPE_ERROR, stream_id, &payload).await
    }

    async fn cancel_all_streams(&self) {
        let mut streams = self.inner.streams.lock().await;
        for (_, state) in streams.drain() {
            state.cancel.cancel();
            state.notify.notify_waiters();
        }
    }

    fn set_connected(&self, connected: bool, last_error: String) {
        let mut status = self.inner.status.write().unwrap();
        status.connected = connected;
        status.last_error = last_error;
        if connected {
            status.connected_at = time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .ok();
        }
    }

    fn pairing_client(&self) -> Result<reqwest::Client, String> {
        let cfg = self.config();
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(15));
        if cfg.tls_insecure {
            builder = builder.danger_accept_invalid_certs(true);
        }
        builder.build().map_err(|error| error.to_string())
    }

    pub async fn request_pairing_code(&self) -> Result<(String, i64), String> {
        let cfg = self.config();
        let base = hub_https_base(&cfg.hub_url);
        if base.is_empty() {
            return Err("hub url not configured".into());
        }
        let client = self.pairing_client()?;
        let response = client
            .post(format!("{base}/v1/pair/code"))
            .json(&json!({
                "device_id": self.inner.identity.device_id,
                "device_secret": self.inner.identity.device_secret
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let raw = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!(
                "pair/code: {}: {}",
                status,
                raw.chars().take(200).collect::<String>()
            ));
        }
        let parsed: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        let code = parsed
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let expires_in = parsed
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        Ok((code, expires_in))
    }

    pub async fn revoke_tokens(&self) -> Result<(), String> {
        let cfg = self.config();
        let base = hub_https_base(&cfg.hub_url);
        if base.is_empty() {
            return Err("hub url not configured".into());
        }
        let client = self.pairing_client()?;
        let response = client
            .post(format!("{base}/v1/pair/revoke"))
            .json(&json!({
                "device_id": self.inner.identity.device_id,
                "device_secret": self.inner.identity.device_secret
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            let raw = response.text().await.unwrap_or_default();
            return Err(format!(
                "pair/revoke: {}: {}",
                status,
                raw.chars().take(200).collect::<String>()
            ));
        }
        Ok(())
    }
}

async fn read_frame(
    stream: &mut futures_util::stream::SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>,
) -> Result<Frame, String> {
    loop {
        let message = stream
            .next()
            .await
            .ok_or_else(|| "connection closed".to_string())?
            .map_err(|error| error.to_string())?;
        match message {
            Message::Binary(bytes) => return Frame::decode(&bytes),
            Message::Text(text) => return Frame::decode(text.as_bytes()),
            Message::Close(_) => return Err("connection closed".into()),
            _ => continue,
        }
    }
}

fn parse_remote_config(config: &Value, app_version: &str, identity_path: &str) -> RemoteConfig {
    let mut remote = RemoteConfig::from_api_value(config.get("remote").unwrap_or(&Value::Null));
    remote.app_version = app_version.to_string();
    remote.identity_path = identity_path.to_string();
    remote
}

pub fn connector_from_config(
    config: &Value,
    app_version: &str,
    identity_path: &str,
) -> Result<RemoteConnector, String> {
    RemoteConnector::new(
        parse_remote_config(config, app_version, identity_path),
        identity_path,
    )
}

pub(crate) async fn remote_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    if let Some(connector) = state.remote.as_ref() {
        return Ok(Json(connector.status()));
    }
    let config = crate::config_manager(&state)?
        .get_config()
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    Ok(Json(crate::runtime_config::remote_status_from_config(
        &config,
    )))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RemoteConfigureRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    enabled: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    hub_url: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    local_base: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    tls_insecure: bool,
}

pub(crate) async fn remote_configure(
    State(state): State<crate::AppState>,
    Json(request): Json<RemoteConfigureRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let hub_url = request.hub_url.trim().to_string();
    let local_base = request.local_base.trim();
    let local_base = if local_base.is_empty() {
        "http://127.0.0.1:7801"
    } else {
        local_base
    };
    if request.enabled && hub_url.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "hubUrl required when enabled".into(),
        ));
    }
    let manager = crate::config_manager(&state)?;
    let config = manager
        .update_config(&json!({
            "remote": {
                "enabled": request.enabled,
                "hubUrl": hub_url,
                "localBase": local_base,
                "tlsInsecure": request.tls_insecure
            }
        }))
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    if let Some(connector) = state.remote.as_ref() {
        let mut next = connector.config();
        next.enabled = request.enabled;
        next.hub_url = hub_url;
        next.local_base = local_base.to_string();
        next.tls_insecure = request.tls_insecure;
        connector.apply(next).await;
        return Ok(Json(connector.status()));
    }
    Ok(Json(crate::runtime_config::remote_status_from_config(
        &config,
    )))
}

/// Pairing link + QR: phone scans or taps instead of typing hub URL and code.
fn build_pairing_payload(hub: &str, code: &str, expires_in: i64) -> Value {
    let pair_uri =
        reqwest::Url::parse_with_params("danmowork://pair", &[("hub", hub), ("code", code)])
            .map(|url| url.to_string())
            .unwrap_or_default();
    let qrcode_url = crate::channels_runtime::qr_png_data_url(&pair_uri).ok();
    json!({
        "code": code,
        "expiresIn": expires_in,
        "pairUri": pair_uri,
        "qrcodeUrl": qrcode_url,
    })
}

pub(crate) async fn remote_pair_code(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let Some(connector) = state.remote.as_ref() else {
        return Err(crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "remote connector not started".into(),
        ));
    };
    let status = connector.status();
    if !status["enabled"].as_bool().unwrap_or(false) {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "remote disabled".into(),
        ));
    }
    if !status["connected"].as_bool().unwrap_or(false) {
        return Err(crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "device_offline: connect to hub first".into(),
        ));
    }
    match connector.request_pairing_code().await {
        Ok((code, expires_in)) => {
            let cfg = connector.config();
            let hub = hub_https_base(&cfg.hub_url);
            Ok(Json(build_pairing_payload(&hub, &code, expires_in)))
        }
        Err(error) => Err(crate::ApiError::new(StatusCode::BAD_GATEWAY, error)),
    }
}

pub(crate) async fn remote_revoke(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let Some(connector) = state.remote.as_ref() else {
        return Err(crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "remote connector not started".into(),
        ));
    };
    match connector.revoke_tokens().await {
        Ok(()) => Ok(Json(json!({"status": "ok"}))),
        Err(error) => Err(crate::ApiError::new(StatusCode::BAD_GATEWAY, error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[test]
    fn url_normalization_and_identity_behavior() {
        assert_eq!(
            normalize_connector_url("https://hub.example.com"),
            "wss://hub.example.com/v1/connector"
        );
        assert_eq!(
            normalize_connector_url("http://127.0.0.1:9000/v1/connector/"),
            "ws://127.0.0.1:9000/v1/connector"
        );
        assert_eq!(
            hub_https_base("wss://hub.example.com/v1/connector"),
            "https://hub.example.com"
        );
        assert_eq!(
            hub_https_base("ws://127.0.0.1:9000"),
            "http://127.0.0.1:9000"
        );
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("remote.json");
        let first = load_or_create_identity(&path).unwrap();
        let second = load_or_create_identity(&path).unwrap();
        assert_eq!(first.device_id, second.device_id);
        assert_eq!(first.device_secret, second.device_secret);
        assert_eq!(first.device_id.len(), 32);
        assert_eq!(first.device_secret.len(), 64);
    }

    #[tokio::test]
    async fn connector_registers_heartbeats_and_proxies_inbound_http() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let local = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/version"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .set_body_string("{\"ok\":true}"),
            )
            .mount(&local)
            .await;
        let hub_http = MockServer::start().await;
        wiremock::Mock::given(method("POST"))
            .and(path("/v1/pair/code"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"code": "abc123", "expires_in": 300})),
            )
            .mount(&hub_http)
            .await;
        wiremock::Mock::given(method("POST"))
            .and(path("/v1/pair/revoke"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&hub_http)
            .await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub_addr = listener.local_addr().unwrap();
        let (close_tx, mut close_rx) = tokio::sync::oneshot::channel::<()>();
        let ws_task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(tcp).await.unwrap();
            let register = ws.next().await.unwrap().unwrap();
            let register_frame = match register {
                Message::Binary(bytes) => Frame::decode(&bytes).unwrap(),
                other => panic!("unexpected register message {other:?}"),
            };
            assert_eq!(register_frame.typ, TYPE_REGISTER);
            let register_payload: Value = serde_json::from_slice(&register_frame.payload).unwrap();
            assert!(!register_payload["device_id"].as_str().unwrap().is_empty());
            let ok_payload = serde_json::to_vec(&json!({"server_time_unix": 1})).unwrap();
            ws.send(Message::Binary(
                encode_frame(TYPE_REGISTER_OK, 0, &ok_payload)
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();

            let open_payload = serde_json::to_vec(&json!({
                "method": "GET",
                "path": "/api/v1/version",
                "headers": [["X-Proxied", "yes"]]
            }))
            .unwrap();
            ws.send(Message::Binary(
                encode_frame(TYPE_HTTP_OPEN, 7, &open_payload)
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
            ws.send(Message::Binary(
                encode_frame(TYPE_HTTP_BODY, 7, &encode_http_body(b"", true))
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();

            let mut got_resp_open = false;
            let mut body = Vec::new();
            let mut got_close = false;
            for _ in 0..10 {
                let next = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
                let Ok(Some(Ok(message))) = next else {
                    break;
                };
                let Message::Binary(bytes) = message else {
                    continue;
                };
                let frame = Frame::decode(&bytes).unwrap();
                match frame.typ {
                    TYPE_HTTP_RESP_OPEN => {
                        let payload: Value = serde_json::from_slice(&frame.payload).unwrap();
                        assert_eq!(frame.stream_id, 7);
                        assert_eq!(payload["status"], 200);
                        got_resp_open = true;
                    }
                    TYPE_HTTP_BODY => {
                        let (data, _fin) = decode_http_body(&frame.payload).unwrap();
                        body.extend(data);
                    }
                    TYPE_STREAM_CLOSE => {
                        got_close = true;
                        break;
                    }
                    _ => {}
                }
            }
            assert!(got_resp_open);
            assert!(got_close);
            assert_eq!(String::from_utf8_lossy(&body), "{\"ok\":true}");
            let _ = (&mut close_rx).await;
        });

        let temp = tempfile::tempdir().unwrap();
        let config = RemoteConfig {
            enabled: true,
            hub_url: format!("ws://{hub_addr}"),
            local_base: local.uri(),
            tls_insecure: false,
            app_version: "test".into(),
            identity_path: temp
                .path()
                .join("remote.json")
                .to_string_lossy()
                .into_owned(),
        };
        let connector = RemoteConnector::new(config, temp.path().join("remote.json")).unwrap();
        connector.start().await;
        let mut connected = false;
        for _ in 0..200 {
            if connector.status()["connected"].as_bool().unwrap_or(false) {
                connected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(connected, "{}", connector.status());
        let _ = close_tx.send(());
        ws_task.await.unwrap();
        connector.stop().await;
        assert_eq!(connector.status()["connected"], false);

        let pair_config = RemoteConfig {
            enabled: false,
            hub_url: hub_http.uri(),
            local_base: local.uri(),
            tls_insecure: false,
            app_version: "test".into(),
            identity_path: temp
                .path()
                .join("remote-pair.json")
                .to_string_lossy()
                .into_owned(),
        };
        let pair_connector =
            RemoteConnector::new(pair_config, temp.path().join("remote-pair.json")).unwrap();
        let (code, expires) = pair_connector.request_pairing_code().await.unwrap();
        assert_eq!(code, "abc123");
        assert_eq!(expires, 300);
        pair_connector.revoke_tokens().await.unwrap();
    }

    #[test]
    fn pairing_payload_carries_deeplink_and_scannable_qr() {
        use base64::Engine as _;
        let payload = build_pairing_payload("https://hub.danmo.work", "ABC123", 300);
        assert_eq!(payload["code"], "ABC123");
        assert_eq!(payload["expiresIn"], 300);
        let uri = payload["pairUri"].as_str().unwrap();
        assert!(uri.starts_with("danmowork://pair?"), "{uri}");
        assert!(uri.contains("hub=https%3A%2F%2Fhub.danmo.work"), "{uri}");
        assert!(uri.contains("code=ABC123"), "{uri}");
        let qr = payload["qrcodeUrl"].as_str().unwrap();
        assert!(qr.starts_with("data:image/png;base64,"));
        let png = base64::engine::general_purpose::STANDARD
            .decode(qr.trim_start_matches("data:image/png;base64,"))
            .unwrap();
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    }
}
