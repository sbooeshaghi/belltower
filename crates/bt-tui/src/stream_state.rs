use super::*;
use crate::streaming::commit_tick::{CommitTickScope, run_commit_tick};
use bt_core::is_context_maintenance;
use std::path::Path;

fn render_history_entries(entries: &[HistoryEntry], width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for entry in entries {
        if !lines.is_empty() {
            match entry.separator {
                ScrollbackSeparator::Paragraph => lines.push(Line::from("")),
                ScrollbackSeparator::Line => {}
                ScrollbackSeparator::None => {}
            }
        }
        lines.extend(entry.cell.display_lines(width));
    }
    lines
}

fn is_ask_tool(tool_name: &str) -> bool {
    tool_name == "ask"
}

impl ChatApp {
    pub(super) fn run_stream_commit_tick(&mut self) {
        if !self.active_turn.cells.is_empty() {
            return;
        }
        let now = Instant::now();
        let outcome = run_commit_tick(
            &mut self.adaptive_chunking,
            self.active_turn.stream_controller.as_mut(),
            CommitTickScope::AnyMode,
            now,
        );
        for cell in outcome.cells {
            self.queue_history_cell(cell, TranscriptEntryKind::Assistant, None);
        }
        let _ = outcome;
    }

    pub(super) fn take_new_history_lines(&mut self) -> Option<Vec<Line<'static>>> {
        if self.pending_history_entries.is_empty() {
            return None;
        }
        let drained = self.pending_history_entries.drain(..).collect::<Vec<_>>();
        Some(render_history_entries(
            &drained,
            self.transcript_output_width.max(1),
        ))
    }

    fn flush_answer_stream(&mut self) -> bool {
        let Some(mut controller) = self.active_turn.stream_controller.take() else {
            return false;
        };
        let raw_text = controller.raw_text().to_owned();
        let emitted = controller.finalize(self.show_reasoning, self.transcript_density());
        self.adaptive_chunking.reset();
        let mut flushed = if let Some(cell) = emitted {
            self.queue_history_cell(cell, TranscriptEntryKind::Assistant, None)
        } else {
            false
        };
        if !raw_text.is_empty() {
            flushed |= self.consolidate_assistant_stream_history(&raw_text);
        }
        flushed
    }

    fn start_stream_controller_if_needed(&mut self) {
        if self.active_turn.stream_controller.is_none() {
            self.active_turn.stream_controller = Some(StreamController::new(
                self.transcript_output_width.max(1),
                Path::new(&self.project_root),
            ));
        }
    }

    fn flush_ready_tool_cells(&mut self) -> bool {
        let mut flushed = false;
        while matches!(
            self.active_turn.cells.front(),
            Some(cell) if cell.is_ready_to_flush()
        ) {
            flushed |= self.flush_active_cell(TranscriptEntryKind::ToolCall);
        }
        flushed
    }

    fn has_deferred_assistant_output(&self) -> bool {
        !self
            .active_turn
            .deferred_streaming_assistant_text
            .is_empty()
            || self
                .active_turn
                .deferred_canonical_assistant_text
                .as_deref()
                .is_some_and(|text| !text.is_empty())
    }

    fn flush_complete_active_cells(&mut self) -> bool {
        let mut flushed = false;
        while matches!(self.active_turn.cells.front(), Some(cell) if cell.is_complete()) {
            flushed |= self.flush_active_cell(TranscriptEntryKind::ToolCall);
        }
        flushed
    }

    fn push_streaming_assistant_text_now(
        &mut self,
        text: &str,
        show_reasoning: bool,
        transcript_density: TranscriptDensity,
    ) -> bool {
        if text.is_empty() {
            return false;
        }
        if self.active_turn.stream_controller.is_none() {
            let _ = self.emit_final_work_separator_if_needed();
        }
        self.start_stream_controller_if_needed();
        if let Some(controller) = self.active_turn.stream_controller.as_mut() {
            let _ = controller.push(text, show_reasoning, transcript_density);
            return true;
        }
        false
    }

    fn flush_deferred_streaming_assistant_text(&mut self) -> bool {
        if !self.active_turn.cells.is_empty() {
            return false;
        }
        if self
            .active_turn
            .deferred_streaming_assistant_text
            .is_empty()
        {
            return false;
        }
        let deferred = std::mem::take(&mut self.active_turn.deferred_streaming_assistant_text);
        self.push_streaming_assistant_text_now(
            &deferred,
            self.show_reasoning,
            self.transcript_density(),
        )
    }

    fn drain_tool_frontier_and_resume_assistant_stream(&mut self) -> bool {
        let mut flushed = self.flush_ready_tool_cells();
        if self.has_deferred_assistant_output() {
            flushed |= self.flush_complete_active_cells();
        }
        let resumed = if self.active_turn.cells.is_empty() {
            self.flush_deferred_streaming_assistant_text()
        } else {
            false
        };
        flushed || resumed
    }

    fn flush_turn_tail_for_completion(&mut self) -> bool {
        let mut flushed = self.drain_tool_frontier_and_resume_assistant_stream();
        flushed |= self.flush_deferred_streaming_assistant_text();
        flushed |= self.flush_answer_stream();
        flushed |= self.flush_complete_active_cells();
        flushed |= self.flush_deferred_canonical_assistant_text();
        flushed |= self.flush_deferred_streaming_assistant_text();
        flushed |= self.flush_answer_stream();
        flushed
    }

    fn flush_provider_completion_tail(&mut self) -> bool {
        let mut flushed = self.drain_tool_frontier_and_resume_assistant_stream();
        flushed |= self.flush_deferred_streaming_assistant_text();
        flushed |= self.flush_answer_stream();
        if self.active_turn.cells.is_empty() {
            flushed |= self.flush_deferred_canonical_assistant_text();
            flushed |= self.flush_deferred_streaming_assistant_text();
            flushed |= self.flush_answer_stream();
        }
        flushed
    }

    fn start_tool_active_cell(
        &mut self,
        call_id: ToolCallId,
        tool_name: String,
        detail: Option<String>,
    ) {
        self.record_turn_work_activity();
        if is_exploration_tool_name(&tool_name) {
            let call_id_string = call_id.to_string();
            if let Some(ActiveCell::Exploration(cell)) = self
                .active_turn
                .cells
                .iter_mut()
                .find(|cell| matches!(cell, ActiveCell::Exploration(group) if group.contains_call_id(&call_id_string)))
            {
                cell.update_detail(&call_id_string, detail);
                self.active_turn.revision = self.active_turn.revision.wrapping_add(1);
                return;
            }
            self.flush_answer_stream();
            if let Some(ActiveCell::Exploration(cell)) = self.active_turn.cells.back_mut() {
                cell.append_or_update(tool_name, call_id_string, detail);
            } else {
                self.active_turn.cells.push_back(ActiveCell::Exploration(
                    ToolExplorationHistoryCell::new(tool_name, call_id_string, detail),
                ));
            }
            self.active_turn.revision = self.active_turn.revision.wrapping_add(1);
            return;
        }
        if let Some(ActiveCell::Tool(cell)) = self.active_turn.cells.iter_mut().find(
            |cell| matches!(cell, ActiveCell::Tool(tool) if tool.call_id == call_id.to_string()),
        ) {
            if cell.detail.is_none() {
                cell.detail = detail;
            }
            return;
        }
        self.flush_answer_stream();
        self.active_turn
            .cells
            .push_back(ActiveCell::Tool(ToolCallHistoryCell::new(
                "Calling",
                tool_name,
                call_id.to_string(),
                detail,
                None,
            )));
        self.active_turn.revision = self.active_turn.revision.wrapping_add(1);
    }

    fn complete_tool_active_cell(&mut self, result: ToolResultEnvelope) -> bool {
        let result_call_id = result.call_id.clone();
        if self
            .active_turn
            .committed_tool_result_call_ids
            .contains(&result_call_id)
        {
            return false;
        }
        self.record_turn_work_activity();
        let call_id = result.call_id.to_string();
        let mut updated = false;
        if let Some(ActiveCell::Tool(cell)) = self
            .active_turn
            .cells
            .iter_mut()
            .find(|cell| matches!(cell, ActiveCell::Tool(tool) if tool.call_id == call_id))
        {
            cell.verb = "Called";
            cell.result = Some(result.clone());
            updated = true;
        }
        if !updated
            && is_exploration_tool_name(&result.tool_name)
            && let Some(ActiveCell::Exploration(cell)) =
                self.active_turn.cells.iter_mut().find(|cell| {
                    matches!(cell, ActiveCell::Exploration(group) if group.contains_call_id(&call_id))
                })
        {
            updated = cell.complete(result.clone());
        }

        if !updated {
            self.active_turn
                .cells
                .push_back(ActiveCell::Tool(ToolCallHistoryCell::new(
                    "Called",
                    result.tool_name.clone(),
                    call_id,
                    None,
                    Some(result),
                )));
            updated = true;
        }

        self.active_turn
            .committed_tool_result_call_ids
            .insert(result_call_id);
        self.active_turn.revision = self.active_turn.revision.wrapping_add(1);
        let flushed = self.drain_tool_frontier_and_resume_assistant_stream();
        let deferred = self.flush_deferred_canonical_assistant_text();
        updated || flushed || deferred
    }

    fn handle_ask_signal(
        &mut self,
        call_id: &ToolCallId,
        arguments: Option<&serde_json::Value>,
    ) -> bool {
        self.request_queue_refresh_now();
        let _prompt = arguments
            .and_then(|arguments| arguments.get("question"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Agent is waiting for input.");
        self.set_task_status(
            "Waiting on input",
            Some(format!("ask {}", short_id_string(&call_id.to_string()))),
        );
        true
    }

    fn reconcile_canonical_tool_call(&mut self, call: &bt_core::ToolCall) -> bool {
        if is_ask_tool(&call.tool_name) {
            let _ = self.handle_ask_signal(
                &ToolCallId::new(call.call_id.clone()),
                Some(&call.arguments),
            );
            // Keep the bottom-surface question active, but let the canonical assistant
            // message print into durable history so the prompt survives reconnects.
            return false;
        }
        let call_id = ToolCallId::new(call.call_id.clone());
        if self.printed_tool_call_ids.contains(&call_id.to_string()) {
            return true;
        }
        if self
            .active_turn
            .committed_tool_result_call_ids
            .contains(&call_id)
        {
            return true;
        }
        self.start_streaming_tool_preview(
            call_id.clone(),
            call.tool_name.clone(),
            Some(&call.arguments),
        );
        self.start_tool_active_cell(
            call_id,
            call.tool_name.clone(),
            summarize_tool_detail(&call.tool_name, &call.arguments),
        );
        true
    }

    fn reconcile_canonical_tool_result(&mut self, result: &ToolResultEnvelope) -> bool {
        if is_ask_tool(&result.tool_name) {
            self.request_queue_refresh_now();
            self.clear_pending_tool(&result.call_id);
            return false;
        }
        if self
            .printed_tool_call_ids
            .contains(&result.call_id.to_string())
        {
            return true;
        }
        if self
            .active_turn
            .committed_tool_result_call_ids
            .contains(&result.call_id)
        {
            return true;
        }
        self.clear_pending_tool(&result.call_id);
        self.active_turn
            .streaming_tool_arguments
            .remove(&result.call_id);
        self.complete_tool_active_cell(result.clone())
    }

    fn active_or_committed_tool_call(&self, call_id: &ToolCallId) -> bool {
        self.active_turn
            .committed_tool_result_call_ids
            .contains(call_id)
            || self.printed_tool_call_ids.contains(&call_id.to_string())
            || self
                .active_turn
                .cells
                .iter()
                .any(|cell| cell.contains_call_id(call_id))
    }

    fn reconcile_loaded_tool_messages_with_live_cells(&mut self) {
        let loaded_tool_messages = self
            .messages
            .iter()
            .filter_map(|message| {
                if message.tool_call().is_none() && message.tool_result().is_none() {
                    return None;
                }
                Some((
                    crate::transcript_view::message_print_key(message),
                    message.clone(),
                ))
            })
            .collect::<Vec<_>>();

        for (message_key, message) in loaded_tool_messages {
            let mut handled_by_live_cell = false;
            if let Some(call) = message.tool_call() {
                let call_id = ToolCallId::new(call.call_id.clone());
                if self.active_or_committed_tool_call(&call_id) {
                    handled_by_live_cell |= self.reconcile_canonical_tool_call(call);
                }
            }
            if let Some(result) = message.tool_result()
                && self.active_or_committed_tool_call(&result.call_id)
            {
                handled_by_live_cell |= self.reconcile_canonical_tool_result(result);
            }
            if handled_by_live_cell {
                self.printed_message_ids.insert(message_key);
            }
        }
    }

    fn queue_or_replace_deferred_canonical_assistant_text(&mut self, text: String) {
        match self.active_turn.deferred_canonical_assistant_text.as_mut() {
            Some(existing) if existing.len() >= text.len() => {}
            Some(existing) => *existing = text,
            None => self.active_turn.deferred_canonical_assistant_text = Some(text),
        }
    }

    fn queue_canonical_assistant_suffix(&mut self, suffix: &str, continuation: bool) -> bool {
        if suffix.is_empty() {
            return false;
        }
        self.active_turn.completion_text.push_str(suffix);
        self.queue_assistant_markdown_history_text(
            suffix.to_owned(),
            Some(if continuation {
                ScrollbackSeparator::None
            } else {
                transcript_separator_between(
                    self.last_history_kind(),
                    TranscriptEntryKind::Assistant,
                )
            }),
        )
    }

    fn flush_deferred_canonical_assistant_text(&mut self) -> bool {
        let Some(text) = self.active_turn.deferred_canonical_assistant_text.take() else {
            return false;
        };
        self.reconcile_canonical_assistant_text(&text)
    }

    fn canonical_assistant_visible_text(message: &Message) -> String {
        message
            .parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text } => Some(text.as_str()),
                MessagePart::Refusal {
                    text: Some(text), ..
                } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    fn flush_complete_tool_cells_before_loaded_assistant(&mut self) {
        if self.messages.iter().any(|message| {
            message.role == Role::Assistant
                && message.tool_call().is_none()
                && message.tool_result().is_none()
                && !Self::canonical_assistant_visible_text(message).is_empty()
        }) && self.flush_complete_active_cells()
        {
            self.emit_final_work_separator_if_needed();
        }
    }

    fn reconcile_canonical_assistant_text(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return true;
        }
        if !self.active_turn.cells.is_empty() {
            self.queue_or_replace_deferred_canonical_assistant_text(text.to_owned());
            self.drain_tool_frontier_and_resume_assistant_stream();
            if self.active_turn.cells.is_empty() {
                self.emit_final_work_separator_if_needed();
                self.flush_deferred_canonical_assistant_text();
            }
            return true;
        }

        let prefix = self.active_turn.completion_text.as_str();
        if !prefix.is_empty() {
            let trimmed_prefix = prefix.trim_end_matches('\n');
            if text == prefix || text == trimmed_prefix {
                return true;
            }
            if let Some(suffix) = text.strip_prefix(prefix) {
                return self.queue_canonical_assistant_suffix(suffix, true);
            }
            if let Some(suffix) = text.strip_prefix(trimmed_prefix) {
                return self.queue_canonical_assistant_suffix(suffix, true);
            }
            return self.queue_canonical_assistant_suffix(text, false);
        }

        self.queue_canonical_assistant_suffix(text, false)
    }

    fn reconcile_canonical_assistant_message_new(&mut self, message: &Message) -> bool {
        let text = Self::canonical_assistant_visible_text(message);
        if text.is_empty() {
            return false;
        }
        self.reconcile_canonical_assistant_text(&text)
    }

    pub(super) fn rebuild_committed_history_from_transcript(&mut self) {
        self.committed_history_entries.clear();
        self.pending_history_entries.clear();
        if self.reads.older.is_some() {
            self.show_notice("Earlier messages available · /history older");
        }
        self.printed_message_ids.clear();
        self.printed_tool_call_ids.clear();
        self.printed_operator_command_keys.clear();
        self.reconcile_loaded_tool_messages_with_live_cells();
        self.flush_complete_tool_cells_before_loaded_assistant();
        self.queue_unprinted_scrollback_entries();
    }

    pub(super) fn restore_partial(&mut self, partial: bt_protocol::ChatPartialReply) {
        self.mark_live_turn_start();
        self.active_turn.live = true;
        self.active_turn.turn_id = partial.event.turn_id;
        self.active_turn.truncated_partial = partial.truncated;
        let mut visible = String::new();
        if self.show_reasoning {
            for (summary, text) in [(false, partial.reasoning), (true, partial.summary)] {
                if !text.is_empty() {
                    visible.push_str(&format!(
                        "{} {text}\n",
                        message_render::thinking_label(summary)
                    ));
                }
            }
        }
        visible.push_str(&partial.text);
        self.active_turn.completion_text = partial.text;
        self.push_streaming_assistant_text_now(
            &visible,
            self.show_reasoning,
            self.transcript_density(),
        );
        if partial.truncated {
            self.show_notice("Showing the start of a long reply until it finishes.");
        }
    }

    pub(super) fn prepend_history(&mut self, page: LoadedTranscript) {
        // Render just the new rows. Retain the live tail, printed IDs and
        // stream cursor even if SSE delivered more work during this read.
        let tail = std::mem::take(&mut self.committed_history_entries);
        let entries = merged_rendered_transcript_entries(
            &page.messages,
            &page.message_seq_ids,
            &page.operator_commands,
            self.show_reasoning,
            self.transcript_density(),
            self.transcript_output_width.max(1),
            true,
        );
        let pending = self.pending_history_entries.len();
        self.queue_transcript_entries(entries);
        self.committed_history_entries.extend(tail);
        self.pending_history_entries.truncate(pending);
        if let Some(start) = &mut self.active_turn.message_start {
            *start += page.messages.len();
        }
        if let Some(start) = &mut self.active_turn.command_start {
            *start += page.operator_commands.len();
        }
        self.messages.splice(..0, page.messages);
        self.message_seq_ids.splice(..0, page.message_seq_ids);
        self.operator_commands.splice(..0, page.operator_commands);
        self.reads.older = page.older;
        self.refresh_tool_views();
    }

    pub(super) fn ensure_event_stream(&mut self) {
        // A finished reader may still have committed events waiting in the channel.
        if self.event_stream.is_some() || self.stream_retry_at.is_some_and(|at| Instant::now() < at)
        {
            return;
        }

        let (sender, events) = mpsc::channel(EVENT_STREAM_CAPACITY);
        let client = self.client.clone();
        let session_id = self.session_id;
        let last_event_id = self.last_event_id;
        let task = tokio::spawn(async move {
            let mut stream = client
                .stream_events(session_id, last_event_id)
                .await
                .map_err(|error| format!("failed to open event stream: {error}"))?;
            while let Some(item) = stream.next().await {
                let raw = item.map_err(|error| format!("event stream failed: {error}"))?;
                if raw.event == "error" {
                    let error = serde_json::from_value::<ErrorEnvelope>(raw.data)
                        .map_err(|error| format!("failed to parse stream error: {error}"))?;
                    return Err(format!("stream error: {} ({})", error.message, error.code));
                }
                let event = serde_json::from_value(raw.data)
                    .map_err(|error| format!("failed to parse streamed event: {error}"))?;
                if sender.send(event).await.is_err() {
                    break;
                }
            }
            Ok(())
        });
        self.event_stream = Some(ChatStream { task, events });
        self.stream_retry_at = None;
    }

    pub(super) fn stop_event_stream(&mut self) {
        if let Some(stream) = self.event_stream.take() {
            stream.task.abort();
        }
    }

    pub(super) fn schedule_stream_retry(&mut self) {
        let delay = next_stream_retry_delay(self.stream_retry_attempt);
        self.stream_retry_at = Some(Instant::now() + delay);
        self.stream_retry_attempt = self.stream_retry_attempt.saturating_add(1);
    }

    pub(super) fn apply_stream_event(&mut self, event: EventEnvelope) {
        let event_seq_id = event.seq_id;
        if let Some(event_seq_id) = event_seq_id
            && self
                .last_event_id
                .is_some_and(|last_event_id| event_seq_id <= last_event_id)
        {
            return;
        }
        self.last_event_id = event_seq_id.or(self.last_event_id);
        match event.payload {
            EventPayload::SessionSettingsUpdated {
                settings_revision_id,
                connection_id,
                model_id,
                tool_mode,
                ..
            } => {
                self.apply_selection(
                    settings_revision_id,
                    ConnectionId::new(connection_id),
                    model_id,
                    parse_tool_mode(&tool_mode).unwrap_or(SessionToolMode::Extended),
                );
                self.invalidate_metadata();
            }
            // Activation changes the server's resume point. Only an explicit
            // local selection can replace the displayed transcript and send target.
            EventPayload::BranchActivated { .. }
            | EventPayload::BranchCreated { .. }
            | EventPayload::BranchSummarized { .. } => {
                self.invalidate_metadata();
            }
            _ if event.branch_id != self.branch_id => {
                // The stream cursor and runtime occupancy are session-wide.
                // Leave this branch's turn, transcript and prompts untouched.
                if !matches!(event.payload, EventPayload::CompletionChunk { .. }) {
                    self.request_queue_refresh();
                }
                return;
            }
            EventPayload::TurnStarted { turn_id, .. } => {
                self.active_turn.turn_id = Some(turn_id);
            }
            EventPayload::MessageAppended { message } => {
                if message.role == Role::User
                    || message.tool_call().is_some()
                    || message.tool_result().is_some()
                {
                    self.mark_live_turn_start();
                    self.active_turn.live = true;
                }
                let message_key = crate::transcript_view::message_print_key(&message);
                if self
                    .messages
                    .iter()
                    .any(|existing| existing.message_id == message.message_id)
                {
                    self.refresh_tool_views();
                    self.on_messages_changed();
                    return;
                }
                let matched_optimistic_user =
                    self.active_turn.pending_user_message_id == Some(message.message_id);
                if matched_optimistic_user {
                    self.messages.push(message);
                    self.message_seq_ids.push(event_seq_id);
                    if let Some(message) = self.messages.last().cloned() {
                        self.queue_scrollback_message(&message, event_seq_id);
                    }
                    self.clear_optimistic_user_state();
                } else {
                    let mut handled_by_active_turn = false;
                    if let Some(call) = message.tool_call() {
                        handled_by_active_turn |= self.reconcile_canonical_tool_call(call);
                    }
                    if let Some(result) = message.tool_result() {
                        if is_ask_tool(&result.tool_name) {
                            self.prompt_resolved(&result.call_id, event_seq_id);
                        }
                        handled_by_active_turn |= self.reconcile_canonical_tool_result(result);
                    }
                    if message.role == Role::Assistant {
                        handled_by_active_turn |=
                            self.reconcile_canonical_assistant_message_new(&message);
                    }
                    self.messages.push(message);
                    self.message_seq_ids.push(event_seq_id);
                    if handled_by_active_turn {
                        self.printed_message_ids.insert(message_key);
                    } else if let Some(message) = self.messages.last().cloned() {
                        self.queue_scrollback_message(&message, event_seq_id);
                    }
                }
                self.refresh_tool_views();
                self.on_messages_changed();
            }
            EventPayload::CompletionRequested {
                llm_call_ordinal,
                provider,
                model,
                ..
            } => {
                if is_context_maintenance(llm_call_ordinal) {
                    self.set_task_status("Compacting context", None);
                } else {
                    self.mark_live_turn_start();
                    self.active_turn.live = true;
                    // Each provider call produces its own canonical assistant message.
                    // The preceding call's prose stays in history on the other side of its tools.
                    self.active_turn.completion_text.clear();
                    self.active_turn.truncated_partial = false;
                    self.start_stream_controller_if_needed();
                    self.set_task_status("Working", Some(format!("{provider} ({model})")));
                }
            }
            EventPayload::ContextCompacted { .. }
                if self
                    .task_status
                    .as_ref()
                    .is_some_and(|s| s.header == "Compacting context") =>
            {
                self.clear_task_status();
            }
            EventPayload::CompletionChunk {
                llm_call_ordinal,
                deltas,
                ..
            } if !llm_call_ordinal.is_some_and(is_context_maintenance) => {
                self.mark_live_turn_start();
                if let Some(at) = event
                    .attributes
                    .get(bt_core::PROVIDER_RETRY_ATTRIBUTE)
                    .and_then(|v| v.as_i64())
                {
                    let credit_wait = event
                        .attributes
                        .get(bt_core::PROVIDER_RETRY_REASON_ATTRIBUTE)
                        .and_then(|v| v.as_str())
                        == Some(bt_core::ProviderLimit::CreditWait.code());
                    self.set_task_status(
                        if credit_wait {
                            "Waiting for credits to settle"
                        } else {
                            "Provider busy"
                        },
                        None,
                    );
                    if let Some(status) = &mut self.task_status {
                        status.retry_at_ms = Some(at);
                    }
                } else if self
                    .task_status
                    .as_ref()
                    .is_some_and(|status| status.retry_at_ms.is_some())
                {
                    self.set_task_status("Working", None);
                }
                let mut live_output_changed = false;

                for delta in &deltas {
                    // A clipped prefix cannot be concatenated with later text.
                    // Wait for the full assistant message to fill that gap.
                    if self.active_turn.truncated_partial
                        && matches!(
                            delta,
                            CompletionDelta::AppendText { .. }
                                | CompletionDelta::AppendRefusal { .. }
                                | CompletionDelta::AppendReasoning { .. }
                        )
                    {
                        continue;
                    }
                    if let Some(delta_text) = visible_streaming_delta_text(
                        delta,
                        self.show_reasoning,
                        self.transcript_density(),
                    ) && !delta_text.is_empty()
                    {
                        live_output_changed |=
                            self.drain_tool_frontier_and_resume_assistant_stream();
                        if !self.active_turn.cells.is_empty() {
                            self.active_turn
                                .deferred_streaming_assistant_text
                                .push_str(&delta_text);
                            live_output_changed |=
                                self.drain_tool_frontier_and_resume_assistant_stream();
                        } else {
                            live_output_changed |= self.push_streaming_assistant_text_now(
                                &delta_text,
                                self.show_reasoning,
                                self.transcript_density(),
                            );
                        }
                    }

                    match delta {
                        CompletionDelta::Finished { .. } => {}
                        CompletionDelta::OpenToolCall {
                            call_id,
                            tool_name,
                            arguments,
                        } => {
                            if is_ask_tool(tool_name) {
                                live_output_changed |= self.handle_ask_signal(
                                    &ToolCallId::new(call_id.clone()),
                                    arguments.as_ref(),
                                );
                                continue;
                            }
                            self.start_streaming_tool_preview(
                                ToolCallId::new(call_id.clone()),
                                tool_name.clone(),
                                arguments.as_ref(),
                            );
                            self.start_tool_active_cell(
                                ToolCallId::new(call_id.clone()),
                                tool_name.clone(),
                                arguments.as_ref().and_then(|arguments| {
                                    summarize_tool_detail(tool_name, arguments)
                                }),
                            );
                            live_output_changed = true;
                        }
                        CompletionDelta::AppendToolCallArguments {
                            call_id,
                            partial_json,
                        } => {
                            self.append_streaming_tool_preview_arguments(
                                &ToolCallId::new(call_id.clone()),
                                partial_json,
                            );
                            let updated_detail =
                                self.pending_tool_detail(&ToolCallId::new(call_id.clone()));
                            if let Some(ActiveCell::Tool(cell)) = self
                                .active_turn
                                .cells
                                .iter_mut()
                                .find(|cell| matches!(cell, ActiveCell::Tool(tool) if tool.call_id == *call_id))
                            {
                                cell.detail = updated_detail;
                                self.active_turn.revision =
                                    self.active_turn.revision.wrapping_add(1);
                            } else if let Some(ActiveCell::Exploration(cell)) = self
                                .active_turn
                                .cells
                                .iter_mut()
                                .find(|cell| {
                                    matches!(
                                        cell,
                                        ActiveCell::Exploration(group)
                                            if group.contains_call_id(call_id)
                                    )
                                })
                            {
                                cell.update_detail(call_id, updated_detail);
                                self.active_turn.revision =
                                    self.active_turn.revision.wrapping_add(1);
                            }
                            live_output_changed = true;
                        }
                        CompletionDelta::AppendText { text }
                        | CompletionDelta::AppendRefusal {
                            text: Some(text), ..
                        } => {
                            self.active_turn.completion_text.push_str(text);
                        }
                        CompletionDelta::CloseToolCall { .. }
                        | CompletionDelta::AppendReasoning { .. }
                        | CompletionDelta::AppendRefusal { text: None, .. }
                        | CompletionDelta::SetStructuredOutput { .. } => {}
                    }
                }

                if live_output_changed && self.should_follow_messages() {
                    self.scroll_to_bottom();
                }
            }
            EventPayload::CompletionFinished {
                llm_call_ordinal,
                provider,
                model,
                ..
            } if !is_context_maintenance(llm_call_ordinal) => {
                let _ = self.flush_provider_completion_tail();
                if self.active_turn.cells.is_empty() {
                    let _ = self.emit_final_work_separator_if_needed();
                }
                self.status = format!(
                    "Ready. Completed {} ({}). {} messages loaded.",
                    provider,
                    model,
                    self.messages.len()
                );
            }
            EventPayload::SessionError {
                class,
                code,
                message,
                ..
            } => {
                self.active_turn.live = false;
                let _ = self.flush_turn_tail_for_completion();
                let _ = self.emit_final_work_separator_if_needed();
                self.clear_live_turn_boundary();
                self.clear_live_turn_items();
                self.clear_task_status();
                self.request_queue_refresh();
                self.status = format!("Error: {code}");
                self.show_error(format!("{class} error: {message}"));
            }
            EventPayload::TurnFinished { status, .. } => {
                self.active_turn.live = false;
                let _ = self.flush_turn_tail_for_completion();
                let _ = self.emit_final_work_separator_if_needed();
                self.clear_live_turn_boundary();
                self.clear_live_turn_items();
                self.clear_task_status();
                self.request_queue_refresh_now();
                if status == "failed" {
                    self.status = "Turn failed".to_owned();
                }
            }
            EventPayload::ToolCallRequested {
                call_id,
                tool_name,
                arguments,
            } => {
                self.mark_live_turn_start();
                self.active_turn.live = true;
                if is_ask_tool(&tool_name) {
                    self.handle_ask_signal(&call_id, Some(&arguments));
                    return;
                }
                self.start_streaming_tool_preview(
                    call_id.clone(),
                    tool_name.clone(),
                    Some(&arguments),
                );
                self.start_tool_active_cell(
                    call_id.clone(),
                    tool_name.clone(),
                    summarize_tool_detail(&tool_name, &arguments),
                );
            }
            EventPayload::ToolApprovalRequested {
                tool_name, call_id, ..
            } => {
                self.request_queue_refresh();
                self.upsert_pending_tool(
                    call_id.clone(),
                    tool_name.clone(),
                    self.pending_tool_detail(&call_id),
                );
                self.set_task_status(
                    "Waiting on approval",
                    Some(format!(
                        "{} {}",
                        tool_name,
                        short_id_string(&call_id.to_string())
                    )),
                );
            }
            EventPayload::ToolApprovalResolved {
                call_id,
                tool_name,
                decision,
                ..
            } => {
                self.prompt_resolved(&call_id, event_seq_id);
                self.clear_pending_tool(&call_id);
                let notice = match decision {
                    ApprovalDecision::Approved { .. } => {
                        self.set_task_status(
                            "Working",
                            Some(format!(
                                "{} {}",
                                tool_name,
                                short_id_string(&call_id.to_string())
                            )),
                        );
                        "Approved the latest pending tool call.".to_owned()
                    }
                    ApprovalDecision::Denied { .. } => {
                        self.clear_task_status();
                        "Denied the latest pending tool call.".to_owned()
                    }
                };
                self.show_notice(notice);
            }
            EventPayload::ToolExecutionFinished {
                call_id,
                tool_name,
                result,
            } => {
                if is_ask_tool(&tool_name) {
                    self.prompt_resolved(&call_id, event_seq_id);
                    self.clear_pending_tool(&call_id);
                    self.clear_task_status();
                    self.show_notice("Input recorded.".to_owned());
                    return;
                }
                self.request_queue_refresh();
                self.clear_pending_tool(&call_id);
                self.complete_tool_active_cell(result);
                self.set_task_status("Working", None);
            }
            EventPayload::SessionCancelled { reason } => {
                self.request_queue_refresh();
                self.clear_local_pending_turn_after_cancel();
                self.show_notice(format!("Session cancelled: {reason}"));
            }
            EventPayload::SessionCancelCleared { reason } => {
                self.request_queue_refresh();
                self.show_notice(format!("Cancel request cleared: {reason}"));
            }
            EventPayload::SessionSteered { message, .. } => {
                self.request_queue_refresh();
                self.show_notice(format!("Steered session: {message}"));
            }
            EventPayload::SessionQueuedMessageEnqueued { .. }
            | EventPayload::SessionQueuedMessageResolved { .. }
            | EventPayload::SessionSteersResolved { .. } => {
                self.request_queue_refresh();
            }
            EventPayload::OperatorCommandRecorded {
                command_type,
                raw_input,
                output,
                success,
            } => {
                self.operator_commands.push(RecordedOperatorCommand {
                    seq_id: event_seq_id,
                    occurred_at: event.occurred_at,
                    command_type,
                    raw_input,
                    output,
                    success,
                });
                if let Some(command) = self.operator_commands.last().cloned() {
                    self.queue_scrollback_operator_command(&command);
                }
                if self.should_follow_messages() {
                    self.scroll_to_bottom();
                }
            }
            _ => {}
        }
        self.last_refresh = Instant::now();
    }

    pub(super) fn clear_optimistic_user_state(&mut self) {
        self.active_turn.pending_user_message_id = None;
    }
}
