use super::*;
use bt_core::RelatedSessionMessageKind;

// Limit the work under the store lock even for a query that never matches.
const SCAN_PER_PAGE: usize = 192;
const HITS_PER_PAGE: usize = 32;

impl SqliteSessionStore {
    /// Returns one hit per chat event, newest first. The next scan starts
    /// strictly before the last examined row, whether it matched or not.
    pub fn search_chat_page(
        &self,
        session_id: SessionId,
        query: &str,
        before: Option<i64>,
    ) -> Result<(Vec<SessionSearchMatch>, Option<i64>)> {
        let mut candidates = self
            .connection
            .prepare_cached(
                "SELECT seq_id FROM events INDEXED BY idx_events_session_kind
             WHERE session_id=?1 AND seq_id<?2 AND event_kind IN
             ('message.appended','tool.call.requested','tool.execution.finished',
              'tool.approval.requested','tool.approval.resolved','session.error',
              'session.related_message.recorded','session.spawned')
             ORDER BY seq_id DESC LIMIT ?3",
            )
            .map_err(storage_error)?;
        let ids = candidates
            .query_map(
                params![
                    session_id.to_string(),
                    before.unwrap_or(i64::MAX),
                    (SCAN_PER_PAGE + 1) as i64
                ],
                |row| row.get::<_, i64>(0),
            )
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        let mut evidence = self
            .connection
            .prepare_cached("SELECT event_json, seq_id FROM events WHERE seq_id=?1")
            .map_err(storage_error)?;
        let mut results = Vec::new();
        for (index, seq) in ids.iter().take(SCAN_PER_PAGE).enumerate() {
            let event = evidence
                .query_row([seq], parse_search_event)
                .map_err(storage_error)?;
            if let Some(hit) = chat_hit(&event, query)?
                && !matches!(&event.payload, EventPayload::RelatedSessionMessageRecorded { message, .. }
                    if self.has_later_report_delivery(message, *seq)?)
            {
                results.push(hit);
            }
            if results.len() == HITS_PER_PAGE || index + 1 == SCAN_PER_PAGE {
                return Ok((results, (index + 1 < ids.len()).then_some(*seq)));
            }
        }
        Ok((results, None))
    }
}

fn chat_hit(event: &EventEnvelope, query: &str) -> Result<Option<SessionSearchMatch>> {
    let mut matches = Vec::new();
    match &event.payload {
        EventPayload::MessageAppended { message } => {
            if !matches!(message.role, Role::User | Role::Assistant) {
                return Ok(None);
            }
            for (index, part) in message.parts.iter().enumerate() {
                let (field, text) = match part {
                    MessagePart::Text { text } => ("text", text),
                    MessagePart::Refusal {
                        text: Some(text), ..
                    } => ("refusal", text),
                    MessagePart::Reasoning {
                        text: Some(text),
                        redacted: false,
                        ..
                    } => ("reasoning", text),
                    _ => continue,
                };
                push_if_matches(
                    event,
                    SessionSearchMatchKind::Message,
                    field,
                    text,
                    query,
                    SearchMetadata::text_part(message.role.clone(), index),
                    &mut matches,
                );
                if !matches.is_empty() {
                    break;
                }
            }
            if matches.is_empty()
                && let Some(author) = &message.participant
            {
                push_if_matches(
                    event,
                    SessionSearchMatchKind::Message,
                    "participant",
                    &author.to_string(),
                    query,
                    SearchMetadata::default().role(message.role.clone()),
                    &mut matches,
                );
            }
        }
        EventPayload::RelatedSessionMessageRecorded {
            direction: RelatedSessionMessageDirection::Received,
            message,
            ..
        } if matches!(
            message.kind,
            RelatedSessionMessageKind::Instruction
                | RelatedSessionMessageKind::Progress
                | RelatedSessionMessageKind::Result
        ) =>
        {
            push_if_matches(
                event,
                SessionSearchMatchKind::Message,
                "message.text",
                &message.text,
                query,
                SearchMetadata::text_part(Role::User, 0),
                &mut matches,
            );
        }
        EventPayload::SessionSpawned { objective, .. } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::Message,
                "objective",
                objective,
                query,
                SearchMetadata::default(),
                &mut matches,
            );
        }
        EventPayload::ToolCallRequested { .. }
        | EventPayload::ToolExecutionFinished { .. }
        | EventPayload::ToolApprovalRequested { .. }
        | EventPayload::ToolApprovalResolved { .. }
        | EventPayload::SessionError { .. } => collect_event_matches(event, query, &mut matches)?,
        _ => {}
    }
    Ok(matches.into_iter().next())
}
