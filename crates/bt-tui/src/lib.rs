#![forbid(unsafe_code)]
//! Keyboard picker shared by the launcher and the terminal chat client.
use crossterm::{
    cursor::{MoveTo, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{
        Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
        enable_raw_mode,
    },
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    widgets::{List, ListState, Paragraph, Wrap},
};
use std::io::{self, IsTerminal};
use std::time::Duration;

/// The launcher's only return values to the chat process. Keys stay on the host.
#[derive(serde::Serialize, serde::Deserialize)]
pub enum SetupResult {
    Model(bt_core::ConnectionId, String),
    Search(String),
}

pub fn interactive() -> bool {
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && std::env::var_os("TERM").is_none_or(|term| term != "dumb")
}

/// Keep the entire dialog (including any line or password prompts) off the chat transcript.
pub struct Dialog;

impl Dialog {
    pub fn enter() -> io::Result<Self> {
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            Clear(ClearType::All),
            MoveTo(0, 0)
        )?;
        Ok(Self)
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
    }
}

struct RawMode;
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), Clear(ClearType::All), MoveTo(0, 0), Show);
        let _ = disable_raw_mode();
    }
}

fn cancelled(key: &event::KeyEvent) -> bool {
    key.code == KeyCode::Esc
        || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
}

/// Disable echo before the prompt can trigger a paste. Never read a key
/// from the pipe used to answer a numbered setup menu.
pub fn read_secret(prompt: &str) -> io::Result<String> {
    // Unix can still use /dev/tty when the menu answers come from a pipe.
    let no_terminal = || {
        io::Error::new(
            io::ErrorKind::NotConnected,
            "Pasting an API key requires a terminal. Choose an environment variable or a command instead.",
        )
    };
    if cfg!(windows) && !io::stdin().is_terminal() {
        return Err(no_terminal());
    }
    // Keep the prompt on the controlling terminal under output redirection.
    let output = std::fs::OpenOptions::new()
        .write(true)
        .open(if cfg!(windows) { "CONOUT$" } else { "/dev/tty" })
        .map_err(|_| no_terminal())?;
    struct SecretInput {
        output: std::fs::File,
        restore_mode: bool,
    }
    impl Drop for SecretInput {
        fn drop(&mut self) {
            let _ = execute!(
                self.output,
                DisableBracketedPaste,
                crossterm::style::Print("\r\n")
            );
            if self.restore_mode {
                let _ = disable_raw_mode();
            }
        }
    }
    let restore_mode = !crossterm::terminal::is_raw_mode_enabled()?;
    enable_raw_mode()?;
    let mut input = SecretInput {
        output,
        restore_mode,
    };
    // Legacy Windows consoles deliver pasted text as regular key events.
    // Raw mode is required above. Only paste framing is optional.
    if let Err(error) = execute!(input.output, EnableBracketedPaste)
        && error.kind() != io::ErrorKind::Unsupported
    {
        return Err(error);
    }
    execute!(input.output, crossterm::style::Print(prompt))?;
    let mut value = String::new();
    loop {
        match event::read()? {
            Event::Paste(text) => {
                let text = text.trim_end_matches(['\r', '\n']);
                if text.chars().any(char::is_control) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Paste a single API key.",
                    ));
                }
                value.push_str(text);
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                // AltGr can be reported as Ctrl+Alt on Windows.
                let control = key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT);
                match key.code {
                    KeyCode::Esc => return Err(io::ErrorKind::Interrupted.into()),
                    KeyCode::Char('c' | 'd') if control => {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    KeyCode::Enter => return Ok(value),
                    KeyCode::Backspace => {
                        value.pop();
                    }
                    KeyCode::Char('u' | 'w') if control => value.clear(),
                    KeyCode::Char(c) if !control && !c.is_control() => value.push(c),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Let a person back out of browser approval without terminating the parent chat.
pub async fn wait_for_approval<F: Future>(
    approval: F,
    url: &str,
    lifetime: u64,
) -> io::Result<F::Output> {
    use base64::Engine;
    enable_raw_mode()?;
    let _raw = RawMode;
    eprint!("Waiting for browser approval. Press Esc to go back.\r\n");
    let started = std::time::Instant::now();
    let mut previous = None;
    tokio::pin!(approval);
    loop {
        let left = lifetime.saturating_sub(started.elapsed().as_secs());
        if previous != Some(left) {
            previous = Some(left);
            eprint!("\r{:02}:{:02} left   c  Copy link", left / 60, left % 60);
        }
        tokio::select! {
            result = &mut approval => return Ok(result),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                if event::poll(Duration::ZERO)?
                    && let Event::Key(key) = event::read()?
                    && key.kind == KeyEventKind::Press
                {
                    if cancelled(&key) {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Approval cancelled"));
                    }
                    if key.code == KeyCode::Char('c') && key.modifiers.is_empty() {
                        // Ask the user's terminal (also over SSH) to copy only the public URL.
                        let encoded = base64::engine::general_purpose::STANDARD.encode(url);
                        eprint!("\x1b]52;c;{encoded}\x07");
                    }
                }
            }
        }
    }
}

/// When launched from chat the parent already owns the alternate screen.
pub fn pick(
    title: &str,
    note: &str,
    choices: &[String],
    default: usize,
    filter: bool,
    in_dialog: bool,
) -> io::Result<usize> {
    if default >= choices.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "No choices are available.",
        ));
    }
    let _dialog = if in_dialog {
        None
    } else {
        Some(Dialog::enter()?)
    };
    enable_raw_mode()?;
    let _raw = RawMode;
    let mut ui = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    ui.clear()?;
    let mut query = String::new();
    let mut state = ListState::default().with_selected(Some(default));
    loop {
        let needle = query.to_lowercase();
        let matches = choices
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                let label = item.to_lowercase();
                needle.split_whitespace().all(|part| label.contains(part))
            })
            .collect::<Vec<_>>();
        let help = if ui.size()?.width < 38 {
            "↑↓ Move  Enter  Esc Back"
        } else if ui.size()?.width < 64 {
            "↑↓ Move   Enter Choose   Esc Back"
        } else if filter {
            "↑↓ Move   Type to filter   Enter Choose   Esc Back"
        } else {
            "↑↓ Move   Enter Choose   Esc Back"
        };
        ui.draw(|frame| {
            let screen = frame.area().inner(Margin {
                horizontal: 2,
                vertical: 1,
            });
            let width = screen.width.min(76);
            let spacing = if screen.height < 14 { 1 } else { 2 };
            let note_rows = if note.is_empty() || screen.height < 9 {
                0
            } else {
                2
            };
            let query_rows = if query.is_empty() { 0 } else { 1 };
            let list_rows = matches.len().clamp(1, 10) as u16;
            let height = (spacing * 3 + note_rows + query_rows + list_rows + 1).min(screen.height);
            let panel = Rect::new(
                screen.x + (screen.width - width) / 2,
                screen.y + (screen.height - height) / 4,
                width,
                height,
            );
            let [brand, header, detail, search, list, _, keys] = Layout::vertical([
                Constraint::Length(spacing),
                Constraint::Length(spacing),
                Constraint::Length(note_rows),
                Constraint::Length(query_rows),
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Length(spacing),
            ])
            .areas(panel);
            let quiet = Style::default().add_modifier(Modifier::DIM);
            frame.render_widget(Paragraph::new("Belltower").style(quiet), brand);
            frame.render_widget(
                Paragraph::new(title).style(Style::default().add_modifier(Modifier::BOLD)),
                header,
            );
            frame.render_widget(Paragraph::new(note).wrap(Wrap { trim: true }), detail);
            frame.render_widget(Paragraph::new(format!("Filter  {query}")), search);
            if matches.is_empty() {
                frame.render_widget(Paragraph::new("No matches").style(quiet), list);
            } else {
                let menu = List::new(matches.iter().map(|(_, s)| s.as_str()))
                    .highlight_symbol("› ")
                    .highlight_style(
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    );
                frame.render_stateful_widget(menu, list, &mut state);
            }
            frame.render_widget(
                Paragraph::new(help).style(quiet).wrap(Wrap { trim: true }),
                keys,
            );
        })?;
        if let Event::Key(key) = event::read()?
            && key.kind != KeyEventKind::Release
        {
            if cancelled(&key) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Menu closed"));
            }
            let selected = state.selected().unwrap_or(0);
            match key.code {
                KeyCode::Enter => {
                    if let Some((index, _)) = matches.get(selected) {
                        return Ok(*index);
                    }
                }
                KeyCode::Up if !matches.is_empty() => {
                    state.select(Some((selected + matches.len() - 1) % matches.len()))
                }
                KeyCode::Down if !matches.is_empty() => {
                    state.select(Some((selected + 1) % matches.len()))
                }
                KeyCode::Backspace if filter => {
                    query.pop();
                    state.select(Some(0));
                }
                KeyCode::Char(c)
                    if filter
                        && !c.is_control()
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    query.push(c);
                    state.select(Some(0));
                }
                _ => {}
            }
        }
    }
}
