use bt_core::{BelltowerConfig, BelltowerError, Result};
use bt_readiness::installation_keys::{KeyAction, KeyError, KeyKind, MAX_KEY_BYTES, manage};
use clap::{Subcommand, ValueEnum};
use std::io::{self, IsTerminal, Read};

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
    let reply = manage(&config, action).await.map_err(public_error)?;
    println!("{reply}");
    Ok(())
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
