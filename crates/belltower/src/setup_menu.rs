//! Small, keyboard-operated menus shared by first run and /setup.
use super::*;
use crossterm::{
    cursor::Show,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    widgets::{List, ListState, Paragraph, Wrap},
};

pub(super) fn interactive() -> bool {
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && std::env::var_os("TERM").is_none_or(|term| term != "dumb")
}

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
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
    if !interactive() {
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
    enable_raw_mode()?;
    let _screen = Screen;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut ui = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    ui.clear()?;
    let mut query = String::new();
    let mut state = ListState::default().with_selected(Some(default));
    loop {
        let needle = query.to_lowercase();
        let matches = choices
            .iter()
            .enumerate()
            .filter(|(_, item)| item.to_lowercase().contains(&needle))
            .collect::<Vec<_>>();
        let help = if filter {
            "↑ ↓  Select    Type to filter    Enter  Choose    Esc  Close"
        } else {
            "↑ ↓  Select    Enter  Choose    Esc  Close"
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
            frame.render_widget(Paragraph::new("Belltower  /  Setup").style(quiet), brand);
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
            if key.code == KeyCode::Esc
                || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
            {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Setup closed").into());
            }
            let selected = state.selected().unwrap_or(0);
            match key.code {
                KeyCode::Enter => {
                    if let Some((index, _)) = matches.get(selected) {
                        return Ok(*index);
                    }
                }
                KeyCode::Up => state.select(Some(selected.saturating_sub(1))),
                KeyCode::Down => {
                    state.select(Some((selected + 1).min(matches.len().saturating_sub(1))))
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
