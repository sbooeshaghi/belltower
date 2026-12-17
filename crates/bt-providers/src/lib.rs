#![forbid(unsafe_code)]

mod anthropic;
mod openai;
mod recovery;
mod transport;
pub use recovery::ProviderRoutes;

use bt_core::{BelltowerError, ConnectionDescriptor, Result, RuntimeCredential, traits::Provider};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

/// One HTTP client (connection pool) shared by every provider instance.
/// Providers were previously constructed per turn, each with a fresh client,
/// paying a TLS handshake per turn. Streaming responses are read
/// incrementally, so only connect/read-stall guards are set here — never a
/// total request timeout, which would kill long completions.
pub fn shared_http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let mut builder = reqwest::Client::builder()
                // A gateway key and the request body are scoped to the selected base URL.
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(300))
                .pool_idle_timeout(Duration::from_secs(90))
                .tcp_keepalive(Duration::from_secs(60));
            // A site may use an internal certificate authority. Only the host
            // operator can add trust roots. TLS verification stays enabled.
            if let Some(path) = std::env::var_os("BELLTOWER_PROVIDER_CA_FILE")
                && let Ok(pem) = std::fs::read(path)
                && let Ok(certs) = reqwest::Certificate::from_pem_bundle(&pem)
            {
                for cert in certs {
                    builder = builder.add_root_certificate(cert);
                }
            }
            builder
                .build()
                .expect("default TLS-capable HTTP client must construct")
        })
        .clone()
}

/// Fetch a model list without including endpoint URLs or provider error bodies in diagnostics.
async fn model_catalog(request: reqwest::RequestBuilder) -> Result<serde_json::Value> {
    let response = request.send().await.map_err(|error| {
        if error.is_connect() || error.is_timeout() {
            BelltowerError::ProviderCatalogUnreachable
        } else {
            BelltowerError::Provider("could not request the model catalog".into())
        }
    })?;
    if !response.status().is_success() {
        return Err(BelltowerError::ProviderCatalogHttp(
            response.status().as_u16(),
        ));
    }
    response
        .json()
        .await
        .map_err(|_| BelltowerError::Provider("invalid model catalog JSON".into()))
}

fn catalog_rows(payload: &serde_json::Value) -> Result<&[serde_json::Value]> {
    let rows = payload["data"].as_array().ok_or_else(|| {
        BelltowerError::Provider("model catalog response has no data array".into())
    })?;
    if rows.iter().any(|row| catalog_model_id(row).is_none()) {
        return Err(BelltowerError::Provider(
            "model catalog response has an invalid model ID".into(),
        ));
    }
    Ok(rows)
}

fn catalog_model_id(row: &serde_json::Value) -> Option<&str> {
    row["id"].as_str().filter(|id| !id.trim().is_empty())
}

pub use anthropic::AnthropicProvider;
pub use bt_core::sse::{SseEvent, SseParser};
pub use openai::{OpenAiCompatibleProvider, openrouter_generation_receipt};

#[must_use]
pub fn connection_supported(connection: &ConnectionDescriptor) -> bool {
    matches!(
        connection.provider.as_str(),
        "openai-compatible" | "openai" | "ollama" | "kimi" | "openrouter" | "anthropic"
    )
}

/// Select the live adapter's history projection without constructing a provider.
#[must_use]
pub fn reasoning_replay_sizer(profile: &str) -> Option<bt_core::ReplaySizer> {
    match profile {
        "anthropic" => Some(anthropic::replay_chars),
        other => openai::reasoning_replay_sizer(other),
    }
}

pub fn provider_for_connection(
    connection: &ConnectionDescriptor,
    credential: Option<RuntimeCredential>,
) -> Result<Arc<dyn Provider>> {
    ProviderRoutes::default().provider_for_connection(connection, credential)
}

impl ProviderRoutes {
    pub fn provider_for_connection(
        &self,
        connection: &ConnectionDescriptor,
        credential: Option<RuntimeCredential>,
    ) -> Result<Arc<dyn Provider>> {
        match connection.provider.as_str() {
            "openai-compatible" | "openai" | "ollama" | "kimi" | "openrouter" => {
                let mut provider = OpenAiCompatibleProvider::new(
                    connection.provider_profile(),
                    connection.base_url.clone(),
                    openai_auth_token(credential)?,
                )?;
                provider.routes = self.clone();
                Ok(Arc::new(provider))
            }
            "anthropic" => {
                let mut provider = AnthropicProvider::new(
                    connection.id.to_string(),
                    connection.base_url.clone(),
                    anthropic_api_key(credential)?,
                )?;
                provider.routes = self.clone();
                Ok(Arc::new(provider))
            }
            other => Err(BelltowerError::Unsupported(format!(
                "provider `{other}` is not implemented yet"
            ))),
        }
    }
}

fn openai_auth_token(credential: Option<RuntimeCredential>) -> Result<Option<String>> {
    match credential {
        None => Ok(None),
        Some(RuntimeCredential::ApiKey { secret }) => Ok(Some(secret)),
        Some(RuntimeCredential::BearerToken { access_token, .. }) => Ok(Some(access_token)),
        Some(other) => Err(BelltowerError::Unsupported(format!(
            "provider `openai-compatible` does not support {} runtime credentials",
            runtime_credential_label(&other)
        ))),
    }
}

fn anthropic_api_key(credential: Option<RuntimeCredential>) -> Result<Option<String>> {
    match credential {
        None => Ok(None),
        Some(RuntimeCredential::ApiKey { secret }) => Ok(Some(secret)),
        Some(other) => Err(BelltowerError::Unsupported(format!(
            "provider `anthropic` does not support {} runtime credentials",
            runtime_credential_label(&other)
        ))),
    }
}

fn runtime_credential_label(credential: &RuntimeCredential) -> &'static str {
    match credential {
        RuntimeCredential::ApiKey { .. } => "api_key",
        RuntimeCredential::BearerToken { .. } => "bearer_token",
        RuntimeCredential::JsonDocument { .. } => "json_document",
    }
}

#[cfg(test)]
mod tests {
    use super::provider_for_connection;
    use bt_core::{
        ConnectionAuthMethodDescriptor, ConnectionDescriptor, ConnectionId, CredentialMetadata,
        RuntimeCredential,
    };
    use url::Url;

    fn test_connection(provider: &str) -> ConnectionDescriptor {
        ConnectionDescriptor {
            id: ConnectionId::new(provider),
            provider: provider.to_owned(),
            base_url: Url::parse("https://example.com/v1").expect("url"),
            default_model: "test-model".to_owned(),
            auth_methods: Vec::<ConnectionAuthMethodDescriptor>::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }
    }

    #[test]
    fn openai_compatible_accepts_bearer_tokens() {
        let provider = provider_for_connection(
            &test_connection("openai-compatible"),
            Some(RuntimeCredential::BearerToken {
                access_token: "oauth-access".to_owned(),
                refresh_token: Some("refresh".to_owned()),
                metadata: CredentialMetadata::default(),
            }),
        );
        assert!(provider.is_ok());
    }

    #[test]
    fn anthropic_rejects_non_api_key_runtime_credentials() {
        let result = provider_for_connection(
            &test_connection("anthropic"),
            Some(RuntimeCredential::BearerToken {
                access_token: "oauth-access".to_owned(),
                refresh_token: None,
                metadata: CredentialMetadata::default(),
            }),
        );
        let error = match result {
            Ok(_) => panic!("anthropic should reject bearer tokens"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("bearer_token"));
    }

    #[test]
    fn subscription_bridges_cannot_run_scientific_sessions() {
        for id in ["openai-chatgpt", "claude-cli"] {
            let connection = test_connection(id);
            assert!(!super::connection_supported(&connection));
            assert!(provider_for_connection(&connection, None).is_err());
        }
    }
}
