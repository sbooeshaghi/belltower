//! Derived rows can be collected on a read snapshot and saved after it closes.
use super::{Result, SessionId, TurnId, storage_error};
use rusqlite::{Connection, params};

#[derive(Default)]
pub struct UsageCacheUpdates {
    pub(super) receipts: Vec<ReceiptRow>,
    pub(super) sessions: Vec<SessionRow>,
}

pub(super) struct ReceiptRow {
    pub session: SessionId,
    pub turn: TurnId,
    pub ordinal: u32,
    pub through_chunk: i64,
    pub attempts: String,
}

pub(super) struct SessionRow {
    pub session: SessionId,
    pub through_event: i64,
    pub through_chunk: i64,
    pub usage: String,
}

impl UsageCacheUpdates {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.receipts.is_empty()
    }

    pub(super) fn apply(&self, db: &Connection) -> Result<()> {
        if self.is_empty() || db.is_readonly("main").map_err(storage_error)? {
            return Ok(());
        }
        for r in &self.receipts {
            db.execute(
                "INSERT INTO model_receipt_cache(session_id,turn_id,ordinal,through_chunk,attempts)
                 VALUES (?1,?2,?3,?4,?5) ON CONFLICT(session_id,turn_id,ordinal) DO UPDATE SET
                 through_chunk=excluded.through_chunk, attempts=excluded.attempts
                 WHERE excluded.through_chunk > model_receipt_cache.through_chunk",
                params![
                    r.session.to_string(),
                    r.turn.to_string(),
                    r.ordinal,
                    r.through_chunk,
                    r.attempts
                ],
            )
            .map_err(storage_error)?;
        }
        for r in &self.sessions {
            db.execute(
                "INSERT INTO session_usage_cache(session_id,through_event,through_chunk,usage)
                 VALUES (?1,?2,?3,?4) ON CONFLICT(session_id) DO UPDATE SET
                 through_event=excluded.through_event, through_chunk=excluded.through_chunk, usage=excluded.usage
                 WHERE excluded.through_event >= session_usage_cache.through_event
                   AND excluded.through_chunk >= session_usage_cache.through_chunk
                   AND (excluded.through_event > session_usage_cache.through_event
                     OR excluded.through_chunk > session_usage_cache.through_chunk)",
                params![r.session.to_string(), r.through_event, r.through_chunk, r.usage],
            ).map_err(storage_error)?;
        }
        Ok(())
    }
}
