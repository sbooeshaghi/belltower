//! Resolve the source of an automatic result without changing either mailbox.
use super::{SqliteSessionStore, storage_error, to_sql_conversion};
use bt_core::{
    EventEnvelope, EventPayload, FINAL_REPORT_ATTRIBUTE, FinalReportRef, Message,
    RelatedSessionDeliveryMode, RelatedSessionMessage, RelatedSessionMessageDirection,
    RelatedSessionMessageKind, Result,
};
use rusqlite::{Connection, OptionalExtension, params};

impl SqliteSessionStore {
    /// Resolve a received result, also when reading an older imported journal.
    pub fn final_report(&self, message: &RelatedSessionMessage) -> Result<Option<FinalReportRef>> {
        if message.kind != RelatedSessionMessageKind::Result
            || message.in_reply_to.is_none()
            || message.caused_by_turn_id.is_none()
            || message.delivery_mode != RelatedSessionDeliveryMode::Wake
            || !message.artifact_refs.is_empty()
        {
            return Ok(None);
        }
        let marker: Option<String> = self
            .connection
            .query_row(
                r#"SELECT e.event_json -> '$.attributes."belltower.report"'
               FROM related_session_message_projection r JOIN events e ON e.event_id=r.event_id
               WHERE r.session_id=?1 AND r.message_id=?2 AND r.direction='received'"#,
                params![
                    message.destination_session_id.to_string(),
                    message.message_id.to_string()
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage_error)?
            .flatten();
        match marker {
            Some(value) => Ok(serde_json::from_str(&value).ok()),
            None => legacy_report(&self.connection, message),
        }
    }

    // A chat search opens the newest delivery of a shared report so the
    // history window also includes its earlier assignments. Raw search keeps
    // every delivery independently addressable.
    pub(super) fn has_later_report_delivery(
        &self,
        message: &RelatedSessionMessage,
        seq: i64,
    ) -> Result<bool> {
        let Some(report) = self.final_report(message)? else {
            return Ok(false);
        };
        let mut later = self
            .connection
            .prepare_cached(
                "SELECT message_json FROM related_session_message_projection
             WHERE session_id=?1 AND direction='received' AND source_seq>?2
               AND source_session_id=?3 AND source_branch_id=?4 AND destination_branch_id=?5
               AND caused_by_turn_id=?6",
            )
            .map_err(storage_error)?;
        let mut rows = later
            .query(params![
                message.destination_session_id.to_string(),
                seq,
                message.source_session_id.to_string(),
                message.source_branch_id.to_string(),
                message.destination_branch_id.to_string(),
                message.caused_by_turn_id.map(|id| id.to_string())
            ])
            .map_err(storage_error)?;
        while let Some(row) = rows.next().map_err(storage_error)? {
            let json: String = row.get(0).map_err(storage_error)?;
            if self
                .final_report(&serde_json::from_str(&json)?)?
                .is_some_and(|later| later.message_id == report.message_id)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(super) fn annotate(conn: &Connection, event: &mut EventEnvelope) -> Result<()> {
    if let EventPayload::RelatedSessionMessageRecorded {
        direction: RelatedSessionMessageDirection::Received,
        message,
        ..
    } = &event.payload
        && !event.attributes.contains_key(FINAL_REPORT_ATTRIBUTE)
        && let Some(source) = legacy_report(conn, message)?
    {
        event
            .attributes
            .insert(FINAL_REPORT_ATTRIBUTE.into(), serde_json::json!(source));
    }
    Ok(())
}

// Older journals have the assignment settlement and source turn, but no explicit
// report label. Require the reverse edge, a post-completion send, and an exact
// copy of the last assistant message. A turn with an explicit send is ambiguous.
fn legacy_report(
    conn: &Connection,
    message: &RelatedSessionMessage,
) -> Result<Option<FinalReportRef>> {
    let (Some(original), Some(turn)) = (message.in_reply_to, message.caused_by_turn_id) else {
        return Ok(None);
    };
    if message.kind != RelatedSessionMessageKind::Result
        || message.delivery_mode != RelatedSessionDeliveryMode::Wake
        || !message.artifact_refs.is_empty()
    {
        return Ok(None);
    }
    let mut query = conn.prepare_cached(
        "SELECT request.counterpart_event_id, assistant.content_json
         FROM related_session_message_projection request
         JOIN related_session_message_projection reply
           ON reply.session_id=request.session_id AND reply.direction='sent'
          AND reply.message_id=request.settlement_reply_message_id
         JOIN turn_projection t ON t.session_id=request.session_id AND t.turn_id=request.settling_turn_id
         JOIN events finish ON finish.session_id=t.session_id AND finish.event_kind='turn.finished'
          AND finish.seq_id BETWEEN t.event_seq_start AND reply.source_seq-1
          AND finish.branch_id=t.branch_id AND json_extract(finish.event_json,'$.turn_id')=t.turn_id
          AND json_extract(finish.event_json,'$.payload.TurnFinished.status')='completed'
         JOIN events last ON last.session_id=t.session_id AND last.event_kind='message.appended'
          AND last.seq_id BETWEEN t.event_seq_start AND finish.seq_id
          AND last.branch_id=t.branch_id AND json_extract(last.event_json,'$.turn_id')=t.turn_id
         JOIN message_projection assistant ON assistant.event_id=last.event_id AND assistant.role='Assistant'
         WHERE request.session_id=?1 AND request.direction='received' AND request.message_id=?2
           AND request.settlement_reply_message_id=?3 AND t.turn_id=?4 AND t.branch_id=?5
           AND request.destination_branch_id=?5 AND request.source_session_id=?6 AND request.source_branch_id=?7
           AND reply.source_branch_id=?5 AND reply.destination_session_id=?6 AND reply.destination_branch_id=?7
           AND reply.in_reply_to=request.message_id AND reply.source_seq<request.settlement_seq
           AND NOT EXISTS (SELECT 1 FROM tool_run_projection tool
                 WHERE tool.session_id=t.session_id AND tool.turn_id=t.turn_id
                   AND tool.tool_name IN ('send_agent_message','send_session_message'))
         ORDER BY last.seq_id DESC LIMIT 1",
    ).map_err(storage_error)?;
    let answer = query
        .query_row(
            params![
                message.source_session_id.to_string(),
                original.to_string(),
                message.message_id.to_string(),
                turn.to_string(),
                message.source_branch_id.to_string(),
                message.destination_session_id.to_string(),
                message.destination_branch_id.to_string()
            ],
            |r| {
                let event = r.get_ref(0)?.as_str()?.parse().map_err(to_sql_conversion)?;
                let answer: Message =
                    serde_json::from_str(r.get_ref(1)?.as_str()?).map_err(to_sql_conversion)?;
                Ok((event, answer))
            },
        )
        .optional()
        .map_err(storage_error)?;
    Ok(answer.and_then(|(request_event_id, answer)| {
        let text = answer.text_parts().collect::<Vec<_>>().join("\n");
        (!text.trim().is_empty() && text.trim() == message.text).then_some(FinalReportRef {
            message_id: answer.message_id,
            request_event_id,
        })
    }))
}
