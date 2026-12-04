//! Record participants and messages in a shared chat.
use super::*;

impl BelltowerRuntime {
    pub(super) fn record_participants(&self, session: SessionId, branch: BranchId) -> Result<()> {
        let Some(names) = self.participant_directory(session)? else {
            return Ok(());
        };
        self.ensure_session_started_for(session, branch)?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        if let Some((event, seq)) = store.record_participants(session, branch, names)? {
            self.publish_committed_event(&store, event, seq);
        }
        Ok(())
    }

    /// Record a collaborator's words in branch history without admitting a turn.
    pub fn post_chat(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        message_id: bt_core::MessageId,
        participant: bt_core::ParticipantName,
        text: String,
    ) -> Result<bt_core::EventId> {
        self.post_chat_with_images(
            session_id,
            branch_id,
            message_id,
            participant,
            text,
            Vec::new(),
        )
    }

    pub fn post_chat_with_images(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        message_id: bt_core::MessageId,
        participant: bt_core::ParticipantName,
        text: String,
        images: Vec<bt_core::ImageInput>,
    ) -> Result<bt_core::EventId> {
        if text.trim().is_empty() && images.is_empty() {
            return Err(bt_core::BelltowerError::Protocol(
                "chat message is empty".into(),
            ));
        }
        let participants = self.participant_directory(session_id)?;
        let mut message = if text.is_empty() {
            Message::new(Role::User, Vec::new())
        } else {
            Message::text(Role::User, text)
        };
        message.parts.extend(
            images
                .into_iter()
                .map(|image| bt_core::MessagePart::Image { image }),
        );
        message.message_id = message_id;
        message.participant = Some(participant);
        // The client keeps this UUID across retries. Serialize lookup and append
        // under the same journal lock, publishing only the first commit.
        let event_id = bt_core::EventId(message_id.0);
        self.ensure_session_started_for(session_id, branch_id)?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        let mut event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Session,
            EventPayload::MessageAppended { message },
        );
        event.event_id = event_id;
        let commit = store.commit_chat_post(event, participants)?;
        self.publish_commit(&store, commit);
        Ok(event_id)
    }
}
