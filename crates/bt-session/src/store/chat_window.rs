//! Bounded journal projections for the live workspace. Cursor membership depends
//! only on immutable records. Mutable action projections are used on open only.
mod display;
use self::display::{display_at, display_event, prefix};
use super::{SqliteSessionStore, storage_error};
use bt_core::{
    BranchId, ChatDisplayEvent, ChatPartialReply, ChatWindowResponse, EventEnvelope, EventId,
    EventPayload, Result, SessionId, TurnId,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet};

const PAGE: usize = 48;
const MAX_PARTIAL_BYTES: usize = 16 * 1024;

// The partial index uses the exact same predicate as the read. The durable
// compact JSON representation makes quoted keys distinguishable from quoted prose.
pub(crate) const CHAT_INDEX_FILTER: &str = r#"(
    event_kind IN ('turn.started','turn.finished','completion.requested','completion.finished',
        'session.participants.recorded','session.error','tool.call.requested','tool.execution.finished','tool.approval.requested',
        'tool.approval.resolved','session.spawned','session.settings.updated',
        'session.queued_message.enqueued','session.queued_message.resolved','context.compacted')
    OR (event_kind='message.appended' AND
        json_extract(event_json,'$.payload.MessageAppended.message.role') IN ('User','Assistant') AND (
        instr(event_json,'"Text":') OR instr(event_json,'"Reasoning":') OR
        instr(event_json,'"Refusal":') OR instr(event_json,'"Image":')))
    OR (event_kind='session.related_message.recorded' AND
        json_extract(event_json,'$.payload.RelatedSessionMessageRecorded.direction')='received' AND
        json_extract(event_json,'$.payload.RelatedSessionMessageRecorded.message.kind') IN ('instruction','result','progress'))
    OR (event_kind='completion.chunk' AND (instr(event_json,'"Finished":') OR
        instr(event_json,'"OpenToolCall":') OR instr(event_json,'"AppendToolCallArguments":')))
)"#;

// This index skips tool arguments and non-text telemetry before partial-reply replay.
pub(crate) const CHAT_STREAM_FILTER: &str = r#"(event_kind='completion.chunk' AND
    (instr(event_json,'"AppendText":') OR instr(event_json,'"AppendReasoning":') OR instr(event_json,'"AppendRefusal":')))"#;

// Find sparse child failures through the session/kind index. Keep the hot
// transcript index usable on existing journals without rebuilding it at launch.
const CHILD_FAILURE: &str = "event_kind='session.related_message.recorded'
    AND json_extract(event_json,'$.payload.RelatedSessionMessageRecorded.direction')='received'
    AND json_extract(event_json,'$.payload.RelatedSessionMessageRecorded.message.kind')='error'";

const TOOL_DELTA: &str = "EXISTS (SELECT 1 FROM json_each(event_json,'$.payload.CompletionChunk.deltas') d
    WHERE json_type(d.value,'$.OpenToolCall')='object' OR json_type(d.value,'$.AppendToolCallArguments')='object'
       OR json_type(d.value,'$.Finished')='object')";

// Restrict the message anchor index to possible visible parts before checking
// actual JSON elements. Tool-result and call-only message projections can be huge.
pub(crate) const CHAT_MESSAGE_FILTER: &str = r#"(event_kind='message.appended' AND
    (instr(event_json,'"Text":') OR instr(event_json,'"Refusal":') OR instr(event_json,'"Image":') OR instr(event_json,'"Reasoning":')))"#;

const VISIBLE_PART: &str =
    "EXISTS (SELECT 1 FROM json_each(e.event_json,'$.payload.MessageAppended.message.parts') p
    WHERE length(json_extract(p.value,'$.Text.text'))>0
       OR length(json_extract(p.value,'$.Refusal.text'))>0
       OR json_type(p.value,'$.Image.image.hash')='text'
       OR (length(json_extract(p.value,'$.Reasoning.text'))>0 AND
           COALESCE(json_extract(p.value,'$.Reasoning.redacted'),0)=0))";

// The agent writes each tool call and result in a separate message. Keep
// their identities so a completed tool cannot reappear as pending. A page
// has at most PAGE rows, including when every row needs a preview.
const MAX_BRANCH_ROW_BYTES: usize = 64 * 1024;
const BRANCH_WINDOW_SQL: &str = "
    SELECT e.seq_id,
        CASE WHEN octet_length(e.event_json) <= {max_bytes} THEN e.event_json
        WHEN e.event_kind='operator.command.recorded' THEN
            json_replace(e.event_json, '$.attributes', json('{}'),
                '$.payload.OperatorCommandRecorded.command_type', substr(json_extract(e.event_json,'$.payload.OperatorCommandRecorded.command_type'),1,64),
                '$.payload.OperatorCommandRecorded.raw_input', substr(json_extract(e.event_json,'$.payload.OperatorCommandRecorded.raw_input'),1,256),
                '$.payload.OperatorCommandRecorded.output', substr(json_extract(e.event_json,'$.payload.OperatorCommandRecorded.output'),1,2048))
        ELSE json_replace(e.event_json, '$.attributes', json('{}'),
            '$.payload.MessageAppended.message.parts', json_array(json(
                COALESCE((
                    SELECT CASE
                        WHEN json_type(p.value,'$.Text')='object' THEN
                            json_object('Text',json_object('text',substr(json_extract(p.value,'$.Text.text'),1,2048)))
                        ELSE json_replace(json_remove(p.value,'$.ToolResult.result.images'),
                            '$.ToolResult.result.output', json_object(
                                'path',substr(json_extract(p.value,'$.ToolResult.result.output.path'),1,256),
                                'status',CASE WHEN json_type(p.value,'$.ToolResult.result.output.status')='integer'
                                    THEN json_extract(p.value,'$.ToolResult.result.output.status') END),
                            '$.ToolCall.call.arguments',json_object(
                                'path',substr(json_extract(p.value,'$.ToolCall.call.arguments.path'),1,256),
                                'command',substr(json_extract(p.value,'$.ToolCall.call.arguments.command'),1,256)))
                    END
                    FROM json_each(e.event_json,'$.payload.MessageAppended.message.parts') p
                    WHERE json_type(p.value,'$.Text')='object'
                        OR (octet_length(json_extract(p.value,'$.ToolResult.result.call_id'))<=512
                            AND octet_length(json_extract(p.value,'$.ToolResult.result.tool_name'))<=512)
                        OR (octet_length(json_extract(p.value,'$.ToolCall.call.call_id'))<=512
                            AND octet_length(json_extract(p.value,'$.ToolCall.call.tool_name'))<=512)
                    LIMIT 1
                ), json_object('Text',json_object('text','')))
            )))
        END,
        octet_length(e.event_json) > {max_bytes}
    FROM events e
    WHERE e.session_id = ?1 AND {lineage_filter}
      AND e.event_kind IN ('message.appended','operator.command.recorded')
      AND e.seq_id <= ?{before_idx}
    ORDER BY e.seq_id DESC LIMIT ?{limit_idx}";

impl SqliteSessionStore {
    pub fn chat_display_source(
        &self,
        session: SessionId,
        event: EventId,
    ) -> Result<Option<EventEnvelope>> {
        let sql = format!(
            "SELECT 1 FROM events e WHERE session_id=?1 AND event_id=?2
            AND (({CHAT_INDEX_FILTER} AND (event_kind!='message.appended' OR {VISIBLE_PART}) AND (event_kind!='completion.chunk' OR {TOOL_DELTA}))
              OR ({CHILD_FAILURE})
              OR (event_kind='session.related_message.recorded'
                  AND json_extract(event_json,'$.payload.RelatedSessionMessageRecorded.direction')='sent'
                  AND json_extract(event_json,'$.payload.RelatedSessionMessageRecorded.message.kind') IN ('instruction','question'))
              OR (event_kind='completion.chunk' AND json_extract(event_json,'$.payload.CompletionChunk.llm_call_ordinal') BETWEEN 1 AND 2147483647 AND EXISTS (
                SELECT 1 FROM json_each(event_json,'$.payload.CompletionChunk.deltas') d
                WHERE length(json_extract(d.value,'$.AppendText.text'))>0 OR
                      length(json_extract(d.value,'$.AppendRefusal.text'))>0 OR
                      (length(json_extract(d.value,'$.AppendReasoning.text'))>0 AND
                       COALESCE(json_extract(d.value,'$.AppendReasoning.redacted'),0)=0))))"
        );
        let visible = self
            .connection
            .query_row(
                &sql,
                params![session.to_string(), event.to_string()],
                |_| Ok(()),
            )
            .optional()
            .map_err(storage_error)?
            .is_some();
        if visible {
            self.load_event(session, event)
        } else {
            Ok(None)
        }
    }

    pub fn chat_window(
        &self,
        session: SessionId,
        branch: Option<BranchId>,
        through: Option<i64>,
    ) -> Result<ChatWindowResponse> {
        // Readers in other processes can append. Keep projections and the stream
        // resume point at one SQLite snapshot.
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let id = session.to_string();
        let cursor = tx
            .query_row(
                "SELECT coalesce(max(seq_id),0) FROM events WHERE session_id=?1 AND seq_id<=?2",
                params![id, through.unwrap_or(i64::MAX)],
                |r| r.get(0),
            )
            .map_err(storage_error)?;
        let mut context = BTreeSet::new();
        let latest = through.is_none();
        let partial = if latest {
            active_partial(&tx, &id, cursor, &mut context)?
                .filter(|p| branch.is_none_or(|b| p.event.branch_id == b))
        } else {
            None
        };
        let mut window = ChatWindowResponse {
            events: Vec::new(),
            context: Vec::new(),
            cursor,
            older: None,
            partial,
            branch_summary: None,
            pending_queue_event_id: None,
        };
        if let Some(branch) = branch {
            // Messages and commands share one page and the same fork cutoffs.
            let bounds = self.branch_lineage_bounds(session, branch)?;
            let (events, first, _, more) = self.load_page_rows(
                &BRANCH_WINDOW_SQL.replace("{max_bytes}", &MAX_BRANCH_ROW_BYTES.to_string()),
                session,
                &bounds,
                Some(cursor),
                PAGE,
                |row| {
                    let e: EventEnvelope = serde_json::from_str(
                        row.get_ref(1)?.as_str().map_err(super::to_sql_conversion)?,
                    )
                    .map_err(super::to_sql_conversion)?;
                    Ok(ChatDisplayEvent {
                        seq_id: row.get(0)?,
                        event_id: e.event_id,
                        session_id: e.session_id,
                        branch_id: e.branch_id,
                        turn_id: e.turn_id,
                        occurred_at: e.occurred_at,
                        payload: serde_json::to_value(e.payload)
                            .map_err(super::to_sql_conversion)?,
                        attributes: BTreeMap::new(),
                        deferred: row.get(2)?,
                    })
                },
            )?;
            window.events = events;
            if more {
                window.older = first.map(|seq| seq - 1);
            } else {
                window.branch_summary = self
                    .load_branch(session, branch)?
                    .and_then(|b| b.summary)
                    .map(|summary| {
                        let visible = prefix(&summary, MAX_PARTIAL_BYTES);
                        if visible.len() == summary.len() {
                            summary
                        } else {
                            format!("{visible}… [handoff shortened]")
                        }
                    });
            }
        } else {
            workspace_window(&tx, &id, latest, &mut context, &mut window)?;
        }
        tx.commit().map_err(storage_error)?;
        Ok(window)
    }
}

impl super::paging::SequencedRow for ChatDisplayEvent {
    fn seq_id(&self) -> Option<i64> {
        Some(self.seq_id)
    }
}

fn workspace_window(
    conn: &Connection,
    id: &str,
    latest: bool,
    context: &mut BTreeSet<i64>,
    window: &mut ChatWindowResponse,
) -> Result<()> {
    let cursor = window.cursor;
    let query = format!(
            "SELECT seq_id FROM events e INDEXED BY idx_events_chat_seq_v2
            WHERE session_id=?1 AND seq_id<=?2 AND {CHAT_INDEX_FILTER}
            AND (event_kind!='message.appended' OR {VISIBLE_PART}) AND (event_kind!='completion.chunk' OR {TOOL_DELTA})
            UNION ALL SELECT seq_id FROM events
            WHERE session_id=?1 AND seq_id<=?2 AND {CHILD_FAILURE}
            ORDER BY seq_id DESC LIMIT ?3"
        );
    let mut seqs = read_seqs(conn, &query, params![id, cursor, (PAGE + 1) as i64])?;
    let older = (seqs.len() > PAGE).then(|| seqs.pop().unwrap());
    seqs.reverse();
    let events: Vec<_> = seqs
        .iter()
        .map(|&seq| display_at(conn, id, seq))
        .collect::<Result<_>>()?;
    let pending_queue_event_id = if latest {
        latest_context(conn, id, cursor, context)?
    } else {
        None
    };
    paired_tool_requests(conn, id, &events, context)?;
    model_context(conn, id, &events, context)?;
    window.context = context
        .iter()
        .copied()
        .filter(|seq| seqs.binary_search(seq).is_err())
        .map(|seq| display_at(conn, id, seq))
        .collect::<Result<_>>()?;
    window.pending_queue_event_id = pending_queue_event_id;
    window.events = events;
    window.older = older;
    Ok(())
}

fn latest_context(
    conn: &Connection,
    id: &str,
    cursor: i64,
    context: &mut BTreeSet<i64>,
) -> Result<Option<EventId>> {
    // The latest real exchange can precede thousands of tool calls.
    let message = format!("SELECT seq_id FROM events e INDEXED BY idx_events_chat_role WHERE session_id=?1 AND {CHAT_MESSAGE_FILTER}
        AND seq_id<=?2 AND json_extract(event_json,'$.payload.MessageAppended.message.role')=?3
        AND {VISIBLE_PART} ORDER BY seq_id DESC LIMIT 1");
    for role in ["User", "Assistant"] {
        context.extend(read_seqs(conn, &message, params![id, cursor, role])?);
    }
    // Reasoning can arrive in a separate assistant message. Keep the most
    // recent actual answer visible as well as that reasoning record.
    context.extend(read_seqs(conn, &format!("SELECT e.seq_id FROM events e INDEXED BY idx_events_chat_role WHERE session_id=?1
        AND {CHAT_MESSAGE_FILTER} AND seq_id<=?2
        AND json_extract(event_json,'$.payload.MessageAppended.message.role')='Assistant'
        AND EXISTS (SELECT 1 FROM json_each(event_json,'$.payload.MessageAppended.message.parts') p
            WHERE length(json_extract(p.value,'$.Text.text'))>0 OR length(json_extract(p.value,'$.Refusal.text'))>0
            OR json_type(p.value,'$.Image.image.hash')='text')
        ORDER BY seq_id DESC LIMIT 1"),params![id,cursor])?);
    // Seek only pending rows. A terminal turn can leave historical
    // unresolved attempts in an imported or interrupted journal.
    for select in [
        "SELECT a.requested_seq_id FROM controller_approvals a WHERE a.session_id=?1 AND a.status='pending'",
        "SELECT a.requested_seq_id FROM controller_tools a WHERE a.session_id=?1 AND a.status='requested' AND a.tool_name='ask'",
        "SELECT a.requested_seq_id FROM controller_approvals p CROSS JOIN controller_tools a
            ON a.request_event_id=p.request_event_id WHERE p.session_id=?1 AND p.status='pending' AND a.status='requested'"
    ] {
        let sql=format!("{select} AND a.requested_seq_id IS NOT NULL AND NOT EXISTS
            (SELECT 1 FROM turn_projection t WHERE t.session_id=a.session_id AND t.turn_id=a.turn_id
            AND t.status IN ('cancelled','failed','completed'))
            ORDER BY a.requested_seq_id DESC LIMIT 16");
        context.extend(read_seqs(conn,&sql,[id])?);
    }
    // The browser can retry the pending FIFO head after a failure even when
    // its enqueue event predates the visible transcript.
    let head = conn
        .query_row(
            "SELECT source_seq, queue_event_id FROM controller_queue
         WHERE session_id=?1 AND status='pending' AND source_seq<=?2
         ORDER BY source_seq LIMIT 1",
            params![id, cursor],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?
                        .parse::<EventId>()
                        .map_err(super::to_sql_conversion)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    if let Some((seq, _)) = head {
        context.insert(seq);
    }
    for kind in [
        "turn.started",
        "turn.finished",
        "session.participants.recorded",
    ] {
        context.extend(read_seqs(
            conn,
            "SELECT seq_id FROM events WHERE session_id=?1 AND event_kind=?2
            AND seq_id<=?3 ORDER BY seq_id DESC LIMIT 1",
            params![id, kind, cursor],
        )?);
    }
    Ok(head.map(|(_, event)| event))
}

fn paired_tool_requests(
    conn: &Connection,
    id: &str,
    events: &[ChatDisplayEvent],
    context: &mut BTreeSet<i64>,
) -> Result<()> {
    for e in events {
        if e.payload.get("ToolExecutionFinished").is_some() {
            context.extend(read_seqs(
                conn,
                "SELECT requested_seq_id FROM tool_run_projection
                WHERE session_id=?1 AND finished_seq_id=?2 AND requested_seq_id IS NOT NULL",
                params![id, e.seq_id],
            )?);
        }
    }
    Ok(())
}

fn model_context(
    conn: &Connection,
    id: &str,
    events: &[ChatDisplayEvent],
    context: &mut BTreeSet<i64>,
) -> Result<()> {
    // Find the latest primary model decision at the start of each visible
    // turn segment (including the distant message anchors).
    let mut anchors: BTreeMap<TurnId, i64> = BTreeMap::new();
    for e in events {
        if let Some(turn) = e.turn_id {
            anchors.entry(turn).or_insert(e.seq_id);
        }
    }
    let mut model_at: BTreeSet<i64> = anchors.into_values().collect();
    model_at.extend(context.iter().copied());
    for seq in model_at {
        for sql in [
            "SELECT s.seq_id FROM events e JOIN turn_projection t ON t.session_id=e.session_id AND t.turn_id=json_extract(e.event_json,'$.turn_id')
                JOIN events s ON s.session_id=e.session_id AND s.event_kind='turn.started' AND s.seq_id BETWEEN t.event_seq_start AND ?2
                WHERE e.session_id=?1 AND e.seq_id=?2 AND json_extract(s.event_json,'$.payload.TurnStarted.turn_id')=t.turn_id
                ORDER BY s.seq_id DESC LIMIT 1",
            "SELECT c.seq_id FROM events e JOIN turn_projection t ON t.session_id=e.session_id AND t.turn_id=json_extract(e.event_json,'$.turn_id')
                JOIN events c ON c.session_id=e.session_id AND c.event_kind='completion.requested' AND c.seq_id BETWEEN t.event_seq_start AND ?2
                WHERE e.session_id=?1 AND e.seq_id=?2 AND json_extract(c.event_json,'$.turn_id')=t.turn_id
                  AND json_extract(c.event_json,'$.payload.CompletionRequested.llm_call_ordinal') BETWEEN 1 AND 2147483647
                ORDER BY c.seq_id DESC LIMIT 1"
        ] {
            context.extend(read_seqs(conn, sql, params![id, seq])?);
        }
    }
    // A finished call can record a different serving provider than its
    // request. Anchor it for an assistant message, even across page cuts.
    let message_seqs = context.iter().copied().chain(
        events
            .iter()
            .filter(|e| e.payload["MessageAppended"]["message"]["role"] == "Assistant")
            .map(|e| e.seq_id),
    );
    let mut finished_models = Vec::new();
    for seq in message_seqs {
        finished_models.extend(read_seqs(conn, "SELECT c.seq_id FROM events m
            JOIN turn_projection t ON t.session_id=m.session_id AND t.turn_id=json_extract(m.event_json,'$.turn_id')
            JOIN events c ON c.session_id=m.session_id AND c.event_kind='completion.finished'
                AND c.seq_id BETWEEN t.event_seq_start AND m.seq_id
            WHERE m.session_id=?1 AND m.seq_id=?2 AND m.event_kind='message.appended'
                AND json_extract(m.event_json,'$.payload.MessageAppended.message.role')='Assistant'
                AND json_extract(c.event_json,'$.turn_id')=t.turn_id
                AND json_extract(c.event_json,'$.payload.CompletionFinished.llm_call_ordinal') BETWEEN 1 AND 2147483647
            ORDER BY c.seq_id DESC LIMIT 1",params![id,seq])?);
    }
    context.extend(finished_models);
    Ok(())
}

fn read_seqs(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(sql).map_err(storage_error)?;
    stmt.query_map(params, |r| r.get(0))
        .map_err(storage_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(storage_error)
}

fn active_partial(
    conn: &Connection,
    id: &str,
    cursor: i64,
    context: &mut BTreeSet<i64>,
) -> Result<Option<ChatPartialReply>> {
    let call = conn.query_row("SELECT e.seq_id,a.turn_id,json_extract(e.event_json,'$.payload.CompletionRequested.llm_call_ordinal')
        FROM active_turn_projection a JOIN events e ON e.session_id=a.session_id AND e.event_kind='completion.requested'
        WHERE a.session_id=?1 AND e.seq_id BETWEEN a.started_seq_id AND ?2 AND json_extract(e.event_json,'$.turn_id')=a.turn_id
        AND json_extract(e.event_json,'$.payload.CompletionRequested.llm_call_ordinal') IS NOT NULL
        ORDER BY e.seq_id DESC LIMIT 1",params![id,cursor],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,u32>(2)?)))
        .optional().map_err(storage_error)?;
    let Some((start, turn, ordinal)) = call else {
        return Ok(None);
    };
    context.insert(start);
    // Only the latest chunk can represent a live wait. A subsequent request
    // supersedes it even before the provider sends the first token.
    if let Some((seq, true)) = conn.query_row(
        "SELECT seq_id, json_type(event_json, '$.attributes.\"belltower.provider.retry_at_ms\"') IS NOT NULL
         FROM events WHERE session_id=?1 AND event_kind='completion.chunk' AND seq_id BETWEEN ?2 AND ?3
         ORDER BY seq_id DESC LIMIT 1", params![id, start, cursor], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?))
    ).optional().map_err(storage_error)? {
        context.insert(seq);
    }
    if bt_core::is_context_maintenance(ordinal) {
        // Reconnecting during a summary restores its activity, never its text.
        if let Some(checkpoint) = conn
            .query_row(
                "SELECT seq_id FROM events WHERE session_id=?1 AND event_kind='context.compacted'
             AND seq_id BETWEEN ?2 AND ?3 AND json_extract(event_json,'$.turn_id')=?4
             ORDER BY seq_id DESC LIMIT 1",
                params![id, start, cursor, turn],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(storage_error)?
        {
            context.insert(checkpoint);
        }
        return Ok(None);
    }
    let reset = conn.query_row("SELECT 1 FROM events WHERE session_id=?1 AND event_kind IN ('message.appended','session.error','turn.finished')
        AND seq_id BETWEEN ?2 AND ?3 AND json_extract(event_json,'$.turn_id')=?4
        AND (event_kind!='message.appended' OR json_extract(event_json,'$.payload.MessageAppended.message.role')='Assistant') LIMIT 1",
        params![id,start,cursor,turn],|_|Ok(())).optional().map_err(storage_error)?;
    if reset.is_some() {
        return Ok(None);
    }
    let sql = format!("SELECT seq_id,event_json FROM events INDEXED BY idx_events_chat_stream
        WHERE session_id=?1 AND {CHAT_STREAM_FILTER} AND seq_id BETWEEN ?2 AND ?3 AND json_extract(event_json,'$.turn_id')=?4
        AND json_extract(event_json,'$.payload.CompletionChunk.llm_call_ordinal')=?5 ORDER BY seq_id");
    let mut stmt = conn.prepare_cached(&sql).map_err(storage_error)?;
    let mut rows = stmt
        .query(params![id, start, cursor, turn, ordinal])
        .map_err(storage_error)?;
    let mut partial: Option<ChatPartialReply> = None;
    let mut budget = MAX_PARTIAL_BYTES;
    while let Some(row) = rows.next().map_err(storage_error)? {
        let event: EventEnvelope =
            serde_json::from_str(&row.get::<_, String>(1).map_err(storage_error)?)?;
        let EventPayload::CompletionChunk { deltas, .. } = &event.payload else {
            continue;
        };
        for delta in deltas {
            use bt_core::CompletionDelta::*;
            let (field, value) = match delta {
                AppendText { text }
                | AppendRefusal {
                    text: Some(text), ..
                } => (0, text),
                AppendReasoning {
                    text: Some(text),
                    summary,
                    redacted: false,
                    ..
                } => (if *summary { 2 } else { 1 }, text),
                _ => continue,
            };
            if value.is_empty() {
                continue;
            }
            if partial.is_none() {
                partial = Some(ChatPartialReply {
                    event: display_event(event.clone(), row.get(0).map_err(storage_error)?)?,
                    llm_call_ordinal: ordinal,
                    text: String::new(),
                    reasoning: String::new(),
                    summary: String::new(),
                    truncated: false,
                });
            }
            let p = partial.as_mut().unwrap();
            let target = match field {
                0 => &mut p.text,
                1 => &mut p.reasoning,
                _ => &mut p.summary,
            };
            let visible = prefix(value, budget);
            target.push_str(visible);
            budget -= visible.len();
            if visible.len() < value.len() {
                p.truncated = true;
                return Ok(partial);
            }
        }
    }
    Ok(partial)
}
