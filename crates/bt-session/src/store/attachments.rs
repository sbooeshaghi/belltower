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
        let previous: Option<String> = tx
            .query_row(
                "SELECT event_json FROM events WHERE event_id=?1",
                [event.event_id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)?;
        if let Some(previous) = previous {
            let previous: EventEnvelope = serde_json::from_str(&previous)?;
            let mut reference = message.clone();
            for image in reference.images_mut() {
                if image.data.is_some() {
                    image.decode()?;
                    image.data = None;
                }
            }
            if previous.session_id == event.session_id
                && previous.branch_id == event.branch_id
                && previous.turn_id.is_none()
                && matches!(previous.payload, EventPayload::MessageAppended { message: old }
                    if old.message_id == reference.message_id && old.role == reference.role && old.participant == reference.participant && old.parts == reference.parts)
            {
                return Ok(JournalCommit::default());
            }
            return Err(BelltowerError::Protocol(
                "chat message ID already used".into(),
            ));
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
}
