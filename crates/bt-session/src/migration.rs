use bt_core::{ApprovalDecision, EventEnvelope, EventPayload};
use rusqlite::{Connection, params};
use serde_json::Value;
use std::collections::HashMap;

const ACTIVE_TURN_REBUILD_MARKER: &str = "active_turn_projection_v1_rebuilt";
const TURN_PROJECTION_REBUILD_MARKER: &str = "turn_projection_v1_rebuilt";

const TOOL_AND_APPROVAL_PROJECTION_TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS approval_projection (
    session_id      TEXT NOT NULL,
    call_id         TEXT NOT NULL,
    tool_name       TEXT NOT NULL,
    status          TEXT NOT NULL,
    branch_id       TEXT,
    turn_id         TEXT,
    requested_seq_id INTEGER,
    request_fingerprint TEXT,
    request_snapshot_json TEXT,
    decision_json   TEXT,
    resolution_json TEXT,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (session_id, call_id)
);

CREATE TABLE IF NOT EXISTS tool_run_projection (
    session_id      TEXT NOT NULL,
    call_id         TEXT NOT NULL,
    tool_name       TEXT NOT NULL,
    status          TEXT NOT NULL,
    branch_id       TEXT,
    turn_id         TEXT,
    requested_seq_id INTEGER,
    arguments_json  TEXT,
    result_json     TEXT,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (session_id, call_id)
);
"#;

pub const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE IF NOT EXISTS sessions (
    session_id      TEXT PRIMARY KEY,
    project_root    TEXT NOT NULL,
    connection_id   TEXT NOT NULL,
    model_id        TEXT,
    provider_endpoint TEXT,
    tool_mode       TEXT NOT NULL DEFAULT 'extended',
    settings_revision_id INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    status          TEXT NOT NULL,
    display_name    TEXT,
    objective       TEXT,
    parent_session_id TEXT,
    parent_branch_id  TEXT,
    parent_turn_id    TEXT
);

-- Sequence of the latest independently relocated workspace branch for each member.
CREATE TABLE IF NOT EXISTS workspace_fork_boundary (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_id),
    seq_id INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_auto_approvals (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS imported_bundle_assets (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_id),
    assets_json TEXT NOT NULL
);

-- Derived from original provider bytes. A late receipt changes the raw high-water mark.
CREATE TABLE IF NOT EXISTS model_receipt_cache (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL, ordinal INTEGER NOT NULL, through_chunk INTEGER NOT NULL,
    attempts TEXT NOT NULL, PRIMARY KEY(session_id,turn_id,ordinal)
);

-- Fast repeat reads of the same journal and its raw evidence.
CREATE TABLE IF NOT EXISTS session_usage_cache (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_id) ON DELETE CASCADE,
    through_event INTEGER NOT NULL, through_chunk INTEGER NOT NULL, usage TEXT NOT NULL
);

-- Imported sessions stay offline even if the installation has the same provider.
CREATE TABLE IF NOT EXISTS live_billing_recovery (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    branch_id TEXT NOT NULL, turn_id TEXT NOT NULL, ordinal INTEGER NOT NULL,
    connection_id TEXT NOT NULL, PRIMARY KEY(session_id,turn_id,ordinal)
);

CREATE TABLE IF NOT EXISTS branches (
    branch_id         TEXT PRIMARY KEY,
    session_id        TEXT NOT NULL,
    parent_branch_id  TEXT,
    parent_event_id   TEXT,
    head_event_id     TEXT,
    summary           TEXT,
    created_at        TEXT NOT NULL,
    is_default        INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (session_id) REFERENCES sessions(session_id)
);

CREATE TABLE IF NOT EXISTS events (
    seq_id           INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id         TEXT NOT NULL UNIQUE,
    session_id       TEXT NOT NULL,
    branch_id        TEXT NOT NULL,
    span_id          TEXT NOT NULL,
    parent_span_id   TEXT,
    span_kind        TEXT NOT NULL,
    event_kind       TEXT NOT NULL,
    event_json       TEXT NOT NULL,
    occurred_at      TEXT NOT NULL,
    FOREIGN KEY (session_id) REFERENCES sessions(session_id),
    FOREIGN KEY (branch_id) REFERENCES branches(branch_id)
);

CREATE INDEX IF NOT EXISTS idx_events_session_seq ON events(session_id, seq_id);
CREATE INDEX IF NOT EXISTS idx_events_branch_seq ON events(branch_id, seq_id);

CREATE TABLE IF NOT EXISTS raw_chunks (
    chunk_id        INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL,
    branch_id       TEXT,
    turn_id         TEXT,
    llm_call_ordinal INTEGER,
    event_id        TEXT,
    provider        TEXT NOT NULL,
    stream_name     TEXT NOT NULL,
    content         BLOB NOT NULL,
    received_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_raw_chunks_session ON raw_chunks(session_id, chunk_id);

CREATE TABLE IF NOT EXISTS message_projection (
    event_id        TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL,
    branch_id       TEXT NOT NULL,
    message_id      TEXT NOT NULL,
    role            TEXT NOT NULL,
    content_json    TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS context_manifest_projection (
    session_id              TEXT NOT NULL,
    branch_id               TEXT NOT NULL,
    turn_id                 TEXT NOT NULL,
    llm_call_ordinal        INTEGER NOT NULL,
    provider                TEXT NOT NULL,
    model                   TEXT NOT NULL,
    settings_revision_id    INTEGER NOT NULL DEFAULT 1,
    context_boundary_seq_id INTEGER,
    message_count           INTEGER NOT NULL,
    tool_count              INTEGER NOT NULL,
    attachment_count        INTEGER NOT NULL DEFAULT 0,
    compacted               INTEGER NOT NULL DEFAULT 0,
    manifest_json           TEXT NOT NULL,
    recorded_event_id       TEXT NOT NULL,
    recorded_seq_id         INTEGER NOT NULL,
    recorded_at             TEXT NOT NULL,
    PRIMARY KEY (session_id, turn_id, llm_call_ordinal)
);
CREATE INDEX IF NOT EXISTS idx_context_manifest_projection_session_branch_seq
    ON context_manifest_projection(session_id, branch_id, recorded_seq_id);

CREATE TABLE IF NOT EXISTS branch_heads (
    branch_id       TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL,
    head_event_seq  INTEGER NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS cost_summary_projection (
    session_id            TEXT PRIMARY KEY,
    prompt_tokens         INTEGER NOT NULL DEFAULT 0,
    completion_tokens     INTEGER NOT NULL DEFAULT 0,
    total_tokens          INTEGER NOT NULL DEFAULT 0,
    total_cost_usd        REAL NOT NULL DEFAULT 0,
    unpriced_completion_count INTEGER NOT NULL DEFAULT 0,
    updated_at            TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS session_budget_projection (
    session_id               TEXT PRIMARY KEY,
    max_wall_clock_seconds   INTEGER,
    max_tokens               INTEGER,
    max_turns                INTEGER,
    max_cost_usd             REAL,
    tokens_used              INTEGER NOT NULL DEFAULT 0,
    turns_used               INTEGER NOT NULL DEFAULT 0,
    elapsed_seconds          INTEGER NOT NULL DEFAULT 0,
    cost_used_usd            REAL,
    updated_at               TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS plan_projection (
    session_id      TEXT NOT NULL,
    branch_id       TEXT NOT NULL,
    items_json      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (session_id, branch_id)
);

CREATE TABLE IF NOT EXISTS session_control_projection (
    session_id      TEXT PRIMARY KEY,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS active_turn_projection (
    session_id      TEXT PRIMARY KEY,
    branch_id       TEXT NOT NULL,
    turn_id         TEXT NOT NULL,
    started_seq_id  INTEGER NOT NULL,
    started_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS turn_projection (
    session_id             TEXT NOT NULL,
    branch_id              TEXT NOT NULL,
    turn_id                TEXT NOT NULL,
    provider               TEXT NOT NULL DEFAULT '',
    model                  TEXT NOT NULL DEFAULT '',
    message_count          INTEGER NOT NULL DEFAULT 0,
    settings_revision_id   INTEGER NOT NULL DEFAULT 1,
    started_at             TEXT NOT NULL,
    finished_at            TEXT,
    status                 TEXT,
    finish_reason          TEXT,
    latency_ms             INTEGER,
    event_seq_start        INTEGER,
    event_seq_end          INTEGER,
    event_count            INTEGER NOT NULL DEFAULT 0,
    pending_approval_count INTEGER NOT NULL DEFAULT 0,
    raw_chunk_count        INTEGER NOT NULL DEFAULT 0,
    tool_calls_json        TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (session_id, turn_id)
);
CREATE INDEX IF NOT EXISTS idx_turn_projection_session_seq_start
    ON turn_projection(session_id, event_seq_start);

CREATE TABLE IF NOT EXISTS execution_event_index (
    seq_id INTEGER PRIMARY KEY REFERENCES events(seq_id) ON DELETE CASCADE,
    session_id TEXT NOT NULL,
    turn_id TEXT,
    first_in_turn INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_execution_events_turn ON execution_event_index(session_id, turn_id, seq_id)
    WHERE turn_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_execution_recent ON execution_event_index(session_id, seq_id, turn_id)
    WHERE first_in_turn = 1;
CREATE TABLE IF NOT EXISTS execution_span_counts (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    span_kind TEXT NOT NULL,
    event_count INTEGER NOT NULL,
    PRIMARY KEY (session_id, span_kind)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS workspace_binding (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    target TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS migration_metadata (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS queued_message_projection (
    queue_event_id  TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL,
    branch_id       TEXT NOT NULL,
    message_json    TEXT NOT NULL,
    settings_revision_id INTEGER NOT NULL DEFAULT 1,
    status          TEXT NOT NULL,
    source_seq      INTEGER NOT NULL,
    enqueued_at     TEXT NOT NULL,
    resolved_at     TEXT
);

CREATE TABLE IF NOT EXISTS steer_projection (
    steer_event_id  TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL,
    branch_id       TEXT NOT NULL,
    message         TEXT NOT NULL,
    settings_revision_id INTEGER NOT NULL DEFAULT 1,
    status          TEXT NOT NULL,
    source_seq      INTEGER NOT NULL,
    enqueued_at     TEXT NOT NULL,
    resolved_at     TEXT
);

CREATE INDEX IF NOT EXISTS idx_queued_message_projection_pending
    ON queued_message_projection(session_id, status, source_seq);
CREATE INDEX IF NOT EXISTS idx_steer_projection_pending
    ON steer_projection(session_id, status, source_seq);

CREATE TABLE IF NOT EXISTS related_session_message_projection (
    session_id             TEXT NOT NULL,
    message_id             TEXT NOT NULL,
    direction              TEXT NOT NULL,
    event_id               TEXT NOT NULL UNIQUE,
    counterpart_event_id   TEXT NOT NULL,
    source_session_id      TEXT NOT NULL,
    source_branch_id       TEXT NOT NULL,
    caused_by_turn_id      TEXT,
    destination_session_id TEXT NOT NULL,
    destination_branch_id  TEXT NOT NULL,
    kind                   TEXT NOT NULL,
    delivery_mode          TEXT NOT NULL,
    in_reply_to            TEXT,
    message_json           TEXT NOT NULL,
    status                 TEXT NOT NULL,
    source_seq             INTEGER NOT NULL,
    resulting_turn_id      TEXT,
    created_at             TEXT NOT NULL,
    resolved_at            TEXT,
    settlement_event_id    TEXT,
    settlement_reply_message_id TEXT,
    settlement_reply_kind  TEXT,
    settling_turn_id       TEXT,
    settlement_seq         INTEGER,
    settled_at             TEXT,
    PRIMARY KEY (session_id, message_id, direction)
);
CREATE INDEX IF NOT EXISTS idx_related_session_message_pending
    ON related_session_message_projection(session_id, direction, status, source_seq);
CREATE INDEX IF NOT EXISTS idx_related_session_message_peer
    ON related_session_message_projection(session_id, source_session_id, destination_session_id, source_seq);

CREATE TABLE IF NOT EXISTS session_settings_revision_projection (
    session_id      TEXT NOT NULL,
    settings_revision_id INTEGER NOT NULL,
    connection_id   TEXT NOT NULL,
    model_id        TEXT,
    provider_endpoint TEXT,
    tool_mode       TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (session_id, settings_revision_id)
);
CREATE INDEX IF NOT EXISTS idx_session_settings_revision_projection_lookup
    ON session_settings_revision_projection(session_id, settings_revision_id);
"#];

pub fn apply_migrations(connection: &Connection) -> rusqlite::Result<()> {
    // WAL + synchronous=NORMAL: with WAL, NORMAL fsyncs at checkpoints
    // instead of every commit while remaining crash-consistent (a power loss
    // can lose the tail of the WAL but never corrupts the database). The
    // event log stays canonical: events are broadcast only after commit.
    // FULL was measured at ~1 fsync per streamed delta transaction, which
    // serialized every session on the store mutex.
    connection.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;",
    )?;
    for migration in MIGRATIONS {
        connection.execute_batch(migration)?;
    }
    connection.execute_batch(TOOL_AND_APPROVAL_PROJECTION_TABLES)?;
    ensure_column(connection, "sessions", "model_id", "TEXT")?;
    ensure_column(
        connection,
        "sessions",
        "tool_mode",
        "TEXT NOT NULL DEFAULT 'extended'",
    )?;
    ensure_column(
        connection,
        "sessions",
        "settings_revision_id",
        "INTEGER NOT NULL DEFAULT 1",
    )?;
    ensure_column(connection, "sessions", "parent_session_id", "TEXT")?;
    ensure_column(connection, "sessions", "parent_branch_id", "TEXT")?;
    ensure_column(connection, "sessions", "parent_turn_id", "TEXT")?;
    ensure_column(
        connection,
        "approval_projection",
        "request_fingerprint",
        "TEXT",
    )?;
    ensure_column(
        connection,
        "approval_projection",
        "request_snapshot_json",
        "TEXT",
    )?;
    ensure_column(connection, "approval_projection", "resolution_json", "TEXT")?;
    ensure_column(
        connection,
        "queued_message_projection",
        "settings_revision_id",
        "INTEGER NOT NULL DEFAULT 1",
    )?;
    ensure_column(
        connection,
        "steer_projection",
        "settings_revision_id",
        "INTEGER NOT NULL DEFAULT 1",
    )?;
    ensure_column(connection, "raw_chunks", "branch_id", "TEXT")?;
    ensure_column(connection, "raw_chunks", "turn_id", "TEXT")?;
    ensure_column(connection, "raw_chunks", "llm_call_ordinal", "INTEGER")?;
    ensure_column(
        connection,
        "cost_summary_projection",
        "unpriced_completion_count",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        connection,
        "related_session_message_projection",
        "settlement_event_id",
        "TEXT",
    )?;
    ensure_column(
        connection,
        "related_session_message_projection",
        "settlement_reply_message_id",
        "TEXT",
    )?;
    ensure_column(
        connection,
        "related_session_message_projection",
        "settlement_reply_kind",
        "TEXT",
    )?;
    ensure_column(
        connection,
        "related_session_message_projection",
        "settling_turn_id",
        "TEXT",
    )?;
    ensure_column(
        connection,
        "related_session_message_projection",
        "settlement_seq",
        "INTEGER",
    )?;
    ensure_column(
        connection,
        "related_session_message_projection",
        "settled_at",
        "TEXT",
    )?;
    // Older readers explicitly select their fallback-only index by name. Leave
    // it usable when a CLI and a running workspace share an existing journal.
    connection.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS idx_events_chat_seq_v2
        ON events(session_id, seq_id) WHERE {};
         CREATE INDEX IF NOT EXISTS idx_events_chat_stream
         ON events(session_id, seq_id) WHERE {};
         CREATE INDEX IF NOT EXISTS idx_events_chat_role
         ON events(session_id, json_extract(event_json, '$.payload.MessageAppended.message.role'), seq_id) WHERE {}",
        crate::store::CHAT_INDEX_FILTER, crate::store::CHAT_STREAM_FILTER, crate::store::CHAT_MESSAGE_FILTER
    ))?;
    connection.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_message_projection_session_branch ON message_projection(session_id, branch_id);
         CREATE INDEX IF NOT EXISTS idx_message_projection_id ON message_projection(session_id, message_id);
         CREATE INDEX IF NOT EXISTS idx_events_session_kind ON events(session_id, event_kind, seq_id);
         CREATE INDEX IF NOT EXISTS idx_raw_chunks_session ON raw_chunks(session_id, chunk_id);
         CREATE INDEX IF NOT EXISTS idx_raw_chunks_session_branch_turn ON raw_chunks(session_id, branch_id, turn_id, chunk_id);
         CREATE INDEX IF NOT EXISTS idx_raw_chunks_session_branch_turn_call ON raw_chunks(session_id, branch_id, turn_id, llm_call_ordinal, chunk_id);
         CREATE INDEX IF NOT EXISTS idx_queued_message_projection_pending ON queued_message_projection(session_id, status, source_seq);
         CREATE INDEX IF NOT EXISTS idx_steer_projection_pending ON steer_projection(session_id, status, source_seq);
         CREATE INDEX IF NOT EXISTS idx_session_settings_revision_projection_lookup ON session_settings_revision_projection(session_id, settings_revision_id);
         CREATE INDEX IF NOT EXISTS idx_context_manifest_projection_session_branch_seq
             ON context_manifest_projection(session_id, branch_id, recorded_seq_id);
         CREATE TABLE IF NOT EXISTS related_session_message_projection (
             session_id TEXT NOT NULL, message_id TEXT NOT NULL, direction TEXT NOT NULL,
             event_id TEXT NOT NULL UNIQUE, counterpart_event_id TEXT NOT NULL,
             source_session_id TEXT NOT NULL, source_branch_id TEXT NOT NULL,
             caused_by_turn_id TEXT, destination_session_id TEXT NOT NULL,
             destination_branch_id TEXT NOT NULL, kind TEXT NOT NULL,
             delivery_mode TEXT NOT NULL, in_reply_to TEXT, message_json TEXT NOT NULL,
             status TEXT NOT NULL, source_seq INTEGER NOT NULL, resulting_turn_id TEXT,
             created_at TEXT NOT NULL, resolved_at TEXT, settlement_event_id TEXT,
             settlement_reply_message_id TEXT, settlement_reply_kind TEXT,
             settling_turn_id TEXT, settlement_seq INTEGER, settled_at TEXT,
             PRIMARY KEY (session_id, message_id, direction)
         );
         CREATE INDEX IF NOT EXISTS idx_related_session_message_pending
             ON related_session_message_projection(session_id, direction, status, source_seq);
         CREATE INDEX IF NOT EXISTS idx_related_session_message_peer
             ON related_session_message_projection(session_id, source_session_id, destination_session_id, source_seq);
         CREATE TABLE IF NOT EXISTS session_budget_projection (
             session_id TEXT PRIMARY KEY,
             max_wall_clock_seconds INTEGER,
             max_tokens INTEGER,
             max_turns INTEGER,
             max_cost_usd REAL,
             tokens_used INTEGER NOT NULL DEFAULT 0,
             turns_used INTEGER NOT NULL DEFAULT 0,
             elapsed_seconds INTEGER NOT NULL DEFAULT 0,
             cost_used_usd REAL,
             updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS session_settings_revision_projection (
             session_id TEXT NOT NULL,
             settings_revision_id INTEGER NOT NULL,
             connection_id TEXT NOT NULL,
             model_id TEXT,
             tool_mode TEXT NOT NULL,
             updated_at TEXT NOT NULL,
             PRIMARY KEY (session_id, settings_revision_id)
         );
         CREATE TABLE IF NOT EXISTS context_manifest_projection (
             session_id TEXT NOT NULL,
             branch_id TEXT NOT NULL,
             turn_id TEXT NOT NULL,
             llm_call_ordinal INTEGER NOT NULL,
             provider TEXT NOT NULL,
             model TEXT NOT NULL,
             settings_revision_id INTEGER NOT NULL DEFAULT 1,
             context_boundary_seq_id INTEGER,
             message_count INTEGER NOT NULL,
             tool_count INTEGER NOT NULL,
             attachment_count INTEGER NOT NULL DEFAULT 0,
             compacted INTEGER NOT NULL DEFAULT 0,
             manifest_json TEXT NOT NULL,
             recorded_event_id TEXT NOT NULL,
             recorded_seq_id INTEGER NOT NULL,
             recorded_at TEXT NOT NULL,
             PRIMARY KEY (session_id, turn_id, llm_call_ordinal)
         );",
    )?;
    ensure_column(connection, "sessions", "provider_endpoint", "TEXT")?;
    ensure_column(
        connection,
        "session_settings_revision_projection",
        "provider_endpoint",
        "TEXT",
    )?;
    connection.execute(
        "UPDATE sessions SET settings_revision_id = 1 WHERE settings_revision_id <= 0",
        [],
    )?;
    connection.execute(
        "UPDATE queued_message_projection
         SET settings_revision_id = 1
         WHERE settings_revision_id <= 0",
        [],
    )?;
    connection.execute(
        "UPDATE steer_projection
         SET settings_revision_id = 1
         WHERE settings_revision_id <= 0",
        [],
    )?;
    connection.execute(
        "DELETE FROM session_settings_revision_projection
         WHERE settings_revision_id <= 0",
        [],
    )?;
    connection.execute(
        "INSERT OR IGNORE INTO session_settings_revision_projection (
             session_id, settings_revision_id, connection_id, model_id, tool_mode, updated_at, provider_endpoint
         )
         SELECT session_id, settings_revision_id, connection_id, model_id, tool_mode, updated_at, provider_endpoint
         FROM sessions",
        [],
    )?;
    connection.execute(
        "UPDATE session_budget_projection
         SET cost_used_usd = 0.0
         WHERE cost_used_usd IS NULL
           AND tokens_used = 0
           AND turns_used = 0
           AND elapsed_seconds = 0",
        [],
    )?;
    drop_column_if_exists(connection, "sessions", "trace_id")?;
    drop_column_if_exists(connection, "events", "trace_id")?;
    rewrite_legacy_event_json_without_trace_id(connection)?;
    cut_over_tool_and_approval_projection_identity(connection)?;
    connection.execute_batch("CREATE INDEX IF NOT EXISTS idx_chat_pending_approval
        ON approval_projection(session_id,requested_seq_id) WHERE status='pending';
        CREATE INDEX IF NOT EXISTS idx_chat_pending_ask ON tool_run_projection(session_id,requested_seq_id)
        WHERE status='requested' AND tool_name='ask'")?;
    connection.execute_batch(include_str!("store/controller_views.sql"))?;
    backfill_workspace_fork_boundaries(connection)?;
    if !migration_marker_exists(connection, ACTIVE_TURN_REBUILD_MARKER)? {
        rebuild_active_turn_projection(connection)?;
    }
    if !migration_marker_exists(connection, TURN_PROJECTION_REBUILD_MARKER)? {
        rebuild_turn_projection(connection)?;
    }
    crate::store::backfill_execution_index(connection)?;
    Ok(())
}

/// Earlier checkouts recorded one workspace fork on the root. Each member's original
/// event count is local import metadata. Its events were inserted contiguously in one
/// transaction. Leave later local operations (and ordinary native restores) recoverable.
fn backfill_workspace_fork_boundaries(db: &Connection) -> rusqlite::Result<()> {
    const MARKER: &str = "workspace_fork_boundaries_v1";
    if migration_marker_exists(db, MARKER)? {
        return Ok(());
    }
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    if migration_marker_exists(&tx, MARKER)? {
        return Ok(());
    }
    tx.execute_batch(r#"
        INSERT INTO workspace_fork_boundary
        SELECT session_id, max(seq_id) FROM events WHERE event_kind='branch.created'
          AND json_type(event_json,'$.attributes."belltower.workspace.fork"')='object'
        GROUP BY session_id
        ON CONFLICT(session_id) DO UPDATE SET seq_id=max(seq_id,excluded.seq_id);

        WITH RECURSIVE members(id, fork_seq) AS (
            SELECT session_id, seq_id FROM workspace_fork_boundary
            UNION SELECT s.session_id, m.fork_seq FROM sessions s JOIN members m ON s.parent_session_id=m.id
        ), imports AS (
            SELECT m.id, m.fork_seq, (SELECT min(seq_id) FROM events e WHERE e.session_id=m.id)
                   + json_extract(a.assets_json,'$.original_encoding.event_count') - 1 AS through_seq
            FROM members m JOIN imported_bundle_assets a ON a.session_id=m.id
        )
        INSERT OR IGNORE INTO workspace_fork_boundary
        SELECT id, through_seq FROM imports WHERE through_seq < fork_seq;

        DELETE FROM active_turn_projection AS a WHERE EXISTS (
            SELECT 1 FROM workspace_fork_boundary b WHERE b.session_id=a.session_id AND a.started_seq_id<=b.seq_id);
        DELETE FROM session_control_projection AS c WHERE EXISTS (
            SELECT 1 FROM workspace_fork_boundary b WHERE b.session_id=c.session_id AND NOT EXISTS (
                SELECT 1 FROM events e WHERE e.session_id=c.session_id AND e.seq_id>b.seq_id
                AND e.event_kind IN ('session.cancelled','session.cancel.cleared')));
    "#)?;
    tx.execute(
        "INSERT INTO migration_metadata VALUES (?1, 'complete')",
        [MARKER],
    )?;
    tx.commit()
}

fn migration_marker_exists(connection: &Connection, key: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM migration_metadata WHERE key = ?1
        )",
        params![key],
        |row| row.get::<_, i64>(0).map(|value| value != 0),
    )
}

fn rebuild_active_turn_projection(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| {
        let boundaries = {
            let mut statement = connection.prepare(
                "SELECT seq_id, event_json FROM controller_events
                 WHERE event_kind IN ('turn.started', 'turn.finished')
                 ORDER BY seq_id ASC",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut active = HashMap::new();
        for (seq_id, event_json) in boundaries {
            let event: EventEnvelope = serde_json::from_str(&event_json)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            match &event.payload {
                EventPayload::TurnStarted { turn_id, .. } => {
                    let started_at = event
                        .occurred_at
                        .format(&time::format_description::well_known::Rfc3339)
                        .map_err(|error| {
                            rusqlite::Error::ToSqlConversionFailure(Box::new(error))
                        })?;
                    active.insert(
                        event.session_id.to_string(),
                        (
                            event.branch_id.to_string(),
                            turn_id.to_string(),
                            seq_id,
                            started_at,
                        ),
                    );
                }
                EventPayload::TurnFinished { turn_id, .. } => {
                    let session_id = event.session_id.to_string();
                    if active
                        .get(&session_id)
                        .is_some_and(|(_, active_turn_id, _, _)| {
                            active_turn_id == &turn_id.to_string()
                        })
                    {
                        active.remove(&session_id);
                    }
                }
                _ => {}
            }
        }

        connection.execute("DELETE FROM active_turn_projection", [])?;
        for (session_id, (branch_id, turn_id, started_seq_id, started_at)) in active {
            connection.execute(
                "INSERT INTO active_turn_projection (
                    session_id, branch_id, turn_id, started_seq_id, started_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![session_id, branch_id, turn_id, started_seq_id, started_at],
            )?;
        }
        connection.execute(
            "INSERT OR REPLACE INTO migration_metadata (key, value) VALUES (?1, 'complete')",
            params![ACTIVE_TURN_REBUILD_MARKER],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => connection.execute_batch("COMMIT"),
        Err(error) => {
            let _ = connection.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

/// One-time backfill of `turn_projection` for databases created before the
/// projection existed. Replays the full event log once with the same fold the
/// incremental refresh uses (`crate::turn_projection`), then records the
/// marker so later opens never replay again.
fn rebuild_turn_projection(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| {
        let events = {
            let mut statement =
                connection.prepare("SELECT seq_id, event_json FROM events ORDER BY seq_id ASC")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let mut turns: HashMap<(String, String), bt_core::TurnInspection> = HashMap::new();
        for (seq_id, event_json) in events {
            let event: EventEnvelope = serde_json::from_str(&event_json)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            let Some(turn_id) = crate::turn_projection::projected_turn_id(&event) else {
                continue;
            };
            let turn = turns
                .entry((event.session_id.to_string(), turn_id.to_string()))
                .or_insert_with(|| {
                    crate::turn_projection::new_turn_projection(&event, turn_id, seq_id)
                });
            crate::turn_projection::apply_turn_projection_event(turn, &event, seq_id);
        }

        connection.execute("DELETE FROM turn_projection", [])?;
        for ((session_id, _), turn) in &turns {
            crate::turn_projection::upsert_turn_projection(connection, session_id, turn)?;
        }
        connection.execute(
            "INSERT OR REPLACE INTO migration_metadata (key, value) VALUES (?1, 'complete')",
            params![TURN_PROJECTION_REBUILD_MARKER],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => connection.execute_batch("COMMIT"),
        Err(error) => {
            let _ = connection.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

fn cut_over_tool_and_approval_projection_identity(connection: &Connection) -> rusqlite::Result<()> {
    if table_has_composite_primary_key(connection, "approval_projection")?
        && table_has_composite_primary_key(connection, "tool_run_projection")?
        && table_has_columns(
            connection,
            "approval_projection",
            &["branch_id", "turn_id", "requested_seq_id"],
        )?
        && table_has_columns(
            connection,
            "tool_run_projection",
            &["branch_id", "turn_id", "requested_seq_id"],
        )?
    {
        return Ok(());
    }

    connection.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| {
        connection.execute_batch(
            "DROP TABLE approval_projection;
             DROP TABLE tool_run_projection;",
        )?;
        connection.execute_batch(TOOL_AND_APPROVAL_PROJECTION_TABLES)?;
        rebuild_tool_and_approval_projections(connection)
    })();

    match result {
        Ok(()) => connection.execute_batch("COMMIT"),
        Err(error) => {
            let _ = connection.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

fn table_has_columns(
    connection: &Connection,
    table: &str,
    required: &[&str],
) -> rusqlite::Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(required
        .iter()
        .all(|required| columns.iter().any(|column| column == required)))
}

fn table_has_composite_primary_key(connection: &Connection, table: &str) -> rusqlite::Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = statement.query([])?;
    let mut primary_key_columns = Vec::new();
    while let Some(row) = rows.next()? {
        let primary_key_position: i64 = row.get(5)?;
        if primary_key_position > 0 {
            primary_key_columns.push((primary_key_position, row.get::<_, String>(1)?));
        }
    }
    primary_key_columns.sort_unstable_by_key(|(position, _)| *position);
    Ok(primary_key_columns == [(1, "session_id".to_owned()), (2, "call_id".to_owned())])
}

fn rebuild_tool_and_approval_projections(connection: &Connection) -> rusqlite::Result<()> {
    let event_jsons = {
        let mut statement =
            connection.prepare("SELECT seq_id, event_json FROM events ORDER BY seq_id ASC")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    for (seq_id, event_json) in event_jsons {
        let event: EventEnvelope = serde_json::from_str(&event_json)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let updated_at = event
            .occurred_at
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;

        match &event.payload {
            EventPayload::ToolApprovalRequested {
                call_id,
                tool_name,
                snapshot,
            } => {
                let request_fingerprint = snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.request_fingerprint.as_str());
                let request_snapshot_json = snapshot
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                connection.execute(
                    "INSERT INTO approval_projection (session_id, call_id, tool_name, status, branch_id, turn_id, requested_seq_id, request_fingerprint, request_snapshot_json, decision_json, resolution_json, updated_at)
                     VALUES (?1, ?2, ?3, 'pending', ?4, ?5, ?6, ?7, ?8, NULL, NULL, ?9)
                     ON CONFLICT(session_id, call_id) DO UPDATE SET status = 'pending', tool_name = excluded.tool_name, branch_id = excluded.branch_id, turn_id = excluded.turn_id, requested_seq_id = excluded.requested_seq_id, request_fingerprint = excluded.request_fingerprint, request_snapshot_json = excluded.request_snapshot_json, decision_json = NULL, resolution_json = NULL, updated_at = excluded.updated_at",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        event.branch_id.to_string(),
                        event.turn_id.map(|turn_id| turn_id.to_string()),
                        seq_id,
                        request_fingerprint,
                        request_snapshot_json,
                        updated_at,
                    ],
                )?;
            }
            EventPayload::ToolApprovalResolved {
                call_id,
                tool_name,
                request_fingerprint,
                resolution,
                decision,
            } => {
                let resolved_fingerprint = resolution
                    .as_ref()
                    .map(|resolution| resolution.request_fingerprint.as_str())
                    .or(request_fingerprint.as_deref());
                let resolution_json = resolution
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                connection.execute(
                    "INSERT INTO approval_projection (session_id, call_id, tool_name, status, request_fingerprint, decision_json, resolution_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(session_id, call_id) DO UPDATE SET status = excluded.status, request_fingerprint = excluded.request_fingerprint, decision_json = excluded.decision_json, resolution_json = excluded.resolution_json, updated_at = excluded.updated_at",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        approval_status(decision),
                        resolved_fingerprint,
                        serde_json::to_string(decision).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?,
                        resolution_json,
                        updated_at,
                    ],
                )?;
            }
            EventPayload::ToolCallRequested {
                call_id,
                tool_name,
                arguments,
            } => {
                connection.execute(
                    "INSERT INTO tool_run_projection (session_id, call_id, tool_name, status, branch_id, turn_id, requested_seq_id, arguments_json, result_json, updated_at)
                     VALUES (?1, ?2, ?3, 'requested', ?4, ?5, ?6, ?7, NULL, ?8)
                     ON CONFLICT(session_id, call_id) DO UPDATE SET tool_name = excluded.tool_name, status = 'requested', branch_id = excluded.branch_id, turn_id = excluded.turn_id, requested_seq_id = excluded.requested_seq_id, arguments_json = excluded.arguments_json, result_json = NULL, updated_at = excluded.updated_at",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        event.branch_id.to_string(),
                        event.turn_id.map(|turn_id| turn_id.to_string()),
                        seq_id,
                        serde_json::to_string(arguments).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?,
                        updated_at,
                    ],
                )?;
            }
            EventPayload::ToolExecutionFinished {
                call_id,
                tool_name,
                result,
            } => {
                connection.execute(
                    "INSERT INTO tool_run_projection (session_id, call_id, tool_name, status, arguments_json, result_json, updated_at)
                     VALUES (?1, ?2, ?3, 'completed', NULL, ?4, ?5)
                     ON CONFLICT(session_id, call_id) DO UPDATE SET status = 'completed', result_json = excluded.result_json, updated_at = excluded.updated_at",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        serde_json::to_string(result).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?,
                        updated_at,
                    ],
                )?;
            }
            _ => {}
        }
    }

    Ok(())
}

fn approval_status(decision: &ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::Approved { .. } => "approved",
        ApprovalDecision::Denied { .. } => "denied",
    }
}

fn table_has_column(connection: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ensure_column(
    connection: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> rusqlite::Result<()> {
    if table_has_column(connection, table, column)? {
        return Ok(());
    }

    connection.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
        [],
    )?;
    Ok(())
}

fn drop_column_if_exists(
    connection: &Connection,
    table: &str,
    column: &str,
) -> rusqlite::Result<()> {
    if table_has_column(connection, table, column)? {
        connection.execute(&format!("ALTER TABLE {table} DROP COLUMN {column}"), [])?;
    }
    Ok(())
}

fn rewrite_legacy_event_json_without_trace_id(connection: &Connection) -> rusqlite::Result<()> {
    let mut statement = connection.prepare(
        "SELECT event_id, event_json
         FROM events
         WHERE instr(event_json, '\"trace_id\"') > 0",
    )?;
    let rows = statement.query_map([], |row| {
        let event_id: String = row.get(0)?;
        let event_json: String = row.get(1)?;
        Ok((event_id, event_json))
    })?;

    let mut updates = Vec::new();
    for row in rows {
        let (event_id, event_json) = row?;
        let mut value: Value = serde_json::from_str(&event_json)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let Some(object) = value.as_object_mut() else {
            continue;
        };
        if object.remove("trace_id").is_some() {
            let rewritten = serde_json::to_string(&value)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            updates.push((event_id, rewritten));
        }
    }

    for (event_id, event_json) in updates {
        connection.execute(
            "UPDATE events SET event_json = ?1 WHERE event_id = ?2",
            params![event_json, event_id],
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_event_trace_rewrite_skips_events_without_trace_id_marker() {
        let connection = Connection::open_in_memory().expect("connection");
        connection
            .execute_batch(
                "CREATE TABLE events (
                    event_id TEXT PRIMARY KEY,
                    event_json TEXT NOT NULL
                );",
            )
            .expect("schema");
        connection
            .execute(
                "INSERT INTO events (event_id, event_json) VALUES (?1, ?2)",
                params![
                    "event-1",
                    r#"{"event_id":"event-1","payload":{"MessageAppended":{"message":"trace_id in content"}}}"#
                ],
            )
            .expect("insert content marker");
        connection
            .execute(
                "INSERT INTO events (event_id, event_json) VALUES (?1, ?2)",
                params![
                    "event-2",
                    r#"{"event_id":"event-2","trace_id":"legacy","payload":{"SessionStarted":{"project_root":"/tmp","connection_id":"local"}}}"#
                ],
            )
            .expect("insert legacy marker");

        rewrite_legacy_event_json_without_trace_id(&connection).expect("rewrite");

        let rewritten: String = connection
            .query_row(
                "SELECT event_json FROM events WHERE event_id = 'event-2'",
                [],
                |row| row.get(0),
            )
            .expect("rewritten event");
        let value: Value = serde_json::from_str(&rewritten).expect("json");
        assert!(value.get("trace_id").is_none());

        let untouched: String = connection
            .query_row(
                "SELECT event_json FROM events WHERE event_id = 'event-1'",
                [],
                |row| row.get(0),
            )
            .expect("untouched event");
        assert!(untouched.contains("trace_id in content"));
    }
}
