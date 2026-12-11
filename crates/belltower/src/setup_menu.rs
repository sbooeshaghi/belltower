//! Launcher-specific setup and non-interactive selection.
use super::*;

pub(super) fn in_chat() -> bool {
    std::env::var_os("BELLTOWER_CHAT_SETUP_RESULT").is_some()
}

pub(super) fn report(outcome: bt_tui::SetupResult) -> Result<()> {
    if let Some(path) = std::env::var_os("BELLTOWER_CHAT_SETUP_RESULT") {
        let result = fs::OpenOptions::new().write(true).open(path)?;
        serde_json::to_writer(result, &outcome)?;
    }
    Ok(())
}

pub(super) fn cancelled(error: &BelltowerError) -> bool {
    matches!(error, BelltowerError::Io(e) if e.kind() == io::ErrorKind::Interrupted)
}

pub(super) fn choose(
    title: &str,
    note: &str,
    choices: &[String],
    default: usize,
    filter: bool,
) -> Result<usize> {
    if default >= choices.len() {
        return Err(BelltowerError::Config("No choices are available.".into()));
    }
    if !bt_tui::interactive() {
        println!("{title}\n{note}");
        for (i, label) in choices.iter().enumerate() {
            println!("  {}. {label}", i + 1);
        }
        let input = onboarding::answer(&format!("Selection [{}]:", default + 1))?;
        if input.is_empty() {
            return Ok(default);
        }
        return input
            .parse::<usize>()
            .ok()
            .and_then(|i| i.checked_sub(1))
            .filter(|i| *i < choices.len())
            .or_else(|| {
                choices
                    .iter()
                    .position(|s| s.to_lowercase().starts_with(&input.to_lowercase()))
            })
            .ok_or_else(|| BelltowerError::Config("Choose an item from the list.".into()));
    }
    Ok(bt_tui::pick(
        title,
        note,
        choices,
        default,
        filter,
        in_chat(),
    )?)
}
