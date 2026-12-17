//! Installation-scoped administrator operations. Only safe metadata crosses this boundary.
use bt_auth::{
    CredentialInput, CredentialResolver, CredentialStoreMode, clear_credentials,
    configured_credential_store, store_credential,
};
use bt_core::{
    AuthMethodKind, BelltowerConfig, ConnectionAuthMethodDescriptor, ConnectionDescriptor,
    CredentialKind, WebBackendConfig,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt, time::Duration};

pub const MAX_KEY_BYTES: usize = 8192;
const TEST_TIMEOUT: Duration = Duration::from_secs(20);

use bt_auth::vault::{self, Change};
pub use bt_auth::vault::{AccountTarget, KeyKind};

// Intentionally no Debug implementation: Set carries the administrator's literal secret.
pub enum KeyAction<'a> {
    List,
    Custom(&'a Value),
    Status(KeyKind, &'a str),
    #[cfg(target_os = "macos")]
    Unlock(KeyKind, &'a str),
    Allow(KeyKind, &'a str),
    Disconnect(KeyKind, &'a str),
    Set(KeyKind, &'a str, &'a str),
    ConnectModel(&'a str, Option<&'a str>),
    Remove(KeyKind, &'a str),
    Test(KeyKind, &'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    Invalid,
    InvalidTarget,
    ApprovalMismatch,
    Unknown,
    ReadOnly,
    Unavailable,
    AccessDenied(u16),
    ProbeFailed,
    ProbeUnsupported,
    Missing,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidTarget => "Enter a provider ID and a valid HTTPS endpoint without credentials, a query or a fragment.",
            Self::Invalid => "Enter a nonempty, single-line API key of up to 8192 bytes.",
            Self::ApprovalMismatch => {
                "The provider or its access changed. Reopen API keys and review the destination."
            }
            Self::Unknown => "Unknown API-key connection.",
            Self::ReadOnly => "The installation credential store is read-only.",
            Self::Unavailable => "The installation credential store is unavailable.",
            Self::AccessDenied(status) => {
                return write!(f, "The provider denied access (HTTP {status}). Check the API key and its permissions.");
            }
            Self::ProbeFailed => "The provider test failed. Check the endpoint and API key.",
            Self::ProbeUnsupported => "This endpoint has no supported authenticated key test.",
            Self::Missing => "No effective API key was found.",
        })
    }
}

impl std::error::Error for KeyError {}

pub fn supports_api_key(methods: &[ConnectionAuthMethodDescriptor], has_sources: bool) -> bool {
    if methods.is_empty() {
        return has_sources;
    }
    methods
        .iter()
        .any(|method| method.kind == AuthMethodKind::ApiKey)
}

struct Target<'a> {
    kind: KeyKind,
    id: &'a str,
    descriptor: ConnectionDescriptor,
    search: Option<&'a WebBackendConfig>,
}

impl Target<'_> {
    fn account_target(&self) -> Option<AccountTarget> {
        AccountTarget::for_connection(&self.descriptor)
    }

    // Bind a confirmation to the destination the user saw, including whether
    // removal affects one installation or the entire account. No key material.
    fn scope(&self, destination: &Option<AccountTarget>, access: Option<bool>) -> String {
        let identity = bt_auth::account::active().map(|i| (&i.owner, &i.installation));
        let fields = json!([
            self.kind,
            self.id,
            self.descriptor.provider,
            self.descriptor.base_url,
            destination,
            access,
            identity
        ]);
        format!("{:x}", Sha256::digest(fields.to_string()))
    }
}

pub fn account_target(
    config: &BelltowerConfig,
    kind: KeyKind,
    id: &str,
) -> Result<AccountTarget, KeyError> {
    targets(config)
        .find(|t| t.kind == kind && t.id == id)
        .and_then(|t| t.account_target())
        .ok_or(KeyError::Unknown)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_BYTES
        && key.trim() == key
        && !key.chars().any(char::is_control)
}

fn targets(config: &BelltowerConfig) -> impl Iterator<Item = Target<'_>> {
    let models = config
        .connections
        .iter()
        .filter(|c| {
            c.id.0 != "local"
                && !c.id.0.starts_with("web:")
                && c.id.0 != "__index__"
                && bt_providers::connection_supported(c)
                && supports_api_key(&c.auth_methods, !c.auth_sources.is_empty())
                && !c
                    .auth_methods
                    .iter()
                    .any(|m| m.kind == AuthMethodKind::OAuthDeviceCode)
        })
        .map(|c| Target {
            kind: KeyKind::Model,
            id: &c.id.0,
            descriptor: c.clone(),
            search: None,
        });
    let searches = config
        .web
        .backends
        .iter()
        .filter(|b| b.enabled)
        .map(|b| Target {
            kind: KeyKind::Search,
            id: &b.id,
            descriptor: b.credential_descriptor(),
            search: Some(b),
        });
    models.chain(searches)
}

// Keep keys for providers this host has not configured in the account
// inventory. Only a matching connection can use one for an actual request.
fn custom_scope() -> String {
    let owner = bt_auth::account::active().map(|i| (&i.owner, &i.installation));
    format!("{:x}", Sha256::digest(json!(["custom", owner]).to_string()))
}

fn custom_row(target: &AccountTarget) -> Value {
    let active = vault::permission(target);
    let scope = format!(
        "{:x}",
        Sha256::digest(json!([custom_scope(), target, active]).to_string())
    );
    json!({"kind":target.kind, "id":target.id, "label":target.id, "custom":true, "scope":scope,
        "account_target":target, "account_available":active.is_some(),
        "stored":active.is_some(), "configured":false, "writable":true,
        "account":bt_auth::account::active().map(|i|&i.owner), "source":"opensci"})
}

fn custom_target(value: &Value) -> Result<AccountTarget, KeyError> {
    let mut target: AccountTarget =
        serde_json::from_value(value.clone()).map_err(|_| KeyError::InvalidTarget)?;
    let endpoint = url::Url::parse(&target.endpoint).map_err(|_| KeyError::InvalidTarget)?;
    if endpoint.scheme() != "https"
        || !endpoint.has_host()
        || endpoint.port() == Some(0)
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
        || target.endpoint.contains(['@', '\\'])
        || target
            .endpoint
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || ![&target.id, &target.provider].iter().all(|v| {
            !v.is_empty()
                && v.len() <= 128
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return Err(KeyError::InvalidTarget);
    }
    target.endpoint = endpoint.as_str().trim_end_matches('/').to_owned();
    if target.endpoint.len() > 2048 {
        return Err(KeyError::InvalidTarget);
    }
    Ok(target)
}

async fn change_custom(config: &BelltowerConfig, body: &Value) -> Result<Value, KeyError> {
    let target = custom_target(&body["target"])?;
    let exists = vault::permission(&target).is_some();
    let previous = custom_row(&target);
    if bt_auth::account::active().is_none()
        || targets(config).any(|t| t.account_target().as_ref() == Some(&target))
        || body["if_scope"]
            != if exists {
                previous["scope"].clone()
            } else {
                json!(custom_scope())
            }
    {
        return Err(KeyError::ApprovalMismatch);
    }
    let change = match (
        body["action"].as_str(),
        body.get("key"),
        body.get("default_model"),
    ) {
        (Some("discover"), Some(Value::String(key)), None) if valid_key(key) => {
            let descriptor = target
                .model_connection(None)
                .ok_or(KeyError::InvalidTarget)?;
            let provider = bt_providers::provider_for_connection(
                &descriptor,
                Some(bt_core::RuntimeCredential::ApiKey {
                    secret: key.clone(),
                }),
            )
            .map_err(|_| KeyError::InvalidTarget)?;
            let models = tokio::time::timeout(TEST_TIMEOUT, provider.list_models())
                .await
                .map_err(|_| KeyError::ProbeFailed)?
                .map_err(|_| KeyError::ProbeFailed)?;
            let models: std::collections::BTreeSet<_> = models
                .into_iter()
                .filter(|id| !id.contains(key) && AccountTarget::valid_model(id))
                .take(4096)
                .collect();
            return Ok(json!({"models":models}));
        }
        (Some("set"), Some(Value::String(key)), Some(Value::String(model))) if valid_key(key) => {
            target
                .model_connection(Some(model))
                .ok_or(KeyError::InvalidTarget)?;
            if config
                .connections
                .iter()
                .any(|c| c.id.0.eq_ignore_ascii_case(&target.id))
            {
                return Err(KeyError::ApprovalMismatch);
            }
            Change::Register { key, model }
        }
        (Some("set"), Some(Value::String(key)), None) if valid_key(key) => Change::Save(key),
        (Some("remove"), None, None) if exists => Change::Delete,
        _ => return Err(KeyError::Invalid),
    };
    vault::change(&target, change)
        .await
        .map_err(|_| KeyError::Unavailable)?;
    if body.get("default_model").is_some() {
        let config = BelltowerConfig::load(None).map_err(|_| KeyError::Unavailable)?;
        let id = &target.id;
        if !config
            .connections
            .iter()
            .any(|c| c.account_only() && AccountTarget::for_connection(c).as_ref() == Some(&target))
        {
            return Err(KeyError::Unavailable);
        }
        return manage_configured(&config, KeyAction::Status(KeyKind::Model, id), None).await;
    }
    Ok(json!({"credential":custom_row(&target)}))
}

pub async fn manage(config: &BelltowerConfig, action: KeyAction<'_>) -> Result<Value, KeyError> {
    manage_if_current(config, action, None).await
}

pub async fn manage_if_current(
    config: &BelltowerConfig,
    action: KeyAction<'_>,
    expected_scope: Option<&str>,
) -> Result<Value, KeyError> {
    if let KeyAction::Custom(body) = action {
        return change_custom(config, body).await;
    }
    manage_configured(config, action, expected_scope).await
}

async fn manage_configured(
    config: &BelltowerConfig,
    action: KeyAction<'_>,
    expected_scope: Option<&str>,
) -> Result<Value, KeyError> {
    let store = configured_credential_store(None).map_err(|_| KeyError::Unavailable)?;
    let writable = store.mode() != CredentialStoreMode::Ephemeral;
    let resolver = CredentialResolver::with_credential_store(store.store());
    let stored_ids = || {
        store
            .store()
            .list_stored()
            .map_err(|_| KeyError::Unavailable)
    };
    let row = |target: &Target<'_>, ids: &[String]| -> Result<Value, KeyError> {
        let destination = target.account_target();
        let access = destination.as_ref().and_then(vault::permission);
        let granted = access == Some(true);
        let source = if granted {
            Some("opensci")
        } else {
            resolver
                .resolve_with_origin(&target.descriptor)
                .map_err(|_| KeyError::Unavailable)?
                .filter(|(c, _)| c.kind == CredentialKind::ApiKey)
                .map(|(_, managed)| if managed { "stored" } else { "external" })
        };
        let account = bt_auth::account::active()
            .filter(|_| granted)
            .map(|i| &i.owner);
        let gateway = target.descriptor.account_only();
        let row = json!({ "kind": target.kind, "id": target.id, "label": target.id,
            "stored": granted || (!gateway && ids.contains(&target.descriptor.id.0)), "writable": writable || destination.is_some(),
            "configured": source.is_some(), "source": source,
            "gateway":gateway,
            "scope": target.scope(&destination, access),
            "account_target":destination,"account_available":access.is_some(),"account":account });
        #[cfg(target_os = "macos")]
        if !gateway
            && source.is_none()
            && bt_auth::KeychainStore::default().needs_unlock(&target.descriptor.id.0)
        {
            let mut row = row;
            row["locked"] = true.into();
            return Ok(row);
        }
        Ok(row)
    };

    let (kind, id) = match action {
        KeyAction::List => {
            let ids = stored_ids()?;
            let mut rows = targets(config)
                .map(|t| row(&t, &ids))
                .collect::<Result<Vec<_>, _>>()?;
            for target in vault::inventory() {
                if !targets(config).any(|t| t.account_target().as_ref() == Some(&target)) {
                    rows.push(custom_row(&target));
                }
            }
            return Ok(
                json!({ "credentials": rows, "custom_scope":bt_auth::account::active().map(|_| custom_scope()) }),
            );
        }
        KeyAction::Custom(_) => unreachable!(),
        KeyAction::ConnectModel(id, _) => (KeyKind::Model, id),
        #[cfg(target_os = "macos")]
        KeyAction::Unlock(kind, id) => (kind, id),
        KeyAction::Status(kind, id)
        | KeyAction::Allow(kind, id)
        | KeyAction::Disconnect(kind, id)
        | KeyAction::Set(kind, id, _)
        | KeyAction::Remove(kind, id)
        | KeyAction::Test(kind, id) => (kind, id),
    };
    let target = targets(config)
        .find(|t| t.kind == kind && t.id == id)
        .ok_or(KeyError::Unknown)?;
    let store_id = &target.descriptor.id.0;
    let destination = target.account_target();
    let access = destination.as_ref().and_then(vault::permission);
    if expected_scope.is_some_and(|scope| scope != target.scope(&destination, access)) {
        return Err(KeyError::ApprovalMismatch);
    }
    let destination = destination.filter(|_| bt_auth::account::active().is_some());
    let (action, tested) = if let KeyAction::ConnectModel(id, key) = action {
        if key.is_some() && destination.is_none() && (!writable || target.descriptor.account_only())
        {
            return Err(KeyError::ReadOnly);
        }
        let current;
        let candidate = match key {
            Some(key) => key,
            None => {
                current = resolver
                    .resolve_fresh(&target.descriptor)
                    .await
                    .map_err(|_| KeyError::Unavailable)?
                    .filter(|credential| credential.kind == CredentialKind::ApiKey)
                    .ok_or(KeyError::Missing)?;
                &current.secret
            }
        };
        let tested = check_model_key_for_setup(&target.descriptor, candidate).await?;
        let action = match key {
            Some(key) => KeyAction::Set(KeyKind::Model, id, key),
            None => KeyAction::Status(KeyKind::Model, id),
        };
        (action, Some(tested))
    } else {
        (action, None)
    };
    match action {
        KeyAction::Allow(..) | KeyAction::Disconnect(..) => {
            let change = if matches!(action, KeyAction::Allow(..)) {
                Change::Allow
            } else {
                Change::Disconnect
            };
            vault::change(&destination.ok_or(KeyError::Unknown)?, change)
                .await
                .map_err(|_| KeyError::ApprovalMismatch)?;
        }
        KeyAction::Set(_, _, key) if destination.is_some() => {
            if !valid_key(key) {
                return Err(KeyError::Invalid);
            }
            vault::change(&destination.unwrap(), Change::Save(key))
                .await
                .map_err(|_| KeyError::Unavailable)?;
        }
        KeyAction::Remove(..) if access == Some(true) => {
            vault::change(&destination.ok_or(KeyError::Unknown)?, Change::Delete)
                .await
                .map_err(|_| KeyError::Unavailable)?;
        }
        // A disconnected gateway must not mutate a matching local store entry.
        KeyAction::Set(..) | KeyAction::Remove(..) if target.descriptor.account_only() => {
            return Err(KeyError::ApprovalMismatch);
        }
        #[cfg(target_os = "macos")]
        KeyAction::Unlock(_, _) => {
            if target.descriptor.account_only() {
                return Err(KeyError::ApprovalMismatch);
            }
            bt_auth::KeychainStore::default()
                .unlock(store_id)
                .map_err(|_| KeyError::Unavailable)?;
        }
        KeyAction::Set(_, _, _) | KeyAction::Remove(_, _) if !writable => {
            return Err(KeyError::ReadOnly);
        }
        KeyAction::Set(_, _, key) => {
            if !valid_key(key) {
                return Err(KeyError::Invalid);
            }
            store_credential(
                store_id,
                CredentialInput::Literal(key.to_owned()),
                Some(store.mode()),
            )
            .map_err(|_| KeyError::Unavailable)?;
        }
        KeyAction::Remove(_, _) => {
            clear_credentials(store_id, Some(store.mode())).map_err(|_| KeyError::Unavailable)?;
        }
        KeyAction::Test(_, _) => {
            let credential = resolver
                .resolve_fresh(&target.descriptor)
                .await
                .map_err(|_| KeyError::Unavailable)?
                .ok_or(KeyError::Missing)?;
            let probe = async {
                if let Some(search) = target.search {
                    bt_tools::test_search_credential(search, credential.secret)
                        .await
                        .map_err(|_| KeyError::ProbeFailed)
                } else {
                    test_model_key(&target.descriptor, &credential.secret).await
                }
            };
            tokio::time::timeout(TEST_TIMEOUT, probe)
                .await
                .map_err(|_| KeyError::ProbeFailed)??;
            return Ok(json!({ "credential": row(&target, &stored_ids()?)?, "tested": true }));
        }
        KeyAction::ConnectModel(..) => unreachable!(),
        KeyAction::Custom(_) | KeyAction::List | KeyAction::Status(_, _) => {}
    }
    let public = row(&target, &stored_ids()?)?;
    Ok(match tested {
        Some(tested) => json!({ "credential": public, "tested": tested }),
        None => json!({ "credential": public }),
    })
}

/// Check a candidate before storage. Restricted or anonymous model lists can
/// leave access unverified. Only an explicit chat message tests inference.
pub async fn check_model_key_for_setup(
    connection: &ConnectionDescriptor,
    key: &str,
) -> Result<bool, KeyError> {
    if !valid_key(key) {
        return Err(KeyError::Invalid);
    }
    match tokio::time::timeout(TEST_TIMEOUT, test_model_key(connection, key))
        .await
        .map_err(|_| KeyError::ProbeFailed)?
    {
        Ok(()) => Ok(true),
        Err(KeyError::ProbeUnsupported) => Ok(false),
        Err(KeyError::AccessDenied(403)) if super::allows_unlisted_model(connection) => Ok(false),
        Err(error) => Err(error),
    }
}

async fn test_model_key(connection: &ConnectionDescriptor, key: &str) -> Result<(), KeyError> {
    let profile = connection.provider_profile();
    let route = match profile {
        "openrouter" => "key",
        "anthropic" => "v1/models",
        _ => "models",
    };
    let mut url = connection.base_url.clone();
    url.path_segments_mut()
        .map_err(|_| KeyError::ProbeUnsupported)?
        .pop_if_empty()
        .extend(route.split('/'));
    let client = bt_providers::shared_http_client();
    let mut request = client.get(url);
    if profile == "anthropic" {
        request = request.header("anthropic-version", "2023-06-01");
    }
    let mut public_catalog = false;
    if profile != "openrouter" {
        // Some compatible endpoints serve their inventory publicly. A successful
        // authenticated GET only distinguishes a key if anonymous access is denied.
        let anonymous = request
            .try_clone()
            .ok_or(KeyError::ProbeFailed)?
            .send()
            .await
            .map_err(|_| KeyError::ProbeFailed)?
            .status();
        public_catalog = anonymous.is_success();
        let restricted = matches!(anonymous.as_u16(), 401 | 403);
        let no_listing = super::allows_unlisted_model(connection)
            && matches!(anonymous.as_u16(), 404 | 405 | 501);
        if !(public_catalog || restricted || no_listing) {
            return Err(KeyError::ProbeFailed);
        }
    }
    let authenticated = if profile == "anthropic" {
        request.header("x-api-key", key)
    } else {
        request.bearer_auth(key)
    };
    let mut response = authenticated
        .send()
        .await
        .map_err(|_| KeyError::ProbeFailed)?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return Err(KeyError::AccessDenied(response.status().as_u16()));
    }
    if super::allows_unlisted_model(connection)
        && matches!(response.status().as_u16(), 404 | 405 | 501)
    {
        return Err(KeyError::ProbeUnsupported);
    }
    if public_catalog && response.status().is_success() {
        return Err(KeyError::ProbeUnsupported);
    }
    if !response.status().is_success() {
        return Err(KeyError::ProbeFailed);
    }
    if profile == "openrouter" {
        // /key returns private account metadata. Validate its envelope, discard
        // every value (even its label can contain a fragment of the secret).
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| KeyError::ProbeFailed)? {
            if body.len() + chunk.len() > 65536 {
                return Err(KeyError::ProbeFailed);
            }
            body.extend_from_slice(&chunk);
        }
        let data: Value = serde_json::from_slice(&body).map_err(|_| KeyError::ProbeFailed)?;
        if !data["data"].is_object() {
            return Err(KeyError::ProbeFailed);
        }
    }
    Ok(())
}

#[cfg(test)]
mod custom_tests {
    use super::*;
    #[test]
    fn custom_key_must_have_an_exact_https_destination() {
        let target = |url: &str| {
            custom_target(
                &json!({"id":"lab","kind":"model","provider":"openai-compatible","endpoint":url}),
            )
        };
        assert_eq!(
            target("https://LAB.example:443/v1/").unwrap().endpoint,
            "https://lab.example/v1"
        );
        for endpoint in [
            "http://lab.example",
            "https://user:password@lab.example",
            "https://lab.example?q=key",
            "https://lab.example/#fragment",
            "https://lab.example:0",
            "https://lab.example\\other",
        ] {
            assert!(target(endpoint).is_err());
        }
    }
}
