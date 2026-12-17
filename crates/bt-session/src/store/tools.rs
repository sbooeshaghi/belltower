//! A provider call ID is wire data. The journal UUID of the request identifies
//! the invocation, even when an approval starts a new turn.
use super::*;
use bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE;

// Resolve while holding the writer transaction. On import the same fold
// interprets earlier records without altering their hashed bytes.
fn open_request(tx: &Transaction<'_>, event: &EventEnvelope) -> Result<Option<String>> {
    let (call, name) = match &event.payload {
        EventPayload::TurnStarted {
            resumed_from_call_id: Some(id),
            ..
        } => (id, None),
        EventPayload::ToolExecutionFinished { .. }
            if event.attributes.get(bt_core::TOOL_NOT_STARTED_ATTRIBUTE)
                == Some(&serde_json::Value::Bool(true)) =>
        {
            if event.attributes.contains_key(TOOL_REQUEST_EVENT_ATTRIBUTE) {
                return Err(BelltowerError::InvalidState(
                    "a skipped tool cannot reference an invocation".into(),
                ));
            }
            return Ok(None);
        }
        EventPayload::ToolApprovalRequested {
            call_id, tool_name, ..
        }
        | EventPayload::ToolApprovalResolved {
            call_id, tool_name, ..
        }
        | EventPayload::ToolExecutionFinished {
            call_id, tool_name, ..
        } => (call_id, Some(tool_name.as_str())),
        _ => return Ok(None),
    };
    let id: Option<String> = tx
        .query_row(
            "SELECT request_event_id FROM tool_run_projection
         WHERE session_id=?1 AND branch_id=?2 AND call_id=?3 AND status='requested'
           AND (?4 IS NULL OR (tool_name=?4 AND owner_turn_id IS ?5))",
            params![
                event.session_id.to_string(),
                event.branch_id.to_string(),
                call.to_string(),
                name,
                event.turn_id.map(|id| id.to_string())
            ],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    if let Some(link) = event.attributes.get(TOOL_REQUEST_EVENT_ATTRIBUTE)
        && (id.is_none() || link.as_str() != id.as_deref())
    {
        return Err(BelltowerError::InvalidState(
            "tool event does not match its request".into(),
        ));
    }
    Ok(id)
}

pub(super) fn link_request(tx: &Transaction<'_>, event: &mut EventEnvelope) -> Result<()> {
    if let Some(id) = open_request(tx, event)? {
        event
            .attributes
            .insert(TOOL_REQUEST_EVENT_ATTRIBUTE.into(), id.into());
    }
    Ok(())
}

pub(crate) fn rebuild_tool_projections(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let mut stmt=tx.prepare("SELECT seq_id,event_json FROM events WHERE event_kind IN
        ('turn.started','tool.call.requested','tool.approval.requested','tool.approval.resolved','tool.execution.finished') ORDER BY seq_id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let event: EventEnvelope =
            serde_json::from_str(&row.get::<_, String>(1)?).map_err(to_sql_conversion)?;
        project(tx, &event, row.get(0)?).map_err(to_sql_conversion)?;
    }
    Ok(())
}

pub(super) fn project(tx: &Transaction<'_>, event: &EventEnvelope, seq_id: i64) -> Result<()> {
    let key = match &event.payload {
        EventPayload::ToolCallRequested { .. } => event.event_id.to_string(),
        EventPayload::TurnStarted {
            turn_id,
            resumed_from_call_id: Some(_),
            ..
        } => {
            if let Some(id) = open_request(tx, event)? {
                tx.execute(
                    "UPDATE tool_run_projection SET owner_turn_id=?1 WHERE request_event_id=?2",
                    params![turn_id.to_string(), id],
                )
                .map_err(storage_error)?;
            }
            return Ok(());
        }
        EventPayload::ToolApprovalResolved {
            call_id, tool_name, ..
        } => {
            if let Some(id) = open_request(tx, event)? {
                id
            } else {
                // Standalone policy records have no execution request.
                tx.query_row("SELECT request_event_id FROM approval_projection WHERE session_id=?1 AND branch_id=?2 AND call_id=?3 AND tool_name=?4 AND status='pending' ORDER BY requested_seq_id DESC LIMIT 1",
                params![event.session_id.to_string(),event.branch_id.to_string(),call_id.to_string(),tool_name],|r|r.get(0)).optional().map_err(storage_error)?.unwrap_or_else(||event.event_id.to_string())
            }
        }
        EventPayload::ToolApprovalRequested { .. } | EventPayload::ToolExecutionFinished { .. } => {
            open_request(tx, event)?.unwrap_or_else(|| event.event_id.to_string())
        }
        _ => return Ok(()),
    };
    match &event.payload {
        EventPayload::ToolApprovalRequested {
            call_id,
            tool_name,
            snapshot,
        } => {
            let request_fingerprint = snapshot
                .as_ref()
                .map(|snapshot| snapshot.request_fingerprint.as_str());
            let request_snapshot_json = snapshot.as_ref().map(serde_json::to_string).transpose()?;
            tx.execute(
                    "INSERT INTO approval_projection (request_event_id, session_id, call_id, tool_name, status, branch_id, turn_id, requested_seq_id, request_fingerprint, request_snapshot_json, decision_json, resolution_json, updated_at)
                     VALUES (?10, ?1, ?2, ?3, 'pending', ?4, ?5, ?6, ?7, ?8, NULL, NULL, ?9)
                     ON CONFLICT(request_event_id) DO UPDATE SET status = 'pending', tool_name = excluded.tool_name, branch_id = excluded.branch_id, turn_id = excluded.turn_id, requested_seq_id = excluded.requested_seq_id, request_fingerprint = excluded.request_fingerprint, request_snapshot_json = excluded.request_snapshot_json, decision_json = NULL, resolution_json = NULL, updated_at = excluded.updated_at",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        event.branch_id.to_string(),
                        event.turn_id.map(|turn_id| turn_id.to_string()),
                        seq_id,
                        request_fingerprint,
                        request_snapshot_json,
                        format_time(event.occurred_at)?, key
                    ],
                )
                .map_err(storage_error)?;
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
            let resolution_json = resolution.as_ref().map(serde_json::to_string).transpose()?;
            tx.execute(
                    "INSERT INTO approval_projection (request_event_id, session_id, call_id, tool_name, status, request_fingerprint, decision_json, resolution_json, updated_at)
                     VALUES (?9, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(request_event_id) DO UPDATE SET status = excluded.status, request_fingerprint = excluded.request_fingerprint, decision_json = excluded.decision_json, resolution_json = excluded.resolution_json, updated_at = excluded.updated_at",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        approval_status(decision),
                        resolved_fingerprint,
                        serde_json::to_string(decision)?,
                        resolution_json,
                        format_time(event.occurred_at)?, key
                    ],
                )
                .map_err(storage_error)?;
        }
        EventPayload::ToolCallRequested {
            call_id,
            tool_name,
            arguments,
        } => {
            let scope = params![
                event.session_id.to_string(),
                event.branch_id.to_string(),
                call_id.to_string()
            ];
            tx.execute("UPDATE approval_projection SET status='superseded' WHERE session_id=?1 AND branch_id=?2 AND call_id=?3 AND status='pending'",scope).map_err(storage_error)?;
            tx.execute("UPDATE tool_run_projection SET status='superseded' WHERE session_id=?1 AND branch_id=?2 AND call_id=?3 AND status='requested'",scope).map_err(storage_error)?;
            tx.execute(
                    "INSERT INTO tool_run_projection (request_event_id, session_id, call_id, tool_name, status, branch_id, turn_id, owner_turn_id, requested_seq_id, arguments_json, result_json, updated_at)
                     VALUES (?9, ?1, ?2, ?3, 'requested', ?4, ?5, ?5, ?6, ?7, NULL, ?8)",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        event.branch_id.to_string(),
                        event.turn_id.map(|turn_id| turn_id.to_string()),
                        seq_id,
                        serde_json::to_string(arguments)?,
                        format_time(event.occurred_at)?, key
                    ],
                )
                .map_err(storage_error)?;
        }
        EventPayload::ToolExecutionFinished {
            call_id,
            tool_name,
            result,
        } => {
            tx.execute(
                    "INSERT INTO tool_run_projection (request_event_id, session_id, call_id, tool_name, status, arguments_json, result_json, updated_at, finished_seq_id, branch_id, turn_id)
                     VALUES (?6, ?1, ?2, ?3, 'completed', NULL, ?4, ?5, ?7, ?8, ?9)
                     ON CONFLICT(request_event_id) DO UPDATE SET finished_seq_id=excluded.finished_seq_id, status = 'completed', result_json = excluded.result_json, updated_at = excluded.updated_at",
                    params![
                        event.session_id.to_string(),
                        call_id.to_string(),
                        tool_name,
                        serde_json::to_string(result)?,
                        format_time(event.occurred_at)?, key, seq_id, event.branch_id.to_string(), event.turn_id.map(|id| id.to_string())
                    ],
                )
                .map_err(storage_error)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

impl SqliteSessionStore {
    /// A display lookup by provider ID names the latest request. Never mix
    /// arguments, decision and result from different uses of that ID.
    pub fn latest_tool_invocation(
        &self,
        session: SessionId,
        call: &ToolCallId,
    ) -> Result<(Option<ToolRunProjection>, Option<ApprovalProjection>)> {
        let key = self
            .connection
            .query_row(
                "SELECT request_event_id FROM tool_run_projection
            WHERE session_id=?1 AND call_id=?2 ORDER BY coalesce(requested_seq_id,finished_seq_id) DESC LIMIT 1",
                params![session.to_string(), call.to_string()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(storage_error)?;
        let Some(key) = key else {
            return Ok((
                None,
                self.load_approvals(session)?
                    .into_iter()
                    .rfind(|a| a.call_id == *call),
            ));
        };
        let id = bt_core::EventId(
            key.parse()
                .map_err(|_| BelltowerError::Storage("bad tool request UUID".into()))?,
        );
        Ok((
            self.load_tool_runs_with_scope(session, false, Some(id))?
                .pop(),
            self.load_approvals_with_scope(session, false, Some(id))?
                .pop(),
        ))
    }

    pub fn interrupted_tools(
        &self,
        turn: &TurnRecoveryRecord,
    ) -> Result<Vec<(ToolCallId, String, Option<bt_core::ApprovalDecision>)>> {
        // The request already passed the controller fork boundary. Policy
        // decisions can have no separate approval request sequence.
        let mut stmt = self
            .connection
            .prepare(
                "SELECT r.call_id,r.tool_name,a.decision_json
            FROM controller_tools r LEFT JOIN approval_projection a USING(request_event_id)
            WHERE r.owner_turn_id=?1 AND r.session_id=?2 AND r.branch_id=?3 AND r.status='requested'
              AND r.tool_name!='ask' AND a.status IS NOT 'pending' ORDER BY r.requested_seq_id",
            )
            .map_err(storage_error)?;
        let rows = stmt
            .query_map(
                params![
                    turn.turn_id.to_string(),
                    turn.session_id.to_string(),
                    turn.branch_id.to_string()
                ],
                |row| {
                    Ok((
                        ToolCallId::new(row.get::<_, String>(0)?),
                        row.get(1)?,
                        row.get::<_, Option<String>>(2)?
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(to_sql_conversion)?,
                    ))
                },
            )
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage_error)
    }
}
