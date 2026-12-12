use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bt_auth::CredentialStoreMode;
use bt_core::{BelltowerConfig, BelltowerError, Result};
use bt_readiness::installation_keys::{AccountCopy, account_target, install_account_copy};
use bt_readiness::installation_keys::{KeyAction, KeyError, KeyKind, MAX_KEY_BYTES, manage};
use clap::{Subcommand, ValueEnum};
use sha2::{Digest, Sha256};
use std::io::{self, IsTerminal, Read};
use std::time::Duration;

#[derive(clap::Args, Debug)]
pub(crate) struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand, Debug)]
enum Action {
    List,
    Status(Target),
    /// Read one literal API key from standard input.
    Set(Target),
    /// Sign in with ORCID to use a personal provider key on this installation.
    UseAccount(Target),
    /// Receive a verified account copy from the installation gateway on stdin.
    #[command(hide = true)]
    InstallAccount(Target),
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
    let action = match args.action {
        Action::List => KeyAction::List,
        Action::Status(ref t) => KeyAction::Status(t.kind.into(), &t.id),
        Action::Remove(ref t) => KeyAction::Remove(t.kind.into(), &t.id),
        Action::Test(ref t) => KeyAction::Test(t.kind.into(), &t.id),
        Action::UseAccount(ref t) => {
            use_account(&config, t.kind.into(), &t.id, None).await?;
            KeyAction::Status(t.kind.into(), &t.id)
        }
        Action::InstallAccount(ref t) => {
            if io::stdin().is_terminal() {
                return Err(public_error(KeyError::Invalid));
            }
            let mut input = Vec::new();
            io::stdin().lock().take(65537).read_to_end(&mut input)?;
            if input.len() > 65536 {
                return Err(public_error(KeyError::Invalid));
            }
            let copy: AccountCopy =
                serde_json::from_slice(&input).map_err(|_| public_error(KeyError::Invalid))?;
            install_account_copy(&config, t.kind.into(), &t.id, copy, None)
                .map_err(public_error)?;
            KeyAction::Status(t.kind.into(), &t.id)
        }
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
    let reply = manage(&config, action).await.map_err(|error| {
        if let Action::Test(target) = &args.action
            && matches!(
                error,
                KeyError::Missing | KeyError::AccessDenied(_) | KeyError::ProbeFailed
            )
        {
            let login = match target.kind {
                Kind::Model => "login",
                Kind::Search => "web login",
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

pub(super) async fn use_account(
    config: &BelltowerConfig,
    kind: KeyKind,
    id: &str,
    storage: Option<CredentialStoreMode>,
) -> Result<String> {
    let target = account_target(config, kind, id).map_err(public_error)?;
    let origin = std::env::var("BELLTOWER_ACCOUNT_ORIGIN")
        .unwrap_or_else(|_| "https://opensci.chat".to_owned());
    let url = url::Url::parse(&origin).map_err(|_| public_error(KeyError::Invalid))?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(BelltowerError::Config(
            "BELLTOWER_ACCOUNT_ORIGIN must be an HTTPS origin.".into(),
        ));
    }
    if bt_auth::configured_credential_store(storage)?.mode() == CredentialStoreMode::Ephemeral {
        return Err(public_error(KeyError::ReadOnly));
    }
    let verifier = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut approval = url.join("/connect/keys").expect("fixed path");
    let fragment = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("cli", &challenge)
        .append_pair(
            "target",
            &serde_json::to_string(&target).expect("plain data"),
        )
        .finish();
    approval.set_fragment(Some(&fragment));
    eprintln!(
        "Open {approval}\nMatch code {} and approve this installation.",
        &challenge[..8]
    );
    let claim = url.join("/connect/keys/redeem").expect("fixed path");
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10));
    if let Some(path) = std::env::var_os("BELLTOWER_ACCOUNT_CA_FILE") {
        let cert = reqwest::Certificate::from_pem(&std::fs::read(path)?).map_err(|_| {
            BelltowerError::Config("Invalid account service CA certificate.".into())
        })?;
        builder = builder.add_root_certificate(cert);
    }
    let http = builder
        .build()
        .map_err(|_| public_error(KeyError::Unavailable))?;
    let body = serde_json::json!({"verifier": verifier, "target": target});
    let wait = async {
        loop {
            let response = http
                .post(claim.clone())
                .json(&body)
                .send()
                .await
                .map_err(|_| BelltowerError::Auth("Could not reach the account service.".into()))?;
            match response.status() {
                reqwest::StatusCode::OK => {
                    let copy: AccountCopy = response
                        .json()
                        .await
                        .map_err(|_| public_error(KeyError::Invalid))?;
                    let current = BelltowerConfig::load(None)?;
                    return install_account_copy(&current, kind, id, copy, storage)
                        .map_err(public_error);
                }
                reqwest::StatusCode::ACCEPTED => tokio::time::sleep(Duration::from_secs(2)).await,
                reqwest::StatusCode::NOT_FOUND => {
                    return Err(BelltowerError::Auth(
                        "This OpenSci service does not support personal provider keys yet.".into(),
                    ));
                }
                _ => {
                    return Err(BelltowerError::Auth(
                        "Account approval was unavailable. Start a new request.".into(),
                    ));
                }
            }
        }
    };
    let approval = tokio::time::timeout(Duration::from_secs(300), wait);
    let result = if super::setup_menu::in_chat() && bt_tui::interactive() {
        bt_tui::wait_for_approval(approval).await?
    } else {
        approval.await
    };
    result.map_err(|_| BelltowerError::Auth("Account key approval expired.".into()))?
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
