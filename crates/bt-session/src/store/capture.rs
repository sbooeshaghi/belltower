//! Observational recording. These writes do not acquire executable turn ownership.
use super::*;

impl SqliteSessionStore {
    /// A recorder acknowledges committed evidence, so opt into FULL WAL sync.
    /// Existing harness stores retain their configured NORMAL behavior.
    pub fn open_durable(path: impl AsRef<Path>) -> Result<Self> {
        let store = Self::open(path)?;
        store
            .connection
            .execute_batch("PRAGMA synchronous=FULL;")
            .map_err(storage_error)?;
        Ok(store)
    }

    /// Commit original source bytes and their provenance event together, provided
    /// no writer has advanced this session since the caller verified its prefix.
    pub fn append_observed_chunk<F>(
        &mut self,
        chunk: &RawChunkInsert,
        expected_head: i64,
        build_event: F,
    ) -> Result<i64>
    where
        F: FnOnce(i64) -> Result<EventEnvelope>,
    {
        if chunk.turn_id.is_some() || chunk.llm_call_ordinal.is_some() {
            return Err(BelltowerError::InvalidState(
                "observed chunks cannot claim an executable turn".into(),
            ));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let head: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq_id), 0) FROM events WHERE session_id = ?1",
                [chunk.session_id.to_string()],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if head != expected_head {
            return Err(BelltowerError::InvalidState(
                "capture head changed; reload before retrying".into(),
            ));
        }
        let chunk_id = Self::append_raw_chunk_in_tx(&tx, chunk)?;
        let event = build_event(chunk_id)?;
        if event.session_id != chunk.session_id
            || event.branch_id != chunk.branch_id
            || event.turn_id.is_some()
            || !matches!(&event.payload, EventPayload::RawChunkPersisted { chunk_index, provider, stream, llm_call_ordinal: None }
                if *chunk_index == chunk_id && provider == &chunk.provider && stream == &chunk.stream_name)
        {
            return Err(BelltowerError::InvalidState(
                "capture event does not identify its original bytes".into(),
            ));
        }
        tx.execute(
            "UPDATE raw_chunks SET event_id = ?1 WHERE chunk_id = ?2",
            params![event.event_id.to_string(), chunk_id],
        )
        .map_err(storage_error)?;
        let seq = Self::append_event_in_tx(&tx, &event)?;
        tx.commit().map_err(storage_error)?;
        Ok(seq)
    }
}
