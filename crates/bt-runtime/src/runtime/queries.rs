// queries.rs keeps one bounded runtime concern out of `runtime.rs`; cross-crate ownership remains unchanged.
use super::support::*;
use super::*;

impl BelltowerRuntime {
    pub fn replay_events_after(
        &self,
        session_id: SessionId,
        after_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_events_after(session_id, after_seq_id, limit)
    }

    pub fn event_page(
        &self,
        session_id: SessionId,
        after_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<EventEnvelope>, Option<i64>)> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .event_page(session_id, after_seq_id, limit)
    }

    pub fn claim_chat_title(
        &self,
        session: SessionId,
        message: bt_core::MessageId,
        text: &str,
    ) -> Result<bool> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .claim_chat_title(session, message, text)
    }

    pub fn record_title_usage(
        &self,
        session: SessionId,
        usage: &bt_core::TitleUsage,
    ) -> Result<()> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .record_title_usage(session, usage)
    }

    /// Apply the same priority as a turn without creating a synthetic turn.
    pub fn title_cost(
        &self,
        connection: &bt_core::ConnectionDescriptor,
        model: &str,
        usage: &TokenUsage,
        reported: Option<f64>,
    ) -> bt_core::ModelCost {
        let decimal = |usd: f64| {
            (usd.is_finite() && usd >= 0.0)
                .then(|| bt_core::Decimal::from_str_exact(&usd.to_string()).ok())
                .flatten()
        };
        let configured = || {
            self.config
                .billing_rates
                .iter()
                .find(|rate| rate.connection == connection.id && rate.model == model)
                .and_then(|rate| rate.charge(usage))
        };
        if let Some(usd) = reported.and_then(decimal).or_else(configured) {
            return bt_core::ModelCost {
                usd,
                settled_calls: 1,
                ..Default::default()
            };
        }
        if let Some(estimated_usd) = completion_cost_breakdown(&connection.provider, model, usage)
            .ok()
            .flatten()
            .and_then(|estimate| decimal(estimate.total_usd))
        {
            return bt_core::ModelCost {
                estimated_usd,
                estimated_calls: 1,
                ..Default::default()
            };
        }
        bt_core::ModelCost::default()
    }

    pub fn finish_chat_title(&self, session: SessionId, title: &str) -> Result<()> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .finish_chat_title(session, title)
    }

    pub fn chat_window(
        &self,
        session_id: SessionId,
        branch: Option<BranchId>,
        through: Option<i64>,
    ) -> Result<bt_core::ChatWindowResponse> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .chat_window(session_id, branch, through)
    }

    pub fn chat_display_source(
        &self,
        session_id: SessionId,
        event_id: bt_core::EventId,
    ) -> Result<Option<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .chat_display_source(session_id, event_id)
    }

    pub fn chat_history(
        &self,
        session_id: SessionId,
        through: Option<i64>,
    ) -> Result<bt_session::TranscriptPage<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .chat_history(session_id, through)
    }

    pub fn session_usage(&self, session_id: SessionId) -> Result<bt_core::SessionUsageSummary> {
        self.usage_report(|reader| reader.session_usage_snapshot(session_id))
    }

    pub fn task_usage(&self, session_id: SessionId) -> Result<bt_core::TaskUsage> {
        self.usage_report(|reader| {
            let (mut task, updates) = reader.task_usage_snapshot(session_id)?;
            task.title_usage = reader.title_usage(task.root_session_id)?.map(Box::new);
            Ok((task, updates))
        })
    }

    fn usage_report<T>(
        &self,
        read: impl FnOnce(&SqliteSessionStore) -> Result<(T, bt_session::UsageCacheUpdates)>,
    ) -> Result<T> {
        let _report = self.usage_reports.lock().map_err(|_| {
            bt_core::BelltowerError::InvalidState("usage reporting lock poisoned".into())
        })?;
        let writer = || {
            self.store
                .lock()
                .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))
        };
        let store = writer()?;
        if let Some(reader) = store.independent_reader()? {
            drop(store);
            let (report, updates) = read(&reader)?;
            if !updates.is_empty() {
                writer()?.save_usage_cache(&updates)?;
            }
            Ok(report)
        } else {
            let (report, updates) = read(&store)?;
            store.save_usage_cache(&updates)?;
            Ok(report)
        }
    }

    pub fn pending_billing_receipts(&self) -> Result<Vec<bt_core::PendingReceipt>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .pending_billing_receipts()
    }

    pub fn all_events(&self, session_id: SessionId) -> Result<Vec<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_all_events(session_id)
    }

    pub fn events_of_kind(
        &self,
        session_id: SessionId,
        event_kind: &str,
        branch_id: Option<bt_core::BranchId>,
    ) -> Result<Vec<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_events_of_kind(session_id, event_kind, branch_id)
    }

    /// The session's current active-turn claim (branch, turn), if a turn owns
    /// the session right now. Indexed projection lookup — never a log replay.
    pub fn active_turn_claim(
        &self,
        session_id: SessionId,
    ) -> Result<Option<(bt_core::BranchId, TurnId)>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .active_turn_claim(session_id)
    }

    pub fn operator_command_events(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<Vec<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_operator_command_events(session_id, branch_id)
    }

    pub fn branch_messages_page(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        before_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<BranchTranscriptPage<SequencedMessageRecord>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let page = store.load_branch_messages_page(session_id, branch_id, before_seq_id, limit)?;
        let last_seq_id = store
            .load_session_inspection_metrics(session_id)?
            .last_seq_id;
        Ok(to_runtime_page(page, last_seq_id))
    }

    pub fn branch_operator_commands_page(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        before_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<BranchTranscriptPage<RecordedOperatorCommandRecord>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let page = store.load_branch_operator_commands_page(
            session_id,
            branch_id,
            before_seq_id,
            limit,
        )?;
        let last_seq_id = store
            .load_session_inspection_metrics(session_id)?
            .last_seq_id;
        Ok(to_runtime_page(page, last_seq_id))
    }

    pub fn branch_message_by_id(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        message_id: bt_core::MessageId,
    ) -> Result<Option<bt_core::Message>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .branch_message_by_id(session_id, branch_id, message_id)
    }

    pub fn branch_search_event(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        event_id: bt_core::EventId,
    ) -> Result<Option<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .branch_search_event(session_id, branch_id, event_id)
    }

    pub fn branch_trace_page(
        &self,
        session: SessionId,
        branch: bt_core::BranchId,
        before: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<EventEnvelope>, Option<i64>)> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .branch_trace_page(session, branch, before, limit)
    }
    pub fn trace_event(
        &self,
        session: SessionId,
        branch: bt_core::BranchId,
        id: bt_core::EventId,
    ) -> Result<Option<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .trace_event(session, branch, id)
    }
    pub fn search_agent_trace(
        &self,
        session: SessionId,
        branch: Option<bt_core::BranchId>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<bt_core::SessionSearchMatch>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        if let Some(reader) = store.independent_reader()? {
            drop(store);
            reader.search_agent_trace(session, branch, query, limit)
        } else {
            store.search_agent_trace(session, branch, query, limit)
        }
    }

    pub fn search_session_history(
        &self,
        session_id: SessionId,
        branch_id: Option<bt_core::BranchId>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<bt_core::SessionSearchMatch>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        if let Some(reader) = store.independent_reader()? {
            drop(store);
            reader.search_session_history(session_id, branch_id, query, limit)
        } else {
            store.search_session_history(session_id, branch_id, query, limit)
        }
    }

    pub fn search_chat_page(
        &self,
        session_id: SessionId,
        query: &str,
        before: Option<i64>,
    ) -> Result<(Vec<bt_core::SessionSearchMatch>, Option<i64>)> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .search_chat_page(session_id, query, before)
    }

    pub fn raw_chunks(&self, session_id: SessionId, limit: usize) -> Result<Vec<RawChunkRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_raw_chunks(session_id, limit)
    }

    pub fn freeze_task_evidence(&self, root: SessionId, directory: &std::path::Path) -> Result<()> {
        self.read_export(|reader| reader.freeze_task_evidence(root, directory))
    }

    pub fn export_event_snapshot(
        &self,
        session_id: SessionId,
    ) -> Result<(SessionRecord, Vec<EventEnvelope>)> {
        self.read_export(|reader| reader.export_event_snapshot(session_id))
    }

    pub fn export_transcript_snapshot(
        &self,
        session_id: SessionId,
    ) -> Result<(SessionRecord, Vec<Message>)> {
        self.read_export(|reader| reader.export_transcript_snapshot(session_id))
    }

    fn read_export<T>(&self, read: impl FnOnce(&SqliteSessionStore) -> Result<T>) -> Result<T> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        if let Some(reader) = store.independent_reader()? {
            drop(store);
            read(&reader)
        } else {
            read(&store)
        }
    }

    pub fn export_legacy_bundle(&self, session_id: SessionId) -> Result<LegacySessionExportBundle> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .export_legacy_bundle(session_id)
    }

    pub fn session_telemetry(
        &self,
        session_id: SessionId,
    ) -> Result<bt_session::SessionTelemetrySnapshot> {
        self.usage_report(|reader| reader.session_telemetry_snapshot(session_id))
    }

    pub fn turn_raw_chunks_page(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        llm_call_ordinal: Option<u32>,
        before_chunk_id: Option<i64>,
        limit: usize,
    ) -> Result<ChunkPage<RawChunkRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_turn_raw_chunks_page(
                session_id,
                branch_id,
                turn_id,
                llm_call_ordinal,
                before_chunk_id,
                limit,
            )
    }

    pub fn load_session(&self, session_id: SessionId) -> Result<Option<SessionRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_session(session_id)
    }

    pub fn list_chats(&self) -> Result<Vec<SessionRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .list_chats()
    }

    pub fn chat_activity(
        &self,
        participant: &bt_core::ParticipantName,
    ) -> Result<bt_session::ChatActivity> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .chat_activity(participant)
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionRecord>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let sessions = store.list_sessions()?;
        let mut visible = Vec::with_capacity(sessions.len());
        for session in sessions {
            if store.session_has_events(session.session_id)? {
                visible.push(session);
            }
        }
        Ok(visible)
    }

    pub(crate) fn preceding_turn_model(
        &self,
        session: SessionId,
        branch: BranchId,
        turn: TurnId,
    ) -> Result<Option<String>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .preceding_turn_model(session, branch, turn)
    }

    pub fn task_pending_approvals(&self, id: SessionId) -> Result<Vec<EventEnvelope>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .task_pending_approvals(id)
    }

    pub fn session_location(&self, session: SessionRecord) -> Result<bt_core::SessionLocation> {
        let active_branch_id = self
            .default_branch(session.session_id)?
            .map(|branch| branch.branch_id);
        let root = super::support::lineage_root_session(self, session)?;
        Ok(bt_core::SessionLocation {
            root_session_id: root.session_id,
            active_branch_id,
        })
    }

    pub fn load_branches(&self, session_id: SessionId) -> Result<Vec<BranchRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_branches(session_id)
    }

    pub fn load_branch(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<Option<BranchRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_branch(session_id, branch_id)
    }

    pub fn default_branch(&self, session_id: SessionId) -> Result<Option<BranchRecord>> {
        Ok(self
            .load_branches(session_id)?
            .into_iter()
            .find(|branch| branch.is_default))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_report_can_wait_while_the_workspace_accepts_a_message() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let runtime =
            BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), file.path()).unwrap();
        let (session, branch) = runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("openai"),
                None,
                SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap();
        let sid = session.session_id;
        let before = runtime.chat_window(sid, None, None).unwrap().cursor;
        runtime
            .usage_report(|reader| {
                let snapshot = reader.task_usage_snapshot(sid)?;
                assert!(
                    runtime.store.try_lock().is_ok(),
                    "usage replay holds the controller lock"
                );
                runtime.append_message(
                    &session,
                    &branch,
                    Role::User,
                    "Message during usage replay",
                )?;
                Ok(snapshot)
            })
            .unwrap();
        assert!(runtime.chat_window(sid, None, None).unwrap().cursor > before);
    }
}
