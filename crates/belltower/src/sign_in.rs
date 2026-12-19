use super::*;
use bt_auth::account::{Account, Session};

// The browser authenticates the account and holds the message device keys.
// No native credential or enrollment code travels in the link.
pub fn messages() -> Result<()> {
    let link = Account::open()?.messages_url();
    println!("{link}");
    if std::env::var_os("SSH_CONNECTION").is_none() && bt_tui::interactive() {
        open_browser(&link);
    }
    Ok(())
}

fn open_browser(url: &Url) -> bool {
    #[cfg(target_os = "macos")]
    let mut opener = ProcessCommand::new("/usr/bin/open");
    #[cfg(windows)]
    let mut opener = {
        let mut command = ProcessCommand::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut opener = ProcessCommand::new("xdg-open");
    opener
        .arg(url.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

pub async fn enter(device: bool, prompt: bool) -> Result<Option<Session>> {
    let account = Account::open()?;
    if let Some(session) = account.current().await? {
        if !prompt {
            println!("Signed in with ORCID · {}", session.subject);
        }
        return Ok(Some(session));
    }
    if prompt && !bt_tui::interactive() {
        return Err(bt_auth::account::required());
    }
    let mut selected = usize::from(
        device
            || std::env::var_os("SSH_CONNECTION").is_some()
            || (cfg!(target_os = "linux")
                && std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none()),
    );
    let mut expired = false;
    loop {
        if prompt || expired {
            selected = match setup_menu::choose(
                "Welcome to Belltower",
                if expired {
                    "Code expired or cancelled. Choose a way to get a new code."
                } else {
                    "Sign in to OpenSci to start chatting. Sharing stays off."
                },
                &[
                    "Sign in with ORCID in this browser".into(),
                    "Sign in with ORCID on another device".into(),
                ],
                selected,
                false,
            ) {
                Ok(i) => i,
                Err(e) if setup_menu::cancelled(&e) => return Ok(None),
                Err(e) => return Err(e),
            };
        }
        let login = account.start().await?;
        let mut link = login.url.clone();
        link.set_fragment(Some(&login.code));
        if selected == 0 && !open_browser(&link) {
            eprintln!("Open this address in your browser to sign in.");
        }
        let lifetime = if login.lifetime >= 60 {
            format!("{} min", login.lifetime / 60)
        } else {
            format!("{} seconds", login.lifetime)
        };
        eprintln!(
            "Sign in with ORCID at {}\nDevice   {}\n\nCompare the code    {}-{}\n\nExpires in {lifetime}. Only approve the code you requested.",
            login.url,
            login.machine,
            &login.code[..4],
            &login.code[4..],
        );
        let result = if bt_tui::interactive() {
            match bt_tui::wait_for_approval(
                account.poll(&login),
                login.url.as_str(),
                login.lifetime,
            )
            .await
            {
                Ok(value) => value,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    account.cancel(&login).await;
                    if prompt {
                        continue;
                    }
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
        } else {
            account.poll(&login).await
        };
        if matches!(result, Err(BelltowerError::SignInExpired)) && bt_tui::interactive() {
            expired = true;
            continue;
        }
        let session = result?;
        eprintln!("Signed in with ORCID · {}", session.subject);
        return Ok(Some(session));
    }
}

pub async fn authorize(command: &CommandSet) -> Result<bool> {
    use CommandSet::*;
    match command {
        Messages => return Ok(true),
        Login {
            action: Some(_), ..
        } => {
            let session = Account::open()?
                .current()
                .await?
                .ok_or_else(bt_auth::account::required)?;
            println!("Signed in with ORCID · {}", session.subject);
            return Ok(false);
        }
        Login { device_auth, .. } => {
            enter(*device_auth, false).await?;
            return Ok(false);
        }
        Logout => {
            Account::open()?.logout().await?;
            println!("Signed out of OpenSci.");
            return Ok(false);
        }
        Service { action, .. } if matches!(action.as_str(), "stop" | "status" | "containers") => {
            return Ok(true);
        }
        Eval(args) if args.offline() => return Ok(true),
        Session(SessionArgs {
            command: SessionCommand::Validate(_) | SessionCommand::Diff(_),
            ..
        }) => return Ok(true),
        Host { action, .. } if matches!(action.as_str(), "stop" | "status") => return Ok(true),
        Chat(_) | Resume(_) => {
            let Some(session) = enter(false, true).await? else {
                return Ok(false);
            };
            session.activate()?;
            return Ok(true);
        }
        _ => (),
    }
    if let Some(session) = Account::open()?.current().await? {
        session.activate()?;
        return Ok(true);
    }
    if matches!(command, Doctor) {
        super::check_binaries();
        println!("OpenSci · signed out\nRun belltower login to sign in with ORCID.");
        return Ok(false);
    }
    Err(bt_auth::account::required())
}
