//! Only destination metadata is cached. Each use resolves the current revision
//! against the active installation, including after rotation or revocation.
use crate::{
    ResolvedCredential,
    account::{Account, active, required},
};
use bt_core::{
    ApiKeyTarget, AuthMethodKind, BelltowerError, ConnectionDescriptor, CredentialKind,
    CredentialMetadata, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::RwLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyKind {
    Model,
    Search,
    Other,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountTarget {
    pub kind: KeyKind,
    pub id: String,
    pub provider: String,
    pub endpoint: String,
}

impl AccountTarget {
    /// A key saved for a matching, externally configured endpoint is not by
    /// itself permission to add a provider. Registration includes a model.
    pub fn valid_model(model: &str) -> bool {
        !model.is_empty()
            && model.len() <= 512
            && model.trim() == model
            && !model.chars().any(char::is_control)
    }

    pub fn model_connection(&self, model: Option<&str>) -> Option<ConnectionDescriptor> {
        if self.kind != KeyKind::Model
            || !matches!(self.provider.as_str(), "openai-compatible" | "anthropic")
            || !self
                .id
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || model.is_some_and(|m| !Self::valid_model(m))
            || self.endpoint.contains(['@', '\\'])
        {
            return None;
        }
        let connection = ConnectionDescriptor {
            id: bt_core::ConnectionId::new(self.id.clone()),
            provider: self.provider.clone(),
            base_url: url::Url::parse(&self.endpoint).ok()?,
            default_model: model.unwrap_or_default().to_owned(),
            auth_methods: vec![bt_core::ConnectionAuthMethodDescriptor {
                id: "api_key".into(),
                kind: AuthMethodKind::ApiKey,
                label: "API key".into(),
                source_hint: None,
                supports_refresh: false,
            }],
            auth_sources: vec!["special:opensci".to_owned()],
            model_fallbacks: vec![],
            discoverable_model_selectors: vec![],
        };
        (Self::for_connection(&connection).as_ref() == Some(self)).then_some(connection)
    }

    pub fn for_connection(connection: &ConnectionDescriptor) -> Option<Self> {
        let target = ApiKeyTarget::for_connection(connection)?;
        if connection.id.0 == "local"
            || connection
                .auth_methods
                .iter()
                .any(|method| method.kind == AuthMethodKind::OAuthDeviceCode)
        {
            return None;
        }
        let (kind, id) = connection
            .id
            .0
            .strip_prefix("web:")
            .map_or((KeyKind::Model, connection.id.0.as_str()), |id| {
                (KeyKind::Search, id)
            });
        if target.endpoint.len() > 2048
            || ![id, target.provider.as_str()].iter().all(|name| {
                !name.is_empty()
                    && name.len() <= 128
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
        {
            return None;
        }
        Some(Self {
            kind,
            id: id.to_owned(),
            provider: target.provider,
            endpoint: target.endpoint,
        })
    }
}

#[derive(Clone, Deserialize)]
pub(crate) struct Grant {
    target: AccountTarget,
    allowed: bool,
    default_model: Option<String>,
}
static INVENTORY: RwLock<Vec<Grant>> = RwLock::new(Vec::new());

pub(crate) fn update(keys: &[Grant], other: &[Grant]) {
    *INVENTORY.write().expect("grant inventory") = keys.iter().chain(other).cloned().collect();
    bt_core::register_account_models(|| {
        INVENTORY
            .read()
            .expect("grant inventory")
            .iter()
            .filter_map(|grant| {
                grant
                    .target
                    .model_connection(Some(grant.default_model.as_deref()?))
            })
            .collect()
    });
}

pub fn inventory() -> Vec<AccountTarget> {
    if active().is_none() {
        return vec![];
    }
    INVENTORY
        .read()
        .expect("grant inventory")
        .iter()
        .map(|entry| entry.target.clone())
        .collect()
}

pub fn permission(target: &AccountTarget) -> Option<bool> {
    active()?;
    INVENTORY
        .read()
        .ok()?
        .iter()
        .find(|g| &g.target == target)
        .map(|g| g.allowed)
}

pub fn allowed(connection: &ConnectionDescriptor) -> bool {
    AccountTarget::for_connection(connection).is_some_and(|t| permission(&t) == Some(true))
}

pub enum Change<'a> {
    Save(&'a str),
    Register { key: &'a str, model: &'a str },
    Allow,
    Disconnect,
    Delete,
}

pub async fn change(target: &AccountTarget, change: Change<'_>) -> Result<()> {
    let account = Account::open()?;
    let session = account.require().await?;
    let mut body = json!({"target":target});
    let action = match change {
        Change::Register { key, model } => {
            body["key"] = json!(key);
            body["default_model"] = json!(model);
            "register"
        }
        Change::Save(key) => {
            body["key"] = json!(key);
            "save"
        }
        Change::Allow => "allow",
        Change::Disconnect => "disconnect",
        Change::Delete => "remove",
    };
    account.request(&session, action, body).await?;
    account.require().await?;
    Ok(())
}

pub(crate) async fn resolve(
    connection: &ConnectionDescriptor,
) -> Result<Option<ResolvedCredential>> {
    if !allowed(connection) {
        return Ok(None);
    }
    let target = AccountTarget::for_connection(connection).ok_or_else(required)?;
    let account = Account::open()?;
    let session = account.require().await?;
    if permission(&target) != Some(true) {
        return Err(required());
    }
    let mut reply = account
        .request(&session, "key", json!({"target":target}))
        .await?;
    if reply["target"] != json!(target) || reply["account"] != session.owner() {
        return Err(BelltowerError::Auth(
            "Provider approval changed. Review API Keys.".into(),
        ));
    }
    let Value::String(secret) = reply["key"].take() else {
        return Err(required());
    };
    Ok(Some(ResolvedCredential {
        provider: connection.id.0.clone(),
        kind: CredentialKind::ApiKey,
        source: "OpenSci".into(),
        tried_sources: vec!["OpenSci".into()],
        secret,
        refresh_secret: None,
        metadata: CredentialMetadata {
            account_id: Some(session.owner()),
            api_key_target: ApiKeyTarget::for_connection(connection).map(Box::new),
            ..Default::default()
        },
    }))
}
