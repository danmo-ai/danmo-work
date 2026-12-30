use std::{path::PathBuf, sync::Arc};

use agent_store::SqliteRunStore;
use agent_tool_registry::ToolCatalog;
use danmo_agent::EmbeddedAgent;

use crate::{
    model_catalog::ModelCatalog,
    model_provider::{SecretResolver, WorkRunProviderFactory},
    model_settings::{FileModelSettingsStore, ModelSettingsManager},
    secrets::{WorkSecretResolver, WorkSecretStore},
    skills::WorkSkillProvider,
};

pub struct CompositionConfig {
    pub data_dir: PathBuf,
    pub bundled_catalog: Option<PathBuf>,
    pub models_dev_base_url: Option<String>,
    pub work_db_path: PathBuf,
    pub product_db_path: PathBuf,
    pub store_db_path: PathBuf,
}
impl CompositionConfig {
    pub fn runtime_path(&self) -> PathBuf {
        self.data_dir.join("agent.db")
    }
    pub fn from_env() -> Self {
        let data_dir = std::env::var("WORK_DATA_DIR")
            .or_else(|_| std::env::var("AGENT_DATA_DIR"))
            .unwrap_or_else(|_| "./data".into());
        let data_dir = PathBuf::from(data_dir);
        let work_db_path = std::env::var("WORK_DB_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| data_dir.join("work.db"));
        let product_db_path = std::env::var("WORK_PRODUCT_DB_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| data_dir.join("product.db"));
        let store_db_path = std::env::var("WORK_STORE_DB_PATH")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::product_config::default_work_home().join("store.db"));
        Self {
            data_dir: data_dir.clone(),
            bundled_catalog: std::env::var("WORK_BUNDLED_MODEL_CATALOG")
                .ok()
                .map(PathBuf::from),
            models_dev_base_url: std::env::var("WORK_MODELS_DEV_BASE_URL").ok(),
            work_db_path,
            product_db_path,
            store_db_path,
        }
    }
}

pub struct EmbeddedComposition {
    pub agent: EmbeddedAgent,
    pub catalog: Arc<ModelCatalog>,
    pub settings: Arc<ModelSettingsManager>,
}

pub fn build_embedded_agent(
    config: &CompositionConfig,
) -> Result<EmbeddedAgent, Box<dyn std::error::Error>> {
    Ok(build_embedded_composition(config)?.agent)
}

pub fn build_embedded_composition(
    config: &CompositionConfig,
) -> Result<EmbeddedComposition, Box<dyn std::error::Error>> {
    build_embedded_composition_with_store(config, WorkSecretStore::new(&config.work_db_path))
}

pub fn build_embedded_composition_with_store(
    config: &CompositionConfig,
    secret_store: WorkSecretStore,
) -> Result<EmbeddedComposition, Box<dyn std::error::Error>> {
    let catalog = match &config.models_dev_base_url {
        Some(base) => ModelCatalog::with_base_url(
            config.data_dir.join("model-catalog"),
            config.bundled_catalog.clone(),
            base,
        )?,
        None => ModelCatalog::new(
            config.data_dir.join("model-catalog"),
            config.bundled_catalog.clone(),
        )?,
    };
    let catalog = Arc::new(catalog);
    let settings = Arc::new(ModelSettingsManager::new(
        Arc::new(FileModelSettingsStore::new(
            config.data_dir.join("model-settings"),
        )?),
        catalog.clone(),
    ));
    let secrets: Arc<dyn SecretResolver> = Arc::new(WorkSecretResolver::from_store(secret_store));
    let providers = Arc::new(WorkRunProviderFactory::new(
        settings.clone(),
        secrets.clone(),
    ));
    let store = Arc::new(SqliteRunStore::open(config.runtime_path())?);
    if let Err(error) = store.collect_unreferenced() {
        tracing::warn!(%error,"deferred cleanup of unreferenced session files");
    }
    let skills = Arc::new(WorkSkillProvider::new(&config.data_dir));
    Ok(EmbeddedComposition {
        agent: EmbeddedAgent::with_config(
            store,
            providers,
            Arc::new(ToolCatalog::default()),
            agent_runtime::RunConfig {
                interactive_permissions: true,
                compaction_enabled: true,
                ..Default::default()
            },
        )
        .with_skill_provider(skills),
        catalog,
        settings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_settings::{ModelSetting, ProviderConnection, ProviderSettings};
    use crate::secrets::WorkSecretStore;
    use serde_json::json;
    use std::collections::BTreeMap;
    use wiremock::{
        matchers::{header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn default_composition_uses_work_catalog_settings_and_provider() {
        let server = MockServer::start().await;
        let provider = json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{"deepseek-chat":{
            "id":"deepseek-chat","name":"DeepSeek Chat","release_date":"2025-01-01",
            "modalities":{"input":["text"],"output":["text"]},
            "api":{"chat-completions":{"base_url":format!("{}/v1",server.uri())}},"recommended_api":"chat-completions"
        }}});
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(provider))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer composition-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"c","choices":[{"message":{"content":"composition-ok"},"finish_reason":"stop"}]
            })))
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        WorkSecretStore::new(data_dir.join("work.db"))
            .put("model_provider:default:deepseek", "composition-secret")
            .unwrap();
        let composition = build_embedded_composition(&CompositionConfig {
            data_dir: data_dir.clone(),
            bundled_catalog: None,
            models_dev_base_url: Some(server.uri()),
            work_db_path: data_dir.join("work.db"),
            product_db_path: data_dir.join("product.db"),
            store_db_path: data_dir.join("store.db"),
        })
        .unwrap();
        composition
            .settings
            .upsert_provider(
                "default",
                "deepseek",
                ProviderSettings {
                    catalog_provider_id: "deepseek".into(),
                    connection: ProviderConnection {
                        secret_ref: Some("model_provider:default:deepseek".into()),
                        ..Default::default()
                    },
                    models: BTreeMap::from([(
                        "deepseek-chat".into(),
                        ModelSetting {
                            enabled: true,
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let result = composition
            .agent
            .submit_and_wait(agent_core::SubmitRun {
                command_id: "composition-command".into(),
                external_session_id: "session-1".into(),
                external_turn_id: "turn-1".into(),
                agent_id: "agent-1".into(),
                model: agent_core::ModelSelection::new("deepseek", "deepseek-chat"),
                goal: "hello".into(),
                max_steps: 5,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.status, "completed");
        assert_eq!(result.summary, "composition-ok");
    }
}
