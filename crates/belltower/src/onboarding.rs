//! Interactive setup is optional. Each choice uses the same commands as Settings.
use super::*;

pub(super) fn answer(prompt: &str) -> Result<String> {
    print!("{prompt} ");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim().to_owned())
}

fn wants(prompt: &str) -> Result<bool> {
    loop {
        match answer(prompt)?.to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "" | "n" | "no" => return Ok(false),
            _ => println!("Enter y or press Return to skip."),
        }
    }
}

/// SSH shells and background services may have different environments.
pub(super) async fn offer_shell_key(connection: &ConnectionDescriptor) -> Result<()> {
    if bt_auth::vault::allowed(connection) || !launcher::service_available() {
        return Ok(());
    }
    let Some((key, false)) = bt_auth::CredentialResolver::new()?.resolve_with_origin(connection)?
    else {
        return Ok(());
    };
    if !connection
        .auth_sources
        .iter()
        .any(|source| source.strip_prefix("env:") == Some(key.source.as_str()))
    {
        return Ok(());
    }
    let name = &key.source;
    if wants(&format!(
        "Save the API key from {name} for this host? Eligible HTTPS keys are encrypted in OpenSci. [y/N]"
    ))? {
        let storage = credentials::save(
            &BelltowerConfig::load(None)?,
            &connection.id.0,
            CredentialInput::Literal(key.secret),
            None,
        )
        .await?;
        println!("Stored credentials for `{}` in {storage}.", connection.id);
    } else {
        println!("The service needs {name} in its own environment to use this key.");
    }
    Ok(())
}

pub(super) async fn search() -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let options: Vec<_> = config.web.backends.iter().filter(|b| b.enabled).collect();
    let labels = options
        .iter()
        .map(|b| b.id.clone())
        .chain(std::iter::once("Skip for now".to_owned()))
        .collect::<Vec<_>>();
    let index = setup_menu::choose(
        "Choose a web search provider",
        "Your model provider is configured separately.",
        &labels,
        labels.len() - 1,
        true,
    )?;
    let Some(backend) = options.get(index) else {
        return Ok(());
    };
    let args = WebBackendCredentialArgs {
        backend: backend.id.clone(),
        storage: None,
        api_key: None,
        api_key_env: None,
        api_key_command: None,
    };
    let descriptor = backend.credential_descriptor();
    if bt_auth::vault::allowed(&descriptor)
        || bt_auth::CredentialResolver::new()?
            .resolve_api_key(&descriptor)
            .is_ok_and(|key| key.is_some())
    {
        offer_shell_key(&descriptor).await?;
    } else {
        run_web_login(args.clone()).await?;
    }
    run_web_configure(args).await?;
    setup_menu::report(bt_tui::SetupResult::Search(backend.id.clone()))
}

pub(super) fn host(action: &str, state: Option<PathBuf>) -> Result<()> {
    let action = if action == "manage" {
        let actions = [
            ("Check host status", "status"),
            ("Start remote access", "start"),
            ("Stop remote access", "stop"),
            ("Enable isolated hosting with Docker", "containers"),
            ("Back", ""),
        ];
        let labels = actions
            .iter()
            .map(|(title, _)| title.to_string())
            .collect::<Vec<_>>();
        match setup_menu::choose(
            "Host",
            "Remote access is separate from sign-in. Use /invite to share this chat.",
            &labels,
            0,
            false,
        ) {
            Ok(i) if !actions[i].1.is_empty() => actions[i].1,
            Ok(_) => return Ok(()),
            Err(e) if setup_menu::cancelled(&e) => return Ok(()),
            Err(e) => return Err(e),
        }
    } else {
        action
    };
    launcher::run_host(action, state)
}

pub(super) async fn setup(args: SetupArgs) -> Result<()> {
    let explicit_model = args.non_interactive
        || args.connection.is_some()
        || args.model.is_some()
        || args.api_key.is_some()
        || args.api_key_env.is_some()
        || args.api_key_command.is_some();
    let result = match args.section.as_deref() {
        Some("model") => run_setup(args).await,
        Some("search") => search().await,
        _ if explicit_model => run_setup(args).await,
        _ => welcome().await,
    };
    match result {
        Err(e) if setup_menu::cancelled(&e) => Ok(()),
        Err(e) if setup_menu::in_chat() => {
            eprintln!("{e}");
            answer("Press Return to go back to chat.")?;
            Err(e)
        }
        other => other,
    }
}

async fn welcome() -> Result<()> {
    let steps = [
        ("Model provider · API key or local model", "model"),
        ("Web search provider", "search"),
    ];
    let mut options: Vec<_> = steps.iter().map(|(label, _)| (*label).to_owned()).collect();
    options.push(
        if setup_menu::in_chat() {
            "Back to chat"
        } else {
            "Done"
        }
        .to_owned(),
    );
    let mut selected = 0;
    loop {
        let choice = match setup_menu::choose(
            "Set up providers",
            "Choose a model to chat. Web search is optional.",
            &options,
            selected,
            false,
        ) {
            Ok(index) => index,
            Err(e) if setup_menu::cancelled(&e) => break,
            Err(e) => return Err(e),
        };
        let Some(&(_, section)) = steps.get(choice) else {
            break;
        };
        let result = match section {
            "model" => run_setup(SetupArgs::default()).await,
            _ => search().await,
        };
        if let Err(e) = result {
            if setup_menu::cancelled(&e) {
                selected = choice;
                continue;
            }
            eprintln!("{e}\nRetry from chat with /setup {section}.");
            answer("Press Return to continue.")?;
        }
        if setup_menu::in_chat() {
            break;
        }
        selected = choice + 1;
    }
    Ok(())
}
