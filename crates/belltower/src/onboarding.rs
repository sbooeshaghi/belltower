//! Interactive setup is optional. Each choice uses the same commands as Settings.
use super::*;

fn answer(prompt: &str) -> Result<String> {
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
pub(super) fn offer_shell_key(connection: &ConnectionDescriptor) -> Result<()> {
    if !launcher::service_available() {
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
        "Save the API key from {name} for this host's background service? [y/N]"
    ))? {
        let storage =
            store_credential(&connection.id.0, CredentialInput::Literal(key.secret), None)?;
        println!("Stored credentials for `{}` in {storage}.", connection.id);
    } else {
        println!("The service needs {name} in its own environment to use this key.");
    }
    Ok(())
}

pub(super) async fn search() -> Result<()> {
    let config = BelltowerConfig::load(None)?;
    let options: Vec<_> = config.web.backends.iter().filter(|b| b.enabled).collect();
    println!("Web search providers");
    for (index, backend) in options.iter().enumerate() {
        println!("  {}  {}", index + 1, backend.id);
    }
    loop {
        let input = answer("Choose a provider, or press Return to skip:")?;
        if input.is_empty() {
            return Ok(());
        }
        let Some(backend) = options.iter().enumerate().find_map(|(i, backend)| {
            (input == (i + 1).to_string() || backend.id.eq_ignore_ascii_case(&input))
                .then_some(*backend)
        }) else {
            println!("Choose a provider from the list.");
            continue;
        };
        let args = WebBackendCredentialArgs {
            backend: backend.id.clone(),
            storage: None,
            api_key: None,
            api_key_env: None,
            api_key_command: None,
        };
        let descriptor = backend.credential_descriptor();
        if bt_auth::CredentialResolver::new()?
            .resolve_api_key(&descriptor)
            .is_ok_and(|key| key.is_some())
        {
            offer_shell_key(&descriptor)?;
        } else {
            run_web_login(args.clone()).await?;
        }
        return run_web_configure(args).await;
    }
}

pub(super) async fn setup(args: SetupArgs) -> Result<()> {
    let explicit_model = args.non_interactive
        || args.connection.is_some()
        || args.model.is_some()
        || args.api_key.is_some()
        || args.api_key_env.is_some()
        || args.api_key_command.is_some();
    match args.section.as_deref() {
        Some("model") if explicit_model || wants("Configure a model provider now? [y/N]")? => {
            run_setup(args).await
        }
        Some("model") => Ok(()),
        Some("search") => search().await,
        Some("access") => launcher::run_host("start", None),
        _ if explicit_model => run_setup(args).await,
        _ => welcome().await,
    }
}

pub(super) async fn first_run() -> Result<()> {
    if io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && !config_dir().join("onboarding-complete").is_file()
    {
        welcome().await?;
    }
    Ok(())
}

async fn welcome() -> Result<()> {
    println!("Welcome to Belltower\nPress Return to skip any step. You can return with /setup.");
    if launcher::service_available()
        && wants("Connect this host to OpenSci for remote access and group chats? [y/N]")?
        && let Err(error) = launcher::run_host("start", None)
    {
        eprintln!("{error}\nRetry from chat with /setup access.");
    }
    if wants("Set up a model provider? [y/N]")?
        && let Err(error) = run_setup(SetupArgs::default()).await
    {
        eprintln!("{error}\nRetry from chat with /setup model.");
    }
    if wants("Set up a web search provider? [y/N]")?
        && let Err(error) = search().await
    {
        eprintln!("{error}\nRetry from chat with /setup search.");
    }
    fs::create_dir_all(config_dir())?;
    fs::write(config_dir().join("onboarding-complete"), b"1\n")?;
    Ok(())
}
