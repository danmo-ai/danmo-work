use crate::json::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::product_config::ConfigManager;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WeixinChannel {
    pub(crate) enabled: bool,
    pub(crate) default_agent_id: String,
    pub(crate) default_model_id: String,
    pub(crate) auto_approve: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) allowed_users: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) default_project_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct FeishuChannel {
    pub(crate) enabled: bool,
    pub(crate) default_agent_id: String,
    pub(crate) default_model_id: String,
    pub(crate) auto_approve: bool,
    pub(crate) app_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) app_secret: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) domain: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) project_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) allowed_users: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rich_progress: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WecomChannel {
    pub(crate) enabled: bool,
    pub(crate) default_agent_id: String,
    pub(crate) default_model_id: String,
    pub(crate) auto_approve: bool,
    pub(crate) bot_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) secret: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) allowed_users: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) ws_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) project_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct QQChannel {
    pub(crate) enabled: bool,
    pub(crate) default_agent_id: String,
    pub(crate) default_model_id: String,
    pub(crate) auto_approve: bool,
    pub(crate) app_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) client_secret: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) project_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_c2c_stream: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) allowed_users: Vec<String>,
    #[serde(default)]
    pub(crate) group: QQGroupPolicy,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct QQGroupPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) require_mention: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) deny_tools: Vec<String>,
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub(crate) groups: serde_json::Map<String, Value>,
}

fn channel_config_value(config: &ConfigManager) -> Result<Value, crate::ApiError> {
    let value = config
        .get_config()
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    Ok(value.get("channels").cloned().unwrap_or_else(|| json!({})))
}

fn parse_channel<T: serde::de::DeserializeOwned + Default>(
    channels: &Value,
    key: &str,
) -> Result<T, crate::ApiError> {
    let value = channels.get(key).cloned().unwrap_or_else(|| json!({}));
    serde_json::from_value(value).map_err(|error| crate::ApiError::internal(error.to_string()))
}

fn save_channel(
    config: &ConfigManager,
    key: &str,
    channel: &impl Serialize,
) -> Result<Value, crate::ApiError> {
    let mut channels = channel_config_value(config)?;
    let object = channels
        .as_object_mut()
        .ok_or_else(|| crate::ApiError::internal("channels config is not an object".to_string()))?;
    object.insert(
        key.to_string(),
        serde_json::to_value(channel)
            .map_err(|error| crate::ApiError::internal(error.to_string()))?,
    );
    config
        .update_config(&json!({ "channels": channels }))
        .map_err(|error| crate::ApiError::internal(error.to_string()))
}

fn validate_channel_default_agent(
    state: &crate::AppState,
    agent_id: &str,
) -> Result<(), crate::ApiError> {
    let agent_id = agent_id.trim();
    if agent_id.is_empty() {
        return Ok(());
    }
    let Some(agents) = state.agents.clone() else {
        return Err(crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "agent manager unavailable".into(),
        ));
    };
    let agent = agents.get(agent_id).map_err(|_| {
        crate::ApiError::new(StatusCode::BAD_REQUEST, "defaultAgentId not found".into())
    })?;
    if agent.mode == "subagent" {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "defaultAgentId must be a primary agent".into(),
        ));
    }
    Ok(())
}

pub(crate) fn current_weixin_channel(config: &ConfigManager) -> Result<WeixinChannel, String> {
    let value = config.get_config().map_err(|error| error.to_string())?;
    let channels = value.get("channels").cloned().unwrap_or_else(|| json!({}));
    let wx = channels.get("weixin").cloned().unwrap_or_else(|| json!({}));
    serde_json::from_value(wx).map_err(|error| error.to_string())
}

pub(crate) fn current_feishu_channel(config: &ConfigManager) -> Result<FeishuChannel, String> {
    let value = config.get_config().map_err(|error| error.to_string())?;
    let channels = value.get("channels").cloned().unwrap_or_else(|| json!({}));
    let fs = channels.get("feishu").cloned().unwrap_or_else(|| json!({}));
    serde_json::from_value(fs).map_err(|error| error.to_string())
}

pub(crate) fn current_qq_channel(config: &ConfigManager) -> Result<QQChannel, String> {
    let value = config.get_config().map_err(|error| error.to_string())?;
    let channels = value.get("channels").cloned().unwrap_or_else(|| json!({}));
    let qc = channels.get("qq").cloned().unwrap_or_else(|| json!({}));
    serde_json::from_value(qc).map_err(|error| error.to_string())
}

pub(crate) fn current_wecom_channel(config: &ConfigManager) -> Result<WecomChannel, String> {
    let value = config.get_config().map_err(|error| error.to_string())?;
    let channels = value.get("channels").cloned().unwrap_or_else(|| json!({}));
    let wc = channels.get("wecom").cloned().unwrap_or_else(|| json!({}));
    serde_json::from_value(wc).map_err(|error| error.to_string())
}

fn require_config(state: &crate::AppState) -> Result<ConfigManager, crate::ApiError> {
    state.config.clone().ok_or_else(|| {
        crate::ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "config unavailable".into())
    })
}

fn weixin_unavailable() -> crate::ApiError {
    crate::ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "weixin bridge unavailable".into(),
    )
}

fn feishu_status_payload(fs: &FeishuChannel, running: bool) -> Value {
    let domain = {
        let value = fs.domain.trim().to_lowercase();
        if value.is_empty() {
            "feishu".into()
        } else {
            value
        }
    };
    json!({
        "enabled": fs.enabled,
        "running": running,
        "domain": domain,
        "defaultAgentId": fs.default_agent_id,
        "defaultModelId": fs.default_model_id,
        "autoApprove": fs.auto_approve,
        "appId": fs.app_id,
        "projectId": fs.project_id,
        "hasAppSecret": !fs.app_secret.is_empty(),
        "richProgress": fs.rich_progress.unwrap_or(true),
        "allowedUsers": fs.allowed_users,
    })
}

fn wecom_status_payload(wc: &WecomChannel, running: bool) -> Value {
    json!({
        "enabled": wc.enabled,
        "running": running,
        "defaultAgentId": wc.default_agent_id,
        "defaultModelId": wc.default_model_id,
        "autoApprove": wc.auto_approve,
        "botId": wc.bot_id,
        "projectId": wc.project_id,
        "wsUrl": wc.ws_url,
        "hasSecret": !wc.secret.is_empty(),
        "allowedUsers": wc.allowed_users,
    })
}

fn qq_status_payload(qc: &QQChannel, running: bool) -> Value {
    let deny_tools = if qc.group.deny_tools.is_empty() {
        Value::Null
    } else {
        json!(qc.group.deny_tools)
    };
    json!({
        "enabled": qc.enabled,
        "running": running,
        "defaultAgentId": qc.default_agent_id,
        "defaultModelId": qc.default_model_id,
        "autoApprove": qc.auto_approve,
        "appId": qc.app_id,
        "projectId": qc.project_id,
        "hasClientSecret": !qc.client_secret.is_empty(),
        "groupDenyTools": deny_tools,
        "requireMention": qc.group.require_mention.unwrap_or(true),
        "nativeC2cStream": qc.native_c2c_stream.unwrap_or(true),
        "allowedUsers": qc.allowed_users,
    })
}

pub(crate) async fn feishu_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let config = require_config(&state)?;
    let channels = channel_config_value(&config)?;
    let fs: FeishuChannel = parse_channel(&channels, "feishu")?;
    let running = state
        .channel_runtime
        .as_ref()
        .map(|runtime| runtime.feishu_running())
        .unwrap_or(false);
    let mut payload = feishu_status_payload(&fs, running);
    if let Some(runtime) = state.channel_runtime.as_ref() {
        payload["lastDisconnect"] = json!(runtime.feishu_last_disconnect());
    }
    Ok(Json(payload))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct FeishuConfigureRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    enabled: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_model_id: String,
    auto_approve: Option<bool>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    domain: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    app_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    app_secret: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    project_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    allowed_users: Option<Vec<String>>,
    rich_progress: Option<bool>,
}

pub(crate) async fn feishu_configure(
    State(state): State<crate::AppState>,
    Json(request): Json<FeishuConfigureRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    if state.config.is_none() {
        return Err(crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "channel manager unavailable".into(),
        ));
    }
    let config = require_config(&state)?;
    let channels = channel_config_value(&config)?;
    let mut fs: FeishuChannel = parse_channel(&channels, "feishu")?;
    fs.enabled = request.enabled;
    if !request.default_agent_id.is_empty() {
        fs.default_agent_id = request.default_agent_id;
    }
    if !request.default_model_id.is_empty() {
        fs.default_model_id = request.default_model_id;
    }
    if let Some(auto_approve) = request.auto_approve {
        fs.auto_approve = auto_approve;
    } else if request.enabled {
        fs.auto_approve = false;
    }
    if !request.domain.is_empty() {
        fs.domain = request.domain;
    }
    if !request.app_id.is_empty() {
        fs.app_id = request.app_id;
    }
    if !request.app_secret.is_empty() {
        fs.app_secret = request.app_secret;
    }
    if !request.project_id.is_empty() {
        fs.project_id = request.project_id;
    }
    if request.rich_progress.is_some() {
        fs.rich_progress = request.rich_progress;
    }
    if let Some(users) = request.allowed_users {
        fs.allowed_users = users;
    }
    validate_channel_default_agent(&state, &fs.default_agent_id)?;
    if request.enabled {
        if fs.default_agent_id.is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultAgentId required when enabling feishu".into(),
            ));
        }
        if fs.default_model_id.is_empty() || !fs.default_model_id.contains('/') {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultModelId required when enabling feishu (provider/model)".into(),
            ));
        }
        if fs.project_id.trim().is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "projectId required when enabling feishu".into(),
            ));
        }
        if fs.app_id.is_empty() || fs.app_secret.is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "appId and appSecret required when enabling feishu".into(),
            ));
        }
    }
    save_channel(&config, "feishu", &fs)?;
    if let Some(runtime) = state.channel_runtime.as_ref() {
        runtime.sync_feishu(&state).await?;
    }
    let running = state
        .channel_runtime
        .as_ref()
        .map(|runtime| runtime.feishu_running())
        .unwrap_or(false);
    Ok(Json(feishu_status_payload(&fs, running)))
}

pub(crate) async fn wecom_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let config = require_config(&state)?;
    let channels = channel_config_value(&config)?;
    let wc: WecomChannel = parse_channel(&channels, "wecom")?;
    let running = state
        .channel_runtime
        .as_ref()
        .map(|runtime| runtime.wecom_running())
        .unwrap_or(false);
    let mut payload = wecom_status_payload(&wc, running);
    if let Some(runtime) = state.channel_runtime.as_ref() {
        payload["lastDisconnect"] = json!(runtime.wecom_last_disconnect());
    }
    Ok(Json(payload))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WecomConfigureRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    enabled: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_model_id: String,
    auto_approve: Option<bool>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    bot_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    secret: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    allowed_users: Option<Vec<String>>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    ws_url: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    project_id: String,
}

pub(crate) async fn wecom_configure(
    State(state): State<crate::AppState>,
    Json(request): Json<WecomConfigureRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let config = require_config(&state)?;
    let channels = channel_config_value(&config)?;
    let mut wc: WecomChannel = parse_channel(&channels, "wecom")?;
    wc.enabled = request.enabled;
    if !request.default_agent_id.is_empty() {
        wc.default_agent_id = request.default_agent_id;
    }
    if !request.default_model_id.is_empty() {
        wc.default_model_id = request.default_model_id;
    }
    if let Some(auto_approve) = request.auto_approve {
        wc.auto_approve = auto_approve;
    } else if request.enabled {
        wc.auto_approve = true;
    }
    if !request.bot_id.is_empty() {
        wc.bot_id = request.bot_id;
    }
    if !request.secret.is_empty() {
        wc.secret = request.secret;
    }
    if !request.ws_url.is_empty() {
        wc.ws_url = request.ws_url;
    }
    if !request.project_id.is_empty() {
        wc.project_id = request.project_id;
    }
    if let Some(users) = request.allowed_users {
        wc.allowed_users = users;
    }
    validate_channel_default_agent(&state, &wc.default_agent_id)?;
    if request.enabled {
        if wc.default_agent_id.is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultAgentId required when enabling wecom".into(),
            ));
        }
        if wc.default_model_id.is_empty() || !wc.default_model_id.contains('/') {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultModelId required when enabling wecom (provider/model)".into(),
            ));
        }
        if wc.project_id.trim().is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "projectId required when enabling wecom".into(),
            ));
        }
        if wc.bot_id.is_empty() || wc.secret.is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "botId and secret required when enabling wecom".into(),
            ));
        }
    }
    save_channel(&config, "wecom", &wc)?;
    if let Some(runtime) = state.channel_runtime.as_ref() {
        runtime.sync_wecom(&state).await?;
    }
    let running = state
        .channel_runtime
        .as_ref()
        .map(|runtime| runtime.wecom_running())
        .unwrap_or(false);
    Ok(Json(wecom_status_payload(&wc, running)))
}

pub(crate) async fn qq_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let config = require_config(&state)?;
    let channels = channel_config_value(&config)?;
    let qc: QQChannel = parse_channel(&channels, "qq")?;
    let running = state
        .channel_runtime
        .as_ref()
        .map(|runtime| runtime.qq_running())
        .unwrap_or(false);
    let mut payload = qq_status_payload(&qc, running);
    if let Some(runtime) = state.channel_runtime.as_ref() {
        payload["lastDisconnect"] = json!(runtime.qq_last_disconnect());
    }
    Ok(Json(payload))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct QQConfigureRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    enabled: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_model_id: String,
    auto_approve: Option<bool>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    app_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    client_secret: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    project_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    allowed_users: Option<Vec<String>>,
    group_deny_tools: Option<Vec<String>>,
    require_mention: Option<bool>,
    native_c2c_stream: Option<bool>,
}

pub(crate) async fn qq_configure(
    State(state): State<crate::AppState>,
    Json(request): Json<QQConfigureRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let config = require_config(&state)?;
    let channels = channel_config_value(&config)?;
    let mut qc: QQChannel = parse_channel(&channels, "qq")?;
    qc.enabled = request.enabled;
    if !request.default_agent_id.is_empty() {
        qc.default_agent_id = request.default_agent_id;
    }
    if !request.default_model_id.is_empty() {
        qc.default_model_id = request.default_model_id;
    }
    if let Some(auto_approve) = request.auto_approve {
        qc.auto_approve = auto_approve;
    } else if request.enabled {
        qc.auto_approve = false;
    }
    if !request.app_id.is_empty() {
        qc.app_id = request.app_id;
    }
    if !request.client_secret.is_empty() {
        qc.client_secret = request.client_secret;
    }
    if !request.project_id.is_empty() {
        qc.project_id = request.project_id;
    }
    if let Some(tools) = request.group_deny_tools {
        qc.group.deny_tools = tools;
    }
    if request.require_mention.is_some() {
        qc.group.require_mention = request.require_mention;
    }
    if request.native_c2c_stream.is_some() {
        qc.native_c2c_stream = request.native_c2c_stream;
    }
    if let Some(users) = request.allowed_users {
        qc.allowed_users = users;
    }
    validate_channel_default_agent(&state, &qc.default_agent_id)?;
    if request.enabled {
        if qc.default_agent_id.is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultAgentId required when enabling qq".into(),
            ));
        }
        if qc.default_model_id.is_empty() || !qc.default_model_id.contains('/') {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultModelId required when enabling qq (provider/model)".into(),
            ));
        }
        if qc.project_id.trim().is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "projectId required when enabling qq".into(),
            ));
        }
        if qc.app_id.is_empty() || qc.client_secret.is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "appId and clientSecret required when enabling qq".into(),
            ));
        }
    }
    save_channel(&config, "qq", &qc)?;
    if let Some(runtime) = state.channel_runtime.as_ref() {
        runtime.sync_qq(&state).await?;
    }
    let running = state
        .channel_runtime
        .as_ref()
        .map(|runtime| runtime.qq_running())
        .unwrap_or(false);
    Ok(Json(qq_status_payload(&qc, running)))
}

fn require_weixin_runtime(
    state: &crate::AppState,
) -> Result<std::sync::Arc<crate::channels_runtime::ChannelRuntime>, crate::ApiError> {
    state.channel_runtime.clone().ok_or_else(weixin_unavailable)
}

pub(crate) async fn weixin_status(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let runtime = require_weixin_runtime(&state)?;
    Ok(Json(runtime.weixin_status(&state).await?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WeixinConfigureRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    enabled: bool,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_model_id: String,
    auto_approve: Option<bool>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    allowed_users: Option<Vec<String>>,
}

pub(crate) async fn weixin_configure(
    State(state): State<crate::AppState>,
    Json(request): Json<WeixinConfigureRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let runtime = require_weixin_runtime(&state)?;
    let config = require_config(&state)?;
    let channels = channel_config_value(&config)?;
    let mut wx: WeixinChannel = parse_channel(&channels, "weixin")?;
    wx.enabled = request.enabled;
    wx.default_project_id.clear();
    if !request.default_agent_id.is_empty() {
        wx.default_agent_id = request.default_agent_id;
    }
    if !request.default_model_id.is_empty() {
        wx.default_model_id = request.default_model_id;
    }
    if let Some(auto_approve) = request.auto_approve {
        wx.auto_approve = auto_approve;
    } else if request.enabled {
        wx.auto_approve = false;
    }
    if let Some(users) = request.allowed_users {
        wx.allowed_users = users;
    }
    validate_channel_default_agent(&state, &wx.default_agent_id)?;
    if request.enabled {
        if wx.default_agent_id.is_empty() {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultAgentId required when enabling weixin".into(),
            ));
        }
        if wx.default_model_id.is_empty() || !wx.default_model_id.contains('/') {
            return Err(crate::ApiError::new(
                StatusCode::BAD_REQUEST,
                "defaultModelId required when enabling weixin (provider/model)".into(),
            ));
        }
    }
    save_channel(&config, "weixin", &wx)?;
    runtime.sync_weixin(&state).await?;
    Ok(Json(runtime.weixin_status(&state).await?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WeixinLoginStartRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    project_id: String,
}

pub(crate) async fn weixin_login_start(
    State(state): State<crate::AppState>,
    crate::json::LenientJson(request): crate::json::LenientJson<WeixinLoginStartRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let project_id = request
        .map(|request| request.project_id)
        .unwrap_or_default();
    let runtime = require_weixin_runtime(&state)?;
    runtime
        .weixin_start_login(&state, &project_id)
        .await
        .map(Json)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WeixinLoginWaitRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    session_key: String,
    #[allow(dead_code)]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    verify_code: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    timeout_ms: i64,
}

pub(crate) async fn weixin_login_wait(
    State(state): State<crate::AppState>,
    Json(request): Json<WeixinLoginWaitRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let runtime = require_weixin_runtime(&state)?;
    if request.session_key.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "sessionKey required".into(),
        ));
    }
    runtime
        .weixin_wait_login(
            &state,
            &request.session_key,
            &request.verify_code,
            request.timeout_ms,
        )
        .await
        .map(Json)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WeixinLogoutRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    account_id: String,
}

pub(crate) async fn weixin_logout(
    State(state): State<crate::AppState>,
    crate::json::LenientJson(request): crate::json::LenientJson<WeixinLogoutRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let account_id = request
        .map(|request| request.account_id)
        .unwrap_or_default();
    let runtime = require_weixin_runtime(&state)?;
    runtime.weixin_logout(&state, &account_id).await?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WeixinAccountUpdateRequest {
    project_id: Option<String>,
}

pub(crate) async fn weixin_update_account(
    State(state): State<crate::AppState>,
    axum::extract::Path(account_id): axum::extract::Path<String>,
    Json(request): Json<WeixinAccountUpdateRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let runtime = require_weixin_runtime(&state)?;
    if account_id.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "account id required".into(),
        ));
    }
    let Some(project_id) = request.project_id else {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "projectId required (use empty string to unbind)".into(),
        ));
    };
    runtime
        .weixin_update_account(&state, &account_id, &project_id)
        .await
        .map(Json)
}

pub(crate) async fn channel_test(
    State(state): State<crate::AppState>,
    axum::extract::Path(channel): axum::extract::Path<String>,
) -> Result<Json<Value>, crate::ApiError> {
    Ok(Json(
        crate::channels_runtime::test_channel_connection(&state, &channel).await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ChannelPairCodeRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    project_id: String,
}

pub(crate) async fn channel_pair_code(
    State(state): State<crate::AppState>,
    Json(request): Json<ChannelPairCodeRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let project_id = request.project_id.trim();
    if project_id.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::BAD_REQUEST,
            "projectId required".into(),
        ));
    }
    let products = state.products.clone().ok_or_else(|| {
        crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "channel manager unavailable".to_string(),
        )
    })?;
    let project = products
        .store()
        .project(project_id)
        .map_err(|_| crate::ApiError::new(StatusCode::BAD_REQUEST, "项目不存在".to_string()))?;
    let code = crate::channels_runtime::create_channel_pair_code(&project.id);
    Ok(Json(json!({
        "code": code,
        "expiresIn": 300,
        "projectId": project.id,
        "projectName": project.name,
    })))
}

pub(crate) async fn weixin_bindings(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let runtime = require_weixin_runtime(&state)?;
    runtime.weixin_bindings(&state).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use std::sync::Arc;
    use tower::ServiceExt;

    fn test_app(temp: &tempfile::TempDir) -> axum::Router {
        let data = temp.path().join("data");
        let catalog = Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                data.join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = Arc::new(crate::model_settings::ModelSettingsManager::new(
            Arc::new(
                crate::model_settings::FileModelSettingsStore::new(data.join("settings")).unwrap(),
            ),
            catalog.clone(),
        ));
        let config =
            crate::product_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let agents = crate::agents::AgentManager::new(data.clone());
        crate::AppState::local(catalog, settings)
            .with_config_manager(config)
            .with_agent_manager(agents)
            .router()
    }

    async fn call(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        let body = if let Some(body) = body {
            builder = builder.header("content-type", "application/json");
            Body::from(body.to_string())
        } else {
            Body::empty()
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    struct FixedProviderFactory {
        provider: std::sync::Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl danmo_agent::RunProviderFactory for FixedProviderFactory {
        async fn provider_for(
            &self,
            _run: &agent_core::SubmitRun,
            _snapshot: Option<&serde_json::Value>,
        ) -> Result<danmo_agent::ProviderPreparation, danmo_agent::AgentError> {
            Ok(danmo_agent::ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn wecom_bridge_connects_replies_and_reports_running_status() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = listener.local_addr().unwrap();
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut sink, mut stream) = ws.split();
            let Some(Ok(subscribe)) =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
                    .await
                    .ok()
                    .flatten()
            else {
                return;
            };
            let subscribe_text = subscribe.to_text().unwrap_or_default().to_string();
            let _ = events_tx.send(subscribe_text.clone());
            let subscribe_req_id = serde_json::from_str::<Value>(&subscribe_text)
                .ok()
                .and_then(|value| {
                    value
                        .pointer("/headers/req_id")
                        .and_then(Value::as_str)
                        .map(String::from)
                })
                .unwrap_or_default();
            let _ = sink
                .send(Message::Text(
                    json!({"headers":{"req_id":subscribe_req_id},"errcode":0,"errmsg":"ok"})
                        .to_string()
                        .into(),
                ))
                .await;
            let callback = json!({
                "cmd":"aibot_msg_callback",
                "headers":{"req_id":"req-1"},
                "body":{
                    "msgid":"m1","aibotid":"bot-1","chatid":"chat-1","chattype":"single",
                    "from":{"userid":"u1"},"msgtype":"text","text":{"content":"@bot hello"}
                }
            });
            let _ = sink.send(Message::Text(callback.to_string().into())).await;
            while let Ok(Some(Ok(Message::Text(text)))) =
                tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await
            {
                let value: serde_json::Value =
                    serde_json::from_str(text.as_ref()).unwrap_or(Value::Null);
                let _ = events_tx.send(text.to_string());
                if value
                    .pointer("/body/stream/finish")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    break;
                }
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                data.join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = Arc::new(crate::model_settings::ModelSettingsManager::new(
            Arc::new(
                crate::model_settings::FileModelSettingsStore::new(data.join("settings")).unwrap(),
            ),
            catalog.clone(),
        ));
        let config =
            crate::product_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let projects = crate::project::ProjectManager::new(store.clone(), data.clone());
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "WeCom".into(),
                directory: String::new(),
                ..Default::default()
            })
            .unwrap();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![agent_runtime::trace::TraceChatProvider::text(
                "hello from agent",
            )],
        ));
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(FixedProviderFactory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let products = crate::product::ProductManager::new(store.clone(), agent)
            .with_projects(projects.clone());
        let agents = crate::agents::AgentManager::new(data.clone());
        agents
            .upsert(crate::agents::ProductAgent {
                id: "agent-1".into(),
                name: "Agent".into(),
                mode: "primary".into(),
                ..Default::default()
            })
            .unwrap();
        let runtime = Arc::new(crate::channels_runtime::ChannelRuntime::new());
        let app = crate::AppState::local(catalog, settings)
            .with_config_manager(config)
            .with_product_manager(products)
            .with_project_manager(projects)
            .with_agent_manager(agents)
            .with_channel_runtime(runtime.clone())
            .router();
        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/wecom",
            Some(json!({
                "enabled": true,
                "defaultAgentId": "agent-1",
                "defaultModelId": "mock/model",
                "autoApprove": true,
                "botId": "bot-1",
                "secret": "secret",
                "wsUrl": format!("ws://{ws_addr}"),
                "projectId": project.id,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for _ in 0..80 {
            let (_, status_body) = call(&app, "GET", "/api/v1/channels/wecom/status", None).await;
            if status_body["running"] == true {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let (_, status_body) = call(&app, "GET", "/api/v1/channels/wecom/status", None).await;
        assert_eq!(status_body["running"], true, "{status_body}");

        let mut messages = vec![];
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, events_rx.recv()).await {
                Ok(Some(message)) => {
                    let value: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
                    let finished = value
                        .pointer("/body/stream/finish")
                        .and_then(Value::as_bool)
                        == Some(true);
                    messages.push(value);
                    if finished {
                        break;
                    }
                }
                _ => break,
            }
        }
        assert!(
            messages.iter().any(
                |value| value["cmd"] == "aibot_subscribe" && value["body"]["bot_id"] == "bot-1"
            ),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|value| value["body"]["stream"]["content"] == "正在处理…"),
            "{messages:?}"
        );
        let final_reply = messages
            .iter()
            .find(|value| value.pointer("/body/stream/finish") == Some(&json!(true)))
            .expect("final stream reply");
        assert_eq!(
            final_reply["body"]["stream"]["content"],
            "**已完成**\n\nhello from agent"
        );
        let binding = store
            .channel_binding("wecom", "bot-1", "u1")
            .unwrap()
            .expect("wecom channel binding");
        assert!(!binding.session_id.is_empty());
        assert_eq!(binding.meta.get("project_id"), Some(&project.id));
        let session = store.session(&binding.session_id).unwrap();
        assert_eq!(session.project_id, project.id);
        assert_eq!(session.title, "hello");
        runtime.stop_all();
    }

    #[tokio::test]
    async fn qq_gateway_streams_c2c_reply_and_reports_running_status() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        let _env = crate::channels_runtime::QQ_ENV_LOCK.lock().await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = listener.local_addr().unwrap();
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut sink, mut stream) = ws.split();
            let _ = sink
                .send(Message::Text(
                    json!({"op":10,"d":{"heartbeat_interval":30000}})
                        .to_string()
                        .into(),
                ))
                .await;
            while let Some(Ok(Message::Text(text))) = stream.next().await {
                let value: Value = serde_json::from_str(text.as_ref()).unwrap_or(Value::Null);
                let _ = events_tx.send(value.to_string());
                if value.get("op").and_then(Value::as_i64) == Some(2) {
                    let _ = sink
                        .send(Message::Text(
                            json!({"op":0,"s":1,"t":"READY","d":{"session_id":"qq-session"}})
                                .to_string()
                                .into(),
                        ))
                        .await;
                    let _ = sink
                        .send(Message::Text(
                            json!({"op":0,"s":2,"t":"C2C_MESSAGE_CREATE","d":{
                                "id":"m1","content":"hello","author":{"user_openid":"u1"}
                            }})
                            .to_string()
                            .into(),
                        ))
                        .await;
                } else if value.get("op").and_then(Value::as_i64) == Some(1) {
                    let _ = sink
                        .send(Message::Text(json!({"op":11}).to_string().into()))
                        .await;
                }
            }
        });
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/token"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token":"tok","expires_in":7200})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/gateway"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(json!({"url": format!("ws://{ws_addr}")})),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v2/users/u1/stream_messages"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(json!({"id":"stream-1"})),
            )
            .mount(&api)
            .await;

        let old_token = std::env::var("WORK_QQ_TOKEN_URL").ok();
        let old_api = std::env::var("WORK_QQ_API_BASE").ok();
        std::env::set_var("WORK_QQ_TOKEN_URL", format!("{}/token", api.uri()));
        std::env::set_var("WORK_QQ_API_BASE", api.uri());

        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                data.join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = Arc::new(crate::model_settings::ModelSettingsManager::new(
            Arc::new(
                crate::model_settings::FileModelSettingsStore::new(data.join("settings")).unwrap(),
            ),
            catalog.clone(),
        ));
        let config =
            crate::product_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let projects = crate::project::ProjectManager::new(store.clone(), data.clone());
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "QQ".into(),
                directory: String::new(),
                ..Default::default()
            })
            .unwrap();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![agent_runtime::trace::TraceChatProvider::text(
                "hello from agent",
            )],
        ));
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(FixedProviderFactory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let products = crate::product::ProductManager::new(store.clone(), agent)
            .with_projects(projects.clone());
        let agents = crate::agents::AgentManager::new(data.clone());
        agents
            .upsert(crate::agents::ProductAgent {
                id: "agent-1".into(),
                name: "Agent".into(),
                mode: "primary".into(),
                ..Default::default()
            })
            .unwrap();
        let runtime = Arc::new(crate::channels_runtime::ChannelRuntime::new());
        let app = crate::AppState::local(catalog, settings)
            .with_config_manager(config)
            .with_product_manager(products)
            .with_project_manager(projects)
            .with_agent_manager(agents)
            .with_channel_runtime(runtime.clone())
            .router();
        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/qq",
            Some(json!({
                "enabled": true,
                "defaultAgentId": "agent-1",
                "defaultModelId": "mock/model",
                "appId": "app-1",
                "clientSecret": "secret",
                "projectId": project.id,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for _ in 0..80 {
            let (_, status_body) = call(&app, "GET", "/api/v1/channels/qq/status", None).await;
            if status_body["running"] == true {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let (_, status_body) = call(&app, "GET", "/api/v1/channels/qq/status", None).await;
        assert_eq!(status_body["running"], true, "{status_body}");

        // Wait for identify frame and the final stream request.
        let mut identify = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline && identify.is_none() {
            if let Ok(Some(text)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), events_rx.recv()).await
            {
                let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                if value.get("op").and_then(Value::as_i64) == Some(2) {
                    identify = Some(value);
                }
            }
            let requests = api.received_requests().await.unwrap_or_default();
            let stream_calls = requests
                .iter()
                .filter(|request| request.url.path() == "/v2/users/u1/stream_messages")
                .count();
            if stream_calls >= 2 {
                break;
            }
        }
        assert!(
            identify
                .as_ref()
                .is_some_and(|value| value["d"]["token"] == "QQBot tok"),
            "{identify:?}"
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut stream_bodies = vec![];
        loop {
            let requests = api.received_requests().await.unwrap_or_default();
            stream_bodies = requests
                .iter()
                .filter(|request| request.url.path() == "/v2/users/u1/stream_messages")
                .map(|request| {
                    serde_json::from_slice::<Value>(&request.body).unwrap_or(Value::Null)
                })
                .collect::<Vec<_>>();
            let finished = stream_bodies.iter().any(|body| body["input_state"] == 10);
            if finished || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(stream_bodies.len() >= 2, "{stream_bodies:?}");
        assert_eq!(stream_bodies[0]["content_raw"], "正在处理…");
        assert_eq!(stream_bodies[0]["input_state"], 1);
        let final_body = stream_bodies
            .iter()
            .find(|body| body["input_state"] == 10)
            .expect("final stream update");
        // replace-mode finish extends the sent prefix instead of prepending.
        assert_eq!(
            final_body["content_raw"],
            "正在处理…\n\nhello from agent\n\n**已完成**"
        );
        assert_eq!(final_body["stream_msg_id"], "stream-1");

        let mut binding = None;
        for _ in 0..80 {
            if let Ok(Some(value)) = store.channel_binding("qq", "app-1", "u1") {
                binding = Some(value);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let binding = binding.expect("qq channel binding");
        assert_eq!(binding.meta.get("project_id"), Some(&project.id));
        let session = store.session(&binding.session_id).unwrap();
        assert_eq!(session.title, "hello");
        runtime.stop_all();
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
    async fn feishu_websocket_acks_event_and_patches_reply() {
        let _env = crate::channels_runtime::FEISHU_ENV_LOCK.lock().await;
        use crate::channels_runtime::{
            decode_feishu_frame, encode_feishu_frame, FeishuFrame, FeishuHeader,
        };
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = listener.local_addr().unwrap();
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let ws = match tokio_tungstenite::accept_async(stream).await {
                Ok(ws) => ws,
                Err(_) => {
                    return;
                }
            };
            let (mut sink, mut stream) = ws.split();
            let event = json!({
                "schema":"2.0",
                "header":{"event_id":"ev1","event_type":"im.message.receive_v1"},
                "event":{
                    "sender":{"sender_id":{"open_id":"ou_1"}},
                    "message":{
                        "message_id":"om_1","chat_id":"oc_1","chat_type":"p2p",
                        "message_type":"text","content":"{\"text\":\"hello\"}"
                    }
                }
            });
            let frame = FeishuFrame {
                seq_id: 1,
                log_id: 2,
                service: 7,
                method: 1,
                headers: vec![
                    FeishuHeader {
                        key: "type".into(),
                        value: "event".into(),
                    },
                    FeishuHeader {
                        key: "message_id".into(),
                        value: "om_1".into(),
                    },
                    FeishuHeader {
                        key: "sum".into(),
                        value: "1".into(),
                    },
                    FeishuHeader {
                        key: "seq".into(),
                        value: "0".into(),
                    },
                    FeishuHeader {
                        key: "trace_id".into(),
                        value: "tr-1".into(),
                    },
                ],
                payload: Some(serde_json::to_vec(&event).unwrap()),
                ..Default::default()
            };
            let _ = sink
                .send(Message::Binary(encode_feishu_frame(&frame).into()))
                .await;
            while let Some(Ok(Message::Binary(bytes))) = stream.next().await {
                if let Some(ack) = decode_feishu_frame(&bytes) {
                    let payload: Value = ack
                        .payload
                        .as_deref()
                        .and_then(|bytes| serde_json::from_slice(bytes).ok())
                        .unwrap_or(Value::Null);
                    let _ = events_tx.send(payload);
                    break;
                }
            }
        });
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/callback/ws/endpoint"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,"msg":"ok",
                "data":{"URL": format!("ws://{ws_addr}/?device_id=d1&service_id=7")}
            })))
            .mount(&api)
            .await;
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
            .and(wiremock::matchers::path("/open-apis/im/v1/messages/om_out"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({"code":0})))
            .mount(&api)
            .await;

        let old_origin = std::env::var("WORK_FEISHU_API_ORIGIN").ok();
        std::env::set_var("WORK_FEISHU_API_ORIGIN", api.uri());

        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                data.join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = Arc::new(crate::model_settings::ModelSettingsManager::new(
            Arc::new(
                crate::model_settings::FileModelSettingsStore::new(data.join("settings")).unwrap(),
            ),
            catalog.clone(),
        ));
        let config =
            crate::product_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let projects = crate::project::ProjectManager::new(store.clone(), data.clone());
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Feishu".into(),
                directory: String::new(),
                ..Default::default()
            })
            .unwrap();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![agent_runtime::trace::TraceChatProvider::text(
                "hello from agent",
            )],
        ));
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(FixedProviderFactory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let products = crate::product::ProductManager::new(store.clone(), agent)
            .with_projects(projects.clone());
        let agents = crate::agents::AgentManager::new(data.clone());
        agents
            .upsert(crate::agents::ProductAgent {
                id: "agent-1".into(),
                name: "Agent".into(),
                mode: "primary".into(),
                ..Default::default()
            })
            .unwrap();
        let runtime = Arc::new(crate::channels_runtime::ChannelRuntime::new());
        let app = crate::AppState::local(catalog, settings)
            .with_config_manager(config)
            .with_product_manager(products)
            .with_project_manager(projects)
            .with_agent_manager(agents)
            .with_channel_runtime(runtime.clone())
            .router();
        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/feishu",
            Some(json!({
                "enabled": true,
                "defaultAgentId": "agent-1",
                "defaultModelId": "mock/model",
                "appId": "app-1",
                "appSecret": "secret",
                "projectId": project.id,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let ack = tokio::time::timeout(std::time::Duration::from_secs(10), events_rx.recv())
            .await
            .unwrap()
            .expect("feishu ack frame");
        assert_eq!(ack["code"], 200);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut sent_placeholder = None;
        let mut patched_final = None;
        while tokio::time::Instant::now() < deadline
            && (sent_placeholder.is_none() || patched_final.is_none())
        {
            let requests = api.received_requests().await.unwrap_or_default();
            for request in requests {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                if request.method.as_str() == "POST"
                    && request.url.path() == "/open-apis/im/v1/messages"
                {
                    sent_placeholder = Some(body);
                } else if request.method.as_str() == "PATCH"
                    && request.url.path() == "/open-apis/im/v1/messages/om_out"
                {
                    let done = body["content"]
                        .as_str()
                        .and_then(|content| serde_json::from_str::<Value>(content).ok())
                        .is_some_and(|card| {
                            card.pointer("/header/title/content")
                                .and_then(Value::as_str)
                                == Some("已完成")
                        });
                    patched_final = Some(body);
                    if done {
                        break;
                    }
                }
            }
            if sent_placeholder.is_some()
                && patched_final.as_ref().is_some_and(|body| {
                    body["content"]
                        .as_str()
                        .and_then(|content| serde_json::from_str::<Value>(content).ok())
                        .is_some_and(|card| {
                            card.pointer("/header/title/content")
                                .and_then(Value::as_str)
                                == Some("已完成")
                        })
                })
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let placeholder = sent_placeholder.expect("feishu placeholder send");
        assert_eq!(placeholder["receive_id"], "oc_1");
        assert_eq!(placeholder["msg_type"], "interactive");
        let placeholder_content: Value =
            serde_json::from_str(placeholder["content"].as_str().unwrap()).unwrap();
        assert_eq!(placeholder_content["schema"], "2.0");
        assert_eq!(placeholder_content["header"]["title"]["content"], "执行中…");
        assert!(placeholder_content["body"]["elements"][0]["content"]
            .as_str()
            .unwrap()
            .contains("正在处理…"));
        let final_body = patched_final.expect("feishu final patch");
        assert!(final_body.get("msg_type").is_none());
        let final_content: Value =
            serde_json::from_str(final_body["content"].as_str().unwrap()).unwrap();
        assert_eq!(final_content["header"]["title"]["content"], "已完成");
        assert!(final_content["body"]["elements"][0]["content"]
            .as_str()
            .unwrap()
            .contains("hello from agent"));

        let mut binding = None;
        for _ in 0..80 {
            if let Ok(Some(value)) = store.channel_binding("feishu", "app-1", "ou_1") {
                binding = Some(value);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let binding = binding.expect("feishu channel binding");
        let session = store.session(&binding.session_id).unwrap();
        assert_eq!(session.title, "hello");
        let (_, status_body) = call(&app, "GET", "/api/v1/channels/feishu/status", None).await;
        assert_eq!(status_body["running"], true, "{status_body}");
        runtime.stop_all();
        match old_origin {
            Some(value) => std::env::set_var("WORK_FEISHU_API_ORIGIN", value),
            None => std::env::remove_var("WORK_FEISHU_API_ORIGIN"),
        }
    }

    #[tokio::test]
    async fn weixin_login_monitor_replies_and_account_management() {
        let api = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/get_bot_qrcode"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "qrcode":"qr-1","qrcode_img_content":"data:image/png;base64,AAAA"
            })))
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/ilink/bot/get_qrcode_status"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "status":"confirmed",
                "bot_token":"wx-token",
                "ilink_bot_id":"bot@im",
                "baseurl": api.uri(),
                "ilink_user_id":"wx-peer"
            })))
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/getupdates"))
            .and(wiremock::matchers::body_partial_json(
                json!({"get_updates_buf":""}),
            ))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_millis(100))
                    .set_body_json(json!({
                        "ret":0,
                        "get_updates_buf":"buf-1",
                        "msgs":[{
                            "message_id":"wx-msg-1",
                            "from_user_id":"wx-peer",
                            "message_type":1,
                            "context_token":"ctx-1",
                            "item_list":[{"type":1,"text_item":{"text":"hello"}}]
                        }]
                    })),
            )
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/ilink/bot/getupdates"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_millis(1000))
                    .set_body_json(json!({
                        "ret":0,
                        "get_updates_buf":"buf-1",
                        "msgs":[],
                        "longpolling_timeout_ms":1000
                    })),
            )
            .mount(&api)
            .await;
        for path in [
            "/ilink/bot/sendmessage",
            "/ilink/bot/msg/notifystart",
            "/ilink/bot/msg/notifystop",
        ] {
            wiremock::Mock::given(wiremock::matchers::method("POST"))
                .and(wiremock::matchers::path(path))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({})))
                .mount(&api)
                .await;
        }
        let old_base = std::env::var("WORK_WEIXIN_API_BASE").ok();
        std::env::set_var("WORK_WEIXIN_API_BASE", api.uri());

        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(
            crate::model_catalog::ModelCatalog::with_base_url(
                data.join("catalog"),
                None,
                "http://localhost:1",
            )
            .unwrap(),
        );
        let settings = Arc::new(crate::model_settings::ModelSettingsManager::new(
            Arc::new(
                crate::model_settings::FileModelSettingsStore::new(data.join("settings")).unwrap(),
            ),
            catalog.clone(),
        ));
        let config =
            crate::product_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let projects = crate::project::ProjectManager::new(store.clone(), data.clone());
        let project = projects
            .create(crate::project::CreateProjectRequest {
                name: "Weixin".into(),
                directory: String::new(),
                ..Default::default()
            })
            .unwrap();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![agent_runtime::trace::TraceChatProvider::text(
                "hello from agent",
            )],
        ));
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(FixedProviderFactory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let products = crate::product::ProductManager::new(store.clone(), agent)
            .with_projects(projects.clone());
        let agents = crate::agents::AgentManager::new(data.clone());
        agents
            .upsert(crate::agents::ProductAgent {
                id: "agent-1".into(),
                name: "Agent".into(),
                mode: "primary".into(),
                ..Default::default()
            })
            .unwrap();
        let runtime = Arc::new(crate::channels_runtime::ChannelRuntime::new());
        let app = crate::AppState::local(catalog, settings)
            .with_config_manager(config)
            .with_product_manager(products)
            .with_project_manager(projects)
            .with_agent_manager(agents)
            .with_channel_runtime(runtime.clone())
            .router();
        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/weixin",
            Some(json!({
                "enabled": true,
                "defaultAgentId": "agent-1",
                "defaultModelId": "mock/model",
                "autoApprove": false,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["running"], true, "{body}");

        let (status, start) = call(
            &app,
            "POST",
            "/api/v1/channels/weixin/login/start",
            Some(json!({"projectId": project.id})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{start}");
        let session_key = start["sessionKey"].as_str().unwrap().to_string();
        assert!(start["qrcodeUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,AAAA"));
        let (status, waited) = call(
            &app,
            "POST",
            "/api/v1/channels/weixin/login/wait",
            Some(json!({"sessionKey": session_key, "timeoutMs": 5000})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{waited}");
        assert_eq!(waited["connected"], true, "{waited}");
        assert_eq!(waited["accountId"], "bot_im");
        assert_eq!(waited["projectId"], project.id);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut sent = vec![];
        while tokio::time::Instant::now() < deadline {
            let requests = api.received_requests().await.unwrap_or_default();
            sent = requests
                .iter()
                .filter(|request| request.url.path() == "/ilink/bot/sendmessage")
                .map(|request| {
                    serde_json::from_slice::<Value>(&request.body).unwrap_or(Value::Null)
                })
                .collect();
            if sent.len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(sent.len() >= 2, "{sent:?}");
        assert_eq!(sent[0]["msg"]["to_user_id"], "wx-peer");
        assert_eq!(
            sent[0]["msg"]["item_list"][0]["text_item"]["text"],
            "正在处理…"
        );
        assert_eq!(sent[0]["msg"]["context_token"], "ctx-1");
        let final_send = sent
            .iter()
            .find(|body| {
                body["msg"]["item_list"][0]["text_item"]["text"] == "✅ 已完成\n\nhello from agent"
            })
            .expect("final weixin reply");
        assert_eq!(final_send["msg"]["to_user_id"], "wx-peer");
        assert_eq!(final_send["msg"]["context_token"], "ctx-1");

        let mut binding = None;
        for _ in 0..80 {
            if let Ok(Some(value)) = store.weixin_binding("bot_im", "wx-peer") {
                binding = Some(value);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let binding = binding.expect("weixin binding");
        assert_eq!(binding.context_token, "ctx-1");
        let session = store.session(&binding.session_id).unwrap();
        assert_eq!(session.title, "hello");

        let (_, status_body) = call(&app, "GET", "/api/v1/channels/weixin/status", None).await;
        assert_eq!(status_body["running"], true, "{status_body}");
        assert_eq!(status_body["bindingCount"], 1);
        assert_eq!(status_body["accounts"][0]["accountId"], "bot_im");
        assert!(status_body["accounts"][0].get("token").is_none());
        let (status, bindings) = call(&app, "GET", "/api/v1/channels/weixin/bindings", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bindings[0]["accountId"], "bot_im");
        assert_eq!(bindings[0]["peerUserId"], "wx-peer");

        let (status, updated) = call(
            &app,
            "PUT",
            "/api/v1/channels/weixin/accounts/bot_im",
            Some(json!({"projectId": ""})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["accountId"], "bot_im");
        assert!(updated["projectId"].is_null() || updated["projectId"] == "");
        assert!(updated.get("token").is_none());
        let (status, _) = call(
            &app,
            "POST",
            "/api/v1/channels/weixin/logout",
            Some(json!({"accountId": "bot_im"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(store.weixin_account("bot_im").unwrap().is_none());
        assert!(store.list_weixin_bindings().unwrap().is_empty());
        runtime.stop_all();
        match old_base {
            Some(value) => std::env::set_var("WORK_WEIXIN_API_BASE", value),
            None => std::env::remove_var("WORK_WEIXIN_API_BASE"),
        }
    }

    #[tokio::test]
    async fn channel_status_and_configure_validate_and_persist_config() {
        let temp = tempfile::tempdir().unwrap();
        let app = test_app(&temp);
        let (status, body) = call(&app, "GET", "/api/v1/channels/feishu/status", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["enabled"], false);
        assert_eq!(body["running"], false);
        assert_eq!(body["domain"], "feishu");
        assert_eq!(body["richProgress"], true);
        assert_eq!(body["hasAppSecret"], false);

        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/feishu",
            Some(json!({"enabled": true})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["error"],
            "defaultAgentId required when enabling feishu"
        );

        let agents = crate::agents::AgentManager::new(temp.path().join("data"));
        let agent = agents
            .upsert(crate::agents::ProductAgent {
                id: "primary".into(),
                name: "Primary".into(),
                mode: "primary".into(),
                ..Default::default()
            })
            .unwrap();
        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/feishu",
            Some(json!({
                "enabled": true,
                "defaultAgentId": agent.id,
                "defaultModelId": "mock/model",
                "projectId": "proj-1",
                "appId": "cli_1",
                "appSecret": "sec_1",
                "domain": "lark",
                "richProgress": false
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["enabled"], true);
        assert_eq!(body["domain"], "lark");
        assert_eq!(body["hasAppSecret"], true);
        assert_eq!(body["richProgress"], false);
        assert_eq!(body["projectId"], "proj-1");
        let saved = std::fs::read_to_string(temp.path().join("config.yaml")).unwrap();
        assert!(saved.contains("app_secret: sec_1"), "{saved}");
        assert!(saved.contains("rich_progress: false"), "{saved}");

        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/wecom",
            Some(json!({
                "enabled": true,
                "defaultAgentId": agent.id,
                "defaultModelId": "mock/model",
                "projectId": "proj-1",
                "botId": "bot-1",
                "secret": "wecom-secret",
                "wsUrl": "wss://example"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["running"], false);
        assert_eq!(body["autoApprove"], true);
        assert_eq!(body["hasSecret"], true);
        assert_eq!(body["wsUrl"], "wss://example");

        let (status, body) = call(
            &app,
            "PUT",
            "/api/v1/channels/qq",
            Some(json!({
                "enabled": true,
                "defaultAgentId": agent.id,
                "defaultModelId": "mock/model",
                "projectId": "proj-1",
                "appId": "qq-app",
                "clientSecret": "qq-secret",
                "groupDenyTools": ["exec_shell"],
                "requireMention": false,
                "nativeC2cStream": false
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["autoApprove"], false);
        assert_eq!(body["hasClientSecret"], true);
        assert_eq!(body["groupDenyTools"], json!(["exec_shell"]));
        assert_eq!(body["requireMention"], false);
        assert_eq!(body["nativeC2cStream"], false);

        let (status, body) = call(&app, "GET", "/api/v1/channels/qq/status", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["appId"], "qq-app");
        assert_eq!(body["running"], false);

        for (method, uri) in [
            ("GET", "/api/v1/channels/weixin/status"),
            ("PUT", "/api/v1/channels/weixin"),
            ("POST", "/api/v1/channels/weixin/login/start"),
            ("POST", "/api/v1/channels/weixin/login/wait"),
            ("POST", "/api/v1/channels/weixin/logout"),
            ("PUT", "/api/v1/channels/weixin/accounts/a1"),
            ("GET", "/api/v1/channels/weixin/bindings"),
        ] {
            let (status, body) = call(&app, method, uri, Some(json!({}))).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["error"], "weixin bridge unavailable");
        }
    }

    #[tokio::test]
    async fn channel_test_diagnoses_feishu_and_qq_credentials() {
        let _env = crate::channels_runtime::QQ_ENV_LOCK.lock().await;
        let _env2 = crate::channels_runtime::FEISHU_ENV_LOCK.lock().await;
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
            .and(wiremock::matchers::path("/callback/ws/endpoint"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":0,"data":{"URL":"wss://example?service_id=7"}
            })))
            .mount(&api)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/token"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "code":100016,"message":"client secret error"
            })))
            .mount(&api)
            .await;
        let old_feishu = std::env::var("WORK_FEISHU_API_ORIGIN").ok();
        let old_qq = std::env::var("WORK_QQ_TOKEN_URL").ok();
        std::env::set_var("WORK_FEISHU_API_ORIGIN", api.uri());
        std::env::set_var("WORK_QQ_TOKEN_URL", format!("{}/token", api.uri()));
        let temp = tempfile::tempdir().unwrap();
        let app = test_app(&temp);
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/channels/feishu",
            Some(json!({"enabled": false, "appId":"cli_1","appSecret":"sec"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/channels/feishu/test",
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], true, "{body}");
        assert_eq!(body["steps"].as_array().unwrap().len(), 2);

        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/channels/qq",
            Some(json!({"enabled": false, "appId":"app-1","clientSecret":"bad"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = call(&app, "POST", "/api/v1/channels/qq/test", Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], false, "{body}");
        assert!(body["steps"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("100016"));
        match old_feishu {
            Some(value) => std::env::set_var("WORK_FEISHU_API_ORIGIN", value),
            None => std::env::remove_var("WORK_FEISHU_API_ORIGIN"),
        }
        match old_qq {
            Some(value) => std::env::set_var("WORK_QQ_TOKEN_URL", value),
            None => std::env::remove_var("WORK_QQ_TOKEN_URL"),
        }
    }
}
