//! Journal evidence for a bounded execution inspection, in one read snapshot.
use super::{
    SqliteSessionStore, UsageCacheUpdates, billing, span_kind_to_str, storage_error,
    to_sql_conversion,
};
use bt_core::{
    ContextManifest, EventEnvelope, InspectionCallCharge, Result, SessionId, TraceEventCounts,
    TurnId,
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::collections::BTreeMap;

pub struct ExecutionWindow {
    pub events: Vec<EventEnvelope>,
    pub charges: BTreeMap<(TurnId, u32), InspectionCallCharge>,
    pub manifests: BTreeMap<TurnId, Vec<ContextManifest>>,
    pub event_counts: TraceEventCounts,
    pub total_events: u32,
}

/// Index every sequence, including session events without a turn. The maximum
/// indexed sequence is therefore the exact resume point after a schema upgrade.
pub(super) fn index_execution_event(
    db: &Connection,
    event: &EventEnvelope,
    seq: i64,
) -> rusqlite::Result<()> {
    let session = event.session_id.to_string();
    let turn = crate::turn_projection::projected_turn_id(event).map(|id| id.to_string());
    db.prepare_cached(
        "INSERT INTO execution_event_index (seq_id, session_id, turn_id, first_in_turn)
         SELECT ?1, ?2, ?3, ?3 IS NOT NULL AND NOT EXISTS (
             SELECT 1 FROM execution_event_index WHERE session_id=?2 AND turn_id=?3
         )",
    )?
    .execute(params![seq, session, turn])?;
    db.prepare_cached(
        "INSERT INTO execution_span_counts VALUES (?1, ?2, 1)
         ON CONFLICT(session_id, span_kind) DO UPDATE SET event_count = event_count + 1",
    )?
    .execute(params![session, span_kind_to_str(&event.span_kind)])?;
    Ok(())
}

pub(crate) fn backfill_execution_index(db: &Connection) -> rusqlite::Result<()> {
    const LAST_INDEXED: &str = "SELECT coalesce(max(seq_id), 0) FROM execution_event_index";
    let indexed: i64 = db.query_row(LAST_INDEXED, [], |row| row.get(0))?;
    let last: i64 = db.query_row("SELECT coalesce(max(seq_id), 0) FROM events", [], |row| {
        row.get(0)
    })?;
    if indexed >= last {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    {
        let indexed: i64 = tx.query_row(LAST_INDEXED, [], |row| row.get(0))?;
        let mut statement =
            tx.prepare("SELECT seq_id, event_json FROM events WHERE seq_id > ?1 ORDER BY seq_id")?;
        let mut rows = statement.query([indexed])?;
        while let Some(row) = rows.next()? {
            let json: String = row.get(1)?;
            let event = serde_json::from_str(&json).map_err(to_sql_conversion)?;
            index_execution_event(&tx, &event, row.get(0)?)?;
        }
    }
    tx.commit()
}

impl SqliteSessionStore {
    pub fn load_execution_window(
        &self,
        session: SessionId,
        limit: usize,
    ) -> Result<ExecutionWindow> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let sid = session.to_string();
        let turn_ids = tx
            .prepare_cached(
                "SELECT turn_id FROM execution_event_index WHERE session_id=?1 AND first_in_turn=1
                 ORDER BY seq_id DESC LIMIT ?2",
            )
            .map_err(storage_error)?
            .query_map(
                params![sid, i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| {
                    row.get::<_, String>(0)?
                        .parse::<TurnId>()
                        .map_err(to_sql_conversion)
                },
            )
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        let mut events = Vec::new();
        let mut manifests = BTreeMap::new();
        {
            let mut statement = tx
                .prepare_cached(
                    "SELECT e.event_json, i.seq_id FROM execution_event_index i
                 JOIN events e ON e.seq_id=i.seq_id WHERE i.session_id=?1 AND i.turn_id=?2
                 ORDER BY i.seq_id",
                )
                .map_err(storage_error)?;
            // The execution fold orders turns by first appearance. Events of
            // different turns are independent, including interleaved branches.
            for turn in turn_ids.into_iter().rev() {
                let mut rows = statement
                    .query(params![sid, turn.to_string()])
                    .map_err(storage_error)?;
                while let Some(row) = rows.next().map_err(storage_error)? {
                    let json: String = row.get(0).map_err(storage_error)?;
                    let mut event: EventEnvelope = serde_json::from_str(&json)?;
                    event.seq_id = Some(row.get(1).map_err(storage_error)?);
                    events.push(event);
                }
                let records = self.load_turn_context_manifests(session, turn)?;
                manifests.insert(
                    turn,
                    records.into_iter().map(|record| record.manifest).collect(),
                );
            }
        }
        let mut updates = UsageCacheUpdates::default();
        let charges = billing::charges_for_events(&tx, session, &events, &mut updates)?;
        let (event_counts, total_events) = tx
            .query_row(
                "SELECT coalesce(sum(event_count),0),
                    coalesce(sum(event_count) FILTER (WHERE span_kind='session'),0),
                    coalesce(sum(event_count) FILTER (WHERE span_kind='agent'),0),
                    coalesce(sum(event_count) FILTER (WHERE span_kind='llm'),0),
                    coalesce(sum(event_count) FILTER (WHERE span_kind='tool'),0),
                    coalesce(sum(event_count) FILTER (WHERE span_kind='chain'),0)
             FROM execution_span_counts WHERE session_id=?1",
                [&sid],
                |row| {
                    Ok((
                        TraceEventCounts {
                            session: row.get(1)?,
                            agent: row.get(2)?,
                            llm: row.get(3)?,
                            tool: row.get(4)?,
                            chain: row.get(5)?,
                        },
                        row.get(0)?,
                    ))
                },
            )
            .map_err(storage_error)?;
        tx.commit().map_err(storage_error)?;
        self.save_usage_cache(&updates)?;
        Ok(ExecutionWindow {
            events,
            charges,
            manifests,
            event_counts,
            total_events,
        })
    }
}
