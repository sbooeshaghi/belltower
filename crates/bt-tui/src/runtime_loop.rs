use super::*;
use crossterm::SynchronizedUpdate;
use ratatui::backend::Backend;
use std::io::stdout;

const ACTIVE_TURN_POLL_INTERVAL: Duration = Duration::from_millis(16);
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChatOpenMode {
    New,
    ResumePicker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChatExit {
    Quit,
    Detached,
}

pub(super) async fn run_chat(
    client: BelltowerClient,
    args: ChatArgs,
    mode: ChatOpenMode,
    colocated: bool,
) -> Result<ChatExit, Box<dyn Error>> {
    let mut trace = StartupTrace::from_env("bt-tui");
    trace.mark("tui.start");
    trace.mark("session.open.start");
    let local_defaults = colocated || args.local_setup;
    let Some(selection) = open_chat_session(&client, &args, mode, local_defaults).await? else {
        return Ok(ChatExit::Quit);
    };
    trace.mark("session.open.done");

    trace.mark("app.construct.start");
    let mut app = ChatApp::new(
        client,
        selection.session.session_id,
        selection.branch_id,
        selection.session.project_root.to_string(),
        selection.session.connection_id.clone(),
    );
    app.apply_session_metadata(selection.session);
    app.local_defaults = local_defaults;
    app.setup.active = true;
    app.setup.local = args.local_setup;
    app.setup.no_prompt = args.no_setup;
    app.assistant_commit_batch_size = Some(1);
    trace.mark("app.construct.done");

    trace.mark("terminal.enter.start");
    let mut guard = TerminalGuard::enter()?;
    let (initial_width, initial_height) = crossterm::terminal::size()?;
    app.set_transcript_output_width(initial_width);
    app.set_input_view_width(composer_wrap_width(initial_width));
    app.set_bottom_panel_view_width(initial_width);
    let mut terminal = create_inline_terminal(desired_inline_viewport_height(
        &mut app,
        initial_width,
        initial_height,
    ))?;
    terminal.clear()?;
    app.pending_scrollback_reset_lines = Some(app.compose_scrollback_reset_lines());
    app.pending_hard_clear = false;
    app.pending_visible_clear = false;
    trace.mark("terminal.enter.done");

    trace.mark("first_paint.start");
    draw_chat_frame(&mut terminal, &mut app)?;
    trace.mark("first_paint.done");

    trace.mark("post_paint.metadata_refresh.start");
    app.load_initial_transcript().await?;
    trace.mark("post_paint.metadata_refresh.done");
    trace.mark("post_paint.sse_connect.start");
    app.ensure_event_stream();
    trace.mark("post_paint.sse_connect.done");

    loop {
        if let Err(error) = app.poll_background().await {
            app.show_error(format!("background update failed: {error}"));
        }
        if let Some(section) = app.setup.requested.take() {
            drop(guard);
            let selection = setup::run(section, app.session_id).map_err(|e| e.to_string());
            if section == "logout" && selection.is_ok() {
                return Ok(ChatExit::Quit);
            }
            guard = TerminalGuard::enter()?;
            terminal.invalidate_viewport();
            app.finish_setup(selection).await;
        }
        app.run_stream_commit_tick();
        app.flush_pending_escape_prefix_if_expired(Instant::now());
        if app.should_quit {
            break;
        }
        draw_chat_frame(&mut terminal, &mut app)?;
        if app.should_quit {
            break;
        }

        if event::poll(poll_interval(&app))? {
            handle_terminal_event(&mut terminal, &mut app, event::read()?).await?;
        } else {
            app.flush_pending_escape_prefix_if_expired(Instant::now());
            if !app.should_quit {
                handle_idle_refresh(&mut app).await?;
            }
        }
    }

    // Leave committed messages in terminal scrollback. Hand the shell a clean
    // line instead of leaving its prompt in the middle of the composer.
    terminal.clear()?;
    Write::flush(terminal.backend_mut())?;
    Ok(if app.detach_requested {
        ChatExit::Detached
    } else {
        ChatExit::Quit
    })
}

fn draw_chat_frame(
    terminal: &mut custom_terminal::Terminal<impl Backend + Write>,
    app: &mut ChatApp,
) -> Result<(), Box<dyn Error>> {
    let terminal_size = terminal.size()?;
    app.set_transcript_output_width(terminal_size.width);
    app.set_input_view_width(composer_wrap_width(terminal_size.width));
    app.set_bottom_panel_view_width(terminal_size.width);
    stdout().sync_update(|_| {
        let draw_height =
            desired_inline_viewport_height(app, terminal_size.width, terminal_size.height);
        terminal.prepare_viewport(draw_height)?;
        process_terminal_actions(terminal, app)?;
        sync_transcript_scrollback(terminal, app)?;
        terminal.draw(|frame| draw_chat(frame, app))
    })??;
    Ok(())
}

fn poll_interval(app: &ChatApp) -> Duration {
    let base = if app.active_turn_is_live() {
        ACTIVE_TURN_POLL_INTERVAL
    } else {
        IDLE_POLL_INTERVAL
    };
    app.pending_escape_prefix_poll_delay(Instant::now())
        .map_or(base, |delay| delay.min(base))
}

async fn handle_terminal_event(
    terminal: &mut custom_terminal::Terminal<impl Backend + Write>,
    app: &mut ChatApp,
    event: TerminalEvent,
) -> Result<(), Box<dyn Error>> {
    match event {
        TerminalEvent::Key(key)
            if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
        {
            if let Some(action) = app.handle_key(key) {
                dispatch_chat_action(app, action).await;
            }
        }
        TerminalEvent::Paste(text) => {
            app.handle_paste(&text);
        }
        TerminalEvent::Resize(width, _) => {
            terminal.autoresize()?;
            terminal.invalidate_viewport();
            let resized_width = terminal.size()?.width.max(width);
            app.prepare_scrollback_reflow_for_resize(resized_width);
        }
        _ => {}
    }

    Ok(())
}

async fn dispatch_chat_action(app: &mut ChatApp, action: ChatAction) {
    match action {
        ChatAction::Send => {
            if let Err(error) = app.send_input().await {
                app.show_error(format!("send failed: {error}"));
            }
        }
        ChatAction::Refresh => app.request_transcript_refresh(None),
        ChatAction::Cancel => app.cancel_active_turn(None),
        ChatAction::ApproveLastPendingOnce => {
            if let Err(error) = app
                .start_resolve_last_pending(true, ApprovalScope::Once, None)
                .await
            {
                app.show_error(format!("approval failed: {error}"));
            }
        }
        ChatAction::ApproveLastPendingSession => {
            if let Err(error) = app
                .start_resolve_last_pending(true, ApprovalScope::Session, None)
                .await
            {
                app.show_error(format!("approval failed: {error}"));
            }
        }
        ChatAction::ApproveLastPendingAlways => {
            if let Err(error) = app
                .start_resolve_last_pending(true, ApprovalScope::Always, None)
                .await
            {
                app.show_error(format!("approval failed: {error}"));
            }
        }
        ChatAction::DenyLastPending => {
            if let Err(error) = app
                .start_resolve_last_pending(false, ApprovalScope::Once, None)
                .await
            {
                app.show_error(format!("denial failed: {error}"));
            }
        }
        ChatAction::PreviousBranch => app.cycle_branch(-1),
        ChatAction::NextBranch => app.cycle_branch(1),
        ChatAction::PreviousSession => app.cycle_session(-1),
        ChatAction::NextSession => app.cycle_session(1),
        ChatAction::NewSession => app.create_session(None),
        ChatAction::CreateBranch => app.create_branch(None),
    }
}

async fn handle_idle_refresh(app: &mut ChatApp) -> Result<(), Box<dyn Error>> {
    if app.pending_session_load.is_none()
        && !app.has_pending_request()
        && app.last_metadata_refresh.elapsed() >= METADATA_REFRESH_INTERVAL
    {
        if let Err(error) = app.refresh_metadata().await {
            app.last_metadata_refresh = Instant::now();
            app.show_error(format!("refresh failed: {error}"));
        }
    } else if app.pending_session_load.is_none()
        && !app.has_pending_request()
        && app.event_stream.is_none()
        && app.last_refresh.elapsed() >= FALLBACK_REFRESH_INTERVAL
    {
        // A transcript page's session head can skip undelivered chunks and turn
        // boundaries. Poll the same committed events the stream would deliver.
        match app
            .client
            .session_events(app.session_id, app.last_event_id)
            .await
        {
            Ok(page) => {
                for event in page.events {
                    app.apply_stream_event(event);
                }
            }
            Err(error) => app.show_error(format!("refresh failed: {error}")),
        }
        app.last_refresh = Instant::now();
    }

    Ok(())
}
