use bt_auth::CredentialResolver;
use bt_core::{BelltowerConfig, CredentialKind, Result};
use bt_tools::effective_web_search_backend;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebBackendCredentialState {
    Disabled,
    Configured,
    Missing,
    Unsupported,
    LookupFailed,
}

#[derive(Debug)]
pub struct WebBackendInspection {
    pub backend_id: String,
    pub state: WebBackendCredentialState,
    pub auth_source: Option<String>,
    pub auth_tried_sources: Vec<String>,
}

#[derive(Debug)]
pub struct WebRetrievalInspection {
    pub configured_search_backend: Option<String>,
    pub effective_search_backend: Result<String>,
    pub fetch_backend: String,
    pub backends: Vec<WebBackendInspection>,
}

/// Report local configuration and key presence. Authentication is tested separately.
pub fn inspect_web_status(config: &BelltowerConfig) -> Result<WebRetrievalInspection> {
    let resolver = CredentialResolver::new()?;
    let mut credentials = Vec::new();
    let mut backends = Vec::with_capacity(config.web.backends.len());
    for backend in &config.web.backends {
        let mut auth_source = None;
        let mut auth_tried_sources = Vec::new();
        let state = if !backend.enabled {
            WebBackendCredentialState::Disabled
        } else if bt_auth::vault::allowed(&backend.credential_descriptor()) {
            auth_source = Some("OpenSci".into());
            auth_tried_sources.push("OpenSci".into());
            credentials.push(backend.id.as_str());
            WebBackendCredentialState::Configured
        } else {
            match resolver.resolve(&backend.credential_descriptor()) {
                Ok(Some(credential)) => {
                    auth_source = Some(credential.source);
                    auth_tried_sources = credential.tried_sources;
                    if credential.kind == CredentialKind::ApiKey {
                        credentials.push(backend.id.as_str());
                        WebBackendCredentialState::Configured
                    } else {
                        WebBackendCredentialState::Unsupported
                    }
                }
                Ok(None) => WebBackendCredentialState::Missing,
                Err(_) => WebBackendCredentialState::LookupFailed,
            }
        };
        backends.push(WebBackendInspection {
            backend_id: backend.id.clone(),
            state,
            auth_source,
            auth_tried_sources,
        });
    }

    Ok(WebRetrievalInspection {
        configured_search_backend: config.web.search_backend.clone(),
        effective_search_backend: effective_web_search_backend(&config.web, &credentials),
        fetch_backend: config.web.fetch_backend.clone(),
        backends,
    })
}

#[cfg(test)]
mod tests {
    use super::{WebBackendCredentialState, inspect_web_status};
    use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
    use bt_core::{BelltowerConfig, ToolContext, traits::ToolExecutor};
    use bt_tools::{WebSearchCredential, WebSearchTool};
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn status_selects_the_adapter_that_receives_the_search_without_probing_it() {
        const KEY: &str = "fixture-only-search-key";
        let requests = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/responses",
                post(
                    |State(hits): State<Arc<AtomicUsize>>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
                        assert_eq!(body["input"], "find a source");
                        hits.fetch_add(1, Ordering::Relaxed);
                        Json(json!({
                            "status": "completed",
                            "output": [{
                                "type": "web_search_call",
                                "status": "completed",
                                "action": {"type":"search", "sources": [{
                                    "type": "url", "url": "https://example.org/paper"
                                }]}
                            }]
                        }))
                    },
                ),
            )
            .with_state(Arc::clone(&requests));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let directory = tempfile::tempdir().unwrap();
        let key = directory.path().join("key");
        std::fs::write(&key, KEY).unwrap();
        let mut config = BelltowerConfig::from_embedded().unwrap();
        for backend in &mut config.web.backends {
            backend.id = format!("fixture-{}", backend.id);
            backend.auth_sources.clear();
        }
        let backend = &mut config.web.backends[1];
        backend.base_url = url.parse().unwrap();
        backend.auth_sources = vec![format!("file:{}", key.display())];
        let credential = WebSearchCredential {
            backend_id: backend.id.clone(),
            api_key: KEY.to_owned(),
        };

        let status = inspect_web_status(&config).unwrap();
        assert!(!format!("{status:?}").contains(KEY));
        assert_eq!(status.backends[0].state, WebBackendCredentialState::Missing);
        assert_eq!(
            status.backends[1].state,
            WebBackendCredentialState::Configured
        );
        assert_eq!(
            status.backends[2].state,
            WebBackendCredentialState::Disabled
        );
        assert_eq!(status.effective_search_backend.unwrap(), "fixture-openai");
        assert_eq!(status.fetch_backend, "direct_http");
        assert_eq!(requests.load(Ordering::Relaxed), 0);

        let result = WebSearchTool::new_with_credentials(config.web.clone(), vec![credential])
            .execute(
                json!({"query":"find a source"}),
                ToolContext::new(".".into(), bt_core::ToolCallId::new("test-call")),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(result.output["backend"], "fixture-openai");
        assert!(!result.output.to_string().contains(KEY));
        assert_eq!(requests.load(Ordering::Relaxed), 1);

        config.web.search_backend = Some("fixture-exa".to_owned());
        let unavailable = inspect_web_status(&config).unwrap();
        assert!(unavailable.effective_search_backend.is_err());
        assert_eq!(requests.load(Ordering::Relaxed), 1);
    }
}
