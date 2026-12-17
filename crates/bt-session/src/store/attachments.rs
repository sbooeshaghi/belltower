//! Atomic live journal writes and capture of their attached image evidence.
use super::*;

/// Events in journal order for publication, plus the sequence of each input event.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct JournalCommit {
    pub events: Vec<(EventEnvelope, i64)>,
    pub seq_ids: Vec<i64>,
}

impl JournalCommit {
    pub(super) fn append(&mut self, tx: &Transaction<'_>, mut event: EventEnvelope) -> Result<()> {
        let (session, branch, turn) = (event.session_id, event.branch_id, event.turn_id);
        let mut capture = |image: &mut bt_core::ImageInput| -> Result<()> {
            let incoming = image.data.as_ref().map(|_| image.decode()).transpose()?;
            if let Some(stored) = SqliteSessionStore::image_bytes_in(tx, session, &image.hash)? {
                // An existing reference must belong to this session and match its media type.
                image.verify(&stored)?;
            } else {
                let bytes = incoming.ok_or_else(|| {
                    BelltowerError::NotFound(format!("Image {} in session {session}", image.hash))
                })?;
                let id = bt_core::EventId::new();
                let stream = image.stream_name();
                let chunk_index = SqliteSessionStore::append_raw_chunk_in_tx(
                    tx,
                    &RawChunkInsert {
                        session_id: session,
                        branch_id: branch,
                        turn_id: turn,
                        llm_call_ordinal: None,
                        event_id: Some(id.to_string()),
                        provider: "belltower".into(),
                        stream_name: stream.clone(),
                        content: bytes,
                    },
                )?;
                let mut raw = EventEnvelope::new(
                    session,
                    branch,
                    SpanKind::Chain,
                    EventPayload::RawChunkPersisted {
                        provider: "belltower".into(),
                        stream,
                        chunk_index,
                        llm_call_ordinal: None,
                    },
                );
                raw.event_id = id;
                raw.turn_id = turn;
                let seq = SqliteSessionStore::append_event_in_tx(tx, &raw)?;
                self.events.push((raw, seq));
            }
            image.data = None;
            Ok(())
        };
        match &mut event.payload {
            EventPayload::MessageAppended { message }
            | EventPayload::SessionQueuedMessageEnqueued { message, .. } => {
                message.images_mut().try_for_each(capture)?
            }
            EventPayload::ToolExecutionFinished { result, .. } => {
                result.images.iter_mut().try_for_each(&mut capture)?
            }
            _ => {}
        }
        super::tools::link_request(tx, &mut event)?;
        let seq = SqliteSessionStore::append_event_in_tx(tx, &event)?;
        self.events.push((event, seq));
        self.seq_ids.push(seq);
        Ok(())
    }
}

impl SqliteSessionStore {
    pub fn commit_live_events(
        &mut self,
        events: Vec<EventEnvelope>,
        owner: Option<(SessionId, BranchId, TurnId)>,
    ) -> Result<JournalCommit> {
        if let Some((session, branch, turn)) = owner {
            Self::validate_active_turn_events(session, branch, turn, &events)?;
        }
        self.commit_event_batch(events, owner)
    }

    pub(super) fn commit_event_batch(
        &mut self,
        events: Vec<EventEnvelope>,
        owner: Option<(SessionId, BranchId, TurnId)>,
    ) -> Result<JournalCommit> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if let Some((session, branch, turn)) = owner {
            Self::ensure_active_turn_owner_in_tx(&tx, session, branch, turn)?;
        }
        Self::finish_event_batch(tx, events)
    }

    /// Stop and a new tool or approval request compete for the same write lock,
    /// including when a second controller holds a different SQLite connection.
    pub fn try_commit_tool_request(
        &mut self,
        session: SessionId,
        branch: BranchId,
        turn: TurnId,
        events: Vec<EventEnvelope>,
    ) -> Result<Option<JournalCommit>> {
        Self::validate_active_turn_events(session, branch, turn, &events)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        Self::ensure_active_turn_owner_in_tx(&tx, session, branch, turn)?;
        if Self::cancel_requested_in_tx(&tx, session)? {
            return Ok(None);
        }
        Self::finish_event_batch(tx, events).map(Some)
    }

    fn finish_event_batch(
        tx: Transaction<'_>,
        events: Vec<EventEnvelope>,
    ) -> Result<JournalCommit> {
        let mut commit = JournalCommit::default();
        for event in events {
            commit.append(&tx, event)?;
        }
        tx.commit().map_err(storage_error)?;
        Ok(commit)
    }

    /// Append a checkpoint only if its predecessor is still visible as the
    /// branch's latest compaction. A lost comparison leaves the journal untouched.
    pub fn try_commit_context_compacted(
        &mut self,
        event: EventEnvelope,
    ) -> Result<Option<JournalCommit>> {
        let EventPayload::ContextCompacted {
            previous_compaction_id,
            ..
        } = &event.payload
        else {
            return Err(BelltowerError::InvalidState(
                "expected context compaction event".into(),
            ));
        };

        // The shared borrow lets the existing lineage reader use this same
        // connection under the write transaction.
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if let Some(turn) = event.turn_id {
            Self::ensure_active_turn_owner_in_tx(&tx, event.session_id, event.branch_id, turn)?;
        }

        let visible = self.latest_lineage_event_of_kind(
            event.session_id,
            event.branch_id,
            "context.compacted",
        )?;
        let visible_id = match visible.map(|event| event.payload) {
            Some(EventPayload::ContextCompacted { compaction_id, .. }) => Some(compaction_id),
            None => None,
            Some(_) => {
                return Err(BelltowerError::InvalidState(
                    "visible compaction event has an unexpected payload".into(),
                ));
            }
        };
        if visible_id != *previous_compaction_id {
            return Ok(None);
        }

        let mut commit = JournalCommit::default();
        commit.append(&tx, event)?;
        tx.commit().map_err(storage_error)?;
        Ok(Some(commit))
    }

    /// A retry with the same ID and content acknowledges the original chat event.
    pub fn commit_chat_post(
        &mut self,
        event: EventEnvelope,
        participants: Option<bt_core::ParticipantDirectory>,
    ) -> Result<JournalCommit> {
        let EventPayload::MessageAppended { message } = &event.payload else {
            return Err(BelltowerError::InvalidState("expected chat message".into()));
        };
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if Self::previous_post(
            &tx,
            event.session_id,
            event.branch_id,
            message,
            PostTarget::Chat,
        )?
        .is_some()
        {
            return Ok(JournalCommit::default());
        }
        let mut commit = JournalCommit::default();
        if let Some(names) = participants
            && let Some(record) =
                Self::record_participants_in_tx(&tx, event.session_id, event.branch_id, names)?
        {
            commit.events.push(record);
        }
        commit.append(&tx, event)?;
        tx.commit().map_err(storage_error)?;
        Ok(commit)
    }

    /// Read an existing receipt without depending on today's provider settings.
    /// A miss never authorizes work. Admission repeats the lookup under its writer lock.
    pub fn user_message_receipt(
        &self,
        session: SessionId,
        branch: BranchId,
        message: &Message,
    ) -> Result<Option<UserMessageReceipt>> {
        Self::user_message_receipt_in(&self.connection, session, branch, message)
    }

    pub(super) fn user_message_receipt_in(
        connection: &Connection,
        session: SessionId,
        branch: BranchId,
        message: &Message,
    ) -> Result<Option<UserMessageReceipt>> {
        let Some(previous) =
            Self::previous_post(connection, session, branch, message, PostTarget::Agent)?
        else {
            return Ok(None);
        };
        if matches!(previous.payload, EventPayload::MessageAppended { .. }) {
            return Ok(Some(UserMessageReceipt::Dispatched));
        }
        let (status, position): (String, usize) = connection
            .query_row(
                "SELECT q.status, (SELECT COUNT(*) FROM controller_queue p
                    WHERE p.session_id=q.session_id AND p.status='pending' AND p.source_seq<=q.source_seq)
                 FROM controller_queue q WHERE q.queue_event_id=?1",
                [previous.event_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage_error)?
            .ok_or_else(|| BelltowerError::Protocol("message ID belongs to an earlier workspace".into()))?;
        match status.as_str() {
            "pending" => Ok(Some(UserMessageReceipt::Queued { position })),
            "dispatched" => Ok(Some(UserMessageReceipt::Dispatched)),
            "dropped" => Ok(Some(UserMessageReceipt::Dropped)),
            _ => Err(BelltowerError::Storage("invalid queue status".into())),
        }
    }

    // Chat and agent posts share the event ID namespace. Compare the same
    // references JournalCommit stores, verifying any resubmitted bytes first.
    fn previous_post(
        connection: &Connection,
        session: SessionId,
        branch: BranchId,
        message: &Message,
        target: PostTarget,
    ) -> Result<Option<EventEnvelope>> {
        let previous: Option<String> = connection
            .query_row(
                "SELECT event_json FROM events WHERE event_id=?1",
                [message.message_id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)?;
        let Some(previous) = previous else {
            return Ok(None);
        };
        let previous: EventEnvelope = serde_json::from_str(&previous)?;
        let conflict = || BelltowerError::Protocol("message ID already used".into());
        if previous.session_id != session || previous.branch_id != branch {
            return Err(conflict());
        }
        let original = match (&previous.payload, previous.turn_id, target) {
            (EventPayload::MessageAppended { message }, None, PostTarget::Chat)
            | (EventPayload::MessageAppended { message }, Some(_), PostTarget::Agent)
            | (
                EventPayload::SessionQueuedMessageEnqueued { message, .. },
                None,
                PostTarget::Agent,
            ) => message,
            _ => return Err(conflict()),
        };
        let mut reference = message.clone();
        if matches!(target, PostTarget::Chat) {
            // /chat generates this timestamp on the server for every request.
            reference.created_at = original.created_at;
        }
        for image in reference.images_mut() {
            if image.data.is_some() {
                image.decode()?;
                image.data = None;
            }
        }
        if original != &reference {
            return Err(conflict());
        }
        Ok(Some(previous))
    }
}

#[derive(Clone, Copy)]
enum PostTarget {
    Chat,
    Agent,
}
