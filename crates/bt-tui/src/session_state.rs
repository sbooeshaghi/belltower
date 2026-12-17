use super::*;

impl ChatApp {
    pub(super) async fn load_initial_transcript(&mut self) -> Result<(), Box<dyn Error>> {
        let transcript =
            load_full_transcript(self.client.clone(), self.session_id, self.branch_id).await?;
        self.install_transcript(transcript);
        self.rebuild_committed_history_from_transcript();
        self.refresh_queue_cache(true).await?;
        if self.last_metadata_refresh.elapsed() >= METADATA_REFRESH_INTERVAL {
            self.refresh_metadata().await?;
        }
        Ok(())
    }

    pub(super) async fn refresh_metadata(&mut self) -> Result<(), Box<dyn Error>> {
        let listed_sessions = self.client.list_sessions().await?.sessions;
        self.update_session_list(listed_sessions);
        let current_session = self
            .sessions
            .iter()
            .find(|session| session.session_id == self.session_id)
            .cloned();
        if let Some(session) = current_session.as_ref() {
            self.connection_id = session.connection_id.clone();
            self.tool_mode = session.tool_mode;
            self.project_root = session.project_root.to_string();
        }
        self.connections = self.client.connections().await?.connections;
        self.connection_model = current_session
            .as_ref()
            .and_then(|session| session.model_id.clone())
            .or_else(|| {
                self.connections
                    .iter()
                    .find(|connection| connection.id == self.connection_id)
                    .map(|connection| connection.default_model.clone())
            });
        self.branches = self.client.branches(self.session_id).await?.branches;
        self.last_metadata_refresh = Instant::now();
        Ok(())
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

    pub(super) fn apply_session_metadata(&mut self, session: SessionRecord) {
        self.connection_id = session.connection_id.clone();
        self.tool_mode = session.tool_mode;
        self.project_root = session.project_root.to_string();
        self.connection_model = session.model_id.clone().or_else(|| {
            self.connections
                .iter()
                .find(|connection| connection.id == session.connection_id)
                .map(|connection| connection.default_model.clone())
        });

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

    pub(super) async fn refresh_queue_cache(&mut self, force: bool) -> Result<(), Box<dyn Error>> {
        if !force
            && (!self.queue_refresh_requested
                || self.last_queue_refresh.elapsed() < QUEUE_REFRESH_INTERVAL)
        {
            return Ok(());
        }

        let response = self.client.session_queue(self.session_id).await;
        self.last_queue_refresh = Instant::now();
        self.apply_queue_inspection(response?.inspection);
        self.queue_refresh_requested = false;
        Ok(())
    }

    pub(super) fn request_queue_refresh(&mut self) {
        self.queue_refresh_requested = true;
    }

    pub(super) fn request_queue_refresh_now(&mut self) {
        self.queue_refresh_requested = true;
        self.last_queue_refresh = Instant::now() - QUEUE_REFRESH_INTERVAL;
    }

    pub(super) fn apply_queue_inspection(&mut self, inspection: SessionQueueInspection) {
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
            // Enter intended for a previous prompt or a draft must not grant approval.
            let approval_over_draft =
                !self.pending_approvals.is_empty() && !self.composer.input.is_empty();
            self.bottom_shell.prompt_selection =
                (previous_prompt.is_none() && !approval_over_draft).then_some(0);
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
