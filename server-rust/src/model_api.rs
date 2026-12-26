use std::{collections::BTreeMap, sync::Arc};

use axum::{
    extract::{Path, State},
    http::StatusCode,
};
use model_types::GenerationOptions;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    json::{FirstValueQuery, Json},
    model_auth::ProviderAuthMethod,
    model_catalog::{CatalogProvider, ModelCatalog, ModelCatalogError},
    model_provider::merge_catalog_models,
    model_settings::{
        EnabledModel, ModelSetting, ModelSettingsError, ModelSettingsManager, ProviderConnection,
        ProviderSettings, DEFAULT_MODEL_SCOPE,
    },
    secrets::{model_secret_ref, WorkSecretStorageStatus},
    ApiError, AppState,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelProviderModelDto {
    pub name: String,
    pub enabled: bool,
    pub upstream_model_id: String,
    pub overrides: crate::model_settings::ModelOverride,
    pub generation: GenerationOptions,
}
impl From<ModelProviderModelDto> for ModelSetting {
    fn from(value: ModelProviderModelDto) -> Self {
        Self {
            enabled: value.enabled,
            dialect: None,
            upstream_model_id: Some(value.upstream_model_id)
                .filter(|value| !value.trim().is_empty()),
            overrides: value.overrides,
            generation: value.generation,
            metadata: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderDto {
    pub id: String,
    pub catalog_provider_id: String,
    /// Optional explicit protocol override. Empty uses models.dev resolution.
    pub provider: String,
    pub name: String,
    pub api_key: Option<String>,
    pub has_api_key: bool,
    pub base_url: String,
    pub upstream_model_id: String,
    pub auth_style: String,
    pub auth_method: String,
    pub env: Vec<String>,
    pub account: String,
    pub enterprise_url: String,
    pub models: Vec<ModelProviderModelDto>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProvidersResponse {
    pub providers: Vec<ModelProviderDto>,
    pub catalog: Vec<CatalogProviderDto>,
    pub catalog_error: Option<String>,
    pub secret_storage: Option<WorkSecretStorageStatus>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ModelScopeQuery {
    scope: String,
}
impl ModelScopeQuery {
    fn scope(&self) -> &str {
        if self.scope.trim().is_empty() {
            DEFAULT_MODEL_SCOPE
        } else {
            self.scope.trim()
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpsertModelProviderRequest {
    pub catalog_provider_id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    /// Optional wire protocol override; catalog resolution is the default.
    pub protocol: String,
    pub upstream_model_id: String,
    pub auth_style: String,
    pub auth_method: String,
    pub env: Vec<String>,
    pub account: String,
    pub enterprise_url: String,
    pub models: Vec<ModelProviderModelDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ModelEnabledRequest {
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProviderDto {
    #[serde(flatten)]
    pub provider: CatalogProvider,
    pub auth_methods: Vec<ProviderAuthMethod>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogModelsResponse {
    pub models: Vec<ModelProviderModelDto>,
    pub stale: bool,
    pub retrieved_at: String,
    /// Display hint only; empty means the provider/build supplies its own URL.
    pub base_url: String,
}

pub(crate) async fn list_model_providers(
    State(state): State<AppState>,
    FirstValueQuery(query): FirstValueQuery<ModelScopeQuery>,
) -> Result<Json<ModelProvidersResponse>, ApiError> {
    let settings = model_settings(&state)?;
    let values = settings.get(query.scope()).await?;
    let mut providers = values
        .providers
        .iter()
        .map(|(id, provider)| provider_dto(id, provider))
        .collect::<Vec<_>>();
    providers.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then(left.id.cmp(&right.id))
    });
    let (catalog, catalog_error) = match model_catalog(&state)?.list_providers(false).await {
        Ok(catalog) => (catalog.into_iter().map(catalog_dto).collect(), None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    let secret_storage = state.model_secret_store.as_ref().map(|store| {
        store.storage_status().unwrap_or_else(|error| {
            tracing::warn!(%error, "model secret storage status unavailable");
            WorkSecretStorageStatus {
                backend: "unavailable".into(),
                fallback: true,
                pending_migration: 0,
            }
        })
    });
    Ok(Json(ModelProvidersResponse {
        providers,
        catalog,
        catalog_error,
        secret_storage,
    }))
}

pub(crate) async fn upsert_model_provider(
    State(state): State<AppState>,
    Path(provider_config_id): Path<String>,
    Json(request): Json<UpsertModelProviderRequest>,
) -> Result<Json<ModelProviderDto>, ApiError> {
    let settings = model_settings(&state)?;
    let scope = DEFAULT_MODEL_SCOPE;
    let existing = settings
        .get(scope)
        .await?
        .providers
        .get(&provider_config_id)
        .cloned();
    let auth_method = if request.auth_method.trim().is_empty() {
        existing
            .as_ref()
            .and_then(|provider| provider.connection.auth_method.clone())
            .unwrap_or_else(|| "api-key".into())
    } else {
        request.auth_method.trim().to_owned()
    };
    if !matches!(
        auth_method.as_str(),
        "api-key" | "environment" | "none" | "device"
    ) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "unsupported auth method".into(),
        ));
    }
    if auth_method == "api-key"
        && request.api_key.trim().is_empty()
        && existing
            .as_ref()
            .and_then(|provider| provider.connection.secret_ref.as_ref())
            .is_none()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "API Key is required".into(),
        ));
    }
    if auth_method == "environment"
        && !request
            .env
            .iter()
            .any(|name| std::env::var(name).is_ok_and(|value| !value.trim().is_empty()))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "none of the environment credentials are set: {}",
                request.env.join(" / ")
            ),
        ));
    }
    if auth_method == "device" && request.catalog_provider_id != "github-copilot" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "device authorization is not supported for this provider".into(),
        ));
    }
    let secret_backup = state
        .model_secret_store
        .as_ref()
        .map(|store| store.backup(&model_secret_ref(scope, &provider_config_id)))
        .transpose()?;
    let secret_ref = upsert_secret(
        &state,
        scope,
        &provider_config_id,
        &request.api_key,
        &auth_method,
        existing.as_ref(),
    )
    .await?;
    let provider = ProviderSettings {
        name: request.name.trim().into(),
        catalog_provider_id: request.catalog_provider_id.trim().into(),
        connection: ProviderConnection {
            base_url: nonempty(&request.base_url),
            secret_ref,
            protocol: nonempty(&request.protocol),
            upstream_model_id: nonempty(&request.upstream_model_id),
            auth_style: nonempty(&request.auth_style),
            auth_method: nonempty(&auth_method),
            env: request.env,
            account_label: nonempty(&request.account),
            enterprise_url: nonempty(&request.enterprise_url),
        },
        models: request
            .models
            .into_iter()
            .map(|model| {
                let name = model.name.clone();
                let mut setting = ModelSetting::from(model);
                setting.metadata = existing
                    .as_ref()
                    .and_then(|current| current.models.get(&name))
                    .and_then(|current| current.metadata.clone());
                (name, setting)
            })
            .collect(),
    };
    if let Err(error) = settings
        .upsert_provider(scope, &provider_config_id, provider.clone())
        .await
    {
        if let (Some(store), Some(backup)) = (state.model_secret_store.as_ref(), secret_backup) {
            if let Err(restore_error) =
                store.restore(&model_secret_ref(scope, &provider_config_id), backup)
            {
                tracing::error!(%restore_error, "failed to roll back provider secret update");
            }
        }
        return Err(error.into());
    }
    Ok(Json(provider_dto(&provider_config_id, &provider)))
}

pub(crate) async fn start_device_authorization(
    State(state): State<AppState>,
    Json(request): Json<crate::model_auth::DeviceStartRequest>,
) -> Result<Json<crate::model_auth::DeviceStartResponse>, ApiError> {
    if request.provider_id != "github-copilot" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "device authorization is only supported for GitHub Copilot".into(),
        ));
    }
    if request.provider_config_id.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "providerConfigId is required".into(),
        ));
    }
    Ok(Json(state.model_auth.start_device(request).await?))
}

pub(crate) async fn poll_device_authorization(
    State(state): State<AppState>,
    Json(request): Json<crate::model_auth::DevicePollRequest>,
) -> Result<Json<crate::model_auth::DevicePollResponse>, ApiError> {
    if request.transaction_id.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "transactionId is required".into(),
        ));
    }
    let secrets = state.model_secret_store.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "model secret store is not configured".into(),
        )
    })?;
    Ok(Json(state.model_auth.poll_device(request, secrets).await?))
}

pub(crate) async fn cancel_device_authorization(
    State(state): State<AppState>,
    Json(request): Json<crate::model_auth::DevicePollRequest>,
) -> Json<Value> {
    state.model_auth.cancel(&request.transaction_id).await;
    Json(json!({"cancelled":true}))
}

pub(crate) async fn delete_model_provider(
    State(state): State<AppState>,
    Path(provider_config_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let settings = model_settings(&state)?;
    let existing = settings
        .get(DEFAULT_MODEL_SCOPE)
        .await?
        .providers
        .get(&provider_config_id)
        .cloned();
    let secret_ref = model_secret_ref(DEFAULT_MODEL_SCOPE, &provider_config_id);
    settings
        .delete_provider(DEFAULT_MODEL_SCOPE, &provider_config_id)
        .await?;
    if let Some(store) = state.model_secret_store.as_ref() {
        if let Err(error) = store.delete(&secret_ref) {
            if let Some(provider) = existing {
                if let Err(rollback_error) = settings
                    .upsert_provider(DEFAULT_MODEL_SCOPE, &provider_config_id, provider)
                    .await
                {
                    tracing::error!(%rollback_error, "failed to roll back provider deletion");
                }
            }
            return Err(error.into());
        }
    }
    Ok(Json(json!({"deleted":true})))
}

pub(crate) async fn set_model_enabled(
    State(state): State<AppState>,
    Path((provider_config_id, model_id)): Path<(String, String)>,
    Json(request): Json<ModelEnabledRequest>,
) -> Result<Json<Value>, ApiError> {
    model_settings(&state)?
        .set_model_enabled(
            DEFAULT_MODEL_SCOPE,
            &provider_config_id,
            &model_id,
            request.enabled,
        )
        .await?;
    Ok(Json(json!({"enabled":request.enabled})))
}

pub(crate) async fn list_enabled_models(
    State(state): State<AppState>,
    FirstValueQuery(query): FirstValueQuery<ModelScopeQuery>,
) -> Result<Json<Vec<EnabledModel>>, ApiError> {
    Ok(Json(
        model_settings(&state)?
            .enabled_models(query.scope())
            .await?,
    ))
}

pub(crate) async fn list_model_catalog_providers(
    State(state): State<AppState>,
) -> Result<Json<Vec<CatalogProviderDto>>, ApiError> {
    Ok(Json(
        model_catalog(&state)?
            .list_providers(false)
            .await?
            .into_iter()
            .map(catalog_dto)
            .collect(),
    ))
}

pub(crate) async fn refresh_model_catalog(
    State(state): State<AppState>,
) -> Result<Json<crate::model_catalog::UpdateReport>, ApiError> {
    Ok(Json(model_catalog(&state)?.update_metadata(true).await?))
}

pub(crate) async fn list_catalog_models(
    State(state): State<AppState>,
    Path(provider): Path<String>,
) -> Result<Json<ModelCatalogModelsResponse>, ApiError> {
    catalog_models_response(&state, provider, false).await
}

pub(crate) async fn refresh_catalog_models(
    State(state): State<AppState>,
    Path(provider): Path<String>,
) -> Result<Json<ModelCatalogModelsResponse>, ApiError> {
    catalog_models_response(&state, provider, true).await
}

pub(crate) async fn refresh_provider_catalog_models(
    State(state): State<AppState>,
    Path(provider_config_id): Path<String>,
) -> Result<Json<ModelCatalogModelsResponse>, ApiError> {
    let settings = model_settings(&state)?;
    let mut settings_value = settings.get(DEFAULT_MODEL_SCOPE).await?;
    let provider = settings_value
        .providers
        .get_mut(&provider_config_id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "provider connection not found".into(),
            )
        })?;
    let document = model_catalog(&state)?
        .provider_models(&provider.catalog_provider_id, true)
        .await?;
    let model_ids = chat_model_ids(&document.value);
    provider.models = merge_catalog_models(&provider.models, model_ids);
    let provider = provider.clone();
    settings
        .upsert_provider(DEFAULT_MODEL_SCOPE, &provider_config_id, provider.clone())
        .await?;
    Ok(Json(ModelCatalogModelsResponse {
        models: model_dtos(&document.value, Some(&provider.models)),
        stale: document.stale,
        retrieved_at: document.retrieved_at,
        base_url: crate::model_metadata::suggested_base_url(&document.value).unwrap_or_default(),
    }))
}

async fn catalog_models_response(
    state: &AppState,
    provider: String,
    force: bool,
) -> Result<Json<ModelCatalogModelsResponse>, ApiError> {
    let document = model_catalog(state)?
        .provider_models(&provider, force)
        .await?;
    Ok(Json(ModelCatalogModelsResponse {
        models: model_dtos(&document.value, None),
        stale: document.stale,
        retrieved_at: document.retrieved_at,
        base_url: crate::model_metadata::suggested_base_url(&document.value).unwrap_or_default(),
    }))
}

fn model_settings(state: &AppState) -> Result<&Arc<ModelSettingsManager>, ApiError> {
    state.local_settings.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "model settings are not configured".into(),
        )
    })
}
fn model_catalog(state: &AppState) -> Result<&Arc<ModelCatalog>, ApiError> {
    state.local_catalog.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "model catalog is not configured".into(),
        )
    })
}

async fn upsert_secret(
    state: &AppState,
    scope: &str,
    provider_config_id: &str,
    api_key: &str,
    auth_method: &str,
    existing: Option<&ProviderSettings>,
) -> Result<Option<String>, ApiError> {
    let store = state.model_secret_store.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "model secret store is not configured".into(),
        )
    })?;
    let secret_ref = model_secret_ref(scope, provider_config_id);
    match auth_method {
        "environment" | "none" => {
            store.delete(&secret_ref)?;
            Ok(None)
        }
        "device" => {
            if store.get(&secret_ref)?.is_none() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "device authorization has not completed".into(),
                ));
            }
            Ok(Some(secret_ref))
        }
        _ => {
            if !api_key.trim().is_empty() {
                store.put(&secret_ref, api_key.trim())?;
                return Ok(Some(secret_ref));
            }
            if existing
                .and_then(|provider| provider.connection.secret_ref.as_ref())
                .is_some()
            {
                return Ok(Some(secret_ref));
            }
            store.delete(&secret_ref)?;
            Ok(None)
        }
    }
}

fn provider_dto(id: &str, provider: &ProviderSettings) -> ModelProviderDto {
    let mut models = provider
        .models
        .iter()
        .map(|(name, model)| ModelProviderModelDto {
            name: name.clone(),
            enabled: model.enabled,
            upstream_model_id: model.upstream_model_id.clone().unwrap_or_default(),
            overrides: model.overrides.clone(),
            generation: model.generation.clone(),
        })
        .collect::<Vec<_>>();
    models.sort_by(|left, right| left.name.cmp(&right.name));
    ModelProviderDto {
        id: id.into(),
        catalog_provider_id: provider.catalog_provider_id.clone(),
        provider: provider.connection.protocol.clone().unwrap_or_default(),
        name: if provider.name.is_empty() {
            id.into()
        } else {
            provider.name.clone()
        },
        api_key: None,
        has_api_key: provider.connection.secret_ref.is_some(),
        base_url: provider.connection.base_url.clone().unwrap_or_default(),
        upstream_model_id: provider
            .connection
            .upstream_model_id
            .clone()
            .unwrap_or_default(),
        auth_style: provider.connection.auth_style.clone().unwrap_or_default(),
        auth_method: provider.connection.auth_method.clone().unwrap_or_else(|| {
            if provider.connection.secret_ref.is_some() {
                "api-key".into()
            } else {
                "none".into()
            }
        }),
        env: provider.connection.env.clone(),
        account: provider
            .connection
            .account_label
            .clone()
            .unwrap_or_default(),
        enterprise_url: provider
            .connection
            .enterprise_url
            .clone()
            .unwrap_or_default(),
        models,
    }
}

fn catalog_dto(provider: CatalogProvider) -> CatalogProviderDto {
    let auth_methods = crate::model_auth::auth_methods(&provider);
    CatalogProviderDto {
        provider,
        auth_methods,
    }
}

fn chat_model_ids(provider: &Value) -> Vec<String> {
    let mut ids = provider
        .get("models")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, model)| {
            model
                .get("type")
                .and_then(Value::as_str)
                .is_none_or(|kind| kind == "chat")
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

fn model_dtos(
    provider: &Value,
    existing: Option<&BTreeMap<String, ModelSetting>>,
) -> Vec<ModelProviderModelDto> {
    chat_model_ids(provider)
        .into_iter()
        .map(|name| {
            let current = existing.and_then(|models| models.get(&name));
            ModelProviderModelDto {
                name,
                enabled: current.map(|model| model.enabled).unwrap_or(false),
                upstream_model_id: current
                    .and_then(|model| model.upstream_model_id.clone())
                    .unwrap_or_default(),
                overrides: current
                    .map(|model| model.overrides.clone())
                    .unwrap_or_default(),
                generation: current
                    .map(|model| model.generation.clone())
                    .unwrap_or_default(),
            }
        })
        .collect()
}

impl From<ModelSettingsError> for ApiError {
    fn from(value: ModelSettingsError) -> Self {
        let status = match value {
            ModelSettingsError::Catalog(ModelCatalogError::MetadataUnavailable(_, _))
            | ModelSettingsError::Catalog(ModelCatalogError::Http(_)) => StatusCode::BAD_GATEWAY,
            ModelSettingsError::Io(_) | ModelSettingsError::Json(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
            _ => StatusCode::BAD_REQUEST,
        };
        ApiError::new(status, value.to_string())
    }
}
impl From<ModelCatalogError> for ApiError {
    fn from(value: ModelCatalogError) -> Self {
        let status = match value {
            ModelCatalogError::MetadataUnavailable(_, _) | ModelCatalogError::Http(_) => {
                StatusCode::BAD_GATEWAY
            }
            ModelCatalogError::InvalidProvider(_) | ModelCatalogError::Llm(_) => {
                StatusCode::BAD_REQUEST
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        ApiError::new(status, value.to_string())
    }
}

fn nonempty(value: &str) -> Option<String> {
    Some(value.trim().to_owned()).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_catalog::ModelCatalog;
    use crate::model_settings::MemoryModelSettingsStore;
    use crate::secrets::WorkSecretStore;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn provider_api_saves_catalog_connection_without_exposing_secret() {
        let server = MockServer::start().await;
        let document = json!({"id":"deepseek","name":"DeepSeek","env":[],"models":{"deepseek-chat":{
            "id":"deepseek-chat","name":"DeepSeek Chat","release_date":"2025-01-01",
            "modalities":{"input":["text"],"output":["text"]},
            "capabilities":{"tools":{"supported":true},"reasoning":{"supported":true,"effort":["low","high"]}},
            "limit":{"context":128000,"output":32768},
            "api":{"chat-completions":{"base_url":format!("{}/v1",server.uri())}},"recommended_api":"chat-completions"
        }}});
        Mock::given(method("GET"))
            .and(path("/providers/deepseek.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(document))
            .mount(&server)
            .await;
        let temp = tempfile::tempdir().unwrap();
        let catalog =
            Arc::new(ModelCatalog::with_base_url(temp.path(), None, &server.uri()).unwrap());
        let settings = Arc::new(ModelSettingsManager::new(
            Arc::new(MemoryModelSettingsStore::default()),
            catalog.clone(),
        ));
        let secrets = Arc::new(WorkSecretStore::new(temp.path().join("work.db")));
        let state = AppState::local(catalog, settings).with_model_secret_store(secrets.clone());
        let saved = upsert_model_provider(
            State(state.clone()),
            Path("deepseek-main".into()),
            Json(UpsertModelProviderRequest {
                catalog_provider_id: "deepseek".into(),
                name: "DeepSeek Main".into(),
                api_key: "top-secret".into(),
                models: vec![ModelProviderModelDto {
                    name: "deepseek-chat".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(saved.has_api_key);
        assert_eq!(saved.auth_method, "api-key");
        assert!(saved.api_key.is_none());
        assert!(!serde_json::to_string(&saved)
            .unwrap()
            .contains("top-secret"));
        assert_eq!(
            secrets
                .get("model_provider:default:deepseek-main")
                .unwrap()
                .as_deref(),
            Some("top-secret")
        );
        let listed = list_model_providers(
            State(state.clone()),
            FirstValueQuery(ModelScopeQuery::default()),
        )
        .await
        .unwrap()
        .0;
        let storage = listed.secret_storage.as_ref().unwrap();
        assert_eq!(storage.backend, "local-file");
        assert_eq!(storage.pending_migration, 0);
        assert!(!serde_json::to_string(&listed)
            .unwrap()
            .contains("top-secret"));
        let models = list_enabled_models(
            State(state.clone()),
            FirstValueQuery(ModelScopeQuery::default()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "deepseek-main/deepseek-chat");
        assert_eq!(models[0].context_window, 128000);
        assert_eq!(models[0].available_efforts, vec!["off", "low", "high"]);

        upsert_model_provider(
            State(state.clone()),
            Path("deepseek-main".into()),
            Json(UpsertModelProviderRequest {
                catalog_provider_id: "deepseek".into(),
                name: "DeepSeek Main".into(),
                api_key: String::new(),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            secrets
                .get("model_provider:default:deepseek-main")
                .unwrap()
                .as_deref(),
            Some("top-secret")
        );
        delete_model_provider(State(state), Path("deepseek-main".into()))
            .await
            .unwrap();
        assert!(secrets
            .get("model_provider:default:deepseek-main")
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn oauth_connection_uses_device_secret_without_an_api_key() {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Arc::new(
            ModelCatalog::with_base_url(temp.path(), None, "https://models.dev/experimental/v2.0")
                .unwrap(),
        );
        let settings = Arc::new(ModelSettingsManager::new(
            Arc::new(MemoryModelSettingsStore::default()),
            catalog.clone(),
        ));
        let secrets = Arc::new(WorkSecretStore::new(temp.path().join("work.db")));
        secrets
            .put("model_provider:default:copilot-main", "github-oauth-token")
            .unwrap();
        let state = AppState::local(catalog, settings).with_model_secret_store(secrets);
        let saved = upsert_model_provider(
            State(state),
            Path("copilot-main".into()),
            Json(UpsertModelProviderRequest {
                catalog_provider_id: "github-copilot".into(),
                name: "GitHub Copilot".into(),
                auth_method: "device".into(),
                account: "octocat".into(),
                enterprise_url: "https://ghe.example.com".into(),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(saved.has_api_key);
        assert_eq!(saved.auth_method, "device");
        assert_eq!(saved.account, "octocat");
        assert_eq!(saved.enterprise_url, "https://ghe.example.com");
        assert!(!serde_json::to_string(&saved)
            .unwrap()
            .contains("github-oauth-token"));
    }
}
