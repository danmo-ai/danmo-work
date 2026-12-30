use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use futures_util::{
    stream::{SplitSink, SplitStream},
    SinkExt, StreamExt,
};
use serde_json::{json, Value};
use tokio::sync::Mutex as AsyncMutex;
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;

use crate::{
    channels::current_wecom_channel,
    pending::EnqueuePendingRequest,
    product::{
        CreateSessionRequest, ProductChannelBinding, ProductManager, SendMessageRequest,
        UpdateSessionRequest,
    },
    product_config::ConfigManager,
    AppState,
};

const DEFAULT_WECOM_WS_URL: &str = "wss://openws.work.weixin.qq.com";
const CHANNEL_BUSY_REPLY: &str = "上一条消息还在处理中，请稍后再试。";
const CHANNEL_QUEUED_REPLY: &str = "当前回合进行中，已加入队列，结束后会继续处理。";
const CHANNEL_PROCESSING_MESSAGE: &str = "正在处理…";

type WsSink = SplitSink<WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>, Message>;
type WsStream = SplitStream<WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>>;

#[derive(Clone, Default)]
struct WecomSender {
    sink: Arc<AsyncMutex<Option<WsSink>>>,
}

impl WecomSender {
    async fn set(&self, sink: WsSink) {
        *self.sink.lock().await = Some(sink);
    }

    async fn clear(&self) {
        *self.sink.lock().await = None;
    }

    async fn send(&self, value: Value) -> Result<(), String> {
        let mut guard = self.sink.lock().await;
        let Some(sink) = guard.as_mut() else {
            return Err("wecom: not connected".into());
        };
        sink.send(Message::Text(value.to_string().into()))
            .await
            .map_err(|error| format!("wecom send: {error}"))
    }

    async fn reply_stream(
        &self,
        req_id: &str,
        stream_id: &str,
        content: &str,
        finish: bool,
    ) -> Result<(), String> {
        if req_id.trim().is_empty() || stream_id.trim().is_empty() {
            return Err("wecom reply: req_id and stream_id required".into());
        }
        self.send(json!({
            "cmd": "aibot_respond_msg",
            "headers": {"req_id": req_id},
            "body": {
                "msgtype": "stream",
                "stream": {
                    "id": stream_id,
                    "finish": finish,
                    "content": content,
                }
            }
        }))
        .await
    }
}

struct WecomHandle {
    stop: CancellationToken,
    running: Arc<AtomicBool>,
}

#[derive(Clone)]
struct WeixinLoginSession {
    qr_code: String,
    project_id: String,
    started_at: std::time::Instant,
    base_url: String,
}

#[derive(Clone, Default)]
pub struct ChannelRuntime {
    wecom: Arc<StdMutex<Option<WecomHandle>>>,
    qq: Arc<StdMutex<Option<WecomHandle>>>,
    feishu: Arc<StdMutex<Option<WecomHandle>>>,
    weixin: Arc<StdMutex<Option<WecomHandle>>>,
    weixin_logins: Arc<StdMutex<HashMap<String, WeixinLoginSession>>>,
}

impl ChannelRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn wecom_running(&self) -> bool {
        Self::handle_running(&self.wecom)
    }

    pub fn qq_running(&self) -> bool {
        Self::handle_running(&self.qq)
    }

    pub fn feishu_running(&self) -> bool {
        Self::handle_running(&self.feishu)
    }

    pub fn weixin_running(&self) -> bool {
        Self::handle_running(&self.weixin)
    }

    fn handle_running(slot: &StdMutex<Option<WecomHandle>>) -> bool {
        slot.lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|handle| handle.running.load(Ordering::SeqCst))
            })
            .unwrap_or(false)
    }

    fn stop_wecom(&self) {
        if let Ok(mut guard) = self.wecom.lock() {
            if let Some(handle) = guard.take() {
                handle.stop.cancel();
            }
        }
    }

    pub(crate) async fn sync_wecom(&self, state: &AppState) -> Result<(), crate::ApiError> {
        let config = state.config.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "config unavailable".to_string(),
            )
        })?;
        let wc = current_wecom_channel(&config)
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        if !wc.enabled {
            self.stop_wecom();
            return Ok(());
        }
        validate_wecom_enabled(&wc)
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "channel manager unavailable".to_string(),
            )
        })?;
        self.stop_wecom();
        let stop = CancellationToken::new();
        let running = Arc::new(AtomicBool::new(true));
        let sender = WecomSender::default();
        if let Ok(mut guard) = self.wecom.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
            });
        }
        tokio::spawn(run_wecom_bridge(config, products, sender, stop, running));
        Ok(())
    }

    fn stop_qq(&self) {
        if let Ok(mut guard) = self.qq.lock() {
            if let Some(handle) = guard.take() {
                handle.stop.cancel();
            }
        }
    }

    fn stop_feishu(&self) {
        if let Ok(mut guard) = self.feishu.lock() {
            if let Some(handle) = guard.take() {
                handle.stop.cancel();
            }
        }
    }

    pub(crate) async fn sync_feishu(&self, state: &AppState) -> Result<(), crate::ApiError> {
        let config = state.config.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "config unavailable".to_string(),
            )
        })?;
        let fs = crate::channels::current_feishu_channel(&config)
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        if !fs.enabled {
            self.stop_feishu();
            return Ok(());
        }
        validate_feishu_enabled(&fs)
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "channel manager unavailable".to_string(),
            )
        })?;
        self.stop_feishu();
        let stop = CancellationToken::new();
        let running = Arc::new(AtomicBool::new(true));
        if let Ok(mut guard) = self.feishu.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
            });
        }
        tokio::spawn(run_feishu_bridge(config, products, stop, running));
        Ok(())
    }

    pub(crate) async fn sync_qq(&self, state: &AppState) -> Result<(), crate::ApiError> {
        let config = state.config.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "config unavailable".to_string(),
            )
        })?;
        let qc = crate::channels::current_qq_channel(&config)
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        if !qc.enabled {
            self.stop_qq();
            return Ok(());
        }
        validate_qq_enabled(&qc)
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "channel manager unavailable".to_string(),
            )
        })?;
        self.stop_qq();
        let stop = CancellationToken::new();
        let running = Arc::new(AtomicBool::new(true));
        if let Ok(mut guard) = self.qq.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
            });
        }
        tokio::spawn(run_qq_bridge(config, products, stop, running));
        Ok(())
    }

    fn stop_weixin(&self) {
        if let Ok(mut guard) = self.weixin.lock() {
            if let Some(handle) = guard.take() {
                handle.stop.cancel();
            }
        }
    }

    pub(crate) async fn sync_weixin(&self, state: &AppState) -> Result<(), crate::ApiError> {
        let config = state.config.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "config unavailable".to_string(),
            )
        })?;
        let wx = crate::channels::current_weixin_channel(&config)
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "weixin bridge unavailable".to_string(),
            )
        })?;
        if !wx.enabled {
            self.stop_weixin();
            return Ok(());
        }
        if wx.default_agent_id.trim().is_empty() {
            self.stop_weixin();
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                "channels.weixin.default_agent_id required when enabled".to_string(),
            ));
        }
        if wx.default_model_id.trim().is_empty() || !wx.default_model_id.contains('/') {
            self.stop_weixin();
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                "channels.weixin.default_model_id required when enabled (provider/model)"
                    .to_string(),
            ));
        }
        // One-time deprecated default_project_id migration onto accounts.
        if !wx.default_project_id.trim().is_empty() {
            let legacy = wx.default_project_id.trim().to_string();
            if let Ok(accounts) = products.store().list_weixin_accounts() {
                for account in accounts {
                    if account.project_id.trim().is_empty() {
                        let _ = products
                            .store()
                            .update_weixin_project(&account.account_id, &legacy);
                    }
                }
            }
            let _ = config.get_config().and_then(|value| {
                let mut channels = value.get("channels").cloned().unwrap_or_else(|| json!({}));
                if let Some(object) = channels.as_object_mut() {
                    if let Some(section) = object.get_mut("weixin").and_then(Value::as_object_mut) {
                        section.remove("defaultProjectId");
                        section.remove("default_project_id");
                    }
                }
                config.update_config(&json!({"channels": channels}))
            });
        }
        self.stop_weixin();
        let stop = CancellationToken::new();
        let running = Arc::new(AtomicBool::new(true));
        if let Ok(mut guard) = self.weixin.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
            });
        }
        tokio::spawn(run_weixin_bridge(config, products, stop, running));
        Ok(())
    }

    pub async fn sync_configured(&self, state: &AppState) {
        let _ = self.sync_wecom(state).await;
        let _ = self.sync_qq(state).await;
        let _ = self.sync_feishu(state).await;
        let _ = self.sync_weixin(state).await;
    }

    pub fn stop_all(&self) {
        self.stop_wecom();
        self.stop_qq();
        self.stop_feishu();
        self.stop_weixin();
    }
}

fn validate_wecom_enabled(wc: &crate::channels::WecomChannel) -> Result<(), String> {
    if wc.default_agent_id.trim().is_empty() {
        return Err("channels.wecom.default_agent_id required when enabled".into());
    }
    if wc.default_model_id.trim().is_empty() || !wc.default_model_id.contains('/') {
        return Err(
            "channels.wecom.default_model_id required when enabled (provider/model)".into(),
        );
    }
    if wc.project_id.trim().is_empty() {
        return Err("channels.wecom.project_id required when enabled".into());
    }
    if wc.bot_id.is_empty() || wc.secret.is_empty() {
        return Err("channels.wecom.bot_id/secret required when enabled".into());
    }
    Ok(())
}

fn new_req_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{nanos}-{}", nanos % 1000)
}

async fn run_wecom_bridge(
    config: ConfigManager,
    products: ProductManager,
    sender: WecomSender,
    stop: CancellationToken,
    running: Arc<AtomicBool>,
) {
    running.store(true, Ordering::SeqCst);
    let mut backoff = Duration::from_secs(1);
    while !stop.is_cancelled() {
        let wc = match current_wecom_channel(&config) {
            Ok(wc) if wc.enabled => wc,
            _ => break,
        };
        if validate_wecom_enabled(&wc).is_err() {
            break;
        }
        let ws_url = if wc.ws_url.trim().is_empty() {
            DEFAULT_WECOM_WS_URL.to_string()
        } else {
            wc.ws_url.trim().to_string()
        };
        match tokio::time::timeout(Duration::from_secs(15), connect_async(&ws_url)).await {
            Ok(Ok((ws, _))) => {
                backoff = Duration::from_secs(1);
                let (sink, stream) = ws.split();
                sender.set(sink).await;
                let result =
                    wecom_connection(stream, &sender, &wc, &config, &products, &stop).await;
                sender.clear().await;
                if stop.is_cancelled() {
                    break;
                }
                match result {
                    Ok(()) => tracing::info!("wecom websocket exited"),
                    Err(error) => tracing::warn!(%error, "wecom websocket exited"),
                }
            }
            Ok(Err(error)) => tracing::warn!(%error, "wecom dial failed"),
            Err(_) => tracing::warn!("wecom dial timeout"),
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
    running.store(false, Ordering::SeqCst);
}

async fn wecom_connection(
    mut stream: WsStream,
    sender: &WecomSender,
    settings: &crate::channels::WecomChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
) -> Result<(), String> {
    let req_id = new_req_id();
    sender
        .send(json!({
            "cmd": "aibot_subscribe",
            "headers": {"req_id": req_id},
            "body": {
                "bot_id": settings.bot_id,
                "secret": settings.secret,
            }
        }))
        .await?;
    let ack = tokio::time::timeout(Duration::from_secs(20), stream.next())
        .await
        .map_err(|_| "wecom subscribe timeout".to_string())?
        .ok_or_else(|| "wecom subscribe read: connection closed".to_string())?
        .map_err(|error| format!("wecom subscribe read: {error}"))?;
    if let Message::Text(text) = ack {
        if let Ok(value) = serde_json::from_str::<Value>(text.as_ref()) {
            let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
            if errcode != 0 {
                let message = value
                    .get("errmsg")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                return Err(format!("wecom subscribe: code={errcode} msg={message}"));
            }
        }
    }
    tracing::info!(bot = %settings.bot_id, "wecom websocket subscribed");
    let heartbeat_stop = CancellationToken::new();
    let heartbeat = {
        let sender = sender.clone();
        let stop = stop.clone();
        let local_stop = heartbeat_stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = local_stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {
                        if sender.send(json!({"cmd":"ping","headers":{"req_id":new_req_id()}})).await.is_err() {
                            return;
                        }
                    }
                }
            }
        })
    };
    let result = read_wecom_messages(&mut stream, sender, settings, config, products, stop).await;
    heartbeat_stop.cancel();
    drop(heartbeat);
    result
}

async fn read_wecom_messages(
    stream: &mut WsStream,
    sender: &WecomSender,
    settings: &crate::channels::WecomChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
) -> Result<(), String> {
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        let next = tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(90), stream.next()) => result,
        };
        let message = match next {
            Err(_) => return Err("wecom read timeout".into()),
            Ok(None) => return Err("wecom read: connection closed".into()),
            Ok(Some(Err(error))) => return Err(format!("wecom read: {error}")),
            Ok(Some(Ok(message))) => message,
        };
        let Message::Text(text) = message else {
            if matches!(message, Message::Close(_)) {
                return Err("wecom read: connection closed".into());
            }
            continue;
        };
        let Ok(envelope) = serde_json::from_str::<Value>(text.as_ref()) else {
            continue;
        };
        let cmd = envelope
            .get("cmd")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if cmd != "aibot_msg_callback" {
            continue;
        }
        let Some((mut message, req_id)) = inbound_from_callback(settings, &envelope) else {
            continue;
        };
        let stream_id = new_req_id();
        message.meta.insert("stream_id".into(), stream_id.clone());
        message.meta.insert("req_id".into(), req_id.clone());
        let _ = sender
            .reply_stream(&req_id, &stream_id, CHANNEL_PROCESSING_MESSAGE, false)
            .await;
        let sender = sender.clone();
        let config = config.clone();
        let products = products.clone();
        tokio::spawn(async move {
            let meta_req = message.meta.get("req_id").cloned().unwrap_or_default();
            let meta_stream = message.meta.get("stream_id").cloned().unwrap_or_default();
            let notifier = WecomChannelNotifier {
                sender: sender.clone(),
                req_id: meta_req.clone(),
                stream_id: meta_stream.clone(),
            };
            let reply = match process_inbound(&products, &config, &message, Some(&notifier)).await {
                Ok(reply) => reply,
                Err(error) => format!("处理消息时出错：{error}"),
            };
            let text = if reply.trim().is_empty() {
                "（无文本回复）".to_string()
            } else {
                reply.trim().to_string()
            };
            if let Err(error) = sender
                .reply_stream(&meta_req, &meta_stream, &text, true)
                .await
            {
                tracing::warn!(%error, "wecom finish stream failed");
            }
        });
    }
}

#[derive(Debug, Clone, Default)]
struct InboundMedia {
    kind: String,
    name: String,
    mime_type: String,
    path: String,
    key: String,
    url: String,
    aes_key: String,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct InboundMessage {
    channel_type: String,
    account_id: String,
    peer_id: String,
    chat_id: String,
    text: String,
    message_id: String,
    meta: BTreeMap<String, String>,
    media: Vec<InboundMedia>,
}

fn strip_at_mention(value: &str) -> String {
    if !value.starts_with('@') {
        return value.to_string();
    }
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() <= 1 {
        return String::new();
    }
    parts[1..].join(" ").trim().to_string()
}

fn inbound_from_callback(
    settings: &crate::channels::WecomChannel,
    envelope: &Value,
) -> Option<(InboundMessage, String)> {
    if envelope.get("cmd").and_then(Value::as_str) != Some("aibot_msg_callback") {
        return None;
    }
    let body = envelope.get("body")?;
    let msg_type = body
        .get("msgtype")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let text = match msg_type {
        "text" => strip_at_mention(
            body.pointer("/text/content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim(),
        ),
        "voice" => body
            .pointer("/voice/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        _ => return None,
    };
    if text.is_empty() {
        return None;
    }
    let mut peer = body
        .pointer("/from/userid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let chat_id = body
        .get("chatid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let chat_type = body
        .get("chattype")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if chat_type == "group" && !chat_id.is_empty() {
        peer = chat_id.clone();
    }
    if peer.is_empty() {
        peer = chat_id.clone();
    }
    if peer.is_empty() {
        return None;
    }
    let aibot_id = body
        .get("aibotid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let account_id = if aibot_id.is_empty() {
        let bot = settings.bot_id.trim();
        if bot.is_empty() {
            "wecom-default".to_string()
        } else {
            bot.to_string()
        }
    } else {
        aibot_id
    };
    let req_id = envelope
        .pointer("/headers/req_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let message_id = body
        .get("msgid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut meta = BTreeMap::new();
    meta.insert("chat_id".into(), chat_id.clone());
    meta.insert("chat_type".into(), chat_type);
    meta.insert("msgid".into(), message_id.clone());
    meta.insert(
        "userid".into(),
        body.pointer("/from/userid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    );
    Some((
        InboundMessage {
            channel_type: "wecom".into(),
            account_id,
            peer_id: peer,
            chat_id,
            text,
            message_id,
            meta,
            media: vec![],
        },
        req_id,
    ))
}

fn channel_display_name(channel_type: &str) -> &'static str {
    match channel_type {
        "weixin" => "微信",
        "feishu" => "飞书",
        "wecom" => "企业微信",
        "qq" => "QQ",
        _ => "IM",
    }
}

struct ChannelDefaults {
    agent_id: String,
    model_id: String,
    project_id: String,
    auto_approve: bool,
}

fn channel_defaults(config: &ConfigManager, channel_type: &str) -> Result<ChannelDefaults, String> {
    let value = config.get_config().map_err(|error| error.to_string())?;
    let section = value
        .pointer(&format!("/channels/{channel_type}"))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let text = |camel: &str, snake: &str| -> String {
        section
            .get(camel)
            .or_else(|| section.get(snake))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let auto_approve = section
        .get("autoApprove")
        .or_else(|| section.get("auto_approve"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(ChannelDefaults {
        agent_id: text("defaultAgentId", "default_agent_id"),
        model_id: text("defaultModelId", "default_model_id"),
        project_id: text("projectId", "project_id"),
        auto_approve,
    })
}

fn channel_session_title(channel_type: &str, text: &str) -> String {
    let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return format!("{}会话", channel_display_name(channel_type));
    }
    let chars: Vec<char> = title.chars().collect();
    if chars.len() > 24 {
        format!("{}…", chars[..24].iter().collect::<String>())
    } else {
        title
    }
}

#[async_trait::async_trait]
trait ChannelNotifier: Send + Sync {
    async fn notify(&self, text: &str);
    async fn notify_start(&self) {}
    async fn notify_permission(&self, approval_id: &str, tool: &str, summary: &str) {
        let _ = approval_id;
        self.notify(&format_permission_text(tool, summary)).await;
    }
    async fn notify_ask(&self, payload: &Value) {
        self.notify(&format_ask_text(payload)).await;
    }
    async fn notify_progress(&self, text: &str) {
        let _ = text;
    }
    /// Deliver a project picker card. Returns true when delivered here so the
    /// generic text reply is not sent a second time.
    async fn notify_project_picker(
        &self,
        _projects: &[(String, String)],
        _current: &str,
        _text: &str,
    ) -> bool {
        false
    }
}

struct WecomChannelNotifier {
    sender: WecomSender,
    req_id: String,
    stream_id: String,
}
#[async_trait::async_trait]
impl ChannelNotifier for WecomChannelNotifier {
    async fn notify(&self, text: &str) {
        let _ = self
            .sender
            .reply_stream(&self.req_id, &self.stream_id, text, false)
            .await;
    }

    async fn notify_progress(&self, text: &str) {
        self.notify(text).await;
    }
}

struct QqChannelNotifier {
    client: QqClient,
    inbound: InboundMessage,
    stream: Arc<AsyncMutex<QqStreamHandle>>,
}
#[async_trait::async_trait]
impl ChannelNotifier for QqChannelNotifier {
    async fn notify(&self, text: &str) {
        let _ = self.client.send_markdown(&self.inbound, text).await;
    }

    async fn notify_start(&self) {
        let handle = self
            .client
            .start_stream(&self.inbound, CHANNEL_PROCESSING_MESSAGE)
            .await;
        *self.stream.lock().await = handle;
    }

    async fn notify_permission(&self, approval_id: &str, tool: &str, summary: &str) {
        let actions = permission_actions(approval_id);
        let body = format!("**工具授权**\n\n{}", format_permission_text(tool, summary));
        let _ = self
            .client
            .send_markdown_actions(&self.inbound, &body, &actions)
            .await;
    }

    async fn notify_ask(&self, payload: &Value) {
        let ask_id = payload
            .get("askId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let form_fields = payload
            .get("formFields")
            .or_else(|| payload.get("form_fields"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let options = payload
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let actions = if form_fields > 0 {
            vec![]
        } else {
            ask_actions(ask_id, &options)
        };
        let body = format!("**需要你的确认**\n\n{}", format_ask_text(payload));
        let _ = self
            .client
            .send_markdown_actions(&self.inbound, &body, &actions)
            .await;
    }

    async fn notify_progress(&self, text: &str) {
        let mut handle = self.stream.lock().await;
        if !handle.c2c || handle.stream_id.is_empty() {
            return;
        }
        let body = text.trim();
        let content = if body.is_empty() {
            CHANNEL_PROCESSING_MESSAGE.to_string()
        } else {
            format!("**执行中…**\n\n{body}")
        };
        handle.index += 1;
        let _ = self
            .client
            .update_stream(
                &self.inbound,
                &handle.stream_id,
                handle.seq,
                handle.index,
                &content,
                false,
            )
            .await;
    }

    async fn notify_project_picker(
        &self,
        projects: &[(String, String)],
        current: &str,
        text: &str,
    ) -> bool {
        let actions: Vec<(String, String)> = projects
            .iter()
            .map(|(id, name)| {
                let label = if name.is_empty() {
                    id.as_str()
                } else {
                    name.as_str()
                };
                (encode_callback("j", id, ""), label.to_string())
            })
            .collect();
        let _ = current;
        let body = format!("**切换项目**\n\n{}", text.trim());
        self.client
            .send_markdown_actions(&self.inbound, &body, &actions)
            .await
            .is_ok()
    }
}

struct FeishuChannelNotifier {
    client: FeishuClient,
    receive_id: String,
    receive_type: String,
    placeholder_id: Arc<AsyncMutex<Option<String>>>,
    rich_progress: bool,
    progress_body: Arc<AsyncMutex<String>>,
    started: Arc<AtomicBool>,
}
impl FeishuChannelNotifier {
    async fn present_card(&self, card: &Value) {
        let placeholder = self.placeholder_id.lock().await.clone();
        if let Some(message_id) = placeholder {
            if self
                .client
                .patch_content(&message_id, "interactive", card)
                .await
                .is_ok()
            {
                return;
            }
        }
        let _ = self
            .client
            .send_card(&self.receive_id, &self.receive_type, card)
            .await;
    }
}
#[async_trait::async_trait]
impl ChannelNotifier for FeishuChannelNotifier {
    async fn notify(&self, text: &str) {
        let placeholder = self.placeholder_id.lock().await.clone();
        if let Some(message_id) = placeholder {
            if self.rich_progress {
                let card = build_progress_card("执行中…", text, &[], &[]);
                if self
                    .client
                    .patch_content(&message_id, "interactive", &card)
                    .await
                    .is_ok()
                {
                    return;
                }
            } else if self.client.patch_text(&message_id, text).await.is_ok() {
                return;
            }
        }
        let _ = self
            .client
            .send_text(&self.receive_id, &self.receive_type, text)
            .await;
    }

    async fn notify_start(&self) {
        let placeholder = if self.rich_progress {
            let card = build_progress_card("执行中…", CHANNEL_PROCESSING_MESSAGE, &[], &[]);
            self.client
                .send_card(&self.receive_id, &self.receive_type, &card)
                .await
                .ok()
                .flatten()
        } else {
            self.client
                .send_text(
                    &self.receive_id,
                    &self.receive_type,
                    CHANNEL_PROCESSING_MESSAGE,
                )
                .await
                .ok()
                .flatten()
        };
        *self.placeholder_id.lock().await = placeholder;
        *self.progress_body.lock().await = CHANNEL_PROCESSING_MESSAGE.to_string();
        self.started.store(true, Ordering::SeqCst);
    }

    async fn notify_project_picker(
        &self,
        projects: &[(String, String)],
        _current: &str,
        text: &str,
    ) -> bool {
        let actions: Vec<(String, String)> = projects
            .iter()
            .map(|(id, name)| {
                let label = if name.is_empty() {
                    id.as_str()
                } else {
                    name.as_str()
                };
                (encode_callback("j", id, ""), label.to_string())
            })
            .collect();
        let card = build_interactive_card("切换项目", text.trim(), &actions);
        self.client
            .send_card(&self.receive_id, &self.receive_type, &card)
            .await
            .is_ok()
    }

    async fn notify_permission(&self, approval_id: &str, tool: &str, summary: &str) {
        let actions = permission_actions(approval_id);
        if !self.rich_progress {
            let card = build_interactive_card(
                "工具授权",
                &format_permission_text(tool, summary),
                &actions,
            );
            let _ = self
                .client
                .send_card(&self.receive_id, &self.receive_type, &card)
                .await;
            return;
        }
        let previous = self.progress_body.lock().await.clone();
        let permission = format_permission_text(tool, summary);
        let body = if previous.trim().is_empty() {
            permission
        } else {
            format!("{}\n\n{}", previous.trim(), permission)
        };
        let card = build_progress_card("等待授权", &body, &[], &actions);
        self.present_card(&card).await;
        *self.progress_body.lock().await = body;
    }

    async fn notify_ask(&self, payload: &Value) {
        let ask_id = payload
            .get("askId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let question = payload
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let form_fields = payload
            .get("formFields")
            .or_else(|| payload.get("form_fields"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let card = if !form_fields.is_empty() {
            build_ask_form_card(
                "需要你的确认",
                question,
                &form_fields,
                &encode_callback("a", ask_id, "form"),
            )
        } else {
            let options = payload
                .get("options")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let actions = ask_actions(ask_id, &options);
            let body = question.trim();
            let body = if body.is_empty() {
                format_ask_text(payload)
            } else {
                body.to_string()
            };
            build_interactive_card("需要你的确认", &body, &actions)
        };
        let _ = self
            .client
            .send_card(&self.receive_id, &self.receive_type, &card)
            .await;
    }

    async fn notify_progress(&self, text: &str) {
        *self.progress_body.lock().await = text.to_string();
        if self.rich_progress {
            let card = build_progress_card("执行中…", text, &[], &[]);
            self.present_card(&card).await;
        } else {
            self.notify(text).await;
        }
    }
}

struct WeixinChannelNotifier {
    client: WeixinClient,
    account: crate::product::ProductWeixinAccount,
    base: String,
    peer: String,
    context_token: String,
}
#[async_trait::async_trait]
impl ChannelNotifier for WeixinChannelNotifier {
    async fn notify(&self, text: &str) {
        let _ = self
            .client
            .send_text(
                &self.account,
                &self.base,
                &self.peer,
                text,
                &self.context_token,
            )
            .await;
    }

    async fn notify_start(&self) {
        self.notify(CHANNEL_PROCESSING_MESSAGE).await;
    }
}

fn sanitize_media_part(value: &str) -> String {
    value
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn sanitize_media_filename(name: &str) -> String {
    let base = name
        .trim()
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("file.bin")
        .replace("..", "_");
    let sanitized = sanitize_media_part(&base);
    if sanitized.is_empty() {
        "file.bin".into()
    } else {
        sanitized
    }
}

fn save_channel_media(
    channel_type: &str,
    account_id: &str,
    message_id: &str,
    name: &str,
    data: &[u8],
) -> Result<String, String> {
    if data.is_empty() {
        return Err("empty media".into());
    }
    let account = {
        let sanitized = sanitize_media_part(account_id);
        if sanitized.is_empty() {
            "default".into()
        } else {
            sanitized
        }
    };
    let filename = sanitize_media_filename(name);
    let timestamp = crate::product::now();
    let day = timestamp
        .chars()
        .take(10)
        .collect::<String>()
        .replace('-', "/");
    let day = if day.trim_matches('/').is_empty() {
        "0000/00/00".into()
    } else {
        day
    };
    let directory = crate::product_config::default_work_home()
        .join("data")
        .join("channels")
        .join(channel_type)
        .join(account)
        .join(day);
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let prefix = sanitize_media_part(message_id);
    let prefix = if prefix.is_empty() {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos().to_string())
            .unwrap_or_else(|_| "media".into())
    } else {
        prefix
    };
    let path = directory.join(format!("{prefix}_{filename}"));
    std::fs::write(&path, data).map_err(|error| error.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

fn guess_image_mime(name: &str, path: &str) -> &'static str {
    let extension = std::path::Path::new(name)
        .extension()
        .or_else(|| std::path::Path::new(path).extension())
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

fn format_media_user_text(text: &str, media: &[InboundMedia]) -> String {
    let mut out = text.trim().to_string();
    if media.is_empty() {
        return out;
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    for item in media {
        let kind = if item.kind.is_empty() {
            "file"
        } else {
            item.kind.as_str()
        };
        let basename = std::path::Path::new(&item.path)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let label = if item.name.is_empty() {
            basename
        } else {
            item.name.as_str()
        };
        out.push_str(&format!("[{kind} saved: {}]", item.path));
        if !label.is_empty() && label != basename {
            out.push_str(&format!(" ({label})"));
        }
        out.push('\n');
    }
    out.trim().to_string()
}

fn media_to_vision_attachments(media: &[InboundMedia]) -> Vec<agent_core::AgentAttachment> {
    let mut out = vec![];
    for item in media {
        if item.kind != "image" || item.path.is_empty() {
            continue;
        }
        let Ok(data) = std::fs::read(&item.path) else {
            continue;
        };
        if data.is_empty() || data.len() > 10 << 20 {
            continue;
        }
        let mime = if item.mime_type.is_empty() {
            guess_image_mime(&item.name, &item.path).to_string()
        } else {
            item.mime_type.clone()
        };
        out.push(agent_core::AgentAttachment {
            kind: "image".into(),
            name: item.name.clone(),
            mime_type: mime,
            data: BASE64.encode(&data),
        });
    }
    out
}

fn format_ask_text(payload: &Value) -> String {
    let question = payload
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let mut out = question.to_string();
    let form_fields = payload
        .get("formFields")
        .or_else(|| payload.get("form_fields"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let options: Vec<String> = payload
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    if !form_fields.is_empty() {
        out.push_str("\n\n请按下列格式逐行回复（字段名可省略，按顺序填写也可）：");
        for field in &form_fields {
            let name = field
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let label = field
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(name);
            let mut line = format!("\n- {label}");
            if field
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                line.push_str("（必填）");
            }
            let field_type = field
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if field_type == "select" {
                if let Some(options) = field.get("options").and_then(Value::as_array) {
                    let values: Vec<&str> = options.iter().filter_map(Value::as_str).collect();
                    if !values.is_empty() {
                        line.push_str(&format!(" 选项：{}", values.join(" / ")));
                    }
                }
            }
            if field_type == "boolean" {
                line.push_str("（是/否）");
            }
            if let Some(placeholder) = field
                .get("placeholder")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                line.push_str(&format!(" 例：{placeholder}"));
            }
            out.push_str(&line);
        }
        out.push_str("\n\n格式示例：\n字段A: 值1\n字段B: 值2");
        if !options.is_empty() {
            out.push_str("\n\n或选择：");
            for (index, option) in options.iter().enumerate() {
                out.push_str(&format!("\n{}. {option}", index + 1));
            }
        }
        return out;
    }
    if options.is_empty() {
        out.push_str("\n\n请直接回复答案。");
        return out;
    }
    out.push('\n');
    for (index, option) in options.iter().enumerate() {
        out.push_str(&format!("\n{}. {option}", index + 1));
    }
    if let Some(default_option) = payload
        .get("defaultOption")
        .or_else(|| payload.get("default_option"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        out.push_str(&format!("\n\n默认：{default_option}"));
    }
    out.push_str("\n\n请回复选项序号或原文。");
    out
}

fn format_permission_text(tool: &str, summary: &str) -> String {
    let mut out = String::from("需要授权工具执行\n");
    if !tool.trim().is_empty() {
        out.push_str(&format!("\n工具：{}", tool.trim()));
    }
    if !summary.trim().is_empty() {
        out.push_str(&format!("\n{}", summary.trim()));
    }
    out.push_str("\n\n1. 允许一次\n2. 本会话允许\n3. 拒绝");
    out.push_str("\n\n请回复序号，或点击按钮。");
    out
}

fn resolve_ask_answer(text: &str, options: &[String]) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    for option in options {
        if text == option.trim() {
            return option.trim().to_string();
        }
    }
    if let Ok(index) = text.parse::<usize>() {
        if index >= 1 && index <= options.len() {
            return options[index - 1].clone();
        }
    }
    text.to_string()
}

fn resolve_permission_reply(text: &str) -> Option<(bool, &'static str)> {
    match text.trim().to_lowercase().as_str() {
        "1" | "once" | "允许一次" | "allow" | "yes" | "y" | "允许" => Some((true, "once")),
        "2" | "session" | "本会话允许" | "always" | "本会话" => Some((true, "session")),
        "3" | "deny" | "拒绝" | "no" | "n" => Some((false, "once")),
        _ => None,
    }
}

async fn try_resolve_pending_interaction(
    products: &ProductManager,
    message: &InboundMessage,
    session_id: &str,
) -> Result<Option<String>, String> {
    let pending: Vec<_> = products
        .pending_approvals()
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|approval| approval.session_id == session_id)
        .collect();
    if let Some(approval) = pending.last() {
        if let Some((approved, scope)) = resolve_permission_reply(&message.text) {
            if products
                .decide_approval_with_scope(&approval.id, approved, scope)
                .is_ok()
            {
                products.mark_channel_prompt_resolved(&format!("permission:{}", approval.id));
                return Ok(Some("已处理授权。".into()));
            }
        }
    }
    let events = crate::product::session_presentation_events(products.agent(), session_id)
        .map_err(|error| error.to_string())?;
    if let Some(event) = events
        .iter()
        .rev()
        .find(|event| event.kind == "ask_user.pending")
    {
        if let Some(ask_id) = event.payload.get("askId").and_then(Value::as_str) {
            let options: Vec<String> = event
                .payload
                .get("options")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let answer = resolve_ask_answer(&message.text, &options);
            if products.resolve_ask_user(ask_id, &answer).is_ok() {
                products.mark_channel_prompt_resolved(&format!("ask:{ask_id}"));
                return Ok(Some("已收到。".into()));
            }
        }
    }
    Ok(None)
}

async fn process_inbound(
    products: &ProductManager,
    config: &ConfigManager,
    message: &InboundMessage,
    notifier: Option<&dyn ChannelNotifier>,
) -> Result<String, String> {
    let attachments = media_to_vision_attachments(&message.media);
    if message.text.trim().is_empty() && message.media.is_empty() {
        return Ok(String::new());
    }
    let mut text = format_media_user_text(&message.text, &message.media);
    if let Some(note) = message
        .meta
        .get("policy_note")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        text = if text.trim().is_empty() {
            note.to_string()
        } else {
            format!("{}\n\n{note}", text.trim())
        };
    }
    if text.trim().is_empty() && attachments.is_empty() {
        return Ok(String::new());
    }
    let interaction_message = InboundMessage {
        text: text.clone(),
        ..message.clone()
    };
    let defaults = channel_defaults(config, &message.channel_type)?;
    let display = channel_display_name(&message.channel_type);
    let binding = products
        .store()
        .channel_binding(&message.channel_type, &message.account_id, &message.peer_id)
        .map_err(|error| error.to_string())?;
    let mut meta = binding
        .as_ref()
        .map(|binding| binding.meta.clone())
        .unwrap_or_default();
    if let Some(binding) = &binding {
        if !binding.session_id.trim().is_empty() {
            if let Some(reply) =
                try_resolve_pending_interaction(products, &interaction_message, &binding.session_id)
                    .await?
            {
                return Ok(reply);
            }
        }
    }
    let mut project_id = meta
        .get("project_id")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if project_id.is_empty() {
        project_id = message
            .meta
            .get("project_id")
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
    }
    if project_id.is_empty() {
        project_id = defaults.project_id.trim().to_string();
    }
    let trimmed_command = text.trim();
    let lower_command = trimmed_command.to_lowercase();
    let is_project_command = matches!(
        lower_command.as_str(),
        "/project" | "/projects" | "/bot-project"
    ) || lower_command.starts_with("/project ")
        || lower_command.starts_with("/bot-project ");
    if is_project_command {
        let parts: Vec<&str> = trimmed_command.split_whitespace().collect();
        if parts.len() >= 2 {
            let arg = parts[1].trim();
            let projects = products
                .store()
                .list_projects()
                .map_err(|error| error.to_string())?;
            let matched = projects
                .into_iter()
                .find(|project| project.id == arg || project.name.eq_ignore_ascii_case(arg));
            let Some(project) = matched else {
                return Ok(format!("未找到项目：{arg}\n发送 /project 查看列表。"));
            };
            meta.insert("project_id".into(), project.id.clone());
            let binding = ProductChannelBinding {
                channel_type: message.channel_type.clone(),
                account_id: message.account_id.clone(),
                peer_id: message.peer_id.clone(),
                session_id: String::new(),
                meta,
                ..Default::default()
            };
            products
                .store()
                .upsert_channel_binding(&binding)
                .map_err(|error| error.to_string())?;
            let name = if project.name.is_empty() {
                project.id
            } else {
                project.name
            };
            return Ok(format!(
                "已切换到项目「{name}」。下一条消息将在新会话中处理。"
            ));
        }
        let projects = products
            .store()
            .list_projects()
            .map_err(|error| error.to_string())?;
        if projects.is_empty() {
            return Ok("还没有项目，请先在桌面端创建。".into());
        }
        let mut reply = String::from("选择项目（回复 /project <名称或ID>，或点击按钮）：\n");
        let project_pairs: Vec<(String, String)> = projects
            .iter()
            .map(|project| (project.id.clone(), project.name.clone()))
            .collect();
        for (index, project) in projects.iter().enumerate() {
            let mark = if project.id == project_id {
                " ← 当前"
            } else {
                ""
            };
            reply.push_str(&format!(
                "\n{}. {} ({}){}",
                index + 1,
                project.name,
                project.id,
                mark
            ));
        }
        if let Some(notifier) = notifier {
            if notifier
                .notify_project_picker(&project_pairs, &project_id, &reply)
                .await
            {
                return Ok(String::new());
            }
        }
        return Ok(reply);
    }
    if project_id.is_empty() {
        return Ok(format!(
            "请先在 Teams 设置 → {display} 中绑定默认项目，或发送 /project 选择项目。"
        ));
    }
    if products.store().project(&project_id).is_err() {
        return Ok(format!(
            "绑定的项目不存在或已删除，请发送 /project 重新选择，或在设置 → {display} 中绑定。"
        ));
    }
    let agent_id = defaults.agent_id.trim().to_string();
    if agent_id.is_empty() {
        return Err("未配置默认 Agent，请在设置中选择".into());
    }
    let model_id = defaults.model_id.trim().to_string();
    if model_id.is_empty() || !model_id.contains('/') {
        return Err(format!(
            "未配置默认模型，请在设置 → {display} 中选择模型（格式 provider/model）"
        ));
    }
    let deny_tools: Vec<String> = message
        .meta
        .get("deny_tools")
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let binding = products
        .store()
        .channel_binding(&message.channel_type, &message.account_id, &message.peer_id)
        .map_err(|error| error.to_string())?;
    let existing_session = binding.as_ref().and_then(|binding| {
        if binding.session_id.trim().is_empty() {
            return None;
        }
        products
            .store()
            .session(&binding.session_id)
            .ok()
            .filter(|session| {
                session.project_id.trim().is_empty() || session.project_id == project_id
            })
    });
    if let Some(session) = existing_session {
        if products
            .store()
            .active_turn(&session.id)
            .map_err(|error| error.to_string())?
            .is_some()
        {
            if products
                .enqueue_pending(
                    &session.id,
                    EnqueuePendingRequest {
                        content: text.clone(),
                        attachments: attachments.clone(),
                        agent_id: agent_id.clone(),
                        model_id: model_id.clone(),
                    },
                )
                .await
                .is_err()
            {
                return Ok(CHANNEL_BUSY_REPLY.into());
            }
            return Ok(CHANNEL_QUEUED_REPLY.into());
        }
        if session.model_id.trim().is_empty() {
            let _ = products.update_session(
                &session.id,
                UpdateSessionRequest {
                    model_id: Some(model_id.clone()),
                    ..Default::default()
                },
            );
        }
        let since = crate::product::session_presentation_events(products.agent(), &session.id)
            .map_err(|error| error.to_string())?
            .last()
            .map(|event| event.seq)
            .unwrap_or(0);
        if let Some(notifier) = notifier {
            notifier.notify_start().await;
        }
        let turn_id = match products
            .send_message(
                &session.id,
                SendMessageRequest {
                    user_input: text.clone(),
                    agent_id: agent_id.clone(),
                    model_id: model_id.clone(),
                    attachments: attachments.clone(),
                    ..Default::default()
                },
            )
            .await
        {
            Ok(turn_id) => turn_id,
            Err(error) => {
                if error.to_string().contains("already running") {
                    products
                        .enqueue_pending(
                            &session.id,
                            EnqueuePendingRequest {
                                content: text,
                                attachments: attachments.clone(),
                                agent_id,
                                model_id,
                            },
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                    return Ok(CHANNEL_QUEUED_REPLY.into());
                }
                return Err(error.to_string());
            }
        };
        let reply = collect_reply(
            products,
            &session.id,
            &turn_id,
            since,
            notifier,
            defaults.auto_approve,
            &deny_tools,
        )
        .await?;
        return Ok(apply_channel_failure_headline(&message.channel_type, reply));
    }
    if let Some(context_token) = message
        .meta
        .get("context_token")
        .filter(|value| !value.trim().is_empty())
    {
        meta.insert("context_token".into(), context_token.clone());
    }
    meta.insert("project_id".into(), project_id.clone());
    if let Some(notifier) = notifier {
        notifier.notify_start().await;
    }
    let session = products
        .create_session(CreateSessionRequest {
            content: text.clone(),
            agent_id: agent_id.clone(),
            project_id: project_id.clone(),
            model_id: model_id.clone(),
            title: channel_session_title(&message.channel_type, &text),
            skip_auto_title: true,
            attachments: attachments.clone(),
            ..Default::default()
        })
        .await
        .map_err(|error| error.to_string())?;
    let binding = ProductChannelBinding {
        channel_type: message.channel_type.clone(),
        account_id: message.account_id.clone(),
        peer_id: message.peer_id.clone(),
        session_id: session.id.clone(),
        meta,
        ..Default::default()
    };
    products
        .store()
        .upsert_channel_binding(&binding)
        .map_err(|error| error.to_string())?;
    let turn = products
        .store()
        .list_turns(&session.id)
        .map_err(|error| error.to_string())?
        .into_iter()
        .last()
        .ok_or_else(|| "session turn not created".to_string())?;
    let reply = collect_reply(
        products,
        &session.id,
        &turn.id,
        0,
        notifier,
        defaults.auto_approve,
        &deny_tools,
    )
    .await?;
    Ok(apply_channel_failure_headline(&message.channel_type, reply))
}

fn append_tool_line(lines: &mut Vec<String>, line: String) {
    let line = line.trim().to_string();
    if line.is_empty() {
        return;
    }
    lines.push(line);
    if lines.len() > 6 {
        let drop = lines.len() - 6;
        lines.drain(0..drop);
    }
}

fn truncate_progress_text(value: &str, max: usize) -> String {
    let chars: Vec<char> = value.trim().chars().collect();
    if chars.len() <= max {
        value.trim().to_string()
    } else {
        format!("{}…", chars[..max].iter().collect::<String>())
    }
}

fn progress_body(parts: &[String], tool_lines: &[String]) -> String {
    let mut body = String::new();
    if !tool_lines.is_empty() {
        body.push_str(&tool_lines.join("\n"));
        if !parts.is_empty() {
            body.push_str("\n\n");
        }
    }
    body.push_str(&parts.join("\n"));
    if body.trim().is_empty() {
        "正在处理…".into()
    } else {
        body
    }
}

async fn emit_channel_progress(
    notifier: Option<&dyn ChannelNotifier>,
    parts: &[String],
    tool_lines: &[String],
    force: bool,
    waiting_prompt: bool,
    last_progress: &mut Option<tokio::time::Instant>,
) {
    if waiting_prompt {
        return;
    }
    if !force {
        if let Some(previous) = last_progress {
            if previous.elapsed() < Duration::from_millis(800) {
                return;
            }
        }
    }
    *last_progress = Some(tokio::time::Instant::now());
    if let Some(notifier) = notifier {
        notifier
            .notify_progress(&progress_body(parts, tool_lines))
            .await;
    }
}

fn final_channel_reply(parts: &[String], tool_lines: &[String]) -> String {
    let agent_text = parts.join("\n");
    let mut body = tool_lines.join("\n");
    let agent_text = agent_text.trim();
    if !agent_text.is_empty() {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(agent_text);
    }
    let text = body.trim();
    if text.is_empty() {
        "（无文本回复）".into()
    } else {
        text.to_string()
    }
}

struct CollectedReply {
    text: String,
    failed: bool,
}

fn apply_channel_failure_headline(channel_type: &str, reply: CollectedReply) -> String {
    if channel_type == "weixin" && reply.failed && !reply.text.contains("失败") {
        format!(
            "失败

{}",
            reply.text
        )
    } else if channel_type == "qq" && reply.failed && !reply.text.starts_with("**失败**") {
        format!("**失败**\n\n{}", reply.text)
    } else {
        reply.text
    }
}

async fn collect_reply(
    products: &ProductManager,
    session_id: &str,
    turn_id: &str,
    mut since: u64,
    notifier: Option<&dyn ChannelNotifier>,
    auto_approve: bool,
    deny_tools: &[String],
) -> Result<CollectedReply, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    let mut parts: Vec<String> = vec![];
    let mut tool_lines: Vec<String> = vec![];
    let mut waiting_prompt = false;
    let mut waiting_prompt_key: Option<String> = None;
    let mut last_progress: Option<tokio::time::Instant> = None;
    loop {
        let events =
            crate::product::session_presentation_events_since(products.agent(), session_id, since)
                .map_err(|error| error.to_string())?;
        for event in events {
            if event.seq <= since {
                continue;
            }
            since = event.seq;
            if event.turn_id != turn_id {
                continue;
            }
            if waiting_prompt {
                if let Some(key) = waiting_prompt_key.as_deref() {
                    if products.channel_prompt_resolved(key) {
                        waiting_prompt = false;
                        waiting_prompt_key = None;
                    }
                }
            }
            match event.kind.as_str() {
                "agent.message" => {
                    if let Some(text) = event.payload.get("text").and_then(Value::as_str) {
                        let text = text.trim();
                        if !text.is_empty() {
                            parts.push(text.to_string());
                        }
                    }
                    emit_channel_progress(
                        notifier,
                        &parts,
                        &tool_lines,
                        true,
                        waiting_prompt,
                        &mut last_progress,
                    )
                    .await;
                }
                "tool.running" | "tool.pending" => {
                    let name = event
                        .payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let description = event
                        .payload
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let mut line = format!("⟳ {}", name.trim());
                    if !description.trim().is_empty() {
                        line.push_str(&format!(" · {}", truncate_progress_text(description, 80)));
                    }
                    append_tool_line(&mut tool_lines, line);
                    emit_channel_progress(
                        notifier,
                        &parts,
                        &tool_lines,
                        false,
                        waiting_prompt,
                        &mut last_progress,
                    )
                    .await;
                }
                "tool.completed" => {
                    let name = event
                        .payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    append_tool_line(&mut tool_lines, format!("✓ {}", name.trim()));
                    emit_channel_progress(
                        notifier,
                        &parts,
                        &tool_lines,
                        false,
                        waiting_prompt,
                        &mut last_progress,
                    )
                    .await;
                }
                "tool.error" => {
                    let name = event
                        .payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let error = event
                        .payload
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let mut line = format!("✗ {}", name.trim());
                    if !error.trim().is_empty() {
                        line.push_str(&format!(" · {}", truncate_progress_text(error, 60)));
                    }
                    append_tool_line(&mut tool_lines, line);
                    emit_channel_progress(
                        notifier,
                        &parts,
                        &tool_lines,
                        true,
                        waiting_prompt,
                        &mut last_progress,
                    )
                    .await;
                }
                "permission.decided" => {}
                "permission.ask" => {
                    let approval_id = event
                        .payload
                        .get("approvalId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if approval_id.is_empty() {
                        continue;
                    }
                    let tool = event
                        .payload
                        .get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if deny_tools
                        .iter()
                        .any(|denied| denied.eq_ignore_ascii_case(tool.trim()))
                    {
                        let _ = products.decide_approval_with_scope(&approval_id, false, "once");
                        if let Some(notifier) = notifier {
                            notifier
                                .notify(&format!("群策略禁止工具「{}」，已自动拒绝。", tool.trim()))
                                .await;
                        }
                        continue;
                    }
                    let reason = event
                        .payload
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if auto_approve
                        && !matches!(
                            reason,
                            "dangerous_command"
                                | "unsandboxed"
                                | "desktop_control"
                                | "desktop_sandbox"
                        )
                    {
                        let _ = products.decide_approval_with_scope(&approval_id, true, "once");
                        continue;
                    }
                    let description = event
                        .payload
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let summary = if description.trim().is_empty() {
                        reason
                    } else {
                        description
                    };
                    if let Some(notifier) = notifier {
                        notifier
                            .notify_permission(&approval_id, &tool, summary)
                            .await;
                    }
                    waiting_prompt = true;
                    waiting_prompt_key = Some(format!("permission:{approval_id}"));
                }
                "ask_user.pending" => {
                    if event
                        .payload
                        .get("askId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .is_empty()
                    {
                        continue;
                    }
                    let ask_id = event
                        .payload
                        .get("askId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if let Some(notifier) = notifier {
                        notifier.notify_ask(&event.payload).await;
                    }
                    waiting_prompt = true;
                    waiting_prompt_key = Some(format!("ask:{ask_id}"));
                }
                "turn.ended" => {
                    let status = event
                        .payload
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    return Ok(CollectedReply {
                        text: final_channel_reply(&parts, &tool_lines),
                        failed: status != "done",
                    });
                }
                "error" | "turn.failed" => {
                    return Ok(CollectedReply {
                        text: final_channel_reply(&parts, &tool_lines),
                        failed: true,
                    });
                }
                _ => {}
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("处理超时".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
// ======
// =====
// ===================== QQ Bot runtime =====================

use std::sync::atomic::AtomicI64;

static QQ_MSG_SEQ: AtomicI64 = AtomicI64::new(0);

fn next_qq_msg_seq() -> i64 {
    QQ_MSG_SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

fn validate_qq_enabled(qc: &crate::channels::QQChannel) -> Result<(), String> {
    if qc.default_agent_id.trim().is_empty() {
        return Err("channels.qq.default_agent_id required when enabled".into());
    }
    if qc.default_model_id.trim().is_empty() || !qc.default_model_id.contains('/') {
        return Err("channels.qq.default_model_id required when enabled (provider/model)".into());
    }
    if qc.project_id.trim().is_empty() {
        return Err("channels.qq.project_id required when enabled".into());
    }
    if qc.app_id.trim().is_empty() || qc.client_secret.trim().is_empty() {
        return Err("channels.qq.app_id/client_secret required when enabled".into());
    }
    Ok(())
}

fn qq_token_url() -> String {
    std::env::var("WORK_QQ_TOKEN_URL")
        .unwrap_or_else(|_| "https://bots.qq.com/app/getAppAccessToken".to_string())
}

fn qq_api_base() -> String {
    std::env::var("WORK_QQ_API_BASE")
        .unwrap_or_else(|_| "https://api.sgroup.qq.com".to_string())
        .trim_end_matches('/')
        .to_string()
}

#[derive(Default)]
struct QqTokenCache {
    token: String,
    expiry: Option<std::time::Instant>,
}

#[derive(Clone)]
struct QqClient {
    http: reqwest::Client,
    app_id: String,
    client_secret: String,
    native_c2c: bool,
    token: Arc<AsyncMutex<QqTokenCache>>,
}

impl QqClient {
    fn new(qc: &crate::channels::QQChannel) -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            app_id: qc.app_id.trim().to_string(),
            client_secret: qc.client_secret.trim().to_string(),
            native_c2c: qc.native_c2c_stream.unwrap_or(true),
            token: Arc::new(AsyncMutex::new(QqTokenCache::default())),
        }
    }

    async fn access_token(&self) -> Result<String, String> {
        let mut cache = self.token.lock().await;
        if !cache.token.is_empty()
            && cache
                .expiry
                .is_some_and(|expiry| std::time::Instant::now() < expiry)
        {
            return Ok(cache.token.clone());
        }
        if self.app_id.is_empty() || self.client_secret.is_empty() {
            return Err("qq: appId/clientSecret required".into());
        }
        let response = self
            .http
            .post(qq_token_url())
            .header("Content-Type", "application/json")
            .json(&json!({
                "appId": self.app_id,
                "clientSecret": self.client_secret,
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("qq token: HTTP {status}: {text}"));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let token = value
            .get("access_token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if token.is_empty() {
            let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(format!("qq token: code={code} msg={message} body={text}"));
        }
        let expires = value
            .get("expires_in")
            .and_then(|value| {
                value
                    .as_f64()
                    .map(|value| value as i64)
                    .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
            })
            .unwrap_or(7200);
        let expires = if expires <= 0 { 7200 } else { expires };
        cache.token = token.clone();
        cache.expiry = Some(
            std::time::Instant::now()
                + Duration::from_secs((expires.saturating_sub(60)).max(1) as u64),
        );
        Ok(token)
    }

    async fn gateway_url(&self) -> Result<String, String> {
        let token = self.access_token().await?;
        let url = format!("{}/gateway", qq_api_base());
        let response = self
            .http
            .get(&url)
            .header("Authorization", format!("QQBot {token}"))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let text = response.text().await.map_err(|error| error.to_string())?;
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let gateway = value
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if gateway.is_empty() {
            return Err(format!("qq gateway: empty url: {text}"));
        }
        Ok(gateway)
    }

    async fn do_json(
        &self,
        method: reqwest::Method,
        path: &str,
        payload: Option<Value>,
    ) -> Result<Value, String> {
        let token = self.access_token().await?;
        let url = format!("{}{}", qq_api_base(), path);
        let mut builder = self
            .http
            .request(method.clone(), &url)
            .header("Authorization", format!("QQBot {token}"))
            .header("Content-Type", "application/json")
            .header("User-Agent", "DanmoWork/qqbot");
        if let Some(body) = payload {
            builder = builder.json(&body);
        }
        let response = builder.send().await.map_err(|error| error.to_string())?;
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!(
                "qq api {} {path}: HTTP {status}: {text}",
                method.as_str()
            ));
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn scene(message: &InboundMessage) -> (bool, String) {
        let scene = message
            .meta
            .get("receive_type")
            .or_else(|| message.meta.get("scene"))
            .map(String::as_str)
            .unwrap_or("c2c");
        if scene == "group" {
            let group_id = message
                .meta
                .get("group_openid")
                .cloned()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| message.chat_id.clone());
            (true, group_id)
        } else {
            let openid = message
                .meta
                .get("openid")
                .cloned()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| message.peer_id.clone());
            (false, openid)
        }
    }

    async fn send_markdown(&self, message: &InboundMessage, content: &str) -> Result<(), String> {
        self.send_markdown_actions(message, content, &[]).await
    }

    async fn send_markdown_actions(
        &self,
        message: &InboundMessage,
        content: &str,
        actions: &[(String, String)],
    ) -> Result<(), String> {
        let text = if content.trim().is_empty() {
            "（无文本回复）".to_string()
        } else {
            content.trim().to_string()
        };
        let (is_group, target) = Self::scene(message);
        let mut payload = json!({
            "msg_type": 2,
            "markdown": {"content": text},
            "msg_seq": next_qq_msg_seq(),
        });
        if !message.message_id.trim().is_empty() {
            payload["msg_id"] = json!(message.message_id);
        }
        if let Some(keyboard) = build_qq_keyboard(actions) {
            payload["keyboard"] = keyboard;
        }
        let path = if is_group {
            format!("/v2/groups/{target}/messages")
        } else {
            format!("/v2/users/{target}/messages")
        };
        self.do_json(reqwest::Method::POST, &path, Some(payload))
            .await
            .map(|_| ())
    }

    async fn update_stream(
        &self,
        message: &InboundMessage,
        stream_id: &str,
        seq: i64,
        index: i64,
        content: &str,
        done: bool,
    ) -> Result<(), String> {
        let (is_group, target) = Self::scene(message);
        if is_group || stream_id.is_empty() {
            return Err("qq stream update requires c2c stream".into());
        }
        let mut payload = json!({
            "input_mode": "replace",
            "input_state": if done { 10 } else { 1 },
            "content_type": "markdown",
            "content_raw": content,
            "stream_msg_id": stream_id,
            "msg_seq": seq,
            "index": index,
        });
        if !message.message_id.trim().is_empty() {
            payload["msg_id"] = json!(message.message_id);
        }
        let path = format!("/v2/users/{target}/stream_messages");
        self.do_json(reqwest::Method::POST, &path, Some(payload))
            .await
            .map(|_| ())
    }

    async fn ack_interaction(&self, interaction_id: &str) -> Result<(), String> {
        let interaction_id = interaction_id.trim();
        if interaction_id.is_empty() {
            return Ok(());
        }
        self.do_json(
            reqwest::Method::PUT,
            &format!("/interactions/{interaction_id}"),
            Some(json!({"code": 0})),
        )
        .await
        .map(|_| ())
    }

    async fn download_media(&self, raw_url: &str) -> Result<Vec<u8>, String> {
        let url = raw_url.trim().trim_start_matches("//");
        let url = if raw_url.trim().starts_with("//") {
            format!("https://{url}")
        } else {
            url.to_string()
        };
        if url.is_empty() {
            return Err("empty url".into());
        }
        let response = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("download HTTP {status}"));
        }
        if let Some(length) = response.content_length() {
            if length > 32 << 20 {
                return Err("media exceeds 32 MiB".into());
            }
        }
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        if bytes.len() > 32 << 20 {
            return Err("media exceeds 32 MiB".into());
        }
        Ok(bytes.to_vec())
    }

    async fn start_stream(&self, message: &InboundMessage, content: &str) -> QqStreamHandle {
        let (is_group, target) = Self::scene(message);
        if !is_group && self.native_c2c && !target.trim().is_empty() {
            let seq = next_qq_msg_seq();
            let mut payload = json!({
                "input_mode": "replace",
                "input_state": 1,
                "content_type": "markdown",
                "content_raw": content,
                "msg_seq": seq,
                "index": 0,
            });
            if !message.message_id.trim().is_empty() {
                payload["msg_id"] = json!(message.message_id);
            }
            let path = format!("/v2/users/{target}/stream_messages");
            if let Ok(value) = self
                .do_json(reqwest::Method::POST, &path, Some(payload))
                .await
            {
                let id = value
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if !id.is_empty() {
                    return QqStreamHandle {
                        stream_id: id,
                        seq,
                        index: 0,
                        c2c: true,
                        started: true,
                    };
                }
            }
        }
        let _ = self.send_markdown(message, content).await;
        QqStreamHandle {
            started: true,
            ..Default::default()
        }
    }

    async fn finish_stream(
        &self,
        message: &InboundMessage,
        handle: &QqStreamHandle,
        content: &str,
    ) -> Result<(), String> {
        let raw = content.trim();
        if !handle.started {
            if raw.is_empty() {
                return Ok(());
            }
            return self.send_markdown(message, raw).await;
        }
        let text = if raw.is_empty() {
            "**已完成**\n\n（无文本回复）".to_string()
        } else if raw.starts_with("**已完成**") || raw.starts_with("**失败**") {
            raw.to_string()
        } else {
            format!("**已完成**\n\n{raw}")
        };
        if handle.c2c
            && !handle.stream_id.is_empty()
            && self
                .update_stream(
                    message,
                    &handle.stream_id,
                    handle.seq,
                    handle.index + 1,
                    &text,
                    true,
                )
                .await
                .is_ok()
        {
            return Ok(());
        }
        self.send_markdown(message, &text).await
    }
}

#[derive(Clone, Default)]
struct QqStreamHandle {
    stream_id: String,
    seq: i64,
    index: i64,
    c2c: bool,
    started: bool,
}

#[derive(Default)]
struct QqSessionState {
    session_id: String,
    last_seq: i64,
}

fn truncate_chars(value: &str, max: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= max {
        value.to_string()
    } else {
        chars[..max].iter().collect()
    }
}

fn build_qq_keyboard(actions: &[(String, String)]) -> Option<Value> {
    if actions.is_empty() {
        return None;
    }
    let mut rows: Vec<Value> = vec![];
    let mut row: Vec<Value> = vec![];
    for (callback, label) in actions {
        let label = if label.trim().is_empty() {
            callback.as_str()
        } else {
            label.trim()
        };
        let data = if callback.trim().is_empty() {
            label
        } else {
            callback.trim()
        };
        let lower = label.to_lowercase();
        let style = if lower.contains("拒绝") || lower.contains("deny") {
            0
        } else {
            1
        };
        let short_label = truncate_chars(label, 30);
        row.push(json!({
            "id": truncate_chars(data, 40),
            "render_data": {
                "label": short_label,
                "visited_label": short_label,
                "style": style
            },
            "action": {
                "type": 1,
                "permission": {"type": 2},
                "data": data,
                "unsupport_tips": "请升级 QQ 客户端"
            }
        }));
        if row.len() >= 3 {
            rows.push(json!({"buttons": std::mem::take(&mut row)}));
        }
        if rows.len() >= 5 {
            break;
        }
    }
    if !row.is_empty() {
        rows.push(json!({"buttons": row}));
    }
    if rows.is_empty() {
        return None;
    }
    Some(json!({"content": {"rows": rows}}))
}

struct QqInteraction {
    account_id: String,
    peer_id: String,
    chat_id: String,
    message_id: String,
    meta: BTreeMap<String, String>,
    interaction_id: String,
    token: String,
}

fn qq_interaction(settings: &crate::channels::QQChannel, data: &Value) -> Option<QqInteraction> {
    let interaction_id = data
        .get("id")
        .map(|value| match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let resolved = data
        .pointer("/data/resolved")
        .or_else(|| data.pointer("/data/resoloved"));
    let mut token = resolved
        .and_then(|value| value.get("button_data"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let button_id = resolved
        .and_then(|value| value.get("button_id"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if token.is_empty() {
        token = button_id.to_string();
    }
    let message_id = resolved
        .and_then(|value| value.get("message_id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let user_openid = data
        .get("user_openid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let group_openid = data
        .get("group_openid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let group_member = data
        .get("group_member_openid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let chat_type = data.get("chat_type").and_then(Value::as_i64).unwrap_or(0);
    let scene = data
        .get("scene")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut peer = user_openid.clone();
    if peer.is_empty() {
        peer = group_member;
    }
    let chat_id = if chat_type == 1 || scene == "group" {
        group_openid.clone()
    } else {
        user_openid.clone()
    };
    let chat_id = if chat_id.is_empty() {
        user_openid
    } else {
        chat_id
    };
    if peer.is_empty() {
        peer = chat_id.clone();
    }
    if peer.is_empty() {
        return None;
    }
    let account_id = if settings.app_id.trim().is_empty() {
        "qq-default".to_string()
    } else {
        settings.app_id.trim().to_string()
    };
    let receive_type = if chat_type == 1 || scene == "group" {
        "group"
    } else {
        "c2c"
    };
    let mut meta = BTreeMap::new();
    meta.insert("scene".into(), scene);
    meta.insert("message_id".into(), message_id.clone());
    meta.insert("receive_id".into(), chat_id.clone());
    meta.insert("openid".into(), peer.clone());
    meta.insert("group_openid".into(), group_openid);
    meta.insert("receive_type".into(), receive_type.into());
    Some(QqInteraction {
        account_id,
        peer_id: peer,
        chat_id,
        message_id,
        meta,
        interaction_id,
        token,
    })
}

async fn run_qq_bridge(
    config: ConfigManager,
    products: ProductManager,
    stop: CancellationToken,
    running: Arc<AtomicBool>,
) {
    running.store(true, Ordering::SeqCst);
    let mut backoff = Duration::from_secs(1);
    let session = Arc::new(AsyncMutex::new(QqSessionState::default()));
    while !stop.is_cancelled() {
        let qc = match crate::channels::current_qq_channel(&config) {
            Ok(qc) if qc.enabled => qc,
            _ => break,
        };
        if validate_qq_enabled(&qc).is_err() {
            break;
        }
        let client = QqClient::new(&qc);
        let gateway = match client.gateway_url().await {
            Ok(url) => url,
            Err(error) => {
                tracing::warn!(%error, "qq gateway url failed");
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        match tokio::time::timeout(Duration::from_secs(15), connect_async(&gateway)).await {
            Ok(Ok((ws, _))) => {
                backoff = Duration::from_secs(1);
                let result =
                    qq_connection(ws, &client, &qc, &config, &products, &stop, &session).await;
                if stop.is_cancelled() {
                    break;
                }
                match result {
                    Ok(()) => tracing::info!("qq gateway exited"),
                    Err(error) => tracing::warn!(%error, "qq gateway exited"),
                }
            }
            Ok(Err(error)) => tracing::warn!(%error, "qq gateway dial failed"),
            Err(_) => tracing::warn!("qq gateway dial timeout"),
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
    running.store(false, Ordering::SeqCst);
}

async fn qq_ws_send(sink: &Arc<AsyncMutex<WsSink>>, value: Value) -> Result<(), String> {
    let mut guard = sink.lock().await;
    guard
        .send(Message::Text(value.to_string().into()))
        .await
        .map_err(|error| format!("qq gateway send: {error}"))
}

async fn qq_connection(
    ws: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    client: &QqClient,
    settings: &crate::channels::QQChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
    session: &Arc<AsyncMutex<QqSessionState>>,
) -> Result<(), String> {
    let (sink, mut stream) = ws.split();
    let sink = Arc::new(AsyncMutex::new(sink));
    // Wait for HELLO
    let hello = tokio::select! {
        _ = stop.cancelled() => return Ok(()),
        result = tokio::time::timeout(Duration::from_secs(20), stream.next()) => result,
    }
    .map_err(|_| "qq gateway hello timeout".to_string())?
    .ok_or_else(|| "qq gateway hello: connection closed".to_string())?
    .map_err(|error| format!("qq gateway hello: {error}"))?;
    let Message::Text(hello_text) = hello else {
        return Err("qq gateway hello: unexpected frame".into());
    };
    let hello_value: Value =
        serde_json::from_str(hello_text.as_ref()).map_err(|error| error.to_string())?;
    if hello_value.get("op").and_then(Value::as_i64) != Some(10) {
        return Err("qq gateway hello: expected op=10".into());
    }
    let token = client.access_token().await?;
    {
        let state = session.lock().await;
        if !state.session_id.is_empty() && state.last_seq > 0 {
            let payload = json!({
                "op": 6,
                "d": {
                    "token": format!("QQBot {token}"),
                    "session_id": state.session_id,
                    "seq": state.last_seq,
                }
            });
            drop(state);
            qq_ws_send(&sink, payload).await?;
        } else {
            drop(state);
            let intents: i64 = (1 << 25) | (1 << 26);
            let payload = json!({
                "op": 2,
                "d": {
                    "token": format!("QQBot {token}"),
                    "intents": intents,
                    "shard": [0, 1],
                }
            });
            qq_ws_send(&sink, payload).await?;
        }
    }
    let heartbeat_ms = hello_value
        .pointer("/d/heartbeat_interval")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .unwrap_or(41250);
    let heartbeat_stop = CancellationToken::new();
    let heartbeat = {
        let sink = sink.clone();
        let stop = stop.clone();
        let local_stop = heartbeat_stop.clone();
        let session = session.clone();
        tokio::spawn(async move {
            let interval = Duration::from_millis(heartbeat_ms as u64);
            loop {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = local_stop.cancelled() => return,
                    _ = tokio::time::sleep(interval) => {
                        let seq = session.lock().await.last_seq;
                        let payload = if seq > 0 {
                            json!({"op": 1, "d": seq})
                        } else {
                            json!({"op": 1, "d": null})
                        };
                        if qq_ws_send(&sink, payload).await.is_err() {
                            return;
                        }
                    }
                }
            }
        })
    };
    let result = read_qq_gateway(
        &mut stream,
        client,
        settings,
        config,
        products,
        stop,
        session,
    )
    .await;
    heartbeat_stop.cancel();
    drop(heartbeat);
    result
}

async fn read_qq_gateway(
    stream: &mut WsStream,
    client: &QqClient,
    settings: &crate::channels::QQChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
    session: &Arc<AsyncMutex<QqSessionState>>,
) -> Result<(), String> {
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        let next = tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(90), stream.next()) => result,
        };
        let message = match next {
            Err(_) => return Err("qq gateway read timeout".into()),
            Ok(None) => return Err("qq gateway read: connection closed".into()),
            Ok(Some(Err(error))) => return Err(format!("qq gateway read: {error}")),
            Ok(Some(Ok(message))) => message,
        };
        let Message::Text(text) = message else {
            if matches!(message, Message::Close(_)) {
                return Err("qq gateway read: connection closed".into());
            }
            continue;
        };
        let Ok(envelope) = serde_json::from_str::<Value>(text.as_ref()) else {
            continue;
        };
        let op = envelope.get("op").and_then(Value::as_i64).unwrap_or(-1);
        let seq = envelope.get("s").and_then(Value::as_i64).unwrap_or(0);
        if seq > 0 {
            session.lock().await.last_seq = seq;
        }
        match op {
            10 => {}
            0 => {
                let t = envelope
                    .get("t")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let d = envelope.get("d").cloned().unwrap_or(Value::Null);
                match t {
                    "READY" => {
                        if let Some(session_id) = d.get("session_id").and_then(Value::as_str) {
                            session.lock().await.session_id = session_id.to_string();
                        }
                        tracing::info!("qq gateway ready");
                    }
                    "RESUMED" => tracing::info!("qq gateway resumed"),
                    "INTERACTION_CREATE" => {
                        if let Some(interaction) = qq_interaction(settings, &d) {
                            let client = client.clone();
                            let products = products.clone();
                            tokio::spawn(async move {
                                let _ = client.ack_interaction(&interaction.interaction_id).await;
                                if let Some(ack) = resolve_interaction_token(
                                    &products,
                                    "qq",
                                    &interaction.account_id,
                                    &interaction.peer_id,
                                    &interaction.token,
                                    None,
                                )
                                .await
                                {
                                    let message = InboundMessage {
                                        channel_type: "qq".into(),
                                        account_id: interaction.account_id,
                                        peer_id: interaction.peer_id,
                                        chat_id: interaction.chat_id,
                                        text: String::new(),
                                        message_id: interaction.message_id,
                                        meta: interaction.meta,
                                        media: vec![],
                                    };
                                    let _ = client.send_markdown(&message, &ack).await;
                                }
                            });
                        }
                    }
                    "C2C_MESSAGE_CREATE" | "GROUP_AT_MESSAGE_CREATE" => {
                        let Some(mut inbound) = qq_inbound(settings, t, &d) else {
                            continue;
                        };
                        if !apply_qq_group_policy(settings, &mut inbound) {
                            continue;
                        }
                        let client = client.clone();
                        let config = config.clone();
                        let products = products.clone();
                        tokio::spawn(async move {
                            let mut inbound = inbound;
                            for media in &mut inbound.media {
                                if !media.path.is_empty() || media.url.is_empty() {
                                    continue;
                                }
                                if let Ok(bytes) = client.download_media(&media.url).await {
                                    if let Ok(path) = save_channel_media(
                                        "qq",
                                        &inbound.account_id,
                                        &inbound.message_id,
                                        &media.name,
                                        &bytes,
                                    ) {
                                        media.path = path;
                                    }
                                }
                            }
                            let stream = Arc::new(AsyncMutex::new(QqStreamHandle::default()));
                            let notifier = QqChannelNotifier {
                                client: client.clone(),
                                inbound: inbound.clone(),
                                stream: stream.clone(),
                            };
                            let reply = match process_inbound(
                                &products,
                                &config,
                                &inbound,
                                Some(&notifier),
                            )
                            .await
                            {
                                Ok(reply) => reply,
                                Err(error) => format!("处理消息时出错：{error}"),
                            };
                            let handle = stream.lock().await.clone();
                            if let Err(error) =
                                client.finish_stream(&inbound, &handle, &reply).await
                            {
                                tracing::warn!(%error, "qq finish stream failed");
                            }
                        });
                    }
                    _ => {}
                }
            }
            7 => return Err("qq gateway: reconnect requested".into()),
            9 => {
                let mut state = session.lock().await;
                state.session_id.clear();
                state.last_seq = 0;
                return Err("qq gateway: invalid session".into());
            }
            _ => {}
        }
    }
}

fn strip_at_bot(value: &str) -> String {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('@') {
        if let Some(index) = rest.find([' ', '\t', '\n']) {
            return rest[index + 1..].trim().to_string();
        }
    }
    value.to_string()
}

fn qq_attachments(data: &Value) -> Vec<InboundMedia> {
    let Some(items) = data.get("attachments").and_then(Value::as_array) else {
        return vec![];
    };
    let mut out = vec![];
    for item in items {
        let url = item
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if url.is_empty() {
            continue;
        }
        let name = item
            .get("filename")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                item.get("file_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or_default()
            .to_string();
        let mime = item
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let lower = format!("{} {}", mime.to_lowercase(), name.to_lowercase());
        let kind = if lower.contains("image")
            || lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".gif")
            || lower.ends_with(".webp")
        {
            "image"
        } else if lower.contains("audio")
            || lower.ends_with(".silk")
            || lower.ends_with(".mp3")
            || lower.ends_with(".wav")
        {
            "audio"
        } else if lower.contains("video") || lower.ends_with(".mp4") {
            "video"
        } else {
            "file"
        };
        out.push(InboundMedia {
            kind: kind.into(),
            name,
            mime_type: mime,
            path: String::new(),
            key: String::new(),
            url,
            aes_key: String::new(),
        });
    }
    out
}

fn qq_inbound(
    settings: &crate::channels::QQChannel,
    dispatch_type: &str,
    data: &Value,
) -> Option<InboundMessage> {
    let account_id = if settings.app_id.trim().is_empty() {
        "qq-default".to_string()
    } else {
        settings.app_id.trim().to_string()
    };
    let message_id = data
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut meta = BTreeMap::new();
    let media = qq_attachments(data);
    let (peer, chat_id, text) = if dispatch_type == "C2C_MESSAGE_CREATE" {
        let openid = data
            .pointer("/author/user_openid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let content = data
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if openid.is_empty() || (content.is_empty() && media.is_empty()) {
            return None;
        }
        meta.insert("openid".into(), openid.clone());
        meta.insert("receive_type".into(), "c2c".into());
        meta.insert("receive_id".into(), openid.clone());
        (openid.clone(), openid, content)
    } else {
        let group_openid = data
            .get("group_openid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let member = data
            .pointer("/author/member_openid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let content = strip_at_bot(
            data.get("content")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let peer = if member.is_empty() {
            group_openid.clone()
        } else {
            member
        };
        if peer.is_empty() || (content.is_empty() && media.is_empty()) {
            return None;
        }
        meta.insert("openid".into(), peer.clone());
        meta.insert("group_openid".into(), group_openid.clone());
        meta.insert("receive_type".into(), "group".into());
        meta.insert("receive_id".into(), group_openid.clone());
        meta.insert("mentioned".into(), "true".into());
        (peer, group_openid, content)
    };
    meta.insert("message_id".into(), message_id.clone());
    Some(InboundMessage {
        channel_type: "qq".into(),
        account_id,
        peer_id: peer,
        chat_id,
        text,
        message_id,
        meta,
        media,
    })
}

fn apply_qq_group_policy(
    settings: &crate::channels::QQChannel,
    message: &mut InboundMessage,
) -> bool {
    let scene = message
        .meta
        .get("receive_type")
        .or_else(|| message.meta.get("scene"))
        .map(String::as_str)
        .unwrap_or_default();
    if scene != "group" {
        return true;
    }
    let mut require_mention = settings.group.require_mention.unwrap_or(true);
    let mut deny_tools = settings.group.deny_tools.clone();
    if let Some(group_id) = message.meta.get("group_openid") {
        if let Some(override_value) = settings.group.groups.get(group_id) {
            if let Some(value) = override_value
                .get("requireMention")
                .and_then(Value::as_bool)
            {
                require_mention = value;
            }
            if let Some(list) = override_value.get("denyTools").and_then(Value::as_array) {
                let parsed: Vec<String> = list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect();
                if !parsed.is_empty() {
                    deny_tools = parsed;
                }
            }
        }
    }
    if require_mention {
        let mentioned = message
            .meta
            .get("mentioned")
            .map(|value| matches!(value.trim().to_lowercase().as_str(), "true" | "1" | "yes"))
            .unwrap_or(false);
        if !mentioned {
            return false;
        }
    }
    if !deny_tools.is_empty() {
        message
            .meta
            .insert("deny_tools".into(), deny_tools.join(","));
        message.meta.insert(
            "policy_note".into(),
            format!("[系统] 本群禁止需授权工具：{}", deny_tools.join(", ")),
        );
    }
    true
}

// ===================== Feishu / Lark runtime =====================

#[derive(Debug, Clone, Default)]
pub(crate) struct FeishuHeader {
    pub(crate) key: String,
    pub(crate) value: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FeishuFrame {
    pub(crate) seq_id: u64,
    pub(crate) log_id: u64,
    pub(crate) service: i32,
    pub(crate) method: i32,
    pub(crate) headers: Vec<FeishuHeader>,
    pub(crate) payload_encoding: String,
    pub(crate) payload_type: String,
    pub(crate) payload: Option<Vec<u8>>,
    pub(crate) log_id_new: String,
}

impl FeishuFrame {
    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.key == key)
            .map(|header| header.value.as_str())
    }

    fn set_header(&mut self, key: &str, value: &str) {
        if let Some(header) = self.headers.iter_mut().find(|header| header.key == key) {
            header.value = value.to_string();
        } else {
            self.headers.push(FeishuHeader {
                key: key.to_string(),
                value: value.to_string(),
            });
        }
    }
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn write_tag(out: &mut Vec<u8>, field: u32, wire: u32) {
    write_varint(out, ((field << 3) | wire) as u64);
}

fn write_len_field(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    write_tag(out, field, 2);
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn encode_feishu_header(header: &FeishuHeader) -> Vec<u8> {
    let mut out = vec![];
    write_len_field(&mut out, 1, header.key.as_bytes());
    write_len_field(&mut out, 2, header.value.as_bytes());
    out
}

pub(crate) fn encode_feishu_frame(frame: &FeishuFrame) -> Vec<u8> {
    let mut out = vec![];
    write_tag(&mut out, 1, 0);
    write_varint(&mut out, frame.seq_id);
    write_tag(&mut out, 2, 0);
    write_varint(&mut out, frame.log_id);
    write_tag(&mut out, 3, 0);
    write_varint(&mut out, frame.service as u64);
    write_tag(&mut out, 4, 0);
    write_varint(&mut out, frame.method as u64);
    for header in &frame.headers {
        let encoded = encode_feishu_header(header);
        write_len_field(&mut out, 5, &encoded);
    }
    write_len_field(&mut out, 6, frame.payload_encoding.as_bytes());
    write_len_field(&mut out, 7, frame.payload_type.as_bytes());
    if let Some(payload) = &frame.payload {
        write_len_field(&mut out, 8, payload);
    }
    write_len_field(&mut out, 9, frame.log_id_new.as_bytes());
    out
}

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    while *pos < data.len() {
        let byte = data[*pos];
        *pos += 1;
        value |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

fn read_len_bytes<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = read_varint(data, pos)? as usize;
    if *pos + len > data.len() {
        return None;
    }
    let slice = &data[*pos..*pos + len];
    *pos += len;
    Some(slice)
}

fn skip_proto_field(data: &[u8], pos: &mut usize, wire: u32) -> Option<()> {
    match wire {
        0 => {
            read_varint(data, pos)?;
        }
        1 => {
            *pos += 8;
            if *pos > data.len() {
                return None;
            }
        }
        2 => {
            read_len_bytes(data, pos)?;
        }
        5 => {
            *pos += 4;
            if *pos > data.len() {
                return None;
            }
        }
        _ => return None,
    }
    Some(())
}

fn decode_feishu_header(data: &[u8]) -> Option<FeishuHeader> {
    let mut header = FeishuHeader::default();
    let mut pos = 0usize;
    while pos < data.len() {
        let tag = read_varint(data, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x7) as u32;
        match (field, wire) {
            (1, 2) => {
                header.key = String::from_utf8_lossy(read_len_bytes(data, &mut pos)?).into_owned();
            }
            (2, 2) => {
                header.value =
                    String::from_utf8_lossy(read_len_bytes(data, &mut pos)?).into_owned();
            }
            _ => skip_proto_field(data, &mut pos, wire)?,
        }
    }
    Some(header)
}

pub(crate) fn decode_feishu_frame(data: &[u8]) -> Option<FeishuFrame> {
    let mut frame = FeishuFrame::default();
    let mut pos = 0usize;
    while pos < data.len() {
        let tag = read_varint(data, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x7) as u32;
        match (field, wire) {
            (1, 0) => frame.seq_id = read_varint(data, &mut pos)?,
            (2, 0) => frame.log_id = read_varint(data, &mut pos)?,
            (3, 0) => frame.service = read_varint(data, &mut pos)? as i32,
            (4, 0) => frame.method = read_varint(data, &mut pos)? as i32,
            (5, 2) => {
                let bytes = read_len_bytes(data, &mut pos)?;
                frame.headers.push(decode_feishu_header(bytes)?);
            }
            (6, 2) => {
                frame.payload_encoding =
                    String::from_utf8_lossy(read_len_bytes(data, &mut pos)?).into_owned();
            }
            (7, 2) => {
                frame.payload_type =
                    String::from_utf8_lossy(read_len_bytes(data, &mut pos)?).into_owned();
            }
            (8, 2) => {
                frame.payload = Some(read_len_bytes(data, &mut pos)?.to_vec());
            }
            (9, 2) => {
                frame.log_id_new =
                    String::from_utf8_lossy(read_len_bytes(data, &mut pos)?).into_owned();
            }
            _ => skip_proto_field(data, &mut pos, wire)?,
        }
    }
    Some(frame)
}

fn encode_callback(kind: &str, id: &str, opt: &str) -> String {
    let clean_id = id.trim().replace('|', "_");
    let clean_opt = opt.trim().replace('|', "_");
    let opt = if clean_opt.is_empty() {
        "-".to_string()
    } else {
        clean_opt
    };
    format!("dw|{kind}|{clean_id}|{opt}")
}

fn decode_callback_token(raw: &str) -> Option<(String, String, String)> {
    let parts: Vec<&str> = raw.trim().split('|').collect();
    if parts.len() != 4 || parts[0] != "dw" {
        return None;
    }
    let kind = match parts[1] {
        "a" | "ask" => "a",
        "p" | "permission" => "p",
        "j" | "project" => "j",
        _ => return None,
    };
    let id = parts[2].to_string();
    if id.is_empty() {
        return None;
    }
    let opt = if parts[3] == "-" {
        String::new()
    } else {
        parts[3].to_string()
    };
    Some((kind.into(), id, opt))
}

fn permission_actions(approval_id: &str) -> Vec<(String, String)> {
    vec![
        (encode_callback("p", approval_id, "once"), "允许一次".into()),
        (
            encode_callback("p", approval_id, "session"),
            "本会话允许".into(),
        ),
        (encode_callback("p", approval_id, "deny"), "拒绝".into()),
    ]
}

fn ask_actions(ask_id: &str, options: &[Value]) -> Vec<(String, String)> {
    options
        .iter()
        .filter_map(Value::as_str)
        .map(|option| (encode_callback("a", ask_id, option), option.to_string()))
        .collect()
}

fn feishu_header_template(title: &str) -> &'static str {
    let lower = title.trim().to_lowercase();
    if lower.contains("失败")
        || lower.contains("出错")
        || lower.contains("error")
        || lower.contains("fail")
    {
        "red"
    } else if lower.contains("等待") || lower.contains("审批") || lower.contains("确认") {
        "orange"
    } else if lower.contains("完成") || lower.contains("done") || lower.contains("授权") {
        "green"
    } else {
        "blue"
    }
}

fn build_interactive_card(title: &str, body: &str, actions: &[(String, String)]) -> Value {
    let title = title.trim();
    let title = if title.is_empty() {
        "Danmo Work"
    } else {
        title
    };
    let body = body.trim();
    let mut elements: Vec<Value> = vec![];
    if !body.is_empty() {
        elements.push(json!({"tag":"markdown","content":body}));
    }
    let mut columns = vec![];
    for (callback, label) in actions {
        let label = if label.trim().is_empty() {
            callback.as_str()
        } else {
            label.trim()
        };
        let callback = if callback.trim().is_empty() {
            label
        } else {
            callback.trim()
        };
        let lower = label.to_lowercase();
        let button_type = if lower.contains("拒绝") || lower.contains("deny") {
            "danger"
        } else if lower.contains("允许") || lower.contains("allow") {
            "primary"
        } else {
            "default"
        };
        columns.push(json!({
            "tag":"column","width":"weighted","weight":1,
            "elements":[{
                "tag":"button","type":button_type,
                "text":{"tag":"plain_text","content":label},
                "behaviors":[{"type":"callback","value":{"dw":callback}}]
            }]
        }));
    }
    for chunk in columns.chunks(3) {
        elements.push(json!({
            "tag":"column_set","flex_mode":"flow","columns":chunk
        }));
    }
    json!({
        "schema":"2.0",
        "header":{
            "template":feishu_header_template(title),
            "title":{"tag":"plain_text","content":title}
        },
        "body":{"elements":elements}
    })
}

fn build_progress_card(
    headline: &str,
    text_body: &str,
    tool_lines: &[String],
    actions: &[(String, String)],
) -> Value {
    let mut body = String::new();
    let headline = headline.trim();
    if !headline.is_empty() {
        body.push_str(&format!("**{headline}**\n\n"));
    }
    if !tool_lines.is_empty() {
        body.push_str(&tool_lines.join("\n"));
        body.push_str("\n\n");
    }
    if !text_body.trim().is_empty() {
        body.push_str(text_body.trim());
    }
    if body.trim().is_empty() {
        body.push_str("正在处理…");
    }
    build_interactive_card(headline, body.trim(), actions)
}

fn required_mark(required: bool) -> &'static str {
    if required {
        "（必填）"
    } else {
        ""
    }
}

fn pick_placeholder(field: &Value) -> String {
    if let Some(placeholder) = field
        .get("placeholder")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return placeholder.to_string();
    }
    if let Some(default) = field.get("default").filter(|value| !value.is_null()) {
        return default
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| default.to_string());
    }
    "请输入".into()
}

fn build_ask_form_card(title: &str, question: &str, fields: &[Value], submit_token: &str) -> Value {
    let title = title.trim();
    let title = if title.is_empty() {
        "需要你的确认"
    } else {
        title
    };
    let mut children: Vec<Value> = vec![];
    if !question.trim().is_empty() {
        children.push(json!({"tag":"markdown","content":question.trim()}));
    }
    for field in fields {
        let name = field
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if name.is_empty() {
            continue;
        }
        let label = field
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(name);
        let required = field
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        children.push(json!({
            "tag":"markdown",
            "content":format!("**{label}**{}", required_mark(required))
        }));
        let field_type = field
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("text")
            .to_lowercase();
        match field_type.as_str() {
            "select" => {
                let options: Vec<Value> = field
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|option| {
                                json!({
                                    "text":{"tag":"plain_text","content":option},
                                    "value":option
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                children.push(json!({
                    "tag":"select_static","name":name,"required":required,
                    "placeholder":{"tag":"plain_text","content":pick_placeholder(field)},
                    "options":options
                }));
            }
            "boolean" => {
                children.push(json!({
                    "tag":"select_static","name":name,"required":required,
                    "placeholder":{"tag":"plain_text","content":"是 / 否"},
                    "options":[
                        {"text":{"tag":"plain_text","content":"是"},"value":"是"},
                        {"text":{"tag":"plain_text","content":"否"},"value":"否"}
                    ]
                }));
            }
            _ => {
                let input_type = if field_type == "number" {
                    "number"
                } else {
                    "text"
                };
                let mut element = json!({
                    "tag":"input","name":name,"required":required,
                    "input_type":input_type,
                    "placeholder":{"tag":"plain_text","content":pick_placeholder(field)}
                });
                if let Some(default) = field.get("default").filter(|value| !value.is_null()) {
                    element["default_value"] = json!(default
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| default.to_string()));
                }
                children.push(element);
            }
        }
    }
    let submit_token = if submit_token.is_empty() {
        "submit"
    } else {
        submit_token
    };
    children.push(json!({
        "tag":"button","type":"primary",
        "text":{"tag":"plain_text","content":"提交"},
        "behaviors":[{"type":"callback","value":{"dw":submit_token}}],
        "form_action_type":"submit","name":"submit"
    }));
    json!({
        "schema":"2.0",
        "header":{
            "template":"blue",
            "title":{"tag":"plain_text","content":title}
        },
        "body":{"elements":[{"tag":"form","name":"ask_form","elements":children}]}
    })
}

fn validate_feishu_enabled(fs: &crate::channels::FeishuChannel) -> Result<(), String> {
    if fs.default_agent_id.trim().is_empty() {
        return Err("channels.feishu.default_agent_id required when enabled".into());
    }
    if fs.default_model_id.trim().is_empty() || !fs.default_model_id.contains('/') {
        return Err(
            "channels.feishu.default_model_id required when enabled (provider/model)".into(),
        );
    }
    if fs.project_id.trim().is_empty() {
        return Err("channels.feishu.project_id required when enabled".into());
    }
    if fs.app_id.trim().is_empty() || fs.app_secret.trim().is_empty() {
        return Err("channels.feishu.app_id/app_secret required when enabled".into());
    }
    Ok(())
}

fn feishu_domain_is_lark(domain: &str) -> bool {
    let value = domain.trim().to_lowercase();
    value == "lark"
        || value == "larksuite"
        || value.contains("larksuite.com")
        || value.contains("larkoffice.com")
}

#[derive(Default)]
struct FeishuTokenCache {
    token: String,
    expiry: Option<std::time::Instant>,
}

#[derive(Clone)]
struct FeishuClient {
    http: reqwest::Client,
    app_id: String,
    app_secret: String,
    origin: String,
    api_base: String,
    token: Arc<AsyncMutex<FeishuTokenCache>>,
}

impl FeishuClient {
    fn new(fs: &crate::channels::FeishuChannel) -> Self {
        let origin = std::env::var("WORK_FEISHU_API_ORIGIN")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| {
                if feishu_domain_is_lark(&fs.domain) {
                    "https://open.larksuite.com".to_string()
                } else {
                    "https://open.feishu.cn".to_string()
                }
            });
        let api_base = format!("{origin}/open-apis");
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            app_id: fs.app_id.trim().to_string(),
            app_secret: fs.app_secret.trim().to_string(),
            origin,
            api_base,
            token: Arc::new(AsyncMutex::new(FeishuTokenCache::default())),
        }
    }

    async fn tenant_token(&self) -> Result<String, String> {
        let mut cache = self.token.lock().await;
        if !cache.token.is_empty()
            && cache
                .expiry
                .is_some_and(|expiry| std::time::Instant::now() < expiry)
        {
            return Ok(cache.token.clone());
        }
        if self.app_id.is_empty() || self.app_secret.is_empty() {
            return Err("feishu: appId/appSecret required".into());
        }
        let url = format!("{}/auth/v3/tenant_access_token/internal", self.api_base);
        let response = self
            .http
            .post(&url)
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({
                "app_id": self.app_id,
                "app_secret": self.app_secret,
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let text = response.text().await.map_err(|error| error.to_string())?;
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        let msg = value.get("msg").and_then(Value::as_str).unwrap_or_default();
        let token = value
            .get("tenant_access_token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if code != 0 || token.is_empty() {
            return Err(format!("feishu token: code={code} msg={msg}"));
        }
        let expire = value
            .get("expire")
            .and_then(Value::as_i64)
            .filter(|value| *value > 0)
            .unwrap_or(7200);
        cache.token = token.clone();
        cache.expiry = Some(
            std::time::Instant::now()
                + Duration::from_secs((expire.saturating_sub(60)).max(1) as u64),
        );
        Ok(token)
    }

    async fn bootstrap_url(&self) -> Result<String, String> {
        let url = format!("{}/callback/ws/endpoint", self.origin);
        let response = self
            .http
            .post(&url)
            .header("locale", "zh")
            .header("Content-Type", "application/json")
            .json(&json!({
                "AppID": self.app_id,
                "AppSecret": self.app_secret,
                "ClientAssertion": "",
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu ws bootstrap: HTTP {status}: {text}"));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            let msg = value.get("msg").and_then(Value::as_str).unwrap_or_default();
            return Err(format!("feishu ws bootstrap: code={code} msg={msg}"));
        }
        let endpoint = value
            .pointer("/data/URL")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if endpoint.is_empty() {
            return Err("feishu ws bootstrap: endpoint is null".into());
        }
        Ok(endpoint)
    }

    async fn send_text(
        &self,
        receive_id: &str,
        receive_type: &str,
        text: &str,
    ) -> Result<Option<String>, String> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let token = self.tenant_token().await?;
        let content = json!({"text": text}).to_string();
        let url = format!(
            "{}/im/v1/messages?receive_id_type={receive_type}",
            self.api_base
        );
        let response = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({
                "receive_id": receive_id,
                "msg_type": "text",
                "content": content,
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu send: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            let msg = value.get("msg").and_then(Value::as_str).unwrap_or_default();
            return Err(format!("feishu send: code={code} msg={msg}"));
        }
        Ok(value
            .pointer("/data/message_id")
            .and_then(Value::as_str)
            .map(String::from))
    }

    async fn patch_text(&self, message_id: &str, text: &str) -> Result<(), String> {
        if message_id.trim().is_empty() {
            return Err("feishu update: message_id required".into());
        }
        let token = self.tenant_token().await?;
        let url = format!("{}/im/v1/messages/{message_id}", self.api_base);
        let content = json!({"text": text}).to_string();
        let response = self
            .http
            .patch(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({
                "msg_type": "text",
                "content": content,
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu update: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            let msg = value.get("msg").and_then(Value::as_str).unwrap_or_default();
            return Err(format!("feishu update: code={code} msg={msg}"));
        }
        Ok(())
    }

    async fn send_content(
        &self,
        receive_id: &str,
        receive_type: &str,
        msg_type: &str,
        content: &Value,
    ) -> Result<Option<String>, String> {
        let token = self.tenant_token().await?;
        let url = format!(
            "{}/im/v1/messages?receive_id_type={receive_type}",
            self.api_base
        );
        let response = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({
                "receive_id": receive_id,
                "msg_type": msg_type,
                "content": content.to_string(),
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu send: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            let msg = value.get("msg").and_then(Value::as_str).unwrap_or_default();
            return Err(format!("feishu send: code={code} msg={msg}"));
        }
        Ok(value
            .pointer("/data/message_id")
            .and_then(Value::as_str)
            .map(String::from))
    }

    async fn patch_content(
        &self,
        message_id: &str,
        msg_type: &str,
        content: &Value,
    ) -> Result<(), String> {
        if message_id.trim().is_empty() {
            return Err("feishu update: message_id required".into());
        }
        let token = self.tenant_token().await?;
        let url = format!("{}/im/v1/messages/{message_id}", self.api_base);
        let response = self
            .http
            .patch(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({
                "msg_type": msg_type,
                "content": content.to_string(),
            }))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu update: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            let msg = value.get("msg").and_then(Value::as_str).unwrap_or_default();
            return Err(format!("feishu update: code={code} msg={msg}"));
        }
        Ok(())
    }

    async fn send_card(
        &self,
        receive_id: &str,
        receive_type: &str,
        card: &Value,
    ) -> Result<Option<String>, String> {
        self.send_content(receive_id, receive_type, "interactive", card)
            .await
    }

    async fn patch_card(&self, message_id: &str, card: &Value) -> Result<(), String> {
        self.patch_content(message_id, "interactive", card).await
    }

    async fn download_resource(
        &self,
        message_id: &str,
        file_key: &str,
        resource_type: &str,
    ) -> Result<Vec<u8>, String> {
        if message_id.trim().is_empty() || file_key.trim().is_empty() {
            return Err("feishu download: message_id and file_key required".into());
        }
        let token = self.tenant_token().await?;
        let resource_type = if resource_type.trim().is_empty() {
            "file"
        } else {
            resource_type.trim()
        };
        let url = format!(
            "{}/im/v1/messages/{message_id}/resources/{file_key}?type={resource_type}",
            self.api_base
        );
        let response = self
            .http
            .get(&url)
            .header("Authorization", format!("Bearer {token}"))
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(format!("feishu download: HTTP {status}: {body}"));
        }
        if let Some(length) = response.content_length() {
            if length > 32 << 20 {
                return Err("feishu download exceeds 32 MiB".into());
            }
        }
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        if bytes.len() > 32 << 20 {
            return Err("feishu download exceeds 32 MiB".into());
        }
        Ok(bytes.to_vec())
    }
}

async fn run_feishu_bridge(
    config: ConfigManager,
    products: ProductManager,
    stop: CancellationToken,
    running: Arc<AtomicBool>,
) {
    running.store(true, Ordering::SeqCst);
    let mut backoff = Duration::from_secs(1);
    while !stop.is_cancelled() {
        let fs = match crate::channels::current_feishu_channel(&config) {
            Ok(fs) if fs.enabled => fs,
            _ => break,
        };
        if validate_feishu_enabled(&fs).is_err() {
            break;
        }
        let client = FeishuClient::new(&fs);
        let ws_url = match client.bootstrap_url().await {
            Ok(url) => url,
            Err(error) => {
                tracing::warn!(%error, "feishu ws bootstrap failed");
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        match tokio::time::timeout(Duration::from_secs(15), connect_async(&ws_url)).await {
            Ok(Ok((ws, _))) => {
                backoff = Duration::from_secs(1);
                let service_id = url_query_i32(&ws_url, "service_id");
                let result =
                    feishu_connection(ws, &client, &fs, &config, &products, &stop, service_id)
                        .await;
                if stop.is_cancelled() {
                    break;
                }
                match result {
                    Ok(()) => tracing::info!("feishu websocket exited"),
                    Err(error) => tracing::warn!(%error, "feishu websocket exited"),
                }
            }
            Ok(Err(error)) => tracing::warn!(%error, "feishu ws dial failed"),
            Err(_) => tracing::warn!("feishu ws dial timeout"),
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
    running.store(false, Ordering::SeqCst);
}

fn url_query_i32(url: &str, key: &str) -> i32 {
    let Some(query) = url.split_once('?').map(|(_, query)| query) else {
        return 0;
    };
    for pair in query.split('&') {
        if let Some((name, value)) = pair.split_once('=') {
            if name == key {
                return value.parse().unwrap_or(0);
            }
        }
    }
    0
}

async fn feishu_ws_send(sink: &Arc<AsyncMutex<WsSink>>, bytes: Vec<u8>) -> Result<(), String> {
    let mut guard = sink.lock().await;
    guard
        .send(Message::Binary(bytes.into()))
        .await
        .map_err(|error| format!("feishu ws send: {error}"))
}

async fn feishu_connection(
    ws: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    client: &FeishuClient,
    settings: &crate::channels::FeishuChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
    service: i32,
) -> Result<(), String> {
    let (sink, mut stream) = ws.split();
    let sink = Arc::new(AsyncMutex::new(sink));
    let heartbeat_stop = CancellationToken::new();
    let heartbeat = {
        let sink = sink.clone();
        let stop = stop.clone();
        let local_stop = heartbeat_stop.clone();
        tokio::spawn(async move {
            loop {
                let frame = FeishuFrame {
                    service,
                    method: 0,
                    headers: vec![FeishuHeader {
                        key: "type".into(),
                        value: "ping".into(),
                    }],
                    ..Default::default()
                };
                if feishu_ws_send(&sink, encode_feishu_frame(&frame))
                    .await
                    .is_err()
                {
                    return;
                }
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = local_stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(120)) => {}
                }
            }
        })
    };
    let result = read_feishu_ws(&mut stream, &sink, client, settings, config, products, stop).await;
    heartbeat_stop.cancel();
    drop(heartbeat);
    result
}

fn find_ask_form_fields(products: &ProductManager, ask_id: &str) -> Vec<Value> {
    let sessions = products.store().list_sessions().unwrap_or_default();
    for session in sessions {
        let Ok(events) = crate::product::session_presentation_events(products.agent(), &session.id)
        else {
            continue;
        };
        for event in events.iter().rev() {
            if event.kind == "ask_user.pending"
                && event.payload.get("askId").and_then(Value::as_str) == Some(ask_id)
            {
                return event
                    .payload
                    .get("formFields")
                    .or_else(|| event.payload.get("form_fields"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
        }
    }
    vec![]
}

fn format_form_answer(fields: &[Value], form_value: &Value) -> String {
    let Some(object) = form_value.as_object() else {
        return String::new();
    };
    let mut lines = vec![];
    for field in fields {
        let name = field
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if name.is_empty() {
            continue;
        }
        let Some(raw) = object.get(name) else {
            continue;
        };
        let label = field
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(name);
        let field_type = field
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut value = match raw {
            Value::String(text) => text.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if field_type == "boolean" {
            match value.trim().to_lowercase().as_str() {
                "true" | "1" | "yes" | "y" | "是" => value = "是".into(),
                "false" | "0" | "no" | "n" | "否" => value = "否".into(),
                _ => {}
            }
        }
        lines.push(format!("{label}: {}", value.trim()));
    }
    if lines.is_empty() {
        for (key, raw) in object {
            let value = match raw {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            lines.push(format!("{key}: {}", value.trim()));
        }
    }
    lines.join("\n")
}

async fn resolve_interaction_token(
    products: &ProductManager,
    channel_type: &str,
    account_id: &str,
    peer: &str,
    raw_token: &str,
    form_value: Option<&Value>,
) -> Option<String> {
    let (kind, id, opt) = decode_callback_token(raw_token)?;
    match kind.as_str() {
        "p" => {
            let (approved, scope) = match opt.trim().to_lowercase().as_str() {
                "session" | "2" => (true, "session"),
                "deny" | "reject" | "3" => (false, "once"),
                _ => (true, "once"),
            };
            if products
                .decide_approval_with_scope(&id, approved, scope)
                .is_ok()
            {
                products.mark_channel_prompt_resolved(&format!("permission:{id}"));
            }
            Some("已处理授权。".into())
        }
        "a" => {
            let answer = if !opt.is_empty() && opt != "form" {
                opt.clone()
            } else if let Some(form_value) = form_value {
                let fields = find_ask_form_fields(products, &id);
                let formatted = format_form_answer(&fields, form_value);
                if formatted.is_empty() {
                    raw_token.to_string()
                } else {
                    formatted
                }
            } else {
                raw_token.to_string()
            };
            if products.resolve_ask_user(&id, &answer).is_ok() {
                products.mark_channel_prompt_resolved(&format!("ask:{id}"));
            }
            Some("已收到。".into())
        }
        "j" => {
            if id.trim().is_empty() {
                return None;
            }
            let Ok(project) = products.store().project(&id) else {
                return Some(format!("项目不存在：{id}"));
            };
            if peer.trim().is_empty() {
                return None;
            }
            let existing = products
                .store()
                .channel_binding(channel_type, account_id, peer)
                .ok()
                .flatten();
            let mut meta = existing
                .as_ref()
                .map(|binding| binding.meta.clone())
                .unwrap_or_default();
            meta.insert("project_id".into(), project.id.clone());
            products
                .store()
                .upsert_channel_binding(&crate::product::ProductChannelBinding {
                    channel_type: channel_type.into(),
                    account_id: account_id.into(),
                    peer_id: peer.into(),
                    session_id: String::new(),
                    meta,
                    ..Default::default()
                })
                .ok()?;
            let name = if project.name.is_empty() {
                project.id
            } else {
                project.name
            };
            Some(format!(
                "已切换到项目「{name}」。下一条消息将在新会话中处理。"
            ))
        }
        _ => None,
    }
}

async fn handle_feishu_card_action(
    products: &ProductManager,
    settings: &crate::channels::FeishuChannel,
    client: &FeishuClient,
    event: &Value,
) -> Value {
    let action = event.pointer("/event/action");
    let raw_token = action
        .and_then(|action| action.get("value"))
        .and_then(|value| {
            value
                .get("dw")
                .and_then(Value::as_str)
                .or_else(|| value.get("action").and_then(Value::as_str))
        })
        .unwrap_or_default()
        .trim()
        .to_string();
    let form_value = action
        .and_then(|action| action.get("form_value"))
        .filter(|value| value.is_object())
        .cloned();
    let mut peer = event
        .pointer("/event/operator/open_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let chat_id = event
        .pointer("/event/context/open_chat_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if peer.is_empty() {
        peer = chat_id.clone();
    }
    let account_id = if settings.app_id.trim().is_empty() {
        "feishu-default".to_string()
    } else {
        settings.app_id.trim().to_string()
    };
    if let Some(ack) = resolve_interaction_token(
        products,
        "feishu",
        &account_id,
        &peer,
        &raw_token,
        form_value.as_ref(),
    )
    .await
    {
        if !chat_id.is_empty() {
            let _ = client.send_text(&chat_id, "chat_id", &ack).await;
        }
    }
    json!({"toast":{"type":"info","content":"已处理"}})
}

async fn read_feishu_ws(
    stream: &mut WsStream,
    sink: &Arc<AsyncMutex<WsSink>>,
    client: &FeishuClient,
    settings: &crate::channels::FeishuChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
) -> Result<(), String> {
    let mut chunks: std::collections::HashMap<String, Vec<Option<Vec<u8>>>> =
        std::collections::HashMap::new();
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        let next = tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(300), stream.next()) => result,
        };
        let message = match next {
            Err(_) => return Err("feishu ws read timeout".into()),
            Ok(None) => return Err("feishu ws read: connection closed".into()),
            Ok(Some(Err(error))) => return Err(format!("feishu ws read: {error}")),
            Ok(Some(Ok(message))) => message,
        };
        let bytes = match message {
            Message::Binary(bytes) => bytes.to_vec(),
            Message::Close(_) => return Err("feishu ws read: connection closed".into()),
            _ => continue,
        };
        let Some(frame) = decode_feishu_frame(&bytes) else {
            continue;
        };
        if frame.method == 0 {
            if frame.header("type") == Some("pong") {
                if let Some(payload) = &frame.payload {
                    if let Ok(_config) = serde_json::from_slice::<Value>(payload) {
                        // Server-pushed client config (ping/reconnect tuning) is accepted.
                    }
                }
            }
            continue;
        }
        if frame.method != 1 {
            continue;
        }
        let frame_type = frame.header("type").unwrap_or_default().to_string();
        let message_id = frame.header("message_id").unwrap_or_default().to_string();
        let sum = frame
            .header("sum")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(1);
        let seq = frame
            .header("seq")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let payload = frame.payload.clone().unwrap_or_default();
        let payload = if sum > 1 && !message_id.is_empty() {
            let entry = chunks
                .entry(message_id.clone())
                .or_insert_with(|| vec![None; sum]);
            if entry.len() < sum {
                entry.resize(sum, None);
            }
            if seq < entry.len() {
                entry[seq] = Some(payload);
            }
            if entry.iter().any(Option::is_none) {
                continue;
            }
            let combined = entry.iter().flatten().fold(Vec::new(), |mut acc, part| {
                acc.extend_from_slice(part);
                acc
            });
            chunks.remove(&message_id);
            combined
        } else {
            payload
        };
        if frame_type != "event" {
            continue;
        }
        let event: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
        let event_type = event
            .pointer("/header/event_type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut card_response: Option<Value> = None;
        if event_type == "card.action.trigger" {
            card_response =
                Some(handle_feishu_card_action(products, settings, client, &event).await);
        } else if event_type == "im.message.receive_v1" {
            if let Some(inbound) = feishu_inbound(settings, &event) {
                let rich_progress = settings.rich_progress.unwrap_or(true);
                let client = client.clone();
                let config = config.clone();
                let products = products.clone();
                tokio::spawn(async move {
                    let mut inbound = inbound;
                    for media in &mut inbound.media {
                        if !media.path.is_empty() || media.key.is_empty() {
                            continue;
                        }
                        let resource_type = if media.kind == "image" {
                            "image"
                        } else {
                            "file"
                        };
                        if let Ok(bytes) = client
                            .download_resource(&inbound.message_id, &media.key, resource_type)
                            .await
                        {
                            if let Ok(path) = save_channel_media(
                                "feishu",
                                &inbound.account_id,
                                &inbound.message_id,
                                &media.name,
                                &bytes,
                            ) {
                                media.path = path;
                            }
                        }
                    }
                    let (receive_id, receive_type) = feishu_target(&inbound);
                    let placeholder_id = Arc::new(AsyncMutex::new(None));
                    let started = Arc::new(AtomicBool::new(false));
                    let notifier = FeishuChannelNotifier {
                        client: client.clone(),
                        receive_id: receive_id.clone(),
                        receive_type: receive_type.clone(),
                        placeholder_id: placeholder_id.clone(),
                        rich_progress,
                        progress_body: Arc::new(AsyncMutex::new(
                            CHANNEL_PROCESSING_MESSAGE.to_string(),
                        )),
                        started: started.clone(),
                    };
                    let (reply, failed) = match process_inbound(
                        &products,
                        &config,
                        &inbound,
                        Some(&notifier),
                    )
                    .await
                    {
                        Ok(reply) => (reply, false),
                        Err(error) => (format!("处理消息时出错：{error}"), true),
                    };
                    if !started.load(Ordering::SeqCst) {
                        if reply.trim().is_empty() {
                            return;
                        }
                        if let Err(error) = client
                            .send_text(&receive_id, &receive_type, reply.trim())
                            .await
                        {
                            tracing::warn!(%error, "feishu quick reply failed");
                        }
                        return;
                    }
                    let placeholder = placeholder_id.lock().await.clone();
                    let text = if reply.trim().is_empty() {
                        "（无文本回复）".to_string()
                    } else {
                        reply.trim().to_string()
                    };
                    if rich_progress {
                        let card = build_progress_card(
                            if failed { "失败" } else { "已完成" },
                            &text,
                            &[],
                            &[],
                        );
                        if let Some(message_id) = &placeholder {
                            if client.patch_card(message_id, &card).await.is_ok() {
                                return;
                            }
                        }
                        if client
                            .send_card(&receive_id, &receive_type, &card)
                            .await
                            .is_ok()
                        {
                            return;
                        }
                    } else if let Some(message_id) = &placeholder {
                        if client.patch_text(message_id, &text).await.is_ok() {
                            return;
                        }
                    }
                    if let Err(error) = client.send_text(&receive_id, &receive_type, &text).await {
                        tracing::warn!(%error, "feishu send reply failed");
                    }
                });
            }
        }
        let ack_payload = if let Some(card_response) = card_response {
            let encoded = BASE64.encode(serde_json::to_vec(&card_response).unwrap_or_default());
            json!({"code":200,"headers":null,"data":encoded})
        } else {
            json!({"code":200,"headers":null,"data":null})
        };
        let mut response = frame;
        response.set_header("biz_rt", "0");
        response.payload = Some(ack_payload.to_string().into_bytes());
        let encoded = encode_feishu_frame(&response);
        feishu_ws_send(sink, encoded).await?;
    }
}

fn feishu_target(message: &InboundMessage) -> (String, String) {
    let receive_type = message
        .meta
        .get("receive_type")
        .cloned()
        .unwrap_or_else(|| "chat_id".to_string());
    let receive_id = message
        .meta
        .get("receive_id")
        .cloned()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            if !message.chat_id.trim().is_empty() {
                Some(message.chat_id.clone())
            } else if !message.peer_id.trim().is_empty() {
                Some(message.peer_id.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    if receive_id == message.peer_id
        && message
            .meta
            .get("receive_id")
            .map(|value| value.trim().is_empty())
            .unwrap_or(true)
        && message.chat_id.trim().is_empty()
    {
        return (receive_id, "open_id".to_string());
    }
    (receive_id, receive_type)
}

fn feishu_inbound(
    settings: &crate::channels::FeishuChannel,
    event: &Value,
) -> Option<InboundMessage> {
    let message = event.pointer("/event/message")?;
    let msg_type = message
        .get("message_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let raw_content = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let content_json = serde_json::from_str::<Value>(raw_content).unwrap_or_else(|_| Value::Null);
    let mut media: Vec<InboundMedia> = vec![];
    let text = match msg_type {
        "text" => content_json
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(String::from)
            .unwrap_or_default(),
        "image" => {
            if let Some(key) = content_json
                .get("image_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                media.push(InboundMedia {
                    kind: "image".into(),
                    name: format!("{key}.png"),
                    mime_type: "image/png".into(),
                    path: String::new(),
                    key: key.to_string(),
                    url: String::new(),
                    aes_key: String::new(),
                });
            }
            String::new()
        }
        "file" | "audio" | "media" => {
            if let Some(key) = content_json
                .get("file_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                let name = content_json
                    .get("file_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(key)
                    .to_string();
                media.push(InboundMedia {
                    kind: if msg_type == "audio" {
                        "audio".into()
                    } else {
                        "file".into()
                    },
                    name,
                    mime_type: String::new(),
                    path: String::new(),
                    key: key.to_string(),
                    url: String::new(),
                    aes_key: String::new(),
                });
            }
            String::new()
        }
        _ => return None,
    };
    if text.is_empty() && media.is_empty() {
        return None;
    }
    let peer = event
        .pointer("/event/sender/sender_id/open_id")
        .and_then(Value::as_str)
        .or_else(|| {
            event
                .pointer("/event/sender/sender_id/user_id")
                .and_then(Value::as_str)
        })
        .unwrap_or_default()
        .trim()
        .to_string();
    let chat_id = message
        .get("chat_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let message_id = message
        .get("message_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut peer = peer;
    if peer.is_empty() {
        peer = chat_id.clone();
    }
    if peer.is_empty() && chat_id.is_empty() {
        return None;
    }
    let account_id = if settings.app_id.trim().is_empty() {
        "feishu-default".to_string()
    } else {
        settings.app_id.trim().to_string()
    };
    let mut meta = BTreeMap::new();
    meta.insert("chat_id".into(), chat_id.clone());
    meta.insert("message_id".into(), message_id.clone());
    meta.insert("receive_id".into(), chat_id.clone());
    meta.insert("receive_type".into(), "chat_id".into());
    Some(InboundMessage {
        channel_type: "feishu".into(),
        account_id,
        peer_id: peer,
        chat_id,
        text,
        message_id,
        meta,
        media,
    })
}

// ===================== Weixin iLink runtime =====================

const WEIXIN_DEFAULT_BASE_URL: &str = "https://ilinkai.weixin.qq.com";
const WEIXIN_APP_ID: &str = "bot";
const WEIXIN_CHANNEL_VERSION: &str = "2.4.3";
const WEIXIN_BOT_AGENT: &str = "DanmoWork/1.0.0";

fn weixin_default_base_url() -> String {
    std::env::var("WORK_WEIXIN_API_BASE")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| WEIXIN_DEFAULT_BASE_URL.to_string())
}

fn weixin_account_base_url(account: &crate::product::ProductWeixinAccount) -> String {
    let value = account.base_url.trim().trim_end_matches('/');
    if value.is_empty() {
        weixin_default_base_url()
    } else {
        value.to_string()
    }
}

fn weixin_normalize_account_id(raw: &str) -> String {
    raw.trim().replace(['@', '/', '\\', ':'], "_")
}

fn hex_decode(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}

fn decode_weixin_aes_key(spec: &str) -> Result<[u8; 16], String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("ilink aes: empty key".into());
    }
    if spec.len() == 32 {
        if let Some(bytes) = hex_decode(spec) {
            if bytes.len() == 16 {
                let mut key = [0u8; 16];
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
    }
    let raw = BASE64
        .decode(spec)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(spec))
        .map_err(|error| format!("ilink aes: decode key: {error}"))?;
    if raw.len() == 16 {
        let mut key = [0u8; 16];
        key.copy_from_slice(&raw);
        return Ok(key);
    }
    if raw.len() == 32 {
        if let Ok(text) = std::str::from_utf8(&raw) {
            if let Some(bytes) = hex_decode(text) {
                if bytes.len() == 16 {
                    let mut key = [0u8; 16];
                    key.copy_from_slice(&bytes);
                    return Ok(key);
                }
            }
        }
    }
    Err(format!("ilink aes: unsupported key length {}", raw.len()))
}

fn decrypt_weixin_aes_128_ecb(ciphertext: &[u8], key_spec: &str) -> Result<Vec<u8>, String> {
    use aes::cipher::{BlockDecrypt, KeyInit};
    let key = decode_weixin_aes_key(key_spec)?;
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(format!(
            "ilink aes: invalid ciphertext length {}",
            ciphertext.len()
        ));
    }
    let cipher = aes::Aes128::new_from_slice(&key).map_err(|error| error.to_string())?;
    let mut plain = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.as_chunks::<16>().0 {
        let mut block = aes::cipher::generic_array::GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        plain.extend_from_slice(&block);
    }
    let pad = *plain
        .last()
        .ok_or_else(|| "ilink aes: empty plaintext".to_string())? as usize;
    if pad == 0 || pad > 16 || pad > plain.len() {
        return Err("ilink aes: bad pkcs7 padding".into());
    }
    if !plain[plain.len() - pad..]
        .iter()
        .all(|byte| *byte as usize == pad)
    {
        return Err("ilink aes: bad pkcs7 padding".into());
    }
    plain.truncate(plain.len() - pad);
    Ok(plain)
}

fn collect_weixin_media(message: &Value) -> Vec<InboundMedia> {
    let Some(items) = message.get("item_list").and_then(Value::as_array) else {
        return vec![];
    };
    let mut out = vec![];
    for item in items {
        let item_type = item.get("type").and_then(Value::as_i64).unwrap_or(0);
        match item_type {
            2 => {
                let Some(image) = item.get("image_item") else {
                    continue;
                };
                let encrypt_param = image
                    .pointer("/media/encrypt_query_param")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if encrypt_param.is_empty() {
                    continue;
                }
                let aes_key = image
                    .get("aeskey")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .or_else(|| {
                        image
                            .pointer("/media/aes_key")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                    })
                    .unwrap_or_default()
                    .to_string();
                out.push(InboundMedia {
                    kind: "image".into(),
                    name: "image.jpg".into(),
                    mime_type: "image/jpeg".into(),
                    key: encrypt_param,
                    aes_key,
                    ..Default::default()
                });
            }
            4 => {
                let Some(file) = item.get("file_item") else {
                    continue;
                };
                let encrypt_param = file
                    .pointer("/media/encrypt_query_param")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if encrypt_param.is_empty() {
                    continue;
                }
                let name = file
                    .get("file_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("file.bin")
                    .to_string();
                let aes_key = file
                    .pointer("/media/aes_key")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                out.push(InboundMedia {
                    kind: "file".into(),
                    name,
                    key: encrypt_param,
                    aes_key,
                    ..Default::default()
                });
            }
            3 => {
                let Some(voice) = item.get("voice_item") else {
                    continue;
                };
                if voice
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|value| !value.is_empty())
                {
                    continue;
                }
                let encrypt_param = voice
                    .pointer("/media/encrypt_query_param")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if encrypt_param.is_empty() {
                    continue;
                }
                out.push(InboundMedia {
                    kind: "audio".into(),
                    name: "voice.silk".into(),
                    mime_type: "audio/silk".into(),
                    key: encrypt_param,
                    aes_key: voice
                        .pointer("/media/aes_key")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    ..Default::default()
                });
            }
            5 => {
                let Some(video) = item.get("video_item") else {
                    continue;
                };
                let encrypt_param = video
                    .pointer("/media/encrypt_query_param")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if encrypt_param.is_empty() {
                    continue;
                }
                out.push(InboundMedia {
                    kind: "video".into(),
                    name: "video.mp4".into(),
                    mime_type: "video/mp4".into(),
                    key: encrypt_param,
                    aes_key: video
                        .pointer("/media/aes_key")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    ..Default::default()
                });
            }
            _ => {}
        }
    }
    out
}

fn weixin_client_version() -> i32 {
    (2 << 16) | (4 << 8) | 3
}

fn weixin_uin() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(1);
    let value = (nanos ^ (nanos >> 32)) as u32;
    BASE64.encode(value.to_string())
}

fn weixin_base_info() -> Value {
    json!({
        "channel_version": WEIXIN_CHANNEL_VERSION,
        "bot_agent": WEIXIN_BOT_AGENT,
    })
}

#[derive(Clone)]
struct WeixinClient {
    http: reqwest::Client,
}

impl WeixinClient {
    fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
        }
    }

    fn common_headers(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        builder.header("iLink-App-Id", WEIXIN_APP_ID).header(
            "iLink-App-ClientVersion",
            weixin_client_version().to_string(),
        )
    }

    fn auth_headers(
        &self,
        builder: reqwest::RequestBuilder,
        token: &str,
    ) -> reqwest::RequestBuilder {
        let mut builder = self
            .common_headers(builder)
            .header("Content-Type", "application/json")
            .header("AuthorizationType", "ilink_bot_token")
            .header("X-WECHAT-UIN", weixin_uin());
        if !token.trim().is_empty() {
            builder = builder.header("Authorization", format!("Bearer {}", token.trim()));
        }
        builder
    }

    fn endpoint(base: &str, endpoint: &str) -> String {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            endpoint.trim_start_matches('/')
        )
    }

    async fn get_bot_qrcode(
        &self,
        bot_type: &str,
        local_tokens: &[String],
    ) -> Result<Value, String> {
        let base = weixin_default_base_url();
        let url = Self::endpoint(&base, "ilink/bot/get_bot_qrcode");
        let bot_type = if bot_type.trim().is_empty() {
            "3"
        } else {
            bot_type.trim()
        };
        let response = self
            .common_headers(self.http.get(&url).query(&[("bot_type", bot_type)]))
            .timeout(Duration::from_secs(15))
            .send()
            .await;
        let value = match response {
            Ok(response) if response.status().is_success() => response
                .json::<Value>()
                .await
                .map_err(|error| format!("解析微信二维码响应失败: {error}"))?,
            _ => {
                let response = self
                    .auth_headers(self.http.post(&url), "")
                    .query(&[("bot_type", bot_type)])
                    .json(&json!({"local_token_list": local_tokens}))
                    .timeout(Duration::from_secs(15))
                    .send()
                    .await
                    .map_err(|error| format!("获取微信二维码失败: {error}"))?;
                let status = response.status();
                let text = response.text().await.map_err(|error| error.to_string())?;
                if !status.is_success() {
                    return Err(format!("获取微信二维码失败: HTTP {status}: {text}"));
                }
                serde_json::from_str(&text)
                    .map_err(|error| format!("解析微信二维码响应失败: {error}"))?
            }
        };
        let code = value
            .get("qrcode")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let img = value
            .get("qrcode_img_content")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if code.is_empty() && img.is_empty() {
            return Err("微信服务器未返回二维码".into());
        }
        Ok(value)
    }

    async fn get_qrcode_status(
        &self,
        base: &str,
        qrcode: &str,
        verify_code: &str,
    ) -> Result<Value, String> {
        let url = Self::endpoint(base, "ilink/bot/get_qrcode_status");
        let mut query = vec![("qrcode", qrcode.to_string())];
        if !verify_code.trim().is_empty() {
            query.push(("verify_code", verify_code.trim().to_string()));
        }
        let response = self
            .common_headers(self.http.get(&url).query(&query))
            .timeout(Duration::from_secs(35))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("ilink get_qrcode_status: HTTP {status}: {text}"));
        }
        serde_json::from_str(&text).map_err(|error| error.to_string())
    }

    async fn get_updates(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
        sync_buf: &str,
        timeout_ms: i64,
    ) -> Result<Value, String> {
        let timeout_ms = if timeout_ms <= 0 { 35000 } else { timeout_ms };
        let url = Self::endpoint(base, "ilink/bot/getupdates");
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&json!({
                "get_updates_buf": sync_buf,
                "base_info": weixin_base_info(),
            }))
            .timeout(Duration::from_millis((timeout_ms + 2000) as u64))
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) if error.is_timeout() => {
                return Ok(json!({
                    "ret": 0,
                    "msgs": [],
                    "get_updates_buf": sync_buf,
                }));
            }
            Err(error) => return Err(error.to_string()),
        };
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("ilink getupdates: HTTP {status}: {text}"));
        }
        serde_json::from_str(&text).map_err(|error| error.to_string())
    }

    async fn download_media(&self, encrypt_query_param: &str) -> Result<Vec<u8>, String> {
        let param = encrypt_query_param.trim();
        if param.is_empty() {
            return Err("ilink media: missing encrypt_query_param".into());
        }
        let cdn = std::env::var("WORK_WEIXIN_CDN_BASE")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "https://novac2c.cdn.weixin.qq.com/c2c".to_string());
        let url = format!("{cdn}/download");
        let response = self
            .http
            .get(&url)
            .query(&[("encrypted_query_param", param)])
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("ilink cdn download HTTP {status}"));
        }
        if let Some(length) = response.content_length() {
            if length > 32 << 20 {
                return Err("ilink media exceeds 32 MiB".into());
            }
        }
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        if bytes.len() > 32 << 20 {
            return Err("ilink media exceeds 32 MiB".into());
        }
        Ok(bytes.to_vec())
    }

    async fn send_text(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
        to: &str,
        text: &str,
        context_token: &str,
    ) -> Result<(), String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let url = Self::endpoint(base, "ilink/bot/sendmessage");
        let payload = json!({
            "msg": {
                "from_user_id": "",
                "to_user_id": to,
                "client_id": format!("dq-weixin-{nanos}"),
                "message_type": 2,
                "message_state": 2,
                "item_list": [{
                    "type": 1,
                    "text_item": {"text": text},
                }],
                "context_token": context_token,
            },
            "base_info": weixin_base_info(),
        });
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&payload)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(format!("ilink sendmessage: HTTP {status}: {body}"));
        }
        Ok(())
    }

    async fn notify_start(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
    ) -> Result<(), String> {
        let url = Self::endpoint(base, "ilink/bot/msg/notifystart");
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&json!({"base_info": weixin_base_info()}))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("ilink notifystart: HTTP {}", response.status()));
        }
        Ok(())
    }

    async fn notify_stop(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
    ) -> Result<(), String> {
        let url = Self::endpoint(base, "ilink/bot/msg/notifystop");
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&json!({"base_info": weixin_base_info()}))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("ilink notifystop: HTTP {}", response.status()));
        }
        Ok(())
    }
}

fn qr_png_data_url(payload: &str) -> Result<String, String> {
    let code = qrcodegen::QrCode::encode_text(payload, qrcodegen::QrCodeEcc::Medium)
        .map_err(|error| format!("生成二维码图片失败: {error}"))?;
    let size = code.size();
    let border = 4i32;
    let dimension = (size + border * 2) as u32;
    let mut image = image::GrayImage::from_pixel(dimension, dimension, image::Luma([255u8]));
    for y in 0..size {
        for x in 0..size {
            if code.get_module(x, y) {
                image.put_pixel((x + border) as u32, (y + border) as u32, image::Luma([0u8]));
            }
        }
    }
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageLuma8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|error| format!("生成二维码图片失败: {error}"))?;
    Ok(format!(
        "data:image/png;base64,{}",
        BASE64.encode(cursor.into_inner())
    ))
}

impl ChannelRuntime {
    pub(crate) async fn weixin_status(&self, state: &AppState) -> Result<Value, crate::ApiError> {
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "weixin bridge unavailable".to_string(),
            )
        })?;
        let config = state.config.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "config unavailable".to_string(),
            )
        })?;
        let wx =
            crate::channels::current_weixin_channel(&config).map_err(crate::ApiError::internal)?;
        let mut accounts = products
            .store()
            .list_weixin_accounts()
            .map_err(|error| crate::ApiError::internal(error.to_string()))?;
        for account in &mut accounts {
            account.token.clear();
        }
        let count = products
            .store()
            .count_weixin_bindings()
            .map_err(|error| crate::ApiError::internal(error.to_string()))?;
        let mut status = serde_json::Map::new();
        status.insert("enabled".into(), json!(wx.enabled));
        status.insert("running".into(), json!(self.weixin_running()));
        if !wx.default_agent_id.is_empty() {
            status.insert("defaultAgentId".into(), json!(wx.default_agent_id));
        }
        if !wx.default_model_id.is_empty() {
            status.insert("defaultModelId".into(), json!(wx.default_model_id));
        }
        status.insert("autoApprove".into(), json!(wx.auto_approve));
        status.insert("accounts".into(), json!(accounts));
        status.insert("bindingCount".into(), json!(count));
        Ok(Value::Object(status))
    }

    pub(crate) async fn weixin_bindings(&self, state: &AppState) -> Result<Value, crate::ApiError> {
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "weixin bridge unavailable".to_string(),
            )
        })?;
        let bindings = products
            .store()
            .list_weixin_bindings()
            .map_err(|error| crate::ApiError::internal(error.to_string()))?;
        serde_json::to_value(bindings).map_err(|error| crate::ApiError::internal(error.to_string()))
    }

    pub(crate) async fn weixin_start_login(
        &self,
        state: &AppState,
        project_id: &str,
    ) -> Result<Value, crate::ApiError> {
        let project_id = project_id.trim();
        if project_id.is_empty() {
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                "请先选择要关联的项目".to_string(),
            ));
        }
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "项目服务不可用".to_string(),
            )
        })?;
        if let Err(error) = products.store().project(project_id) {
            let detail = match error {
                crate::product::ProductError::NotFound(_) => "record not found".to_string(),
                other => other.to_string(),
            };
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                format!("项目不存在或无法读取（{project_id}）: {detail}"),
            ));
        }
        let accounts = products
            .store()
            .list_weixin_accounts()
            .map_err(|error| crate::ApiError::internal(error.to_string()))?;
        let mut tokens: Vec<String> = vec![];
        for account in accounts.iter().rev() {
            if tokens.len() >= 10 {
                break;
            }
            if !account.token.trim().is_empty() {
                tokens.push(account.token.trim().to_string());
            }
        }
        let client = WeixinClient::new();
        let qr = client
            .get_bot_qrcode("3", &tokens)
            .await
            .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?;
        let qr_code = qr
            .get("qrcode")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let qr_img = qr
            .get("qrcode_img_content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if qr_code.is_empty() || qr_img.is_empty() {
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                "服务器未返回二维码".to_string(),
            ));
        }
        let qr_image = if qr_img.starts_with("data:image/") {
            qr_img.clone()
        } else {
            let payload = if !qr_img.is_empty() {
                qr_img.as_str()
            } else {
                qr_code.as_str()
            };
            qr_png_data_url(payload)
                .map_err(|error| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error))?
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let session_key = format!("wxlogin-{nanos}");
        let base_url = weixin_default_base_url();
        if let Ok(mut logins) = self.weixin_logins.lock() {
            logins.insert(
                session_key.clone(),
                WeixinLoginSession {
                    qr_code,
                    project_id: project_id.to_string(),
                    started_at: std::time::Instant::now(),
                    base_url,
                },
            );
        }
        Ok(json!({
            "sessionKey": session_key,
            "qrcodeUrl": qr_image,
        }))
    }

    pub(crate) async fn weixin_wait_login(
        &self,
        state: &AppState,
        session_key: &str,
        verify_code: &str,
        timeout_ms: i64,
    ) -> Result<Value, crate::ApiError> {
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "weixin bridge unavailable".to_string(),
            )
        })?;
        let login = self
            .weixin_logins
            .lock()
            .ok()
            .and_then(|logins| logins.get(session_key).cloned());
        let Some(mut login) = login else {
            return Ok(json!({
                "connected": false,
                "message": "当前没有进行中的登录，请先发起登录。",
            }));
        };
        if login.started_at.elapsed() > Duration::from_secs(300) {
            if let Ok(mut logins) = self.weixin_logins.lock() {
                logins.remove(session_key);
            }
            return Ok(json!({
                "connected": false,
                "message": "二维码已过期，请重新生成。",
            }));
        }
        let timeout_ms = if timeout_ms <= 0 { 120_000 } else { timeout_ms };
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms as u64);
        let client = WeixinClient::new();
        while tokio::time::Instant::now() < deadline {
            let status = match client
                .get_qrcode_status(&login.base_url, &login.qr_code, verify_code)
                .await
            {
                Ok(value) => value,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
            };
            let status_text = status
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match status_text {
                "wait" | "scaned" => {}
                "need_verifycode" => {
                    return Ok(json!({
                        "connected": false,
                        "needsVerifyCode": true,
                        "message": "请输入手机微信显示的验证码。",
                    }));
                }
                "expired" => {
                    if let Ok(mut logins) = self.weixin_logins.lock() {
                        logins.remove(session_key);
                    }
                    return Ok(json!({
                        "connected": false,
                        "message": "二维码已过期，请重新生成。",
                    }));
                }
                "verify_code_blocked" => {
                    if let Ok(mut logins) = self.weixin_logins.lock() {
                        logins.remove(session_key);
                    }
                    return Ok(json!({
                        "connected": false,
                        "message": "多次输入错误，连接流程已停止。",
                    }));
                }
                "binded_redirect" => {
                    if let Ok(mut logins) = self.weixin_logins.lock() {
                        logins.remove(session_key);
                    }
                    return Ok(json!({
                        "connected": true,
                        "alreadyConnected": true,
                        "message": "已连接过此应用，无需重复连接。",
                    }));
                }
                "scaned_but_redirect" => {
                    if let Some(host) = status
                        .get("redirect_host")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        login.base_url = format!("https://{host}");
                        if let Ok(mut logins) = self.weixin_logins.lock() {
                            if let Some(existing) = logins.get_mut(session_key) {
                                existing.base_url = login.base_url.clone();
                            }
                        }
                    }
                }
                "confirmed" => {
                    let account_id = weixin_normalize_account_id(
                        status
                            .get("ilink_bot_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    );
                    let token = status
                        .get("bot_token")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    if account_id.is_empty() || token.is_empty() {
                        if let Ok(mut logins) = self.weixin_logins.lock() {
                            logins.remove(session_key);
                        }
                        return Ok(json!({
                            "connected": false,
                            "message": "登录失败：服务器未返回完整账号信息。",
                        }));
                    }
                    let base_url = status
                        .get("baseurl")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(String::from)
                        .unwrap_or_else(weixin_default_base_url);
                    let user_id = status
                        .get("ilink_user_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let existing = products
                        .store()
                        .weixin_account(&account_id)
                        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
                    let timestamp = crate::product::now();
                    let project_id = if login.project_id.trim().is_empty() {
                        existing
                            .as_ref()
                            .map(|value| value.project_id.clone())
                            .unwrap_or_default()
                    } else {
                        login.project_id.trim().to_string()
                    };
                    let account = crate::product::ProductWeixinAccount {
                        account_id: account_id.clone(),
                        token,
                        base_url,
                        user_id: user_id.clone(),
                        project_id: project_id.clone(),
                        sync_buf: existing
                            .as_ref()
                            .map(|value| value.sync_buf.clone())
                            .unwrap_or_default(),
                        created_at: existing
                            .as_ref()
                            .map(|value| value.created_at.clone())
                            .unwrap_or_else(|| timestamp.clone()),
                        updated_at: timestamp,
                    };
                    products
                        .store()
                        .upsert_weixin_account(&account)
                        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
                    if let Ok(mut logins) = self.weixin_logins.lock() {
                        logins.remove(session_key);
                    }
                    let mut message = self.activate_after_login(state).await;
                    if message.is_empty() {
                        message = "已添加微信账号并绑定项目。可在微信中给机器人发消息。".into();
                    }
                    return Ok(json!({
                        "connected": true,
                        "accountId": account_id,
                        "userId": user_id,
                        "projectId": project_id,
                        "message": message,
                    }));
                }
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(json!({
            "connected": false,
            "message": "等待扫码超时，请重试。",
        }))
    }

    async fn activate_after_login(&self, state: &AppState) -> String {
        let Ok(config) = state
            .config
            .clone()
            .ok_or_else(String::new)
            .and_then(|config| {
                crate::channels::current_weixin_channel(&config).map_err(|_| String::new())
            })
        else {
            return "已添加微信账号。请在设置中选择 Agent 与模型并启用通道。".into();
        };
        let wx = config;
        if wx.enabled && !wx.default_agent_id.trim().is_empty() && wx.default_model_id.contains('/')
        {
            match self.sync_weixin(state).await {
                Ok(()) => String::new(),
                Err(error) => format!("已添加微信账号，但启动 Bridge 失败：{}", error.message),
            }
        } else {
            "已添加微信账号。请在设置 → 微信中选择默认 Agent 与模型并启用通道。".into()
        }
    }

    pub(crate) async fn weixin_logout(
        &self,
        state: &AppState,
        account_id: &str,
    ) -> Result<(), crate::ApiError> {
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "weixin bridge unavailable".to_string(),
            )
        })?;
        let client = WeixinClient::new();
        let accounts = if account_id.trim().is_empty() {
            products
                .store()
                .list_weixin_accounts()
                .map_err(|error| crate::ApiError::internal(error.to_string()))?
        } else {
            let account = products
                .store()
                .weixin_account(account_id.trim())
                .map_err(|error| {
                    crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
                })?
                .ok_or_else(|| {
                    crate::ApiError::new(
                        axum::http::StatusCode::BAD_REQUEST,
                        "record not found".to_string(),
                    )
                })?;
            vec![account]
        };
        for account in accounts {
            if !account.token.trim().is_empty() {
                let base = weixin_account_base_url(&account);
                let _ = client.notify_stop(&account, &base).await;
            }
            products
                .store()
                .delete_weixin_bindings_by_account(&account.account_id)
                .map_err(|error| crate::ApiError::internal(error.to_string()))?;
            products
                .store()
                .delete_weixin_account(&account.account_id)
                .map_err(|error| crate::ApiError::internal(error.to_string()))?;
        }
        let was_running = self.weixin_running();
        self.stop_weixin();
        if was_running {
            let config = state.config.clone();
            if let Some(config) = config {
                if crate::channels::current_weixin_channel(&config)
                    .map(|wx| wx.enabled)
                    .unwrap_or(false)
                {
                    let _ = self.sync_weixin(state).await;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn weixin_update_account(
        &self,
        state: &AppState,
        account_id: &str,
        project_id: &str,
    ) -> Result<Value, crate::ApiError> {
        let products = state.products.clone().ok_or_else(|| {
            crate::ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "weixin bridge unavailable".to_string(),
            )
        })?;
        let mut account = products
            .store()
            .weixin_account(account_id)
            .map_err(|error| {
                crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, error.to_string())
            })?
            .ok_or_else(|| {
                crate::ApiError::new(
                    axum::http::StatusCode::BAD_REQUEST,
                    "record not found".to_string(),
                )
            })?;
        let project_id = project_id.trim();
        if !project_id.is_empty() && products.store().project(project_id).is_err() {
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                format!("项目不存在：{project_id}"),
            ));
        }
        products
            .store()
            .update_weixin_project(account_id, project_id)
            .map_err(|error| crate::ApiError::internal(error.to_string()))?;
        account.project_id = project_id.to_string();
        account.token.clear();
        serde_json::to_value(&account).map_err(|error| crate::ApiError::internal(error.to_string()))
    }
}

async fn run_weixin_bridge(
    config: ConfigManager,
    products: ProductManager,
    stop: CancellationToken,
    running: Arc<AtomicBool>,
) {
    running.store(true, Ordering::SeqCst);
    if let Ok(accounts) = products.store().list_weixin_accounts() {
        for account in accounts {
            if account.token.trim().is_empty() {
                continue;
            }
            let config = config.clone();
            let products = products.clone();
            let stop = stop.clone();
            tokio::spawn(async move {
                monitor_weixin_account(config, products, account, stop).await;
            });
        }
    }
    stop.cancelled().await;
    running.store(false, Ordering::SeqCst);
}

fn weixin_message_text(message: &Value) -> String {
    let Some(items) = message.get("item_list").and_then(Value::as_array) else {
        return String::new();
    };
    for item in items {
        let item_type = item.get("type").and_then(Value::as_i64).unwrap_or(0);
        if item_type == 1 {
            if let Some(text) = item
                .pointer("/text_item/text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                return text.to_string();
            }
        } else if item_type == 3 {
            if let Some(text) = item
                .pointer("/voice_item/text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                return text.to_string();
            }
        }
    }
    String::new()
}

async fn monitor_weixin_account(
    config: ConfigManager,
    products: ProductManager,
    account: crate::product::ProductWeixinAccount,
    stop: CancellationToken,
) {
    let client = WeixinClient::new();
    let mut base = weixin_account_base_url(&account);
    let _ = client.notify_start(&account, &base).await;
    let mut sync_buf = account.sync_buf.clone();
    let mut timeout_ms = 35_000i64;
    let mut failures = 0u32;
    loop {
        if stop.is_cancelled() {
            break;
        }
        let latest = products
            .store()
            .weixin_account(&account.account_id)
            .ok()
            .flatten()
            .unwrap_or_else(|| account.clone());
        base = weixin_account_base_url(&latest);
        let response = match client
            .get_updates(&latest, &base, &sync_buf, timeout_ms)
            .await
        {
            Ok(value) => {
                failures = 0;
                value
            }
            Err(error) => {
                failures += 1;
                let delay = if failures >= 3 { 30 } else { 2 };
                if failures >= 3 {
                    failures = 0;
                }
                tracing::warn!(%error, account = %account.account_id, "weixin getupdates failed");
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                }
                continue;
            }
        };
        let polling = response
            .get("longpolling_timeout_ms")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if polling > 0 {
            timeout_ms = polling;
        }
        let ret = response.get("ret").and_then(Value::as_i64).unwrap_or(0);
        let errcode = response.get("errcode").and_then(Value::as_i64).unwrap_or(0);
        if ret != 0 || errcode != 0 {
            failures += 1;
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
            continue;
        }
        if let Some(new_buf) = response
            .get("get_updates_buf")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            sync_buf = new_buf.to_string();
            let _ = products
                .store()
                .update_weixin_sync_buf(&account.account_id, &sync_buf);
        }
        let messages = response
            .get("msgs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for message in messages {
            if stop.is_cancelled() {
                break;
            }
            let message_type = message
                .get("message_type")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if message_type == 2 {
                continue;
            }
            let peer = message
                .get("from_user_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if peer.is_empty() {
                continue;
            }
            let context_token = message
                .get("context_token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let text = weixin_message_text(&message);
            let message_id = message
                .get("message_id")
                .map(|value| match value {
                    Value::String(text) => text.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let mut downloaded: Vec<InboundMedia> = vec![];
            for mut media in collect_weixin_media(&message) {
                let Ok(bytes) = client.download_media(&media.key).await else {
                    continue;
                };
                let bytes = if media.aes_key.trim().is_empty() {
                    bytes
                } else {
                    match decrypt_weixin_aes_128_ecb(&bytes, &media.aes_key) {
                        Ok(plain) => plain,
                        Err(error) => {
                            tracing::warn!(%error, "weixin media decrypt failed");
                            continue;
                        }
                    }
                };
                if let Ok(path) = save_channel_media(
                    "weixin",
                    &account.account_id,
                    &message_id,
                    &media.name,
                    &bytes,
                ) {
                    media.path = path;
                    downloaded.push(media);
                }
            }
            if text.is_empty() && downloaded.is_empty() {
                let _ = client
                    .send_text(
                        &latest,
                        &base,
                        &peer,
                        "未能识别该消息内容（可发送文字、图片或文件）。",
                        &context_token,
                    )
                    .await;
                continue;
            }
            let mut meta = BTreeMap::new();
            if !context_token.is_empty() {
                meta.insert("context_token".into(), context_token.clone());
            }
            let latest_project = products
                .store()
                .weixin_account(&account.account_id)
                .ok()
                .flatten()
                .map(|value| value.project_id)
                .unwrap_or_default();
            if !latest_project.trim().is_empty() {
                meta.insert("project_id".into(), latest_project);
            }
            let inbound = InboundMessage {
                channel_type: "weixin".into(),
                account_id: account.account_id.clone(),
                peer_id: peer.clone(),
                chat_id: peer.clone(),
                text,
                message_id,
                meta,
                media: downloaded,
            };
            if !context_token.is_empty() {
                let _ = products.store().update_weixin_context_token(
                    &account.account_id,
                    &peer,
                    &context_token,
                );
            }
            let notifier = WeixinChannelNotifier {
                client: client.clone(),
                account: latest.clone(),
                base: base.clone(),
                peer: peer.clone(),
                context_token: context_token.clone(),
            };
            let reply = match process_inbound(&products, &config, &inbound, Some(&notifier)).await {
                Ok(reply) => reply,
                Err(error) => format!("处理消息时出错：{error}"),
            };
            let reply_context = {
                let binding_token = products
                    .store()
                    .weixin_binding(&account.account_id, &peer)
                    .ok()
                    .flatten()
                    .map(|binding| binding.context_token)
                    .unwrap_or_default();
                if binding_token.is_empty() {
                    context_token.clone()
                } else {
                    binding_token
                }
            };
            let final_text = if reply.trim().is_empty() {
                "（无文本回复）".to_string()
            } else {
                reply.trim().to_string()
            };
            if let Err(error) = client
                .send_text(&latest, &base, &peer, &final_text, &reply_context)
                .await
            {
                tracing::warn!(%error, peer = %peer, "weixin send reply failed");
            }
        }
    }
    let _ = client.notify_stop(&account, &base).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::{SubmitRun, ToolContext, ToolKind, ToolTrust};
    use agent_runtime::trace::TraceChatProvider;
    use agent_runtime::{RunError, ToolHandler, ToolResult};
    use agent_tool_registry::{ToolCatalog, ToolDescriptor};
    use danmo_agent::{AgentError, EmbeddedAgent, ProviderPreparation, RunProviderFactory};
    use model_client::{ChatResponse, Tool, ToolCall};
    use tokio_util::sync::CancellationToken;

    struct Factory {
        provider: Arc<TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<ProviderPreparation, AgentError> {
            Ok(ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[derive(Clone, Default)]
    struct Notices {
        items: Arc<StdMutex<Vec<String>>>,
    }
    #[async_trait::async_trait]
    impl ChannelNotifier for Notices {
        async fn notify(&self, text: &str) {
            self.items.lock().unwrap().push(text.to_string());
        }
    }
    impl Notices {
        fn items(&self) -> Vec<String> {
            self.items.lock().unwrap().clone()
        }
    }

    struct GatedTool;
    #[async_trait::async_trait]
    impl ToolHandler for GatedTool {
        fn name(&self) -> &str {
            "gated_tool"
        }
        fn approval_requirement(
            &self,
            _arguments: &Value,
            _context: &ToolContext,
        ) -> Option<agent_runtime::ToolApprovalRequirement> {
            Some(agent_runtime::ToolApprovalRequirement {
                reason: "tool_kind".into(),
                domain: String::new(),
            })
        }
        fn schema(&self) -> Tool {
            Tool {
                name: "gated_tool".into(),
                description: Some("gated".into()),
                parameters: json!({"type":"object","properties":{}}),
            }
        }
        async fn execute(
            &self,
            _arguments: Value,
            _context: &ToolContext,
            _cancellation: CancellationToken,
        ) -> Result<ToolResult, RunError> {
            Ok(ToolResult {
                content: "tool-ok".into(),
                parts: vec![],
                meta: Value::Null,
            })
        }
    }

    struct TestEnv {
        _temp: tempfile::TempDir,
        products: ProductManager,
        config: ConfigManager,
        notifier: Notices,
        project_id: String,
        agent: EmbeddedAgent,
        provider: Arc<TraceChatProvider>,
    }

    async fn setup_env(
        responses: Vec<ChatResponse>,
        extra_tool: Option<Arc<dyn ToolHandler>>,
        grants: Vec<String>,
    ) -> TestEnv {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let projects = crate::project::ProjectManager::new(store.clone(), data.clone());
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Channel".into(),
                directory: String::new(),
                ..Default::default()
            })
            .unwrap();
        let provider = Arc::new(TraceChatProvider::with_responses(responses));
        let agent = EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory {
                provider: provider.clone(),
            }),
            Arc::new(ToolCatalog::default()),
        );
        crate::asks::register_ask_user_tool(&agent, store.clone()).unwrap();
        agent.set_run_config(agent_runtime::RunConfig {
            interactive_permissions: true,
            ..Default::default()
        });
        if let Some(handler) = extra_tool {
            let name = handler.name().to_string();
            agent
                .register_tool(
                    ToolDescriptor {
                        id: name.clone(),
                        name: name.clone(),
                        description: name.clone(),
                        parameters: handler.schema().parameters,
                        risk_level: "high".into(),
                        kind: ToolKind::Execute,
                        access: vec![],
                        trust: ToolTrust::TrustedLocal,
                        executor_url: format!("local://{name}"),
                        scope: String::new(),
                        version: 1,
                        enabled: true,
                        source: "builtin".into(),
                    },
                    handler,
                )
                .unwrap();
        }
        agent.set_approval_factory(Arc::new(crate::approvals::ProductApprovalFactory::new(
            store.clone(),
        )));
        let agent_clone = agent.clone();
        let products = ProductManager::new(store.clone(), agent)
            .with_projects(projects)
            .with_tool_grants(grants);
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        config
            .update_config(&json!({
                "channels": {
                    "wecom": {
                        "enabled": true,
                        "defaultAgentId": "agent-1",
                        "defaultModelId": "mock/model",
                        "projectId": project.id,
                        "autoApprove": false,
                    }
                }
            }))
            .unwrap();
        TestEnv {
            _temp: temp,
            products,
            config,
            notifier: Notices::default(),
            project_id: project.id,
            agent: agent_clone,
            provider,
        }
    }

    fn inbound(text: &str) -> InboundMessage {
        InboundMessage {
            channel_type: "wecom".into(),
            account_id: "bot-1".into(),
            peer_id: "peer-1".into(),
            chat_id: "chat-1".into(),
            text: text.into(),
            message_id: "m1".into(),
            meta: BTreeMap::new(),
            media: vec![],
        }
    }

    async fn wait_notice(notifier: &Notices, contains: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if notifier.items().iter().any(|item| item.contains(contains)) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "notice {contains:?} not sent; notices={:?}",
                notifier.items()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ask_user_menu_notifies_and_next_message_resolves_answer() {
        let env = setup_env(
            vec![
                ChatResponse {
                    tool_calls: vec![ToolCall::new(
                        "ask-1",
                        "ask_user",
                        json!({"question":"Pick one","options":["A","B"]}),
                    )],
                    ..Default::default()
                },
                TraceChatProvider::text("answered"),
            ],
            None,
            vec!["ask_user".into()],
        )
        .await;
        let notifier = env.notifier.clone();
        let products = env.products.clone();
        let config = env.config.clone();
        let first = tokio::spawn(async move {
            process_inbound(&products, &config, &inbound("ask please"), Some(&notifier)).await
        });
        wait_notice(&env.notifier, "Pick one").await;
        let notices = env.notifier.items().join("\n");
        assert!(
            notices.contains("1. A") && notices.contains("2. B"),
            "{notices}"
        );
        let ack = process_inbound(
            &env.products,
            &env.config,
            &inbound("2"),
            Some(&env.notifier),
        )
        .await
        .unwrap();
        assert_eq!(ack, "已收到。");
        let final_reply = first.await.unwrap().unwrap();
        assert_eq!(
            final_reply,
            "⟳ ask_user · Pick one
⟳ ask_user · Pick one
✓ ask_user

answered"
        );
        let _ = env.project_id;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn permission_menu_notifies_and_session_scope_reply_approves() {
        let env = setup_env(
            vec![
                ChatResponse {
                    tool_calls: vec![ToolCall::new("call-1", "gated_tool", json!({}))],
                    ..Default::default()
                },
                TraceChatProvider::text("approved done"),
            ],
            Some(Arc::new(GatedTool)),
            vec!["gated_tool".into()],
        )
        .await;
        let notifier = env.notifier.clone();
        let products = env.products.clone();
        let config = env.config.clone();
        let first = tokio::spawn(async move {
            process_inbound(&products, &config, &inbound("run tool"), Some(&notifier)).await
        });
        wait_notice(&env.notifier, "需要授权工具执行").await;
        let notices = env.notifier.items().join("\n");
        assert!(notices.contains("gated_tool"), "{notices}");
        assert!(notices.contains("2. 本会话允许"), "{notices}");
        let ack = process_inbound(
            &env.products,
            &env.config,
            &inbound("2"),
            Some(&env.notifier),
        )
        .await
        .unwrap();
        assert_eq!(ack, "已处理授权。");
        let final_reply = match tokio::time::timeout(Duration::from_secs(30), first).await {
            Ok(value) => value.unwrap().unwrap(),
            Err(_) => {
                for session in env.products.store().list_sessions().unwrap() {
                    eprintln!(
                        "SESSION {} EVENTS {:#?}",
                        session.id,
                        crate::product::session_presentation_events(&env.agent, &session.id)
                            .unwrap()
                            .iter()
                            .map(|event| (event.seq, event.kind.clone(), event.payload.clone()))
                            .collect::<Vec<_>>()
                    );
                }
                eprintln!("PENDING {:#?}", env.products.pending_approvals().unwrap());
                for session in env.products.store().list_sessions().unwrap() {
                    for turn in env.products.store().list_turns(&session.id).unwrap() {
                        eprintln!(
                            "AGENT EVENTS {:#?}",
                            env.agent
                                .journal(&turn.agent_run_id, 0)
                                .unwrap()
                                .iter()
                                .map(|e| (e.run_seq, e.kind.clone(), e.payload.clone()))
                                .collect::<Vec<_>>()
                        );
                        eprintln!(
                            "RESULT {:#?}",
                            env.agent.result(&turn.agent_run_id).unwrap()
                        );
                    }
                }
                eprintln!("EXCHANGES {}", env.provider.exchanges().len());
                panic!("approval turn did not finish");
            }
        };
        assert_eq!(
            final_reply,
            "⟳ gated_tool · gated_tool
⟳ gated_tool · gated_tool
✓ gated_tool

approved done"
        );
    }

    fn test_weixin_channel() -> crate::channels::QQChannel {
        crate::channels::QQChannel::default()
    }

    #[test]
    fn media_parsers_and_vision_attachment_formatting_contract() {
        let qq = crate::channels::QQChannel {
            app_id: "app-1".into(),
            ..Default::default()
        };
        let c2c = json!({
            "id":"m1","content":"","author":{"user_openid":"u1"},
            "attachments":[{"url":"https://cdn.example/pic.png","content_type":"image/png","filename":"pic.png"}]
        });
        let inbound = qq_inbound(&qq, "C2C_MESSAGE_CREATE", &c2c).expect("qq media inbound");
        assert_eq!(inbound.media.len(), 1);
        assert_eq!(inbound.media[0].kind, "image");
        assert_eq!(inbound.media[0].name, "pic.png");
        assert_eq!(
            inbound.meta.get("receive_type").map(String::as_str),
            Some("c2c")
        );

        let feishu = crate::channels::FeishuChannel {
            app_id: "app-1".into(),
            ..Default::default()
        };
        let event = json!({
            "schema":"2.0",
            "header":{"event_type":"im.message.receive_v1"},
            "event":{
                "sender":{"sender_id":{"open_id":"ou_1"}},
                "message":{
                    "message_id":"om_1","chat_id":"oc_1","chat_type":"p2p",
                    "message_type":"image","content":"{\"image_key\":\"img_1\"}"
                }
            }
        });
        let inbound = feishu_inbound(&feishu, &event).expect("feishu image inbound");
        assert_eq!(inbound.media.len(), 1);
        assert_eq!(inbound.media[0].kind, "image");
        assert_eq!(inbound.media[0].key, "img_1");
        assert_eq!(inbound.media[0].name, "img_1.png");

        let wx_message = json!({
            "item_list":[
                {"type":2,"image_item":{"aeskey":"aabb","media":{"encrypt_query_param":"ep-img","aes_key":"ignored"}}},
                {"type":4,"file_item":{"file_name":"report.pdf","media":{"encrypt_query_param":"ep-file","aes_key":"key2"}}},
                {"type":3,"voice_item":{"text":"asr text","media":{"encrypt_query_param":"ep-voice"}}},
                {"type":3,"voice_item":{"text":"","media":{"encrypt_query_param":"ep-voice2"}}},
                {"type":5,"video_item":{"media":{"encrypt_query_param":"ep-video","aes_key":"key5"}}}
            ]
        });
        let media = collect_weixin_media(&wx_message);
        assert_eq!(media.len(), 4);
        assert_eq!(media[0].kind, "image");
        assert_eq!(media[0].key, "ep-img");
        assert_eq!(media[0].aes_key, "aabb");
        assert_eq!(media[1].kind, "file");
        assert_eq!(media[1].name, "report.pdf");
        assert_eq!(media[2].kind, "audio");
        assert_eq!(media[3].kind, "video");

        let temp = tempfile::tempdir().unwrap();
        let image_path = temp.path().join("pic.png");
        std::fs::write(&image_path, [1u8, 2, 3, 4]).unwrap();
        let inbound_media = vec![InboundMedia {
            kind: "image".into(),
            name: "original.png".into(),
            mime_type: "image/png".into(),
            path: image_path.to_string_lossy().into_owned(),
            ..Default::default()
        }];
        let text = format_media_user_text("look", &inbound_media);
        assert!(text.starts_with("look\n\n[image saved:"));
        assert!(text.contains("(original.png)"));
        let attachments = media_to_vision_attachments(&inbound_media);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].kind, "image");
        assert_eq!(attachments[0].mime_type, "image/png");
        assert_eq!(attachments[0].data, BASE64.encode([1u8, 2, 3, 4]));
        let _ = test_weixin_channel();
    }

    #[tokio::test]
    async fn feishu_card_builders_and_card_actions_resolve_permission_and_ask() {
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path(
                "/open-apis/auth/v3/tenant_access_token/internal",
            ))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,"tenant_access_token":"tok","expire":7200
            })))
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/open-apis/im/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,"data":{"message_id":"om_out"}
            })))
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("PATCH"))
            .and(wiremock::matchers::path(
                "/open-apis/im/v1/messages/om_card",
            ))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({"code":0})))
            .mount(&api)
            .await;
        let client = FeishuClient {
            http: reqwest::Client::new(),
            app_id: "app-1".into(),
            app_secret: "secret".into(),
            origin: api.uri(),
            api_base: format!("{}/open-apis", api.uri()),
            token: Arc::new(AsyncMutex::new(FeishuTokenCache::default())),
        };
        let progress = build_progress_card("等待授权", "desc", &[], &permission_actions("appr-1"));
        assert_eq!(progress["schema"], "2.0");
        assert_eq!(progress["header"]["template"], "orange");
        let progress_text = progress.to_string();
        assert!(progress_text.contains("dw|p|appr-1|once"));
        assert!(progress_text.contains("dw|p|appr-1|session"));
        assert!(progress_text.contains("dw|p|appr-1|deny"));
        let form_card = build_ask_form_card(
            "需要你的确认",
            "Fill",
            &[
                json!({"name":"name","label":"Name","type":"text","required":true}),
                json!({"name":"age","label":"Age","type":"number"}),
                json!({"name":"pick","label":"Pick","type":"select","options":["A","B"]}),
                json!({"name":"ok","label":"OK","type":"boolean"}),
            ],
            "dw|a|ask-2|form",
        );
        let form_text = form_card.to_string();
        assert!(form_text.contains("\"tag\":\"input\""));
        assert!(form_text.contains("\"tag\":\"select_static\""));
        assert!(form_text.contains("dw|a|ask-2|form"));

        let env = setup_env(vec![TraceChatProvider::text("noop")], None, vec![]).await;
        let session = env
            .products
            .create_session(crate::product::CreateSessionRequest {
                content: "init".into(),
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = env
            .products
            .store()
            .list_turns(&session.id)
            .unwrap()
            .remove(0);
        let now = crate::product::now();
        env.products
            .store()
            .create_approval(&crate::product::ProductApproval {
                id: "appr-1".into(),
                session_id: session.id.clone(),
                turn_id: turn.id.clone(),
                agent_run_id: turn.agent_run_id.clone(),
                tool_name: "write".into(),
                description: "desc".into(),
                status: "pending".into(),
                created_at: now,
                decided_at: None,
            })
            .unwrap();
        let settings = crate::channels::FeishuChannel {
            app_id: "app-1".into(),
            rich_progress: Some(true),
            ..Default::default()
        };
        let permission_event = json!({
            "schema":"2.0",
            "header":{"event_type":"card.action.trigger"},
            "event":{
                "operator":{"open_id":"ou_1"},
                "action":{"value":{"dw":"dw|p|appr-1|session"}},
                "context":{"open_chat_id":"oc_1","open_message_id":"om_1"}
            }
        });
        let response =
            handle_feishu_card_action(&env.products, &settings, &client, &permission_event).await;
        assert_eq!(response["toast"]["content"], "已处理");
        let approval = env.products.store().approval("appr-1").unwrap();
        assert_eq!(approval.status, "approved");
        assert_eq!(env.products.store().approval_scope("appr-1"), "session");

        let ask_receiver = env.products.store().register_ask("ask-1").unwrap();
        let ask_event = json!({
            "schema":"2.0",
            "header":{"event_type":"card.action.trigger"},
            "event":{
                "operator":{"open_id":"ou_1"},
                "action":{"value":{"dw":"dw|a|ask-1|B"}},
                "context":{"open_chat_id":"oc_1","open_message_id":"om_1"}
            }
        });
        handle_feishu_card_action(&env.products, &settings, &client, &ask_event).await;
        assert_eq!(ask_receiver.await.unwrap(), "B");

        let notifier = FeishuChannelNotifier {
            client: client.clone(),
            receive_id: "oc_1".into(),
            receive_type: "chat_id".into(),
            placeholder_id: Arc::new(AsyncMutex::new(Some("om_card".into()))),
            rich_progress: true,
            progress_body: Arc::new(AsyncMutex::new(CHANNEL_PROCESSING_MESSAGE.to_string())),
            started: Arc::new(AtomicBool::new(true)),
        };
        notifier
            .notify_permission("appr-2", "write", "needs approval")
            .await;
        notifier
            .notify_ask(&json!({"askId":"ask-2","question":"Pick","options":["A","B"]}))
            .await;
        notifier
            .notify_ask(&json!({
                "askId":"ask-3","question":"Fill",
                "formFields":[{"name":"name","label":"Name","type":"text"}]
            }))
            .await;
        let requests = api.received_requests().await.unwrap_or_default();
        let patches: Vec<Value> = requests
            .iter()
            .filter(|request| {
                request.method.as_str() == "PATCH"
                    && request.url.path() == "/open-apis/im/v1/messages/om_card"
            })
            .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
            .collect();
        assert_eq!(patches.len(), 1, "{patches:?}");
        assert!(patches.iter().all(|body| body["msg_type"] == "interactive"));
        assert!(patches[0]["content"]
            .as_str()
            .unwrap()
            .contains("dw|p|appr-2|once"));
        let sends: Vec<Value> = requests
            .iter()
            .filter(|request| {
                request.method.as_str() == "POST"
                    && request.url.path() == "/open-apis/im/v1/messages"
            })
            .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
            .collect();
        assert!(
            sends.iter().any(|body| {
                body["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("已处理授权。"))
            }),
            "{sends:?}"
        );
        assert!(sends.iter().any(|body| {
            body["content"]
                .as_str()
                .is_some_and(|content| content.contains("已收到。"))
        }));
        // Ask cards are new interactive sends (not PATCH-on-placeholder).
        assert!(sends.iter().any(|body| {
            body["msg_type"] == "interactive"
                && body["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("dw|a|ask-2|A"))
        }));
        assert!(sends.iter().any(|body| {
            body["msg_type"] == "interactive"
                && body["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("dw|a|ask-3|form"))
        }));
    }

    #[test]
    fn qq_keyboard_and_interaction_parsing_and_progress_body() {
        let keyboard = build_qq_keyboard(&permission_actions("appr-1")).unwrap();
        let buttons = keyboard["content"]["rows"][0]["buttons"]
            .as_array()
            .unwrap();
        assert_eq!(buttons.len(), 3);
        assert_eq!(buttons[0]["action"]["data"], "dw|p|appr-1|once");
        assert_eq!(buttons[0]["render_data"]["style"], 1);
        assert_eq!(buttons[2]["render_data"]["style"], 0);
        assert_eq!(buttons[2]["action"]["data"], "dw|p|appr-1|deny");

        let settings = crate::channels::QQChannel {
            app_id: "app-1".into(),
            ..Default::default()
        };
        let group = qq_interaction(
            &settings,
            &json!({
                "id":"int-1","type":0,"scene":"group","chat_type":1,
                "group_openid":"g1","group_member_openid":"m1",
                "data":{"resolved":{
                    "button_data":"dw|p|appr-1|session","message_id":"qm1"
                }}
            }),
        )
        .unwrap();
        assert_eq!(group.interaction_id, "int-1");
        assert_eq!(group.account_id, "app-1");
        assert_eq!(group.peer_id, "m1");
        assert_eq!(group.chat_id, "g1");
        assert_eq!(group.message_id, "qm1");
        assert_eq!(group.token, "dw|p|appr-1|session");
        assert_eq!(
            group.meta.get("receive_type").map(String::as_str),
            Some("group")
        );

        let c2c_typo = qq_interaction(
            &settings,
            &json!({
                "id":2,"scene":"c2c","chat_type":0,"user_openid":"u1",
                "data":{"resoloved":{"button_id":"btn","message_id":"qm2"}}
            }),
        )
        .unwrap();
        assert_eq!(c2c_typo.token, "btn");
        assert_eq!(
            c2c_typo.meta.get("receive_type").map(String::as_str),
            Some("c2c")
        );
        assert_eq!(c2c_typo.peer_id, "u1");

        let mut tool_lines: Vec<String> = vec![];
        for index in 0..7 {
            append_tool_line(&mut tool_lines, format!("line-{index}"));
        }
        assert_eq!(tool_lines.len(), 6);
        assert_eq!(tool_lines.first().map(String::as_str), Some("line-1"));
        append_tool_line(&mut tool_lines, "⟳ tool".into());
        assert_eq!(tool_lines.last().map(String::as_str), Some("⟳ tool"));
        let body = progress_body(&["answer".into()], &["✓ tool".into()]);
        assert_eq!(
            body,
            "✓ tool

answer"
        );
        assert_eq!(progress_body(&[], &[]), "正在处理…");
    }

    #[test]
    fn weixin_aes_ecb_decrypts_pkcs7_payloads() {
        use aes::cipher::{BlockEncrypt, KeyInit};
        let key_bytes: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let key_hex = key_bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let mut plaintext = b"hello weixin media".to_vec();
        let pad = 16 - (plaintext.len() % 16);
        plaintext.extend(std::iter::repeat_n(pad as u8, pad));
        let cipher = aes::Aes128::new_from_slice(&key_bytes).unwrap();
        let mut ciphertext = vec![];
        for chunk in plaintext.as_chunks::<16>().0 {
            let mut block = aes::cipher::generic_array::GenericArray::clone_from_slice(chunk);
            cipher.encrypt_block(&mut block);
            ciphertext.extend_from_slice(&block);
        }
        assert_eq!(
            decrypt_weixin_aes_128_ecb(&ciphertext, &key_hex).unwrap(),
            b"hello weixin media"
        );
        let key_base64 = BASE64.encode(key_bytes);
        assert_eq!(
            decrypt_weixin_aes_128_ecb(&ciphertext, &key_base64).unwrap(),
            b"hello weixin media"
        );
        assert!(decrypt_weixin_aes_128_ecb(&ciphertext[..15], &key_hex).is_err());
    }
}
