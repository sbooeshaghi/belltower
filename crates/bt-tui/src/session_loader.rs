use super::*;

pub(super) struct ChatSessionSelection {
    pub(super) session: SessionRecord,
    pub(super) branch_id: BranchId,
}

pub(super) async fn open_chat_session(
    client: &BelltowerClient,
    args: &ChatArgs,
    mode: ChatOpenMode,
    colocated: bool,
) -> Result<Option<ChatSessionSelection>, Box<dyn Error>> {
    if let Some(session_id) = args.session_id {
        let inspection = client.inspect_session(session_id).await?.inspection;
        let branch_id = active_or_default_branch(&inspection)?;
        return Ok(Some(ChatSessionSelection {
            session: inspection.session,
            branch_id,
        }));
    }

    if mode == ChatOpenMode::ResumePicker {
        let root = if args.project_root.is_some() || colocated {
            Some(
                client
                    .resolve_project_root(args.project_root.as_deref(), colocated)
                    .await?,
            )
        } else {
            None
        };
        let sessions = client.list_sessions().await?.sessions;
        let Some(selected) =
            pick_resume_session(&sessions, root.as_deref(), args.connection.as_ref())?
        else {
            return Ok(None);
        };
        let branch_id = active_or_default_branch_id(client, selected.session_id).await?;
        return Ok(Some(ChatSessionSelection {
            session: selected.clone(),
            branch_id,
        }));
    }

    let project_root = client
        .resolve_project_root(args.project_root.as_deref(), colocated)
        .await?;
    let connection_id = resolve_connection(client, args.connection.clone(), colocated).await?;
    let model_id = if args.local_setup {
        BelltowerConfig::load(None)?
            .connections
            .into_iter()
            .find(|c| c.id == connection_id)
            .map(|c| c.default_model)
    } else {
        None
    };
    let created = client
        .create_session(&CreateSessionRequest {
            execution: None,
            project_root,
            connection_id,
            model_id,
            tool_mode: None,
            display_name: args.display_name.clone(),
            objective: args.objective.clone(),
            budget: None,
            approval_mode: None,
        })
        .await?;
    Ok(Some(ChatSessionSelection {
        session: created.session,
        branch_id: created.branch.branch_id,
    }))
}

pub(super) async fn resolve_connection(
    client: &BelltowerClient,
    selected: Option<ConnectionId>,
    colocated: bool,
) -> Result<ConnectionId, Box<dyn Error>> {
    match selected {
        Some(id) => Ok(id),
        None if colocated => Ok(BelltowerConfig::load(None)?.defaults.default_connection),
        None => Ok(client
            .status_inspection()
            .await?
            .inspection
            .default_connection),
    }
}

pub(super) async fn active_or_default_branch_id(
    client: &BelltowerClient,
    session_id: SessionId,
) -> Result<BranchId, Box<dyn Error>> {
    active_or_default_branch(&client.inspect_session(session_id).await?.inspection)
}

fn active_or_default_branch(
    inspection: &bt_core::SessionInspection,
) -> Result<BranchId, Box<dyn Error>> {
    inspection
        .active_branch
        .as_ref()
        .map(|branch| branch.branch_id)
        .or_else(|| {
            inspection
                .branches
                .iter()
                .find(|branch| branch.is_default)
                .map(|branch| branch.branch_id)
        })
        .or_else(|| inspection.branches.first().map(|branch| branch.branch_id))
        .ok_or_else(|| "session has no branches".into())
}

pub(super) async fn load_session_state(
    client: BelltowerClient,
    session: SessionRecord,
) -> std::result::Result<LoadedSessionState, String> {
    let listed_sessions_fut = client.list_sessions();
    let inspection_fut = client.inspect_session(session.session_id);
    let connections_fut = client.connections();
    let (listed_sessions, inspection, connections) =
        tokio::try_join!(listed_sessions_fut, inspection_fut, connections_fut)
            .map_err(|error| error.to_string())?;
    let mut listed_sessions = listed_sessions.sessions;
    let inspection = inspection.inspection;
    let current_session = listed_sessions
        .iter()
        .find(|listed| listed.session_id == session.session_id)
        .cloned()
        .unwrap_or(inspection.session.clone());
    let branch_id = active_or_default_branch(&inspection).map_err(|err| err.to_string())?;
    let transcript =
        load_full_transcript(client.clone(), current_session.session_id, branch_id).await?;
    let queue_inspection = client
        .session_queue(current_session.session_id)
        .await
        .map_err(|error| error.to_string())?
        .inspection;
    let connection_model = current_session.model_id.clone().or_else(|| {
        connections
            .connections
            .iter()
            .find(|connection| connection.id == current_session.connection_id)
            .map(|connection| connection.default_model.clone())
    });
    if !listed_sessions
        .iter()
        .any(|listed| listed.session_id == current_session.session_id)
    {
        listed_sessions.push(current_session.clone());
    }

    Ok(LoadedSessionState {
        session: current_session,
        branch_id,
        messages: transcript.messages,
        message_seq_ids: transcript.message_seq_ids,
        operator_commands: transcript.operator_commands,
        has_more_history_before: transcript.has_more_before,
        sessions: listed_sessions,
        branches: inspection.branches,
        connections: connections.connections,
        connection_model,
        connection_models: Vec::new(),
        last_event_id: transcript.last_event_id.or(inspection.last_seq_id),
        queue_inspection,
    })
}

pub(super) async fn load_full_transcript(
    client: BelltowerClient,
    session_id: SessionId,
    branch_id: BranchId,
) -> std::result::Result<LoadedTranscriptPage, String> {
    let mut combined = LoadedTranscriptPage {
        messages: Vec::new(),
        message_seq_ids: Vec::new(),
        operator_commands: Vec::new(),
        has_more_before: false,
        last_event_id: None,
    };
    let mut before_seq = None;

    loop {
        let page = load_transcript_page(client.clone(), session_id, branch_id, before_seq).await?;
        if combined.last_event_id.is_none() {
            combined.last_event_id = page.last_event_id;
        }

        let oldest_message = page.message_seq_ids.iter().flatten().copied().min();
        let oldest_command = page
            .operator_commands
            .iter()
            .filter_map(|command| command.seq_id)
            .min();
        let oldest_seq = match (oldest_message, oldest_command) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (Some(left), None) => Some(left),
            (None, Some(right)) => Some(right),
            (None, None) => None,
        };
        let has_more_before = page.has_more_before;
        let messages = page.messages;
        let message_seq_ids = page.message_seq_ids;
        let operator_commands = page.operator_commands;
        merge_messages(
            &mut combined.messages,
            &mut combined.message_seq_ids,
            messages,
            message_seq_ids,
            None,
        );
        merge_operator_commands(&mut combined.operator_commands, operator_commands);
        if !has_more_before {
            combined.has_more_before = false;
            break;
        }
        let Some(next_before_seq) = oldest_seq else {
            combined.has_more_before = false;
            break;
        };
        before_seq = Some(next_before_seq);
    }

    Ok(combined)
}

pub(super) async fn load_transcript_page(
    client: BelltowerClient,
    session_id: SessionId,
    branch_id: BranchId,
    before_seq: Option<i64>,
) -> std::result::Result<LoadedTranscriptPage, String> {
    let messages_fut =
        client.branch_messages_page(session_id, branch_id, before_seq, TRANSCRIPT_PAGE_LIMIT);
    let commands_fut = client.branch_operator_commands_page(
        session_id,
        branch_id,
        before_seq,
        TRANSCRIPT_PAGE_LIMIT,
    );
    let (messages, commands) =
        tokio::try_join!(messages_fut, commands_fut).map_err(|error| error.to_string())?;

    Ok(LoadedTranscriptPage {
        messages: messages
            .messages
            .iter()
            .map(|entry| entry.message.clone())
            .collect(),
        message_seq_ids: messages
            .messages
            .iter()
            .map(|entry| Some(entry.seq_id))
            .collect(),
        operator_commands: commands
            .commands
            .into_iter()
            .map(|command| RecordedOperatorCommand {
                seq_id: Some(command.seq_id),
                occurred_at: command.occurred_at,
                command_type: command.command_type,
                raw_input: command.raw_input,
                output: command.output,
                success: command.success,
            })
            .collect(),
        has_more_before: messages.has_more_before || commands.has_more_before,
        last_event_id: messages.last_seq_id.or(commands.last_seq_id),
    })
}

pub(super) fn same_project_folder(recorded: &str, requested: &str) -> bool {
    use std::path::Path;
    if Path::new(recorded) == Path::new(requested) {
        return true;
    }
    // Windows canonical paths can have a verbatim prefix even when the user supplied a DOS or UNC path.
    match recorded.strip_prefix(r"\\?\") {
        Some(verbatim) => match verbatim.strip_prefix(r"UNC\") {
            Some(share) => requested
                .strip_prefix(r"\\")
                .is_some_and(|path| Path::new(path) == Path::new(share)),
            None => Path::new(verbatim) == Path::new(requested),
        },
        None => false,
    }
}

pub(super) fn matching_sessions<'a>(
    sessions: &'a [SessionRecord],
    project_root: &str,
    connection_id: &ConnectionId,
) -> Vec<&'a SessionRecord> {
    let mut matching = sessions
        .iter()
        .filter(|session| {
            same_project_folder(session.project_root.as_str(), project_root)
                && &session.connection_id == connection_id
        })
        .collect::<Vec<_>>();
    matching.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    matching
}

pub(super) fn sorted_sessions(sessions: &[SessionRecord]) -> Vec<&SessionRecord> {
    let mut sorted = sessions.iter().collect::<Vec<_>>();
    sorted.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    sorted
}

pub(super) fn resume_candidates<'a>(
    sessions: &'a [SessionRecord],
    project_root: Option<&str>,
    connection_id: Option<&ConnectionId>,
) -> (Vec<&'a SessionRecord>, bool) {
    let mut filtered = sorted_sessions(sessions);
    filtered.retain(|session| {
        project_root.is_none_or(|root| same_project_folder(session.project_root.as_str(), root))
            && connection_id.is_none_or(|id| &session.connection_id == id)
    });
    if filtered.is_empty() {
        (sorted_sessions(sessions), true)
    } else {
        (filtered, false)
    }
}

pub(super) fn pick_resume_session<'a>(
    sessions: &'a [SessionRecord],
    project_root: Option<&str>,
    connection_id: Option<&ConnectionId>,
) -> Result<Option<&'a SessionRecord>, Box<dyn Error>> {
    let (candidates, used_fallback) = resume_candidates(sessions, project_root, connection_id);
    if candidates.is_empty() {
        if bt_tui::interactive() {
            println!("No recent chats. Run belltower to start one.");
            return Ok(None);
        }
        return Err("No sessions are available to resume.".into());
    }

    if bt_tui::interactive() {
        let rows = candidates
            .iter()
            .map(|session| {
                let item = commands::resume_menu_item(session, None);
                format!("{}  ·  {}", item.label, item.description)
            })
            .collect::<Vec<_>>();
        let note = if used_fallback {
            "No matches in this folder or provider. Showing all chats."
        } else {
            "Type to search recent chats."
        };
        return match bt_tui::pick("Resume a chat", note, &rows, 0, true, false) {
            Ok(index) => Ok(Some(candidates[index])),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(None),
            Err(e) => Err(e.into()),
        };
    }

    println!("Resume session:");
    if used_fallback {
        println!("No sessions matched the current project or connection. Showing all sessions.");
    }
    for (index, session) in candidates.iter().enumerate() {
        println!(
            "  {}. {} [{}]  {}  {}",
            index + 1,
            session_title(Some(session)),
            short_id_string(&session.session_id.to_string()),
            session.connection_id,
            truncate_path(session.project_root.as_str(), 72)
        );
    }
    print!("Selection [1]: ");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Some(candidates[0]));
    }
    if let Ok(index) = trimmed.parse::<usize>()
        && let Some(session) = candidates.get(index.saturating_sub(1))
    {
        return Ok(Some(session));
    }
    candidates
        .iter()
        .find(|session| {
            session.session_id.to_string() == trimmed
                || short_id_string(&session.session_id.to_string()) == trimmed
        })
        .copied()
        .map(Some)
        .ok_or_else(|| format!("unknown resume selection `{trimmed}`").into())
}

pub(super) fn session_title(session: Option<&SessionRecord>) -> String {
    session
        .and_then(|session| session.display_name.clone())
        .unwrap_or_else(|| "session".to_owned())
}
