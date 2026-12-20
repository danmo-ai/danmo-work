use std::sync::Arc;

use async_trait::async_trait;
use danmo_agent::{AgentError, ProviderPreparation, RunProviderFactory};
use model_client::{
    dialect::MaxTokensField, metadata::ProviderModelMetadata, AuthStyle, Credential, LlmClient,
    Protocol, RetryPolicy,
};
use model_types::{ChatRequest, ChatResponse, GenerationOptions, ModelProfile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::model_settings::{
    profile, resolve_options, ModelSetting, ModelSettingsManager, ProviderConnection,
};
use agent_core::SubmitRun;
use agent_runtime::{ChatProvider, RunError};

#[async_trait]
pub trait SecretResolver: Send + Sync {
    async fn resolve(&self, scope: &str, secret_ref: &str) -> Result<String, AgentError>;
}

pub struct WorkRunProviderFactory {
    settings: Arc<ModelSettingsManager>,
    secrets: Arc<dyn SecretResolver>,
    http: reqwest::Client,
}
impl WorkRunProviderFactory {
    pub fn new(settings: Arc<ModelSettingsManager>, secrets: Arc<dyn SecretResolver>) -> Self {
        Self {
            settings,
            secrets,
            http: reqwest::Client::new(),
        }
    }

    pub fn with_http_client(mut self, http: reqwest::Client) -> Self {
        self.http = http;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrozenProvider {
    version: u32,
    provider_config_id: String,
    model_id: String,
    metadata: ProviderModelMetadata,
    connection: ProviderConnection,
    model: ModelSetting,
}
#[async_trait]
impl RunProviderFactory for WorkRunProviderFactory {
    async fn provider_for(
        &self,
        run: &SubmitRun,
        snapshot: Option<&Value>,
    ) -> Result<ProviderPreparation, AgentError> {
        let scope = if run.model.scope.is_empty() {
            "default"
        } else {
            run.model.scope.as_str()
        };
        let frozen = snapshot
            .cloned()
            .map(serde_json::from_value::<FrozenProvider>)
            .transpose()
            .map_err(|error| AgentError::Provider(error.to_string()))?
            .filter(|frozen| {
                frozen.version == 1
                    && frozen.provider_config_id == run.model.provider_config_id
                    && frozen.model_id == run.model.model_id
            });
        let (metadata, connection, model) = if let Some(frozen) = frozen {
            (frozen.metadata, frozen.connection, frozen.model)
        } else {
            let (resolved, provider, model) = self
                .settings
                .resolve(scope, &run.model.provider_config_id, &run.model.model_id)
                .await
                .map_err(|error| AgentError::Provider(error.to_string()))?;
            (resolved.metadata, provider.connection, model)
        };
        let mut options = resolve_options(&run.model.provider_config_id, &connection, &model)
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        if metadata.provider.id == "github-copilot" && options.endpoint.base_url.is_none() {
            options.endpoint.base_url = crate::model_auth::copilot_api_base_url(
                connection.enterprise_url.as_deref().unwrap_or_default(),
            )?;
        }
        let mut resolved = model_client::Resolver::builtin()
            .resolve_metadata(metadata.clone(), options)
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        if resolved.protocol == Protocol::OpenAiChat {
            // Preserve Danmo Work's established Chat Completions wire contract.
            resolved.dialect_spec.request.max_tokens_field = Some(MaxTokensField::MaxTokens);
        }
        let credential = match connection
            .secret_ref
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            Some(secret_ref) => {
                let secret = self.secrets.resolve(scope, secret_ref).await?;
                if secret.is_empty() {
                    return Err(AgentError::Provider(format!(
                        "secret resolver returned an empty credential for {secret_ref}"
                    )));
                }
                Some(credential(&secret, resolved.endpoint.auth_style))
            }
            None if connection.auth_method.as_deref() == Some("environment") => {
                let secret = connection
                    .env
                    .iter()
                    .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
                let secret = secret.ok_or_else(|| {
                    AgentError::Provider(format!(
                        "none of the environment credentials are set: {}",
                        connection.env.join(" / ")
                    ))
                })?;
                Some(credential(&secret, resolved.endpoint.auth_style))
            }
            None => None,
        };
        let model_profile = profile(&resolved.parameters, &resolved);
        let snapshot = serde_json::to_value(FrozenProvider {
            version: 1,
            provider_config_id: run.model.provider_config_id.clone(),
            model_id: run.model.model_id.clone(),
            metadata,
            connection: connection.clone(),
            model: model.clone(),
        })
        .map_err(|error| AgentError::Provider(error.to_string()))?;
        let mut builder = LlmClient::builder(resolved)
            .http_client(self.http.clone())
            .retry_policy(RetryPolicy::disabled());
        if let Some(credential) = credential {
            builder = builder.credential(credential);
        }
        let client = builder
            .build()
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        Ok(ProviderPreparation {
            provider: Arc::new(LlmRunChatProvider { client }),
            profile: model_profile,
            generation: model.generation,
            snapshot: Some(snapshot),
        })
    }
}

struct LlmRunChatProvider {
    client: LlmClient,
}
#[async_trait]
impl ChatProvider for LlmRunChatProvider {
    async fn chat(
        &self,
        request: ChatRequest,
        cancellation: CancellationToken,
    ) -> Result<ChatResponse, RunError> {
        if cancellation.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        self.client
            .chat_cancellable(request, &cancellation)
            .await
            .map_err(|error| {
                if cancellation.is_cancelled() {
                    RunError::Cancelled
                } else {
                    RunError::Llm(error.to_string())
                }
            })
    }
}

fn credential(secret: &str, style: AuthStyle) -> Credential {
    match style {
        AuthStyle::Bearer => Credential::bearer(secret),
        AuthStyle::XApiKey => Credential::x_api_key(secret),
        AuthStyle::XGoogApiKey => Credential::x_goog_api_key(secret),
    }
}

/// Merge newly discovered catalog models without overwriting per-model user
/// settings. New models start disabled until the user explicitly enables them.
pub fn merge_catalog_models(
    current: &std::collections::BTreeMap<String, ModelSetting>,
    model_ids: impl IntoIterator<Item = String>,
) -> std::collections::BTreeMap<String, ModelSetting> {
    let mut merged = current.clone();
    for model_id in model_ids {
        merged.entry(model_id).or_default();
    }
    merged
}

pub fn empty_generation() -> GenerationOptions {
    GenerationOptions::default()
}

pub fn empty_profile() -> ModelProfile {
    ModelProfile::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_catalog::ModelCatalog;
    use crate::model_settings::{MemoryModelSettingsStore, ModelSettingsManager, ProviderSettings};
    use agent_store::SqliteRunStore;
    use agent_tool_registry::ToolCatalog;
    use danmo_agent::EmbeddedAgent;
    use serde_json::json;
    use std::collections::BTreeMap;
    use wiremock::{
        matchers::{body_partial_json, header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    struct StaticSecrets;
    #[async_trait]
    impl SecretResolver for StaticSecrets {
        async fn resolve(&self, scope: &str, secret_ref: &str) -> Result<String, AgentError> {
            assert_eq!(scope, "default");
            assert_eq!(secret_ref, "model_provider:default:deepseek-main");
            Ok("resolved-secret".into())
        }
    }

    #[tokio::test]
    async fn work_factory_runs_and_freezes_catalog_metadata() {
        let server = MockServer::start().await;
        let provider = json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{"deepseek-chat":{
            "id":"deepseek-chat","name":"DeepSeek Chat","release_date":"2025-01-01",
            "modalities":{"input":["text"],"output":["text"]},
            "api":{"chat-completions":{"base_url":format!("{}/v1",server.uri())}},"recommended_api":"chat-completions"
        }}});
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(provider))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer resolved-secret"))
            .and(body_partial_json(json!({"temperature":0.0})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":"c","choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]
            })))
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let catalog =
            Arc::new(ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap());
        let settings = Arc::new(ModelSettingsManager::new(
            Arc::new(MemoryModelSettingsStore::default()),
            catalog,
        ));
        settings
            .upsert_provider(
                "default",
                "deepseek-main",
                ProviderSettings {
                    catalog_provider_id: "deepseek".into(),
                    connection: ProviderConnection {
                        secret_ref: Some("model_provider:default:deepseek-main".into()),
                        ..Default::default()
                    },
                    models: BTreeMap::from([(
                        "deepseek-chat".into(),
                        ModelSetting {
                            enabled: true,
                            generation: GenerationOptions {
                                temperature: Some(0.0),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let factory = Arc::new(WorkRunProviderFactory::new(
            settings,
            Arc::new(StaticSecrets),
        ));
        let agent = EmbeddedAgent::new(
            Arc::new(SqliteRunStore::in_memory().unwrap()),
            factory.clone(),
            Arc::new(ToolCatalog::default()),
        );
        let result = agent
            .submit_and_wait(SubmitRun {
                command_id: "run-1".into(),
                external_session_id: "session-1".into(),
                external_turn_id: "turn-1".into(),
                model: agent_core::ModelSelection::new("deepseek-main", "deepseek-chat"),
                goal: "hello".into(),
                max_steps: 2,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result.summary, "ok");
        let accepted = agent
            .submit(SubmitRun {
                command_id: "run-2".into(),
                external_session_id: "session-1".into(),
                external_turn_id: "turn-2".into(),
                model: agent_core::ModelSelection::new("deepseek-main", "deepseek-chat"),
                goal: "hello again".into(),
                max_steps: 2,
                ..Default::default()
            })
            .await
            .unwrap();
        let run = agent.get(&accepted.run_id).unwrap();
        let snapshot = run.provider_snapshot.unwrap();
        assert_eq!(snapshot["version"], 1);
        assert_eq!(snapshot["providerConfigId"], "deepseek-main");
        assert!(snapshot.get("credential").is_none());
        let prepared = factory
            .provider_for(
                &SubmitRun {
                    model: agent_core::ModelSelection::new("deepseek-main", "deepseek-chat"),
                    ..Default::default()
                },
                Some(&snapshot),
            )
            .await
            .unwrap();
        assert_eq!(prepared.generation.temperature, Some(0.0));
        assert_eq!(prepared.profile.context_window, 256_000);
    }
}
