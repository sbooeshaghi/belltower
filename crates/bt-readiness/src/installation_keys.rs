//! Installation-scoped administrator operations. Only safe metadata crosses this boundary.
use bt_auth::{
    CredentialInput, CredentialResolver, CredentialStoreMode, clear_credentials,
    configured_credential_store, store_credential,
};
use bt_core::{
    ApiKeyTarget, AuthMethodKind, BelltowerConfig, ConnectionAuthMethodDescriptor,
    ConnectionDescriptor, CredentialKind, CredentialMetadata, Credentials, WebBackendConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, time::Duration};

pub const MAX_KEY_BYTES: usize = 8192;
const TEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyKind {
    Model,
    Search,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountTarget {
    pub kind: KeyKind,
    pub id: String,
    pub provider: String,
    pub endpoint: String,
}

// Contains the literal only while transferring it into the local credential store.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountCopy {
    pub target: AccountTarget,
    pub account: String,
    pub key: String,
}

// Intentionally no Debug implementation: Set carries the administrator's literal secret.
pub enum KeyAction<'a> {
    List,
    Status(KeyKind, &'a str),
    #[cfg(target_os = "macos")]
    Unlock(KeyKind, &'a str),
    Set(KeyKind, &'a str, &'a str),
    Remove(KeyKind, &'a str),
    Test(KeyKind, &'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    Invalid,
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
            Self::Invalid => "Enter a nonempty, single-line API key of up to 8192 bytes.",
            Self::ApprovalMismatch => {
                "The provider or endpoint changed. Approve a new copy for this installation."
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
        let target = ApiKeyTarget::for_connection(&self.descriptor)?;
        if target.endpoint.len() > 2048
            || ![self.id, target.provider.as_str()].iter().all(|name| {
                !name.is_empty()
                    && name.len() <= 128
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
        {
            return None;
        }
        Some(AccountTarget {
            kind: self.kind,
            id: self.id.to_owned(),
            provider: target.provider,
            endpoint: target.endpoint,
        })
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

pub fn install_account_copy(
    config: &BelltowerConfig,
    kind: KeyKind,
    id: &str,
    copy: AccountCopy,
    mode: Option<CredentialStoreMode>,
) -> Result<String, KeyError> {
    let target = targets(config)
        .find(|t| t.kind == kind && t.id == id)
        .ok_or(KeyError::Unknown)?;
    if target.account_target().as_ref() != Some(&copy.target) {
        return Err(KeyError::ApprovalMismatch);
    }
    if !valid_key(&copy.key)
        || copy.account.is_empty()
        || copy.account.len() > 256
        || copy.account.chars().any(char::is_control)
    {
        return Err(KeyError::Invalid);
    }
    let store = configured_credential_store(mode).map_err(|_| KeyError::Unavailable)?;
    if store.mode() == CredentialStoreMode::Ephemeral {
        return Err(KeyError::ReadOnly);
    }
    let store_id = &target.descriptor.id.0;
    store
        .store()
        .store(
            store_id,
            Credentials {
                provider: store_id.to_owned(),
                kind: CredentialKind::ApiKey,
                secret: copy.key,
                refresh_secret: None,
                metadata: CredentialMetadata {
                    account_id: Some(copy.account),
                    api_key_target: ApiKeyTarget::for_connection(&target.descriptor).map(Box::new),
                    ..Default::default()
                },
            },
        )
        .map_err(|_| KeyError::Unavailable)?;
    Ok(store.summary().to_owned())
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

pub async fn manage(config: &BelltowerConfig, action: KeyAction<'_>) -> Result<Value, KeyError> {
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
        let resolved = resolver
            .resolve_with_origin(&target.descriptor)
            .map_err(|_| KeyError::Unavailable)?
            .filter(|(c, _)| c.kind == CredentialKind::ApiKey);
        let source = resolved
            .as_ref()
            .map(|(_, managed)| if *managed { "stored" } else { "external" });
        let account = resolved
            .as_ref()
            .filter(|(c, _)| c.metadata.api_key_target.is_some())
            .and_then(|(c, _)| c.metadata.account_id.as_ref());
        let row = json!({ "kind": target.kind, "id": target.id, "label": target.id,
            "stored": ids.contains(&target.descriptor.id.0), "writable": writable,
            "configured": source.is_some(), "source": source, "account_target": target.account_target(), "account": account });
        #[cfg(target_os = "macos")]
        if source.is_none()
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
            let rows = targets(config)
                .map(|t| row(&t, &ids))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(json!({ "credentials": rows }));
        }
        #[cfg(target_os = "macos")]
        KeyAction::Unlock(kind, id) => (kind, id),
        KeyAction::Status(kind, id)
        | KeyAction::Set(kind, id, _)
        | KeyAction::Remove(kind, id)
        | KeyAction::Test(kind, id) => (kind, id),
    };
    let target = targets(config)
        .find(|t| t.kind == kind && t.id == id)
        .ok_or(KeyError::Unknown)?;
    let store_id = &target.descriptor.id.0;
    match action {
        #[cfg(target_os = "macos")]
        KeyAction::Unlock(_, _) => {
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
                .resolve_api_key(&target.descriptor)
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
        KeyAction::List | KeyAction::Status(_, _) => {}
    }
    Ok(json!({ "credential": row(&target, &stored_ids()?)? }))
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
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| KeyError::ProbeFailed)?;
    let mut request = client.get(url);
    if profile == "anthropic" {
        request = request.header("anthropic-version", "2023-06-01");
    }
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
        if anonymous.is_success() {
            return Err(KeyError::ProbeUnsupported);
        }
        if !matches!(anonymous.as_u16(), 401 | 403) {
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
