//! Capture attachments before publishing references. Hydrate only the request
//! about to leave the harness, always from this session's journal.
use super::{support::apply_turn_id, *};
use bt_core::{BelltowerError, ImageInput};

impl BelltowerRuntime {
    pub fn image_bytes(&self, session: SessionId, hash: &bt_core::PortableHash) -> Result<Vec<u8>> {
        self.store
            .lock()
            .map_err(|_| BelltowerError::InvalidState("store lock poisoned".into()))?
            .load_image_bytes(session, hash)?
            .ok_or_else(|| BelltowerError::NotFound(format!("Image {hash} in session {session}")))
    }

    pub fn capture_images<'a>(
        &self,
        session: SessionId,
        branch: BranchId,
        turn: Option<TurnId>,
        images: impl Iterator<Item = &'a mut ImageInput>,
    ) -> Result<()> {
        for image in images {
            if image.data.is_none() {
                image.verify(&self.image_bytes(session, &image.hash)?)?;
                continue;
            }
            let bytes = image.decode()?;
            self.ensure_session_started_for(session, branch)?;
            let mut store = self
                .store
                .lock()
                .map_err(|_| BelltowerError::InvalidState("store lock poisoned".into()))?;
            if store.load_image_bytes(session, &image.hash)?.is_none() {
                let stream = image.stream_name();
                let (_, event, seq) = store.append_raw_chunk_with_event(
                    session,
                    branch,
                    turn,
                    None,
                    "belltower",
                    &stream,
                    &bytes,
                    |chunk_index| {
                        let event = EventEnvelope::new(
                            session,
                            branch,
                            SpanKind::Chain,
                            EventPayload::RawChunkPersisted {
                                provider: "belltower".into(),
                                stream: stream.clone(),
                                chunk_index,
                                llm_call_ordinal: None,
                            },
                        );
                        Ok(apply_turn_id(event, turn))
                    },
                )?;
                self.publish_committed_event(&store, event, seq);
            }
            image.data = None;
        }
        Ok(())
    }
}
