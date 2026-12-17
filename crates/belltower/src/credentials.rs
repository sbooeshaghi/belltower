use bt_auth::CredentialStoreMode;
use bt_core::{BelltowerConfig, BelltowerError, Result};
use bt_readiness::installation_keys::account_target;
use bt_readiness::installation_keys::{
    KeyAction, KeyError, KeyKind, MAX_KEY_BYTES, manage, manage_if_current,
};
use clap::{Subcommand, ValueEnum};
use std::io::{self, IsTerminal, Read};

#[derive(clap::Args, Debug)]
pub(crate) struct Args {
    #[command(subcommand)]
    action: Action,
    /// Scope from the provider settings row the user reviewed.
    #[arg(long, hide = true, global = true)]
    if_scope: Option<String>,
}

#[derive(Subcommand, Debug)]
enum Action {
    List,
    /// Receive a scoped custom key update on standard input from the owner settings panel.
    #[command(hide = true)]
    Custom,
    Status(Target),
    /// Read one literal API key from standard input.
    Set(Target),
    /// Allow this installation to use the matching encrypted OpenSci key.
    Allow(Target),
    /// Withdraw this installation's access without deleting the account key.
    Disconnect(Target),
    /// Delete the saved key for this provider on every authorized installation.
    Remove(Target),
    /// Make a protected provider request. Search tests run a one-result search.
    Test(Target),
}

#[derive(clap::Args, Debug)]
struct Target {
    kind: Kind,
    id: String,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Kind {
    Model,
    Search,
}

impl From<Kind> for KeyKind {
    fn from(value: Kind) -> Self {
        match value {
            Kind::Model => Self::Model,
            Kind::Search => Self::Search,
        }
    }
}

pub(crate) async fn run(args: Args) -> Result<()> {
    let config = BelltowerConfig::load(None)
        .map_err(|_| BelltowerError::Config("Could not load installation configuration.".into()))?;
    let key;
    let body;
    let action = match args.action {
        Action::List => KeyAction::List,
        Action::Custom => {
            if io::stdin().is_terminal() {
                return Err(public_error(KeyError::Invalid));
            }
            body = serde_json::from_reader(io::stdin().lock().take(65537))
                .map_err(|_| public_error(KeyError::Invalid))?;
            KeyAction::Custom(&body)
        }
        Action::Status(ref t) => KeyAction::Status(t.kind.into(), &t.id),
        Action::Remove(ref t) => KeyAction::Remove(t.kind.into(), &t.id),
        Action::Test(ref t) => KeyAction::Test(t.kind.into(), &t.id),
        Action::Allow(ref t) => KeyAction::Allow(t.kind.into(), &t.id),
        Action::Disconnect(ref t) => KeyAction::Disconnect(t.kind.into(), &t.id),
        Action::Set(ref t) => {
            if io::stdin().is_terminal() {
                return Err(BelltowerError::Auth(
                    "Supply the API key on piped standard input.".into(),
                ));
            }
            key = read_key(io::stdin().lock()).map_err(public_error)?;
            KeyAction::Set(t.kind.into(), &t.id, &key)
        }
    };
    let reply = manage_if_current(&config, action, args.if_scope.as_deref())
        .await
        .map_err(|error| {
            if error == KeyError::ApprovalMismatch {
                // The gateway reads only structured public output, never stderr.
                println!(r#"{{"error":"scope_changed"}}"#);
            }
            if let Action::Test(target) = &args.action
                && matches!(
                    error,
                    KeyError::Missing | KeyError::AccessDenied(_) | KeyError::ProbeFailed
                )
            {
                let login = match target.kind {
                    Kind::Model => "provider connect",
                    Kind::Search => "web connect",
                };
                return BelltowerError::Auth(format!(
                    "{error} To enter a key, run `belltower {login} {}`.",
                    target.id
                ));
            }
            public_error(error)
        })?;
    println!("{reply}");
    Ok(())
}

pub(super) async fn connect_model(
    config: &BelltowerConfig,
    descriptor: &bt_core::ConnectionDescriptor,
    input: bt_auth::CredentialInput,
    storage: Option<CredentialStoreMode>,
) -> Result<String> {
    if let Some(key) = input.resolve_secret()? {
        let tested = bt_readiness::installation_keys::check_model_key_for_setup(descriptor, &key)
            .await
            .map_err(public_error)?;
        if !tested {
            println!("Key verification unavailable. Send a message to check model access.");
        }
    }
    save(config, descriptor.id.0.as_str(), input, storage).await
}

pub(super) async fn save(
    config: &BelltowerConfig,
    connection: &str,
    input: bt_auth::CredentialInput,
    storage: Option<CredentialStoreMode>,
) -> Result<String> {
    let (kind, id) = connection
        .strip_prefix("web:")
        .map_or((KeyKind::Model, connection), |id| (KeyKind::Search, id));
    if let bt_auth::CredentialInput::Literal(ref key) = input
        && account_target(config, kind, id).is_ok()
    {
        manage(config, KeyAction::Set(kind, id, key))
            .await
            .map_err(public_error)?;
        return Ok("your encrypted OpenSci account".to_owned());
    }
    bt_auth::store_credential(connection, input, storage)
}

pub(super) async fn disconnect(config: &BelltowerConfig, connection: &str) -> Result<bool> {
    let (kind, id) = connection
        .strip_prefix("web:")
        .map_or((KeyKind::Model, connection), |id| (KeyKind::Search, id));
    if let Ok(target) = account_target(config, kind, id)
        && bt_auth::vault::permission(&target) == Some(true)
    {
        manage(config, KeyAction::Disconnect(kind, id))
            .await
            .map_err(public_error)?;
        println!("Disconnected this installation from the OpenSci key for {id}.");
        return Ok(true);
    }
    Ok(false)
}

fn public_error(error: KeyError) -> BelltowerError {
    BelltowerError::Auth(error.to_string())
}

fn read_key(reader: impl Read) -> std::result::Result<String, KeyError> {
    // Allow a trailing CRLF in addition to the maximum credential size.
    let mut key = String::new();
    reader
        .take((MAX_KEY_BYTES + 3) as u64)
        .read_to_string(&mut key)
        .map_err(|_| KeyError::Invalid)?;
    if key.ends_with('\n') {
        key.pop();
        if key.ends_with('\r') {
            key.pop();
        }
    }
    if key.len() > MAX_KEY_BYTES {
        return Err(KeyError::Invalid);
    }
    Ok(key)
}
