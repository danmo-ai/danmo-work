use crate::json::Json;
use axum::extract::State;
use serde_json::{json, Value};

pub(crate) async fn get_config(
    State(state): State<crate::AppState>,
) -> Result<Json<Value>, crate::ApiError> {
    let manager = crate::config_manager(&state)?;
    Ok(Json(manager.get_config().map_err(|error| {
        crate::ApiError::internal(error.to_string())
    })?))
}

pub(crate) async fn update_config(
    State(state): State<crate::AppState>,
    Json(patch): Json<Value>,
) -> Result<Json<Value>, crate::ApiError> {
    if !patch.is_object() {
        let kind = crate::json::go_value_kind(&patch);
        return Err(crate::ApiError::new(
            axum::http::StatusCode::BAD_REQUEST,
            format!("json: cannot unmarshal {kind} into Go value of type domain.UpdateConfigFileRequest"),
        ));
    }
    let sanitized = crate::config_schema::sanitize_update_config(&patch)
        .map_err(|message| crate::ApiError::new(axum::http::StatusCode::BAD_REQUEST, message))?;
    let manager = crate::config_manager(&state)?;
    let Some(sanitized_object) = sanitized.as_object() else {
        return Err(crate::ApiError::internal(
            "config request shape changed after validation".into(),
        ));
    };
    let existing_rules = manager
        .get_config()
        .ok()
        .and_then(|value| value.pointer("/runtime/permissionRules").cloned())
        .filter(|rules| rules.as_array().is_some_and(|items| !items.is_empty()));
    let mut effective = serde_json::Map::new();
    let mut raw_sections = serde_json::Map::new();
    let mut llm_patch: Option<Value> = None;
    for (key, value) in sanitized_object {
        if key == "search" {
            effective.insert(key.clone(), value.clone());
            if let Ok(search_config) =
                serde_json::from_value::<crate::llm_config::SearchConfig>(value.clone())
            {
                if let Ok(raw_search) = serde_json::to_value(search_config) {
                    raw_sections.insert(key.clone(), raw_search);
                }
            }
            continue;
        }
        if key == "llm" {
            effective.insert(key.clone(), value.clone());
            llm_patch = Some(value.clone());
            continue;
        }
        let mut section = manager
            .zero_config_section(key)
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        merge_config_value(&mut section, value);
        let mut raw_section = section.clone();
        if key == "runtime" && raw_section.get("permissionRules").is_none() {
            if let Some(rules) = existing_rules.as_ref() {
                if let Some(object) = raw_section.as_object_mut() {
                    object.insert("permissionRules".into(), rules.clone());
                }
            }
        }
        raw_sections.insert(key.clone(), raw_section);
        effective.insert(key.clone(), section);
    }
    let mut updated = manager
        .update_api_config(&Value::Object(effective))
        .map_err(|error| crate::ApiError::internal(error.to_string()))?;
    if let Some(object) = updated.as_object_mut() {
        for (key, value) in raw_sections {
            object.insert(key, value);
        }
        if let Some(providers) = llm_patch
            .as_ref()
            .and_then(|patch| patch.get("providers"))
            .cloned()
        {
            if let Ok(typed) =
                serde_json::from_value::<Vec<crate::llm_config::LlmProviderPreset>>(providers)
            {
                if let Ok(raw_providers) = serde_json::to_value(typed) {
                    if let Some(llm) = object.get_mut("llm").and_then(Value::as_object_mut) {
                        llm.insert("providers".into(), raw_providers);
                    }
                }
            }
        }
    }
    crate::sync_runtime_settings(&state, &manager);
    Ok(Json(updated))
}

fn merge_config_value(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                if let Some(existing) = base.get_mut(key) {
                    merge_config_value(existing, value);
                } else {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
        (base, overlay) => *base = overlay.clone(),
    }
}

fn model_generation_params(
    registry: &crate::llm_config::ModelConfigRegistry,
) -> Vec<agent_runtime::ModelGenerationParams> {
    registry
        .all()
        .into_iter()
        .filter(|model| !model.model.is_empty())
        .map(|model| agent_runtime::ModelGenerationParams {
            model: model.model,
            max_tokens: (model.max_output > 0).then_some(model.max_output as u64),
            temperature: (model.temperature != 0.0).then_some(model.temperature),
            top_p: (model.top_p != 0.0).then_some(model.top_p),
            frequency_penalty: (model.frequency_penalty != 0.0).then_some(model.frequency_penalty),
            presence_penalty: (model.presence_penalty != 0.0).then_some(model.presence_penalty),
            stop: (!model.stop.is_empty()).then_some(model.stop),
        })
        .collect()
}

fn model_context_limits(
    registry: &crate::llm_config::ModelConfigRegistry,
) -> Vec<agent_runtime::ModelContextLimit> {
    registry
        .all()
        .into_iter()
        .filter(|model| !model.model.is_empty())
        .map(|model| agent_runtime::ModelContextLimit {
            model: model.model,
            context_window: model.context_window.max(0) as u64,
            max_output_tokens: model.max_output.max(0) as u64,
        })
        .collect()
}

pub fn run_config_from_manager(
    manager: &crate::llm_config::ConfigManager,
) -> agent_runtime::RunConfig {
    let runtime = manager.runtime_config().unwrap_or_else(|_| json!({}));
    let auto_approve = runtime
        .get("autoApprove")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let permission_mode = runtime
        .get("permissionMode")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("interactive")
        .to_owned();
    let mut config = agent_runtime::RunConfig {
        interactive_permissions: true,
        auto_approve,
        permission_mode,
        ..Default::default()
    };
    if let Some(value) = runtime
        .pointer("/turn/doomLoopThreshold")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.doom_loop_threshold = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/turn/maxStepsDefault")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.max_steps = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/turn/maxLLMFailures")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.max_llm_failures = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/tools/maxOutputChars")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.max_tool_output_chars = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/compaction/enabled")
        .and_then(Value::as_bool)
    {
        config.compaction_enabled = value;
    }
    if let Some(value) = runtime
        .pointer("/compaction/triggerRatio")
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
    {
        config.compaction_trigger_ratio = value;
    }
    if let Some(value) = runtime
        .pointer("/compaction/lowWaterRatio")
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
    {
        config.compaction_low_water_ratio = value;
    }
    if let Some(value) = runtime
        .pointer("/compaction/toolTruncate")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.tool_truncate_chars = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/compaction/keepRecentToolSteps")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.keep_recent_tool_steps = value as usize;
    }
    config.model_limits = model_context_limits(&manager.registry());
    config.model_generation = model_generation_params(&manager.registry());
    config
}

pub fn runtime_environment_prompt(manager: Option<&crate::llm_config::ConfigManager>) -> String {
    let status = manager
        .and_then(|manager| crate::sandbox::status_value(manager).ok())
        .unwrap_or(Value::Null);
    let os_name = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let os_label = match os_name {
        "darwin" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    let separator = if os_name == "windows" { "\\" } else { "/" };
    let shell = status
        .get("shell")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("sh");
    let mut out = String::from("<runtime-environment>\n");
    out.push_str(&format!("OS: {os_name} ({os_label})\n"));
    out.push_str(&format!("Path separator: {separator}\n"));
    out.push_str(&format!("Shell: {shell}\n"));
    if let Some(shell_path) = status
        .get("shellPath")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        out.push_str(&format!("Shell path: {shell_path}\n"));
    }
    if let Some(backend) = status
        .get("backend")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        out.push_str(&format!("Sandbox backend: {backend}\n"));
    }
    if shell.starts_with("bash") {
        out.push_str("Note: exec_shell invokes the Shell above under the OS sandbox when enabled (workspace-write by default). Prefer POSIX shell syntax. Avoid cmd.exe builtins unless necessary.\n");
    } else {
        out.push_str("Note: exec_shell runs under the OS sandbox when enabled (workspace-write by default).\n");
    }
    out.push_str("</runtime-environment>");
    out
}

pub fn session_compaction_config_from_manager(
    manager: &crate::llm_config::ConfigManager,
) -> crate::product::SessionCompactionConfig {
    let runtime = manager.runtime_config().unwrap_or_else(|_| json!({}));
    let mut config = crate::product::SessionCompactionConfig::default();
    if let Some(value) = runtime
        .pointer("/compaction/enabled")
        .and_then(Value::as_bool)
    {
        config.enabled = value;
    }
    if let Some(value) = runtime.pointer("/compaction/model").and_then(Value::as_str) {
        config.model = value.to_string();
    }
    if let Some(value) = runtime
        .pointer("/compaction/triggerRatio")
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
    {
        config.trigger_ratio = value;
    }
    if let Some(value) = runtime
        .pointer("/compaction/cutTokens")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.cut_tokens = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/compaction/turnInterval")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.turn_interval = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/compaction/subInterval")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.sub_interval = value as usize;
    }
    if let Some(value) = runtime
        .pointer("/compaction/toolTruncate")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        config.tool_truncate = value as usize;
    }
    config.model_limits = model_context_limits(&manager.registry());
    config
}

pub(crate) fn remote_status_from_config(config: &Value) -> Value {
    let remote = config.get("remote").cloned().unwrap_or_else(|| json!({}));
    let enabled = remote
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let hub_url = remote.get("hubUrl").and_then(Value::as_str).unwrap_or("");
    let local_base = remote
        .get("localBase")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("http://127.0.0.1:7801");
    let tls_insecure = remote
        .get("tlsInsecure")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    json!({
        "enabled": enabled,
        "connected": false,
        "hubUrl": hub_url,
        "localBase": local_base,
        "tlsInsecure": tls_insecure,
        "lastError": if enabled { "remote connector not started" } else { "" }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;
    use std::sync::Arc;
    use tower::ServiceExt;

    fn test_app(temp: &tempfile::TempDir) -> axum::Router {
        let data = temp.path().join("data");
        let catalog = Arc::new(
            agent_catalog::Catalog::with_base_url(data.join("catalog"), None, "http://localhost:1")
                .unwrap(),
        );
        let settings = Arc::new(agent_settings::ModelSettingsManager::new(
            Arc::new(agent_settings::FileModelSettingsStore::new(data.join("settings")).unwrap()),
            catalog.clone(),
        ));
        let config =
            crate::llm_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        crate::AppState::local(catalog, settings)
            .with_config_manager(config)
            .router()
    }

    #[tokio::test]
    async fn config_and_runtime_status_endpoints_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let app = test_app(&temp);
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
        let response = call("GET", "/api/v1/config", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let config: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(config["runtime"]["turn"]["maxStepsDefault"], 200);
        assert_eq!(config["runtime"]["turn"]["maxLLMFailures"], 3);
        assert_eq!(config["runtime"]["sandbox"]["mode"], "workspace-write");
        assert_eq!(config["llm"]["providers"][0]["id"], "openai");
        assert!(!config["llm"]["models"].as_array().unwrap().is_empty());
        assert_eq!(config["market"]["sources"][0]["id"], "official-github");

        let response = call(
            "PUT",
            "/api/v1/config",
            Some(json!({
                "runtime": {
                    "autoApprove": true,
                    "permissionMode": "auto",
                    "turn": {"maxStepsDefault": 77, "maxLLMFailures": 5},
                    "sandbox": {"enabled": true, "mode": "read-only", "network": "allowlist", "allowlistDomains": ["example.com"]},
                    "browser": {"enabled": false}
                }
            })),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let updated: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(updated["runtime"]["autoApprove"], true);
        assert_eq!(updated["runtime"]["permissionMode"], "auto");
        assert_eq!(updated["runtime"]["turn"]["maxStepsDefault"], 77);
        assert_eq!(updated["runtime"]["turn"]["maxLLMFailures"], 5);
        assert_eq!(updated["runtime"]["sandbox"]["mode"], "read-only");
        let saved = std::fs::read_to_string(temp.path().join("config.yaml")).unwrap();
        assert!(saved.contains("auto_approve: true"), "{saved}");
        assert!(saved.contains("permission_mode: auto"), "{saved}");
        assert!(saved.contains("max_llm_failures: 5"), "{saved}");
        assert!(saved.contains("allowlist_domains:"), "{saved}");

        let response = call("GET", "/api/v1/sandbox/status", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let sandbox: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(sandbox["enabled"], true);
        assert_eq!(sandbox["mode"], "read-only");
        assert_eq!(sandbox["network"], "allowlist");
        assert_eq!(sandbox["allowlistActive"], true);
        assert!(sandbox["allowlistProxy"]
            .as_str()
            .is_some_and(|proxy| proxy.starts_with("127.0.0.1:")));
        assert!(sandbox["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "allowlist-proxy"));
        let response = call("GET", "/api/v1/environment/status", None).await;
        let environment: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(environment["backend"], "local");
        let response = call("GET", "/api/v1/browser/status", None).await;
        let browser: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(browser["enabled"], false);
        assert_eq!(browser["available"], false);
        let response = call("GET", "/api/v1/computer/status", None).await;
        let computer: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(computer["enabled"], false);

        let response = call("GET", "/api/v1/remote/status", None).await;
        let remote: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(remote["enabled"], false);
        let response = call(
            "PUT",
            "/api/v1/remote",
            Some(json!({"enabled": true, "hubUrl": ""})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = call(
            "PUT",
            "/api/v1/remote",
            Some(json!({"enabled": false, "hubUrl": "https://hub.example.com", "localBase": "http://127.0.0.1:7801", "tlsInsecure": true})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let remote: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(remote["hubUrl"], "https://hub.example.com");
        assert_eq!(remote["tlsInsecure"], true);
    }

    #[test]
    fn runtime_config_builders_match_go_defaults_and_custom_values() {
        let temp = tempfile::tempdir().unwrap();
        let manager =
            crate::llm_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let default_run = super::run_config_from_manager(&manager);
        assert!(default_run.interactive_permissions);
        assert_eq!(default_run.permission_mode, "interactive");
        assert!(default_run.compaction_enabled);
        assert_eq!(default_run.max_steps, 200);
        assert_eq!(default_run.max_llm_failures, 3);
        assert_eq!(default_run.max_tool_output_chars, 50_000);
        assert_eq!(default_run.tool_truncate_chars, 8192);
        assert_eq!(default_run.keep_recent_tool_steps, 3);
        assert!(!default_run.model_limits.is_empty());
        let gpt4o = default_run
            .model_generation
            .iter()
            .find(|params| params.model == "gpt-4o")
            .unwrap();
        assert_eq!(gpt4o.max_tokens, Some(16384));
        let default_session = super::session_compaction_config_from_manager(&manager);
        assert!(default_session.enabled);
        assert_eq!(default_session.cut_tokens, 16_000);
        assert_eq!(default_session.turn_interval, 6);
        assert_eq!(default_session.sub_interval, 4);
        assert_eq!(default_session.tool_truncate, 8192);
        assert!(!default_session.model_limits.is_empty());

        manager
            .update_config(&json!({
                "runtime": {
                    "autoApprove": true,
                    "permissionMode": "auto",
                    "turn": {"doomLoopThreshold": 4, "maxStepsDefault": 9, "maxLLMFailures": 2},
                    "tools": {"maxOutputChars": 1234},
                    "compaction": {
                        "enabled": true,
                        "model": "summary-x",
                        "triggerRatio": 0.7,
                        "lowWaterRatio": 0.3,
                        "cutTokens": 500,
                        "turnInterval": 2,
                        "subInterval": 1,
                        "toolTruncate": 321,
                        "keepRecentToolSteps": 5
                    }
                },
                "llm": {
                    "models": [
                        {"model": "deepseek-v4-flash", "context_window": 1000000, "max_output": 384000}
                    ]
                }
            }))
            .unwrap();
        let run = super::run_config_from_manager(&manager);
        assert!(run.auto_approve);
        assert_eq!(run.permission_mode, "auto");
        assert_eq!(run.doom_loop_threshold, 4);
        assert_eq!(run.max_steps, 9);
        assert_eq!(run.max_llm_failures, 2);
        assert_eq!(run.max_tool_output_chars, 1234);
        assert_eq!(run.compaction_trigger_ratio, 0.7);
        assert_eq!(run.compaction_low_water_ratio, 0.3);
        assert_eq!(run.tool_truncate_chars, 321);
        assert_eq!(run.keep_recent_tool_steps, 5);
        let limit = run
            .model_limits
            .iter()
            .find(|limit| limit.model == "deepseek-v4-flash")
            .unwrap();
        let generation = run
            .model_generation
            .iter()
            .find(|params| params.model == "deepseek-v4-flash")
            .unwrap();
        assert_eq!(generation.max_tokens, Some(384000));
        assert_eq!(limit.context_window, 1_000_000);
        assert_eq!(limit.max_output_tokens, 384_000);
        let session = super::session_compaction_config_from_manager(&manager);
        assert_eq!(session.model, "summary-x");
        assert_eq!(session.trigger_ratio, 0.7);
        assert_eq!(session.cut_tokens, 500);
        assert_eq!(session.turn_interval, 2);
        assert_eq!(session.sub_interval, 1);
        assert_eq!(session.tool_truncate, 321);
        let limit = session
            .model_limits
            .iter()
            .find(|limit| limit.model == "deepseek-v4-flash")
            .unwrap();
        assert_eq!(limit.context_window, 1_000_000);
        assert_eq!(limit.max_output_tokens, 384_000);
    }

    #[tokio::test]
    async fn sync_runtime_settings_updates_live_agent_and_product_compaction() {
        struct Factory;
        #[async_trait::async_trait]
        impl danmo_agent::RunProviderFactory for Factory {
            async fn provider_for(
                &self,
                _run: &agent_core::SubmitRun,
                _snapshot: Option<&Value>,
            ) -> Result<danmo_agent::ProviderPreparation, danmo_agent::AgentError> {
                Err(danmo_agent::AgentError::Provider("not used".into()))
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let catalog = Arc::new(
            agent_catalog::Catalog::with_base_url(data.join("catalog"), None, "http://localhost:1")
                .unwrap(),
        );
        let settings = Arc::new(agent_settings::ModelSettingsManager::new(
            Arc::new(agent_settings::FileModelSettingsStore::new(data.join("settings")).unwrap()),
            catalog.clone(),
        ));
        let manager =
            crate::llm_config::ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let agent = danmo_agent::EmbeddedAgent::new(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
        );
        let store = Arc::new(crate::product::ProductStore::in_memory().unwrap());
        let products = crate::product::ProductManager::new(store, agent.clone())
            .with_compaction(crate::product::SessionCompactionConfig::default());
        let state = crate::AppState::local(catalog, settings)
            .with_embedded_agent(agent.clone())
            .with_product_manager(products.clone())
            .with_config_manager(manager.clone());
        manager
            .update_config(&json!({
                "runtime": {
                    "turn": {"maxStepsDefault": 42},
                    "compaction": {"model": "summary-live", "triggerRatio": 0.6}
                }
            }))
            .unwrap();
        crate::sync_runtime_settings(&state, &manager);
        assert_eq!(agent.run_config().max_steps, 42);
        assert_eq!(agent.run_config().compaction_trigger_ratio, 0.6);
        let compaction = products.compaction_config().unwrap();
        assert_eq!(compaction.model, "summary-live");
        assert_eq!(compaction.trigger_ratio, 0.6);
    }
}
