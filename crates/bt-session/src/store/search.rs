//! Canonical session-history search over the durable event log.
//!
//! This is intentionally exact-text search, not memory or retrieval. It returns
//! stable event/turn/tool references so callers can inspect the canonical record.

use super::{SqliteSessionStore, VisibleRelatedMessage, storage_error, to_sql_conversion};
use bt_core::{
    BelltowerError, BranchId, EventEnvelope, EventPayload, Message, MessagePart, Result, Role,
    SessionId, SessionSearchMatch, SessionSearchMatchKind, ToolCallId,
};
use bt_core::{
    RelatedSessionDeliveryMode, RelatedSessionMessageDirection, RelatedSessionMessageStatus,
};
use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, params, params_from_iter};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

mod chat;

const SEARCH_EVENT_KINDS: &[&str] = &[
    "message.appended",
    "session.related_message.recorded",
    "operator.command.recorded",
    "tool.call.requested",
    "tool.operation.recorded",
    "tool.approval.requested",
    "tool.approval.resolved",
    "tool.execution.finished",
    "session.error",
    "plan.updated",
    "branch.summarized",
    "context.compacted",
    "turn.context_manifest.recorded",
    "turn.instructions.recorded",
];
// The shareable journal is narrower than a session's own inspection surface.
// In particular, never forward a provider request, manifest or instruction block.
const TRACE_KINDS: &[&str] = &[
    "message.appended",
    "session.related_message.recorded",
    "tool.call.requested",
    "tool.operation.recorded",
    "tool.approval.requested",
    "tool.approval.resolved",
    "tool.execution.finished",
    "session.error",
    "plan.updated",
];

fn trace_visible(event: &EventEnvelope) -> bool {
    TRACE_KINDS.contains(&event.payload.kind())
        && !matches!(&event.payload, EventPayload::MessageAppended {message} if message.role == Role::System)
}

const DEFAULT_SNIPPET_RADIUS: usize = 96;

impl SqliteSessionStore {
    /// The current branch and the visible prefix of each ancestor form the read scope.
    pub fn branch_message_by_id(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        message_id: bt_core::MessageId,
    ) -> Result<Option<Message>> {
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT m.content_json FROM message_projection m
             JOIN events e ON e.event_id = m.event_id
             WHERE m.session_id = ?1 AND m.branch_id = ?2 AND m.message_id = ?3
               AND (?4 IS NULL OR e.seq_id <= ?4)
             ORDER BY e.seq_id DESC LIMIT 1",
            )
            .map_err(storage_error)?;
        for (source_branch, cutoff) in self
            .branch_lineage_bounds(session_id, branch_id)?
            .into_iter()
            .rev()
        {
            let raw: Option<String> = statement
                .query_row(
                    params![
                        session_id.to_string(),
                        source_branch.to_string(),
                        message_id.to_string(),
                        cutoff
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage_error)?;
            if let Some(raw) = raw {
                return Ok(Some(serde_json::from_str(&raw)?));
            }
        }
        Ok(self
            .selected_related_messages(session_id, branch_id, &HashSet::from([message_id]))?
            .into_iter()
            .find(|record| record.message.context_message_id == message_id)
            .map(|record| record.message.into_history_message()))
    }

    /// Resolve a portable visibility event only within the history the branch inherited.
    pub fn visible_event_seq(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        event_id: bt_core::EventId,
    ) -> Result<Option<i64>> {
        let located = self
            .connection
            .query_row(
                "SELECT branch_id, seq_id FROM events WHERE session_id = ?1 AND event_id = ?2",
                params![session_id.to_string(), event_id.to_string()],
                |row| {
                    let source = row
                        .get::<_, String>(0)?
                        .parse::<BranchId>()
                        .map_err(to_sql_conversion)?;
                    Ok((source, row.get::<_, i64>(1)?))
                },
            )
            .optional()
            .map_err(storage_error)?;
        let Some((source, seq)) = located else {
            return Ok(None);
        };
        let visible = self
            .branch_lineage_bounds(session_id, branch_id)?
            .into_iter()
            .any(|(branch, end)| branch == source && end.is_none_or(|end| seq <= end));
        Ok(visible.then_some(seq))
    }

    pub fn visible_related_messages(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<Vec<VisibleRelatedMessage>> {
        let (scope, params) = self.search_scope(session_id, Some(branch_id))?;
        self.visible_receipts_in_scope(&scope, &params)
    }

    /// A current mailbox status cannot tell us whether the claim was visible
    /// at a fork. Read only the selected receipts and their resolution events,
    /// then apply the same cutoffs and visibility rules as history search.
    pub fn selected_related_messages(
        &self,
        session: SessionId,
        branch: BranchId,
        ids: &HashSet<bt_core::MessageId>,
    ) -> Result<Vec<VisibleRelatedMessage>> {
        let (scope, mut params) = self.search_scope(session, Some(branch))?;
        // Parameter 1 in search_scope is the session. Keep one parameter for
        // the entire set of IDs, even for requests larger than SQLite's bind limit.
        let scope = format!("{scope} AND seq_id IN (
            WITH selected AS MATERIALIZED (
                SELECT message_id, source_seq FROM related_session_message_projection
                WHERE session_id = ?1 AND direction = 'received'
                  AND json_extract(message_json, '$.context_message_id') IN (SELECT value FROM json_each(?))
            )
            SELECT source_seq FROM selected
            UNION ALL
            SELECT seq_id FROM events INDEXED BY idx_related_resolution_id
            WHERE session_id = ?1 AND event_kind = 'session.related_message.resolved'
              AND CAST(json_extract(event_json, '$.payload.RelatedSessionMessageResolved.message_id') AS TEXT)
                  IN (SELECT message_id FROM selected)
        )");
        params.push(serde_json::to_string(ids)?.into());
        self.visible_receipts_in_scope(&scope, &params)
    }

    fn visible_receipts_in_scope(
        &self,
        scope: &str,
        params: &[SqlValue],
    ) -> Result<Vec<VisibleRelatedMessage>> {
        let sql = format!(
            "SELECT event_json, seq_id FROM events WHERE {scope}
             AND event_kind IN ('session.related_message.recorded', 'session.related_message.resolved')
             ORDER BY seq_id"
        );
        let mut statement = self.connection.prepare(&sql).map_err(storage_error)?;
        let events = statement
            .query_map(params_from_iter(params), parse_search_event)
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        Ok(visible_receipts(&events))
    }

    /// Open an event that could be returned by history search in this branch.
    pub fn branch_search_event(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        event_id: bt_core::EventId,
    ) -> Result<Option<EventEnvelope>> {
        if self
            .visible_event_seq(session_id, branch_id, event_id)?
            .is_none()
        {
            return Ok(None);
        }
        let Some(event) = self.load_event(session_id, event_id)? else {
            return Ok(None);
        };
        if !SEARCH_EVENT_KINDS.contains(&event.payload.kind()) {
            return Ok(None);
        }
        if matches!(
            event.payload,
            EventPayload::RelatedSessionMessageRecorded { .. }
        ) && !self
            .visible_related_messages(session_id, branch_id)?
            .iter()
            .any(|receipt| receipt.source_event_id == event_id)
        {
            return Ok(None);
        }
        Ok(Some(event))
    }

    /// Use the same fork cutoffs and mailbox visibility as search. The cursor
    /// advances across filtered records too, even if the entire page was hidden.
    pub fn branch_trace_page(
        &self,
        session: SessionId,
        branch: BranchId,
        before: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<EventEnvelope>, Option<i64>)> {
        let (scope, mut args) = self.search_scope(session, Some(branch))?;
        let kinds = vec!["?"; TRACE_KINDS.len()].join(",");
        args.extend(TRACE_KINDS.iter().map(|s| SqlValue::from((*s).to_owned())));
        args.push(SqlValue::from(before.unwrap_or(i64::MAX)));
        args.push(SqlValue::from(limit as i64 + 1));
        let mut rows = self
            .connection
            .prepare(&format!(
                "SELECT event_json, seq_id FROM events INDEXED BY idx_events_session_seq
             WHERE {scope} AND event_kind IN ({kinds}) AND seq_id < ? ORDER BY seq_id DESC LIMIT ?"
            ))
            .map_err(storage_error)?
            .query_map(params_from_iter(args), parse_search_event)
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        let mut cursor = None;
        if rows.len() > limit {
            rows.pop();
            cursor = rows.last().and_then(|e| e.seq_id);
        }
        rows.retain(trace_visible);
        if rows.iter().any(|e| {
            matches!(
                &e.payload,
                EventPayload::RelatedSessionMessageRecorded { .. }
            )
        }) {
            let receipts = self.visible_related_messages(session, branch)?;
            rows.retain(|e| {
                !matches!(
                    &e.payload,
                    EventPayload::RelatedSessionMessageRecorded { .. }
                ) || receipts.iter().any(|r| r.source_event_id == e.event_id)
            });
        }
        rows.reverse();
        Ok((rows, cursor))
    }

    pub fn trace_event(
        &self,
        session: SessionId,
        branch: BranchId,
        id: bt_core::EventId,
    ) -> Result<Option<EventEnvelope>> {
        Ok(self
            .branch_search_event(session, branch, id)?
            .filter(trace_visible))
    }

    pub fn search_session_history(
        &self,
        session_id: SessionId,
        branch_id: Option<BranchId>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SessionSearchMatch>> {
        self.search_history(session_id, branch_id, query, limit, false)
    }

    pub fn search_agent_trace(
        &self,
        session: SessionId,
        branch: Option<BranchId>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SessionSearchMatch>> {
        self.search_history(session, branch, query, limit, true)
    }

    fn search_history(
        &self,
        session_id: SessionId,
        branch_id: Option<BranchId>,
        query: &str,
        limit: usize,
        trace: bool,
    ) -> Result<Vec<SessionSearchMatch>> {
        let needle = query.trim();
        if needle.is_empty() {
            return Err(BelltowerError::InvalidState(
                "session search query must not be empty".to_owned(),
            ));
        }
        let limit = limit.max(1);
        let snapshot = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let (scope, mut params) = self.search_scope(session_id, branch_id)?;
        let visible_receipts: HashSet<_> = self
            .visible_receipts_in_scope(&scope, &params)?
            .into_iter()
            .map(|r| r.source_event_id)
            .collect();
        let allowed = if trace {
            TRACE_KINDS
        } else {
            SEARCH_EVENT_KINDS
        };
        let kinds = vec!["?"; allowed.len()].join(", ");
        params.extend(
            allowed
                .iter()
                .map(|kind| SqlValue::from((*kind).to_owned())),
        );
        // Walk in journal order so SQLite can stop at the limit without sorting event bodies.
        let sql = format!(
            "SELECT event_json, seq_id FROM events INDEXED BY idx_events_session_seq
             WHERE {scope} AND event_kind IN ({kinds}) ORDER BY seq_id"
        );
        let mut statement = self.connection.prepare(&sql).map_err(storage_error)?;
        let rows = statement
            .query_map(params_from_iter(params), parse_search_event)
            .map_err(storage_error)?;
        let mut matches = Vec::new();
        for row in rows {
            let event = row.map_err(storage_error)?;
            if trace && !trace_visible(&event) {
                continue;
            }
            if let EventPayload::RelatedSessionMessageRecorded { message, .. } = &event.payload {
                if visible_receipts.contains(&event.event_id) {
                    push_if_matches(
                        &event,
                        SessionSearchMatchKind::Message,
                        "message.text",
                        &message.text,
                        needle,
                        SearchMetadata::text_part(Role::User, 0),
                        &mut matches,
                    );
                }
            } else {
                collect_event_matches(&event, needle, &mut matches)?;
            }
            if matches.len() >= limit {
                matches.truncate(limit);
                break;
            }
        }
        drop(statement);
        snapshot.commit().map_err(storage_error)?;
        Ok(matches)
    }

    fn search_scope(
        &self,
        session_id: SessionId,
        branch_id: Option<BranchId>,
    ) -> Result<(String, Vec<SqlValue>)> {
        let mut params = vec![SqlValue::from(session_id.to_string())];
        let mut scope = String::from("session_id = ?");
        if let Some(branch_id) = branch_id {
            let mut clauses = Vec::new();
            for (source, end) in self.branch_lineage_bounds(session_id, branch_id)? {
                params.push(SqlValue::from(source.to_string()));
                if let Some(end) = end {
                    params.push(SqlValue::from(end));
                    clauses.push("(branch_id = ? AND seq_id <= ?)");
                } else {
                    clauses.push("branch_id = ?");
                }
            }
            scope.push_str(&format!(" AND ({})", clauses.join(" OR ")));
        }
        Ok((scope, params))
    }
}

/// Apply only resolutions inside the same lineage cutoff as their receipt.
fn visible_receipts(events: &[EventEnvelope]) -> Vec<VisibleRelatedMessage> {
    let mut resolutions = HashMap::new();
    for event in events {
        if let EventPayload::RelatedSessionMessageResolved {
            message_id,
            status,
            resulting_turn_id,
            ..
        } = &event.payload
        {
            resolutions.insert(
                (event.branch_id, *message_id),
                (status, event, *resulting_turn_id),
            );
        }
    }
    events
        .iter()
        .filter_map(|event| {
            let EventPayload::RelatedSessionMessageRecorded {
                direction: RelatedSessionMessageDirection::Received,
                message,
                ..
            } = &event.payload
            else {
                return None;
            };
            if message.destination_session_id != event.session_id
                || message.destination_branch_id != event.branch_id
            {
                return None;
            }
            let (visibility, resulting_turn_id) = match resolutions
                .get(&(event.branch_id, message.message_id))
            {
                Some((RelatedSessionMessageStatus::Claimed, claim, turn)) => {
                    let first_visible = match message.delivery_mode {
                        RelatedSessionDeliveryMode::Notify => event,
                        RelatedSessionDeliveryMode::Wake => *claim,
                    };
                    (first_visible, *turn)
                }
                Some((
                    RelatedSessionMessageStatus::Dropped | RelatedSessionMessageStatus::Pending,
                    _,
                    _,
                )) => return None,
                _ if message.delivery_mode == RelatedSessionDeliveryMode::Notify => (event, None),
                _ => return None,
            };
            Some(VisibleRelatedMessage {
                message: message.clone(),
                source_seq_id: event.seq_id?,
                source_event_id: event.event_id,
                visible_seq_id: visibility.seq_id?,
                visible_event_id: visibility.event_id,
                resulting_turn_id,
            })
        })
        .collect()
}

fn parse_search_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventEnvelope> {
    let raw: String = row.get(0)?;
    let seq_id: i64 = row.get(1)?;
    let mut event: EventEnvelope = serde_json::from_str(&raw).map_err(to_sql_conversion)?;
    event.seq_id = Some(seq_id);
    Ok(event)
}

fn collect_event_matches(
    event: &EventEnvelope,
    query: &str,
    matches: &mut Vec<SessionSearchMatch>,
) -> Result<()> {
    match &event.payload {
        EventPayload::MessageAppended { message } => {
            collect_message_matches(event, message, query, matches)
        }
        EventPayload::OperatorCommandRecorded {
            command_type,
            raw_input,
            output,
            ..
        } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::OperatorCommand,
                "raw_input",
                raw_input,
                query,
                SearchMetadata::default().command_type(command_type.clone()),
                matches,
            );
            push_if_matches(
                event,
                SessionSearchMatchKind::OperatorCommand,
                "output",
                output,
                query,
                SearchMetadata::default().command_type(command_type.clone()),
                matches,
            );
        }
        EventPayload::ToolCallRequested {
            call_id,
            tool_name,
            arguments,
        } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "tool_name",
                tool_name,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            );
            push_json_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "arguments",
                arguments,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            )?;
        }
        EventPayload::ToolOperationRecorded {
            call_id,
            tool_name,
            operation,
        } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "tool_name",
                tool_name,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            );
            push_json_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "operation",
                &serde_json::to_value(operation)?,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            )?;
        }
        EventPayload::ToolApprovalRequested {
            call_id,
            tool_name,
            snapshot,
        } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "tool_name",
                tool_name,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            );
            push_json_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "approval_snapshot",
                &serde_json::to_value(snapshot)?,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            )?;
        }
        EventPayload::ToolApprovalResolved {
            call_id,
            tool_name,
            request_fingerprint,
            resolution,
            decision,
        } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "tool_name",
                tool_name,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            );
            push_json_if_matches(
                event,
                SessionSearchMatchKind::ToolCall,
                "approval",
                &serde_json::json!({
                    "request_fingerprint": request_fingerprint,
                    "resolution": resolution,
                    "decision": decision,
                }),
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            )?;
        }
        EventPayload::ToolExecutionFinished {
            call_id,
            tool_name,
            result,
        } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::ToolResult,
                "tool_name",
                tool_name,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            );
            push_json_if_matches(
                event,
                SessionSearchMatchKind::ToolResult,
                "result",
                &serde_json::to_value(result)?,
                query,
                SearchMetadata::default().tool(call_id.clone(), tool_name.clone()),
                matches,
            )?;
        }
        EventPayload::SessionError { code, message, .. } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::SessionError,
                "code",
                code,
                query,
                SearchMetadata::default(),
                matches,
            );
            push_if_matches(
                event,
                SessionSearchMatchKind::SessionError,
                "message",
                message,
                query,
                SearchMetadata::default(),
                matches,
            );
        }
        EventPayload::PlanUpdated { items } => push_json_if_matches(
            event,
            SessionSearchMatchKind::Plan,
            "items",
            &serde_json::to_value(items)?,
            query,
            SearchMetadata::default(),
            matches,
        )?,
        EventPayload::BranchSummarized { summary, .. } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::Context,
                "branch_summary",
                summary,
                query,
                SearchMetadata::default(),
                matches,
            );
        }
        EventPayload::ContextCompacted { summary, .. } => {
            push_if_matches(
                event,
                SessionSearchMatchKind::Context,
                "compaction_summary",
                summary,
                query,
                SearchMetadata::default(),
                matches,
            );
        }
        EventPayload::TurnContextManifestRecorded { manifest } => push_json_if_matches(
            event,
            SessionSearchMatchKind::Context,
            "context_manifest",
            &serde_json::to_value(manifest)?,
            query,
            SearchMetadata::default(),
            matches,
        )?,
        EventPayload::TurnInstructionProvenanceRecorded { provenance } => push_json_if_matches(
            event,
            SessionSearchMatchKind::Context,
            "instruction_provenance",
            &serde_json::to_value(provenance)?,
            query,
            SearchMetadata::default(),
            matches,
        )?,
        _ => {}
    }
    Ok(())
}

fn collect_message_matches(
    event: &EventEnvelope,
    message: &Message,
    query: &str,
    matches: &mut Vec<SessionSearchMatch>,
) {
    for (index, part) in message.parts.iter().enumerate() {
        match part {
            MessagePart::Text { text } => push_if_matches(
                event,
                SessionSearchMatchKind::Message,
                &format!("message.parts[{index}].text"),
                text,
                query,
                SearchMetadata::text_part(message.role.clone(), index),
                matches,
            ),
            MessagePart::Reasoning {
                text: Some(text),
                redacted: false,
                summary,
                ..
            } => {
                let kind = if *summary {
                    "reasoning_summary"
                } else {
                    "reasoning"
                };
                push_if_matches(
                    event,
                    SessionSearchMatchKind::Message,
                    &format!("message.parts[{index}].{kind}"),
                    text,
                    query,
                    SearchMetadata::text_part(message.role.clone(), index),
                    matches,
                )
            }
            MessagePart::Refusal {
                text: Some(text), ..
            } => push_if_matches(
                event,
                SessionSearchMatchKind::Message,
                &format!("message.parts[{index}].refusal"),
                text,
                query,
                SearchMetadata::text_part(message.role.clone(), index),
                matches,
            ),
            MessagePart::ToolCall { call } => {
                push_if_matches(
                    event,
                    SessionSearchMatchKind::ToolCall,
                    &format!("message.parts[{index}].tool_name"),
                    &call.tool_name,
                    query,
                    SearchMetadata::message_part(message.role.clone(), index).tool(
                        ToolCallId::new(call.call_id.clone()),
                        call.tool_name.clone(),
                    ),
                    matches,
                );
                if let Ok(arguments) = serde_json::to_string(&call.arguments) {
                    push_if_matches(
                        event,
                        SessionSearchMatchKind::ToolCall,
                        &format!("message.parts[{index}].arguments"),
                        &arguments,
                        query,
                        SearchMetadata::message_part(message.role.clone(), index).tool(
                            ToolCallId::new(call.call_id.clone()),
                            call.tool_name.clone(),
                        ),
                        matches,
                    );
                }
            }
            MessagePart::ToolResult { result } => {
                if let Ok(value) = serde_json::to_value(result)
                    && let Ok(rendered) = serde_json::to_string(&value)
                {
                    push_if_matches(
                        event,
                        SessionSearchMatchKind::ToolResult,
                        &format!("message.parts[{index}].result"),
                        &rendered,
                        query,
                        SearchMetadata::message_part(message.role.clone(), index)
                            .tool(result.call_id.clone(), result.tool_name.clone()),
                        matches,
                    );
                }
            }
            MessagePart::Structured { value, .. } => {
                if let Ok(rendered) = serde_json::to_string(value) {
                    push_if_matches(
                        event,
                        SessionSearchMatchKind::Message,
                        &format!("message.parts[{index}].structured"),
                        &rendered,
                        query,
                        SearchMetadata::message_part(message.role.clone(), index),
                        matches,
                    );
                }
            }
            _ => {}
        }
    }
}

fn push_json_if_matches(
    event: &EventEnvelope,
    kind: SessionSearchMatchKind,
    field: &str,
    value: &Value,
    query: &str,
    metadata: SearchMetadata,
    matches: &mut Vec<SessionSearchMatch>,
) -> Result<()> {
    push_if_matches(
        event,
        kind,
        field,
        &serde_json::to_string(value)?,
        query,
        metadata,
        matches,
    );
    Ok(())
}

fn push_if_matches(
    event: &EventEnvelope,
    kind: SessionSearchMatchKind,
    field: &str,
    haystack: &str,
    query: &str,
    metadata: SearchMetadata,
    matches: &mut Vec<SessionSearchMatch>,
) {
    let Some((snippet, byte_start)) = snippet_for_match(haystack, query) else {
        return;
    };
    matches.push(SessionSearchMatch {
        session_id: event.session_id,
        branch_id: event.branch_id,
        turn_id: event.turn_id,
        seq_id: event.seq_id.unwrap_or_default(),
        event_id: event.event_id,
        occurred_at: event.occurred_at,
        kind,
        message_id: match &event.payload {
            EventPayload::MessageAppended { message } => Some(message.message_id),
            EventPayload::RelatedSessionMessageRecorded { message, .. } => {
                Some(message.context_message_id)
            }
            _ => None,
        },
        part_index: metadata.part_index,
        offset: metadata
            .text_part
            .then(|| haystack[..byte_start].chars().count()),
        matched_field: field.to_owned(),
        snippet,
        role: metadata.role,
        tool_call_id: metadata.tool_call_id,
        tool_name: metadata.tool_name,
        command_type: metadata.command_type,
    });
}

fn snippet_for_match(haystack: &str, query: &str) -> Option<(String, usize)> {
    let lower_haystack = haystack.to_lowercase();
    let lower_query = query.to_lowercase();
    let start = lower_haystack.find(&lower_query)?;
    let end = start + lower_query.len();
    // Lowercase can change byte length (for example, İ). Translate the match
    // back to the original text before choosing a human-readable excerpt.
    let (start, end) = if haystack.is_ascii() {
        (start, end)
    } else {
        let mut folded = 0;
        let mut first = None;
        let mut last = haystack.len();
        for (position, ch) in haystack.char_indices() {
            folded += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            if folded > start && first.is_none() {
                first = Some(position);
            }
            if folded >= end {
                last = position + ch.len_utf8();
                break;
            }
        }
        (first.unwrap_or(0), last)
    };
    let byte_start = floor_char_boundary(haystack, start.saturating_sub(DEFAULT_SNIPPET_RADIUS));
    let byte_end = ceil_char_boundary(haystack, (end + DEFAULT_SNIPPET_RADIUS).min(haystack.len()));
    let prefix = if byte_start > 0 { "..." } else { "" };
    let suffix = if byte_end < haystack.len() { "..." } else { "" };
    let snippet = haystack[byte_start..byte_end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some((format!("{prefix}{snippet}{suffix}"), byte_start))
}

fn floor_char_boundary(value: &str, mut index: usize) -> usize {
    while index > 0 && !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(value: &str, mut index: usize) -> usize {
    while index < value.len() && !value.is_char_boundary(index) {
        index += 1;
    }
    index
}

#[derive(Default)]
struct SearchMetadata {
    text_part: bool,
    part_index: Option<usize>,
    role: Option<Role>,
    tool_call_id: Option<ToolCallId>,
    tool_name: Option<String>,
    command_type: Option<String>,
}

impl SearchMetadata {
    fn message_part(role: Role, index: usize) -> Self {
        Self {
            role: Some(role),
            part_index: Some(index),
            ..Self::default()
        }
    }

    fn text_part(role: Role, index: usize) -> Self {
        Self {
            text_part: true,
            ..Self::message_part(role, index)
        }
    }

    fn role(mut self, role: Role) -> Self {
        self.role = Some(role);
        self
    }

    fn tool(mut self, call_id: ToolCallId, tool_name: String) -> Self {
        self.tool_call_id = Some(call_id);
        self.tool_name = Some(tool_name);
        self
    }

    fn command_type(mut self, command_type: String) -> Self {
        self.command_type = Some(command_type);
        self
    }
}
