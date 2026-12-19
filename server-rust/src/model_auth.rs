use std::{collections::HashMap, sync::Arc, time::Duration};

use danmo_agent::AgentError;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::{
    model_catalog::CatalogProvider,
    secrets::{model_secret_ref, WorkSecretStore},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderAuthMethod {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub description: String,
    pub env: Vec<String>,
    /// True when an environment credential is currently available. Values are never returned.
    pub available: bool,
}

pub fn auth_methods(provider: &CatalogProvider) -> Vec<ProviderAuthMethod> {
    if provider.id == "github-copilot" {
        return vec![
            ProviderAuthMethod {
                id: "device".into(),
                kind: "device".into(),
                label: "使用 GitHub 登录".into(),
                description: "打开 GitHub，输入设备代码并授权 Copilot。".into(),
                env: vec![],
                available: true,
            },
            environment_method(vec!["COPILOT_GITHUB_TOKEN".into()]),
        ];
    }
    if matches!(provider.id.as_str(), "ollama" | "lmstudio" | "vllm") {
        return vec![ProviderAuthMethod {
            id: "none".into(),
            kind: "none".into(),
            label: "本地服务无需密钥".into(),
            description: "直接连接本地或内网模型端点。".into(),
            env: vec![],
            available: true,
        }];
    }
    let mut methods = vec![ProviderAuthMethod {
        id: "api-key".into(),
        kind: "api_key".into(),
        label: "API Key".into(),
        description: "密钥仅加密保存在 Work 后端。".into(),
        env: vec![],
        available: true,
    }];
    if !provider.env.is_empty() {
        methods.push(environment_method(provider.env.clone()));
    }
    methods
}

fn environment_method(env: Vec<String>) -> ProviderAuthMethod {
    ProviderAuthMethod {
        id: "environment".into(),
        kind: "environment".into(),
        label: "使用环境变量".into(),
        description: format!("按顺序读取 {}；不会写入设置文件。", env.join(" / ")),
        available: env
            .iter()
            .any(|name| std::env::var(name).is_ok_and(|value| !value.trim().is_empty())),
        env,
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DeviceStartRequest {
    pub provider_id: String,
    pub provider_config_id: String,
    pub enterprise_url: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStartResponse {
    pub transaction_id: String,
    pub verification_url: String,
    pub user_code: String,
    pub interval_seconds: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DevicePollRequest {
    pub transaction_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePollResponse {
    pub status: String,
    pub secret_ref: Option<String>,
    pub account: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
struct DeviceTransaction {
    provider_config_id: String,
    device_code: String,
    client_id: String,
    token_url: String,
    api_url: String,
}

#[derive(Default)]
pub struct ModelAuthManager {
    transactions: Arc<Mutex<HashMap<String, DeviceTransaction>>>,
    http: reqwest::Client,
    test_origin: Option<String>,
}
impl ModelAuthManager {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            ..Default::default()
        }
    }

    #[cfg(test)]
    fn with_test_origin(origin: String) -> Self {
        Self {
            test_origin: Some(origin),
            ..Self::new()
        }
    }

    pub async fn start_device(
        &self,
        request: DeviceStartRequest,
    ) -> Result<DeviceStartResponse, AgentError> {
        if request.provider_id != "github-copilot" {
            return Err(AgentError::Provider(format!(
                "provider {} does not support device OAuth",
                request.provider_id
            )));
        }
        let endpoints = if let Some(origin) = &self.test_origin {
            GithubEndpoints {
                device: format!("{origin}/login/device/code"),
                token: format!("{origin}/login/oauth/access_token"),
                api: origin.clone(),
            }
        } else {
            github_endpoints(&request.enterprise_url)?
        };
        // GitHub's public desktop client used by the Copilot device integration.
        let client_id = "Ov23li8tweQw6odWQebz";
        let response = self
            .http
            .post(&endpoints.device)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&[("client_id", client_id), ("scope", "read:user")])
            .send()
            .await
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        if !status.is_success() {
            return Err(AgentError::Provider(format!(
                "GitHub device authorization failed: {status} {body}"
            )));
        }
        let device: DeviceResponse = serde_json::from_str(&body).map_err(|error| {
            AgentError::Provider(format!("invalid GitHub device response: {error}"))
        })?;
        let transaction_id = format!("oauth-{}", uuid::Uuid::new_v4());
        self.transactions.lock().await.insert(
            transaction_id.clone(),
            DeviceTransaction {
                provider_config_id: request.provider_config_id,
                device_code: device.device_code,
                client_id: client_id.into(),
                token_url: endpoints.token,
                api_url: endpoints.api,
            },
        );
        Ok(DeviceStartResponse {
            transaction_id,
            verification_url: device.verification_uri,
            user_code: device.user_code,
            interval_seconds: device.interval.max(1),
        })
    }

    pub async fn poll_device(
        &self,
        request: DevicePollRequest,
        secrets: &WorkSecretStore,
    ) -> Result<DevicePollResponse, AgentError> {
        let transaction = self
            .transactions
            .lock()
            .await
            .get(&request.transaction_id)
            .cloned()
            .ok_or_else(|| AgentError::Provider("OAuth transaction not found or expired".into()))?;
        let response = self
            .http
            .post(&transaction.token_url)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&[
                ("client_id", transaction.client_id.as_str()),
                ("device_code", transaction.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        if !status.is_success() {
            return Err(AgentError::Provider(format!(
                "GitHub token exchange failed: {status} {body}"
            )));
        }
        let token: TokenResponse = serde_json::from_str(&body).map_err(|error| {
            AgentError::Provider(format!("invalid GitHub token response: {error}"))
        })?;
        if let Some(access) = token.access_token.filter(|value| !value.is_empty()) {
            let account = self
                .github_account(&transaction.api_url, &access)
                .await
                .unwrap_or(None);
            let secret_ref = model_secret_ref("default", &transaction.provider_config_id);
            secrets
                .put(&secret_ref, &access)
                .map_err(|error| AgentError::Provider(error.to_string()))?;
            self.transactions
                .lock()
                .await
                .remove(&request.transaction_id);
            return Ok(DevicePollResponse {
                status: "complete".into(),
                secret_ref: Some(secret_ref),
                account,
                error: None,
            });
        }
        match token.error.as_deref() {
            Some("authorization_pending") => Ok(DevicePollResponse {
                status: "pending".into(),
                ..Default::default()
            }),
            Some("slow_down") => Ok(DevicePollResponse {
                status: "slow_down".into(),
                ..Default::default()
            }),
            Some(error) => {
                self.transactions
                    .lock()
                    .await
                    .remove(&request.transaction_id);
                Ok(DevicePollResponse {
                    status: "failed".into(),
                    error: Some(format!("GitHub authorization failed: {error}")),
                    ..Default::default()
                })
            }
            None => Ok(DevicePollResponse {
                status: "pending".into(),
                ..Default::default()
            }),
        }
    }

    pub async fn cancel(&self, transaction_id: &str) {
        self.transactions.lock().await.remove(transaction_id);
    }

    async fn github_account(
        &self,
        api_url: &str,
        token: &str,
    ) -> Result<Option<String>, AgentError> {
        let response = self
            .http
            .get(format!("{api_url}/user"))
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        if !response.status().is_success() {
            return Ok(None);
        }
        let value: serde_json::Value = response
            .json()
            .await
            .map_err(|error| AgentError::Provider(error.to_string()))?;
        Ok(value
            .get("login")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned))
    }
}

#[derive(Debug, Deserialize)]
struct DeviceResponse {
    verification_uri: String,
    user_code: String,
    device_code: String,
    interval: u64,
}
#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
}

pub fn copilot_api_base_url(enterprise_url: &str) -> Result<Option<Url>, AgentError> {
    if enterprise_url.trim().is_empty() {
        return Ok(None);
    }
    let url = Url::parse(enterprise_url.trim())
        .or_else(|_| Url::parse(&format!("https://{}", enterprise_url.trim())))
        .map_err(|error| AgentError::Provider(format!("invalid GitHub Enterprise URL: {error}")))?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err(AgentError::Provider(
            "GitHub Enterprise URL must be an https host".into(),
        ));
    }
    let host = url.host_str().unwrap();
    let host = url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    Ok(Some(
        Url::parse(&format!("https://copilot-api.{host}")).map_err(|error| {
            AgentError::Provider(format!(
                "invalid GitHub Enterprise Copilot endpoint: {error}"
            ))
        })?,
    ))
}

struct GithubEndpoints {
    device: String,
    token: String,
    api: String,
}
fn github_endpoints(enterprise_url: &str) -> Result<GithubEndpoints, AgentError> {
    let trimmed = enterprise_url.trim();
    if trimmed.is_empty() {
        return Ok(GithubEndpoints {
            device: "https://github.com/login/device/code".into(),
            token: "https://github.com/login/oauth/access_token".into(),
            api: "https://api.github.com".into(),
        });
    }
    let url = Url::parse(trimmed)
        .or_else(|_| Url::parse(&format!("https://{trimmed}")))
        .map_err(|error| AgentError::Provider(format!("invalid GitHub Enterprise URL: {error}")))?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err(AgentError::Provider(
            "GitHub Enterprise URL must be an https host".into(),
        ));
    }
    let origin = format!("{}://{}", url.scheme(), url.host_str().unwrap());
    Ok(GithubEndpoints {
        device: format!("{origin}/login/device/code"),
        token: format!("{origin}/login/oauth/access_token"),
        api: format!("{origin}/api/v3"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[test]
    fn catalog_auth_methods_are_explicit_and_do_not_imply_oauth() {
        let copilot = auth_methods(&CatalogProvider {
            id: "github-copilot".into(),
            ..Default::default()
        });
        assert_eq!(copilot[0].kind, "device");
        assert_eq!(copilot[1].kind, "environment");
        let openai = auth_methods(&CatalogProvider {
            id: "openai".into(),
            env: vec!["OPENAI_API_KEY".into()],
            ..Default::default()
        });
        assert_eq!(
            openai
                .iter()
                .map(|method| method.kind.as_str())
                .collect::<Vec<_>>(),
            ["api_key", "environment"]
        );
        let ollama = auth_methods(&CatalogProvider {
            id: "ollama".into(),
            ..Default::default()
        });
        assert_eq!(ollama[0].kind, "none");
        assert!(copilot_api_base_url("https://ghe.example.com")
            .unwrap()
            .is_some_and(|url| url.as_str() == "https://copilot-api.ghe.example.com/"));
        assert!(copilot_api_base_url("http://ghe.example.com").is_err());
    }

    #[tokio::test]
    async fn github_device_flow_stores_token_and_account() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/login/device/code"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "verification_uri":"https://github.com/login/device",
                "user_code":"ABCD-1234",
                "device_code":"device-1",
                "interval":1
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token":"copilot-token"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"login":"octocat"})),
            )
            .mount(&server)
            .await;
        let manager = ModelAuthManager::with_test_origin(server.uri());
        let started = manager
            .start_device(DeviceStartRequest {
                provider_id: "github-copilot".into(),
                provider_config_id: "copilot-main".into(),
                enterprise_url: String::new(),
            })
            .await
            .unwrap();
        assert_eq!(started.user_code, "ABCD-1234");
        let temp = tempfile::tempdir().unwrap();
        let store = WorkSecretStore::new(temp.path().join("work.db"));
        let completed = manager
            .poll_device(
                DevicePollRequest {
                    transaction_id: started.transaction_id,
                },
                &store,
            )
            .await
            .unwrap();
        assert_eq!(completed.status, "complete");
        assert_eq!(completed.account.as_deref(), Some("octocat"));
        assert_eq!(
            store
                .get("model_provider:default:copilot-main")
                .unwrap()
                .as_deref(),
            Some("copilot-token")
        );
    }
}
