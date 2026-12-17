use super::*;

type Read<T> = Option<JoinHandle<Result<T, String>>>;

struct Metadata {
    sessions: Vec<SessionRecord>,
    connections: Vec<ConnectionDescriptor>,
    branches: Vec<BranchRecord>,
}

async fn load_metadata(client: &BelltowerClient, session: SessionId) -> Result<Metadata, String> {
    let (sessions, connections, branches) = tokio::try_join!(
        client.list_sessions(),
        client.connections(),
        client.branches(session),
    )
    .map_err(|e| e.to_string())?;
    Ok(Metadata {
        sessions: sessions.sessions,
        connections: connections.connections,
        branches: branches.branches,
    })
}

// Each slot belongs to one displayed session and branch. Only reads are
// cancelled on navigation. Writes keep their normal acknowledgement paths.
#[derive(Default)]
pub(super) struct PendingReads {
    initial: Read<(LoadedTranscript, SessionQueueInspection, Metadata)>,
    pub(super) older: Option<i64>,
    backfill: Read<(LoadedTranscript, Option<ComposerState>)>,
    earlier_rows_hidden: bool,
    retry_at: Option<Instant>,
    pub(super) submitted_draft: Option<String>,
    metadata: Read<Metadata>,
    queue: Read<SessionQueueInspection>,
    prompt_stale: bool,
    fallback: Read<Vec<EventEnvelope>>,
}

fn cancel<T>(slot: &mut Read<T>) {
    if let Some(task) = slot.take() {
        task.abort();
    }
}

impl Drop for PendingReads {
    fn drop(&mut self) {
        cancel(&mut self.initial);
        cancel(&mut self.backfill);
        cancel(&mut self.metadata);
        cancel(&mut self.queue);
        cancel(&mut self.fallback);
    }
}

async fn finished<T>(slot: &mut Read<T>) -> Option<Result<T, String>> {
    if !slot.as_ref()?.is_finished() {
        return None;
    }
    Some(
        slot.take()?
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r),
    )
}

impl ChatApp {
    pub(super) fn opening_chat(&self) -> bool {
        self.reads.initial.is_some() || self.reads.retry_at.is_some()
    }

    pub(super) fn load_initial_transcript(&mut self) {
        let (client, session, branch) = (self.client.clone(), self.session_id, self.branch_id);
        self.reads.retry_at = None;
        self.reads.initial = Some(tokio::spawn(async move {
            let (transcript, metadata) = tokio::try_join!(
                load_transcript_window(client.clone(), session, branch, None),
                load_metadata(&client, session),
            )?;
            let queue = client
                .session_queue(session)
                .await
                .map_err(|e| e.to_string())?;
            Ok((transcript, queue.inspection, metadata))
        }));
    }

    pub(super) async fn poll_initial_transcript(&mut self) -> Result<(), Box<dyn Error>> {
        if self.reads.retry_at.is_some_and(|at| Instant::now() >= at) {
            self.load_initial_transcript();
        }
        let Some(result) = finished(&mut self.reads.initial).await else {
            return Ok(());
        };
        let submitted = self.reads.submitted_draft.take();
        match result {
            Ok((transcript, queue, metadata)) => {
                self.install_transcript(transcript);
                self.apply_queue_inspection(queue);
                self.queue_refresh_requested = false;
                self.last_queue_refresh = Instant::now();
                self.apply_metadata(metadata);
                // Never reinterpret an early Enter as an answer or approval.
                if self.prompt_seq().is_none() && submitted.as_ref() == Some(&self.composer.input) {
                    self.send_input().await?;
                }
            }
            Err(error) => {
                self.reads.retry_at = Some(Instant::now() + FALLBACK_REFRESH_INTERVAL);
                self.show_error(format!(
                    "Could not load chat: {error}. Retrying. Draft kept."
                ));
            }
        }
        Ok(())
    }

    pub(super) fn invalidate_metadata(&mut self) {
        cancel(&mut self.reads.metadata);
        self.last_metadata_refresh = Instant::now() - METADATA_REFRESH_INTERVAL;
    }

    pub(super) fn refresh_metadata(&mut self) {
        if self.reads.metadata.is_none() && !self.opening_chat() {
            let (client, session) = (self.client.clone(), self.session_id);
            self.reads.metadata = Some(tokio::spawn(async move {
                load_metadata(&client, session).await
            }));
        }
    }

    fn apply_metadata(&mut self, metadata: Metadata) {
        self.update_session_list(metadata.sessions);
        let current_session = self
            .sessions
            .iter()
            .find(|session| session.session_id == self.session_id)
            .cloned();
        self.connections = metadata.connections;
        if let Some(session) = current_session {
            self.project_root = session.project_root.to_string();
            self.apply_selection(
                session.settings_revision_id,
                session.connection_id,
                session.model_id,
                session.tool_mode,
            );
        } else if self.connection_model.is_none() {
            self.apply_selection(
                self.settings_revision_id,
                self.connection_id.clone(),
                None,
                self.tool_mode,
            );
        }
        self.branches = metadata.branches;
        self.last_metadata_refresh = Instant::now();
    }

    pub(super) fn update_session_list(&mut self, mut listed_sessions: Vec<SessionRecord>) {
        let mut listed_ids: BTreeSet<_> = listed_sessions.iter().map(|s| s.session_id).collect();
        // The server omits sessions with no journal events. Keep those we
        // can still navigate to locally if they are active or have saved input.
        listed_sessions.extend(self.sessions.drain(..).filter(|record| {
            (record.session_id == self.session_id
                || self.session_drafts.contains_key(&record.session_id))
                && listed_ids.insert(record.session_id)
        }));
        listed_sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        self.sessions = listed_sessions;
    }

    pub(super) fn apply_selection(
        &mut self,
        revision: u64,
        connection: ConnectionId,
        model: Option<String>,
        mode: SessionToolMode,
    ) {
        if revision < self.settings_revision_id {
            return;
        }
        let model = model.or_else(|| {
            self.connections
                .iter()
                .find(|entry| entry.id == connection)
                .map(|entry| entry.default_model.clone())
        });
        // The update response, its journal event and a refreshed session can
        // arrive separately. A new revision may change only the endpoint.
        if self.settings_revision_id != revision
            || self.connection_id != connection
            || self.connection_model != model
            || self.tool_mode != mode
        {
            if self.setup.reset_selection() {
                self.show_notice("Chat settings changed. Check the model and press Enter to send.");
            }
            self.settings_revision_id = revision;
            self.connection_id = connection;
            self.connection_model = model;
            self.tool_mode = mode;
        }
    }

    pub(super) fn apply_session_metadata(&mut self, session: SessionRecord) {
        self.invalidate_metadata();
        self.apply_selection(
            session.settings_revision_id,
            session.connection_id.clone(),
            session.model_id.clone(),
            session.tool_mode,
        );
        self.project_root = session.project_root.to_string();

        match self
            .sessions
            .iter_mut()
            .find(|candidate| candidate.session_id == session.session_id)
        {
            Some(existing) => *existing = session,
            None => self.sessions.push(session),
        }
        self.sessions = sorted_sessions(&self.sessions)
            .into_iter()
            .cloned()
            .collect();
    }

    pub(super) fn start_idle_refresh(&mut self) {
        if self.opening_chat() || self.pending_session_load.is_some() || self.has_pending_request()
        {
            return;
        }
        if self.last_metadata_refresh.elapsed() >= METADATA_REFRESH_INTERVAL {
            self.refresh_metadata();
        }
        if self.reads.fallback.is_none()
            && self.event_stream.is_none()
            && self.last_refresh.elapsed() >= FALLBACK_REFRESH_INTERVAL
        {
            let (client, session, cursor) =
                (self.client.clone(), self.session_id, self.last_event_id);
            // Consume committed events from the same cursor as SSE, never a
            // transcript page head that can jump over chunks or turn boundaries.
            self.reads.fallback = Some(tokio::spawn(async move {
                client
                    .session_events(session, cursor)
                    .await
                    .map(|page| page.events)
                    .map_err(|e| e.to_string())
            }));
        }
    }

    pub(super) fn load_older_history(&mut self, browse: bool) {
        if !browse && self.reads.earlier_rows_hidden {
            self.reveal_earlier_rows();
            return;
        }
        let Some(through) = self.reads.older else {
            self.show_notice("Beginning of chat.");
            return;
        };
        if self.reads.backfill.is_some() {
            return;
        }
        let (client, session, branch) = (self.client.clone(), self.session_id, self.branch_id);
        let draft = browse.then(|| self.composer.clone());
        self.reads.backfill = Some(tokio::spawn(async move {
            let page = load_transcript_window(client, session, branch, Some(through)).await?;
            Ok((page, draft))
        }));
    }

    fn reveal_earlier_rows(&mut self) {
        self.reads.earlier_rows_hidden = false;
        self.pending_history_entries.clear();
        self.request_scrollback_reset(true);
    }

    pub(super) async fn poll_older_history(&mut self) {
        if let Some(result) = finished(&mut self.reads.backfill).await {
            match result {
                Ok((page, draft)) => {
                    self.prepend_history(page);
                    // Up recalls input without clearing the terminal. Only an
                    // explicit /history older asks to repaint scrollback.
                    let Some(draft) = draft else {
                        self.reveal_earlier_rows();
                        return;
                    };
                    self.reads.earlier_rows_hidden = true;
                    if draft.input == self.composer.input
                        && draft.cursor == self.composer.cursor
                        && draft.history_browse_index == self.composer.history_browse_index
                        && self.prompt_seq().is_none()
                    {
                        self.browse_input_history(-1);
                    }
                }
                Err(error) => self.show_error(format!("Could not load earlier history: {error}")),
            }
        }
    }

    pub(super) async fn poll_refreshes(&mut self) {
        self.poll_older_history().await;
        if let Some(result) = finished(&mut self.reads.fallback).await {
            self.last_refresh = Instant::now();
            match result {
                Ok(events) => {
                    for event in events {
                        self.apply_stream_event(event);
                    }
                }
                Err(error) if self.event_stream.is_none() => {
                    self.show_error(format!("refresh failed: {error}"))
                }
                Err(_) => {}
            }
        }
        if let Some(result) = finished(&mut self.reads.metadata).await {
            self.last_metadata_refresh = Instant::now();
            match result {
                Ok(metadata) => self.apply_metadata(metadata),
                Err(error) => self.show_error(format!("refresh failed: {error}")),
            }
        }
        if let Some(result) = finished(&mut self.reads.queue).await {
            // A newer stream event or decision supersedes the in-flight snapshot.
            if !self.queue_refresh_requested {
                self.last_queue_refresh = Instant::now();
                match result {
                    Ok(inspection) => self.apply_queue_inspection(inspection),
                    Err(error) => {
                        self.request_queue_refresh();
                        self.show_error(format!("queue refresh failed: {error}"));
                    }
                }
            }
        }
        if self.reads.queue.is_none()
            && self.queue_refresh_requested
            && self.last_queue_refresh.elapsed() >= QUEUE_REFRESH_INTERVAL
        {
            let (client, session) = (self.client.clone(), self.session_id);
            self.queue_refresh_requested = false;
            self.reads.queue = Some(tokio::spawn(async move {
                client
                    .session_queue(session)
                    .await
                    .map(|page| page.inspection)
                    .map_err(|e| e.to_string())
            }));
        }
    }

    pub(super) fn request_queue_refresh(&mut self) {
        self.queue_refresh_requested = true;
    }

    pub(super) fn request_queue_refresh_now(&mut self) {
        cancel(&mut self.reads.queue);
        self.queue_refresh_requested = true;
        self.last_queue_refresh = Instant::now() - QUEUE_REFRESH_INTERVAL;
    }

    // Resolution events identify a call, not its request sequence. A later
    // request may already reuse that call ID in a newer queue snapshot.
    pub(super) fn prompt_resolved(&mut self, call: &ToolCallId, seq: Option<i64>) {
        if self
            .pending_approvals
            .iter()
            .map(|p| (&p.call_id, p.request_seq))
            .chain(
                self.pending_inputs
                    .iter()
                    .map(|p| (&p.call_id, p.request_seq)),
            )
            .any(|(id, requested)| id == call && seq.is_none_or(|n| n > requested))
        {
            self.reads.prompt_stale = true;
            self.bottom_shell.prompt_selection = None;
        }
        self.request_queue_refresh_now();
    }

    pub(super) fn waiting_for_prompt_refresh(&mut self) -> bool {
        if self.reads.prompt_stale {
            self.show_notice("Request resolved. Refreshing the queue…");
        }
        self.reads.prompt_stale
    }

    pub(super) fn apply_queue_inspection(&mut self, inspection: SessionQueueInspection) {
        self.reads.prompt_stale = false;
        let previous_prompt = self.prompt_seq();
        let question = self.pending_inputs.first().map(|p| p.request_seq);
        self.pending_approvals = inspection
            .pending_approvals
            .iter()
            .filter(|item| item.branch_id == self.branch_id)
            .cloned()
            .collect();
        self.pending_inputs = inspection
            .pending_inputs
            .iter()
            .filter(|item| item.branch_id == self.branch_id)
            .cloned()
            .collect();
        self.queue_inspection = Some(inspection);
        let prompt = self.prompt_seq();
        if previous_prompt != prompt {
            // An Enter already in flight must never choose an unseen answer or approval.
            self.bottom_shell.prompt_selection = None;
        }
        if question != self.pending_inputs.first().map(|p| p.request_seq) {
            self.change_question_draft(!self.pending_inputs.is_empty());
        }
    }

    pub(super) fn merge_connection_model_inventories(
        &mut self,
        inventories: Vec<ConnectionModelInventory>,
    ) {
        for inventory in inventories {
            if let Some(existing) = self
                .connection_models
                .iter_mut()
                .find(|existing| existing.connection_id == inventory.connection_id)
            {
                *existing = inventory;
            } else {
                self.connection_models.push(inventory);
            }
        }
    }

    pub(super) fn refresh_tool_views(&mut self) {
        self.pending_tools = pending_tool_calls(&self.messages);
        self.pending_tools
            .retain(|pending| !self.resolving_tools.contains(&pending.call_id));
    }

    pub(super) fn clear_live_turn_items(&mut self) {
        self.active_turn.cells.clear();
        self.active_turn.stream_controller = None;
        self.active_turn.streaming_tool_arguments.clear();
        self.active_turn.deferred_streaming_assistant_text.clear();
        self.adaptive_chunking.reset();
    }

    pub(super) fn start_streaming_tool_preview(
        &mut self,
        call_id: ToolCallId,
        tool_name: String,
        arguments: Option<&serde_json::Value>,
    ) {
        if let Some(arguments) = arguments {
            self.active_turn
                .streaming_tool_arguments
                .insert(call_id.clone(), arguments.to_string());
        }

        let detail = arguments.and_then(|arguments| summarize_tool_detail(&tool_name, arguments));
        self.upsert_pending_tool(call_id, tool_name, detail);
    }

    pub(super) fn append_streaming_tool_preview_arguments(
        &mut self,
        call_id: &ToolCallId,
        partial_json: &str,
    ) {
        let entry = self
            .active_turn
            .streaming_tool_arguments
            .entry(call_id.clone())
            .or_default();
        entry.push_str(partial_json);
    }

    pub(super) fn upsert_pending_tool(
        &mut self,
        call_id: ToolCallId,
        tool_name: String,
        detail: Option<String>,
    ) {
        if let Some(existing) = self
            .pending_tools
            .iter_mut()
            .find(|pending| pending.call_id == call_id)
        {
            existing.tool_name = tool_name;
            if detail.is_some() {
                existing.detail = detail;
            }
            return;
        }

        self.pending_tools.push(PendingToolView {
            call_id,
            tool_name,
            detail,
        });
    }

    pub(super) fn clear_pending_tool(&mut self, call_id: &ToolCallId) {
        self.pending_tools
            .retain(|pending| &pending.call_id != call_id);
        self.active_turn.streaming_tool_arguments.remove(call_id);
        self.resolving_tools.remove(call_id);
    }

    pub(super) fn pending_tool_detail(&self, call_id: &ToolCallId) -> Option<String> {
        self.pending_tools
            .iter()
            .find(|pending| &pending.call_id == call_id)
            .and_then(|pending| pending.detail.clone())
            .or_else(|| {
                self.active_turn
                    .streaming_tool_arguments
                    .get(call_id)
                    .and_then(|arguments| serde_json::from_str::<serde_json::Value>(arguments).ok())
                    .and_then(|arguments| {
                        self.pending_tools
                            .iter()
                            .find(|pending| &pending.call_id == call_id)
                            .and_then(|pending| {
                                summarize_tool_detail(&pending.tool_name, &arguments)
                            })
                    })
            })
    }
}
