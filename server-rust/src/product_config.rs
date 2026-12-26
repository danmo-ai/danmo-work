use std::path::{Path, PathBuf};

use crate::json::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct ProductConfigError(pub String);

impl From<rusqlite::Error> for ProductConfigError {
    fn from(error: rusqlite::Error) -> Self {
        Self(error.to_string())
    }
}
impl From<std::io::Error> for ProductConfigError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}
impl From<serde_json::Error> for ProductConfigError {
    fn from(error: serde_json::Error) -> Self {
        Self(error.to_string())
    }
}
impl From<serde_yaml::Error> for ProductConfigError {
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

// ---- ConfigManager ----

#[derive(Clone)]
pub struct ConfigManager {
    path: PathBuf,
}

impl ConfigManager {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ProductConfigError> {
        let path = path.into();
        let manager = Self { path };
        Ok(manager)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_root(&self) -> Result<serde_yaml::Mapping, ProductConfigError> {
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

    fn write_root(&self, root: &serde_yaml::Mapping) -> Result<(), ProductConfigError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_yaml::to_string(root)?;
        std::fs::write(&self.path, text)?;
        Ok(())
    }

    pub fn get_search_config(&self) -> Result<SearchConfig, ProductConfigError> {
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
    ) -> Result<SearchConfig, ProductConfigError> {
        if config.provider.is_empty() {
            return Err(ProductConfigError("provider required".into()));
        }
        if !is_valid_search_provider(&config.provider) {
            return Err(ProductConfigError(format!(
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
}

impl ConfigManager {
    pub fn get_config(&self) -> Result<Value, ProductConfigError> {
        let root = self.read_root()?;
        let defaults = self.default_config_json();
        let mut result = defaults.clone();
        let mut root_json = yaml_mapping_to_snake_camel(&root);
        if let Some(object) = root_json.as_object_mut() {
            object.remove("llm");
            object.remove("search");
        }
        merge_json(&mut result, &root_json);
        apply_load_postprocessing(&mut result, &defaults);
        result["search"] = serde_json::to_value(self.get_search_config()?)?;
        apply_env_overrides(&mut result);
        Ok(result)
    }

    pub(crate) fn zero_config_section(&self, section: &str) -> Option<Value> {
        let mut value = self.default_config_json().get(section)?.clone();
        zero_json_value(&mut value);
        Some(value)
    }

    pub(crate) fn update_api_config(&self, patch: &Value) -> Result<Value, ProductConfigError> {
        self.update_config_inner(patch, true)
    }

    pub fn runtime_config(&self) -> Result<Value, ProductConfigError> {
        Ok(self
            .get_config()?
            .get("runtime")
            .cloned()
            .unwrap_or_else(|| json!({})))
    }

    pub fn update_config(&self, patch: &Value) -> Result<Value, ProductConfigError> {
        self.update_config_inner(patch, false)
    }

    fn update_config_inner(
        &self,
        patch: &Value,
        replace_sections: bool,
    ) -> Result<Value, ProductConfigError> {
        let patch = patch
            .as_object()
            .ok_or_else(|| ProductConfigError("config update must be an object".into()))?;
        let mut root = self.read_root()?;
        for (key, value) in patch {
            match key.as_str() {
                "search" => {
                    let config: SearchConfig = serde_json::from_value(value.clone())?;
                    if config.provider.is_empty() {
                        return Err(ProductConfigError("search provider required".into()));
                    }
                    if !is_valid_search_provider(&config.provider) {
                        return Err(ProductConfigError(format!(
                            "invalid search provider: {}",
                            config.provider
                        )));
                    }
                    let mapping = search_config_yaml(&config);
                    root.insert("search".into(), serde_yaml::Value::Mapping(mapping));
                }
                "llm" => {
                    return Err(ProductConfigError(
                        "legacy llm config is removed; use /api/v1/model-providers".into(),
                    ));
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
                "tools": {"maxOutputChars": 32768},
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
                    "triggerRatio": 0.80,
                    "lowWaterRatio": 0.50,
                    "cutTokens": 20000,
                    "afterTurnRatio": 0.65,
                    "targetRatio": 0.30, "maxSummaryTokens":6000,
                    "toolTruncate": 4096,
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

fn apply_load_postprocessing(result: &mut Value, defaults: &Value) {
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

pub fn default_work_home() -> PathBuf {
    if let Ok(home) = std::env::var("WORK_HOME") {
        if !home.is_empty() {
            return PathBuf::from(home);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join(".danmo-work")
}

fn mcp_error_to_api(error: ProductConfigError) -> crate::ApiError {
    crate::ApiError::internal(error.to_string())
}

// ---- REST handlers ----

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

    #[test]
    fn search_config_round_trip_and_legacy_product_config_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let manager = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        manager
            .update_search_config(SearchConfig {
                provider: "bing".into(),
                timeout_ms: 5000,
                max_results: 8,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(manager.get_search_config().unwrap().provider, "bing");
        let error = manager
            .update_config(&json!({"llm":{"models":[]}}))
            .unwrap_err();
        assert!(error.to_string().contains("model-providers"));
    }
}
