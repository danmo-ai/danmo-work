use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use llm_client::{
    metadata::ProviderModelMetadata, AuthStyle, DialectId, EndpointOverride,
    NormalizedModelParameters, Protocol, ResolveOptions, ResolvedModel, Resolver,
};
use llm_types::GenerationOptions;
use serde::{Deserialize, Serialize};

use crate::model_catalog::{ModelCatalog, ModelCatalogError};

pub const DEFAULT_MODEL_SCOPE: &str = "default";

#[derive(Debug, thiserror::Error)]
pub enum ModelSettingsError {
    #[error("invalid model settings: {0}")]
    Invalid(String),
    #[error("model settings I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("model settings JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Catalog(#[from] ModelCatalogError),
    #[error(transparent)]
    Llm(#[from] llm_client::Error),
    #[error("invalid endpoint URL: {0}")]
    Url(#[from] url::ParseError),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelSettings {
    pub version: u32,
    pub providers: BTreeMap<String, ProviderSettings>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderSettings {
    pub name: String,
    pub catalog_provider_id: String,
    #[serde(flatten)]
    pub connection: ProviderConnection,
    pub models: BTreeMap<String, ModelSetting>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderConnection {
    pub base_url: Option<String>,
    pub secret_ref: Option<String>,
    pub protocol: Option<String>,
    pub dialect: Option<String>,
    pub upstream_model_id: Option<String>,
    pub auth_style: Option<String>,
    pub auth_method: Option<String>,
    pub env: Vec<String>,
    pub account_label: Option<String>,
    /// OAuth deployment metadata; not a user Base URL override.
    pub enterprise_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelSetting {
    pub enabled: bool,
    #[serde(default)]
    pub overrides: ModelOverride,
    pub dialect: Option<String>,
    pub upstream_model_id: Option<String>,
    pub generation: GenerationOptions,
    pub metadata: Option<ProviderModelMetadata>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelOverride {
    pub context_window: Option<u64>,
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub supports_vision: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnabledModel {
    pub id: String,
    pub name: String,
    pub provider_id: String,
    pub catalog_provider_id: String,
    pub enabled: bool,
    pub available_efforts: Vec<String>,
    pub vision: bool,
    pub protocol_dialect: String,
    pub context_window: u64,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub generation: GenerationOptions,
}

#[async_trait]
pub trait ModelSettingsStore: Send + Sync {
    async fn load(&self, scope: &str) -> Result<ModelSettings, ModelSettingsError>;
    async fn save(&self, scope: &str, settings: &ModelSettings) -> Result<(), ModelSettingsError>;
}

pub struct FileModelSettingsStore {
    root: PathBuf,
}
impl FileModelSettingsStore {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, ModelSettingsError> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        Ok(Self { root })
    }
    fn path(&self, scope: &str) -> Result<PathBuf, ModelSettingsError> {
        validate_scope(scope)?;
        Ok(self.root.join(format!("{scope}.json")))
    }
}

#[async_trait]
impl ModelSettingsStore for FileModelSettingsStore {
    async fn load(&self, scope: &str) -> Result<ModelSettings, ModelSettingsError> {
        let path = self.path(scope)?;
        if !path.exists() {
            return Ok(ModelSettings {
                version: 2,
                ..Default::default()
            });
        }
        let mut settings: ModelSettings = serde_json::from_slice(&std::fs::read(path)?)?;
        settings.version = 2;
        Ok(settings)
    }

    async fn save(&self, scope: &str, settings: &ModelSettings) -> Result<(), ModelSettingsError> {
        let path = self.path(scope)?;
        atomic_write(&path, &serde_json::to_vec_pretty(settings)?)
    }
}

#[derive(Default)]
pub struct MemoryModelSettingsStore {
    values: std::sync::RwLock<BTreeMap<String, ModelSettings>>,
}
#[async_trait]
impl ModelSettingsStore for MemoryModelSettingsStore {
    async fn load(&self, scope: &str) -> Result<ModelSettings, ModelSettingsError> {
        validate_scope(scope)?;
        Ok(self
            .values
            .read()
            .expect("model settings lock")
            .get(scope)
            .cloned()
            .unwrap_or(ModelSettings {
                version: 2,
                ..Default::default()
            }))
    }
    async fn save(&self, scope: &str, settings: &ModelSettings) -> Result<(), ModelSettingsError> {
        validate_scope(scope)?;
        self.values
            .write()
            .expect("model settings lock")
            .insert(scope.into(), settings.clone());
        Ok(())
    }
}

pub struct ModelSettingsManager {
    store: Arc<dyn ModelSettingsStore>,
    catalog: Arc<ModelCatalog>,
}
impl ModelSettingsManager {
    pub fn new(store: Arc<dyn ModelSettingsStore>, catalog: Arc<ModelCatalog>) -> Self {
        Self { store, catalog }
    }

    pub fn catalog(&self) -> &Arc<ModelCatalog> {
        &self.catalog
    }

    pub async fn get(&self, scope: &str) -> Result<ModelSettings, ModelSettingsError> {
        validate_scope(scope)?;
        self.store.load(normalize_scope(scope)).await
    }

    pub async fn save(
        &self,
        scope: &str,
        settings: &ModelSettings,
    ) -> Result<ModelSettings, ModelSettingsError> {
        validate_scope(scope)?;
        let mut settings = settings.clone();
        settings.version = 2;
        self.store.save(normalize_scope(scope), &settings).await?;
        Ok(settings)
    }

    pub async fn upsert_provider(
        &self,
        scope: &str,
        provider_config_id: &str,
        provider: ProviderSettings,
    ) -> Result<ModelSettings, ModelSettingsError> {
        validate_provider_config_id(provider_config_id)?;
        if provider.catalog_provider_id.trim().is_empty() {
            return Err(ModelSettingsError::Invalid(
                "catalogProviderId is required".into(),
            ));
        }
        for (model_id, model) in &provider.models {
            if model_id.trim().is_empty() {
                return Err(ModelSettingsError::Invalid("model ID is required".into()));
            }
            if model.enabled {
                resolve_from(
                    &self.catalog,
                    provider_config_id,
                    &provider,
                    model_id,
                    model,
                )
                .await?;
            }
        }
        let mut settings = self.get(scope).await?;
        settings
            .providers
            .insert(provider_config_id.into(), provider);
        self.save(scope, &settings).await
    }

    pub async fn delete_provider(
        &self,
        scope: &str,
        provider_config_id: &str,
    ) -> Result<ModelSettings, ModelSettingsError> {
        let mut settings = self.get(scope).await?;
        settings.providers.remove(provider_config_id);
        self.save(scope, &settings).await
    }

    pub async fn set_model_enabled(
        &self,
        scope: &str,
        provider_config_id: &str,
        model_id: &str,
        enabled: bool,
    ) -> Result<ModelSettings, ModelSettingsError> {
        let mut settings = self.get(scope).await?;
        let provider = settings
            .providers
            .get_mut(provider_config_id)
            .ok_or_else(|| ModelSettingsError::Invalid("provider connection not found".into()))?;
        let mut model = provider
            .models
            .get(model_id)
            .cloned()
            .ok_or_else(|| ModelSettingsError::Invalid("model is not configured".into()))?;
        if enabled {
            resolve_from(
                &self.catalog,
                provider_config_id,
                provider,
                model_id,
                &model,
            )
            .await?;
        }
        model.enabled = enabled;
        provider.models.insert(model_id.into(), model);
        self.save(scope, &settings).await
    }

    pub async fn resolve(
        &self,
        scope: &str,
        provider_config_id: &str,
        model_id: &str,
    ) -> Result<(ResolvedModel, ProviderSettings, ModelSetting), ModelSettingsError> {
        let settings = self.get(scope).await?;
        let provider = settings
            .providers
            .get(provider_config_id)
            .cloned()
            .ok_or_else(|| ModelSettingsError::Invalid("provider connection not found".into()))?;
        let model = provider
            .models
            .get(model_id)
            .cloned()
            .ok_or_else(|| ModelSettingsError::Invalid("model is not configured".into()))?;
        if !model.enabled {
            return Err(ModelSettingsError::Invalid(format!(
                "model {provider_config_id}/{model_id} is disabled"
            )));
        }
        let resolved = resolve_from(
            &self.catalog,
            provider_config_id,
            &provider,
            model_id,
            &model,
        )
        .await?;
        Ok((resolved, provider, model))
    }

    pub async fn enabled_models(
        &self,
        scope: &str,
    ) -> Result<Vec<EnabledModel>, ModelSettingsError> {
        let settings = self.get(scope).await?;
        let mut out = vec![];
        for (provider_config_id, provider) in &settings.providers {
            for (model_id, model) in &provider.models {
                if !model.enabled {
                    continue;
                }
                let resolved =
                    resolve_from(&self.catalog, provider_config_id, provider, model_id, model)
                        .await?;
                out.push(enabled_model(
                    provider_config_id,
                    provider,
                    model_id,
                    model,
                    &resolved,
                ));
            }
        }
        out.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(out)
    }
}

pub fn enabled_model(
    provider_config_id: &str,
    provider: &ProviderSettings,
    model_id: &str,
    model: &ModelSetting,
    resolved: &ResolvedModel,
) -> EnabledModel {
    let parameters = &resolved.parameters;
    EnabledModel {
        id: format!("{provider_config_id}/{model_id}"),
        name: if resolved.metadata.model.name.is_empty() {
            model_id.into()
        } else {
            resolved.metadata.model.name.clone()
        },
        provider_id: provider_config_id.into(),
        catalog_provider_id: provider.catalog_provider_id.clone(),
        enabled: true,
        available_efforts: {
            let mut values = Vec::new();
            if parameters.reasoning.supported && parameters.reasoning.allow_disable {
                values.push("off".into());
            }
            values.extend(
                parameters
                    .reasoning
                    .available_efforts
                    .iter()
                    .map(|effort| effort.as_str().to_owned()),
            );
            values
        },
        vision: parameters.supports_vision,
        protocol_dialect: resolved.dialect.to_string(),
        context_window: parameters.context_window,
        max_input_tokens: parameters.max_input_tokens,
        max_output_tokens: parameters.max_output_tokens,
        generation: model.generation.clone(),
    }
}

pub fn profile(
    parameters: &NormalizedModelParameters,
    resolved: &ResolvedModel,
) -> llm_types::ModelProfile {
    llm_types::ModelProfile {
        context_window: parameters.context_window,
        max_input_tokens: parameters.max_input_tokens,
        max_output_tokens: parameters.max_output_tokens,
        supports_vision: parameters.supports_vision,
        supports_tools: resolved.metadata.model.capabilities.tool_call,
        sources: llm_types::ModelLimitSources {
            context_window: Some(parameters.sources.context_window),
            max_input_tokens: Some(parameters.sources.max_input_tokens),
            max_output_tokens: Some(parameters.sources.max_output_tokens),
        },
    }
}

pub async fn resolve_from(
    catalog: &ModelCatalog,
    provider_config_id: &str,
    provider: &ProviderSettings,
    model_id: &str,
    model: &ModelSetting,
) -> Result<ResolvedModel, ModelSettingsError> {
    let options = resolve_options(provider_config_id, &provider.connection, model)?;
    let mut resolved = if let Some(metadata) = &model.metadata {
        Resolver::builtin().resolve_metadata(metadata.clone(), options)?
    } else {
        catalog
            .resolve(&provider.catalog_provider_id, model_id, options)
            .await?
    };
    apply_override(&mut resolved, &model.overrides);
    Ok(resolved)
}

fn apply_override(resolved: &mut ResolvedModel, overrides: &ModelOverride) {
    if overrides.context_window.is_some()
        || overrides.max_input_tokens.is_some()
        || overrides.max_output_tokens.is_some()
    {
        let limit = resolved
            .metadata
            .model
            .limit
            .get_or_insert_with(Default::default);
        if let Some(value) = overrides.context_window {
            limit.context = Some(value);
        }
        if let Some(value) = overrides.max_input_tokens {
            limit.input = Some(value);
        }
        if let Some(value) = overrides.max_output_tokens {
            limit.output = Some(value);
        }
    }
    if let Some(vision) = overrides.supports_vision {
        if vision {
            if !resolved.metadata.model.modalities.accepts_image() {
                resolved
                    .metadata
                    .model
                    .modalities
                    .input
                    .push("image".into());
            }
        } else {
            resolved
                .metadata
                .model
                .modalities
                .input
                .retain(|value| value != "image" && !value.starts_with("image/"));
        }
    }
    resolved.parameters = NormalizedModelParameters::from_metadata(&resolved.metadata.model);
    if overrides.context_window.is_some() {
        resolved.parameters.sources.context_window = llm_client::ParameterSource::EndpointOverride;
    }
    if overrides.max_input_tokens.is_some() {
        resolved.parameters.sources.max_input_tokens =
            llm_client::ParameterSource::EndpointOverride;
    }
    if overrides.max_output_tokens.is_some() {
        resolved.parameters.sources.max_output_tokens =
            llm_client::ParameterSource::EndpointOverride;
    }
}

pub fn resolve_options(
    provider_config_id: &str,
    connection: &ProviderConnection,
    model: &ModelSetting,
) -> Result<ResolveOptions, ModelSettingsError> {
    let base_url = connection
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(reqwest::Url::parse)
        .transpose()?;
    let protocol = connection
        .protocol
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(parse_protocol)
        .transpose()?;
    let dialect = model
        .dialect
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or(connection
            .dialect
            .as_deref()
            .filter(|value| !value.trim().is_empty()))
        .map(|value| DialectId::new(value.trim()));
    let auth_style = connection
        .auth_style
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(parse_auth_style)
        .transpose()?;
    let upstream_model_id = model
        .upstream_model_id
        .clone()
        .or_else(|| connection.upstream_model_id.clone())
        .filter(|value| !value.trim().is_empty());
    if provider_config_id.trim().is_empty() {
        return Err(ModelSettingsError::Invalid(
            "providerConfigId is required".into(),
        ));
    }
    Ok(ResolveOptions {
        endpoint: EndpointOverride {
            base_url,
            protocol,
            dialect,
            upstream_model_id,
            auth_style,
            ..Default::default()
        },
    })
}

fn parse_protocol(value: &str) -> Result<Protocol, ModelSettingsError> {
    match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "openai" | "openai_chat" | "openai_chat_completions" | "chat_completions" => {
            Ok(Protocol::OpenAiChat)
        }
        "openai_responses" | "responses" => Ok(Protocol::OpenAiResponses),
        "anthropic" | "anthropic_messages" | "messages" => Ok(Protocol::AnthropicMessages),
        "gemini" | "gemini_generate_content" | "generate_content" => {
            Ok(Protocol::GeminiGenerateContent)
        }
        _ => Err(ModelSettingsError::Invalid(format!(
            "unsupported protocol {value:?}"
        ))),
    }
}

fn parse_auth_style(value: &str) -> Result<AuthStyle, ModelSettingsError> {
    match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "bearer" => Ok(AuthStyle::Bearer),
        "x_api_key" | "xapikey" => Ok(AuthStyle::XApiKey),
        "x_goog_api_key" | "goog_api_key" => Ok(AuthStyle::XGoogApiKey),
        _ => Err(ModelSettingsError::Invalid(format!(
            "unsupported auth style {value:?}"
        ))),
    }
}

pub fn normalize_scope(scope: &str) -> &str {
    if scope.is_empty() {
        DEFAULT_MODEL_SCOPE
    } else {
        scope
    }
}

pub fn validate_scope(scope: &str) -> Result<(), ModelSettingsError> {
    let scope = if scope.is_empty() {
        DEFAULT_MODEL_SCOPE
    } else {
        scope
    };
    if scope.is_empty()
        || scope == "."
        || scope == ".."
        || !scope
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        return Err(ModelSettingsError::Invalid("invalid settings scope".into()));
    }
    Ok(())
}

pub fn validate_provider_config_id(value: &str) -> Result<(), ModelSettingsError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(ModelSettingsError::Invalid(
            "providerConfigId may contain only letters, numbers, '.', '-' and '_'".into(),
        ));
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), ModelSettingsError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn catalog_settings_preserve_model_dialect_and_explicit_zero_generation() {
        let server = MockServer::start().await;
        let provider = json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{"deepseek-chat":{
            "id":"deepseek-chat","name":"DeepSeek Chat","release_date":"2025-01-01",
            "modalities":{"input":["text","image"],"output":["text"]},
            "capabilities":{"tools":{"supported":true},"reasoning":{"supported":true,"effort":["low","high"]}},
            "limit":{"context":128000,"output":32768},
            "api":{"chat-completions":{"base_url":format!("{}/v1",server.uri())}},"recommended_api":"chat-completions"
        }}});
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(provider))
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let catalog =
            Arc::new(ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap());
        let manager =
            ModelSettingsManager::new(Arc::new(MemoryModelSettingsStore::default()), catalog);
        let provider = ProviderSettings {
            name: "Work DeepSeek".into(),
            catalog_provider_id: "deepseek".into(),
            models: BTreeMap::from([(
                "deepseek-chat".into(),
                ModelSetting {
                    enabled: true,
                    dialect: Some("deepseek".into()),
                    generation: GenerationOptions {
                        temperature: Some(0.0),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        manager
            .upsert_provider("default", "work-deepseek", provider)
            .await
            .unwrap();
        let (resolved, _, model) = manager
            .resolve("default", "work-deepseek", "deepseek-chat")
            .await
            .unwrap();
        assert_eq!(resolved.dialect.as_str(), "openai_chat/deepseek");
        assert_eq!(resolved.parameters.context_window, 128000);
        assert!(resolved.parameters.supports_vision);
        assert_eq!(model.generation.temperature, Some(0.0));
        let models = manager.enabled_models("default").await.unwrap();
        assert_eq!(models[0].id, "work-deepseek/deepseek-chat");
        assert_eq!(models[0].available_efforts, vec!["off", "low", "high"]);
    }
}
