#![forbid(unsafe_code)]

pub mod installation_keys;
mod web;

pub use web::{
    WebBackendCredentialState, WebBackendInspection, WebRetrievalInspection, inspect_web_status,
};

use bt_auth::{CredentialResolver, ResolvedCredential, auth_storage_summary};
use bt_core::{
    AuthMethodKind, BelltowerConfig, BelltowerError, ConnectionAuthState, ConnectionDescriptor,
    ConnectionModelInventory, ConnectionModelOption, ConnectionModelSource,
    ConnectionReadinessInspection, ConnectionReadinessState, ConnectionStatus,
    ConnectionSupportState, CredentialKind, ModelBackendDescriptor, ModelBackendStatus, Result,
    StatusInspection,
};
use bt_models::{LocalModelManager, observed_backend_for_endpoint};
use bt_providers::{connection_supported, provider_for_connection};
use std::collections::BTreeSet;
use std::time::Duration;
use url::Url;

pub async fn inspect_status(config: &BelltowerConfig) -> Result<StatusInspection> {
    let resolver = CredentialResolver::new()?;
    let mut connections = Vec::with_capacity(config.connections.len());
    for connection in &config.connections {
        connections.push(inspect_connection(config, connection, &resolver).await?);
    }
    Ok(StatusInspection {
        auth_storage: auth_storage_summary(None)?,
        default_connection: config.defaults.default_connection.clone(),
        connections,
    })
}

pub struct StatusWithModels {
    pub status: StatusInspection,
    pub connection_models: Vec<ConnectionModelInventory>,
    pub local_backends: Vec<ModelBackendDescriptor>,
}

/// Inspect all diagnostic views from one catalog observation per remote connection
/// and one discovery pass across local backends.
pub async fn inspect_status_with_models(config: &BelltowerConfig) -> Result<StatusWithModels> {
    let resolver = CredentialResolver::new()?;
    let local_backends = LocalModelManager::from_config(config)?.backends().await;
    let mut connections = Vec::with_capacity(config.connections.len());
    let mut connection_models = Vec::with_capacity(config.connections.len());
    for connection in &config.connections {
        if connection.id == bt_core::ConnectionId::new("local") {
            let credential = resolve_credential_for_readiness(&resolver, connection).await;
            let base_probe = connection_base_probe(config, connection, &credential).await?;
            let backend = if can_discover_local_backend(connection, &credential) {
                observed_backend_for_endpoint(&local_backends, &connection.base_url)
            } else {
                None
            };
            let inspection =
                local_connection_inspection(connection, &credential, base_probe, backend);
            connection_models.push(build_local_model_inventory(
                connection,
                inspection.clone(),
                backend,
            ));
            connections.push(inspection);
        } else {
            let (inspection, inventory) =
                inspect_remote_connection(config, connection, &resolver).await?;
            connections.push(inspection);
            connection_models.push(inventory);
        }
    }
    Ok(StatusWithModels {
        status: StatusInspection {
            auth_storage: auth_storage_summary(None)?,
            default_connection: config.defaults.default_connection.clone(),
            connections,
        },
        connection_models,
        local_backends,
    })
}

pub async fn inspect_connection_status(
    config: &BelltowerConfig,
    connection_id: &bt_core::ConnectionId,
) -> Result<ConnectionReadinessInspection> {
    inspect_connection_model_status(config, connection_id, None, None).await
}

pub async fn inspect_connection_status_with_timeout(
    config: &BelltowerConfig,
    connection_id: &bt_core::ConnectionId,
    timeout: Duration,
) -> Result<ConnectionReadinessInspection> {
    inspect_connection_model_status(config, connection_id, None, Some(timeout)).await
}

/// Check the model selected for this launch without changing the connection's saved default.
pub async fn inspect_connection_model_status(
    config: &BelltowerConfig,
    connection_id: &bt_core::ConnectionId,
    model: Option<&str>,
    timeout: Option<Duration>,
) -> Result<ConnectionReadinessInspection> {
    let mut connection = find_connection(config, connection_id)?.clone();
    if let Some(model) = model {
        model.clone_into(&mut connection.default_model);
    }
    let resolver = CredentialResolver::new()?;
    let probe = inspect_connection(config, &connection, &resolver);
    let Some(timeout) = timeout else {
        return probe.await;
    };
    match tokio::time::timeout(timeout, probe).await {
        Ok(inspection) => inspection,
        Err(_) => Ok(connection_timeout_inspection(&connection, timeout)),
    }
}

/// Validate the selected local model against a backend already observed for this connection.
pub async fn inspect_local_connection_model_status(
    config: &BelltowerConfig,
    model: &str,
    backend: Option<&ModelBackendDescriptor>,
) -> Result<ConnectionReadinessInspection> {
    let mut connection = find_connection(config, &bt_core::ConnectionId::new("local"))?.clone();
    model.clone_into(&mut connection.default_model);
    let resolver = CredentialResolver::new()?;
    let credential = resolve_credential_for_readiness(&resolver, &connection).await;
    let base_probe = connection_base_probe(config, &connection, &credential).await?;
    Ok(local_connection_inspection(
        &connection,
        &credential,
        base_probe,
        backend,
    ))
}

pub async fn inspect_connection_models(
    config: &BelltowerConfig,
) -> Result<Vec<ConnectionModelInventory>> {
    let resolver = CredentialResolver::new()?;
    let mut inventories = Vec::with_capacity(config.connections.len());
    for connection in &config.connections {
        inventories
            .push(inspect_connection_model_inventory_inner(config, connection, &resolver).await?);
    }
    Ok(inventories)
}

pub async fn inspect_connection_model_inventory(
    config: &BelltowerConfig,
    connection_id: &bt_core::ConnectionId,
) -> Result<ConnectionModelInventory> {
    let connection = find_connection(config, connection_id)?;
    let resolver = CredentialResolver::new()?;
    inspect_connection_model_inventory_inner(config, connection, &resolver).await
}

pub async fn inspect_model_endpoints(
    config: &BelltowerConfig,
    connection_id: &bt_core::ConnectionId,
    model: &str,
) -> Result<Vec<bt_core::ModelEndpoint>> {
    let connection = find_connection(config, connection_id)?;
    let credential = CredentialResolver::new()?.resolve_fresh(connection).await?;
    let provider = provider_for_connection(
        connection,
        credential
            .as_ref()
            .map(ResolvedCredential::runtime_credential),
    )?;
    provider.model_endpoints(model).await
}

fn find_connection<'a>(
    config: &'a BelltowerConfig,
    connection_id: &bt_core::ConnectionId,
) -> Result<&'a ConnectionDescriptor> {
    config
        .connections
        .iter()
        .find(|connection| &connection.id == connection_id)
        .ok_or_else(|| BelltowerError::Config(format!("connection `{connection_id}` not found")))
}

async fn inspect_connection_model_inventory_inner(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    resolver: &CredentialResolver,
) -> Result<ConnectionModelInventory> {
    if connection.id == bt_core::ConnectionId::new("local") {
        let credential = resolve_credential_for_readiness(resolver, connection).await;
        return inspect_local_connection_model_inventory(config, connection, credential).await;
    }
    Ok(inspect_remote_connection(config, connection, resolver)
        .await?
        .1)
}

async fn inspect_local_connection_model_inventory(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    credential: ReadinessCredential,
) -> Result<ConnectionModelInventory> {
    let base_probe = connection_base_probe(config, connection, &credential).await?;
    let backend = if can_discover_local_backend(connection, &credential) {
        // A backend can expose models even when the configured inference endpoint is down.
        match discover_local_backend(config, &connection.base_url).await {
            Ok(backend) => backend,
            Err(error) if base_probe.ready => return Err(error),
            Err(_) => None,
        }
    } else {
        None
    };
    let inspection =
        local_connection_inspection(connection, &credential, base_probe, backend.as_ref());
    Ok(build_local_model_inventory(
        connection,
        inspection,
        backend.as_ref(),
    ))
}

fn can_discover_local_backend(
    connection: &ConnectionDescriptor,
    credential: &ReadinessCredential,
) -> bool {
    credential.error.is_none() && connection_supported(connection)
}

fn local_connection_inspection(
    connection: &ConnectionDescriptor,
    credential: &ReadinessCredential,
    base_probe: ConnectionProbe,
    backend: Option<&ModelBackendDescriptor>,
) -> ConnectionReadinessInspection {
    connection_inspection_from_probe(
        connection,
        credential,
        augment_local_probe(connection, base_probe, backend),
    )
}

fn build_local_model_inventory(
    connection: &ConnectionDescriptor,
    inspection: ConnectionReadinessInspection,
    backend: Option<&ModelBackendDescriptor>,
) -> ConnectionModelInventory {
    let (discovered_source, discovered_models) = backend
        .map(|backend| {
            (
                Some(backend.label.clone()),
                backend
                    .available_models
                    .iter()
                    .cloned()
                    .map(ConnectionModelOption::discovered)
                    .collect(),
            )
        })
        .unwrap_or_default();
    build_connection_model_inventory(connection, inspection, discovered_source, discovered_models)
}

async fn inspect_remote_connection(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    resolver: &CredentialResolver,
) -> Result<(ConnectionReadinessInspection, ConnectionModelInventory)> {
    let credential = resolve_credential_for_readiness(resolver, connection).await;
    let (probe, source, models) = match preflight_connection(connection, &credential) {
        Some(probe) => (probe, None, Vec::new()),
        None => observe_remote_catalog(config, connection, credential.credential.as_ref()).await?,
    };
    let inspection = connection_inspection_from_probe(connection, &credential, probe);
    let inventory =
        build_connection_model_inventory(connection, inspection.clone(), source, models);
    Ok((inspection, inventory))
}

async fn observe_remote_catalog(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    credential: Option<&ResolvedCredential>,
) -> Result<(ConnectionProbe, Option<String>, Vec<ConnectionModelOption>)> {
    let timeout = Duration::from_millis(config.models.request_timeout_ms.max(1_000));
    let source_suffix = credential
        .map(|credential| format!(" via {}", credential_summary(credential)))
        .unwrap_or_default();
    let provider = provider_for_connection(
        connection,
        credential.map(ResolvedCredential::runtime_credential),
    )?;

    let (state, status) = match tokio::time::timeout(timeout, provider.model_options()).await {
        Ok(Ok(models)) => {
            let source = (!models.is_empty()).then_some(connection.provider.clone());
            let probe =
                remote_model_discovery_probe(connection, source.as_deref(), &models, source_suffix);
            return Ok((probe, source, models));
        }
        Ok(Err(BelltowerError::ProviderCatalogHttp(status)))
            if matches!(status, 403 | 404 | 405 | 501) && allows_unlisted_model(connection) =>
        {
            (
                ConnectionReadinessState::CatalogUnavailable,
                format!(
                    "model catalog returned HTTP {status}; send a message to check the configured model"
                ),
            )
        }
        Ok(Err(BelltowerError::ProviderCatalogHttp(status @ (401 | 403)))) => (
            ConnectionReadinessState::Degraded,
            format!("model catalog returned HTTP {status}"),
        ),
        Ok(Err(BelltowerError::ProviderCatalogUnreachable)) => (
            ConnectionReadinessState::Unreachable,
            "could not reach the model catalog".into(),
        ),
        Ok(Err(error)) => (
            ConnectionReadinessState::ValidationFailed,
            format!("validation failed: {error}"),
        ),
        Err(_) => (
            ConnectionReadinessState::Unreachable,
            format!("model catalog timed out after {} ms", timeout.as_millis()),
        ),
    };
    let probe = ConnectionProbe {
        state,
        ready: false,
        status: format!("{status}{source_suffix}"),
    };
    Ok((probe, None, Vec::new()))
}

fn allows_unlisted_model(connection: &ConnectionDescriptor) -> bool {
    !connection.default_model.trim().is_empty()
        && matches!(
            connection.provider_profile(),
            "openai-compatible" | "anthropic"
        )
        && connection.base_url.host_str() != Some("api.anthropic.com")
}

fn remote_model_discovery_probe(
    connection: &ConnectionDescriptor,
    discovered_source: Option<&str>,
    raw_discovered_models: &[ConnectionModelOption],
    source_suffix: String,
) -> ConnectionProbe {
    if raw_discovered_models.is_empty() {
        return ConnectionProbe {
            state: ConnectionReadinessState::Ready,
            ready: true,
            status: format!("healthy{source_suffix}"),
        };
    }

    let discovered_models = curated_connection_models(connection, raw_discovered_models.to_vec());
    if discovered_models.iter().any(|model| {
        connection.matches_discovered_model(&connection.default_model, &model.model_id)
    }) {
        return ConnectionProbe {
            state: ConnectionReadinessState::Ready,
            ready: true,
            status: format!("healthy{source_suffix}"),
        };
    }

    let discovered_source = discovered_source.unwrap_or(&connection.provider);
    ConnectionProbe {
        state: ConnectionReadinessState::ConfiguredModelUnavailable,
        ready: false,
        status: format!(
            "healthy{source_suffix}, but configured model `{}` is not available on {}",
            connection.default_model, discovered_source
        ),
    }
}

async fn inspect_connection(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    resolver: &CredentialResolver,
) -> Result<ConnectionReadinessInspection> {
    if connection.id != bt_core::ConnectionId::new("local") {
        return Ok(inspect_remote_connection(config, connection, resolver)
            .await?
            .0);
    }
    let credential = resolve_credential_for_readiness(resolver, connection).await;
    let base_probe = connection_base_probe(config, connection, &credential).await?;
    if !base_probe.ready {
        return Ok(connection_inspection_from_probe(
            connection,
            &credential,
            base_probe,
        ));
    }
    let backend = discover_local_backend(config, &connection.base_url).await?;
    Ok(local_connection_inspection(
        connection,
        &credential,
        base_probe,
        backend.as_ref(),
    ))
}

async fn connection_base_probe(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    credential: &ReadinessCredential,
) -> Result<ConnectionProbe> {
    if let Some(probe) = preflight_connection(connection, credential) {
        return Ok(probe);
    }
    validate_connection(
        connection,
        credential.credential.as_ref(),
        Duration::from_millis(config.models.request_timeout_ms.max(1_000)),
    )
    .await
}

fn connection_inspection_from_probe(
    connection: &ConnectionDescriptor,
    credential: &ReadinessCredential,
    probe: ConnectionProbe,
) -> ConnectionReadinessInspection {
    let (auth_state, auth_kind, auth_source, auth_tried_sources) =
        if connection.auth_sources.is_empty() {
            (ConnectionAuthState::NotRequired, None, None, Vec::new())
        } else if let Some(credential) = credential.credential.as_ref() {
            (
                ConnectionAuthState::Configured,
                Some(credential.kind.clone()),
                Some(credential.source.clone()),
                credential.tried_sources.clone(),
            )
        } else {
            (ConnectionAuthState::Missing, None, None, Vec::new())
        };

    ConnectionReadinessInspection {
        connection_id: connection.id.clone(),
        provider: connection.provider.clone(),
        default_model: connection.default_model.clone(),
        auth_methods: connection.auth_methods.clone(),
        auth_state,
        auth_kind,
        auth_source,
        auth_tried_sources,
        support_state: connection_support_state(connection),
        readiness_state: probe.state,
        probe_ready: probe.ready,
        probe_status: probe.status,
    }
}

fn connection_support_state(connection: &ConnectionDescriptor) -> ConnectionSupportState {
    if connection_supported(connection) {
        ConnectionSupportState::RuntimeSupported
    } else {
        ConnectionSupportState::Planned
    }
}

fn connection_timeout_inspection(
    connection: &ConnectionDescriptor,
    timeout: Duration,
) -> ConnectionReadinessInspection {
    ConnectionReadinessInspection {
        connection_id: connection.id.clone(),
        provider: connection.provider.clone(),
        default_model: connection.default_model.clone(),
        auth_methods: connection.auth_methods.clone(),
        // Timeout is a launch-time probe result, not proof that auth is missing.
        // Keep auth configured so callers do not open setup just because a
        // remote readiness check was intentionally bounded.
        auth_state: if connection.auth_sources.is_empty() {
            ConnectionAuthState::NotRequired
        } else {
            ConnectionAuthState::Configured
        },
        auth_kind: None,
        auth_source: None,
        auth_tried_sources: Vec::new(),
        support_state: if connection_supported(connection) {
            ConnectionSupportState::RuntimeSupported
        } else {
            ConnectionSupportState::Planned
        },
        readiness_state: ConnectionReadinessState::Unreachable,
        probe_ready: false,
        probe_status: format!(
            "startup readiness timed out after {} ms; full readiness will refresh after launch",
            timeout.as_millis()
        ),
    }
}

#[derive(Clone, Debug)]
struct ReadinessCredential {
    credential: Option<ResolvedCredential>,
    error: Option<String>,
}

async fn resolve_credential_for_readiness(
    resolver: &CredentialResolver,
    connection: &ConnectionDescriptor,
) -> ReadinessCredential {
    if !connection_supported(connection) {
        return ReadinessCredential {
            credential: None,
            error: None,
        };
    }
    match resolver.resolve_fresh(connection).await {
        Ok(credential) => ReadinessCredential {
            credential,
            error: None,
        },
        Err(error) => ReadinessCredential {
            credential: None,
            error: Some(error.to_string()),
        },
    }
}

fn credential_resolution_failure_probe(error: &str) -> ConnectionProbe {
    ConnectionProbe {
        state: ConnectionReadinessState::ValidationFailed,
        ready: false,
        status: format!("auth resolution failed: {error}"),
    }
}

fn build_connection_model_inventory(
    connection: &ConnectionDescriptor,
    inspection: ConnectionReadinessInspection,
    discovered_source: Option<String>,
    discovered_models: Vec<ConnectionModelOption>,
) -> ConnectionModelInventory {
    let mut models = curated_connection_models(connection, discovered_models);
    if discovered_source.is_some() {
        if let Some(index) = models
            .iter()
            .position(|m| m.model_id == connection.default_model)
        {
            let mut default = models.remove(index);
            default.source = ConnectionModelSource::Default;
            models.insert(0, default);
        }
    } else {
        let mut seen = BTreeSet::new();
        for (id, source) in
            std::iter::once((&connection.default_model, ConnectionModelSource::Default)).chain(
                connection
                    .model_fallbacks
                    .iter()
                    .map(|id| (id, ConnectionModelSource::Fallback)),
            )
        {
            if !id.trim().is_empty() && seen.insert(id) {
                models.push(ConnectionModelOption {
                    model_id: id.clone(),
                    source,
                    details: None,
                });
            }
        }
    }

    ConnectionModelInventory {
        connection_id: inspection.connection_id,
        provider: inspection.provider,
        default_model: inspection.default_model,
        auth_methods: inspection.auth_methods,
        auth_state: inspection.auth_state,
        auth_source: inspection.auth_source,
        support_state: inspection.support_state,
        readiness_state: inspection.readiness_state,
        probe_ready: inspection.probe_ready,
        probe_status: inspection.probe_status,
        discovered_source,
        models,
    }
}

fn curated_connection_models(
    connection: &ConnectionDescriptor,
    discovered_models: Vec<ConnectionModelOption>,
) -> Vec<ConnectionModelOption> {
    if connection.discoverable_model_selectors.is_empty() {
        let mut seen = BTreeSet::new();
        return discovered_models
            .into_iter()
            .filter(|m| !m.model_id.trim().is_empty() && seen.insert(m.model_id.clone()))
            .collect();
    }

    let mut curated = Vec::new();
    let mut seen = BTreeSet::new();
    for selector in &connection.discoverable_model_selectors {
        for model in &discovered_models {
            if model.model_id.trim().is_empty()
                || !selector.matches(&model.model_id)
                || !seen.insert(model.model_id.clone())
            {
                continue;
            }
            curated.push(model.clone());
        }
    }
    curated
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ConnectionProbe {
    state: ConnectionReadinessState,
    ready: bool,
    status: String,
}

fn preflight_connection(
    connection: &ConnectionDescriptor,
    credential: &ReadinessCredential,
) -> Option<ConnectionProbe> {
    if let Some(error) = credential.error.as_deref() {
        return Some(credential_resolution_failure_probe(error));
    }

    if !connection_supported(connection) {
        return Some(ConnectionProbe {
            state: ConnectionReadinessState::RuntimeUnsupported,
            ready: false,
            status: "planned; provider not implemented yet".to_owned(),
        });
    }

    if !connection.auth_sources.is_empty() && credential.credential.is_none() {
        return Some(ConnectionProbe {
            state: ConnectionReadinessState::MissingAuth,
            ready: false,
            status: format!(
                "missing auth; run `belltower provider connect {}`",
                connection.id
            ),
        });
    }

    if let Some(credential) = credential.credential.as_ref()
        && !credential_supported_by_connection(connection, credential)
    {
        return Some(ConnectionProbe {
            state: ConnectionReadinessState::UnsupportedAuthMethod,
            ready: false,
            status: format!(
                "configured {}, but `{}` currently supports {}",
                credential_summary(credential),
                connection.id,
                supported_auth_methods_summary(connection)
            ),
        });
    }

    None
}

async fn validate_connection(
    connection: &ConnectionDescriptor,
    credential: Option<&ResolvedCredential>,
    timeout: Duration,
) -> Result<ConnectionProbe> {
    let provider = provider_for_connection(
        connection,
        credential.map(ResolvedCredential::runtime_credential),
    )?;

    let source_suffix = credential
        .map(|credential| format!(" via {}", credential_summary(credential)))
        .unwrap_or_default();

    let status = tokio::time::timeout(timeout, provider.validate()).await;
    let probe = match status {
        Ok(Ok(ConnectionStatus::Healthy)) => ConnectionProbe {
            state: ConnectionReadinessState::Ready,
            ready: true,
            status: format!("healthy{source_suffix}"),
        },
        Ok(Ok(ConnectionStatus::Degraded { reason })) => ConnectionProbe {
            state: ConnectionReadinessState::Degraded,
            ready: false,
            status: format!("degraded: {reason}{source_suffix}"),
        },
        Ok(Ok(ConnectionStatus::Unreachable { reason })) => ConnectionProbe {
            state: ConnectionReadinessState::Unreachable,
            ready: false,
            status: format!("unreachable: {reason}{source_suffix}"),
        },
        Ok(Ok(ConnectionStatus::Unknown)) => ConnectionProbe {
            state: ConnectionReadinessState::UnknownState,
            ready: false,
            status: format!("unknown state{source_suffix}"),
        },
        Ok(Err(error)) => ConnectionProbe {
            state: ConnectionReadinessState::ValidationFailed,
            ready: false,
            status: format!("validation failed: {error}{source_suffix}"),
        },
        Err(_) => ConnectionProbe {
            state: ConnectionReadinessState::Unreachable,
            ready: false,
            status: format!(
                "unreachable: timed out after {} ms{source_suffix}",
                timeout.as_millis()
            ),
        },
    };
    Ok(probe)
}

fn credential_summary(credential: &ResolvedCredential) -> String {
    let kind = match credential.kind {
        CredentialKind::ApiKey => "secret",
        CredentialKind::OAuthToken => "oauth token",
        CredentialKind::JsonDocument => "json credentials",
    };
    if credential.tried_sources.is_empty() {
        format!("{kind} from {}", credential.source)
    } else {
        format!(
            "{kind} from {} (tried: {})",
            credential.source,
            credential.tried_sources.join(" -> ")
        )
    }
}

fn credential_supported_by_connection(
    connection: &ConnectionDescriptor,
    credential: &ResolvedCredential,
) -> bool {
    if connection.auth_methods.is_empty() {
        return true;
    }

    connection
        .auth_methods
        .iter()
        .any(|method| auth_method_matches_credential(&method.kind, &credential.kind))
}

fn auth_method_matches_credential(method: &AuthMethodKind, credential: &CredentialKind) -> bool {
    matches!(
        (method, credential),
        (AuthMethodKind::ApiKey, CredentialKind::ApiKey)
            | (AuthMethodKind::OAuthBrowser, CredentialKind::OAuthToken)
            | (AuthMethodKind::OAuthDeviceCode, CredentialKind::OAuthToken)
            | (AuthMethodKind::JsonDocument, CredentialKind::JsonDocument)
    )
}

fn supported_auth_methods_summary(connection: &ConnectionDescriptor) -> String {
    if connection.auth_methods.is_empty() {
        return "the configured auth path".to_owned();
    }

    connection
        .auth_methods
        .iter()
        .map(|method| method.label.clone())
        .collect::<Vec<_>>()
        .join(", ")
}

/// An empty inventory provides no evidence about a specific model.
fn local_inventory_contains(backend: &ModelBackendDescriptor, model: &str) -> Option<bool> {
    (!backend.available_models.is_empty()).then(|| {
        backend
            .available_models
            .iter()
            .any(|name| name == model.trim())
    })
}

fn augment_local_probe(
    connection: &ConnectionDescriptor,
    base_probe: ConnectionProbe,
    backend: Option<&ModelBackendDescriptor>,
) -> ConnectionProbe {
    if !base_probe.ready {
        return base_probe;
    }

    let Some(backend) = backend else {
        return base_probe;
    };
    let backend_label = &backend.label;

    let Some(available) = local_inventory_contains(backend, &connection.default_model) else {
        return ConnectionProbe {
            state: ConnectionReadinessState::NoLocalModelsDetected,
            ready: false,
            status: format!(
                "healthy on {backend_label}, but no models were detected for the configured local backend"
            ),
        };
    };

    if !available {
        return ConnectionProbe {
            state: ConnectionReadinessState::ConfiguredModelUnavailable,
            ready: false,
            status: format!(
                "healthy on {backend_label}, but configured model `{}` is not available",
                connection.default_model
            ),
        };
    }

    ConnectionProbe {
        state: ConnectionReadinessState::Ready,
        ready: true,
        status: format!(
            "healthy on {backend_label} with model `{}`",
            connection.default_model
        ),
    }
}

/// Setup can retain a model while the backend is offline. Once an inventory
/// exists, validate explicit selections and prefer the configured default.
pub async fn local_model_selection(
    config: &BelltowerConfig,
    connection: &ConnectionDescriptor,
    requested: Option<&str>,
) -> Result<(String, Option<ModelBackendDescriptor>)> {
    let backend = discover_local_backend(config, &connection.base_url).await?;
    let model = requested.unwrap_or(&connection.default_model).trim();
    if model.is_empty() {
        return Err(BelltowerError::Config("model cannot be empty".into()));
    }
    if let Some(found) = &backend
        && local_inventory_contains(found, model) == Some(false)
    {
        if requested.is_some() {
            return Err(BelltowerError::Config(format!(
                "model `{model}` is not available on {}; choose one of: {}",
                found.label,
                found.available_models.join(", ")
            )));
        }
        return Ok((found.available_models[0].clone(), backend));
    }
    Ok((model.to_owned(), backend))
}

async fn discover_local_backend(
    config: &BelltowerConfig,
    endpoint: &Url,
) -> Result<Option<ModelBackendDescriptor>> {
    Ok(LocalModelManager::from_config(config)?
        .backend_for_endpoint(endpoint)
        .await)
}

pub fn backend_models_detail(backend: &ModelBackendDescriptor) -> String {
    if backend.available_models.is_empty() {
        "models=0".to_owned()
    } else {
        format!("models={}", backend.available_models.join(", "))
    }
}

pub fn format_backend_status(status: &ModelBackendStatus) -> String {
    match status {
        ModelBackendStatus::Ready => "ready".to_owned(),
        ModelBackendStatus::Disabled => "disabled".to_owned(),
        ModelBackendStatus::Unreachable { reason } => format!("unreachable: {reason}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ReadinessCredential, inspect_connection, inspect_connection_model_inventory,
        inspect_connection_models, inspect_connection_status,
        inspect_connection_status_with_timeout, inspect_status, preflight_connection,
        validate_connection,
    };
    use axum::extract::State;
    use axum::routing::get;
    use axum::{Json, Router, serve};
    use bt_auth::{CredentialResolver, FileAuthStore, ResolvedCredential};
    use bt_core::{
        AuthMethodKind, BelltowerConfig, ConnectionAuthMethodDescriptor, ConnectionDescriptor,
        ConnectionId, ConnectionModelSelector, ConnectionModelSource, ConnectionReadinessState,
        CredentialKind,
    };
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    fn test_connection(provider: &str) -> ConnectionDescriptor {
        ConnectionDescriptor {
            id: ConnectionId::new(provider),
            provider: provider.to_owned(),
            base_url: "https://example.com/v1".parse().expect("url"),
            default_model: "test-model".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }
    }

    fn api_key_auth_method() -> ConnectionAuthMethodDescriptor {
        ConnectionAuthMethodDescriptor {
            id: "api_key".to_owned(),
            kind: AuthMethodKind::ApiKey,
            label: "API key".to_owned(),
            source_hint: None,
            supports_refresh: false,
        }
    }

    fn temp_store() -> (TempDir, FileAuthStore) {
        let temp = TempDir::new().expect("tempdir");
        let store = FileAuthStore::new(temp.path().join("auth.json"));
        (temp, store)
    }

    #[tokio::test]
    async fn inspect_status_marks_missing_auth_with_structured_state() {
        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.defaults.default_connection = ConnectionId::new("missing-openai");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("missing-openai"),
            provider: "openai-compatible".to_owned(),
            base_url: "https://api.openai.com/v1".parse().expect("url"),
            default_model: "gpt-5.1".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: vec!["env:BT_TEST_MISSING_OPENAI_KEY".to_owned()],
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }];
        let inspection = inspect_status(&config).await.expect("inspection");
        let connection = inspection
            .connections
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("missing-openai"))
            .expect("synthetic connection");
        assert_eq!(
            connection.readiness_state,
            ConnectionReadinessState::MissingAuth
        );
        assert!(!connection.is_ready());
        assert!(connection.probe_status.contains("missing auth"));
    }

    #[tokio::test]
    async fn inspect_connection_status_only_probes_selected_connection() {
        async fn serve_models(hits: Arc<AtomicUsize>) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let route_hits = hits.clone();
            tokio::spawn(async move {
                serve(
                    listener,
                    Router::new().route(
                        "/v1/models",
                        get(move || {
                            let route_hits = route_hits.clone();
                            async move {
                                route_hits.fetch_add(1, Ordering::SeqCst);
                                Json(json!({ "data": [{ "id": "test-model" }] }))
                            }
                        }),
                    ),
                )
                .await
                .expect("server");
            });
            format!("http://{addr}/v1")
        }

        let selected_hits = Arc::new(AtomicUsize::new(0));
        let skipped_hits = Arc::new(AtomicUsize::new(0));
        let selected_base_url = serve_models(selected_hits.clone()).await;
        let skipped_base_url = serve_models(skipped_hits.clone()).await;

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![
            ConnectionDescriptor {
                id: ConnectionId::new("selected"),
                provider: "openai-compatible".to_owned(),
                base_url: selected_base_url.parse().expect("url"),
                default_model: "test-model".to_owned(),
                auth_methods: Vec::new(),
                auth_sources: Vec::new(),
                model_fallbacks: Vec::new(),
                discoverable_model_selectors: Vec::new(),
            },
            ConnectionDescriptor {
                id: ConnectionId::new("skipped"),
                provider: "openai-compatible".to_owned(),
                base_url: skipped_base_url.parse().expect("url"),
                default_model: "test-model".to_owned(),
                auth_methods: Vec::new(),
                auth_sources: Vec::new(),
                model_fallbacks: Vec::new(),
                discoverable_model_selectors: Vec::new(),
            },
        ];

        let inspection = inspect_connection_status(&config, &ConnectionId::new("selected"))
            .await
            .expect("inspection");
        assert_eq!(inspection.connection_id, ConnectionId::new("selected"));
        assert_eq!(selected_hits.load(Ordering::SeqCst), 1);
        assert_eq!(skipped_hits.load(Ordering::SeqCst), 0);

        let combined = super::inspect_status_with_models(&config).await.unwrap();
        for (status, inventory) in combined
            .status
            .connections
            .iter()
            .zip(combined.connection_models.iter())
        {
            assert_eq!(status.readiness_state, inventory.readiness_state);
            assert_eq!(status.probe_status, inventory.probe_status);
        }
        assert_eq!(selected_hits.load(Ordering::SeqCst), 2);
        assert_eq!(skipped_hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_gateway_can_keep_a_configured_model_when_only_catalog_access_is_denied() {
        use axum::http::StatusCode;

        let outcome = Arc::new(AtomicUsize::new(403));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let provider_outcome = Arc::clone(&outcome);
        let provider = tokio::spawn(async move {
            let catalog = get(move || {
                let status = provider_outcome.load(Ordering::SeqCst);
                async move {
                    (
                        StatusCode::from_u16(status as u16).unwrap(),
                        Json(json!({"unexpected": true})),
                    )
                }
            });
            serve(listener, Router::new().route("/v1/models", catalog))
                .await
                .unwrap();
        });
        let mut config = BelltowerConfig::from_embedded().unwrap();
        let mut connection = test_connection("openai-compatible");
        connection.base_url = format!("http://{addr}/v1").parse().unwrap();
        let id = connection.id.clone();
        config.connections = vec![connection];
        let inspection =
            super::inspect_connection_model_status(&config, &id, Some("lab-model"), None)
                .await
                .unwrap();
        assert_eq!(inspection.default_model, "lab-model");
        assert_eq!(
            inspection.readiness_state,
            ConnectionReadinessState::CatalogUnavailable
        );
        assert!(inspection.readiness_state.allows_configured_model());
        assert!(!inspection.probe_ready);

        outcome.store(401, Ordering::SeqCst);
        assert_eq!(
            inspect_connection_status(&config, &id)
                .await
                .unwrap()
                .readiness_state,
            ConnectionReadinessState::Degraded,
        );
        outcome.store(200, Ordering::SeqCst);
        assert_eq!(
            inspect_connection_status(&config, &id)
                .await
                .unwrap()
                .readiness_state,
            ConnectionReadinessState::ValidationFailed,
        );
        provider.abort();
    }

    #[tokio::test]
    async fn inspect_connection_status_timeout_returns_structured_unreachable_state() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route(
                    "/v1/models",
                    get(|| async move {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Json(json!({ "data": [{ "id": "test-model" }] }))
                    }),
                ),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("slow"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "test-model".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }];

        let inspection = inspect_connection_status_with_timeout(
            &config,
            &ConnectionId::new("slow"),
            Duration::from_millis(1),
        )
        .await
        .expect("inspection");

        assert_eq!(inspection.connection_id, ConnectionId::new("slow"));
        assert_eq!(
            inspection.readiness_state,
            ConnectionReadinessState::Unreachable
        );
        assert!(!inspection.is_ready());
        assert!(
            inspection
                .probe_status
                .contains("startup readiness timed out")
        );
    }

    #[tokio::test]
    async fn readiness_reports_unreadable_credentials_only_for_supported_connections() {
        let (temp, store) = temp_store();
        let resolver = CredentialResolver::with_store(store);
        let config = BelltowerConfig::from_embedded().unwrap();
        let path = temp.path().join("invalid-credential");
        std::fs::write(&path, [0xff]).unwrap();
        let mut connection = ConnectionDescriptor {
            id: ConnectionId::new("lab"),
            provider: "openai-compatible".to_owned(),
            base_url: "http://127.0.0.1:1/v1".parse().unwrap(),
            default_model: "lab-model".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: vec![format!("file:{}", path.display())],
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        };

        let inspection = inspect_connection(&config, &connection, &resolver)
            .await
            .unwrap();
        assert_eq!(
            inspection.readiness_state,
            ConnectionReadinessState::ValidationFailed
        );
        assert!(!inspection.is_ready());
        assert!(inspection.probe_status.contains("auth resolution failed"));

        connection.provider = "openai-chatgpt".into();
        let unsupported = inspect_connection(&config, &connection, &resolver)
            .await
            .unwrap();
        assert_eq!(
            unsupported.readiness_state,
            ConnectionReadinessState::RuntimeUnsupported
        );
        assert!(!unsupported.is_ready());
    }

    #[tokio::test]
    async fn inspect_connection_models_carries_structured_readiness_state() {
        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.defaults.default_connection = ConnectionId::new("missing-openai");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("missing-openai"),
            provider: "openai-compatible".to_owned(),
            base_url: "https://api.openai.com/v1".parse().expect("url"),
            default_model: "gpt-5.1".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: vec!["env:BT_TEST_MISSING_OPENAI_KEY".to_owned()],
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }];
        let inventories = inspect_connection_models(&config)
            .await
            .expect("inventories");
        let connection = inventories
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("missing-openai"))
            .expect("synthetic inventory");
        assert_eq!(
            connection.readiness_state,
            ConnectionReadinessState::MissingAuth
        );
        assert!(!connection.is_ready());
    }

    #[tokio::test]
    async fn inspect_connection_model_inventory_only_probes_requested_connection() {
        async fn openai_models(
            axum::extract::State(request_count): axum::extract::State<Arc<AtomicUsize>>,
        ) -> Json<serde_json::Value> {
            request_count.fetch_add(1, Ordering::SeqCst);
            Json(json!({ "data": [
                { "id": "gpt-5.4-mini", "supported_parameters":["reasoning"], "context_length":131072,
                  "pricing":{"prompt":"0","completion":"0.0000015"},
                  "architecture":{"input_modalities":["text","image"],"output_modalities":["text"]} },
                { "id":"no-reasoning", "supported_parameters":["tools"] }
            ] }))
        }

        let selected_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let selected_addr = selected_listener.local_addr().expect("addr");
        let selected_count = Arc::new(AtomicUsize::new(0));
        let selected_state = Arc::clone(&selected_count);
        tokio::spawn(async move {
            serve(
                selected_listener,
                Router::new()
                    .route("/v1/models", get(openai_models))
                    .with_state(selected_state),
            )
            .await
            .expect("server");
        });

        let other_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let other_addr = other_listener.local_addr().expect("addr");
        let other_count = Arc::new(AtomicUsize::new(0));
        let other_state = Arc::clone(&other_count);
        tokio::spawn(async move {
            serve(
                other_listener,
                Router::new()
                    .route("/v1/models", get(openai_models))
                    .with_state(other_state),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![
            ConnectionDescriptor {
                id: ConnectionId::new("selected"),
                provider: "openrouter".to_owned(),
                base_url: format!("http://{selected_addr}/v1").parse().expect("url"),
                default_model: "gpt-5.4-mini".to_owned(),
                auth_methods: Vec::new(),
                auth_sources: Vec::new(),
                model_fallbacks: Vec::new(),
                discoverable_model_selectors: Vec::new(),
            },
            ConnectionDescriptor {
                id: ConnectionId::new("other"),
                provider: "openai-compatible".to_owned(),
                base_url: format!("http://{other_addr}/v1").parse().expect("url"),
                default_model: "gpt-5.4-mini".to_owned(),
                auth_methods: Vec::new(),
                auth_sources: Vec::new(),
                model_fallbacks: Vec::new(),
                discoverable_model_selectors: Vec::new(),
            },
        ];

        let inventory = inspect_connection_model_inventory(&config, &ConnectionId::new("selected"))
            .await
            .expect("inventory");

        assert_eq!(inventory.connection_id, ConnectionId::new("selected"));
        assert_eq!(inventory.models.len(), 2);
        assert!(
            !inventory
                .models
                .iter()
                .find(|m| m.model_id == "no-reasoning")
                .unwrap()
                .details
                .as_ref()
                .unwrap()
                .reasoning
        );
        let model = &inventory.models[0];
        assert_eq!(model.source, bt_core::ConnectionModelSource::Default);
        let details = model
            .details
            .as_ref()
            .expect("catalog data on default model");
        assert!(details.reasoning);
        assert_eq!(details.input_usd_per_token.as_deref(), Some("0"));
        assert_eq!(details.output_usd_per_token.as_deref(), Some("0.0000015"));
        assert_eq!(details.context_tokens, Some(131072));
        assert_eq!(details.input_modalities, ["text", "image"]);
        assert_eq!(details.output_modalities, ["text"]);
        assert_eq!(selected_count.load(Ordering::SeqCst), 1);
        assert_eq!(other_count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn probe_marks_unsupported_auth_method_when_runtime_cannot_use_configured_credential() {
        let mut connection = test_connection("openai");
        connection.provider = "openai-compatible".to_owned();
        connection.auth_methods = vec![api_key_auth_method()];
        connection.auth_sources = vec!["auth_store".to_owned()];
        let credential = ResolvedCredential {
            provider: "openai".to_owned(),
            kind: CredentialKind::OAuthToken,
            source: "auth store".to_owned(),
            tried_sources: Vec::new(),
            secret: "oauth-access".to_owned(),
            refresh_secret: Some("oauth-refresh".to_owned()),
            metadata: bt_core::CredentialMetadata {
                api_key_target: None,
                account_id: Some("acct-123".to_owned()),
                plan_type: Some("pro".to_owned()),
                workspace_id: Some("ws-main".to_owned()),
            },
        };

        let credentials = ReadinessCredential {
            credential: Some(credential),
            error: None,
        };
        let probe = preflight_connection(&connection, &credentials).expect("probe");
        assert_eq!(probe.state, ConnectionReadinessState::UnsupportedAuthMethod);
        assert!(!probe.ready);
        assert!(probe.status.contains("oauth token"));
        assert!(probe.status.contains("API key"));
    }

    #[tokio::test]
    async fn validate_connection_maps_degraded_to_structured_state() {
        async fn models() -> axum::http::StatusCode {
            axum::http::StatusCode::UNAUTHORIZED
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(listener, Router::new().route("/v1/models", get(models)))
                .await
                .expect("server");
        });

        let connection = ConnectionDescriptor {
            id: ConnectionId::new("anthropic"),
            provider: "anthropic".to_owned(),
            base_url: format!("http://{addr}/").parse().expect("url"),
            default_model: "claude-sonnet".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: vec!["env:ANTHROPIC_API_KEY".to_owned()],
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        };
        let credential = ResolvedCredential {
            provider: "anthropic".to_owned(),
            kind: CredentialKind::ApiKey,
            source: "env:ANTHROPIC_API_KEY".to_owned(),
            tried_sources: Vec::new(),
            secret: "sk-ant-test".to_owned(),
            refresh_secret: None,
            metadata: bt_core::CredentialMetadata::default(),
        };

        let probe = validate_connection(&connection, Some(&credential), Duration::from_secs(1))
            .await
            .expect("probe");
        assert_eq!(probe.state, ConnectionReadinessState::Degraded);
        assert!(!probe.ready);
        assert!(probe.status.contains("401"));
    }

    #[tokio::test]
    async fn validate_connection_reports_tried_auth_backends_in_status() {
        async fn models() -> Json<serde_json::Value> {
            Json(json!({ "data": [] }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(listener, Router::new().route("/v1/models", get(models)))
                .await
                .expect("server");
        });

        let connection = ConnectionDescriptor {
            id: ConnectionId::new("openai"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "o4-mini".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: vec!["auth_store".to_owned()],
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        };
        let credential = ResolvedCredential {
            provider: "openai".to_owned(),
            kind: CredentialKind::ApiKey,
            source: "keychain (service belltower, account openai)".to_owned(),
            tried_sources: vec![
                "ephemeral environment".to_owned(),
                "keychain (service belltower)".to_owned(),
            ],
            secret: "sk-test".to_owned(),
            refresh_secret: None,
            metadata: bt_core::CredentialMetadata::default(),
        };

        let probe = validate_connection(&connection, Some(&credential), Duration::from_secs(1))
            .await
            .expect("probe");
        assert!(probe.ready);
        assert!(
            probe
                .status
                .contains("tried: ephemeral environment -> keychain (service belltower)")
        );
    }

    #[tokio::test]
    async fn local_probe_marks_configured_model_unavailable_with_structured_state() {
        async fn openai_models() -> Json<serde_json::Value> {
            Json(json!({ "data": [{ "id": "qwen3.5:latest" }] }))
        }

        async fn ollama_models() -> Json<serde_json::Value> {
            Json(json!({ "models": [{ "name": "qwen3.5:latest" }] }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new()
                    .route("/v1/models", get(openai_models))
                    .route("/api/tags", get(ollama_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.models.backends[0].base_url = format!("http://{addr}").parse().expect("url");
        config.models.backends[1].enabled = false;
        config.models.backends[2].enabled = false;
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("local"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "qwen3:latest".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }];

        let inspection = inspect_status(&config).await.expect("inspection");
        let local = inspection
            .connections
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("local"))
            .expect("local connection");
        assert_eq!(
            local.readiness_state,
            ConnectionReadinessState::ConfiguredModelUnavailable
        );
        assert!(!local.is_ready());
        assert!(
            local
                .probe_status
                .contains("configured model `qwen3:latest` is not available")
        );
        let selected = super::inspect_connection_model_status(
            &config,
            &ConnectionId::new("local"),
            Some("qwen3.5:latest"),
            None,
        )
        .await
        .expect("inspect the requested model");
        assert!(selected.is_ready(), "{}", selected.probe_status);
        assert_eq!(selected.default_model, "qwen3.5:latest");
        assert_eq!(config.connections[0].default_model, "qwen3:latest");
    }

    #[tokio::test]
    async fn local_inventory_uses_one_backend_observation_for_models_and_readiness() {
        let requests = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/v1/models", get(|| async { Json(json!({ "data": [] })) }))
            .route(
                "/api/tags",
                get(|State(requests): State<Arc<AtomicUsize>>| async move {
                    let models = if requests.fetch_add(1, Ordering::Relaxed) == 0 {
                        json!([{ "name": "second" }, { "name": "first" }])
                    } else {
                        json!([])
                    };
                    Json(json!({ "models": models }))
                }),
            )
            .with_state(Arc::clone(&requests));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move { serve(listener, app).await.expect("server") });
        let mut config = BelltowerConfig::from_embedded().expect("config");
        let mut connection = test_connection("openai-compatible");
        let local = ConnectionId::new("local");
        connection.id = local.clone();
        connection.base_url = format!("http://{addr}/v1").parse().expect("connection url");
        config.connections = vec![connection];
        config.models.backends[0].base_url = format!("http://{addr}").parse().expect("backend url");

        let inventory = inspect_connection_model_inventory(&config, &local)
            .await
            .expect("inventory");
        assert_eq!(requests.load(Ordering::Relaxed), 1);
        assert_eq!(inventory.discovered_source.as_deref(), Some("Ollama"));
        assert_eq!(
            inventory.readiness_state,
            ConnectionReadinessState::ConfiguredModelUnavailable
        );
        assert_eq!(inventory.discoverable_models(), ["second", "first"]);

        let empty = inspect_connection_model_inventory(&config, &local)
            .await
            .expect("empty inventory");
        assert_eq!(requests.load(Ordering::Relaxed), 2);
        assert_eq!(empty.discovered_source.as_deref(), Some("Ollama"));
        assert_eq!(
            empty.readiness_state,
            ConnectionReadinessState::NoLocalModelsDetected
        );
        assert!(empty.models.is_empty());

        config.models.backends.clear();
        let unmatched = inspect_connection_model_inventory(&config, &local)
            .await
            .expect("healthy without a configured backend match");
        assert_eq!(requests.load(Ordering::Relaxed), 2);
        assert_eq!(unmatched.readiness_state, ConnectionReadinessState::Ready);
        assert!(unmatched.discovered_source.is_none());
        assert_eq!(unmatched.models[0].model_id, "test-model");
        assert_eq!(unmatched.models[0].source, ConnectionModelSource::Default);
    }

    #[tokio::test]
    async fn remote_probe_marks_configured_model_unavailable_when_discovery_excludes_default() {
        async fn openai_models() -> Json<serde_json::Value> {
            Json(json!({ "data": [{ "id": "gpt-4.1-mini" }] }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route("/v1/models", get(openai_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("remote-openai"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "gpt-5.1".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }];

        let inspection = inspect_status(&config).await.expect("inspection");
        let remote = inspection
            .connections
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("remote-openai"))
            .expect("remote connection");
        assert_eq!(
            remote.readiness_state,
            ConnectionReadinessState::ConfiguredModelUnavailable
        );
        assert!(!remote.is_ready());
        assert!(
            remote
                .probe_status
                .contains("configured model `gpt-5.1` is not available")
        );
    }

    #[tokio::test]
    async fn remote_probe_keeps_ready_state_when_model_inventory_is_empty() {
        async fn openai_models() -> Json<serde_json::Value> {
            Json(json!({ "data": [] }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route("/v1/models", get(openai_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("remote-openai"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "gpt-5.1".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }];

        let inspection = inspect_status(&config).await.expect("inspection");
        let remote = inspection
            .connections
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("remote-openai"))
            .expect("remote connection");
        assert_eq!(remote.readiness_state, ConnectionReadinessState::Ready);
        assert!(remote.is_ready());
        assert!(remote.probe_status.starts_with("healthy"));
    }

    #[tokio::test]
    async fn inspect_connection_models_marks_remote_mismatch_with_structured_state() {
        async fn openai_models() -> Json<serde_json::Value> {
            Json(json!({ "data": [{ "id": "gpt-4.1-mini" }] }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route("/v1/models", get(openai_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("remote-openai"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "gpt-5.1".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: Vec::new(),
        }];

        let inventories = inspect_connection_models(&config)
            .await
            .expect("inventories");
        let remote = inventories
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("remote-openai"))
            .expect("remote inventory");
        assert_eq!(
            remote.readiness_state,
            ConnectionReadinessState::ConfiguredModelUnavailable
        );
        assert!(!remote.is_ready());
        assert_eq!(
            remote.discovered_source.as_deref(),
            Some("openai-compatible")
        );
        assert!(
            remote
                .models
                .iter()
                .any(|model| model.model_id == "gpt-4.1-mini")
        );
    }

    #[tokio::test]
    async fn inspect_connection_models_treats_remote_discovery_failure_as_unavailable() {
        async fn openai_models() -> (axum::http::StatusCode, Json<serde_json::Value>) {
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "temporary discovery failure" })),
            )
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route("/v1/models", get(openai_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("remote-openai"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "gpt-5.4".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: vec!["gpt-5.4-mini".to_owned()],
            discoverable_model_selectors: Vec::new(),
        }];

        let inventories = inspect_connection_models(&config)
            .await
            .expect("inventories");
        let remote = inventories
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("remote-openai"))
            .expect("remote inventory");
        assert_eq!(remote.discovered_source, None);
        assert_eq!(
            remote.readiness_state,
            ConnectionReadinessState::ValidationFailed
        );
        assert!(
            remote.models.iter().any(|model| model.model_id == "gpt-5.4"
                && model.source == ConnectionModelSource::Default)
        );
        assert!(
            remote
                .models
                .iter()
                .any(|model| model.model_id == "gpt-5.4-mini"
                    && model.source == ConnectionModelSource::Fallback)
        );
    }

    #[tokio::test]
    async fn inspect_connection_models_filters_openai_inventory_to_curated_models() {
        async fn openai_models() -> Json<serde_json::Value> {
            Json(json!({
                "data": [
                    { "id": "o4-mini" },
                    { "id": "gpt-5.3-codex" },
                    { "id": "gpt-5.4-mini" },
                    { "id": "gpt-5.4" },
                    { "id": "gpt-4.1" }
                ]
            }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route("/v1/models", get(openai_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("openai"),
            provider: "openai-compatible".to_owned(),
            base_url: format!("http://{addr}/v1").parse().expect("url"),
            default_model: "gpt-5.4".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: vec![
                ConnectionModelSelector::Exact {
                    value: "gpt-5.4".to_owned(),
                },
                ConnectionModelSelector::Exact {
                    value: "gpt-5.2-codex".to_owned(),
                },
                ConnectionModelSelector::Exact {
                    value: "gpt-5.1-codex-max".to_owned(),
                },
                ConnectionModelSelector::Exact {
                    value: "gpt-5.4-mini".to_owned(),
                },
                ConnectionModelSelector::Exact {
                    value: "gpt-5.3-codex".to_owned(),
                },
                ConnectionModelSelector::Exact {
                    value: "gpt-5.3-codex-spark".to_owned(),
                },
                ConnectionModelSelector::Exact {
                    value: "gpt-5.2".to_owned(),
                },
                ConnectionModelSelector::Exact {
                    value: "gpt-5.1-codex-mini".to_owned(),
                },
            ],
        }];

        let inventories = inspect_connection_models(&config)
            .await
            .expect("inventories");
        let openai = inventories
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("openai"))
            .expect("openai inventory");

        assert_eq!(
            openai
                .models
                .iter()
                .map(|model| (model.model_id.clone(), model.source.clone()))
                .collect::<Vec<_>>(),
            vec![
                ("gpt-5.4".to_owned(), ConnectionModelSource::Default),
                ("gpt-5.4-mini".to_owned(), ConnectionModelSource::Discovered),
                (
                    "gpt-5.3-codex".to_owned(),
                    ConnectionModelSource::Discovered
                ),
            ]
        );
    }

    #[tokio::test]
    async fn inspect_connection_models_filters_anthropic_inventory_to_curated_models() {
        async fn anthropic_models() -> Json<serde_json::Value> {
            Json(json!({
                "data": [
                    { "id": "claude-opus-4-6-20260410" },
                    { "id": "claude-sonnet-4-6-20260410" },
                    { "id": "claude-legacy-experimental" },
                    { "id": "claude-haiku-4-5-20260410" },
                    { "id": "claude-opus-3" }
                ]
            }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route("/v1/models", get(anthropic_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("anthropic"),
            provider: "anthropic".to_owned(),
            base_url: format!("http://{addr}/").parse().expect("url"),
            default_model: "claude-opus-4-7".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: vec![
                ConnectionModelSelector::Prefix {
                    value: "claude-opus-4-7".to_owned(),
                },
                ConnectionModelSelector::Prefix {
                    value: "claude-sonnet-4-6".to_owned(),
                },
                ConnectionModelSelector::Prefix {
                    value: "claude-haiku-4-5".to_owned(),
                },
                ConnectionModelSelector::Prefix {
                    value: "claude-opus-4-6".to_owned(),
                },
                ConnectionModelSelector::Prefix {
                    value: "claude-opus-3".to_owned(),
                },
                ConnectionModelSelector::Prefix {
                    value: "claude-sonnet-4-5".to_owned(),
                },
            ],
        }];

        let inventories = inspect_connection_models(&config)
            .await
            .expect("inventories");
        let anthropic = inventories
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("anthropic"))
            .expect("anthropic inventory");

        assert_eq!(
            anthropic
                .models
                .iter()
                .map(|model| model.model_id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "claude-sonnet-4-6-20260410",
                "claude-haiku-4-5-20260410",
                "claude-opus-4-6-20260410",
                "claude-opus-3",
            ]
        );
        assert!(
            anthropic
                .models
                .iter()
                .all(|model| model.source == ConnectionModelSource::Discovered)
        );
    }

    #[tokio::test]
    async fn remote_probe_accepts_selector_alias_when_discovery_matches_family() {
        async fn anthropic_models() -> Json<serde_json::Value> {
            Json(json!({
                "data": [
                    { "id": "claude-sonnet-4-6-20260410" }
                ]
            }))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            serve(
                listener,
                Router::new().route("/v1/models", get(anthropic_models)),
            )
            .await
            .expect("server");
        });

        let mut config = BelltowerConfig::from_embedded().expect("config");
        config.connections = vec![ConnectionDescriptor {
            id: ConnectionId::new("anthropic"),
            provider: "anthropic".to_owned(),
            base_url: format!("http://{addr}/").parse().expect("url"),
            default_model: "claude-sonnet-4-6".to_owned(),
            auth_methods: Vec::new(),
            auth_sources: Vec::new(),
            model_fallbacks: Vec::new(),
            discoverable_model_selectors: vec![ConnectionModelSelector::Prefix {
                value: "claude-sonnet-4-6".to_owned(),
            }],
        }];

        let inspection = inspect_status(&config).await.expect("inspection");
        let anthropic = inspection
            .connections
            .iter()
            .find(|connection| connection.connection_id == ConnectionId::new("anthropic"))
            .expect("anthropic connection");
        assert_eq!(anthropic.readiness_state, ConnectionReadinessState::Ready);
        assert!(anthropic.is_ready());
    }

    #[test]
    fn unsupported_provider_marks_runtime_unsupported_state() {
        let connection = test_connection("google-vertex");
        let credentials = ReadinessCredential {
            credential: None,
            error: None,
        };
        let probe = preflight_connection(&connection, &credentials).expect("probe");
        assert_eq!(probe.state, ConnectionReadinessState::RuntimeUnsupported);
        assert!(!probe.ready);
    }
}
