use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use crate::json::Json;
use agent_settings::{FileModelSettingsStore, ModelSettings, ModelSettingsStore, ProviderSettings};
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

const DEFAULT_MODELS_YAML: &str = include_str!("default_models.yaml");

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct LlmConfigError(pub String);

impl From<rusqlite::Error> for LlmConfigError {
    fn from(error: rusqlite::Error) -> Self {
        Self(error.to_string())
    }
}
impl From<std::io::Error> for LlmConfigError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}
impl From<serde_json::Error> for LlmConfigError {
    fn from(error: serde_json::Error) -> Self {
        Self(error.to_string())
    }
}
impl From<serde_yaml::Error> for LlmConfigError {
    fn from(error: serde_yaml::Error) -> Self {
        Self(error.to_string())
    }
}

pub fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

// ---- model configs ----

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelConfig {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub model: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub context_window: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub max_output: i64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub temperature: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub top_p: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub frequency_penalty: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub presence_penalty: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub stop: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub available_efforts: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub vision: bool,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}
fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelConfigsResponse {
    pub models: Vec<ModelConfig>,
    pub catalog_diverged: bool,
}

pub fn default_model_configs() -> Vec<ModelConfig> {
    serde_yaml::from_str::<Vec<ModelConfig>>(DEFAULT_MODELS_YAML).unwrap_or_default()
}

pub fn refresh_model_configs(
    existing: &[ModelConfig],
    defaults: &[ModelConfig],
) -> Vec<ModelConfig> {
    if defaults.is_empty() {
        return existing.to_vec();
    }
    let by_model: BTreeMap<&str, &ModelConfig> = defaults
        .iter()
        .filter(|config| !config.model.is_empty())
        .map(|config| (config.model.as_str(), config))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(existing.len() + defaults.len());
    for current in existing {
        let mut model = current.clone();
        if let Some(default) = by_model.get(model.model.as_str()) {
            if default.context_window > 0 {
                model.context_window = default.context_window;
            }
            if default.max_output > 0 {
                model.max_output = default.max_output;
            }
            if !default.available_efforts.is_empty() {
                model.available_efforts = default.available_efforts.clone();
            }
            model.vision = default.vision;
            if default.temperature != 0.0 {
                model.temperature = default.temperature;
            }
            if default.top_p != 0.0 {
                model.top_p = default.top_p;
            }
            if default.frequency_penalty != 0.0 {
                model.frequency_penalty = default.frequency_penalty;
            }
            if default.presence_penalty != 0.0 {
                model.presence_penalty = default.presence_penalty;
            }
            if !default.stop.is_empty() {
                model.stop = default.stop.clone();
            }
        }
        if !model.model.is_empty() {
            seen.insert(model.model.clone());
        }
        out.push(model);
    }
    for default in defaults {
        if default.model.is_empty() || seen.contains(&default.model) {
            continue;
        }
        out.push(default.clone());
    }
    out
}

pub fn model_configs_differ(before: &[ModelConfig], after: &[ModelConfig]) -> bool {
    if before.len() != after.len() {
        return true;
    }
    let by_before: BTreeMap<&str, &ModelConfig> = before
        .iter()
        .map(|config| (config.model.as_str(), config))
        .collect();
    for model in after {
        let Some(old) = by_before.get(model.model.as_str()) else {
            return true;
        };
        if model.context_window != old.context_window
            || model.max_output != old.max_output
            || model.vision != old.vision
            || model.temperature != old.temperature
            || model.available_efforts != old.available_efforts
        {
            return true;
        }
    }
    false
}

pub fn model_configs_diverged_from_builtin(existing: &[ModelConfig]) -> bool {
    let defaults = default_model_configs();
    model_configs_differ(existing, &refresh_model_configs(existing, &defaults))
}

#[derive(Clone, Default)]
pub struct ModelConfigRegistry {
    models: Arc<RwLock<Vec<ModelConfig>>>,
}

impl ModelConfigRegistry {
    pub fn new(models: Vec<ModelConfig>) -> Self {
        Self {
            models: Arc::new(RwLock::new(models)),
        }
    }
    pub fn replace(&self, models: Vec<ModelConfig>) {
        *self.models.write().expect("model config lock") = models;
    }
    pub fn all(&self) -> Vec<ModelConfig> {
        self.models.read().expect("model config lock").clone()
    }
    fn lookup(&self, model_id: &str) -> Option<ModelConfig> {
        let parts: Vec<&str> = model_id.splitn(3, '/').collect();
        let bare = if parts.len() >= 2 { parts[1] } else { model_id };
        if bare.is_empty() {
            return None;
        }
        let lower_id = model_id.to_lowercase();
        let lower_bare = bare.to_lowercase();
        let guard = self.models.read().expect("model config lock");
        guard
            .iter()
            .find(|config| config.model.to_lowercase() == lower_id)
            .or_else(|| {
                guard
                    .iter()
                    .find(|config| config.model.to_lowercase() == lower_bare)
            })
            .cloned()
    }
    pub fn available_efforts(&self, model_id: &str) -> Vec<String> {
        self.lookup(model_id)
            .filter(|config| !config.available_efforts.is_empty())
            .map(|config| config.available_efforts)
            .unwrap_or_default()
    }
    pub fn supports_vision(&self, model_id: &str) -> bool {
        self.lookup(model_id)
            .map(|config| config.vision)
            .unwrap_or(false)
    }
    pub fn context_window(&self, model_id: &str) -> i64 {
        self.lookup(model_id)
            .filter(|config| config.context_window > 0)
            .map(|config| config.context_window)
            .unwrap_or(128_000)
    }
    pub fn max_output_tokens(&self, model_id: &str) -> i64 {
        self.lookup(model_id)
            .filter(|config| config.max_output > 0)
            .map(|config| config.max_output)
            .unwrap_or(8_192)
    }
}

// ---- protocol dialects ----

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProtocolDialectInfo {
    pub id: String,
    pub label: String,
    pub vendors: String,
    pub request_hint: String,
    pub echo: bool,
    pub efforts_hint: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub docs_url: String,
    #[serde(skip_serializing_if = "is_false")]
    pub always_on: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

pub fn protocol_dialect_infos() -> Vec<ProtocolDialectInfo> {
    vec![
        ProtocolDialectInfo {
            id: "openai".into(),
            label: "OpenAI".into(),
            vendors: "OpenAI GPT-5 / o-series; OpenAI-compatible gateways".into(),
            request_hint: "reasoning_effort when on".into(),
            echo: false,
            efforts_hint: "none | minimal | low | medium | high | xhigh | max".into(),
            docs_url: "https://platform.openai.com/docs/guides/reasoning".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "deepseek".into(),
            label: "DeepSeek".into(),
            vendors: "deepseek-flash, deepseek-v4-pro; legacy deepseek-v4-flash*, deepseek-chat, deepseek-reasoner".into(),
            request_hint: "thinking.type + reasoning_effort (low|high|max)".into(),
            echo: true,
            efforts_hint: "off → thinking.disabled; on → low|high|max".into(),
            docs_url: "https://api-docs.deepseek.com/guides/thinking_mode".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "qwen".into(),
            label: "Qwen".into(),
            vendors: "Qwen3.x via DashScope compatible-mode".into(),
            request_hint: "enable_thinking (+ optional thinking_budget)".into(),
            echo: true,
            efforts_hint: "off/on; budget via built-in effort→thinking_budget map".into(),
            docs_url: "https://docs.qwencloud.com/developer-guides/text-generation/thinking".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "kimi".into(),
            label: "Kimi K2.6".into(),
            vendors: "kimi-k2.6, kimi-k2.5".into(),
            request_hint: "thinking.type (+ keep:all when on)".into(),
            echo: true,
            efforts_hint: "toggle only".into(),
            docs_url: "https://platform.kimi.ai/docs/api/models-overview".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "kimi_code".into(),
            label: "Kimi K2.7 Code".into(),
            vendors: "kimi-k2.7-code*, kimi-for-coding-highspeed".into(),
            request_hint: "always thinking; enabled+keep:all only (disabled errors)".into(),
            echo: true,
            always_on: true,
            efforts_hint: "always on".into(),
            docs_url: "https://www.kimi.com/code/docs/en/kimi-code/models.html".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "kimi_k3".into(),
            label: "Kimi K3 / K2.8".into(),
            vendors: "kimi-k3, k3, k3-256k, kimi-for-coding (K2.8 Preview), kimi-k2.8*".into(),
            request_hint: "reasoning_effort only (no thinking object)".into(),
            echo: true,
            always_on: true,
            efforts_hint: "low | high | max (off→low)".into(),
            docs_url: "https://www.kimi.com/code/docs/en/kimi-code/models.html".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "glm".into(),
            label: "GLM / Zhipu".into(),
            vendors: "glm-*, Zhipu / Z.AI".into(),
            request_hint: "thinking.type + clear_thinking:false; optional reasoning_effort".into(),
            echo: true,
            efforts_hint: "off/on; effort on GLM-5.2+".into(),
            docs_url: "https://docs.z.ai/guides/capabilities/thinking".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "minimax".into(),
            label: "MiniMax".into(),
            vendors: "MiniMax-M*".into(),
            request_hint: "reasoning_split + thinking.type adaptive|disabled".into(),
            echo: true,
            efforts_hint: "toggle; M2.x cannot fully disable".into(),
            docs_url: "https://platform.minimax.io/docs/api-reference/text-openai-api".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "gemini".into(),
            label: "Gemini".into(),
            vendors: "gemini-* (OpenAI compatibility)".into(),
            request_hint: "reasoning_effort (none when off); no thinking_config mix".into(),
            echo: false,
            efforts_hint: "none | minimal | low | medium | high".into(),
            docs_url: "https://ai.google.dev/gemini-api/docs/openai".into(),
            ..Default::default()
        },
        ProtocolDialectInfo {
            id: "grok".into(),
            label: "Grok / xAI".into(),
            vendors: "grok-*".into(),
            request_hint: "reasoning_effort".into(),
            echo: false,
            efforts_hint: "low | medium | high (4.5 off→low); 4.3 may use none".into(),
            docs_url: "https://docs.x.ai/developers/model-capabilities/text/reasoning".into(),
            ..Default::default()
        },
    ]
}

pub fn infer_protocol_dialect(model_id: &str) -> String {
    let lower = model_id.to_lowercase();
    let base = lower
        .rsplit('/')
        .next()
        .unwrap_or(lower.as_str())
        .to_string();
    if lower.contains("deepseek") {
        "deepseek".into()
    } else if lower.contains("qwen") {
        "qwen".into()
    } else if base == "k3"
        || base == "k3-256k"
        || base == "kimi-for-coding"
        || lower.contains("kimi-k3")
        || lower.contains("kimi-k2.8")
        || base.starts_with("k3-")
    {
        "kimi_k3".into()
    } else if lower.contains("kimi-k2.7") || lower.contains("kimi-for-coding-highspeed") {
        "kimi_code".into()
    } else if lower.contains("kimi") || lower.contains("moonshot") {
        "kimi".into()
    } else if lower.contains("glm") || lower.contains("zhipu") || lower.contains("chatglm") {
        "glm".into()
    } else if lower.contains("minimax") {
        "minimax".into()
    } else if lower.contains("gemini") {
        "gemini".into()
    } else if lower.contains("grok") {
        "grok".into()
    } else {
        String::new()
    }
}

pub fn resolve_protocol_dialect(config: &LlmProviderConfig, model_name: &str) -> String {
    let model_name = model_name.trim();
    if let Some(model) = config.models.iter().find(|model| model.name == model_name) {
        let dialect = model.protocol_dialect.trim();
        if !dialect.is_empty() {
            return dialect.into();
        }
        let dialect = config.default_protocol_dialect.trim();
        if !dialect.is_empty() {
            return dialect.into();
        }
        let inferred = infer_protocol_dialect(model_name);
        if !inferred.is_empty() {
            return inferred;
        }
        return "openai".into();
    }
    let dialect = config.default_protocol_dialect.trim();
    if !dialect.is_empty() {
        return dialect.into();
    }
    let inferred = infer_protocol_dialect(model_name);
    if !inferred.is_empty() {
        return inferred;
    }
    "openai".into()
}

fn default_efforts_for_provider(provider: &str) -> Vec<String> {
    match normalize_protocol(provider) {
        "anthropic" => vec!["off".into(), "high".into(), "max".into()],
        "openai" | "openai_responses" => vec![
            "off".into(),
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
        ],
        _ => vec![],
    }
}

pub fn normalize_protocol(provider: &str) -> &str {
    match provider {
        "local" => "openai",
        other => other,
    }
}

// ---- search config ----

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchConfig {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub api_key: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub timeout_ms: i64,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub max_results: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub proxy: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub user_agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_fallback: Option<bool>,
}

pub fn is_valid_search_provider(provider: &str) -> bool {
    matches!(
        provider,
        "duckduckgo"
            | "bing"
            | "tavily"
            | "bocha"
            | "metaso"
            | "searxng"
            | "baidu"
            | "volcengine"
            | "sofya"
            | "brave"
    )
}

// ---- LLM provider configs ----

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LlmModelRef {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub enabled: bool,
    #[serde(alias = "reasoningDialect", skip_serializing_if = "String::is_empty")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub protocol_dialect: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LlmProviderConfig {
    pub id: String,
    pub provider: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub default_protocol_dialect: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<LlmModelRef>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpsertLlmProviderConfigRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub provider: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub api_key: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub base_url: String,
    #[serde(alias = "defaultDialect")]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    pub default_protocol_dialect: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub models: Vec<LlmModelRef>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LlmModel {
    pub id: String,
    pub name: String,
    pub provider_id: String,
    pub provider: String,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub available_efforts: Vec<String>,
    pub vision: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub protocol_dialect: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LlmProviderPreset {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub default_protocol_dialect: String,
    pub icon: String,
    pub description: String,
}

fn default_llm_presets() -> Vec<LlmProviderPreset> {
    let preset =
        |id: &str, name: &str, provider: &str, base_url: &str, dialect: &str, description: &str| {
            LlmProviderPreset {
                id: id.into(),
                name: name.into(),
                provider: provider.into(),
                base_url: base_url.into(),
                default_protocol_dialect: dialect.into(),
                icon: String::new(),
                description: description.into(),
            }
        };
    vec![
        preset(
            "openai",
            "OpenAI",
            "openai",
            "https://api.openai.com/v1",
            "openai",
            "GPT 系列、o 系列推理模型",
        ),
        preset(
            "anthropic",
            "Anthropic",
            "anthropic",
            "https://api.anthropic.com/v1",
            "",
            "Claude Sonnet、Opus、Haiku",
        ),
        preset(
            "deepseek",
            "DeepSeek",
            "openai",
            "https://api.deepseek.com/v1",
            "deepseek",
            "DeepSeek：deepseek-flash、deepseek-v4-pro",
        ),
        preset(
            "google",
            "Google Gemini",
            "openai",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "gemini",
            "Gemini Pro、Flash",
        ),
        preset(
            "zhipu",
            "智谱 (Zhipu)",
            "openai",
            "https://open.bigmodel.cn/api/paas/v4",
            "glm",
            "GLM-5.1、GLM-5、GLM-4.7",
        ),
        preset(
            "qwen",
            "通义千问 (Qwen)",
            "openai",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "qwen",
            "Qwen3.8 Max、3.7 Max、Plus、Flash、Coder",
        ),
        preset(
            "moonshot",
            "Moonshot (Kimi)",
            "openai",
            "https://api.kimi.com/coding/v1",
            "",
            "Kimi Code：k3、k3-256k、kimi-for-coding (K2.8 Preview)",
        ),
        preset(
            "minimax",
            "MiniMax",
            "openai",
            "https://api.minimaxi.com/v1",
            "minimax",
            "MiniMax M3、M2.7",
        ),
        preset(
            "ollama",
            "Ollama (Local)",
            "openai",
            "http://localhost:11434/v1",
            "",
            "本地模型，通过 Ollama 运行",
        ),
        preset(
            "siliconflow",
            "SiliconFlow",
            "openai",
            "https://api.siliconflow.cn/v1",
            "",
            "SiliconFlow 云模型平台",
        ),
        preset(
            "openrouter",
            "OpenRouter",
            "openai",
            "https://openrouter.ai/api/v1",
            "",
            "多模型路由，统一接口",
        ),
        preset(
            "together",
            "Together AI",
            "openai",
            "https://api.together.xyz/v1",
            "",
            "开源模型推理平台",
        ),
        preset(
            "fireworks",
            "Fireworks AI",
            "openai",
            "https://api.fireworks.ai/inference/v1",
            "",
            "高性能推理服务",
        ),
        preset(
            "groq",
            "Groq",
            "openai",
            "https://api.groq.com/openai/v1",
            "",
            "超快推理速度",
        ),
        preset(
            "deepinfra",
            "DeepInfra",
            "openai",
            "https://api.deepinfra.com/v1/openai",
            "",
            "开源模型部署平台",
        ),
        preset(
            "xai",
            "xAI",
            "openai",
            "https://api.x.ai/v1",
            "grok",
            "Grok 系列模型",
        ),
    ]
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct ProviderPresetRaw {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    name: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    provider: String,
    #[serde(alias = "baseUrl", alias = "baseurl")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    base_url: String,
    #[serde(alias = "defaultProtocolDialect")]
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    default_protocol_dialect: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    icon: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    description: String,
}

// ---- ConfigManager ----

#[derive(Clone)]
pub struct ConfigManager {
    path: PathBuf,
    registry: ModelConfigRegistry,
}

impl ConfigManager {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, LlmConfigError> {
        let path = path.into();
        let manager = Self {
            path,
            registry: ModelConfigRegistry::default(),
        };
        manager.reload_registry()?;
        Ok(manager)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn registry(&self) -> ModelConfigRegistry {
        self.registry.clone()
    }

    fn read_root(&self) -> Result<serde_yaml::Mapping, LlmConfigError> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => {
                let value: serde_yaml::Value = serde_yaml::from_str(&text)?;
                Ok(value.as_mapping().cloned().unwrap_or_default())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(serde_yaml::Mapping::new())
            }
            Err(error) => Err(error.into()),
        }
    }

    fn write_root(&self, root: &serde_yaml::Mapping) -> Result<(), LlmConfigError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_yaml::to_string(root)?;
        std::fs::write(&self.path, text)?;
        Ok(())
    }

    fn load_models_from_root(root: &serde_yaml::Mapping) -> Vec<ModelConfig> {
        let value = root
            .get(serde_yaml::Value::String("llm".into()))
            .and_then(|llm| llm.get("models"));
        let Some(value) = value else {
            return default_model_configs();
        };
        let models: Vec<ModelConfig> = serde_yaml::from_value(value.clone()).unwrap_or_default();
        if models.is_empty() {
            default_model_configs()
        } else {
            models
        }
    }

    fn reload_registry(&self) -> Result<(), LlmConfigError> {
        let root = self.read_root()?;
        self.registry.replace(Self::load_models_from_root(&root));
        Ok(())
    }

    pub fn get_model_configs(&self) -> ModelConfigsResponse {
        let mut models = self.registry.all();
        if models.is_empty() {
            models = default_model_configs();
            self.registry.replace(models.clone());
        }
        ModelConfigsResponse {
            catalog_diverged: model_configs_diverged_from_builtin(&models),
            models,
        }
    }

    pub fn update_model_configs(
        &self,
        models: Vec<ModelConfig>,
    ) -> Result<ModelConfigsResponse, LlmConfigError> {
        for (index, model) in models.iter().enumerate() {
            if model.model.is_empty() {
                return Err(LlmConfigError(format!(
                    "model name required at index {index}"
                )));
            }
        }
        let mut root = self.read_root()?;
        let llm_key = serde_yaml::Value::String("llm".into());
        let mut llm = root
            .get(&llm_key)
            .and_then(|value| value.as_mapping().cloned())
            .unwrap_or_default();
        llm.insert(
            serde_yaml::Value::String("models".into()),
            serde_yaml::to_value(&models)?,
        );
        root.insert(llm_key, serde_yaml::Value::Mapping(llm));
        self.write_root(&root)?;
        self.registry.replace(models.clone());
        Ok(ModelConfigsResponse {
            catalog_diverged: model_configs_diverged_from_builtin(&models),
            models,
        })
    }

    pub fn refresh_model_configs(&self) -> Result<ModelConfigsResponse, LlmConfigError> {
        let existing = self.registry.all();
        let models = refresh_model_configs(&existing, &default_model_configs());
        let mut root = self.read_root()?;
        let llm_key = serde_yaml::Value::String("llm".into());
        let mut llm = root
            .get(&llm_key)
            .and_then(|value| value.as_mapping().cloned())
            .unwrap_or_default();
        llm.insert(
            serde_yaml::Value::String("models".into()),
            serde_yaml::to_value(&models)?,
        );
        root.insert(llm_key, serde_yaml::Value::Mapping(llm));
        self.write_root(&root)?;
        self.registry.replace(models.clone());
        Ok(ModelConfigsResponse {
            models,
            catalog_diverged: false,
        })
    }

    pub fn get_search_config(&self) -> Result<SearchConfig, LlmConfigError> {
        let root = self.read_root()?;
        let Some(search) = root
            .get(serde_yaml::Value::String("search".into()))
            .and_then(|value| value.as_mapping())
        else {
            return Ok(default_search_config());
        };
        let get_str = |key: &str| -> String {
            search
                .get(serde_yaml::Value::String(key.into()))
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let get_i64 = |key: &str, default: i64| -> i64 {
            search
                .get(serde_yaml::Value::String(key.into()))
                .and_then(|value| value.as_i64())
                .unwrap_or(default)
        };
        let provider = {
            let value = get_str("provider");
            if value.is_empty() {
                "duckduckgo".into()
            } else {
                value
            }
        };
        Ok(SearchConfig {
            provider,
            base_url: get_str("base_url"),
            api_key: get_str("api_key"),
            timeout_ms: get_i64("timeout_ms", 15000),
            max_results: get_i64("max_results", 5),
            proxy: get_str("proxy"),
            user_agent: get_str("user_agent"),
            html_fallback: Some(
                search
                    .get(serde_yaml::Value::String("html_fallback".into()))
                    .and_then(|value| value.as_bool())
                    .unwrap_or(true),
            ),
        })
    }

    pub fn update_search_config(
        &self,
        config: SearchConfig,
    ) -> Result<SearchConfig, LlmConfigError> {
        if config.provider.is_empty() {
            return Err(LlmConfigError("provider required".into()));
        }
        if !is_valid_search_provider(&config.provider) {
            return Err(LlmConfigError(format!(
                "invalid search provider: {}",
                config.provider
            )));
        }
        let mut root = self.read_root()?;
        let search_key = serde_yaml::Value::String("search".into());
        let mut search = root
            .get(&search_key)
            .and_then(|value| value.as_mapping().cloned())
            .unwrap_or_default();
        search.insert("provider".into(), config.provider.clone().into());
        let optional = [
            ("base_url", config.base_url.clone()),
            ("api_key", config.api_key.clone()),
            ("proxy", config.proxy.clone()),
            ("user_agent", config.user_agent.clone()),
        ];
        for (key, value) in optional {
            if value.is_empty() {
                search.remove(key);
            } else {
                search.insert(key.into(), value.into());
            }
        }
        search.insert("timeout_ms".into(), config.timeout_ms.into());
        search.insert("max_results".into(), config.max_results.into());
        search.insert(
            "html_fallback".into(),
            serde_yaml::Value::Bool(config.html_fallback.unwrap_or(true)),
        );
        root.insert(search_key, serde_yaml::Value::Mapping(search));
        self.write_root(&root)?;
        Ok(config)
    }

    pub fn llm_presets(&self) -> Result<Vec<LlmProviderPreset>, LlmConfigError> {
        let defaults = default_llm_presets();
        let root = self.read_root()?;
        let existing = root
            .get(serde_yaml::Value::String("llm".into()))
            .and_then(|llm| llm.get("providers"))
            .and_then(|providers| providers.as_sequence().cloned());
        let Some(existing) = existing else {
            return Ok(defaults);
        };
        if existing.is_empty() {
            return Ok(defaults);
        }
        let raw: Vec<ProviderPresetRaw> = existing
            .into_iter()
            .filter_map(|value| serde_yaml::from_value::<ProviderPresetRaw>(value).ok())
            .map(|raw| ProviderPresetRaw {
                id: raw.id,
                name: raw.name,
                provider: normalize_protocol(&raw.provider).to_string(),
                base_url: raw.base_url,
                default_protocol_dialect: raw.default_protocol_dialect,
                icon: raw.icon,
                description: raw.description,
            })
            .collect();
        let by_id: BTreeMap<&str, &LlmProviderPreset> = defaults
            .iter()
            .map(|preset| (preset.id.as_str(), preset))
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::with_capacity(raw.len() + defaults.len());
        for mut item in raw {
            if let Some(default) = by_id.get(item.id.as_str()) {
                if item.name.is_empty() {
                    item.name = default.name.clone();
                }
                if item.provider.is_empty() {
                    item.provider = default.provider.clone();
                }
                if item.base_url.trim().is_empty() {
                    item.base_url = default.base_url.clone();
                }
                if item.icon.is_empty() {
                    item.icon = default.icon.clone();
                }
                if item.description.is_empty() {
                    item.description = default.description.clone();
                }
                if item.default_protocol_dialect.trim().is_empty() {
                    item.default_protocol_dialect = default.default_protocol_dialect.clone();
                }
            }
            if !item.id.is_empty() {
                seen.insert(item.id.clone());
            }
            out.push(LlmProviderPreset {
                id: item.id,
                name: item.name,
                provider: normalize_protocol(&item.provider).to_string(),
                base_url: item.base_url,
                default_protocol_dialect: item.default_protocol_dialect,
                icon: item.icon,
                description: item.description,
            });
        }
        for default in &defaults {
            if !seen.contains(&default.id) {
                out.push(default.clone());
            }
        }
        Ok(out)
    }
}

impl ConfigManager {
    pub fn get_config(&self) -> Result<Value, LlmConfigError> {
        let root = self.read_root()?;
        let defaults = self.default_config_json();
        let mut result = defaults.clone();
        let mut root_json = yaml_mapping_to_snake_camel(&root);
        if let Some(object) = root_json.as_object_mut() {
            object.remove("llm");
            object.remove("search");
        }
        merge_json(&mut result, &root_json);
        apply_go_load_postprocessing(&mut result, &defaults);
        result["search"] = serde_json::to_value(self.get_search_config()?)?;
        let providers = serde_json::to_value(self.llm_presets()?)?;
        let mut model_list = self.registry.all();
        if model_list.is_empty() {
            model_list = default_model_configs();
            self.registry.replace(model_list.clone());
        }
        let models = serde_json::to_value(model_list)?;
        result["llm"] = json!({"providers":providers,"models":models});
        apply_env_overrides(&mut result);
        Ok(result)
    }

    pub(crate) fn zero_config_section(&self, section: &str) -> Option<Value> {
        let mut value = self.default_config_json().get(section)?.clone();
        zero_json_value(&mut value);
        Some(value)
    }

    pub(crate) fn update_api_config(&self, patch: &Value) -> Result<Value, LlmConfigError> {
        self.update_config_inner(patch, true)
    }

    pub fn runtime_config(&self) -> Result<Value, LlmConfigError> {
        Ok(self
            .get_config()?
            .get("runtime")
            .cloned()
            .unwrap_or_else(|| json!({})))
    }

    pub fn update_config(&self, patch: &Value) -> Result<Value, LlmConfigError> {
        self.update_config_inner(patch, false)
    }

    fn update_config_inner(
        &self,
        patch: &Value,
        replace_sections: bool,
    ) -> Result<Value, LlmConfigError> {
        let patch = patch
            .as_object()
            .ok_or_else(|| LlmConfigError("config update must be an object".into()))?;
        let mut root = self.read_root()?;
        for (key, value) in patch {
            match key.as_str() {
                "search" => {
                    let config: SearchConfig = serde_json::from_value(value.clone())?;
                    if config.provider.is_empty() {
                        return Err(LlmConfigError("search provider required".into()));
                    }
                    if !is_valid_search_provider(&config.provider) {
                        return Err(LlmConfigError(format!(
                            "invalid search provider: {}",
                            config.provider
                        )));
                    }
                    let mapping = search_config_yaml(&config);
                    root.insert("search".into(), serde_yaml::Value::Mapping(mapping));
                }
                "llm" => {
                    let llm_key = serde_yaml::Value::String("llm".into());
                    let mut llm = root
                        .get(&llm_key)
                        .and_then(|item| item.as_mapping().cloned())
                        .unwrap_or_default();
                    if let Some(providers) = value.get("providers") {
                        let directory = providers
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|item| {
                                        serde_json::from_value::<ProviderPresetRaw>(item.clone())
                                            .ok()
                                            .map(|raw| {
                                                let mut yaml = serde_json::Map::new();
                                                yaml.insert("id".into(), raw.id.into());
                                                yaml.insert("name".into(), raw.name.into());
                                                yaml.insert("provider".into(), raw.provider.into());
                                                yaml.insert("base_url".into(), raw.base_url.into());
                                                yaml.insert(
                                                    "default_protocol_dialect".into(),
                                                    raw.default_protocol_dialect.into(),
                                                );
                                                yaml.insert("icon".into(), raw.icon.into());
                                                yaml.insert(
                                                    "description".into(),
                                                    raw.description.into(),
                                                );
                                                Value::Object(yaml)
                                            })
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        llm.insert(
                            "providers".into(),
                            serde_yaml::to_value(Value::Array(directory))?,
                        );
                    }
                    if let Some(models) = value.get("models") {
                        let models: Vec<ModelConfig> = serde_json::from_value(models.clone())?;
                        for (index, model) in models.iter().enumerate() {
                            if model.model.is_empty() {
                                return Err(LlmConfigError(format!(
                                    "model name required at index {index}"
                                )));
                            }
                        }
                        llm.insert("models".into(), serde_yaml::to_value(&models)?);
                        self.registry.replace(models);
                    }
                    root.insert(llm_key, serde_yaml::Value::Mapping(llm));
                }
                section => {
                    let converted = camel_to_snake_value(value.clone());
                    let yaml_value = serde_yaml::to_value(converted)?;
                    let section_key = serde_yaml::Value::String(section.to_string());
                    if replace_sections {
                        let mut replacement = yaml_value;
                        if section == "runtime" {
                            let provided_rules = value
                                .get("permissionRules")
                                .is_some_and(|rules| !rules.is_null());
                            if !provided_rules {
                                if let Some(existing_rules) = root
                                    .get(&section_key)
                                    .and_then(|item| item.as_mapping())
                                    .and_then(|mapping| mapping.get("permission_rules"))
                                    .cloned()
                                {
                                    if let Some(mapping) = replacement.as_mapping_mut() {
                                        mapping.insert("permission_rules".into(), existing_rules);
                                    }
                                }
                            }
                        }
                        root.insert(section_key, replacement);
                        continue;
                    }
                    if let (Some(existing), Some(patch_map)) = (
                        root.get(&section_key)
                            .and_then(|item| item.as_mapping().cloned()),
                        yaml_value.as_mapping().cloned(),
                    ) {
                        let mut merged = existing;
                        for (key, value) in patch_map {
                            merged.insert(key, value);
                        }
                        root.insert(section_key, serde_yaml::Value::Mapping(merged));
                    } else {
                        root.insert(section_key, yaml_value);
                    }
                }
            }
        }
        self.write_root(&root)?;
        self.get_config()
    }

    fn default_config_json(&self) -> Value {
        let home = default_work_home();
        let data_dir = env_nonempty("WORK_DATA_DIR")
            .map(|value| resolve_against_home(&home, &value))
            .unwrap_or_else(|| home.join("data"));
        let database = env_nonempty("WORK_DB_PATH")
            .map(|value| resolve_against_home(&home, &value))
            .unwrap_or_else(|| home.join("work.db"));
        let store_database = env_nonempty("WORK_STORE_DB_PATH")
            .map(|value| resolve_against_home(&home, &value))
            .unwrap_or_else(|| home.join("store.db"));
        let history_database = database
            .parent()
            .map(|parent| parent.join("history.db"))
            .unwrap_or_else(|| home.join("history.db"));
        let listen = env_nonempty("WORK_ADDR")
            .or_else(|| env_nonempty("WORK_REST_LISTEN"))
            .unwrap_or_else(|| "0.0.0.0:7801".into());
        json!({
            "data": {
                "dir": data_dir.to_string_lossy(),
                "database": database.to_string_lossy(),
                "storeDatabase": store_database.to_string_lossy(),
                "historyDatabase": history_database.to_string_lossy(),
                "store": "sqlite"
            },
            "server": {"listenAddr": listen},
            "instance": {"id": env_nonempty("WORK_INSTANCE_ID").unwrap_or_default()},
            "runtime": {
                "autoApprove": false,
                "permissionMode": "",
                "sandbox": {
                    "enabled": true,
                    "mode": "workspace-write",
                    "network": "deny",
                    "resources": {}
                },
                "browser": {"enabled": true},
                "computer": {"enabled": false},
                "turn": {
                    "doomLoopThreshold": 10,
                    "maxStepsDefault": 200,
                    "maxLLMFailures": 3,
                    "llmHttpTimeoutSec": 600
                },
                "team": {"maxDelegationDepth": 3},
                "tools": {"maxOutputChars": 50000},
                "memory": {"readTopK": 10},
                "table": {
                    "maxRowsPerUpsert": 50,
                    "maxRowsPerTurn": 200,
                    "maxRowsPerTable": 50000,
                    "maxRowBytes": 65536,
                    "maxTablesPerScope": 100,
                    "queryDefaultLimit": 50,
                    "queryMaxLimit": 200,
                    "maxRowChars": 8000
                },
                "knowledge": {"searchTopK": 3, "chapterMaxTokens": 512, "vectorHybrid": false},
                "compaction": {
                    "enabled": true,
                    "model": "",
                    "triggerRatio": 0.85,
                    "lowWaterRatio": 0.5,
                    "cutTokens": 16000,
                    "turnInterval": 6,
                    "subInterval": 4,
                    "toolTruncate": 8192,
                    "keepRecentToolSteps": 3
                },
                "retention": {"historyMaxAgeDays": 0}
            },
            "search": {
                "provider": "duckduckgo",
                "timeoutMs": 15000,
                "maxResults": 5,
                "htmlFallback": true
            },
            "llm": {"providers": [], "models": []},
            "market": {
                "cacheTtlHours": 6,
                "sources": [
                    {"id":"official-github","name":"Official (GitHub)","kind":"git","platform":"github","repo":"https://github.com/danmo-ai/dq-market","ref":"main","catalogPath":"catalog/index.json","enabled":true,"priority":10},
                    {"id":"official-gitee","name":"Official (Gitee)","kind":"git","platform":"gitee","repo":"https://gitee.com/danmo-ai/dq-market","ref":"main","catalogPath":"catalog/index.json","enabled":false,"priority":20},
                    {"id":"clawhub","name":"ClawHub","kind":"clawhub","repo":"https://clawhub.ai","enabled":false,"priority":30},
                    {"id":"techleads","name":"Tech Leads Club","kind":"techleads","repo":"@tech-leads-club/skills-catalog","ref":"latest","enabled":true,"priority":25}
                ]
            },
            "channels": {
                "weixin": {"enabled": false, "defaultAgentId": "", "defaultModelId": "", "autoApprove": true},
                "feishu": {"enabled": false, "defaultAgentId": "", "defaultModelId": "", "autoApprove": false, "appId": ""},
                "wecom": {"enabled": false, "defaultAgentId": "", "defaultModelId": "", "autoApprove": false, "botId": ""},
                "qq": {"enabled": false, "defaultAgentId": "", "defaultModelId": "", "autoApprove": false, "appId": "", "group": {}}
            },
            "remote": {
                "enabled": false,
                "hubUrl": "",
                "localBase": "http://127.0.0.1:7801",
                "tlsInsecure": false
            }
        })
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn env_bool_like(name: &str) -> Option<bool> {
    let raw = std::env::var(name).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "t" | "true" => Some(true),
        "0" | "f" | "false" => Some(false),
        _ => None,
    }
}

fn resolve_against_home(home: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        home.join(path)
    }
}

fn zero_json_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for item in map.values_mut() {
                zero_json_value(item);
            }
        }
        Value::Array(_) => *value = Value::Null,
        Value::Bool(flag) => *flag = false,
        Value::Number(_) => {
            *value = json!(0);
        }
        Value::String(text) => text.clear(),
        Value::Null => {}
    }
}

fn apply_go_load_postprocessing(result: &mut Value, defaults: &Value) {
    let home = default_work_home();
    for key in ["dir", "database", "storeDatabase"] {
        let current = result["data"][key].as_str().unwrap_or_default().to_string();
        let resolved = if current.is_empty() {
            defaults["data"][key]
                .as_str()
                .unwrap_or_default()
                .to_string()
        } else {
            resolve_against_home(&home, &current)
                .to_string_lossy()
                .into_owned()
        };
        result["data"][key] = json!(resolved);
    }
    let history = result["data"]["historyDatabase"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if history.is_empty() {
        let database = result["data"]["database"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let derived = Path::new(&database)
            .parent()
            .map(|parent| parent.join("history.db").to_string_lossy().into_owned())
            .unwrap_or_else(|| {
                defaults["data"]["historyDatabase"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            });
        result["data"]["historyDatabase"] = json!(derived);
    } else {
        result["data"]["historyDatabase"] = json!(resolve_against_home(&home, &history)
            .to_string_lossy()
            .into_owned());
    }
    let table_keys = [
        "maxRowsPerUpsert",
        "maxRowsPerTurn",
        "maxRowsPerTable",
        "maxRowBytes",
        "maxTablesPerScope",
        "queryDefaultLimit",
        "queryMaxLimit",
        "maxRowChars",
    ];
    if table_keys
        .iter()
        .all(|key| result["runtime"]["table"][*key].as_i64().unwrap_or(0) == 0)
    {
        result["runtime"]["table"] = defaults["runtime"]["table"].clone();
    }
    if result["runtime"]["memory"]["readTopK"]
        .as_i64()
        .unwrap_or(0)
        <= 0
    {
        result["runtime"]["memory"]["readTopK"] = defaults["runtime"]["memory"]["readTopK"].clone();
    }
    if result["market"]["cacheTtlHours"].as_i64().unwrap_or(0) <= 0 {
        result["market"]["cacheTtlHours"] = json!(6);
    }
    let sources_empty = result["market"]["sources"]
        .as_array()
        .map(|sources| sources.is_empty())
        .unwrap_or(true);
    if sources_empty {
        result["market"]["sources"] = defaults["market"]["sources"].clone();
    }
}

fn apply_env_overrides(result: &mut Value) {
    let home = default_work_home();
    if let Some(value) = env_nonempty("WORK_DATA_DIR") {
        result["data"]["dir"] = json!(resolve_against_home(&home, &value).to_string_lossy());
    }
    if let Some(value) = env_nonempty("WORK_DB_PATH") {
        let database = resolve_against_home(&home, &value);
        result["data"]["database"] = json!(database.to_string_lossy());
        if let Some(parent) = database.parent() {
            if result["data"].get("historyDatabase").is_none()
                || result["data"]["historyDatabase"]
                    .as_str()
                    .unwrap_or_default()
                    .is_empty()
            {
                result["data"]["historyDatabase"] =
                    json!(parent.join("history.db").to_string_lossy());
            }
        }
    }
    if let Some(value) = env_nonempty("WORK_STORE_DB_PATH") {
        result["data"]["storeDatabase"] =
            json!(resolve_against_home(&home, &value).to_string_lossy());
    }
    if let Some(value) = env_nonempty("WORK_STORE") {
        result["data"]["store"] = json!(value);
    }
    if let Some(value) = env_nonempty("WORK_ADDR").or_else(|| env_nonempty("WORK_REST_LISTEN")) {
        result["server"]["listenAddr"] = json!(value);
    }
    if let Some(value) = env_nonempty("WORK_INSTANCE_ID") {
        result["instance"]["id"] = json!(value);
    }
    if let Some(value) = env_bool_like("WORK_AUTO_APPROVE") {
        result["runtime"]["autoApprove"] = json!(value);
    }
    if let Some(value) = env_bool_like("WORK_SANDBOX_ENABLED") {
        result["runtime"]["sandbox"]["enabled"] = json!(value);
    }
    if let Some(value) = env_nonempty("WORK_SANDBOX_MODE") {
        result["runtime"]["sandbox"]["mode"] = json!(value);
    }
    if let Some(value) = env_nonempty("WORK_SANDBOX_NETWORK") {
        result["runtime"]["sandbox"]["network"] = json!(value);
    }
    if let Some(value) = env_nonempty("WORK_SANDBOX_BACKEND") {
        result["runtime"]["sandbox"]["backend"] = json!(value);
    }
    if let Some(value) = env_bool_like("WORK_BROWSER_ENABLED") {
        result["runtime"]["browser"]["enabled"] = json!(value);
    }
    if let Some(value) = env_nonempty("WORK_BROWSER_EXECUTABLE") {
        result["runtime"]["browser"]["executablePath"] = json!(value);
    }
    if let Some(value) = env_nonempty("WORK_BROWSER_CDP_URL") {
        result["runtime"]["browser"]["cdpUrl"] = json!(value);
    }
}

fn search_config_yaml(config: &SearchConfig) -> serde_yaml::Mapping {
    let mut mapping = serde_yaml::Mapping::new();
    mapping.insert("provider".into(), config.provider.clone().into());
    for (key, value) in [
        ("base_url", &config.base_url),
        ("api_key", &config.api_key),
        ("proxy", &config.proxy),
        ("user_agent", &config.user_agent),
    ] {
        if !value.is_empty() {
            mapping.insert(key.into(), value.clone().into());
        }
    }
    mapping.insert("timeout_ms".into(), config.timeout_ms.into());
    mapping.insert("max_results".into(), config.max_results.into());
    mapping.insert(
        "html_fallback".into(),
        serde_yaml::Value::Bool(config.html_fallback.unwrap_or(true)),
    );
    mapping
}

fn camel_to_snake_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let mut out = String::with_capacity(key.len() + 4);
    for (index, ch) in chars.iter().enumerate() {
        if ch.is_ascii_uppercase() {
            let prev = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
            let next = chars.get(index + 1).copied();
            let should_split = index > 0
                && (prev.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    || (prev.is_some_and(|c| c.is_ascii_uppercase())
                        && next.is_some_and(|c| c.is_ascii_lowercase())));
            if should_split {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(*ch);
        }
    }
    out
}

fn snake_to_camel_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for ch in key.chars() {
        if ch == '_' {
            upper = true;
        } else if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    match out.as_str() {
        "maxLlmFailures" => "maxLLMFailures".into(),
        other => other.into(),
    }
}

fn convert_keys(value: Value, converter: fn(&str) -> String) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| (converter(&key), convert_keys(value, converter)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| convert_keys(item, converter))
                .collect(),
        ),
        other => other,
    }
}

fn camel_to_snake_value(value: Value) -> Value {
    convert_keys(value, camel_to_snake_key)
}

fn yaml_mapping_to_snake_camel(root: &serde_yaml::Mapping) -> Value {
    let mut object = serde_json::Map::new();
    for (key, value) in root {
        let Some(key) = key.as_str() else {
            continue;
        };
        let Ok(json_value) = serde_yaml::from_value::<Value>(value.clone()) else {
            continue;
        };
        object.insert(
            snake_to_camel_key(key),
            convert_keys(json_value, snake_to_camel_key),
        );
    }
    Value::Object(object)
}

fn merge_json(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                if let Some(existing) = base.get_mut(key) {
                    merge_json(existing, value);
                } else {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
        (base, overlay) => *base = overlay.clone(),
    }
}

fn default_search_config() -> SearchConfig {
    SearchConfig {
        provider: "duckduckgo".into(),
        timeout_ms: 15000,
        max_results: 5,
        html_fallback: Some(true),
        ..Default::default()
    }
}

// ---- LlmConfigManager ----

#[derive(Clone)]
pub struct LlmConfigManager {
    db_path: PathBuf,
    registry: ModelConfigRegistry,
    settings: Option<Arc<FileModelSettingsStore>>,
}

impl LlmConfigManager {
    pub fn open(
        db_path: impl Into<PathBuf>,
        registry: ModelConfigRegistry,
        settings: Option<Arc<FileModelSettingsStore>>,
    ) -> Result<Self, LlmConfigError> {
        let manager = Self {
            db_path: db_path.into(),
            registry,
            settings,
        };
        manager.ensure_schema()?;
        Ok(manager)
    }

    fn open_connection(&self) -> Result<Connection, LlmConfigError> {
        if let Some(parent) = self.db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&self.db_path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS llm_configs (
                id TEXT PRIMARY KEY,
                provider TEXT,
                name TEXT,
                api_key TEXT,
                base_url TEXT,
                default_dialect TEXT,
                models TEXT,
                created_at TEXT,
                updated_at TEXT
            );",
        )?;
        Ok(conn)
    }

    pub fn ensure_schema(&self) -> Result<(), LlmConfigError> {
        self.open_connection()?;
        Ok(())
    }

    fn parse_models(raw: &str) -> Vec<LlmModelRef> {
        if raw.trim().is_empty() {
            return vec![];
        }
        serde_json::from_str::<Vec<LlmModelRef>>(raw).unwrap_or_else(|_| {
            let value: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?.to_string();
                    let enabled = item
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let dialect = item
                        .get("protocolDialect")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("reasoningDialect").and_then(Value::as_str))
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    Some(LlmModelRef {
                        name,
                        enabled,
                        protocol_dialect: dialect,
                    })
                })
                .collect()
        })
    }

    fn row_to_config(row: &rusqlite::Row<'_>) -> rusqlite::Result<LlmProviderConfig> {
        let models_json: String = row.get(6).unwrap_or_default();
        Ok(LlmProviderConfig {
            id: row.get(0)?,
            provider: row.get(1)?,
            name: row.get(2)?,
            api_key: row.get(3).unwrap_or_default(),
            base_url: row.get(4).unwrap_or_default(),
            default_protocol_dialect: row.get(5).unwrap_or_default(),
            models: Self::parse_models(&models_json),
            created_at: row.get(7).unwrap_or_default(),
            updated_at: row.get(8).unwrap_or_default(),
        })
    }

    fn load_all(&self) -> Result<Vec<LlmProviderConfig>, LlmConfigError> {
        let conn = self.open_connection()?;
        let mut statement = conn.prepare(
            "SELECT id, provider, name, api_key, base_url, default_dialect, models, created_at, updated_at FROM llm_configs",
        )?;
        let rows = statement.query_map([], Self::row_to_config)?;
        let mut configs = rows.collect::<Result<Vec<_>, _>>()?;
        configs.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(configs)
    }

    fn find_by_id(&self, id: &str) -> Result<Option<LlmProviderConfig>, LlmConfigError> {
        let conn = self.open_connection()?;
        let config = conn
            .query_row(
                "SELECT id, provider, name, api_key, base_url, default_dialect, models, created_at, updated_at FROM llm_configs WHERE id = ?1",
                [id],
                Self::row_to_config,
            )
            .optional()?;
        Ok(config)
    }

    fn save_config(&self, config: &LlmProviderConfig) -> Result<(), LlmConfigError> {
        let conn = self.open_connection()?;
        let models_json = serde_json::to_string(&config.models)?;
        conn.execute(
            "INSERT INTO llm_configs(id, provider, name, api_key, base_url, default_dialect, models, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET provider = excluded.provider, name = excluded.name, api_key = excluded.api_key, base_url = excluded.base_url, default_dialect = excluded.default_dialect, models = excluded.models, created_at = excluded.created_at, updated_at = excluded.updated_at",
            params![
                config.id,
                config.provider,
                config.name,
                config.api_key,
                config.base_url,
                config.default_protocol_dialect,
                models_json,
                config.created_at,
                config.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_all(&self) -> Result<Vec<LlmProviderConfig>, LlmConfigError> {
        self.load_all()
    }

    pub fn resolve_provider_model(
        &self,
        model_id: &str,
    ) -> Result<(LlmProviderConfig, String), String> {
        let parts: Vec<&str> = model_id.splitn(3, '/').collect();
        if parts.len() < 2 {
            return Err(format!(
                "invalid model identifier: {model_id}, expected format: provider_name/model_name"
            ));
        }
        let provider_name = parts[0];
        let model_name = parts[1].to_string();
        let config_id = format!("llm-{provider_name}");
        let configs = self.get_all().map_err(|error| error.to_string())?;
        let config = configs
            .into_iter()
            .find(|config| config.id == config_id && !config.id.is_empty())
            .ok_or_else(|| format!("provider not found: {provider_name}"))?;
        Ok((config, model_name))
    }

    pub async fn upsert(
        &self,
        request: UpsertLlmProviderConfigRequest,
    ) -> Result<LlmProviderConfig, LlmConfigError> {
        if request.provider.is_empty() {
            return Err(LlmConfigError("provider required".into()));
        }
        if request.name.is_empty() {
            return Err(LlmConfigError("name required".into()));
        }
        let id = format!("llm-{}", request.name);
        let existing = self.find_by_id(&id)?;
        let now = now_rfc3339();
        let config = LlmProviderConfig {
            id: id.clone(),
            provider: normalize_protocol(&request.provider).to_string(),
            name: request.name,
            api_key: request.api_key,
            base_url: request.base_url,
            default_protocol_dialect: request.default_protocol_dialect.trim().to_string(),
            models: request
                .models
                .into_iter()
                .map(|mut model| {
                    model.protocol_dialect = model.protocol_dialect.trim().to_string();
                    model
                })
                .collect(),
            created_at: if existing.is_some() {
                String::new()
            } else {
                now.clone()
            },
            updated_at: now,
        };
        self.save_config(&config)?;
        self.sync_provider_to_settings(&config).await?;
        Ok(config)
    }

    pub async fn delete(&self, id: &str) -> Result<(), LlmConfigError> {
        let conn = self.open_connection()?;
        conn.execute("DELETE FROM llm_configs WHERE id = ?1", [id])?;
        let provider_id = id.strip_prefix("llm-").unwrap_or(id);
        self.remove_provider_from_settings(provider_id).await?;
        Ok(())
    }

    pub async fn fetch_models(&self, config_id: &str) -> Result<Vec<LlmModelRef>, LlmConfigError> {
        let mut config = self
            .find_by_id(config_id)?
            .ok_or_else(|| LlmConfigError(format!("config not found: {config_id}")))?;
        let remote_models = list_remote_models(&config)
            .await
            .map_err(|error| LlmConfigError(format!("fetch models from remote: {error}")))?;
        let existing: BTreeMap<String, LlmModelRef> = config
            .models
            .iter()
            .map(|model| (model.name.clone(), model.clone()))
            .collect();
        let merged: Vec<LlmModelRef> = remote_models
            .into_iter()
            .map(|name| {
                let previous = existing.get(&name);
                LlmModelRef {
                    name,
                    enabled: previous.map(|model| model.enabled).unwrap_or(false),
                    protocol_dialect: previous
                        .map(|model| model.protocol_dialect.clone())
                        .unwrap_or_default(),
                }
            })
            .collect();
        config.models = merged.clone();
        config.updated_at = now_rfc3339();
        self.save_config(&config)?;
        self.sync_provider_to_settings(&config).await?;
        Ok(merged)
    }

    pub async fn fetch_models_from_request(
        &self,
        request: UpsertLlmProviderConfigRequest,
    ) -> Result<Vec<LlmModelRef>, LlmConfigError> {
        let config = LlmProviderConfig {
            provider: normalize_protocol(&request.provider).to_string(),
            api_key: request.api_key,
            base_url: request.base_url,
            ..Default::default()
        };
        let remote_models = list_remote_models(&config)
            .await
            .map_err(|error| LlmConfigError(format!("fetch models from remote: {error}")))?;
        Ok(remote_models
            .into_iter()
            .map(|name| LlmModelRef {
                name,
                enabled: true,
                protocol_dialect: String::new(),
            })
            .collect())
    }

    pub async fn sync_all_to_settings(&self) -> Result<(), LlmConfigError> {
        if self.settings.is_none() {
            return Ok(());
        }
        for config in self.load_all()? {
            self.sync_provider_to_settings(&config).await?;
        }
        Ok(())
    }

    pub async fn toggle_model(
        &self,
        config_id: &str,
        model_name: &str,
        enabled: bool,
    ) -> Result<LlmProviderConfig, LlmConfigError> {
        let mut config = self
            .find_by_id(config_id)?
            .ok_or_else(|| LlmConfigError(format!("config not found: {config_id}")))?;
        let Some(model) = config
            .models
            .iter_mut()
            .find(|model| model.name == model_name)
        else {
            return Err(LlmConfigError(format!("model not found: {model_name}")));
        };
        model.enabled = enabled;
        config.updated_at = now_rfc3339();
        self.save_config(&config)?;
        self.sync_provider_to_settings(&config).await?;
        Ok(config)
    }

    pub fn list_models(&self) -> Result<Vec<LlmModel>, LlmConfigError> {
        let configs = self.load_all()?;
        let mut out = vec![];
        for config in configs {
            for model_ref in &config.models {
                if !model_ref.enabled {
                    continue;
                }
                let model_id = format!("{}/{}", config.name, model_ref.name);
                let mut efforts = self.registry.available_efforts(&model_id);
                if efforts.is_empty() {
                    efforts = default_efforts_for_provider(&config.provider);
                }
                out.push(LlmModel {
                    id: model_id.clone(),
                    name: model_ref.name.clone(),
                    provider_id: config.id.clone(),
                    provider: config.provider.clone(),
                    enabled: model_ref.enabled,
                    available_efforts: efforts,
                    vision: self.registry.supports_vision(&model_id),
                    protocol_dialect: resolve_protocol_dialect(&config, &model_ref.name),
                });
            }
        }
        Ok(out)
    }

    async fn sync_provider_to_settings(
        &self,
        config: &LlmProviderConfig,
    ) -> Result<(), LlmConfigError> {
        let Some(store) = &self.settings else {
            return Ok(());
        };
        let provider_id = config.id.strip_prefix("llm-").unwrap_or(&config.id);
        let mut settings = store
            .load("default")
            .await
            .map_err(|error| LlmConfigError(error.to_string()))?;
        if config.provider == "mock" {
            return Ok(());
        }
        let protocol = normalize_protocol(&config.provider);
        settings.providers.insert(
            provider_id.to_string(),
            ProviderSettings {
                base_url: (!config.base_url.is_empty()).then(|| config.base_url.clone()),
                secret_ref: (!config.api_key.is_empty())
                    .then(|| format!("llm_config:{}", config.id)),
                protocol: (!protocol.is_empty()).then(|| protocol.to_string()),
                dialect: (!config.default_protocol_dialect.is_empty())
                    .then(|| config.default_protocol_dialect.clone()),
                upstream_model_id: None,
                auth_style: None,
            },
        );
        let prefix = format!("{provider_id}/");
        settings
            .enabled_models
            .retain(|key| !key.starts_with(&prefix));
        for model in &config.models {
            if model.enabled {
                settings
                    .enabled_models
                    .insert(ModelSettings::key(provider_id, &model.name));
            }
        }
        store
            .save("default", &settings)
            .await
            .map_err(|error| LlmConfigError(error.to_string()))?;
        Ok(())
    }

    async fn remove_provider_from_settings(&self, provider_id: &str) -> Result<(), LlmConfigError> {
        let Some(store) = &self.settings else {
            return Ok(());
        };
        let mut settings = store
            .load("default")
            .await
            .map_err(|error| LlmConfigError(error.to_string()))?;
        settings.providers.remove(provider_id);
        let prefix = format!("{provider_id}/");
        settings
            .enabled_models
            .retain(|key| !key.starts_with(&prefix));
        store
            .save("default", &settings)
            .await
            .map_err(|error| LlmConfigError(error.to_string()))?;
        Ok(())
    }
}

async fn list_remote_models(config: &LlmProviderConfig) -> Result<Vec<String>, LlmConfigError> {
    match normalize_protocol(&config.provider) {
        "mock" => Ok(vec!["mock-gpt-4".into(), "mock-claude".into()]),
        "anthropic" => Err(LlmConfigError(
            "Anthropic API does not expose a model list endpoint; configure models manually via config.yaml".into(),
        )),
        "openai" | "openai_responses" => {
            let base_url = if config.base_url.trim().is_empty() {
                "https://api.openai.com/v1".to_string()
            } else {
                config.base_url.trim().trim_end_matches('/').to_string()
            };
            let url = format!("{base_url}/models");
            let client = reqwest::Client::new();
            let mut request = client.get(&url).header("Content-Type", "application/json");
            if !config.api_key.is_empty() {
                request = request.header("Authorization", format!("Bearer {}", config.api_key));
            }
            let response = request
                .send()
                .await
                .map_err(|error| LlmConfigError(error.to_string()))?;
            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|error| LlmConfigError(error.to_string()))?;
            if status != reqwest::StatusCode::OK {
                return Err(LlmConfigError(format!(
                    "http {}: {}",
                    status.as_u16(),
                    body
                )));
            }
            let value: Value = serde_json::from_str(&body)
                .map_err(|error| LlmConfigError(format!("parse models response: {error}")))?;
            Ok(value
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|model| model.get("id").and_then(Value::as_str))
                .filter(|id| !id.is_empty())
                .map(String::from)
                .collect())
        }
        other => Err(LlmConfigError(format!("unsupported LLM protocol \"{other}\""))),
    }
}

pub fn default_work_home() -> PathBuf {
    if let Ok(home) = std::env::var("WORK_HOME") {
        if !home.is_empty() {
            return PathBuf::from(home);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join(".danmo-work")
}

fn mcp_error_to_api(error: LlmConfigError) -> crate::ApiError {
    crate::ApiError::internal(error.to_string())
}

// ---- REST handlers ----

pub(crate) async fn get_llm_configs(
    State(state): State<crate::AppState>,
) -> Result<Json<Vec<LlmProviderConfig>>, crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    Ok(Json(manager.get_all().map_err(mcp_error_to_api)?))
}

pub(crate) async fn create_llm_config(
    State(state): State<crate::AppState>,
    Json(request): Json<UpsertLlmProviderConfigRequest>,
) -> Result<(StatusCode, Json<LlmProviderConfig>), crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    let config = manager.upsert(request).await.map_err(mcp_error_to_api)?;
    Ok((StatusCode::CREATED, Json(config)))
}

pub(crate) async fn get_llm_config_not_found() -> (StatusCode, &'static str) {
    (StatusCode::NOT_FOUND, "404 page not found")
}

pub(crate) async fn update_llm_config(
    State(state): State<crate::AppState>,
    AxumPath(_id): AxumPath<String>,
    Json(request): Json<UpsertLlmProviderConfigRequest>,
) -> Result<Json<LlmProviderConfig>, crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    manager
        .upsert(request)
        .await
        .map(Json)
        .map_err(mcp_error_to_api)
}

pub(crate) async fn delete_llm_config(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    manager.delete(&id).await.map_err(mcp_error_to_api)?;
    Ok(Json(json!({"status":"ok"})))
}

pub(crate) async fn fetch_llm_models_from_request(
    State(state): State<crate::AppState>,
    Json(request): Json<UpsertLlmProviderConfigRequest>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    let models = manager
        .fetch_models_from_request(request)
        .await
        .map_err(mcp_error_to_api)?;
    Ok(Json(json!({"models": models})))
}

pub(crate) async fn refresh_llm_models(
    State(state): State<crate::AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    let models = manager.fetch_models(&id).await.map_err(mcp_error_to_api)?;
    Ok(Json(json!({"models": models})))
}

#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
pub(crate) struct ToggleLlmModelRequest {
    #[serde(default)]
    #[serde(deserialize_with = "crate::json::null_to_default")]
    enabled: bool,
}

pub(crate) async fn toggle_llm_model(
    State(state): State<crate::AppState>,
    AxumPath((id, model_name)): AxumPath<(String, String)>,
    Json(request): Json<ToggleLlmModelRequest>,
) -> Result<Json<LlmProviderConfig>, crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    manager
        .toggle_model(&id, &model_name, request.enabled)
        .await
        .map(Json)
        .map_err(mcp_error_to_api)
}

pub(crate) async fn list_llm_models(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::llm_config_manager(&state)?;
    let models = manager.list_models().map_err(mcp_error_to_api)?;
    if models.is_empty() {
        return Ok(Json(Value::Null));
    }
    serde_json::to_value(models)
        .map(Json)
        .map_err(|error| mcp_error_to_api(error.into()))
}

pub(crate) async fn get_llm_presets(
    State(state): State<crate::AppState>,
) -> Result<Json<Vec<LlmProviderPreset>>, crate::ApiError> {
    let manager = crate::config_manager(&state)?;
    Ok(Json(manager.llm_presets().map_err(mcp_error_to_api)?))
}

pub(crate) async fn get_model_configs(
    State(state): State<crate::AppState>,
) -> Result<Json<ModelConfigsResponse>, crate::ApiError> {
    let manager = crate::config_manager(&state)?;
    Ok(Json(manager.get_model_configs()))
}

pub(crate) async fn update_model_configs(
    State(state): State<crate::AppState>,
    Json(models): Json<Vec<ModelConfig>>,
) -> Result<Json<ModelConfigsResponse>, crate::ApiError> {
    let manager = crate::config_manager(&state)?;
    let updated = manager.update_model_configs(models).map_err(|error| {
        if error.to_string().starts_with("model name required") {
            crate::ApiError::new(StatusCode::BAD_REQUEST, error.to_string())
        } else {
            mcp_error_to_api(error)
        }
    })?;
    crate::sync_runtime_settings(&state, &manager);
    Ok(Json(updated))
}

pub(crate) async fn refresh_model_configs_handler(
    State(state): State<crate::AppState>,
) -> Result<Json<ModelConfigsResponse>, crate::ApiError> {
    let manager = crate::config_manager(&state)?;
    let updated = manager.refresh_model_configs().map_err(mcp_error_to_api)?;
    crate::sync_runtime_settings(&state, &manager);
    Ok(Json(updated))
}

pub(crate) async fn list_protocol_dialects() -> Json<Vec<ProtocolDialectInfo>> {
    Json(protocol_dialect_infos())
}

pub(crate) async fn get_search_config(
    State(state): State<crate::AppState>,
) -> Result<Json<SearchConfig>, crate::ApiError> {
    let manager = crate::config_manager(&state)?;
    Ok(Json(manager.get_search_config().map_err(mcp_error_to_api)?))
}

pub(crate) async fn update_search_config(
    State(state): State<crate::AppState>,
    Json(request): Json<SearchConfig>,
) -> Result<Json<SearchConfig>, crate::ApiError> {
    let manager = crate::config_manager(&state)?;
    manager
        .update_search_config(request)
        .map(Json)
        .map_err(mcp_error_to_api)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_models_and_refresh_match_go_catalog() {
        let defaults = default_model_configs();
        assert!(defaults.len() > 40);
        let mut custom = vec![
            ModelConfig {
                model: "gpt-5.6".into(),
                context_window: 1,
                max_output: 2,
                vision: false,
                ..Default::default()
            },
            ModelConfig {
                model: "my-custom".into(),
                context_window: 999,
                ..Default::default()
            },
        ];
        assert!(model_configs_diverged_from_builtin(&custom));
        custom = refresh_model_configs(&custom, &defaults);
        assert_eq!(
            custom
                .iter()
                .find(|m| m.model == "gpt-5.6")
                .unwrap()
                .context_window,
            1050000
        );
        assert!(custom.iter().any(|m| m.model == "my-custom"));
        assert!(!model_configs_diverged_from_builtin(&custom));
    }

    #[test]
    fn config_manager_round_trips_models_search_presets_and_dialects() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.yaml");
        std::fs::write(
            &path,
            "runtime:\n  auto_approve: true\nllm:\n  providers:\n  - id: deepseek\n    name: Custom DeepSeek\n    provider: local\n    base_url: https://example.com/v1\n",
        )
        .unwrap();
        let manager = ConfigManager::open(&path).unwrap();
        let presets = manager.llm_presets().unwrap();
        let deepseek = presets.iter().find(|p| p.id == "deepseek").unwrap();
        assert_eq!(deepseek.name, "Custom DeepSeek");
        assert_eq!(deepseek.provider, "openai");
        assert_eq!(deepseek.base_url, "https://example.com/v1");
        assert_eq!(deepseek.default_protocol_dialect, "deepseek");
        assert!(presets.iter().any(|p| p.id == "openai"));
        let configs = manager.get_model_configs();
        assert!(!configs.models.is_empty());
        assert!(!configs.catalog_diverged);
        let updated = manager
            .update_model_configs(vec![ModelConfig {
                model: "gpt-5.6".into(),
                context_window: 42,
                ..Default::default()
            }])
            .unwrap();
        assert_eq!(updated.models[0].context_window, 42);
        assert!(updated.catalog_diverged);
        let refreshed = manager.refresh_model_configs().unwrap();
        assert_eq!(
            refreshed
                .models
                .iter()
                .find(|m| m.model == "gpt-5.6")
                .unwrap()
                .context_window,
            1050000
        );
        assert!(!refreshed.catalog_diverged);
        let yaml = std::fs::read_to_string(&path).unwrap();
        assert!(yaml.contains("auto_approve: true"));
        assert!(yaml.contains("models:"));
        let search = manager
            .update_search_config(SearchConfig {
                provider: "tavily".into(),
                api_key: "key".into(),
                timeout_ms: 1000,
                max_results: 3,
                html_fallback: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(search.provider, "tavily");
        let loaded = ConfigManager::open(&path)
            .unwrap()
            .get_search_config()
            .unwrap();
        assert_eq!(loaded.provider, "tavily");
        assert_eq!(loaded.api_key, "key");
        assert_eq!(loaded.html_fallback, Some(false));
        let dialects = protocol_dialect_infos();
        assert!(dialects.iter().any(|d| d.id == "kimi_k3" && d.always_on));
    }

    #[tokio::test]
    async fn llm_configs_crud_models_fetch_toggle_and_settings_sync() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("work.db");
        let settings_store =
            Arc::new(FileModelSettingsStore::new(temp.path().join("settings")).unwrap());
        let manager = LlmConfigManager::open(
            &db,
            ModelConfigRegistry::new(default_model_configs()),
            Some(settings_store.clone()),
        )
        .unwrap();
        let created = manager
            .upsert(UpsertLlmProviderConfigRequest {
                provider: "local".into(),
                name: "deepseek".into(),
                api_key: "secret-key".into(),
                base_url: "https://api.deepseek.com/v1".into(),
                default_protocol_dialect: "deepseek".into(),
                models: vec![
                    LlmModelRef {
                        name: "deepseek-chat".into(),
                        enabled: true,
                        protocol_dialect: String::new(),
                    },
                    LlmModelRef {
                        name: "deepseek-reasoner".into(),
                        enabled: false,
                        protocol_dialect: "deepseek".into(),
                    },
                ],
            })
            .await
            .unwrap();
        assert_eq!(created.id, "llm-deepseek");
        assert_eq!(created.provider, "openai");
        assert!(!created.created_at.is_empty());
        let all = manager.get_all().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].api_key, "secret-key");
        let models = manager.list_models().unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "deepseek/deepseek-chat");
        assert_eq!(models[0].protocol_dialect, "deepseek");
        assert_eq!(models[0].available_efforts[0], "off");
        assert!(models[0].available_efforts.contains(&"high".to_string()));
        let toggled = manager
            .toggle_model("llm-deepseek", "deepseek-reasoner", true)
            .await
            .unwrap();
        assert!(toggled.models[1].enabled);
        assert_eq!(manager.list_models().unwrap().len(), 2);
        let settings = settings_store.load("default").await.unwrap();
        assert_eq!(
            settings.providers["deepseek"].secret_ref.as_deref(),
            Some("llm_config:llm-deepseek")
        );
        assert_eq!(
            settings.providers["deepseek"].dialect.as_deref(),
            Some("deepseek")
        );
        assert!(settings.enabled_models.contains("deepseek/deepseek-chat"));
        let mock = manager
            .fetch_models_from_request(UpsertLlmProviderConfigRequest {
                provider: "mock".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(mock.len(), 2);
        assert!(mock.iter().all(|model| model.enabled));
        let anthropic = manager
            .fetch_models_from_request(UpsertLlmProviderConfigRequest {
                provider: "anthropic".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(anthropic
            .to_string()
            .contains("does not expose a model list"));
        manager.delete("llm-deepseek").await.unwrap();
        assert!(manager.get_all().unwrap().is_empty());
        let settings = settings_store.load("default").await.unwrap();
        assert!(!settings.providers.contains_key("deepseek"));
        assert!(!settings
            .enabled_models
            .iter()
            .any(|key| key.starts_with("deepseek/")));
        assert_eq!(json!({"status":"ok"})["status"], "ok");
    }

    #[tokio::test]
    async fn sync_all_to_settings_hydrates_existing_work_db_configs() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("work.db");
        let registry = || ModelConfigRegistry::new(default_model_configs());
        let seed = LlmConfigManager::open(&db, registry(), None).unwrap();
        seed.upsert(UpsertLlmProviderConfigRequest {
            provider: "openai".into(),
            name: "deepseek".into(),
            api_key: "secret-key".into(),
            base_url: "https://api.deepseek.com".into(),
            default_protocol_dialect: "deepseek".into(),
            models: vec![
                LlmModelRef {
                    name: "deepseek-flash".into(),
                    enabled: true,
                    protocol_dialect: String::new(),
                },
                LlmModelRef {
                    name: "deepseek-v4-pro".into(),
                    enabled: false,
                    protocol_dialect: String::new(),
                },
            ],
        })
        .await
        .unwrap();
        let settings_store =
            Arc::new(FileModelSettingsStore::new(temp.path().join("settings")).unwrap());
        let reopened =
            LlmConfigManager::open(&db, registry(), Some(settings_store.clone())).unwrap();
        let before = settings_store.load("default").await.unwrap();
        assert!(before.providers.is_empty());
        reopened.sync_all_to_settings().await.unwrap();
        let after = settings_store.load("default").await.unwrap();
        assert_eq!(
            after.providers["deepseek"].secret_ref.as_deref(),
            Some("llm_config:llm-deepseek")
        );
        assert_eq!(
            after.providers["deepseek"].base_url.as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(
            after.providers["deepseek"].dialect.as_deref(),
            Some("deepseek")
        );
        assert!(after.enabled_models.contains("deepseek/deepseek-flash"));
        assert!(!after.enabled_models.contains("deepseek/deepseek-v4-pro"));
    }

    #[tokio::test]
    async fn llm_config_and_model_config_rest_endpoints_round_trip() {
        use axum::body::Body;
        use tower::ServiceExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let config_path = temp.path().join("config.yaml");
        let catalog = Arc::new(
            agent_catalog::Catalog::with_base_url(data.join("catalog"), None, "http://localhost:1")
                .unwrap(),
        );
        let settings = Arc::new(agent_settings::ModelSettingsManager::new(
            Arc::new(agent_settings::FileModelSettingsStore::new(data.join("settings")).unwrap()),
            catalog.clone(),
        ));
        let config_manager = ConfigManager::open(&config_path).unwrap();
        let settings_store = Arc::new(FileModelSettingsStore::new(data.join("settings")).unwrap());
        let llm_configs = LlmConfigManager::open(
            data.join("work.db"),
            config_manager.registry(),
            Some(settings_store),
        )
        .unwrap();
        let app = crate::AppState::local(catalog, settings)
            .with_config_manager(config_manager)
            .with_llm_config_manager(llm_configs)
            .router();
        let call = |method: &str, uri: &str, body: Option<Value>| {
            let app = app.clone();
            let method = method.to_string();
            let uri = uri.to_string();
            async move {
                let mut builder = axum::http::Request::builder()
                    .method(method.as_str())
                    .uri(uri);
                let body = if let Some(body) = body {
                    builder = builder.header("content-type", "application/json");
                    Body::from(body.to_string())
                } else {
                    Body::empty()
                };
                app.oneshot(builder.body(body).unwrap()).await.unwrap()
            }
        };
        let response = call(
            "POST",
            "/api/v1/llm/configs",
            Some(json!({
                "provider":"local",
                "name":"deepseek",
                "apiKey":"secret",
                "baseUrl":"https://api.deepseek.com/v1",
                "defaultProtocolDialect":"deepseek",
                "models":[{"name":"deepseek-chat","enabled":true},{"name":"deepseek-reasoner","enabled":false}]
            })),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let created: LlmProviderConfig = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(created.id, "llm-deepseek");
        let response = call("GET", "/api/v1/llm/configs", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let configs: Vec<LlmProviderConfig> = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(configs.len(), 1);
        let response = call(
            "PATCH",
            "/api/v1/llm/configs/llm-deepseek/models/deepseek-reasoner",
            Some(json!({"enabled":true})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = call("GET", "/api/v1/llm/models", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let models: Vec<LlmModel> = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(models.len(), 2);
        let response = call(
            "POST",
            "/api/v1/llm/configs/fetch-models",
            Some(json!({"provider":"mock"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let fetched: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fetched["models"].as_array().unwrap().len(), 2);
        let response = call("GET", "/api/v1/llm/presets", None).await;
        let presets: Vec<LlmProviderPreset> = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!presets.iter().any(|preset| preset.id == "github"));
        assert!(presets.iter().any(|preset| preset.id == "openai"));
        let response = call("GET", "/api/v1/search/config", None).await;
        let search: SearchConfig = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(search.provider, "duckduckgo");
        let response = call(
            "PUT",
            "/api/v1/search/config",
            Some(json!({"provider":"tavily","apiKey":"key","timeoutMs":1000,"maxResults":3,"htmlFallback":false})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = call("GET", "/api/v1/protocol-dialects", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let dialects: Vec<ProtocolDialectInfo> = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(dialects.len(), 10);
        let response = call("GET", "/api/v1/model-configs", None).await;
        let model_configs: ModelConfigsResponse = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!model_configs.catalog_diverged);
        let response = call(
            "PUT",
            "/api/v1/model-configs",
            Some(json!([{"model":"gpt-5.6","context_window":1}])),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let updated: ModelConfigsResponse = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(updated.catalog_diverged);
        let response = call("POST", "/api/v1/model-configs/refresh", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = call("DELETE", "/api/v1/llm/configs/llm-deepseek", None).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
}
