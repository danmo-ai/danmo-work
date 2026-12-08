//! Read-only HTTP client for the existing danmo-work control plane.
//!
//! The UI crate stays transport-agnostic; this module only maps the public
//! `/api/v1` DTOs into small view models.

use std::time::Duration;

use serde::Deserialize;

/// Session summary from `GET /sessions`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDto {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Turn metadata from `GET /sessions/:id/turns`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnDto {
    pub id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub nested: bool,
}

/// Buffered stream event from `GET /sessions/:id/events/poll`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDto {
    #[serde(default)]
    pub seq: i64,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// Blocking client. Requests run on worker threads from the UI.
#[derive(Clone)]
pub struct Api {
    base: String,
    agent: ureq::Agent,
}

impl Api {
    pub fn from_env() -> Self {
        let base = std::env::var("DQ_BACKEND_URL").unwrap_or_else(|_| {
            let port = std::env::var("DQ_BACKEND_PORT").unwrap_or_else(|_| "7801".to_owned());
            format!("http://127.0.0.1:{port}/api/v1")
        });
        Self::new(base)
    }

    pub fn new(base: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(4))
            .build();
        Self {
            base: base.into().trim_end_matches('/').to_owned(),
            agent,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn sessions(&self) -> Result<Vec<SessionDto>, String> {
        self.get("/sessions")
    }

    pub fn turns(&self, session_id: &str) -> Result<Vec<TurnDto>, String> {
        self.get(&format!("/sessions/{session_id}/turns"))
    }

    /// Buffered events for a session. The control plane may return an empty
    /// list when the history retention window no longer holds this session.
    pub fn events(&self, session_id: &str) -> Result<Vec<EventDto>, String> {
        self.get(&format!("/sessions/{session_id}/events/poll?since=0"))
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let url = format!("{}{}", self.base, path);
        match self.agent.get(&url).call() {
            Ok(response) => response
                .into_json::<T>()
                .map_err(|error| format!("解析响应失败：{error}")),
            Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code}")),
            Err(ureq::Error::Transport(error)) => Err(format!("无法连接后端：{error}")),
        }
    }
}

/// Best-effort text for an event payload.
pub fn payload_text(value: &serde_json::Value) -> Option<String> {
    for key in ["text", "summary", "content", "message", "detail", "delta"] {
        if let Some(text) = value.get(key).and_then(serde_json::Value::as_str) {
            if !text.trim().is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    let data = value.get("data")?;
    for key in ["text", "summary", "content", "message"] {
        if let Some(text) = data.get(key).and_then(serde_json::Value::as_str) {
            if !text.trim().is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}
