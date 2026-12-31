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
    acks: Arc<AsyncMutex<HashMap<String, tokio::sync::oneshot::Sender<Value>>>>,
    dead: CancellationToken,
    cache_scope: String,
}

impl WecomSender {
    async fn set(&self, sink: WsSink) {
        *self.sink.lock().await = Some(sink);
    }

    async fn clear(&self) {
        *self.sink.lock().await = None;
        self.acks.lock().await.clear();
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

    async fn resolve_ack(&self, req_id: &str, value: Value) {
        if let Some(tx) = self.acks.lock().await.remove(req_id) {
            let _ = tx.send(value);
        }
    }

    async fn has_pending(&self, req_id: &str) -> bool {
        self.acks.lock().await.contains_key(req_id)
    }

    async fn reply_stream(
        &self,
        req_id: &str,
        stream_id: &str,
        content: &str,
        finish: bool,
        ai_status: Option<&str>,
    ) -> Result<(), String> {
        if req_id.trim().is_empty() || stream_id.trim().is_empty() {
            return Err("wecom reply: req_id and stream_id required".into());
        }
        // Official SDK behavior: skip intermediate frames while the previous
        // frame of the same req_id is still awaiting its ack; finish always sends.
        if !finish && self.has_pending(req_id).await {
            return Ok(());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.acks.lock().await.insert(req_id.to_string(), tx);
        let content = truncate_wecom_content(content);
        let mut body = json!({
            "msgtype": "stream",
            "stream": {
                "id": stream_id,
                "finish": finish,
                "content": content,
                "feedback": {"id": stream_id},
            }
        });
        if let Some(status) = ai_status {
            body["to_ai_assistant"] = json!({"reply_status": status});
        }
        let result = self
            .send(json!({
                "cmd": "aibot_respond_msg",
                "headers": {"req_id": req_id},
                "body": body
            }))
            .await;
        if let Err(error) = result {
            self.acks.lock().await.remove(req_id);
            return Err(error);
        }
        let acks = self.acks.clone();
        let req_id = req_id.to_string();
        tokio::spawn(async move {
            match tokio::time::timeout(Duration::from_secs(5), rx).await {
                Ok(Ok(value)) => {
                    let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
                    if errcode != 0 {
                        let errmsg = value
                            .get("errmsg")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        tracing::warn!(errcode, errmsg, "wecom reply ack error");
                    }
                }
                _ => {
                    acks.lock().await.remove(&req_id);
                    tracing::warn!(req_id, "wecom reply ack timeout");
                }
            }
        });
        Ok(())
    }

    async fn request(&self, cmd: &str, body: Value, timeout: Duration) -> Result<Value, String> {
        let req_id = format!("{cmd}_{}", new_req_id());
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.acks.lock().await.insert(req_id.clone(), tx);
        if let Err(error) = self
            .send(json!({"cmd": cmd, "headers": {"req_id": req_id}, "body": body}))
            .await
        {
            self.acks.lock().await.remove(&req_id);
            return Err(error);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(value)) => {
                let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
                if errcode != 0 {
                    let errmsg = value
                        .get("errmsg")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    return Err(format!("wecom {cmd}: code={errcode} msg={errmsg}"));
                }
                Ok(value.get("body").cloned().unwrap_or(Value::Null))
            }
            _ => {
                self.acks.lock().await.remove(&req_id);
                Err(format!("wecom {cmd}: ack timeout"))
            }
        }
    }

    async fn upload_media(
        &self,
        media_type: &str,
        name: &str,
        data: &[u8],
    ) -> Result<String, String> {
        // Conservative 512KB chunks (official docs allow 4MB since 2026-10,
        // SDKs still use 512KB); sequential, idempotent, <=100 chunks.
        const CHUNK: usize = 512 * 1024;
        if data.len() < 5 {
            return Err("wecom upload: file too small".into());
        }
        let total_chunks = data.len().div_ceil(CHUNK);
        if total_chunks > 100 {
            return Err("wecom upload: too many chunks".into());
        }
        let cache_key = format!("wecom:{}:{media_type}:{}", self.cache_scope, md5_hex(data));
        if let Some(cached) = upload_cache_get(&cache_key) {
            return Ok(cached);
        }
        let init = self
            .request(
                "aibot_upload_media_init",
                json!({
                    "type": media_type,
                    "filename": name,
                    "total_size": data.len(),
                    "total_chunks": total_chunks,
                    "md5": md5_hex(data),
                }),
                Duration::from_secs(30),
            )
            .await?;
        let upload_id = init
            .get("upload_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or("wecom upload: no upload_id")?
            .to_string();
        for (index, chunk) in data.chunks(CHUNK).enumerate() {
            self.request(
                "aibot_upload_media_chunk",
                json!({
                    "upload_id": upload_id,
                    "chunk_index": index,
                    "base64_data": BASE64.encode(chunk),
                }),
                Duration::from_secs(30),
            )
            .await?;
        }
        let finish = self
            .request(
                "aibot_upload_media_finish",
                json!({"upload_id": upload_id}),
                Duration::from_secs(60),
            )
            .await?;
        let media_id = finish
            .get("media_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(String::from)
            .ok_or_else(|| "wecom upload: no media_id".to_string())?;
        // Official media_id lives 3 days; cache conservatively for 2.
        upload_cache_put(&cache_key, &media_id, Duration::from_secs(2 * 86400));
        Ok(media_id)
    }
    async fn reply_card(&self, req_id: &str, card: Value) -> Result<(), String> {
        self.send(json!({
            "cmd": "aibot_respond_msg",
            "headers": {"req_id": req_id},
            "body": {
                "msgtype": "template_card",
                "template_card": card,
            }
        }))
        .await
    }

    async fn send_proactive_media(
        &self,
        chatid: &str,
        chat_type: &str,
        media_body: Value,
    ) -> Result<(), String> {
        let mut body = media_body;
        body["chatid"] = json!(chatid);
        body["chat_type"] = json!(if chat_type == "group" { 2 } else { 1 });
        self.send(json!({
            "cmd": "aibot_send_msg",
            "headers": {"req_id": new_req_id()},
            "body": body,
        }))
        .await
    }

    async fn send_proactive(
        &self,
        chatid: &str,
        chat_type: &str,
        content: &str,
        ai_task: Option<&str>,
    ) -> Result<(), String> {
        let mut body = json!({
            "chatid": chatid,
            "chat_type": if chat_type == "group" { 2 } else { 1 },
            "msgtype": "markdown",
            "markdown": {"content": truncate_wecom_content(content)},
        });
        if let Some(task_id) = ai_task {
            body["to_ai_assistant"] = json!({"task_id": task_id, "reply_status": "finished"});
        }
        self.send(json!({
            "cmd": "aibot_send_msg",
            "headers": {"req_id": new_req_id()},
            "body": body
        }))
        .await
    }
}

fn truncate_wecom_content(value: &str) -> String {
    // Official cap is 20480 UTF-8 bytes; leave headroom.
    const MAX: usize = 20000;
    if value.len() <= MAX {
        return value.to_string();
    }
    let mut end = MAX;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &value[..end])
}
struct WecomHandle {
    stop: CancellationToken,
    running: Arc<AtomicBool>,
    last_disconnect: Arc<AtomicI64>,
}

#[derive(Clone)]
struct WeixinLoginSession {
    qr_code: String,
    project_id: String,
    started_at: std::time::Instant,
    base_url: String,
    pending_verify_code: String,
    refresh_count: u32,
}

#[derive(Clone, Default)]
pub struct ChannelRuntime {
    wecom: Arc<StdMutex<Option<WecomHandle>>>,
    qq: Arc<StdMutex<Option<WecomHandle>>>,
    feishu: Arc<StdMutex<Option<WecomHandle>>>,
    weixin: Arc<StdMutex<Option<WecomHandle>>>,
    weixin_logins: Arc<StdMutex<HashMap<String, WeixinLoginSession>>>,
    wecom_sender: Arc<StdMutex<Option<WecomSender>>>,
    outbox_started: Arc<AtomicBool>,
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

    pub(crate) fn wecom_last_disconnect(&self) -> i64 {
        Self::handle_last_disconnect(&self.wecom)
    }

    pub(crate) fn qq_last_disconnect(&self) -> i64 {
        Self::handle_last_disconnect(&self.qq)
    }

    pub(crate) fn feishu_last_disconnect(&self) -> i64 {
        Self::handle_last_disconnect(&self.feishu)
    }

    pub(crate) fn weixin_last_disconnect(&self) -> i64 {
        Self::handle_last_disconnect(&self.weixin)
    }

    fn handle_last_disconnect(slot: &StdMutex<Option<WecomHandle>>) -> i64 {
        slot.lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|handle| handle.last_disconnect.load(Ordering::SeqCst))
            })
            .unwrap_or(0)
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
        let last_disconnect = Arc::new(AtomicI64::new(0));
        let sender = WecomSender {
            cache_scope: wc.bot_id.clone(),
            ..Default::default()
        };
        *self.wecom_sender.lock().unwrap() = Some(sender.clone());
        if let Ok(mut guard) = self.wecom.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
                last_disconnect: last_disconnect.clone(),
            });
        }
        tokio::spawn(run_wecom_bridge(
            config,
            products,
            sender,
            stop,
            running,
            last_disconnect,
        ));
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
        let last_disconnect = Arc::new(AtomicI64::new(0));
        if let Ok(mut guard) = self.feishu.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
                last_disconnect: last_disconnect.clone(),
            });
        }
        tokio::spawn(run_feishu_bridge(
            config,
            products,
            stop,
            running,
            last_disconnect,
        ));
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
        let last_disconnect = Arc::new(AtomicI64::new(0));
        if let Ok(mut guard) = self.qq.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
                last_disconnect: last_disconnect.clone(),
            });
        }
        tokio::spawn(run_qq_bridge(
            config,
            products,
            stop,
            running,
            last_disconnect,
        ));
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
        let last_disconnect = Arc::new(AtomicI64::new(0));
        if let Ok(mut guard) = self.weixin.lock() {
            *guard = Some(WecomHandle {
                stop: stop.clone(),
                running: running.clone(),
                last_disconnect: last_disconnect.clone(),
            });
        }
        tokio::spawn(run_weixin_bridge(
            config,
            products,
            stop,
            running,
            last_disconnect,
        ));
        Ok(())
    }

    pub(crate) async fn deliver_text(
        &self,
        products: &ProductManager,
        config: &ConfigManager,
        target: &crate::product::ChannelTarget,
        text: &str,
    ) -> Result<(), String> {
        match target.channel_type.as_str() {
            "feishu" => {
                let fs = crate::channels::current_feishu_channel(config)
                    .map_err(|error| error.to_string())?;
                let client = FeishuClient::new(&fs);
                let receive_type = if target.receive_type.trim().is_empty() {
                    "chat_id"
                } else {
                    target.receive_type.as_str()
                };
                client
                    .send_text(&target.receive_id, receive_type, text)
                    .await
                    .map(|_| ())
            }
            "qq" => {
                let qc = crate::channels::current_qq_channel(config)
                    .map_err(|error| error.to_string())?;
                let client = QqClient::new(&qc);
                let receive_type = if target.receive_type.trim().is_empty() {
                    "c2c"
                } else {
                    target.receive_type.as_str()
                };
                let mut meta = BTreeMap::new();
                meta.insert("receive_type".into(), receive_type.to_string());
                if receive_type == "group" {
                    meta.insert("group_openid".into(), target.receive_id.clone());
                } else {
                    meta.insert("openid".into(), target.receive_id.clone());
                }
                let message = InboundMessage {
                    channel_type: "qq".into(),
                    account_id: target.account_id.clone(),
                    peer_id: target.receive_id.clone(),
                    chat_id: target.receive_id.clone(),
                    text: String::new(),
                    message_id: String::new(),
                    meta,
                    media: vec![],
                };
                client.send_markdown(&message, text).await
            }
            "wecom" => {
                let sender = self.wecom_sender.lock().unwrap().clone();
                let Some(sender) = sender else {
                    return Err("wecom: not connected".into());
                };
                let req_id = target
                    .context
                    .get("req_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if self.wecom_running() && !req_id.is_empty() {
                    return sender
                        .reply_stream(&req_id, &new_req_id(), text, true, None)
                        .await;
                }
                let chat_type = target
                    .context
                    .get("chat_type")
                    .and_then(Value::as_str)
                    .unwrap_or("single");
                let chatid = target
                    .context
                    .get("chatid")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| target.receive_id.clone());
                sender.send_proactive(&chatid, chat_type, text, None).await
            }
            "weixin" => {
                let account = products
                    .store()
                    .weixin_account(&target.account_id)
                    .map_err(|error| error.to_string())?
                    .ok_or("weixin account not found")?;
                let base = weixin_account_base_url(&account);
                let client = WeixinClient::new();
                let context_token = target
                    .context
                    .get("context_token")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                client
                    .send_text(&account, &base, &target.receive_id, text, context_token)
                    .await
            }
            other => Err(format!("unknown channel {other}")),
        }
    }

    /// Retry undelivered final replies with exponential backoff (max 5 tries).
    pub(crate) async fn flush_outbox_once(
        &self,
        products: &ProductManager,
        config: &ConfigManager,
    ) -> usize {
        let now = crate::product::now();
        let Ok(due) = products.store().list_due_channel_outbox(&now, 20) else {
            return 0;
        };
        let mut delivered = 0usize;
        for entry in due {
            if entry.status != "pending" {
                continue;
            }
            tracing::debug!(id = %entry.id, next = %entry.next_attempt_at, "outbox delivery attempt");
            let target = crate::product::ChannelTarget {
                channel_type: entry.channel_type.clone(),
                account_id: entry.account_id.clone(),
                receive_id: entry.receive_id.clone(),
                receive_type: entry.receive_type.clone(),
                context: serde_json::from_str(&entry.context_json).unwrap_or(Value::Null),
            };
            match self
                .deliver_text(products, config, &target, &entry.text)
                .await
            {
                Ok(()) => {
                    let _ = products.store().update_channel_outbox(
                        &entry.id,
                        entry.attempts + 1,
                        "done",
                        &now,
                    );
                    delivered += 1;
                    tracing::info!(channel = %entry.channel_type, "outbox reply delivered");
                }
                Err(error) => {
                    let attempts = entry.attempts + 1;
                    if attempts >= 5 {
                        let _ = products
                            .store()
                            .update_channel_outbox(&entry.id, attempts, "failed", &now);
                        tracing::error!(%error, channel = %entry.channel_type, "outbox reply abandoned after 5 attempts");
                    } else {
                        let delay = (60 * 2u64.pow(attempts as u32)).min(600);
                        let next = rfc3339_plus_secs(&now, delay as i64);
                        let _ = products
                            .store()
                            .update_channel_outbox(&entry.id, attempts, "pending", &next);
                        tracing::warn!(%error, attempts, "outbox reply retry scheduled");
                    }
                }
            }
        }
        delivered
    }

    pub fn start_outbox_flusher(
        &self,
        products: ProductManager,
        config: ConfigManager,
        stop: CancellationToken,
    ) {
        if self.outbox_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let runtime = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
                runtime.flush_outbox_once(&products, &config).await;
            }
        });
    }
    pub async fn sync_configured(&self, state: &AppState) {
        let _ = self.sync_wecom(state).await;
        let _ = self.sync_qq(state).await;
        let _ = self.sync_feishu(state).await;
        let _ = self.sync_weixin(state).await;
        if let (Some(products), Some(config)) = (state.products.clone(), state.config.clone()) {
            self.start_outbox_flusher(products, config, CancellationToken::new());
        }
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

fn rfc3339_plus_secs(base: &str, secs: i64) -> String {
    let fmt = &time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::parse(base, fmt)
        .map(|value| {
            (value + time::Duration::seconds(secs))
                .format(fmt)
                .unwrap_or_else(|_| base.to_string())
        })
        .unwrap_or_else(|_| base.to_string())
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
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
    last_disconnect: Arc<AtomicI64>,
) {
    running.store(true, Ordering::SeqCst);
    let mut backoff = Duration::from_secs(1);
    let mut auth_failures = 0u32;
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
                    Ok(()) => {
                        auth_failures = 0;
                        tracing::info!("wecom websocket exited");
                    }
                    Err(error) => {
                        if error == "wecom kicked" {
                            tracing::warn!("wecom kicked by a newer connection; not reconnecting");
                            break;
                        }
                        if error.starts_with("wecom subscribe:") {
                            auth_failures += 1;
                            if auth_failures >= 5 {
                                tracing::error!(
                                    "wecom subscribe failed {auth_failures} times; stopping bridge"
                                );
                                break;
                            }
                        } else {
                            auth_failures = 0;
                        }
                        tracing::warn!(%error, "wecom websocket exited");
                    }
                }
            }
            Ok(Err(error)) => tracing::warn!(%error, "wecom dial failed"),
            Err(_) => tracing::warn!("wecom dial timeout"),
        }
        if !stop.is_cancelled() {
            last_disconnect.store(unix_now(), Ordering::SeqCst);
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
    let subscribe_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = subscribe_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("wecom subscribe timeout".into());
        }
        let ack = tokio::time::timeout(remaining, stream.next())
            .await
            .map_err(|_| "wecom subscribe timeout".to_string())?
            .ok_or_else(|| "wecom subscribe read: connection closed".to_string())?
            .map_err(|error| format!("wecom subscribe read: {error}"))?;
        let Message::Text(text) = ack else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(text.as_ref()) else {
            continue;
        };
        if value.pointer("/headers/req_id").and_then(Value::as_str) != Some(req_id.as_str()) {
            continue;
        }
        let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
        if errcode != 0 {
            let message = value
                .get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(format!("wecom subscribe: code={errcode} msg={message}"));
        }
        break;
    }
    tracing::info!(bot = %settings.bot_id, "wecom websocket subscribed");
    let heartbeat_stop = CancellationToken::new();
    let heartbeat = {
        let sender = sender.clone();
        let stop = stop.clone();
        let local_stop = heartbeat_stop.clone();
        tokio::spawn(async move {
            let mut missed = 0u32;
            loop {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = local_stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
                let req_id = new_req_id();
                let (tx, rx) = tokio::sync::oneshot::channel();
                sender.acks.lock().await.insert(req_id.clone(), tx);
                if sender
                    .send(json!({"cmd":"ping","headers":{"req_id":req_id}}))
                    .await
                    .is_err()
                {
                    return;
                }
                match tokio::time::timeout(Duration::from_secs(10), rx).await {
                    Ok(Ok(_)) => missed = 0,
                    _ => {
                        sender.acks.lock().await.remove(&req_id);
                        missed += 1;
                        if missed >= 2 {
                            tracing::warn!("wecom heartbeat lost twice; closing connection");
                            sender.dead.cancel();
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
    let mut seen_msgs: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    let mut seen_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        let next = tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            _ = sender.dead.cancelled() => return Err("wecom heartbeat dead".into()),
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
        if cmd.is_empty() {
            // Reply/heartbeat ack frames carry no cmd, only headers.req_id.
            if let Some(req_id) = envelope.pointer("/headers/req_id").and_then(Value::as_str) {
                sender.resolve_ack(req_id, envelope.clone()).await;
            }
            continue;
        }
        if cmd == "aibot_event_callback" {
            let eventtype = envelope
                .pointer("/body/event/eventtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let req_id = envelope
                .pointer("/headers/req_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            match eventtype {
                "disconnected_event" => {
                    // A newer connection kicked this one; reconnecting would
                    // kick the other side back (official SDK stops here).
                    return Err("wecom kicked".into());
                }
                "enter_chat" => {
                    let _ = sender
                        .send(json!({
                            "cmd": "aibot_respond_welcome_msg",
                            "headers": {"req_id": req_id},
                            "body": {
                                "msgtype": "text",
                                "text": {"content": "您好，我是 Danmo Work 智能助手，直接发送消息即可开始对话。\n发送 /files 浏览项目文件，/get <路径> 获取文件，/project 切换项目。"},
                            }
                        }))
                        .await;
                }
                "feedback_event" => {
                    let feedback = envelope
                        .pointer("/body/event/feedback_event")
                        .cloned()
                        .unwrap_or(Value::Null);
                    tracing::info!(feedback = %feedback, "wecom feedback received");
                    // Feedback events only accept an empty reply packet.
                    let _ = sender
                        .send(json!({
                            "cmd": "aibot_respond_msg",
                            "headers": {"req_id": req_id},
                            "body": {}
                        }))
                        .await;
                }
                "template_card_event" => {
                    let event_key = envelope
                        .pointer("/body/event/template_card_event/event_key")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let task_id = envelope
                        .pointer("/body/event/template_card_event/task_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let peer = envelope
                        .pointer("/body/from/userid")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let aibot_id = envelope
                        .pointer("/body/aibotid")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let account_id = if aibot_id.is_empty() {
                        settings.bot_id.trim().to_string()
                    } else {
                        aibot_id
                    };
                    if let Some((kind, id, _opt)) = decode_callback_token(&event_key) {
                        if kind == "f" {
                            let chatid_raw = envelope
                                .pointer("/body/chatid")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let chat_type = envelope
                                .pointer("/body/chattype")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let chatid = if chatid_raw.is_empty() {
                                peer.clone()
                            } else {
                                chatid_raw.to_string()
                            };
                            let result = match registered_channel_file(
                                products,
                                "wecom",
                                &account_id,
                                &peer,
                                &id,
                            ) {
                                Some(file) => {
                                    upload_and_send_wecom_file(
                                        sender,
                                        &file,
                                        &req_id,
                                        Some((&chatid, &chat_type)),
                                    )
                                    .await
                                }
                                None => Err("文件不存在或已失效".into()),
                            };
                            let sub = match result {
                                Ok(name) => format!("已发送文件：{name}"),
                                Err(error) => format!("发送失败：{error}"),
                            };
                            let _ = sender
                                .send(json!({
                                    "cmd": "aibot_respond_update_msg",
                                    "headers": {"req_id": req_id},
                                    "body": {
                                        "response_type": "update_template_card",
                                        "template_card": {
                                            "card_type": "button_interaction",
                                            "main_title": {"title": "文件获取"},
                                            "sub_title_text": truncate_chars(&sub, 112),
                                            "button_list": [{
                                                "text": "已完成",
                                                "style": 1,
                                                "key": format!("dw-done-{task_id}"),
                                            }],
                                            "task_id": task_id,
                                        }
                                    }
                                }))
                                .await;
                            continue;
                        }
                    }
                    if let Some(ack) = resolve_interaction_token(
                        products,
                        "wecom",
                        &account_id,
                        &peer,
                        &event_key,
                        None,
                    )
                    .await
                    {
                        // Update the card in place within the 5s deadline.
                        let _ = sender
                            .send(json!({
                                "cmd": "aibot_respond_update_msg",
                                "headers": {"req_id": req_id},
                                "body": {
                                    "response_type": "update_template_card",
                                    "template_card": {
                                        "card_type": "button_interaction",
                                        "main_title": {"title": "已处理"},
                                        "sub_title_text": truncate_chars(&ack, 112),
                                        "button_list": [{
                                            "text": "已完成",
                                            "style": 1,
                                            "key": format!("dw-done-{task_id}"),
                                        }],
                                        "task_id": task_id,
                                    }
                                }
                            }))
                            .await;
                    }
                }
                _ => {}
            }
            continue;
        }
        if cmd != "aibot_msg_callback" {
            continue;
        }
        // Official docs: msgid may be pushed twice; deduplicate.
        let msgid = envelope
            .pointer("/body/msgid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !msgid.is_empty() {
            if seen_set.contains(&msgid) {
                continue;
            }
            seen_set.insert(msgid.clone());
            seen_msgs.push_back(msgid);
            while seen_msgs.len() > 1024 {
                if let Some(old) = seen_msgs.pop_front() {
                    seen_set.remove(&old);
                }
            }
        }
        let Some((mut message, req_id)) = inbound_from_callback(settings, &envelope) else {
            continue;
        };
        let stream_id = new_req_id();
        message.meta.insert("stream_id".into(), stream_id.clone());
        message.meta.insert("req_id".into(), req_id.clone());
        let _ = sender
            .reply_stream(
                &req_id,
                &stream_id,
                CHANNEL_PROCESSING_MESSAGE,
                false,
                message.meta.get("ai_assistant").map(|_| "waiting"),
            )
            .await;
        let sender = sender.clone();
        let config = config.clone();
        let products = products.clone();
        tokio::spawn(async move {
            let mut message = message;
            for media in &mut message.media {
                if !media.path.is_empty() || media.url.is_empty() {
                    continue;
                }
                match download_wecom_media(&media.url, &media.aes_key).await {
                    Ok(bytes) => {
                        if let Ok(path) = save_channel_media(
                            "wecom",
                            &message.account_id,
                            &message.message_id,
                            &media.name,
                            &bytes,
                        ) {
                            media.path = path;
                        }
                    }
                    Err(error) => tracing::warn!(%error, "wecom media download failed"),
                }
            }
            let started_at = std::time::Instant::now();
            let meta_req = message.meta.get("req_id").cloned().unwrap_or_default();
            let meta_stream = message.meta.get("stream_id").cloned().unwrap_or_default();
            let notifier = WecomChannelNotifier {
                sender: sender.clone(),
                req_id: meta_req.clone(),
                stream_id: meta_stream.clone(),
                ai_assistant: message.meta.contains_key("ai_assistant"),
            };
            let reply = match process_inbound(&products, &config, &message, Some(&notifier)).await {
                Ok(reply) => reply,
                Err(error) => format!("处理消息时出错：{error}"),
            };
            let text = if reply.trim().is_empty() {
                "**已完成**\n\n（无文本回复）".to_string()
            } else if reply.trim().starts_with("**失败**") {
                reply.trim().to_string()
            } else {
                format!("**已完成**\n\n{}", reply.trim())
            };
            if started_at.elapsed() > Duration::from_secs(9 * 60) {
                // Streams must finish within 10 minutes; deliver long-task
                // results as a proactive message instead (24h window).
                let _ = sender
                    .reply_stream(
                        &meta_req,
                        &meta_stream,
                        "处理时间较长，结果将以新消息发送。",
                        true,
                        message.meta.get("ai_assistant").map(|_| "waiting"),
                    )
                    .await;
                let chat_type = message.meta.get("chat_type").cloned().unwrap_or_default();
                let chatid = if chat_type == "group" {
                    message.meta.get("chat_id").cloned().unwrap_or_default()
                } else {
                    message.meta.get("userid").cloned().unwrap_or_default()
                };
                if !chatid.is_empty() {
                    if let Err(error) = sender
                        .send_proactive(
                            &chatid,
                            &chat_type,
                            &text,
                            message.meta.get("ai_task_id").map(String::as_str),
                        )
                        .await
                    {
                        tracing::warn!(%error, "wecom proactive send failed");
                    }
                }
            } else if let Err(error) = sender
                .reply_stream(
                    &meta_req,
                    &meta_stream,
                    &text,
                    true,
                    message.meta.get("ai_assistant").map(|_| "finished"),
                )
                .await
            {
                tracing::warn!(%error, "wecom finish stream failed");
                let chat_type = message.meta.get("chat_type").cloned().unwrap_or_default();
                let chatid = message.meta.get("chat_id").cloned().unwrap_or_default();
                let userid = message.meta.get("userid").cloned().unwrap_or_default();
                let receive_id = if chat_type == "group" {
                    chatid.clone()
                } else {
                    userid.clone()
                };
                let _ = products.store().enqueue_channel_outbox(
                    &crate::product::ChannelTarget {
                        channel_type: "wecom".into(),
                        account_id: message.account_id.clone(),
                        receive_id,
                        receive_type: chat_type.clone(),
                        context: json!({"req_id": meta_req, "chatid": chatid, "chat_type": chat_type, "userid": userid}),
                    },
                    &text,
                );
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

#[derive(Debug, Clone)]
struct OutboundMedia {
    kind: String,
    name: String,
    mime_type: String,
    path: String,
    size: u64,
}

fn outbound_media_kind(ext: &str) -> Option<(&'static str, &'static str)> {
    match ext {
        "png" => Some(("image", "image/png")),
        "jpg" | "jpeg" => Some(("image", "image/jpeg")),
        "gif" => Some(("image", "image/gif")),
        "webp" => Some(("image", "image/webp")),
        "bmp" => Some(("image", "image/bmp")),
        "mp4" => Some(("video", "video/mp4")),
        "mp3" => Some(("audio", "audio/mpeg")),
        "wav" => Some(("audio", "audio/wav")),
        "pdf" => Some(("file", "application/pdf")),
        "txt" | "md" | "log" | "csv" | "json" => Some(("file", "text/plain")),
        "doc" | "docx" => Some(("file", "application/msword")),
        "xls" | "xlsx" => Some(("file", "application/vnd.ms-excel")),
        "ppt" | "pptx" => Some(("file", "application/vnd.ms-powerpoint")),
        "zip" => Some(("file", "application/zip")),
        _ => None,
    }
}

fn test_step(name: &str, result: Result<String, String>) -> Value {
    match result {
        Ok(detail) => json!({"name": name, "ok": true, "detail": detail}),
        Err(error) => json!({"name": name, "ok": false, "detail": error}),
    }
}

/// Credential/connectivity diagnosis for the settings "test connection" action.
pub(crate) async fn test_channel_connection(
    state: &AppState,
    channel_type: &str,
) -> Result<Value, crate::ApiError> {
    let config = state.config.clone().ok_or_else(|| {
        crate::ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "config unavailable".to_string(),
        )
    })?;
    let mut steps: Vec<Value> = vec![];
    match channel_type {
        "feishu" => {
            let fs = crate::channels::current_feishu_channel(&config)
                .map_err(crate::ApiError::internal)?;
            if fs.app_id.trim().is_empty() || fs.app_secret.trim().is_empty() {
                steps.push(test_step(
                    "应用凭证",
                    Err("未配置 App ID / App Secret".into()),
                ));
            } else {
                let client = FeishuClient::new(&fs);
                let token = client.tenant_token().await;
                let token_ok = token.is_ok();
                steps.push(test_step(
                    "应用凭证（tenant_access_token）",
                    token.map(|_| "获取成功".into()),
                ));
                if token_ok {
                    steps.push(test_step(
                        "长连接接入（ws endpoint）",
                        client.bootstrap_url().await.map(|_| "获取成功".into()),
                    ));
                }
            }
        }
        "qq" => {
            let qc =
                crate::channels::current_qq_channel(&config).map_err(crate::ApiError::internal)?;
            if qc.app_id.trim().is_empty() || qc.client_secret.trim().is_empty() {
                steps.push(test_step(
                    "应用凭证",
                    Err("未配置 App ID / Client Secret".into()),
                ));
            } else {
                let client = QqClient::new(&qc);
                let token = client.access_token().await;
                let token_ok = token.is_ok();
                steps.push(test_step(
                    "应用凭证（access_token）",
                    token.map(|_| "获取成功".into()),
                ));
                if token_ok {
                    let gateway = client.gateway_url().await;
                    steps.push(test_step(
                        "网关接入（/gateway）",
                        gateway.map(|_| "获取成功（注意正式环境 IP 白名单）".into()),
                    ));
                }
            }
        }
        "wecom" => {
            let wc = current_wecom_channel(&config).map_err(crate::ApiError::internal)?;
            if wc.bot_id.trim().is_empty() || wc.secret.trim().is_empty() {
                steps.push(test_step(
                    "机器人凭证",
                    Err("未配置 Bot ID / Secret".into()),
                ));
            } else {
                let ws_url = if wc.ws_url.trim().is_empty() {
                    DEFAULT_WECOM_WS_URL.to_string()
                } else {
                    wc.ws_url.trim().to_string()
                };
                match tokio::time::timeout(Duration::from_secs(10), connect_async(&ws_url)).await {
                    Ok(Ok((ws, _))) => {
                        steps.push(test_step("WebSocket 连接", Ok("已连接".into())));
                        let (mut sink, mut stream) = ws.split();
                        let req_id = new_req_id();
                        let subscribe = sink
                            .send(Message::Text(
                                json!({
                                    "cmd": "aibot_subscribe",
                                    "headers": {"req_id": req_id},
                                    "body": {"bot_id": wc.bot_id, "secret": wc.secret},
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .map_err(|error| error.to_string());
                        match subscribe {
                            Ok(()) => {
                                let ack =
                                    tokio::time::timeout(Duration::from_secs(10), stream.next())
                                        .await;
                                let detail = match ack {
                                    Ok(Some(Ok(Message::Text(text)))) => {
                                        match serde_json::from_str::<Value>(text.as_ref()) {
                                            Ok(value) => {
                                                let errcode = value
                                                    .get("errcode")
                                                    .and_then(Value::as_i64)
                                                    .unwrap_or(0);
                                                if errcode == 0 {
                                                    Ok("订阅成功".into())
                                                } else {
                                                    Err(format!(
                                                        "订阅失败 code={errcode}（检查 Bot ID / Secret）"
                                                    ))
                                                }
                                            }
                                            Err(_) => Err("订阅回执解析失败".into()),
                                        }
                                    }
                                    _ => Err("订阅回执超时".into()),
                                };
                                steps.push(test_step("机器人订阅（aibot_subscribe）", detail));
                            }
                            Err(error) => {
                                steps.push(test_step("机器人订阅", Err(error)));
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        steps.push(test_step("WebSocket 连接", Err(error.to_string())));
                    }
                    Err(_) => {
                        steps.push(test_step("WebSocket 连接", Err("连接超时".into())));
                    }
                }
            }
        }
        "weixin" => {
            let products = state.products.clone().ok_or_else(|| {
                crate::ApiError::new(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "weixin bridge unavailable".to_string(),
                )
            })?;
            let accounts = products
                .store()
                .list_weixin_accounts()
                .map_err(|error| crate::ApiError::internal(error.to_string()))?;
            let Some(account) = accounts.iter().find(|a| !a.token.trim().is_empty()) else {
                steps.push(test_step("微信账号", Err("尚未扫码添加微信账号".into())));
                let ok = false;
                return Ok(json!({"ok": ok, "steps": steps}));
            };
            let client = WeixinClient::new();
            let base = weixin_account_base_url(account);
            let probe = client
                .get_updates(account, &base, &account.sync_buf, 2000)
                .await;
            let detail = match probe {
                Ok(value) => {
                    let ret = value.get("ret").and_then(Value::as_i64).unwrap_or(0);
                    let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
                    if ret == -14 || errcode == -14 {
                        Err("token 已失效，请重新扫码登录".into())
                    } else if ret != 0 || errcode != 0 {
                        Err(format!("探测失败 ret={ret} errcode={errcode}"))
                    } else {
                        Ok("账号在线（长轮询探测正常）".into())
                    }
                }
                Err(error) => Err(error),
            };
            steps.push(test_step("微信账号（getupdates 探测）", detail));
        }
        _ => {
            return Err(crate::ApiError::new(
                axum::http::StatusCode::BAD_REQUEST,
                format!("unknown channel {channel_type}"),
            ));
        }
    }
    let ok = steps.iter().all(|step| step["ok"] == json!(true));
    Ok(json!({"ok": ok, "steps": steps}))
}

static CHANNEL_PAIR_CODES: std::sync::LazyLock<
    StdMutex<HashMap<String, (String, std::time::Instant)>>,
> = std::sync::LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Short-lived code binding a chat peer to a project: desktop generates it,
/// user sends `/pair <code>` in any channel conversation.
pub(crate) fn create_channel_pair_code(project_id: &str) -> String {
    let mut codes = CHANNEL_PAIR_CODES.lock().unwrap();
    codes.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(300));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(1);
    let mut code = format!("{:06}", nanos % 1_000_000);
    let mut salt = 0u64;
    while codes.contains_key(&code) && salt < 100 {
        salt += 1;
        code = format!("{:06}", (nanos + salt * 7919) % 1_000_000);
    }
    codes.insert(
        code.clone(),
        (project_id.to_string(), std::time::Instant::now()),
    );
    code
}

fn consume_channel_pair_code(code: &str) -> Option<String> {
    let mut codes = CHANNEL_PAIR_CODES.lock().unwrap();
    let (project_id, at) = codes.remove(code.trim())?;
    if at.elapsed() > Duration::from_secs(300) {
        return None;
    }
    Some(project_id)
}
fn human_size(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1 << 20) as f64)
    } else if bytes >= 1 << 10 {
        format!("{:.1} KB", bytes as f64 / (1 << 10) as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Channel file browser: `/files [subdir]` lists the project directory,
/// `/get <path>` delivers a file through the outbound media pipeline.
/// Paths are confined to the project root (no arbitrary host file reads).
async fn handle_files_command(
    command: &str,
    is_get: bool,
    project_dir: &str,
    notifier: Option<&dyn ChannelNotifier>,
) -> Result<String, String> {
    if project_dir.trim().is_empty() {
        return Ok("当前项目未设置本地目录，无法浏览文件。".into());
    }
    let root = std::path::Path::new(project_dir.trim());
    let Ok(canonical_root) = root.canonicalize() else {
        return Ok("项目目录不可访问。".into());
    };
    let arg = command.split_whitespace().nth(1).unwrap_or("").trim();
    if is_get {
        if arg.is_empty() {
            return Ok("用法：/get <文件路径>（发送 /files 查看列表）".into());
        }
        let candidate = if arg.starts_with('/') {
            std::path::PathBuf::from(arg)
        } else {
            root.join(arg)
        };
        let Ok(canonical) = candidate.canonicalize() else {
            return Ok(format!("文件不存在：{arg}"));
        };
        if !canonical.starts_with(&canonical_root) {
            return Ok("出于安全考虑，只能获取当前项目目录内的文件。".into());
        }
        let Ok(meta) = std::fs::metadata(&canonical) else {
            return Ok(format!("文件不可读：{arg}"));
        };
        if !meta.is_file() {
            return Ok("这不是文件，目录请用 /files 浏览。".into());
        }
        if is_sensitive_media(&canonical.to_string_lossy()) {
            return Ok("敏感文件（密钥/凭据类），禁止通过渠道发送。".into());
        }
        let ext = std::path::Path::new(&canonical)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let Some((kind, mime)) = outbound_media_kind(&ext) else {
            return Ok(format!("暂不支持发送 .{ext} 类型的文件。"));
        };
        if meta.len() == 0 || meta.len() > 100 << 20 {
            return Ok("文件为空或超过 100 MB，无法发送。".into());
        }
        let name = canonical
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("file.bin")
            .to_string();
        let media = OutboundMedia {
            kind: kind.into(),
            name: name.clone(),
            mime_type: mime.into(),
            path: canonical.to_string_lossy().to_string(),
            size: meta.len(),
        };
        if let Some(notifier) = notifier {
            let delivered = notifier.notify_media(std::slice::from_ref(&media)).await;
            if delivered > 0 {
                return Ok(format!("已发送文件：{name}"));
            }
            return Ok(format!("文件发送失败（可能超出平台大小/格式限制）：{name}"));
        }
        return Ok(format!("文件路径：{}", canonical.display()));
    }
    let dir = if arg.is_empty() {
        canonical_root.clone()
    } else {
        canonical_root.join(arg)
    };
    let Ok(dir) = dir.canonicalize() else {
        return Ok(format!("目录不存在：{arg}"));
    };
    if !dir.starts_with(&canonical_root) {
        return Ok("只能浏览项目目录内的文件。".into());
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(format!("无法读取目录：{arg}"));
    };
    let mut dirs: Vec<String> = vec![];
    let mut files: Vec<(String, u64)> = vec![];
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if is_sensitive_media_path(&entry.path().to_string_lossy()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            dirs.push(name);
        } else if meta.is_file() {
            files.push((name, meta.len()));
        }
    }
    dirs.sort();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if dirs.is_empty() && files.is_empty() {
        return Ok("目录为空。".into());
    }
    let mut lines: Vec<String> = vec![];
    for name in dirs.iter().take(15) {
        lines.push(format!("📁 {name}/"));
    }
    for (name, size) in files.iter().take(30) {
        lines.push(format!("📄 {name}  ({})", human_size(*size)));
    }
    let total = dirs.len() + files.len();
    let shown = dirs.len().min(15) + files.len().min(30);
    let mut reply = format!("项目文件 /{arg}：\n\n{}", lines.join("\n"));
    if shown < total {
        reply.push_str(&format!("\n…（共 {total} 项，仅显示前 {shown} 项）"));
    }
    reply.push_str("\n\n发送 /get <路径> 获取文件，/files <子目录> 继续浏览。");
    Ok(reply)
}
/// Path-based sensitive artifact detection (credentials/keys). These must
/// never leave the host through IM channels, even on explicit fetch.
fn is_sensitive_media_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    for dir in [
        "/.ssh/",
        "/.aws/",
        "/.gnupg/",
        "/.kube/",
        "/.config/gcloud/",
    ] {
        if lower.contains(dir) {
            return true;
        }
    }
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_lowercase();
    if name == ".env" || name.starts_with(".env.") {
        return true;
    }
    for exact in [
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "id_dsa",
        "credentials",
        "secrets",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        "shadow",
        "passwd",
    ] {
        if name == exact || name.starts_with(&format!("{exact}.")) {
            return true;
        }
    }
    let ext = std::path::Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    matches!(
        ext,
        "pem" | "key" | "p12" | "pfx" | "kdbx" | "keystore" | "jks"
    )
}

/// Content-based detection for small files: private keys and common cloud /
/// platform credential patterns.
fn is_sensitive_media_content(path: &str) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() > 1 << 20 {
        return false;
    }
    let Ok(data) = std::fs::read(path) else {
        return false;
    };
    let text = String::from_utf8_lossy(&data);
    if text.contains("PRIVATE KEY-----") {
        return true;
    }
    for prefix in ["ghp_", "github_pat_", "xoxb-", "xoxp-", "sk-ant-"] {
        if text.contains(prefix) {
            return true;
        }
    }
    for marker in ["AKIA", "ASIA"] {
        let mut rest: &str = text.as_ref();
        while let Some(pos) = rest.find(marker) {
            let tail = &rest[pos + 4..];
            if tail.len() >= 16
                && tail[..16]
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            {
                return true;
            }
            rest = &rest[pos + 4..];
        }
    }
    false
}

fn is_sensitive_media(path: &str) -> bool {
    is_sensitive_media_path(path) || is_sensitive_media_content(path)
}
/// Scan the final reply for local artifact paths (absolute, ~/ or
/// project-relative) and attach the ones that exist. Best effort: the agent
/// mentions produced files in its answer; we deliver them as native media.
fn collect_outbound_media(text: &str, project_dir: &str) -> Vec<OutboundMedia> {
    let mut out: Vec<OutboundMedia> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let home = std::env::var("HOME").unwrap_or_default();
    for token in text.split_whitespace() {
        let token = token.trim_matches(|c: char| {
            matches!(
                c,
                '`' | '*'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '<'
                    | '>'
                    | ','
                    | ';'
                    | ':'
                    | '，'
                    | '。'
                    | '：'
                    | '；'
                    | '（'
                    | '）'
            )
        });
        let token = token.trim_end_matches('.');
        if token.is_empty() || token.contains("://") {
            continue;
        }
        if !(token.starts_with('/') || token.starts_with("~/") || token.contains('/')) {
            continue;
        }
        let ext = std::path::Path::new(token)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let Some((kind, mime)) = outbound_media_kind(&ext) else {
            continue;
        };
        let expanded = if let Some(rest) = token.strip_prefix("~/") {
            format!("{home}/{rest}")
        } else {
            token.to_string()
        };
        let path = if expanded.starts_with('/') {
            std::path::PathBuf::from(&expanded)
        } else if !project_dir.trim().is_empty() {
            std::path::Path::new(project_dir.trim()).join(&expanded)
        } else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > 100 << 20 {
            continue;
        }
        let canonical = path.canonicalize().unwrap_or(path);
        if is_sensitive_media(&canonical.to_string_lossy()) {
            continue;
        }
        let key = canonical.to_string_lossy().to_string();
        if !seen.insert(key) {
            continue;
        }
        let name = canonical
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("file.bin")
            .to_string();
        out.push(OutboundMedia {
            kind: kind.into(),
            name,
            mime_type: mime.into(),
            path: canonical.to_string_lossy().to_string(),
            size: meta.len(),
        });
        if out.len() >= 3 {
            break;
        }
    }
    out
}

/// Files created/modified by this turn (from the tool file-change journal),
/// confined to the project root. Latest record per path wins; deletes skip.
fn turn_generated_media(
    products: &ProductManager,
    session_id: &str,
    turn_id: &str,
    project_dir: &str,
) -> Vec<OutboundMedia> {
    if project_dir.trim().is_empty() {
        return vec![];
    }
    let Ok(root) = std::path::Path::new(project_dir.trim()).canonicalize() else {
        return vec![];
    };
    let Ok(changes) = products.store().file_changes(session_id, turn_id, 0) else {
        return vec![];
    };
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out: Vec<OutboundMedia> = vec![];
    for change in changes.iter().rev() {
        if change.op == "delete" || change.path.trim().is_empty() {
            continue;
        }
        let Ok(canonical) = std::path::Path::new(&change.path).canonicalize() else {
            continue;
        };
        if !canonical.starts_with(&root) {
            continue;
        }
        let key = canonical.to_string_lossy().to_string();
        if !seen.insert(key) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&canonical) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > 100 << 20 {
            continue;
        }
        if is_sensitive_media(&canonical.to_string_lossy()) {
            continue;
        }
        let ext = canonical
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let Some((kind, mime)) = outbound_media_kind(&ext) else {
            continue;
        };
        let name = canonical
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("file.bin")
            .to_string();
        out.push(OutboundMedia {
            kind: kind.into(),
            name,
            mime_type: mime.into(),
            path: canonical.to_string_lossy().to_string(),
            size: meta.len(),
        });
        if out.len() >= 3 {
            break;
        }
    }
    out.reverse();
    out
}

/// Build the final channel reply: append the turn-generated file list to the
/// report text and attach the files (generated first, then paths mentioned in
/// the text), so the list is informational and the native file messages right
/// below it are the click-to-view targets.
#[allow(clippy::too_many_arguments)]
fn finalize_channel_reply(
    products: &ProductManager,
    session_id: &str,
    turn_id: &str,
    project_dir: &str,
    parts: &[String],
    tool_lines: &[String],
    failed: bool,
) -> CollectedReply {
    let text = final_channel_reply(parts, tool_lines);
    let mut media = turn_generated_media(products, session_id, turn_id, project_dir);
    for item in collect_outbound_media(&text, project_dir) {
        if media.len() >= 3 {
            break;
        }
        if !media.iter().any(|existing| existing.path == item.path) {
            media.push(item);
        }
    }
    let text = if media.is_empty() {
        text
    } else {
        let list: Vec<String> = media
            .iter()
            .map(|item| {
                let rel = std::path::Path::new(&item.path)
                    .strip_prefix(project_dir.trim())
                    .map(|value| value.to_string_lossy().to_string())
                    .unwrap_or_else(|_| item.path.clone());
                format!("- {rel} ({})", human_size(item.size))
            })
            .collect();
        format!(
            "{text}\n\n📎 本次生成的文件（点击下方按钮获取，或发送 /get <路径>）：\n{}",
            list.join("\n")
        )
    };
    CollectedReply {
        text,
        failed,
        media,
    }
}
struct UploadCacheEntry {
    value: String,
    expires: std::time::Instant,
}

static UPLOAD_CACHE: std::sync::LazyLock<StdMutex<HashMap<String, UploadCacheEntry>>> =
    std::sync::LazyLock::new(|| StdMutex::new(HashMap::new()));

fn upload_cache_get(key: &str) -> Option<String> {
    let mut cache = UPLOAD_CACHE.lock().unwrap();
    match cache.get(key) {
        Some(entry) if entry.expires > std::time::Instant::now() => Some(entry.value.clone()),
        Some(_) => {
            cache.remove(key);
            None
        }
        None => None,
    }
}

fn upload_cache_put(key: &str, value: &str, ttl: Duration) {
    let mut cache = UPLOAD_CACHE.lock().unwrap();
    cache.retain(|_, entry| entry.expires > std::time::Instant::now());
    if cache.len() > 256 {
        cache.clear();
    }
    cache.insert(
        key.to_string(),
        UploadCacheEntry {
            value: value.to_string(),
            expires: std::time::Instant::now() + ttl,
        },
    );
}

fn sha1_hex(data: &[u8]) -> String {
    use sha1::Digest;
    let digest = sha1::Sha1::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn md5_hex(data: &[u8]) -> String {
    use md5::Digest;
    let digest = md5::Md5::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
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
    let mut media: Vec<InboundMedia> = vec![];
    let mut text = match msg_type {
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
        "image" => {
            if let Some(item) = body.get("image").and_then(|v| wecom_media_from(v, "image")) {
                media.push(item);
            }
            String::new()
        }
        "file" => {
            if let Some(item) = body.get("file").and_then(|v| wecom_media_from(v, "file")) {
                media.push(item);
            }
            String::new()
        }
        "video" => {
            if let Some(item) = body.get("video").and_then(|v| wecom_media_from(v, "video")) {
                media.push(item);
            }
            String::new()
        }
        "mixed" => {
            let mut texts: Vec<String> = vec![];
            if let Some(items) = body.pointer("/mixed/msg_item").and_then(Value::as_array) {
                for item in items {
                    match item
                        .get("msgtype")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                    {
                        "text" => {
                            let part = strip_at_mention(
                                item.pointer("/text/content")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .trim(),
                            );
                            if !part.is_empty() {
                                texts.push(part);
                            }
                        }
                        "image" => {
                            if let Some(part) =
                                item.get("image").and_then(|v| wecom_media_from(v, "image"))
                            {
                                media.push(part);
                            }
                        }
                        _ => {}
                    }
                }
            }
            texts.join("\n")
        }
        _ => return None,
    };
    if let Some(quote) = body.get("quote") {
        let quoted = wecom_quote_text(quote);
        if !quoted.is_empty() {
            text = if text.is_empty() {
                format!("[引用] {quoted}")
            } else {
                format!("[引用] {quoted}\n\n{text}")
            };
        }
    }
    if text.is_empty() && media.is_empty() {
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
    if let Some(compat) = body.get("compat_info") {
        if compat.get("source").and_then(Value::as_str) == Some("ai_assistant") {
            meta.insert("ai_assistant".into(), "true".into());
            if let Some(task_id) = compat
                .pointer("/from_ai_assistant/task_id")
                .and_then(Value::as_str)
            {
                meta.insert("ai_task_id".into(), task_id.to_string());
            }
        }
    }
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
            media,
        },
        req_id,
    ))
}

fn wecom_media_from(item: &Value, kind: &str) -> Option<InboundMedia> {
    let url = item
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if url.is_empty() {
        return None;
    }
    let aes_key = item
        .get("aeskey")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let (name, mime) = match kind {
        "image" => ("image.jpg", "image/jpeg"),
        "video" => ("video.mp4", "video/mp4"),
        _ => ("file.bin", ""),
    };
    Some(InboundMedia {
        kind: kind.into(),
        name: name.into(),
        mime_type: mime.into(),
        url,
        aes_key,
        ..Default::default()
    })
}

fn wecom_quote_text(quote: &Value) -> String {
    match quote
        .get("msgtype")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "text" => quote
            .pointer("/text/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        "voice" => quote
            .pointer("/voice/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        "mixed" => quote
            .pointer("/mixed/msg_item")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.pointer("/text/content").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn decode_wecom_aes_key(spec: &str) -> Result<[u8; 32], String> {
    let spec = spec.trim();
    // New docs: raw 32-byte key; official SDKs: Base64 (43/44 chars).
    if spec.len() == 32 {
        let mut key = [0u8; 32];
        key.copy_from_slice(spec.as_bytes());
        return Ok(key);
    }
    let raw = BASE64
        .decode(spec)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(spec))
        .map_err(|error| format!("wecom aes: decode key: {error}"))?;
    if raw.len() == 32 {
        let mut key = [0u8; 32];
        key.copy_from_slice(&raw);
        return Ok(key);
    }
    Err(format!("wecom aes: unsupported key length {}", raw.len()))
}

fn decrypt_wecom_media(ciphertext: &[u8], key_spec: &str) -> Result<Vec<u8>, String> {
    use aes::cipher::{BlockDecrypt, KeyInit};
    let key = decode_wecom_aes_key(key_spec)?;
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(format!(
            "wecom aes: invalid ciphertext length {}",
            ciphertext.len()
        ));
    }
    let cipher = aes::Aes256::new_from_slice(&key).map_err(|error| error.to_string())?;
    let mut iv: [u8; 16] = key[..16].try_into().map_err(|_| "wecom aes: iv")?;
    let mut plain = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.as_chunks::<16>().0 {
        let mut block = aes::cipher::generic_array::GenericArray::clone_from_slice(chunk);
        let encrypted = block;
        cipher.decrypt_block(&mut block);
        for index in 0..16 {
            block[index] ^= iv[index];
        }
        plain.extend_from_slice(&block);
        iv = encrypted.into();
    }
    // PKCS#7 padded to 32-byte multiples (official media crypto).
    let pad = *plain
        .last()
        .ok_or_else(|| "wecom aes: empty plaintext".to_string())? as usize;
    if pad == 0 || pad > 32 || pad > plain.len() {
        return Err("wecom aes: bad pkcs7 padding".into());
    }
    if !plain[plain.len() - pad..]
        .iter()
        .all(|byte| *byte as usize == pad)
    {
        return Err("wecom aes: bad pkcs7 padding".into());
    }
    plain.truncate(plain.len() - pad);
    Ok(plain)
}

async fn download_wecom_media(url: &str, aes_key: &str) -> Result<Vec<u8>, String> {
    let response = reqwest::Client::new()
        .get(url)
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("wecom media download HTTP {status}"));
    }
    if let Some(length) = response.content_length() {
        if length > 100 << 20 {
            return Err("wecom media exceeds 100 MiB".into());
        }
    }
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    if bytes.len() > 100 << 20 {
        return Err("wecom media exceeds 100 MiB".into());
    }
    if aes_key.trim().is_empty() {
        return Ok(bytes.to_vec());
    }
    decrypt_wecom_media(&bytes, aes_key)
}
fn render_tool_line(line: &str) -> String {
    let line = line.trim();
    let Some((icon, rest)) = line.split_once(' ') else {
        return line.to_string();
    };
    match rest.split_once(" · ") {
        Some((name, desc)) => format!("{icon} **{name}** · {desc}"),
        None => format!("{icon} **{rest}**"),
    }
}

fn strip_markdown_for_plain(value: &str) -> String {
    value
        .lines()
        .map(|line| {
            let line = line.trim_start();
            let line = line.strip_prefix("> ").unwrap_or(line);
            let line = line.trim_start_matches('#').trim_start();
            line.replace("**", "").replace("__", "").replace('`', "")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn new_wecom_task_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("dw{nanos}")
}

fn build_wecom_button_card(
    title: &str,
    desc: &str,
    sub_title: &str,
    actions: &[(String, String)],
    task_id: &str,
) -> Value {
    let buttons: Vec<Value> = actions
        .iter()
        .take(6)
        .map(|(key, label)| {
            let lower = label.to_lowercase();
            let style = if lower.contains("拒绝") || lower.contains("deny") {
                2
            } else {
                1
            };
            json!({
                "text": truncate_chars(label.trim(), 10),
                "style": style,
                "key": key,
            })
        })
        .collect();
    let mut card = json!({
        "card_type": "button_interaction",
        "main_title": {
            "title": truncate_chars(title.trim(), 36),
            "desc": truncate_chars(desc.trim(), 112),
        },
        "button_list": buttons,
        "task_id": task_id,
    });
    if !sub_title.trim().is_empty() {
        card["sub_title_text"] = json!(truncate_chars(sub_title.trim(), 112));
    }
    card
}

fn append_card_footer(card: &mut Value, footer: &str) {
    if let Some(elements) = card
        .pointer_mut("/body/elements")
        .and_then(Value::as_array_mut)
    {
        elements.push(json!({
            "tag": "note",
            "elements": [{"tag": "plain_text", "content": footer}],
        }));
    }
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
    allowed_users: Vec<String>,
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
    let allowed_users = section
        .get("allowedUsers")
        .or_else(|| section.get("allowed_users"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(ChannelDefaults {
        agent_id: text("defaultAgentId", "default_agent_id"),
        model_id: text("defaultModelId", "default_model_id"),
        project_id: text("projectId", "project_id"),
        auto_approve,
        allowed_users,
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
    /// Deliver outbound media (agent artifacts) as native platform messages.
    /// Returns the number of items successfully delivered.
    async fn notify_media(&self, _media: &[OutboundMedia]) -> usize {
        0
    }
    /// Present the turn-generated file list as interactive fetch entries.
    /// Default delivery is lazy: files upload only when the user clicks.
    async fn notify_files(&self, _files: &[OutboundMedia]) {}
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
    ai_assistant: bool,
}
#[async_trait::async_trait]
impl ChannelNotifier for WecomChannelNotifier {
    async fn notify(&self, text: &str) {
        let _ = self
            .sender
            .reply_stream(
                &self.req_id,
                &self.stream_id,
                text,
                false,
                self.ai_assistant.then_some("waiting"),
            )
            .await;
    }

    async fn notify_progress(&self, text: &str) {
        self.notify(text).await;
    }

    async fn notify_permission(&self, approval_id: &str, tool: &str, summary: &str) {
        if self.ai_assistant {
            // Smart-assistant replies do not support template cards.
            self.notify(&format_permission_text(tool, summary)).await;
            return;
        }
        // Clickable button_interaction card; text menu as fallback.
        let card = build_wecom_button_card(
            "工具授权",
            &format!("工具：{}", tool.trim()),
            summary,
            &permission_actions(approval_id),
            &new_wecom_task_id(),
        );
        if self.sender.reply_card(&self.req_id, card).await.is_ok() {
            return;
        }
        self.notify(&format_permission_text(tool, summary)).await;
    }

    async fn notify_ask(&self, payload: &Value) {
        if self.ai_assistant {
            self.notify(&format_ask_text(payload)).await;
            return;
        }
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
        if form_fields == 0 && !options.is_empty() && options.len() <= 6 {
            let question = payload
                .get("question")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let card = build_wecom_button_card(
                "需要你的确认",
                question,
                "",
                &ask_actions(ask_id, &options),
                &new_wecom_task_id(),
            );
            if self.sender.reply_card(&self.req_id, card).await.is_ok() {
                return;
            }
        }
        self.notify(&format_ask_text(payload)).await;
    }

    async fn notify_project_picker(
        &self,
        projects: &[(String, String)],
        _current: &str,
        text: &str,
    ) -> bool {
        if projects.len() <= 6 {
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
            let card = build_wecom_button_card(
                "切换项目",
                text.trim(),
                "",
                &actions,
                &new_wecom_task_id(),
            );
            if self.sender.reply_card(&self.req_id, card).await.is_ok() {
                return true;
            }
        }
        false
    }

    async fn notify_media(&self, media: &[OutboundMedia]) -> usize {
        let mut delivered = 0usize;
        for item in media {
            let ext = std::path::Path::new(&item.name)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_lowercase();
            let (media_type, limit) = match item.kind.as_str() {
                "image" if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif") => {
                    ("image", 10 << 20)
                }
                "video" if ext == "mp4" => ("video", 10 << 20),
                "audio" if ext == "amr" => ("voice", 2 << 20),
                _ => ("file", 20 << 20),
            };
            if item.size > limit {
                tracing::warn!(name = %item.name, size = item.size, "wecom media exceeds platform limit; skipped");
                continue;
            }
            let Ok(data) = std::fs::read(&item.path) else {
                continue;
            };
            match self
                .sender
                .upload_media(media_type, &item.name, &data)
                .await
            {
                Ok(media_id) => {
                    let body = match media_type {
                        "image" => json!({"msgtype": "image", "image": {"media_id": media_id}}),
                        "video" => json!({"msgtype": "video", "video": {"media_id": media_id}}),
                        "voice" => json!({"msgtype": "voice", "voice": {"media_id": media_id}}),
                        _ => json!({"msgtype": "file", "file": {"media_id": media_id}}),
                    };
                    let _ = self
                        .sender
                        .send(json!({
                            "cmd": "aibot_respond_msg",
                            "headers": {"req_id": self.req_id},
                            "body": body,
                        }))
                        .await;
                    delivered += 1;
                }
                Err(error) => {
                    tracing::warn!(%error, name = %item.name, "wecom media upload failed")
                }
            }
        }
        delivered
    }

    async fn notify_files(&self, files: &[OutboundMedia]) {
        if files.is_empty() {
            return;
        }
        if self.ai_assistant {
            let list: Vec<String> = files
                .iter()
                .map(|item| format!("- {}", item.name))
                .collect();
            self.notify(&format!(
                "本次生成的文件（/get <路径> 获取）：\n{}",
                list.join("\n")
            ))
            .await;
            return;
        }
        let actions: Vec<(String, String)> = files
            .iter()
            .take(6)
            .map(|item| {
                (
                    encode_callback("f", &channel_file_id(&item.path), ""),
                    item.name.clone(),
                )
            })
            .collect();
        let card = build_wecom_button_card(
            "本次生成的文件",
            "点击按钮获取文件",
            "",
            &actions,
            &new_wecom_task_id(),
        );
        if self.sender.reply_card(&self.req_id, card).await.is_err() {
            let list: Vec<String> = files
                .iter()
                .map(|item| format!("- {}", item.name))
                .collect();
            self.notify(&format!(
                "本次生成的文件（/get <路径> 获取）：\n{}",
                list.join("\n")
            ))
            .await;
        }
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
        // Native "typing" indicator (c2c only, best effort).
        let _ = self.client.send_input_notify(&self.inbound).await;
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
        if body.is_empty() {
            return;
        }
        // replace-mode frames must extend the already-sent content; skip
        // updates that would rewrite the prefix (tool-line churn).
        let content = format!("{CHANNEL_PROCESSING_MESSAGE}\n\n{body}");
        if !content.starts_with(handle.last_content.as_str()) {
            return;
        }
        handle.index += 1;
        if self
            .client
            .update_stream(
                &self.inbound,
                &handle.stream_id,
                handle.seq,
                handle.index,
                &content,
                false,
            )
            .await
            .is_ok()
        {
            handle.last_content = content;
        }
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

    async fn notify_media(&self, media: &[OutboundMedia]) -> usize {
        let mut delivered = 0usize;
        for item in media {
            let Ok(data) = std::fs::read(&item.path) else {
                continue;
            };
            match self
                .client
                .upload_media_auto(&self.inbound, &item.kind, &item.name, &data)
                .await
            {
                Ok(file_info) => {
                    if let Err(error) = self.client.send_media(&self.inbound, &file_info).await {
                        tracing::warn!(%error, name = %item.name, "qq media send failed");
                    } else {
                        delivered += 1;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, name = %item.name, "qq media upload failed")
                }
            }
        }
        delivered
    }

    async fn notify_files(&self, files: &[OutboundMedia]) {
        if files.is_empty() {
            return;
        }
        let actions: Vec<(String, String)> = files
            .iter()
            .take(6)
            .map(|item| {
                (
                    encode_callback("f", &channel_file_id(&item.path), ""),
                    item.name.clone(),
                )
            })
            .collect();
        let list: Vec<String> = files
            .iter()
            .map(|item| format!("- {} ({})", item.name, human_size(item.size)))
            .collect();
        let _ = self
            .client
            .send_markdown_actions(
                &self.inbound,
                &format!("**本次生成的文件**\n\n{}\n\n点击按钮获取", list.join("\n")),
                &actions,
            )
            .await;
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
    card_id: Arc<AsyncMutex<Option<String>>>,
    sequence: Arc<AtomicI64>,
    last_update: Arc<AsyncMutex<tokio::time::Instant>>,
    started_at: Arc<AsyncMutex<Option<tokio::time::Instant>>>,
}
impl FeishuChannelNotifier {
    async fn present_card(&self, card: &Value) {
        let placeholder = self.placeholder_id.lock().await.clone();
        if let Some(message_id) = placeholder {
            if self.client.patch_content(&message_id, card).await.is_ok() {
                return;
            }
        }
        let _ = self
            .client
            .send_card(&self.receive_id, &self.receive_type, card)
            .await;
    }

    async fn end_streaming(&self) {
        let card_id = self.card_id.lock().await.take();
        if let Some(card_id) = card_id {
            let seq = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = self.client.finish_streaming_card(&card_id, seq).await;
        }
    }

    async fn stream_text(&self, text: &str) -> bool {
        let card_id = self.card_id.lock().await.clone();
        let Some(card_id) = card_id else {
            return false;
        };
        let seq = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        if self
            .client
            .update_card_element(&card_id, "stream_md", text, seq)
            .await
            .is_ok()
        {
            return true;
        }
        *self.card_id.lock().await = None;
        false
    }

    async fn finish(&self, text: &str, failed: bool) -> bool {
        let card_id = self.card_id.lock().await.clone();
        if let Some(card_id) = card_id {
            let seq = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            let updated = self
                .client
                .update_card_element(&card_id, "stream_md", text, seq)
                .await
                .is_ok();
            let seq = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            let finished = self
                .client
                .finish_streaming_card(&card_id, seq)
                .await
                .is_ok();
            *self.card_id.lock().await = None;
            if updated && finished {
                return true;
            }
        }
        let footer = self
            .started_at
            .lock()
            .await
            .map(|started| format!("耗时 {} 秒 · Danmo Work", started.elapsed().as_secs()));
        let placeholder = self.placeholder_id.lock().await.clone();
        if self.rich_progress {
            let mut card =
                build_progress_card(if failed { "失败" } else { "已完成" }, text, &[], &[]);
            if let Some(footer) = &footer {
                append_card_footer(&mut card, footer);
            }
            if let Some(message_id) = &placeholder {
                if self.client.patch_card(message_id, &card).await.is_ok() {
                    return true;
                }
            }
            if self
                .client
                .send_card(&self.receive_id, &self.receive_type, &card)
                .await
                .is_ok()
            {
                return true;
            }
        } else if let Some(message_id) = &placeholder {
            if self.client.patch_text(message_id, text).await.is_ok() {
                return true;
            }
        }
        if let Err(error) = self
            .client
            .send_text(&self.receive_id, &self.receive_type, text)
            .await
        {
            tracing::warn!(%error, "feishu send reply failed");
            return false;
        }
        true
    }
}
#[async_trait::async_trait]
impl ChannelNotifier for FeishuChannelNotifier {
    async fn notify(&self, text: &str) {
        if self.stream_text(text).await {
            return;
        }
        let placeholder = self.placeholder_id.lock().await.clone();
        if let Some(message_id) = placeholder {
            if self.rich_progress {
                let card = build_progress_card("执行中…", text, &[], &[]);
                if self.client.patch_content(&message_id, &card).await.is_ok() {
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
        *self.started_at.lock().await = Some(tokio::time::Instant::now());
        if self.rich_progress {
            // CardKit streaming typewriter (requires cardkit:card:write);
            // fall back to a regular progress card when unavailable.
            if let Ok(card_id) = self
                .client
                .create_streaming_card(CHANNEL_PROCESSING_MESSAGE)
                .await
            {
                if let Ok(Some(message_id)) = self
                    .client
                    .send_card_id(&self.receive_id, &self.receive_type, &card_id)
                    .await
                {
                    *self.card_id.lock().await = Some(card_id);
                    *self.placeholder_id.lock().await = Some(message_id);
                    *self.progress_body.lock().await = CHANNEL_PROCESSING_MESSAGE.to_string();
                    self.started.store(true, Ordering::SeqCst);
                    return;
                }
            }
        }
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
        self.end_streaming().await;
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
        // Streaming cards cannot carry interactive updates; finish first.
        self.end_streaming().await;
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
        self.end_streaming().await;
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
        {
            let mut last = self.last_update.lock().await;
            // Official streaming throttle reference: 100ms / 50 chars.
            if last.elapsed() < Duration::from_millis(100) {
                return;
            }
            *last = tokio::time::Instant::now();
        }
        if self.stream_text(text).await {
            return;
        }
        if self.rich_progress {
            let card = build_progress_card("执行中…", text, &[], &[]);
            self.present_card(&card).await;
        } else {
            self.notify(text).await;
        }
    }

    async fn notify_media(&self, media: &[OutboundMedia]) -> usize {
        let mut delivered = 0usize;
        for item in media {
            let ext = std::path::Path::new(&item.name)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_lowercase();
            let Ok(data) = std::fs::read(&item.path) else {
                continue;
            };
            let uploaded: Result<(String, Value), String> = match item.kind.as_str() {
                "image" if item.size <= 10 << 20 => self
                    .client
                    .upload_image(&item.name, &item.mime_type, data)
                    .await
                    .map(|key| ("image".to_string(), json!({"image_key": key}))),
                "video" if ext == "mp4" && item.size <= 30 << 20 => self
                    .client
                    .upload_file("mp4", &item.name, &item.mime_type, data)
                    .await
                    .map(|key| ("media".to_string(), json!({"file_key": key}))),
                "audio" if ext == "opus" && item.size <= 30 << 20 => self
                    .client
                    .upload_file("opus", &item.name, &item.mime_type, data)
                    .await
                    .map(|key| ("audio".to_string(), json!({"file_key": key}))),
                _ if item.size <= 30 << 20 => {
                    let file_type = match ext.as_str() {
                        "pdf" => "pdf",
                        "doc" | "docx" => "doc",
                        "xls" | "xlsx" => "xls",
                        "ppt" | "pptx" => "ppt",
                        _ => "stream",
                    };
                    self.client
                        .upload_file(file_type, &item.name, &item.mime_type, data)
                        .await
                        .map(|key| ("file".to_string(), json!({"file_key": key})))
                }
                _ => {
                    tracing::warn!(name = %item.name, size = item.size, "feishu media exceeds platform limit; skipped");
                    continue;
                }
            };
            match uploaded {
                Ok((msg_type, content)) => {
                    if let Err(error) = self
                        .client
                        .send_content(&self.receive_id, &self.receive_type, &msg_type, &content)
                        .await
                    {
                        tracing::warn!(%error, name = %item.name, "feishu media send failed");
                    } else {
                        delivered += 1;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, name = %item.name, "feishu media upload failed")
                }
            }
        }
        delivered
    }

    async fn notify_files(&self, files: &[OutboundMedia]) {
        if files.is_empty() {
            return;
        }
        let actions: Vec<(String, String)> = files
            .iter()
            .take(6)
            .map(|item| {
                (
                    encode_callback("f", &channel_file_id(&item.path), ""),
                    format!("📄 {}", item.name),
                )
            })
            .collect();
        let list: Vec<String> = files
            .iter()
            .map(|item| format!("- {} ({})", item.name, human_size(item.size)))
            .collect();
        let card = build_interactive_card(
            "本次生成的文件",
            &format!("点击按钮获取文件：\n\n{}", list.join("\n")),
            &actions,
        );
        let _ = self
            .client
            .send_card(&self.receive_id, &self.receive_type, &card)
            .await;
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

    async fn notify_media(&self, media: &[OutboundMedia]) -> usize {
        let mut delivered = 0usize;
        for item in media {
            let ext = std::path::Path::new(&item.name)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_lowercase();
            let (media_type, limit) = match item.kind.as_str() {
                "image" if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif") => (1, 10 << 20),
                "video" if ext == "mp4" => (2, 20 << 20),
                _ => (3, 20 << 20),
            };
            if item.size > limit {
                tracing::warn!(name = %item.name, size = item.size, "weixin media exceeds limit; skipped");
                continue;
            }
            let Ok(data) = std::fs::read(&item.path) else {
                continue;
            };
            match self
                .client
                .upload_media(
                    &self.account,
                    &self.base,
                    &self.peer,
                    media_type,
                    &item.name,
                    &data,
                )
                .await
            {
                Ok(media_item) => {
                    if let Err(error) = self
                        .client
                        .send_media(
                            &self.account,
                            &self.base,
                            &self.peer,
                            media_item,
                            &self.context_token,
                        )
                        .await
                    {
                        tracing::warn!(%error, name = %item.name, "weixin media send failed");
                    } else {
                        delivered += 1;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, name = %item.name, "weixin media upload failed")
                }
            }
        }
        delivered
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
    if !defaults.allowed_users.is_empty()
        && !defaults
            .allowed_users
            .iter()
            .any(|user| user.eq_ignore_ascii_case(message.peer_id.trim()))
    {
        return Ok("抱歉，您没有使用此机器人的权限。".into());
    }
    let display = channel_display_name(&message.channel_type);
    let binding = products
        .store()
        .channel_binding(&message.channel_type, &message.account_id, &message.peer_id)
        .map_err(|error| error.to_string())?;
    let mut meta = binding
        .as_ref()
        .map(|binding| binding.meta.clone())
        .unwrap_or_default();
    let stop_command = text.trim().to_lowercase();
    if matches!(
        stop_command.as_str(),
        "/stop" | "/cancel" | "停" | "停止" | "取消"
    ) {
        let session_id = binding
            .as_ref()
            .map(|value| value.session_id.clone())
            .unwrap_or_default();
        if session_id.trim().is_empty() {
            return Ok("当前没有进行中的任务。".into());
        }
        let active = products
            .store()
            .active_turn(&session_id)
            .map_err(|error| error.to_string())?;
        return match active {
            Some(turn) => {
                products
                    .cancel_turn(&session_id, &turn.id)
                    .map_err(|error| error.to_string())?;
                Ok("已停止当前任务。".into())
            }
            None => Ok("当前没有进行中的任务。".into()),
        };
    }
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
    if lower_command == "/pair" || lower_command.starts_with("/pair ") {
        let code = trimmed_command.split_whitespace().nth(1).unwrap_or("");
        if code.is_empty() {
            return Ok("用法：/pair <配对码>（在桌面端渠道设置中生成配对码）".into());
        }
        let Some(paired_project) = consume_channel_pair_code(code) else {
            return Ok("配对码无效或已过期，请在桌面端重新生成。".into());
        };
        let project = products
            .store()
            .project(&paired_project)
            .map_err(|error| error.to_string())?;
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
        return Ok(format!("已绑定项目「{name}」。直接发送消息开始对话。"));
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
    let project_dir = products
        .store()
        .project(&project_id)
        .map(|project| project.directory)
        .unwrap_or_default();
    let is_files_command = matches!(lower_command.as_str(), "/files" | "/ls")
        || lower_command.starts_with("/files ")
        || lower_command.starts_with("/ls ");
    let is_get_command = lower_command.starts_with("/get ") || lower_command.starts_with("/file ");
    if is_files_command || is_get_command {
        return handle_files_command(trimmed_command, is_get_command, &project_dir, notifier).await;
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
            &project_dir,
        )
        .await?;
        if !reply.media.is_empty() {
            register_channel_files(
                products,
                &message.channel_type,
                &message.account_id,
                &message.peer_id,
                &reply.media,
            );
            if let Some(notifier) = notifier {
                notifier.notify_files(&reply.media).await;
            }
        }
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
        &project_dir,
    )
    .await?;
    if !reply.media.is_empty() {
        register_channel_files(
            products,
            &message.channel_type,
            &message.account_id,
            &message.peer_id,
            &reply.media,
        );
        if let Some(notifier) = notifier {
            notifier.notify_files(&reply.media).await;
        }
    }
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
        let rendered: Vec<String> = tool_lines
            .iter()
            .map(|line| render_tool_line(line))
            .collect();
        body.push_str(&rendered.join("\n"));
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
    let rendered: Vec<String> = tool_lines
        .iter()
        .map(|line| render_tool_line(line))
        .collect();
    let mut body = rendered.join("\n");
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
    media: Vec<OutboundMedia>,
}

fn apply_channel_failure_headline(channel_type: &str, reply: CollectedReply) -> String {
    if channel_type == "weixin" && reply.failed && !reply.text.contains("失败") {
        format!("失败\n\n{}", reply.text)
    } else if matches!(channel_type, "qq" | "wecom")
        && reply.failed
        && !reply.text.starts_with("**失败**")
    {
        format!("**失败**\n\n{}", reply.text)
    } else {
        reply.text
    }
}

#[allow(clippy::too_many_arguments)]
async fn collect_reply(
    products: &ProductManager,
    session_id: &str,
    turn_id: &str,
    mut since: u64,
    notifier: Option<&dyn ChannelNotifier>,
    auto_approve: bool,
    deny_tools: &[String],
    project_dir: &str,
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
                    return Ok(finalize_channel_reply(
                        products,
                        session_id,
                        turn_id,
                        project_dir,
                        &parts,
                        &tool_lines,
                        status != "done",
                    ));
                }
                "error" | "turn.failed" => {
                    return Ok(finalize_channel_reply(
                        products,
                        session_id,
                        turn_id,
                        project_dir,
                        &parts,
                        &tool_lines,
                        true,
                    ));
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

#[cfg(test)]
pub(crate) static QQ_ENV_LOCK: std::sync::LazyLock<AsyncMutex<()>> =
    std::sync::LazyLock::new(|| AsyncMutex::new(()));

#[cfg(test)]
pub(crate) static FEISHU_ENV_LOCK: std::sync::LazyLock<AsyncMutex<()>> =
    std::sync::LazyLock::new(|| AsyncMutex::new(()));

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
        .unwrap_or_else(|_| "https://api.bot.qq.com/app/getAppAccessToken".to_string())
}

fn qq_api_base() -> String {
    std::env::var("WORK_QQ_API_BASE")
        .unwrap_or_else(|_| "https://api.bot.qq.com".to_string())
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

    async fn clear_token(&self) {
        let mut cache = self.token.lock().await;
        cache.token.clear();
        cache.expiry = None;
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
        let mut attempt = 0u32;
        loop {
            let token = self.access_token().await?;
            let url = format!("{}{}", qq_api_base(), path);
            let mut builder = self
                .http
                .request(method.clone(), &url)
                .header("Authorization", format!("QQBot {token}"))
                .header("Content-Type", "application/json")
                .header("User-Agent", "DanmoWork/qqbot");
            if let Some(body) = &payload {
                builder = builder.json(body);
            }
            let response = builder.send().await.map_err(|error| error.to_string())?;
            let status = response.status();
            let text = response.text().await.map_err(|error| error.to_string())?;
            let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let err_code = value.get("err_code").and_then(Value::as_i64).unwrap_or(0);
            if status.is_success() && err_code == 0 {
                return Ok(value);
            }
            // Invalid/expired token: refresh once and retry the same payload
            // (msg_id + msg_seq are reused so the platform deduplicates).
            if (status.as_u16() == 401 || err_code == 40011027) && attempt == 0 {
                self.clear_token().await;
                attempt += 1;
                continue;
            }
            // Only 5xxxxxxx server errors are retryable (bounded backoff).
            if (50000000..=59999999).contains(&err_code) && attempt < 3 {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(200 * 2u64.pow(attempt))).await;
                continue;
            }
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let trace_id = value
                .get("trace_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(format!(
                "qq api {} {path}: HTTP {status} err_code={err_code} msg={message} trace_id={trace_id}",
                method.as_str()
            ));
        }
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
        qq_reply_anchor(message, &mut payload);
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
        qq_reply_anchor(message, &mut payload);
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

    async fn upload_file(
        &self,
        message: &InboundMessage,
        file_type: i32,
        name: &str,
        data: &[u8],
    ) -> Result<String, String> {
        let (is_group, target) = Self::scene(message);
        let md5 = md5_hex(data);
        let cache_key = format!("qq:{}:{target}:{file_type}:{md5}", self.app_id);
        if let Some(cached) = upload_cache_get(&cache_key) {
            return Ok(cached);
        }
        let path = if is_group {
            format!("/v2/groups/{target}/files")
        } else {
            format!("/v2/users/{target}/files")
        };
        let value = self
            .do_json(
                reqwest::Method::POST,
                &path,
                Some(json!({
                    "file_type": file_type,
                    "file_name": name,
                    "file_data": BASE64.encode(data),
                    "srv_send_msg": false,
                })),
            )
            .await?;
        let file_info = value
            .get("file_info")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(String::from)
            .ok_or_else(|| "qq upload: empty file_info".to_string())?;
        let ttl = value.get("ttl").and_then(Value::as_i64).unwrap_or(0);
        let ttl = if ttl <= 0 {
            Duration::from_secs(86400)
        } else {
            Duration::from_secs((ttl - 60).max(60) as u64)
        };
        upload_cache_put(&cache_key, &file_info, ttl);
        Ok(file_info)
    }

    async fn upload_file_chunked(
        &self,
        message: &InboundMessage,
        file_type: i32,
        name: &str,
        data: &[u8],
    ) -> Result<String, String> {
        let (is_group, target) = Self::scene(message);
        let base_path = if is_group {
            format!("/v2/groups/{target}")
        } else {
            format!("/v2/users/{target}")
        };
        let md5 = md5_hex(data);
        let cache_key = format!("qq:{}:{target}:{file_type}:{md5}", self.app_id);
        if let Some(cached) = upload_cache_get(&cache_key) {
            return Ok(cached);
        }
        let prep = self
            .do_json(
                reqwest::Method::POST,
                &format!("{base_path}/upload_prepare"),
                Some(json!({
                    "file_type": file_type,
                    "file_size": data.len().to_string(),
                    "file_name": name,
                    "md5": md5,
                    "sha1": sha1_hex(data),
                    "md5_10m": md5_hex(&data[..data.len().min(10_002_432)]),
                })),
            )
            .await?;
        let upload_id = prep
            .get("upload_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or("qq upload_prepare: no upload_id")?
            .to_string();
        let block_size: usize = prep
            .get("block_size")
            .and_then(Value::as_str)
            .and_then(|value| value.parse().ok())
            .filter(|value| *value > 0)
            .unwrap_or(5 << 20);
        let parts = prep
            .get("parts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if parts.is_empty() {
            return Err("qq upload_prepare: no parts".into());
        }
        for part in &parts {
            let index = part
                .get("index")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0) as usize;
            let url = part
                .get("presigned_url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if url.is_empty() {
                return Err("qq upload part: empty presigned_url".into());
            }
            let start = index * block_size;
            if start >= data.len() {
                continue;
            }
            let end = (start + block_size).min(data.len());
            let chunk = &data[start..end];
            let mut ok = false;
            for attempt in 0..2 {
                match self
                    .http
                    .put(url)
                    .header("Content-Type", "application/octet-stream")
                    .body(chunk.to_vec())
                    .timeout(Duration::from_secs(120))
                    .send()
                    .await
                {
                    Ok(response) if response.status().is_success() => {
                        ok = true;
                        break;
                    }
                    Ok(response) => {
                        if attempt == 1 {
                            return Err(format!("qq part PUT HTTP {}", response.status()));
                        }
                    }
                    Err(error) => {
                        if attempt == 1 {
                            return Err(format!("qq part PUT: {error}"));
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if !ok {
                return Err("qq part PUT failed".into());
            }
            self.do_json(
                reqwest::Method::POST,
                &format!("{base_path}/upload_part_finish"),
                Some(json!({
                    "upload_id": upload_id,
                    "part_index": index,
                    "block_size": chunk.len().to_string(),
                    "md5": md5_hex(chunk),
                })),
            )
            .await?;
        }
        let value = self
            .do_json(
                reqwest::Method::POST,
                &format!("{base_path}/files"),
                Some(json!({
                    "file_type": file_type,
                    "file_name": name,
                    "upload_id": upload_id,
                    "srv_send_msg": false,
                })),
            )
            .await?;
        let file_info = value
            .get("file_info")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(String::from)
            .ok_or("qq chunked merge: empty file_info")?;
        let ttl = value.get("ttl").and_then(Value::as_i64).unwrap_or(0);
        let ttl = if ttl <= 0 {
            Duration::from_secs(86400)
        } else {
            Duration::from_secs((ttl - 60).max(60) as u64)
        };
        upload_cache_put(&cache_key, &file_info, ttl);
        Ok(file_info)
    }

    async fn upload_media_auto(
        &self,
        message: &InboundMessage,
        kind: &str,
        name: &str,
        data: &[u8],
    ) -> Result<String, String> {
        let ext = std::path::Path::new(name)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let mut file_type = qq_file_type(kind, &ext);
        // Official soft limits: oversized image/video/voice degrade to file.
        if (file_type == 1 && data.len() > 20 << 20)
            || (file_type == 2 && data.len() > 30 << 20)
            || (file_type == 3 && data.len() > 20 << 20)
        {
            file_type = 4;
        }
        if data.len() > 200 << 20 {
            return Err("文件超过 QQ 200MB 硬限制".into());
        }
        if data.len() <= 5 << 20 {
            self.upload_file(message, file_type, name, data).await
        } else {
            self.upload_file_chunked(message, file_type, name, data)
                .await
        }
    }
    async fn send_media(&self, message: &InboundMessage, file_info: &str) -> Result<(), String> {
        let (is_group, target) = Self::scene(message);
        let mut payload = json!({
            "msg_type": 7,
            "media": {"file_info": file_info},
            "msg_seq": next_qq_msg_seq(),
        });
        qq_reply_anchor(message, &mut payload);
        let path = if is_group {
            format!("/v2/groups/{target}/messages")
        } else {
            format!("/v2/users/{target}/messages")
        };
        self.do_json(reqwest::Method::POST, &path, Some(payload))
            .await
            .map(|_| ())
    }
    async fn send_input_notify(&self, message: &InboundMessage) -> Result<(), String> {
        let (is_group, target) = Self::scene(message);
        if is_group {
            return Ok(());
        }
        let mut payload = json!({
            "msg_type": 6,
            "input_notify": {"input_type": 1, "input_second": 60},
            "msg_seq": next_qq_msg_seq(),
        });
        qq_reply_anchor(message, &mut payload);
        let path = format!("/v2/users/{target}/messages");
        self.do_json(reqwest::Method::POST, &path, Some(payload))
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
            qq_reply_anchor(message, &mut payload);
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
                        last_content: content.to_string(),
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
        let marked = if raw.is_empty() {
            "**已完成**\n\n（无文本回复）".to_string()
        } else if raw.starts_with("**已完成**") || raw.starts_with("**失败**") {
            raw.to_string()
        } else {
            format!("**已完成**\n\n{raw}")
        };
        if handle.c2c && !handle.stream_id.is_empty() {
            // replace-mode frames must keep every sent prefix (err 40007):
            // extend the last sent content instead of prepending a headline.
            let last = handle.last_content.trim();
            let final_content = if raw.is_empty() {
                format!("{last}\n\n（无文本回复）")
            } else if raw.starts_with(last) {
                if raw.starts_with("**已完成**") || raw.starts_with("**失败**") {
                    raw.to_string()
                } else {
                    format!("{raw}\n\n**已完成**")
                }
            } else {
                format!("{last}\n\n**已完成**")
            };
            if self
                .update_stream(
                    message,
                    &handle.stream_id,
                    handle.seq,
                    handle.index + 1,
                    &final_content,
                    true,
                )
                .await
                .is_ok()
            {
                // Deliver the answer separately when the stream bubble does
                // not already show it.
                if !raw.is_empty() && !final_content.contains(raw) {
                    return self.send_markdown(message, raw).await;
                }
                return Ok(());
            }
        }
        self.send_markdown(message, &marked).await
    }
}

#[derive(Clone, Default)]
struct QqStreamHandle {
    stream_id: String,
    seq: i64,
    index: i64,
    c2c: bool,
    started: bool,
    last_content: String,
}

#[derive(Default)]
struct QqSessionState {
    session_id: String,
    last_seq: i64,
    gateway_url: String,
    seen_msgs: std::collections::VecDeque<String>,
    seen_set: std::collections::HashSet<String>,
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
        let short_label = truncate_chars(label, 10);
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
    last_disconnect: Arc<AtomicI64>,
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
        let cached_gateway = session.lock().await.gateway_url.clone();
        let gateway = if !cached_gateway.is_empty() {
            cached_gateway
        } else {
            match client.gateway_url().await {
                Ok(url) => {
                    session.lock().await.gateway_url = url.clone();
                    url
                }
                Err(error) => {
                    tracing::warn!(%error, "qq gateway url failed");
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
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
                let mut fatal = false;
                let mut rate_limited = false;
                match &result {
                    Ok(()) => tracing::info!("qq gateway exited"),
                    Err(error) => {
                        tracing::warn!(%error, "qq gateway exited");
                        if let Some(code) = error
                            .strip_prefix("qq gateway closed: ")
                            .and_then(|code| code.parse::<u16>().ok())
                        {
                            match code {
                                4004 => client.clear_token().await,
                                4006 | 4007 | 4900..=4913 => {
                                    let mut state = session.lock().await;
                                    state.session_id.clear();
                                    state.last_seq = 0;
                                }
                                4008 => rate_limited = true,
                                4013 | 4014 | 4914 | 4915 => fatal = true,
                                _ => {}
                            }
                        }
                    }
                }
                if fatal {
                    tracing::error!("qq gateway closed with fatal code; stopping bridge");
                    break;
                }
                if rate_limited {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                    }
                }
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "qq gateway dial failed");
                session.lock().await.gateway_url.clear();
            }
            Err(_) => {
                tracing::warn!("qq gateway dial timeout");
                session.lock().await.gateway_url.clear();
            }
        }
        if !stop.is_cancelled() {
            last_disconnect.store(unix_now(), Ordering::SeqCst);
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
            if let Message::Close(frame) = message {
                let code = frame.map(|frame| u16::from(frame.code)).unwrap_or(1006);
                return Err(format!("qq gateway closed: {code}"));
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
                        let event_id = envelope
                            .get("id")
                            .map(|value| match value {
                                Value::String(text) => text.clone(),
                                other => other.to_string(),
                            })
                            .unwrap_or_default();
                        if let Some(mut interaction) = qq_interaction(settings, &d) {
                            if !event_id.is_empty() {
                                interaction.meta.insert("event_id".into(), event_id);
                            }
                            let client = client.clone();
                            let products = products.clone();
                            tokio::spawn(async move {
                                let _ = client.ack_interaction(&interaction.interaction_id).await;
                                if let Some((kind, id, _opt)) =
                                    decode_callback_token(&interaction.token)
                                {
                                    if kind == "f" {
                                        let message = InboundMessage {
                                            channel_type: "qq".into(),
                                            account_id: interaction.account_id.clone(),
                                            peer_id: interaction.peer_id.clone(),
                                            chat_id: interaction.chat_id.clone(),
                                            text: String::new(),
                                            message_id: interaction.message_id.clone(),
                                            meta: interaction.meta.clone(),
                                            media: vec![],
                                        };
                                        let ack = match registered_channel_file(
                                            &products,
                                            "qq",
                                            &interaction.account_id,
                                            &interaction.peer_id,
                                            &id,
                                        ) {
                                            Some(file) => match std::fs::read(&file.path) {
                                                Ok(data) => match client
                                                    .upload_media_auto(
                                                        &message, &file.kind, &file.name, &data,
                                                    )
                                                    .await
                                                {
                                                    Ok(file_info) => match client
                                                        .send_media(&message, &file_info)
                                                        .await
                                                    {
                                                        Ok(()) => {
                                                            format!("**已发送文件：{}**", file.name)
                                                        }
                                                        Err(error) => {
                                                            format!("文件发送失败：{error}")
                                                        }
                                                    },
                                                    Err(error) => {
                                                        format!("文件上传失败：{error}")
                                                    }
                                                },
                                                Err(error) => {
                                                    format!("文件读取失败：{error}")
                                                }
                                            },
                                            None => "文件不存在或已失效".into(),
                                        };
                                        let _ = client.send_markdown(&message, &ack).await;
                                        return;
                                    }
                                }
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
                    "C2C_MESSAGE_CREATE" | "GROUP_AT_MESSAGE_CREATE" | "GROUP_MESSAGE_CREATE" => {
                        // Official docs: the same msg_id may be pushed twice.
                        let msg_id = d
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        if !msg_id.is_empty() {
                            let mut state = session.lock().await;
                            if state.seen_set.contains(&msg_id) {
                                continue;
                            }
                            state.seen_set.insert(msg_id.clone());
                            state.seen_msgs.push_back(msg_id);
                            while state.seen_msgs.len() > 1024 {
                                if let Some(old) = state.seen_msgs.pop_front() {
                                    state.seen_set.remove(&old);
                                }
                            }
                        }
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
                                let receive_type = inbound
                                    .meta
                                    .get("receive_type")
                                    .cloned()
                                    .unwrap_or_else(|| "c2c".into());
                                let receive_id = if receive_type == "group" {
                                    inbound
                                        .meta
                                        .get("group_openid")
                                        .cloned()
                                        .unwrap_or_default()
                                } else {
                                    inbound.meta.get("openid").cloned().unwrap_or_default()
                                };
                                let _ = products.store().enqueue_channel_outbox(
                                    &crate::product::ChannelTarget {
                                        channel_type: "qq".into(),
                                        account_id: inbound.account_id.clone(),
                                        receive_id,
                                        receive_type,
                                        context: json!({}),
                                    },
                                    &reply,
                                );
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
        let raw_url = item
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let mime = item
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let is_voice = mime.eq_ignore_ascii_case("voice");
        // Voice attachments expose a ready-to-decode WAV variant.
        let url = if is_voice {
            item.get("voice_wav_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(raw_url.as_str())
                .to_string()
        } else {
            raw_url.clone()
        };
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
        let lower = format!("{} {}", mime.to_lowercase(), name.to_lowercase());
        let kind = if is_voice
            || lower.contains("audio")
            || lower.ends_with(".silk")
            || lower.ends_with(".mp3")
            || lower.ends_with(".wav")
        {
            "audio"
        } else if lower.contains("image")
            || lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".gif")
            || lower.ends_with(".webp")
        {
            "image"
        } else if lower.contains("video") || lower.ends_with(".mp4") {
            "video"
        } else {
            "file"
        };
        let (name, mime_type) = if is_voice {
            let wav = url != raw_url;
            let name = if name.is_empty() {
                if wav {
                    "voice.wav".to_string()
                } else {
                    "voice.silk".to_string()
                }
            } else {
                name
            };
            let mime_type = if mime.is_empty() {
                if wav {
                    "audio/wav".to_string()
                } else {
                    "audio/silk".to_string()
                }
            } else {
                mime.clone()
            };
            (name, mime_type)
        } else {
            (name, mime.clone())
        };
        out.push(InboundMedia {
            kind: kind.into(),
            name,
            mime_type,
            path: String::new(),
            key: String::new(),
            url,
            aes_key: String::new(),
        });
    }
    out
}

fn qq_asr_text(data: &Value) -> String {
    let Some(items) = data.get("attachments").and_then(Value::as_array) else {
        return String::new();
    };
    items
        .iter()
        .filter_map(|item| item.get("asr_refer_text").and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_qq_mention_tags(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("<@") {
        out.push_str(&rest[..start]);
        match rest[start..].find('>') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn qq_passive_window_open(message: &InboundMessage) -> bool {
    let Some(raw) = message.meta.get("timestamp") else {
        return true;
    };
    match time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339) {
        Ok(sent) => time::OffsetDateTime::now_utc() - sent < time::Duration::minutes(60),
        Err(_) => true,
    }
}

fn qq_reply_anchor(message: &InboundMessage, payload: &mut Value) {
    if !qq_passive_window_open(message) {
        // Passive reply window (60 minutes) expired: send proactively.
        return;
    }
    if let Some(event_id) = message
        .meta
        .get("event_id")
        .filter(|value| !value.trim().is_empty())
    {
        payload["event_id"] = json!(event_id);
    } else if !message.message_id.trim().is_empty() {
        payload["msg_id"] = json!(message.message_id);
    }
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
        let content = strip_qq_mention_tags(&strip_at_bot(
            data.get("content")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ));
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
        let mentioned = if dispatch_type == "GROUP_MESSAGE_CREATE" {
            data.get("mentions")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .any(|item| item.get("is_you").and_then(Value::as_bool).unwrap_or(false))
                })
                .unwrap_or(false)
        } else {
            true
        };
        meta.insert("mentioned".into(), mentioned.to_string());
        (peer, group_openid, content)
    };
    meta.insert("message_id".into(), message_id.clone());
    if let Some(timestamp) = data.get("timestamp").and_then(Value::as_str) {
        meta.insert("timestamp".into(), timestamp.to_string());
    }
    let asr = qq_asr_text(data);
    let text = if asr.is_empty() {
        text
    } else if text.is_empty() {
        format!("[语音转写] {asr}")
    } else {
        format!("{text}\n\n[语音转写] {asr}")
    };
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
        "f" | "file" => "f",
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
        "config":{"update_multi":true},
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
                // Official input_type enum: text / multiline_text / password.
                let input_type = "text";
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
        "config":{"update_multi":true},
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

#[derive(Clone, Debug)]
struct FeishuWsConfig {
    ping_interval: u64,
    reconnect_interval: u64,
    reconnect_nonce: u64,
    reconnect_count: i64,
}

impl Default for FeishuWsConfig {
    fn default() -> Self {
        Self {
            ping_interval: 120,
            reconnect_interval: 120,
            reconnect_nonce: 30,
            reconnect_count: -1,
        }
    }
}

type FeishuChunkCache =
    std::collections::HashMap<String, (tokio::time::Instant, Vec<Option<Vec<u8>>>)>;

fn parse_feishu_ws_config(value: &Value) -> FeishuWsConfig {
    let defaults = FeishuWsConfig::default();
    let positive = |key: &str, fallback: u64| {
        value
            .get(key)
            .and_then(Value::as_u64)
            .filter(|value| *value > 0)
            .unwrap_or(fallback)
    };
    FeishuWsConfig {
        ping_interval: positive("PingInterval", defaults.ping_interval),
        reconnect_interval: positive("ReconnectInterval", defaults.reconnect_interval),
        reconnect_nonce: value
            .get("ReconnectNonce")
            .and_then(Value::as_u64)
            .unwrap_or(defaults.reconnect_nonce),
        reconnect_count: value
            .get("ReconnectCount")
            .and_then(Value::as_i64)
            .unwrap_or(defaults.reconnect_count),
    }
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

    async fn bootstrap_url(&self) -> Result<(String, FeishuWsConfig), String> {
        let url = format!("{}/callback/ws/endpoint", self.origin);
        let response = self
            .http
            .post(&url)
            .header("locale", "zh")
            .header("Content-Type", "application/json")
            .json(&json!({
                "AppID": self.app_id,
                "AppSecret": self.app_secret,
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
            // Client-side errors (forbidden / no credential / connection
            // limit) must not be retried, per official SDK semantics.
            if matches!(code, 403 | 1000040344 | 1000040350) {
                return Err(format!("feishu fatal: bootstrap code={code} msg={msg}"));
            }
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
        let config = value
            .pointer("/data/ClientConfig")
            .map(parse_feishu_ws_config)
            .unwrap_or_default();
        Ok((endpoint, config))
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
            .put(&url)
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

    async fn patch_content(&self, message_id: &str, content: &Value) -> Result<(), String> {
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
        self.patch_content(message_id, card).await
    }

    async fn upload_image(&self, name: &str, mime: &str, data: Vec<u8>) -> Result<String, String> {
        let cache_key = format!("feishu:{}:image:{}", self.app_id, md5_hex(&data));
        if let Some(cached) = upload_cache_get(&cache_key) {
            return Ok(cached);
        }
        let token = self.tenant_token().await?;
        let url = format!("{}/im/v1/images", self.api_base);
        let part = reqwest::multipart::Part::bytes(data)
            .file_name(name.to_string())
            .mime_str(mime)
            .map_err(|error| error.to_string())?;
        let form = reqwest::multipart::Form::new()
            .text("image_type", "message")
            .part("image", part);
        let response = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .multipart(form)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu image upload: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            return Err(format!(
                "feishu image upload: code={code} msg={}",
                value.get("msg").and_then(Value::as_str).unwrap_or_default()
            ));
        }
        let image_key = value
            .pointer("/data/image_key")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(String::from)
            .ok_or_else(|| "feishu image upload: empty image_key".to_string())?;
        upload_cache_put(&cache_key, &image_key, Duration::from_secs(7 * 86400));
        Ok(image_key)
    }

    async fn upload_file(
        &self,
        file_type: &str,
        name: &str,
        mime: &str,
        data: Vec<u8>,
    ) -> Result<String, String> {
        let cache_key = format!("feishu:{}:file:{file_type}:{}", self.app_id, md5_hex(&data));
        if let Some(cached) = upload_cache_get(&cache_key) {
            return Ok(cached);
        }
        let token = self.tenant_token().await?;
        let url = format!("{}/im/v1/files", self.api_base);
        let part = reqwest::multipart::Part::bytes(data)
            .file_name(name.to_string())
            .mime_str(mime)
            .map_err(|error| error.to_string())?;
        let form = reqwest::multipart::Form::new()
            .text("file_type", file_type.to_string())
            .text("file_name", name.to_string())
            .part("file", part);
        let response = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .multipart(form)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu file upload: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            return Err(format!(
                "feishu file upload: code={code} msg={}",
                value.get("msg").and_then(Value::as_str).unwrap_or_default()
            ));
        }
        let file_key = value
            .pointer("/data/file_key")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(String::from)
            .ok_or_else(|| "feishu file upload: empty file_key".to_string())?;
        upload_cache_put(&cache_key, &file_key, Duration::from_secs(7 * 86400));
        Ok(file_key)
    }
    async fn chat_history(
        &self,
        chat_id: &str,
        start_time: i64,
        end_time: i64,
    ) -> Result<Vec<Value>, String> {
        let token = self.tenant_token().await?;
        let mut items = vec![];
        let mut page_token = String::new();
        for _ in 0..2 {
            let mut url = format!(
                "{}/im/v1/messages?container_id_type=chat&container_id={chat_id}&start_time={start_time}&end_time={end_time}&page_size=50&sort_type=ByCreateTimeAsc",
                self.api_base
            );
            if !page_token.is_empty() {
                url.push_str(&format!("&page_token={page_token}"));
            }
            let response = self
                .http
                .get(&url)
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .map_err(|error| error.to_string())?;
            let status = response.status();
            let body = response.text().await.map_err(|error| error.to_string())?;
            if !status.is_success() {
                return Err(format!("feishu history: HTTP {status}: {body}"));
            }
            let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
            let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
            if code != 0 {
                return Err(format!(
                    "feishu history: code={code} msg={}",
                    value.get("msg").and_then(Value::as_str).unwrap_or_default()
                ));
            }
            if let Some(list) = value.pointer("/data/items").and_then(Value::as_array) {
                items.extend(list.iter().cloned());
            }
            let has_more = value
                .pointer("/data/has_more")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            page_token = value
                .pointer("/data/page_token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !has_more || page_token.is_empty() {
                break;
            }
        }
        Ok(items)
    }
    async fn create_streaming_card(&self, initial_text: &str) -> Result<String, String> {
        let token = self.tenant_token().await?;
        let card = json!({
            "schema": "2.0",
            "config": {
                "streaming_mode": true,
                "update_multi": true,
                "summary": {"content": ""},
                "streaming_config": {
                    "print_frequency_ms": {"default": 70},
                    "print_step": {"default": 1},
                    "print_strategy": "fast"
                }
            },
            "body": {"elements": [{
                "tag": "markdown",
                "element_id": "stream_md",
                "content": initial_text
            }]}
        });
        let url = format!("{}/cardkit/v1/cards", self.api_base);
        let response = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({"type": "card_json", "data": card.to_string()}))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu cardkit create: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            return Err(format!(
                "feishu cardkit create: code={code} msg={}",
                value.get("msg").and_then(Value::as_str).unwrap_or_default()
            ));
        }
        let card_id = value
            .pointer("/data/card_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if card_id.is_empty() {
            return Err("feishu cardkit create: empty card_id".into());
        }
        Ok(card_id)
    }

    async fn send_card_id(
        &self,
        receive_id: &str,
        receive_type: &str,
        card_id: &str,
    ) -> Result<Option<String>, String> {
        let content = json!({"type": "card", "data": {"card_id": card_id}});
        self.send_content(receive_id, receive_type, "interactive", &content)
            .await
    }

    async fn update_card_element(
        &self,
        card_id: &str,
        element_id: &str,
        content: &str,
        sequence: i64,
    ) -> Result<(), String> {
        let token = self.tenant_token().await?;
        let url = format!(
            "{}/cardkit/v1/cards/{card_id}/elements/{element_id}/content",
            self.api_base
        );
        let response = self
            .http
            .put(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({"content": content, "sequence": sequence}))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu cardkit update: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            return Err(format!("feishu cardkit update: code={code}"));
        }
        Ok(())
    }

    async fn finish_streaming_card(&self, card_id: &str, sequence: i64) -> Result<(), String> {
        let token = self.tenant_token().await?;
        let url = format!("{}/cardkit/v1/cards/{card_id}/settings", self.api_base);
        let settings = json!({"config": {"streaming_mode": false}}).to_string();
        let response = self
            .http
            .patch(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json; charset=utf-8")
            .json(&json!({"settings": settings, "sequence": sequence}))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("feishu cardkit finish: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
        let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            return Err(format!("feishu cardkit finish: code={code}"));
        }
        Ok(())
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
    last_disconnect: Arc<AtomicI64>,
) {
    running.store(true, Ordering::SeqCst);
    let mut ws_config = FeishuWsConfig::default();
    let mut reconnects = 0i64;
    let ping_interval = Arc::new(std::sync::atomic::AtomicU64::new(ws_config.ping_interval));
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
            Ok((url, config)) => {
                ws_config = config;
                ping_interval.store(ws_config.ping_interval, Ordering::SeqCst);
                url
            }
            Err(error) => {
                if error.starts_with("feishu fatal:") {
                    tracing::error!(%error, "feishu ws bootstrap failed permanently");
                    break;
                }
                tracing::warn!(%error, "feishu ws bootstrap failed");
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(ws_config.reconnect_interval.min(30))) => {}
                }
                continue;
            }
        };
        match tokio::time::timeout(Duration::from_secs(15), connect_async(&ws_url)).await {
            Ok(Ok((ws, _))) => {
                reconnects = 0;
                let service_id = url_query_i32(&ws_url, "service_id");
                let result = feishu_connection(
                    ws,
                    &client,
                    &fs,
                    &config,
                    &products,
                    &stop,
                    service_id,
                    ping_interval.clone(),
                )
                .await;
                if stop.is_cancelled() {
                    break;
                }
                match result {
                    Ok(()) => tracing::info!("feishu websocket exited"),
                    Err(error) => tracing::warn!(%error, "feishu websocket exited"),
                }
            }
            Ok(Err(error)) => {
                if let tokio_tungstenite::tungstenite::Error::Http(response) = &error {
                    let handshake_status = response
                        .headers()
                        .get("Handshake-Status")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    let auth_errcode = response
                        .headers()
                        .get("Handshake-Autherrcode")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    if handshake_status == "403"
                        || (handshake_status == "514" && auth_errcode == "1000040350")
                    {
                        tracing::error!(
                            status = %handshake_status,
                            autherrcode = %auth_errcode,
                            "feishu ws handshake rejected; stopping bridge"
                        );
                        break;
                    }
                }
                tracing::warn!(%error, "feishu ws dial failed");
            }
            Err(_) => tracing::warn!("feishu ws dial timeout"),
        }
        reconnects += 1;
        if ws_config.reconnect_count >= 0 && reconnects > ws_config.reconnect_count {
            tracing::error!("feishu ws reconnect limit reached; stopping bridge");
            break;
        }
        // Official SDK: random jitter within ReconnectNonce on the first
        // reconnect, then a fixed ReconnectInterval.
        let delay = if reconnects == 1 && ws_config.reconnect_nonce > 0 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos() as u64)
                .unwrap_or(0);
            Duration::from_millis(nanos % (ws_config.reconnect_nonce * 1000))
        } else {
            Duration::from_secs(ws_config.reconnect_interval)
        };
        if !stop.is_cancelled() {
            last_disconnect.store(unix_now(), Ordering::SeqCst);
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tokio::time::sleep(delay) => {}
        }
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

#[allow(clippy::too_many_arguments)]
async fn feishu_connection(
    ws: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    client: &FeishuClient,
    settings: &crate::channels::FeishuChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
    service: i32,
    ping_interval: Arc<std::sync::atomic::AtomicU64>,
) -> Result<(), String> {
    let (sink, mut stream) = ws.split();
    let sink = Arc::new(AsyncMutex::new(sink));
    let dedup = Arc::new(StdMutex::new(FeishuDedup::default()));
    {
        let client = client.clone();
        let settings = settings.clone();
        let config = config.clone();
        let products = products.clone();
        let dedup = dedup.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            feishu_offline_catchup(&client, &settings, &config, &products, dedup, stop).await;
        });
    }
    let heartbeat_stop = CancellationToken::new();
    let heartbeat = {
        let sink = sink.clone();
        let stop = stop.clone();
        let local_stop = heartbeat_stop.clone();
        let ping_interval = ping_interval.clone();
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
                let interval = ping_interval.load(Ordering::SeqCst).max(5);
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = local_stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(interval)) => {}
                }
            }
        })
    };
    let result = read_feishu_ws(
        &mut stream,
        &sink,
        client,
        settings,
        config,
        products,
        stop,
        ping_interval,
        dedup,
    )
    .await;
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

fn channel_file_id(path: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(path.as_bytes());
    digest
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Persist the turn-generated file list on the channel binding so fetch
/// buttons/commands can resolve short ids back to paths later (lazy delivery).
fn register_channel_files(
    products: &ProductManager,
    channel_type: &str,
    account_id: &str,
    peer_id: &str,
    media: &[OutboundMedia],
) {
    let Ok(Some(binding)) = products
        .store()
        .channel_binding(channel_type, account_id, peer_id)
    else {
        return;
    };
    let mut meta = binding.meta.clone();
    let mut files: serde_json::Map<String, Value> = meta
        .get("files")
        .and_then(|value| serde_json::from_str::<Value>(value).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for item in media {
        files.insert(channel_file_id(&item.path), json!(item.path));
    }
    while files.len() > 30 {
        let Some(key) = files.keys().next().cloned() else {
            break;
        };
        files.remove(&key);
    }
    meta.insert("files".into(), Value::Object(files).to_string());
    let _ = products
        .store()
        .upsert_channel_binding(&ProductChannelBinding {
            channel_type: channel_type.into(),
            account_id: account_id.into(),
            peer_id: peer_id.into(),
            session_id: binding.session_id.clone(),
            meta,
            ..Default::default()
        });
}

fn registered_channel_file(
    products: &ProductManager,
    channel_type: &str,
    account_id: &str,
    peer_id: &str,
    id: &str,
) -> Option<OutboundMedia> {
    let binding = products
        .store()
        .channel_binding(channel_type, account_id, peer_id)
        .ok()??;
    let files: Value = serde_json::from_str(binding.meta.get("files")?).ok()?;
    let path = files.get(id)?.as_str()?;
    let canonical = std::path::Path::new(path).canonicalize().ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 100 << 20 {
        return None;
    }
    if is_sensitive_media(&canonical.to_string_lossy()) {
        return None;
    }
    let ext = canonical
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_lowercase();
    let (kind, mime) = outbound_media_kind(&ext)?;
    let name = canonical
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file.bin")
        .to_string();
    Some(OutboundMedia {
        kind: kind.into(),
        name,
        mime_type: mime.into(),
        path: canonical.to_string_lossy().to_string(),
        size: meta.len(),
    })
}

fn qq_file_type(kind: &str, ext: &str) -> i32 {
    match kind {
        "image" if matches!(ext, "png" | "jpg" | "jpeg") => 1,
        "video" if ext == "mp4" => 2,
        "audio" if ext == "silk" => 3,
        _ => 4,
    }
}

async fn upload_and_send_wecom_file(
    sender: &WecomSender,
    file: &OutboundMedia,
    req_id: &str,
    proactive_chat: Option<(&str, &str)>,
) -> Result<String, String> {
    let ext = std::path::Path::new(&file.name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_lowercase();
    let (media_type, limit) = match file.kind.as_str() {
        "image" if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif") => ("image", 10 << 20),
        "video" if ext == "mp4" => ("video", 10 << 20),
        "audio" if ext == "amr" => ("voice", 2 << 20),
        _ => ("file", 20 << 20),
    };
    if file.size > limit {
        return Err("超出企微平台大小限制".into());
    }
    let data = std::fs::read(&file.path).map_err(|error| error.to_string())?;
    let media_id = sender.upload_media(media_type, &file.name, &data).await?;
    let body = match media_type {
        "image" => json!({"msgtype": "image", "image": {"media_id": media_id}}),
        "video" => json!({"msgtype": "video", "video": {"media_id": media_id}}),
        "voice" => json!({"msgtype": "voice", "voice": {"media_id": media_id}}),
        _ => json!({"msgtype": "file", "file": {"media_id": media_id}}),
    };
    match proactive_chat {
        Some((chatid, chat_type)) => sender.send_proactive_media(chatid, chat_type, body).await?,
        None => {
            sender
                .send(json!({
                    "cmd": "aibot_respond_msg",
                    "headers": {"req_id": req_id},
                    "body": body,
                }))
                .await?;
        }
    }
    Ok(file.name.clone())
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
    if let Some((kind, id, _opt)) = decode_callback_token(&raw_token) {
        if kind == "f" {
            // Lazy fetch: upload + send only now, on user click.
            let mut ack = "文件不存在或已失效".to_string();
            if let Some(file) = registered_channel_file(products, "feishu", &account_id, &peer, &id)
            {
                let notifier = FeishuChannelNotifier {
                    client: client.clone(),
                    receive_id: chat_id.clone(),
                    receive_type: "chat_id".into(),
                    placeholder_id: Arc::new(AsyncMutex::new(None)),
                    rich_progress: false,
                    progress_body: Arc::new(AsyncMutex::new(String::new())),
                    started: Arc::new(AtomicBool::new(false)),
                    card_id: Arc::new(AsyncMutex::new(None)),
                    sequence: Arc::new(AtomicI64::new(0)),
                    last_update: Arc::new(AsyncMutex::new(tokio::time::Instant::now())),
                    started_at: Arc::new(AsyncMutex::new(None)),
                };
                let delivered = notifier.notify_media(std::slice::from_ref(&file)).await;
                ack = if delivered > 0 {
                    format!("已发送文件：{}", file.name)
                } else {
                    format!("文件发送失败（可能超出平台大小/格式限制）：{}", file.name)
                };
            }
            if !chat_id.is_empty() {
                let _ = client.send_text(&chat_id, "chat_id", &ack).await;
            }
            return json!({"toast":{"type":"info","content":"已处理"}});
        }
    }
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

#[derive(Default)]
struct FeishuDedup {
    ids: std::collections::VecDeque<String>,
    set: std::collections::HashSet<String>,
}

impl FeishuDedup {
    /// Returns true when the id is new (inserted); false when already seen.
    fn check_insert(&mut self, id: &str) -> bool {
        if id.is_empty() {
            return true;
        }
        if self.set.contains(id) {
            return false;
        }
        self.set.insert(id.to_string());
        self.ids.push_back(id.to_string());
        while self.ids.len() > 1024 {
            if let Some(old) = self.ids.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
}

/// Shared inbound pipeline for live WS events and offline catch-up.
async fn handle_feishu_inbound_message(
    client: FeishuClient,
    config: ConfigManager,
    products: ProductManager,
    rich_progress: bool,
    mut inbound: InboundMessage,
) {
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
        progress_body: Arc::new(AsyncMutex::new(CHANNEL_PROCESSING_MESSAGE.to_string())),
        started: started.clone(),
        card_id: Arc::new(AsyncMutex::new(None)),
        sequence: Arc::new(AtomicI64::new(0)),
        last_update: Arc::new(AsyncMutex::new(tokio::time::Instant::now())),
        started_at: Arc::new(AsyncMutex::new(None)),
    };
    let (reply, failed) = match process_inbound(&products, &config, &inbound, Some(&notifier)).await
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
    let text = if reply.trim().is_empty() {
        "（无文本回复）".to_string()
    } else {
        reply.trim().to_string()
    };
    if !notifier.finish(&text, failed).await {
        let _ = products.store().enqueue_channel_outbox(
            &crate::product::ChannelTarget {
                channel_type: "feishu".into(),
                account_id: inbound.account_id.clone(),
                receive_id: receive_id.clone(),
                receive_type: receive_type.clone(),
                context: json!({}),
            },
            &text,
        );
    }
}

/// Reconnect compensation: long-connection mode does not guarantee offline
/// event redelivery, so pull chat history for known chats since the last sync
/// and run missed messages through the same pipeline (shared dedup with WS).
async fn feishu_offline_catchup(
    client: &FeishuClient,
    settings: &crate::channels::FeishuChannel,
    config: &ConfigManager,
    products: &ProductManager,
    dedup: Arc<StdMutex<FeishuDedup>>,
    stop: CancellationToken,
) {
    let account_id = if settings.app_id.trim().is_empty() {
        "feishu-default".to_string()
    } else {
        settings.app_id.trim().to_string()
    };
    let Ok(bindings) = products.store().list_channel_bindings("feishu") else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    for binding in bindings {
        if stop.is_cancelled() {
            return;
        }
        if binding.account_id != account_id {
            continue;
        }
        let Some(chat_id) = binding
            .meta
            .get("chat_id")
            .cloned()
            .filter(|value| !value.trim().is_empty())
        else {
            continue;
        };
        let start = binding
            .meta
            .get("last_sync")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(now - 3600);
        if now - start < 5 {
            continue;
        }
        let history = match client.chat_history(&chat_id, start, now).await {
            Ok(items) => items,
            Err(error) => {
                tracing::warn!(%error, chat = %chat_id, "feishu offline catchup skipped (history API; check im:message read scope)");
                continue;
            }
        };
        let mut processed = 0usize;
        for item in history {
            if stop.is_cancelled() {
                return;
            }
            if item.pointer("/sender/sender_type").and_then(Value::as_str) == Some("app") {
                continue;
            }
            let message_id = item
                .get("message_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !dedup.lock().unwrap().check_insert(&message_id) {
                continue;
            }
            let open_id = item
                .pointer("/sender/id/open_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let content = item
                .pointer("/body/content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let msg_type = item
                .get("msg_type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let event = json!({
                "schema": "2.0",
                "header": {"event_type": "im.message.receive_v1"},
                "event": {
                    "sender": {"sender_id": {"open_id": open_id}},
                    "message": {
                        "message_id": message_id,
                        "chat_id": chat_id,
                        "message_type": msg_type,
                        "content": content,
                    }
                }
            });
            let Some(inbound) = feishu_inbound(settings, &event) else {
                continue;
            };
            let rich_progress = settings.rich_progress.unwrap_or(true);
            handle_feishu_inbound_message(
                client.clone(),
                config.clone(),
                products.clone(),
                rich_progress,
                inbound,
            )
            .await;
            processed += 1;
            if processed >= 20 {
                break;
            }
        }
        let mut meta = binding.meta.clone();
        meta.insert("last_sync".into(), now.to_string());
        let _ = products
            .store()
            .upsert_channel_binding(&ProductChannelBinding {
                channel_type: "feishu".into(),
                account_id: binding.account_id.clone(),
                peer_id: binding.peer_id.clone(),
                session_id: binding.session_id.clone(),
                meta,
                ..Default::default()
            });
        if processed > 0 {
            tracing::info!(chat = %chat_id, processed, "feishu offline catchup delivered missed messages");
        }
    }
}
#[allow(clippy::too_many_arguments)]
async fn read_feishu_ws(
    stream: &mut WsStream,
    sink: &Arc<AsyncMutex<WsSink>>,
    client: &FeishuClient,
    settings: &crate::channels::FeishuChannel,
    config: &ConfigManager,
    products: &ProductManager,
    stop: &CancellationToken,
    ping_interval: Arc<std::sync::atomic::AtomicU64>,
    dedup: Arc<StdMutex<FeishuDedup>>,
) -> Result<(), String> {
    let mut chunks: FeishuChunkCache = std::collections::HashMap::new();
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        // Official watchdog: 2 * PingInterval + 5s.
        let read_timeout = Duration::from_secs(ping_interval.load(Ordering::SeqCst) * 2 + 5);
        let next = tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            result = tokio::time::timeout(read_timeout, stream.next()) => result,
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
        let frame_started = tokio::time::Instant::now();
        // Official SDKs expire partial-frame caches after 5 seconds.
        chunks.retain(|_, (created, _)| created.elapsed() < Duration::from_secs(5));
        if frame.method == 0 {
            if frame.header("type") == Some("pong") {
                if let Some(payload) = &frame.payload {
                    if let Ok(config) = serde_json::from_slice::<Value>(payload) {
                        let parsed = parse_feishu_ws_config(&config);
                        ping_interval.store(parsed.ping_interval, Ordering::SeqCst);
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
                .or_insert_with(|| (tokio::time::Instant::now(), vec![None; sum]));
            if entry.1.len() < sum {
                entry.1.resize(sum, None);
            }
            if seq < entry.1.len() {
                entry.1[seq] = Some(payload);
            }
            if entry.1.iter().any(Option::is_none) {
                continue;
            }
            let combined = entry.1.iter().flatten().fold(Vec::new(), |mut acc, part| {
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
            // ACK within the 3s platform deadline; run business logic async
            // (official SDK behavior) and deduplicate re-pushed callbacks.
            let dedup_key = event
                .pointer("/header/event_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let duplicate = !dedup.lock().unwrap().check_insert(&dedup_key);
            card_response = Some(json!({"toast":{"type":"info","content":"已处理"}}));
            if !duplicate {
                let products = products.clone();
                let settings = settings.clone();
                let client = client.clone();
                let event = event.clone();
                tokio::spawn(async move {
                    let _ = handle_feishu_card_action(&products, &settings, &client, &event).await;
                });
            }
        } else if event_type == "im.message.receive_v1" {
            // Official docs: deduplicate by message_id (pushes may repeat).
            let dedup_key = event
                .pointer("/event/message/message_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let duplicate = !dedup.lock().unwrap().check_insert(&dedup_key);
            if !duplicate {
                if let Some(inbound) = feishu_inbound(settings, &event) {
                    let rich_progress = settings.rich_progress.unwrap_or(true);
                    let client = client.clone();
                    let config = config.clone();
                    let products = products.clone();
                    tokio::spawn(handle_feishu_inbound_message(
                        client,
                        config,
                        products,
                        rich_progress,
                        inbound,
                    ));
                }
            }
        }
        let ack_payload = if let Some(card_response) = card_response {
            let encoded = BASE64.encode(serde_json::to_vec(&card_response).unwrap_or_default());
            json!({"code":200,"headers":null,"data":encoded})
        } else {
            json!({"code":200,"headers":null,"data":null})
        };
        let mut response = frame;
        response.set_header("biz_rt", &frame_started.elapsed().as_millis().to_string());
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
const WEIXIN_CHANNEL_VERSION: &str = "3.1.0/danmo-work-1.0.0";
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

fn weixin_random_key() -> [u8; 16] {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(1);
    let mut key = [0u8; 16];
    for byte in key.iter_mut() {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *byte = (seed >> 33) as u8;
    }
    key
}

fn encrypt_weixin_aes_128_ecb(plain: &[u8], key: &[u8; 16]) -> Vec<u8> {
    use aes::cipher::{BlockEncrypt, KeyInit};
    let Ok(cipher) = aes::Aes128::new_from_slice(key) else {
        return Vec::new();
    };
    let pad = 16 - (plain.len() % 16);
    let mut padded = plain.to_vec();
    padded.extend(std::iter::repeat_n(pad as u8, pad));
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.as_chunks::<16>().0 {
        let mut block = aes::cipher::generic_array::GenericArray::clone_from_slice(chunk);
        cipher.encrypt_block(&mut block);
        out.extend_from_slice(&block);
    }
    out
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
                    url: image
                        .pointer("/media/full_url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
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
                    url: file
                        .pointer("/media/full_url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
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
                    url: voice
                        .pointer("/media/full_url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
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
                    url: video
                        .pointer("/media/full_url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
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
    (3 << 16) | (1 << 8)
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
        // Official protocol: POST only, without Authorization or base_info.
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
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("解析微信二维码响应失败: {error}"))?;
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

    async fn download_media(
        &self,
        encrypt_query_param: &str,
        full_url: &str,
    ) -> Result<Vec<u8>, String> {
        let full_url = full_url.trim();
        let param = encrypt_query_param.trim();
        if full_url.is_empty() && param.is_empty() {
            return Err("ilink media: missing encrypt_query_param".into());
        }
        // Server-provided full download URL takes priority over the CDN param.
        let builder = if !full_url.is_empty() {
            self.http.get(full_url)
        } else {
            let cdn = std::env::var("WORK_WEIXIN_CDN_BASE")
                .ok()
                .map(|value| value.trim().trim_end_matches('/').to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "https://novac2c.cdn.weixin.qq.com/c2c".to_string());
            self.http
                .get(format!("{cdn}/download"))
                .query(&[("encrypted_query_param", param)])
        };
        let response = builder
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("ilink cdn download HTTP {status}"));
        }
        if let Some(length) = response.content_length() {
            if length > 100 << 20 {
                return Err("ilink media exceeds 100 MiB".into());
            }
        }
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        if bytes.len() > 100 << 20 {
            return Err("ilink media exceeds 100 MiB".into());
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
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("ilink sendmessage: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let ret = value.get("ret").and_then(Value::as_i64).unwrap_or(0);
        let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
        if ret != 0 || errcode != 0 {
            let errmsg = value
                .get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(format!(
                "ilink sendmessage: ret={ret} errcode={errcode} errmsg={errmsg}"
            ));
        }
        if value.get("message_id").is_none() {
            // ret=0 without message_id is a known risk-control silent drop.
            tracing::warn!(peer = %to, "weixin send accepted without message_id (possible silent drop)");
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

    async fn get_config(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
        ilink_user_id: &str,
        context_token: &str,
    ) -> Result<String, String> {
        let url = Self::endpoint(base, "ilink/bot/getconfig");
        let mut payload = json!({
            "ilink_user_id": ilink_user_id,
            "base_info": weixin_base_info(),
        });
        if !context_token.trim().is_empty() {
            payload["context_token"] = json!(context_token);
        }
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&payload)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("ilink getconfig: HTTP {status}: {text}"));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let ret = value.get("ret").and_then(Value::as_i64).unwrap_or(0);
        if ret != 0 {
            return Err(format!("ilink getconfig: ret={ret}"));
        }
        Ok(value
            .get("typing_ticket")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    async fn send_typing(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
        ilink_user_id: &str,
        typing_ticket: &str,
        status: i32,
    ) -> Result<(), String> {
        let url = Self::endpoint(base, "ilink/bot/sendtyping");
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&json!({
                "ilink_user_id": ilink_user_id,
                "typing_ticket": typing_ticket,
                "status": status,
                "base_info": weixin_base_info(),
            }))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("ilink sendtyping: HTTP {}", response.status()));
        }
        Ok(())
    }

    async fn upload_media(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
        to: &str,
        media_type: i32,
        name: &str,
        data: &[u8],
    ) -> Result<Value, String> {
        // 1=image, 2=video, 3=file, 4=voice (official ilink upload flow).
        let key = weixin_random_key();
        let hex_key: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        let cipher = encrypt_weixin_aes_128_ecb(data, &key);
        let filesize = cipher.len();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let filekey = format!("dw-{nanos}");
        let url = Self::endpoint(base, "ilink/bot/getuploadurl");
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&json!({
                "filekey": filekey,
                "media_type": media_type,
                "to_user_id": to,
                "rawsize": data.len(),
                "rawfilemd5": md5_hex(data),
                "filesize": filesize,
                "no_need_thumb": true,
                "aeskey": hex_key,
                "base_info": weixin_base_info(),
            }))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let text = response.text().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("ilink getuploadurl: HTTP {status}: {text}"));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let ret = value.get("ret").and_then(Value::as_i64).unwrap_or(0);
        if ret != 0 {
            return Err(format!("ilink getuploadurl: ret={ret}"));
        }
        let upload_full_url = value
            .get("upload_full_url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let upload_url = if !upload_full_url.is_empty() {
            upload_full_url
        } else {
            let upload_param = value
                .get("upload_param")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if upload_param.is_empty() {
                return Err("ilink getuploadurl: no upload_param".into());
            }
            let cdn = std::env::var("WORK_WEIXIN_CDN_BASE")
                .ok()
                .map(|value| value.trim().trim_end_matches('/').to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "https://novac2c.cdn.weixin.qq.com/c2c".to_string());
            format!("{cdn}/upload?encrypted_query_param={upload_param}&filekey={filekey}")
        };
        let response = self
            .http
            .post(&upload_url)
            .header("Content-Type", "application/octet-stream")
            .body(cipher)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("ilink cdn upload HTTP {}", response.status()));
        }
        let encrypted_param = response
            .headers()
            .get("x-encrypted-param")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .trim()
            .to_string();
        if encrypted_param.is_empty() {
            return Err("ilink cdn upload: missing x-encrypted-param".into());
        }
        let media = json!({
            "encrypt_query_param": encrypted_param,
            "aes_key": BASE64.encode(hex_key.as_bytes()),
            "encrypt_type": 1,
        });
        let item = match media_type {
            1 => json!({"type": 2, "image_item": {"media": media, "mid_size": filesize}}),
            2 => json!({"type": 5, "video_item": {"media": media, "video_size": filesize}}),
            4 => json!({"type": 3, "voice_item": {"media": media}}),
            _ => {
                json!({"type": 4, "file_item": {"file_name": name, "len": data.len().to_string(), "media": media}})
            }
        };
        Ok(item)
    }

    async fn send_media(
        &self,
        account: &crate::product::ProductWeixinAccount,
        base: &str,
        to: &str,
        item: Value,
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
                "item_list": [item],
                "context_token": context_token,
            },
            "base_info": weixin_base_info(),
        });
        let response = self
            .auth_headers(self.http.post(&url), &account.token)
            .json(&payload)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("ilink sendmedia: HTTP {status}: {body}"));
        }
        let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let ret = value.get("ret").and_then(Value::as_i64).unwrap_or(0);
        let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(0);
        if ret != 0 || errcode != 0 {
            return Err(format!("ilink sendmedia: ret={ret} errcode={errcode}"));
        }
        Ok(())
    }
}

pub(crate) fn qr_png_data_url(payload: &str) -> Result<String, String> {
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
        status.insert("allowedUsers".into(), json!(wx.allowed_users));
        status.insert("accounts".into(), json!(accounts));
        status.insert("bindingCount".into(), json!(count));
        status.insert(
            "lastDisconnect".into(),
            json!(self.weixin_last_disconnect()),
        );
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
                    pending_verify_code: String::new(),
                    refresh_count: 0,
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
        if !verify_code.trim().is_empty() {
            login.pending_verify_code = verify_code.trim().to_string();
            if let Ok(mut logins) = self.weixin_logins.lock() {
                if let Some(existing) = logins.get_mut(session_key) {
                    existing.pending_verify_code = login.pending_verify_code.clone();
                }
            }
        }
        while tokio::time::Instant::now() < deadline {
            let status = match client
                .get_qrcode_status(&login.base_url, &login.qr_code, &login.pending_verify_code)
                .await
            {
                Ok(value) => value,
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            let status_text = status
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // Covers both need_verifycode and confirmed_but_need_verifycode.
            if status_text.contains("need_verifycode") {
                return Ok(json!({
                    "connected": false,
                    "needsVerifyCode": true,
                    "message": "请输入手机微信显示的验证码。",
                }));
            }
            match status_text {
                "wait" => {}
                "scaned" => {
                    // PIN accepted: stop resubmitting the stored code.
                    login.pending_verify_code.clear();
                    if let Ok(mut logins) = self.weixin_logins.lock() {
                        if let Some(existing) = logins.get_mut(session_key) {
                            existing.pending_verify_code.clear();
                        }
                    }
                }
                "expired" | "verify_code_blocked" => {
                    // Auto-refresh the QR code (official allows up to 3 rounds).
                    if login.refresh_count >= 3 {
                        if let Ok(mut logins) = self.weixin_logins.lock() {
                            logins.remove(session_key);
                        }
                        return Ok(json!({
                            "connected": false,
                            "message": "二维码多次失效，请重新发起登录。",
                        }));
                    }
                    let mut tokens: Vec<String> = vec![];
                    if let Ok(accounts) = products.store().list_weixin_accounts() {
                        for account in accounts.iter().rev() {
                            if tokens.len() >= 10 {
                                break;
                            }
                            if !account.token.trim().is_empty() {
                                tokens.push(account.token.trim().to_string());
                            }
                        }
                    }
                    let qr = match client.get_bot_qrcode("3", &tokens).await {
                        Ok(qr) => qr,
                        Err(error) => {
                            if let Ok(mut logins) = self.weixin_logins.lock() {
                                logins.remove(session_key);
                            }
                            return Ok(json!({
                                "connected": false,
                                "message": format!("二维码已过期，刷新失败：{error}"),
                            }));
                        }
                    };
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
                    if qr_code.is_empty() {
                        if let Ok(mut logins) = self.weixin_logins.lock() {
                            logins.remove(session_key);
                        }
                        return Ok(json!({
                            "connected": false,
                            "message": "二维码已过期，刷新失败，请重新发起登录。",
                        }));
                    }
                    let qr_image = if qr_img.starts_with("data:image/") {
                        qr_img.clone()
                    } else {
                        let payload = if !qr_img.is_empty() {
                            qr_img.as_str()
                        } else {
                            qr_code.as_str()
                        };
                        match qr_png_data_url(payload) {
                            Ok(image) => image,
                            Err(error) => {
                                return Ok(json!({
                                    "connected": false,
                                    "message": error,
                                }));
                            }
                        }
                    };
                    login.qr_code = qr_code;
                    login.base_url = weixin_default_base_url();
                    login.started_at = std::time::Instant::now();
                    login.refresh_count += 1;
                    login.pending_verify_code.clear();
                    if let Ok(mut logins) = self.weixin_logins.lock() {
                        if let Some(existing) = logins.get_mut(session_key) {
                            *existing = login.clone();
                        }
                    }
                    return Ok(json!({
                        "connected": false,
                        "refreshed": true,
                        "qrcodeUrl": qr_image,
                        "message": "二维码已过期，已自动刷新，请重新扫码。",
                    }));
                }
                "binded_redirect" => {
                    if let Ok(mut logins) = self.weixin_logins.lock() {
                        logins.remove(session_key);
                    }
                    return Ok(json!({
                        "connected": false,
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
            tokio::time::sleep(Duration::from_secs(1)).await;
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
    last_disconnect: Arc<AtomicI64>,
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
            let last_disconnect = last_disconnect.clone();
            tokio::spawn(async move {
                monitor_weixin_account(config, products, account, stop, last_disconnect).await;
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
    last_disconnect: Arc<AtomicI64>,
) {
    let client = WeixinClient::new();
    let mut base = weixin_account_base_url(&account);
    let mut typing_tickets: HashMap<String, String> = HashMap::new();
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
                last_disconnect.store(unix_now(), Ordering::SeqCst);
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
        if ret == -14 || errcode == -14 {
            // Token invalidated: pause this account for an hour (official
            // session-guard policy) instead of hammering a stale token.
            tracing::warn!(account = %account.account_id, "weixin token stale (ret=-14); pausing 1h, re-scan QR to reconnect");
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(3600)) => {}
            }
            continue;
        }
        if ret != 0 || errcode != 0 {
            failures += 1;
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
            continue;
        }
        let pending_buf = response
            .get("get_updates_buf")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(String::from);
        if let Some(new_buf) = &pending_buf {
            sync_buf = new_buf.clone();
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
            // Only the account owner (the QR scanner) may drive this bot.
            if !latest.user_id.trim().is_empty()
                && !peer.eq_ignore_ascii_case(latest.user_id.trim())
            {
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
                // Official client skips encrypted media without a key
                // (images may legitimately arrive unencrypted).
                if media.kind != "image" && media.aes_key.trim().is_empty() {
                    continue;
                }
                let Ok(bytes) = client.download_media(&media.key, &media.url).await else {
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
            // Per-chat typing indicator via getconfig + sendtyping.
            let typing_ticket = match typing_tickets.get(&peer) {
                Some(ticket) => Some(ticket.clone()),
                None => client
                    .get_config(&latest, &base, &peer, &context_token)
                    .await
                    .ok()
                    .filter(|ticket| !ticket.is_empty()),
            };
            if let Some(ticket) = &typing_ticket {
                typing_tickets.insert(peer.clone(), ticket.clone());
                let _ = client.send_typing(&latest, &base, &peer, ticket, 1).await;
            }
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
                let plain = strip_markdown_for_plain(reply.trim());
                if plain.starts_with("失败") {
                    format!("❌ {}", plain)
                } else {
                    format!("✅ 已完成\n\n{}", plain)
                }
            };
            if let Err(error) = client
                .send_text(&latest, &base, &peer, &final_text, &reply_context)
                .await
            {
                tracing::warn!(%error, peer = %peer, "weixin send reply failed");
                if error.contains("ret=-2") {
                    tracing::warn!(peer = %peer, "weixin context_token expired; the user must send a new message first");
                }
                let _ = products.store().enqueue_channel_outbox(
                    &crate::product::ChannelTarget {
                        channel_type: "weixin".into(),
                        account_id: account.account_id.clone(),
                        receive_id: peer.clone(),
                        receive_type: "user".into(),
                        context: json!({"context_token": reply_context}),
                    },
                    &final_text,
                );
            }
            if let Some(ticket) = typing_tickets.get(&peer) {
                let _ = client.send_typing(&latest, &base, &peer, ticket, 2).await;
            }
        }
        // Persist the cursor only after the batch is handled so a crash
        // redelivers unprocessed messages instead of dropping them.
        if let Some(new_buf) = &pending_buf {
            let _ = products
                .store()
                .update_weixin_sync_buf(&account.account_id, new_buf);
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
        media: Arc<StdMutex<Vec<String>>>,
        files: Arc<StdMutex<Vec<String>>>,
    }
    #[async_trait::async_trait]
    impl ChannelNotifier for Notices {
        async fn notify(&self, text: &str) {
            self.items.lock().unwrap().push(text.to_string());
        }
        async fn notify_media(&self, media: &[OutboundMedia]) -> usize {
            let mut items = self.media.lock().unwrap();
            for item in media {
                items.push(item.path.clone());
            }
            media.len()
        }
        async fn notify_files(&self, files: &[OutboundMedia]) {
            let mut items = self.files.lock().unwrap();
            for item in files {
                items.push(item.path.clone());
            }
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
            "⟳ **ask_user** · Pick one
⟳ **ask_user** · Pick one
✓ **ask_user**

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
            "⟳ **gated_tool** · gated_tool
⟳ **gated_tool** · gated_tool
✓ **gated_tool**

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
            card_id: Arc::new(AsyncMutex::new(None)),
            sequence: Arc::new(AtomicI64::new(0)),
            last_update: Arc::new(AsyncMutex::new(tokio::time::Instant::now())),
            started_at: Arc::new(AsyncMutex::new(None)),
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
        // PATCH card updates carry only content (no msg_type).
        assert!(patches.iter().all(|body| body.get("msg_type").is_none()));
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
            "✓ **tool**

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

    #[test]
    fn wecom_media_callbacks_and_aes_cbc_roundtrip() {
        let settings = crate::channels::WecomChannel {
            bot_id: "bot-1".into(),
            ..Default::default()
        };
        let image = json!({
            "cmd":"aibot_msg_callback",
            "headers":{"req_id":"req-1"},
            "body":{
                "msgid":"m1","aibotid":"bot-1","chatid":"","chattype":"single",
                "from":{"userid":"u1"},"msgtype":"image",
                "image":{"url":"https://example/img","aeskey":"key-1"}
            }
        });
        let (inbound, req_id) = inbound_from_callback(&settings, &image).expect("image inbound");
        assert_eq!(req_id, "req-1");
        assert!(inbound.text.is_empty());
        assert_eq!(inbound.media.len(), 1);
        assert_eq!(inbound.media[0].kind, "image");
        assert_eq!(inbound.media[0].url, "https://example/img");
        assert_eq!(inbound.media[0].aes_key, "key-1");

        let mixed = json!({
            "cmd":"aibot_msg_callback",
            "headers":{"req_id":"req-2"},
            "body":{
                "msgid":"m2","aibotid":"bot-1","chatid":"","chattype":"single",
                "from":{"userid":"u1"},"msgtype":"mixed",
                "mixed":{"msg_item":[
                    {"msgtype":"text","text":{"content":"@bot 看看这张图"}},
                    {"msgtype":"image","image":{"url":"https://example/i2","aeskey":"key-2"}}
                ]},
                "quote":{"msgtype":"text","text":{"content":"上文"}}
            }
        });
        let (inbound, _) = inbound_from_callback(&settings, &mixed).expect("mixed inbound");
        assert!(inbound.text.starts_with("[引用] 上文"));
        assert!(inbound.text.contains("看看这张图"));
        assert_eq!(inbound.media.len(), 1);
        assert_eq!(inbound.media[0].url, "https://example/i2");

        // AES-256-CBC, IV = key[..16], PKCS#7 to 32-byte multiples.
        use aes::cipher::{BlockEncrypt, KeyInit};
        let key_bytes: [u8; 32] = *b"0123456789abcdef0123456789abcdef";
        let cipher = aes::Aes256::new_from_slice(&key_bytes).unwrap();
        let mut iv: [u8; 16] = key_bytes[..16].try_into().unwrap();
        let mut plaintext = b"hello wecom media".to_vec();
        let pad = 32 - (plaintext.len() % 32);
        plaintext.extend(std::iter::repeat_n(pad as u8, pad));
        let mut ciphertext = vec![];
        for chunk in plaintext.as_chunks::<16>().0 {
            let mut block = aes::cipher::generic_array::GenericArray::clone_from_slice(chunk);
            for index in 0..16 {
                block[index] ^= iv[index];
            }
            cipher.encrypt_block(&mut block);
            iv = block.into();
            ciphertext.extend_from_slice(&block);
        }
        let raw_key = std::str::from_utf8(&key_bytes).unwrap();
        assert_eq!(
            decrypt_wecom_media(&ciphertext, raw_key).unwrap(),
            b"hello wecom media"
        );
        let base64_key = BASE64.encode(key_bytes);
        assert_eq!(
            decrypt_wecom_media(&ciphertext, &base64_key).unwrap(),
            b"hello wecom media"
        );
    }

    #[test]
    fn qq_voice_attachments_passive_window_and_mention_tags() {
        let data = json!({
            "attachments":[{
                "content_type":"voice",
                "url":"//cdn.example/v.silk",
                "voice_wav_url":"https://cdn.example/v.wav",
                "asr_refer_text":"你好"
            }]
        });
        let media = qq_attachments(&data);
        assert_eq!(media.len(), 1);
        assert_eq!(media[0].kind, "audio");
        assert_eq!(media[0].url, "https://cdn.example/v.wav");
        assert_eq!(media[0].name, "voice.wav");
        assert_eq!(qq_asr_text(&data), "你好");

        assert_eq!(strip_qq_mention_tags("<@abc> hello <@all>"), "hello");

        let now = time::OffsetDateTime::now_utc();
        let rfc3339 = &time::format_description::well_known::Rfc3339;
        let mut message = inbound("window");
        message.channel_type = "qq".into();
        message
            .meta
            .insert("timestamp".into(), now.format(rfc3339).unwrap());
        assert!(qq_passive_window_open(&message));
        message.meta.insert(
            "timestamp".into(),
            (now - time::Duration::hours(2)).format(rfc3339).unwrap(),
        );
        assert!(!qq_passive_window_open(&message));

        let settings = crate::channels::QQChannel {
            app_id: "app-1".into(),
            ..Default::default()
        };
        let group_full = json!({
            "id":"gm1","group_openid":"g1","content":"<@botopenid> hello team",
            "author":{"member_openid":"m1"},
            "mentions":[{"is_you":false}]
        });
        let inbound =
            qq_inbound(&settings, "GROUP_MESSAGE_CREATE", &group_full).expect("group full inbound");
        assert_eq!(inbound.text, "hello team");
        assert_eq!(
            inbound.meta.get("mentioned").map(String::as_str),
            Some("false")
        );
    }

    #[test]
    fn feishu_cards_declare_update_multi_and_valid_input_enum() {
        let card = build_ask_form_card(
            "需要你的确认",
            "Fill",
            &[json!({"name":"age","label":"Age","type":"number"})],
            "dw|a|ask-1|form",
        );
        assert_eq!(card["config"]["update_multi"], true);
        let text = card.to_string();
        assert!(text.contains("\"input_type\":\"text\""));
        assert!(!text.contains("\"input_type\":\"number\""));
        let plain = build_interactive_card("标题", "正文", &[]);
        assert_eq!(plain["config"]["update_multi"], true);
    }

    #[tokio::test]
    async fn weixin_send_text_checks_business_codes_and_typing() {
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/sendmessage"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"ret":-2,"errmsg":"prepare failed"})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/getconfig"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"ret":0,"typing_ticket":"ticket-1"})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/sendtyping"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({"ret":0})))
            .mount(&api)
            .await;
        let client = WeixinClient::new();
        let account = crate::product::ProductWeixinAccount {
            account_id: "a1".into(),
            token: "tok".into(),
            base_url: String::new(),
            user_id: "u1".into(),
            project_id: String::new(),
            sync_buf: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let error = client
            .send_text(&account, &api.uri(), "u1", "hi", "ctx")
            .await
            .expect_err("ret=-2 must fail");
        assert!(error.contains("ret=-2"), "{error}");
        let ticket = client
            .get_config(&account, &api.uri(), "u1", "ctx")
            .await
            .unwrap();
        assert_eq!(ticket, "ticket-1");
        client
            .send_typing(&account, &api.uri(), "u1", &ticket, 1)
            .await
            .unwrap();

        let ok_api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/sendmessage"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"ret":0,"message_id":"123"})),
            )
            .mount(&ok_api)
            .await;
        client
            .send_text(&account, &ok_api.uri(), "u1", "hi", "ctx")
            .await
            .unwrap();
    }

    #[test]
    fn rich_format_helpers_and_wecom_button_card() {
        assert_eq!(render_tool_line("✓ exec_shell"), "✓ **exec_shell**");
        assert_eq!(
            render_tool_line("⟳ exec_shell · ls -la"),
            "⟳ **exec_shell** · ls -la"
        );
        assert_eq!(
            strip_markdown_for_plain("**已完成**\n\n> ✓ **tool**\n\n`code`"),
            "已完成\n\n✓ tool\n\ncode"
        );
        let card = build_wecom_button_card(
            "工具授权",
            "工具：write",
            "需要写入文件",
            &permission_actions("appr-9"),
            "dwtask123",
        );
        assert_eq!(card["card_type"], "button_interaction");
        assert_eq!(card["task_id"], "dwtask123");
        let buttons = card["button_list"].as_array().unwrap();
        assert_eq!(buttons.len(), 3);
        assert_eq!(buttons[0]["key"], "dw|p|appr-9|once");
        assert_eq!(buttons[2]["key"], "dw|p|appr-9|deny");
        assert_eq!(card["sub_title_text"], "需要写入文件");
        let task_id = new_wecom_task_id();
        assert!(task_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@')));
    }

    #[test]
    fn outbound_media_collection_md5_and_weixin_encrypt_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join("out")).unwrap();
        std::fs::write(project.join("out/chart.png"), [1u8, 2, 3]).unwrap();
        std::fs::write(project.join("report.pdf"), b"%PDF-1.4 test").unwrap();
        let text = format!(
            "图表已生成: out/chart.png , 报告见 {}/report.pdf , 参考 https://example.com/a.png 与 out/missing.png",
            project.display()
        );
        let media = collect_outbound_media(&text, project.to_str().unwrap());
        assert_eq!(media.len(), 2, "{media:?}");
        assert_eq!(media[0].kind, "image");
        assert_eq!(media[0].name, "chart.png");
        assert_eq!(media[1].kind, "file");
        assert_eq!(media[1].name, "report.pdf");
        let dup = collect_outbound_media(
            &format!("out/chart.png {}", project.join("out/chart.png").display()),
            project.to_str().unwrap(),
        );
        assert_eq!(dup.len(), 1);
        assert_eq!(md5_hex(b"hello"), "5d41402abc4b2a76b9719d911017c592");
        let key = weixin_random_key();
        let plain = b"weixin outbound media payload";
        let cipher = encrypt_weixin_aes_128_ecb(plain, &key);
        let hex_key: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            decrypt_weixin_aes_128_ecb(&cipher, &hex_key).unwrap(),
            plain
        );
    }

    #[tokio::test]
    async fn qq_media_upload_and_send_contract() {
        let _env = QQ_ENV_LOCK.lock().await;
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/token"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token":"tok","expires_in":7200})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v2/users/u1/files"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"file_uuid":"fu","file_info":"fi-1","ttl":300})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v2/users/u1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({"id":"m-out"})))
            .mount(&api)
            .await;
        let old_token = std::env::var("WORK_QQ_TOKEN_URL").ok();
        let old_api = std::env::var("WORK_QQ_API_BASE").ok();
        std::env::set_var("WORK_QQ_TOKEN_URL", format!("{}/token", api.uri()));
        std::env::set_var("WORK_QQ_API_BASE", api.uri());
        let qc = crate::channels::QQChannel {
            app_id: "app-1".into(),
            client_secret: "secret".into(),
            ..Default::default()
        };
        let client = QqClient::new(&qc);
        let mut message = inbound("look");
        message.channel_type = "qq".into();
        message.account_id = "app-1".into();
        message.peer_id = "u1".into();
        message.message_id = "m1".into();
        message.meta.insert("receive_type".into(), "c2c".into());
        message.meta.insert("openid".into(), "u1".into());
        let notifier = QqChannelNotifier {
            client,
            inbound: message,
            stream: Arc::new(AsyncMutex::new(QqStreamHandle::default())),
        };
        let temp = tempfile::tempdir().unwrap();
        let img = temp.path().join("chart.png");
        std::fs::write(&img, [1u8, 2, 3, 4]).unwrap();
        notifier
            .notify_media(&[OutboundMedia {
                kind: "image".into(),
                name: "chart.png".into(),
                mime_type: "image/png".into(),
                path: img.to_string_lossy().into_owned(),
                size: 4,
            }])
            .await;
        let requests = api.received_requests().await.unwrap_or_default();
        let upload = requests
            .iter()
            .find(|request| request.url.path() == "/v2/users/u1/files")
            .expect("qq files upload");
        let body: Value = serde_json::from_slice(&upload.body).unwrap();
        assert_eq!(body["file_type"], 1);
        assert_eq!(body["file_data"], BASE64.encode([1u8, 2, 3, 4]));
        assert_eq!(body["srv_send_msg"], false);
        let send = requests
            .iter()
            .find(|request| request.url.path() == "/v2/users/u1/messages")
            .expect("qq media send");
        let body: Value = serde_json::from_slice(&send.body).unwrap();
        assert_eq!(body["msg_type"], 7);
        assert_eq!(body["media"]["file_info"], "fi-1");
        assert_eq!(body["msg_id"], "m1");
        match old_token {
            Some(value) => std::env::set_var("WORK_QQ_TOKEN_URL", value),
            None => std::env::remove_var("WORK_QQ_TOKEN_URL"),
        }
        match old_api {
            Some(value) => std::env::set_var("WORK_QQ_API_BASE", value),
            None => std::env::remove_var("WORK_QQ_API_BASE"),
        }
    }

    #[tokio::test]
    async fn feishu_media_upload_and_send_contract() {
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
            .and(wiremock::matchers::path("/open-apis/im/v1/images"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,"data":{"image_key":"img_k"}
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
        let client = FeishuClient {
            http: reqwest::Client::new(),
            app_id: "app-1".into(),
            app_secret: "secret".into(),
            origin: api.uri(),
            api_base: format!("{}/open-apis", api.uri()),
            token: Arc::new(AsyncMutex::new(FeishuTokenCache::default())),
        };
        let notifier = FeishuChannelNotifier {
            client,
            receive_id: "oc_1".into(),
            receive_type: "chat_id".into(),
            placeholder_id: Arc::new(AsyncMutex::new(None)),
            rich_progress: true,
            progress_body: Arc::new(AsyncMutex::new(String::new())),
            started: Arc::new(AtomicBool::new(true)),
            card_id: Arc::new(AsyncMutex::new(None)),
            sequence: Arc::new(AtomicI64::new(0)),
            last_update: Arc::new(AsyncMutex::new(tokio::time::Instant::now())),
            started_at: Arc::new(AsyncMutex::new(None)),
        };
        let temp = tempfile::tempdir().unwrap();
        let img = temp.path().join("chart.png");
        std::fs::write(&img, [1u8, 2, 3, 4]).unwrap();
        notifier
            .notify_media(&[OutboundMedia {
                kind: "image".into(),
                name: "chart.png".into(),
                mime_type: "image/png".into(),
                path: img.to_string_lossy().into_owned(),
                size: 4,
            }])
            .await;
        let requests = api.received_requests().await.unwrap_or_default();
        assert!(
            requests
                .iter()
                .any(|request| request.url.path() == "/open-apis/im/v1/images"),
            "feishu image upload missing"
        );
        let send = requests
            .iter()
            .find(|request| request.url.path() == "/open-apis/im/v1/messages")
            .expect("feishu media send");
        let body: Value = serde_json::from_slice(&send.body).unwrap();
        assert_eq!(body["msg_type"], "image");
        assert!(body["content"].as_str().unwrap().contains("img_k"));
    }

    #[tokio::test]
    async fn weixin_media_upload_flow_and_send() {
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/getuploadurl"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"ret":0,"upload_param":"up-1"})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/upload"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).insert_header("x-encrypted-param", "ep-1"),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/sendmessage"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"ret":0,"message_id":"9"})),
            )
            .mount(&api)
            .await;
        let old_cdn = std::env::var("WORK_WEIXIN_CDN_BASE").ok();
        std::env::set_var("WORK_WEIXIN_CDN_BASE", api.uri());
        let client = WeixinClient::new();
        let account = crate::product::ProductWeixinAccount {
            account_id: "a1".into(),
            token: "tok".into(),
            base_url: String::new(),
            user_id: "u1".into(),
            project_id: String::new(),
            sync_buf: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let data = b"chart-bytes";
        let item = client
            .upload_media(&account, &api.uri(), "u1", 1, "chart.png", data)
            .await
            .unwrap();
        assert_eq!(item["type"], 2);
        assert_eq!(item["image_item"]["media"]["encrypt_query_param"], "ep-1");
        assert_eq!(item["image_item"]["mid_size"], 16);
        let aes_key_b64 = item["image_item"]["media"]["aes_key"].as_str().unwrap();
        let hex_key = String::from_utf8(BASE64.decode(aes_key_b64).unwrap()).unwrap();
        assert_eq!(hex_key.len(), 32);
        client
            .send_media(&account, &api.uri(), "u1", item, "ctx")
            .await
            .unwrap();
        let requests = api.received_requests().await.unwrap_or_default();
        let prep = requests
            .iter()
            .find(|request| request.url.path() == "/ilink/bot/getuploadurl")
            .expect("getuploadurl");
        let body: Value = serde_json::from_slice(&prep.body).unwrap();
        assert_eq!(body["rawfilemd5"], md5_hex(data));
        assert_eq!(body["filesize"], 16);
        assert_eq!(body["no_need_thumb"], true);
        match old_cdn {
            Some(value) => std::env::set_var("WORK_WEIXIN_CDN_BASE", value),
            None => std::env::remove_var("WORK_WEIXIN_CDN_BASE"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn files_commands_list_get_and_confine_to_project() {
        let env = setup_env(vec![TraceChatProvider::text("noop")], None, vec![]).await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("proj");
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("out/report.pdf"), b"%PDF test").unwrap();
        std::fs::write(dir.join("notes.txt"), b"notes").unwrap();
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, b"secret").unwrap();
        let projects = crate::project::ProjectManager::new(
            env.products.store().clone(),
            temp.path().to_path_buf(),
        );
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Files".into(),
                directory: dir.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .unwrap();
        let mut message = inbound("/files");
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("out/"), "{reply}");
        assert!(reply.contains("notes.txt"), "{reply}");
        assert!(reply.contains("/get"), "{reply}");

        let mut message = inbound("/files out");
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("report.pdf"), "{reply}");

        let mut message = inbound("/get out/report.pdf");
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("已发送文件：report.pdf"), "{reply}");
        assert_eq!(env.notifier.media.lock().unwrap().len(), 1);

        let mut message = inbound(&format!("/get {}", outside.display()));
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("只能获取当前项目目录内的文件"), "{reply}");

        let mut message = inbound("/get ../outside.txt");
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("只能获取当前项目目录内的文件"), "{reply}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn turn_generated_files_append_to_final_report() {
        let env = setup_env(vec![TraceChatProvider::text("报告已完成")], None, vec![]).await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("proj");
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("report.pdf");
        std::fs::write(&pdf, b"%PDF generated").unwrap();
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
        env.products
            .store()
            .record_tool_result_file_changes(
                &ToolContext {
                    turn_id: turn.id.clone(),
                    call_id: "call-1".into(),
                    ..Default::default()
                },
                "write",
                &json!({"path": pdf.to_string_lossy(), "op": "create", "changed": true}),
            )
            .unwrap();
        let reply = collect_reply(
            &env.products,
            &session.id,
            &turn.id,
            0,
            Some(&env.notifier),
            false,
            &[],
            dir.to_str().unwrap(),
        )
        .await
        .unwrap();
        assert!(reply.text.contains("报告已完成"), "{}", reply.text);
        assert!(reply.text.contains("本次生成的文件"), "{}", reply.text);
        assert!(reply.text.contains("report.pdf"), "{}", reply.text);
        assert_eq!(reply.media.len(), 1);
        assert_eq!(reply.media[0].name, "report.pdf");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lazy_file_registry_and_feishu_click_fetch() {
        let env = setup_env(vec![TraceChatProvider::text("noop")], None, vec![]).await;
        let temp = tempfile::tempdir().unwrap();
        let img = temp.path().join("chart.png");
        std::fs::write(&img, [9u8, 8, 7, 6]).unwrap();
        let media = OutboundMedia {
            kind: "image".into(),
            name: "chart.png".into(),
            mime_type: "image/png".into(),
            path: img.to_string_lossy().into_owned(),
            size: 4,
        };
        env.products
            .store()
            .upsert_channel_binding(&ProductChannelBinding {
                channel_type: "feishu".into(),
                account_id: "app-1".into(),
                peer_id: "ou_1".into(),
                session_id: String::new(),
                meta: BTreeMap::new(),
                ..Default::default()
            })
            .unwrap();
        register_channel_files(
            &env.products,
            "feishu",
            "app-1",
            "ou_1",
            std::slice::from_ref(&media),
        );
        let id = channel_file_id(&media.path);
        let token = encode_callback("f", &id, "");
        let (kind, got_id, _) = decode_callback_token(&token).unwrap();
        assert_eq!(kind, "f");
        assert_eq!(got_id, id);
        let resolved =
            registered_channel_file(&env.products, "feishu", "app-1", "ou_1", &id).unwrap();
        assert_eq!(resolved.name, "chart.png");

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
            .and(wiremock::matchers::path("/open-apis/im/v1/images"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,"data":{"image_key":"img_k"}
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
        let client = FeishuClient {
            http: reqwest::Client::new(),
            app_id: "app-1".into(),
            app_secret: "secret".into(),
            origin: api.uri(),
            api_base: format!("{}/open-apis", api.uri()),
            token: Arc::new(AsyncMutex::new(FeishuTokenCache::default())),
        };
        let settings = crate::channels::FeishuChannel {
            app_id: "app-1".into(),
            ..Default::default()
        };
        let event = json!({
            "schema":"2.0",
            "header":{"event_type":"card.action.trigger"},
            "event":{
                "operator":{"open_id":"ou_1"},
                "action":{"value":{"dw": token}},
                "context":{"open_chat_id":"oc_1","open_message_id":"om_1"}
            }
        });
        let response = handle_feishu_card_action(&env.products, &settings, &client, &event).await;
        assert_eq!(response["toast"]["content"], "已处理");
        let requests = api.received_requests().await.unwrap_or_default();
        assert!(
            requests
                .iter()
                .any(|request| request.url.path() == "/open-apis/im/v1/images"),
            "click must trigger upload"
        );
        let sends: Vec<Value> = requests
            .iter()
            .filter(|request| request.url.path() == "/open-apis/im/v1/messages")
            .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
            .collect();
        assert!(sends.iter().any(|body| body["msg_type"] == "image"
            && body["content"]
                .as_str()
                .unwrap_or_default()
                .contains("img_k")));
        assert!(sends.iter().any(|body| body["content"]
            .as_str()
            .unwrap_or_default()
            .contains("已发送文件：chart.png")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn turn_files_default_lazy_no_auto_upload() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("proj");
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("chart.png");
        std::fs::write(&img, [1u8, 2, 3, 4]).unwrap();
        let env = setup_env(
            vec![TraceChatProvider::text(&format!(
                "图表已生成: {}",
                img.display()
            ))],
            None,
            vec![],
        )
        .await;
        let projects = crate::project::ProjectManager::new(
            env.products.store().clone(),
            temp.path().to_path_buf(),
        );
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Lazy".into(),
                directory: dir.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .unwrap();
        let mut message = inbound("生成图表");
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("本次生成的文件"), "{reply}");
        // Lazy default: file list presented, nothing uploaded yet.
        assert_eq!(env.notifier.files.lock().unwrap().len(), 1);
        assert_eq!(env.notifier.media.lock().unwrap().len(), 0);
        let binding = env
            .products
            .store()
            .channel_binding("wecom", "bot-1", "peer-1")
            .unwrap()
            .unwrap();
        let files: Value = serde_json::from_str(binding.meta.get("files").unwrap()).unwrap();
        let canonical_img = img.canonicalize().unwrap();
        assert!(files
            .get(channel_file_id(&canonical_img.to_string_lossy()))
            .is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pair_code_binds_peer_to_project_once() {
        let env = setup_env(vec![TraceChatProvider::text("noop")], None, vec![]).await;
        let temp = tempfile::tempdir().unwrap();
        let projects = crate::project::ProjectManager::new(
            env.products.store().clone(),
            temp.path().to_path_buf(),
        );
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Paired".into(),
                directory: String::new(),
                ..Default::default()
            })
            .unwrap();
        let code = create_channel_pair_code(&project.id);
        let message = inbound(&format!("/pair {code}"));
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("已绑定项目「Paired」"), "{reply}");
        let binding = env
            .products
            .store()
            .channel_binding("wecom", "bot-1", "peer-1")
            .unwrap()
            .unwrap();
        assert_eq!(binding.meta.get("project_id"), Some(&project.id));
        // One-shot: the same code cannot be reused.
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("无效或已过期"), "{reply}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sensitive_files_are_blocked_from_channels() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("proj");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::create_dir_all(dir.join("certs")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("config/.env"), "SECRET=1").unwrap();
        std::fs::write(
            dir.join("certs/server.key"),
            "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
        )
        .unwrap();
        std::fs::write(dir.join("docs/aws.txt"), "key AKIAIOSFODNN7EXAMPLE").unwrap();
        std::fs::write(dir.join("out/chart.png"), [1u8, 2, 3]).unwrap();
        let text = "config/.env certs/server.key docs/aws.txt out/chart.png";
        let media = collect_outbound_media(text, dir.to_str().unwrap());
        assert_eq!(media.len(), 1, "{media:?}");
        assert_eq!(media[0].name, "chart.png");
        assert!(is_sensitive_media_path("/home/u/.ssh/id_rsa"));
        assert!(is_sensitive_media_path("/proj/.env.production"));
        assert!(is_sensitive_media_content(
            dir.join("docs/aws.txt").to_str().unwrap()
        ));
        assert!(!is_sensitive_media(
            dir.join("out/chart.png").to_str().unwrap()
        ));

        let env = setup_env(vec![TraceChatProvider::text("noop")], None, vec![]).await;
        let projects = crate::project::ProjectManager::new(
            env.products.store().clone(),
            temp.path().to_path_buf(),
        );
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Sec".into(),
                directory: dir.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .unwrap();
        let mut message = inbound("/get config/.env");
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(reply.contains("敏感文件"), "{reply}");
        assert_eq!(env.notifier.media.lock().unwrap().len(), 0);
        // Listing hides sensitive entries.
        let mut message = inbound("/files config");
        message.meta.insert("project_id".into(), project.id.clone());
        let reply = process_inbound(&env.products, &env.config, &message, Some(&env.notifier))
            .await
            .unwrap();
        assert!(!reply.contains(".env"), "{reply}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn feishu_offline_catchup_delivers_missed_messages() {
        let env = setup_env(vec![TraceChatProvider::text("missed reply")], None, vec![]).await;
        env.config
            .update_config(&json!({
                "channels": {
                    "feishu": {
                        "enabled": true,
                        "defaultAgentId": "agent-1",
                        "defaultModelId": "mock/model",
                        "projectId": env.project_id,
                    }
                }
            }))
            .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let mut meta = BTreeMap::new();
        meta.insert("chat_id".into(), "oc_1".to_string());
        meta.insert("last_sync".into(), (now - 7200).to_string());
        env.products
            .store()
            .upsert_channel_binding(&ProductChannelBinding {
                channel_type: "feishu".into(),
                account_id: "app-1".into(),
                peer_id: "ou_1".into(),
                session_id: String::new(),
                meta,
                ..Default::default()
            })
            .unwrap();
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
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/open-apis/im/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,
                "data":{
                    "items":[{
                        "message_id":"om_missed",
                        "msg_type":"text",
                        "create_time": format!("{}", (now - 3600) * 1000),
                        "body":{"content":"{\"text\":\"offline hello\"}"},
                        "sender":{"sender_type":"user","id":{"open_id":"ou_1"}}
                    },{
                        "message_id":"om_bot",
                        "msg_type":"text",
                        "body":{"content":"{\"text\":\"bot echo\"}"},
                        "sender":{"sender_type":"app","id":{"open_id":"ou_bot"}}
                    }],
                    "has_more":false
                }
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
        let client = FeishuClient {
            http: reqwest::Client::new(),
            app_id: "app-1".into(),
            app_secret: "secret".into(),
            origin: api.uri(),
            api_base: format!("{}/open-apis", api.uri()),
            token: Arc::new(AsyncMutex::new(FeishuTokenCache::default())),
        };
        let settings = crate::channels::FeishuChannel {
            app_id: "app-1".into(),
            ..Default::default()
        };
        let dedup = Arc::new(StdMutex::new(FeishuDedup::default()));
        feishu_offline_catchup(
            &client,
            &settings,
            &env.config,
            &env.products,
            dedup.clone(),
            CancellationToken::new(),
        )
        .await;
        let sessions = env.products.store().list_sessions().unwrap();
        assert!(
            sessions
                .iter()
                .any(|session| session.title.contains("offline hello")),
            "{sessions:?}"
        );
        assert!(dedup.lock().unwrap().set.contains("om_missed"));
        assert!(!dedup.lock().unwrap().set.contains("om_bot"));
        let binding = env
            .products
            .store()
            .channel_binding("feishu", "app-1", "ou_1")
            .unwrap()
            .unwrap();
        let last_sync: i64 = binding.meta.get("last_sync").unwrap().parse().unwrap();
        assert!(last_sync > now - 7200);
    }

    #[test]
    fn upload_cache_roundtrip_and_expiry() {
        upload_cache_put("dw-test:roundtrip", "value-1", Duration::from_secs(60));
        assert_eq!(
            upload_cache_get("dw-test:roundtrip").as_deref(),
            Some("value-1")
        );
        upload_cache_put("dw-test:expired", "v", Duration::ZERO);
        assert!(upload_cache_get("dw-test:expired").is_none());
    }

    #[test]
    fn wecom_ai_assistant_compat_info_captured() {
        let settings = crate::channels::WecomChannel {
            bot_id: "bot-1".into(),
            ..Default::default()
        };
        let envelope = json!({
            "cmd":"aibot_msg_callback",
            "headers":{"req_id":"req-1"},
            "body":{
                "msgid":"m1","aibotid":"bot-1","chatid":"chat-1","chattype":"group",
                "from":{"userid":"u1"},"msgtype":"text","text":{"content":"hello"},
                "compat_info":{"source":"ai_assistant","from_ai_assistant":{"task_id":"task-9","sub_id":1,"total_sub_count":1}}
            }
        });
        let (inbound, _) = inbound_from_callback(&settings, &envelope).unwrap();
        assert_eq!(
            inbound.meta.get("ai_assistant").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            inbound.meta.get("ai_task_id").map(String::as_str),
            Some("task-9")
        );
    }

    #[tokio::test]
    async fn qq_chunked_upload_flow_and_cache() {
        let _env = QQ_ENV_LOCK.lock().await;
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/token"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token":"tok","expires_in":7200})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v2/users/u1/upload_prepare"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "upload_id":"up-1",
                "block_size":"4",
                "parts":[
                    {"index":0,"presigned_url":format!("{}/part0", api.uri()),"block_size":"4"},
                    {"index":1,"presigned_url":format!("{}/part1", api.uri()),"block_size":"4"}
                ]
            })))
            .mount(&api)
            .await;
        for path in ["/part0", "/part1"] {
            wiremock::Mock::given(wiremock::matchers::method("PUT"))
                .and(wiremock::matchers::path(path))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({})))
                .mount(&api)
                .await;
        }
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v2/users/u1/upload_part_finish"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v2/users/u1/files"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"file_info":"fi-chunked","ttl":0})),
            )
            .mount(&api)
            .await;
        let old_token = std::env::var("WORK_QQ_TOKEN_URL").ok();
        let old_api = std::env::var("WORK_QQ_API_BASE").ok();
        std::env::set_var("WORK_QQ_TOKEN_URL", format!("{}/token", api.uri()));
        std::env::set_var("WORK_QQ_API_BASE", api.uri());
        let qc = crate::channels::QQChannel {
            app_id: "app-1".into(),
            client_secret: "secret".into(),
            ..Default::default()
        };
        let client = QqClient::new(&qc);
        let mut message = inbound("x");
        message.channel_type = "qq".into();
        message.meta.insert("receive_type".into(), "c2c".into());
        message.meta.insert("openid".into(), "u1".into());
        let data = [7u8; 8];
        let file_info = client
            .upload_file_chunked(&message, 4, "big.bin", &data)
            .await
            .unwrap();
        assert_eq!(file_info, "fi-chunked");
        // Second identical upload hits the dedup cache (no new prepare).
        let again = client
            .upload_file_chunked(&message, 4, "big.bin", &data)
            .await
            .unwrap();
        assert_eq!(again, "fi-chunked");
        let requests = api.received_requests().await.unwrap_or_default();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == "/v2/users/u1/upload_prepare")
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == "/v2/users/u1/upload_part_finish")
                .count(),
            2
        );
        let prep = requests
            .iter()
            .find(|request| request.url.path() == "/v2/users/u1/upload_prepare")
            .unwrap();
        let body: Value = serde_json::from_slice(&prep.body).unwrap();
        assert_eq!(body["md5"], md5_hex(&data));
        assert_eq!(body["sha1"], sha1_hex(&data));
        assert_eq!(body["file_size"], "8");
        let merge = requests
            .iter()
            .find(|request| request.url.path() == "/v2/users/u1/files")
            .unwrap();
        let body: Value = serde_json::from_slice(&merge.body).unwrap();
        assert_eq!(body["upload_id"], "up-1");
        match old_token {
            Some(value) => std::env::set_var("WORK_QQ_TOKEN_URL", value),
            None => std::env::remove_var("WORK_QQ_TOKEN_URL"),
        }
        match old_api {
            Some(value) => std::env::set_var("WORK_QQ_API_BASE", value),
            None => std::env::remove_var("WORK_QQ_API_BASE"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_command_and_user_allowlist() {
        let env = setup_env(vec![TraceChatProvider::text("ok")], None, vec![]).await;
        // No session yet: /stop reports nothing running.
        let reply = process_inbound(
            &env.products,
            &env.config,
            &inbound("/stop"),
            Some(&env.notifier),
        )
        .await
        .unwrap();
        assert!(reply.contains("没有进行中的任务"), "{reply}");

        // Allowlist blocks non-listed peers.
        env.config
            .update_config(&json!({
                "channels": {
                    "wecom": {
                        "enabled": true,
                        "defaultAgentId": "agent-1",
                        "defaultModelId": "mock/model",
                        "projectId": env.project_id,
                        "autoApprove": true,
                        "allowedUsers": ["someone-else"],
                    }
                }
            }))
            .unwrap();
        let reply = process_inbound(
            &env.products,
            &env.config,
            &inbound("hello"),
            Some(&env.notifier),
        )
        .await
        .unwrap();
        assert!(reply.contains("没有使用此机器人的权限"), "{reply}");

        // Listed peer passes through.
        env.config
            .update_config(&json!({
                "channels": {
                    "wecom": {
                        "enabled": true,
                        "defaultAgentId": "agent-1",
                        "defaultModelId": "mock/model",
                        "projectId": env.project_id,
                        "autoApprove": true,
                        "allowedUsers": ["peer-1"],
                    }
                }
            }))
            .unwrap();
        let reply = process_inbound(
            &env.products,
            &env.config,
            &inbound("hello"),
            Some(&env.notifier),
        )
        .await
        .unwrap();
        assert_eq!(reply, "ok");
        // Active session exists now; /stop with no active turn is graceful.
        let reply = process_inbound(
            &env.products,
            &env.config,
            &inbound("/stop"),
            Some(&env.notifier),
        )
        .await
        .unwrap();
        assert!(reply.contains("没有进行中的任务"), "{reply}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn outbox_retries_undelivered_replies() {
        let _env = FEISHU_ENV_LOCK.lock().await;
        let env = setup_env(vec![], None, vec![]).await;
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
            .respond_with(wiremock::ResponseTemplate::new(500))
            .up_to_n_times(1)
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/open-apis/im/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,"data":{"message_id":"om_out"}
            })))
            .mount(&api)
            .await;
        let old_origin = std::env::var("WORK_FEISHU_API_ORIGIN").ok();
        std::env::set_var("WORK_FEISHU_API_ORIGIN", api.uri());
        env.config
            .update_config(&json!({
                "channels": {
                    "feishu": {
                        "appId": "app-1",
                        "appSecret": "secret",
                    }
                }
            }))
            .unwrap();
        env.products
            .store()
            .enqueue_channel_outbox(
                &crate::product::ChannelTarget {
                    channel_type: "feishu".into(),
                    account_id: "app-1".into(),
                    receive_id: "oc_1".into(),
                    receive_type: "chat_id".into(),
                    context: json!({}),
                },
                "final answer",
            )
            .unwrap();
        let runtime = ChannelRuntime::new();
        // First attempt fails -> backoff scheduled, nothing due now.
        let delivered = runtime.flush_outbox_once(&env.products, &env.config).await;
        assert_eq!(delivered, 0);
        assert!(runtime.flush_outbox_once(&env.products, &env.config).await == 0);
        let scheduled = env
            .products
            .store()
            .list_due_channel_outbox("9999-12-31T00:00:00Z", 10)
            .unwrap();
        assert_eq!(scheduled.len(), 1);
        assert_eq!(scheduled[0].attempts, 1);
        assert_eq!(scheduled[0].status, "pending");
        assert!(scheduled[0].next_attempt_at > crate::product::now());
        // Simulate the backoff elapsing; retry succeeds.
        env.products
            .store()
            .update_channel_outbox(&scheduled[0].id, 1, "pending", &crate::product::now())
            .unwrap();
        let delivered = runtime.flush_outbox_once(&env.products, &env.config).await;
        assert_eq!(delivered, 1);
        let remaining = env
            .products
            .store()
            .list_due_channel_outbox("9999-12-31T00:00:00Z", 10)
            .unwrap();
        assert!(remaining.is_empty());
        let requests = api.received_requests().await.unwrap_or_default();
        let sends: Vec<Value> = requests
            .iter()
            .filter(|request| request.url.path() == "/open-apis/im/v1/messages")
            .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
            .collect();
        assert!(sends.iter().any(|body| body["content"]
            .as_str()
            .unwrap_or_default()
            .contains("final answer")));
        match old_origin {
            Some(value) => std::env::set_var("WORK_FEISHU_API_ORIGIN", value),
            None => std::env::remove_var("WORK_FEISHU_API_ORIGIN"),
        }
    }
}
