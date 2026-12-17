use super::*;
use bt_core::{EventId, MessageId};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct ReportKey {
    source: SessionId,
    source_branch: BranchId,
    turn: TurnId,
    destination: SessionId,
    destination_branch: BranchId,
    final_message: MessageId,
}

struct ReportReceipt {
    key: ReportKey,
    reply_to: Option<RelatedSessionMessageId>,
    request_event: EventId,
    text: String,
}

#[derive(Default)]
pub(super) struct FinalReportProjection {
    pub(super) inputs: bt_context::ContextInputs,
    receipts: HashMap<MessageId, ReportReceipt>,
    updates: HashMap<MessageId, (SessionId, RelatedSessionMessageKind, String)>,
}

impl BelltowerRuntime {
    pub(crate) fn project_final_reports(
        &self,
        session: SessionId,
        branch: BranchId,
        context: &ContextAssembler,
        provider: &str,
        request: &mut bt_core::CompletionRequest,
    ) -> Result<()> {
        let reports = self.final_report_projection(session, branch, request.messages.iter())?;
        if !reports.inputs.evidence.is_empty() {
            let context = context.clone().with_inputs(reports.inputs.clone());
            reports.project(
                &context,
                provider,
                &request.model,
                request.system_prompt.as_deref(),
                &request.tools,
                &mut request.messages,
            );
        }
        Ok(())
    }

    pub(super) fn final_report_projection<'a>(
        &self,
        session: SessionId,
        branch: BranchId,
        messages: impl IntoIterator<Item = &'a Message>,
    ) -> Result<FinalReportProjection> {
        let mut candidates = HashSet::new();
        for message in messages {
            if message.role == Role::User {
                candidates.insert(message.message_id);
            }
            candidates.extend(
                message
                    .parts
                    .iter()
                    .filter_map(mailbox_rows)
                    .flatten()
                    .filter_map(receipt_id),
            );
        }
        if candidates.is_empty() {
            return Ok(FinalReportProjection::default());
        }

        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::Storage("store lock poisoned".into()))?;
        let mut projection = FinalReportProjection::default();
        let current = store.active_turn_claim(session)?;
        projection.inputs.active = store.active_input_ids(session, branch)?;
        for visible in store.visible_related_messages(session, branch)? {
            let message = visible.message;
            let id = message.context_message_id;
            if !candidates.contains(&id) {
                continue;
            }
            if message.requests_reply() {
                projection.inputs.assignments.insert(id);
                if visible
                    .resulting_turn_id
                    .is_some_and(|turn| current == Some((branch, turn)))
                {
                    projection.inputs.active.insert(id);
                }
                continue;
            }
            projection.inputs.evidence.insert(id);
            let report = if message.kind == RelatedSessionMessageKind::Result {
                store.final_report(&message)?
            } else {
                None
            };
            let (Some(turn), Some(report)) = (message.caused_by_turn_id, report) else {
                projection
                    .updates
                    .insert(id, (message.source_session_id, message.kind, message.text));
                continue;
            };
            projection.receipts.insert(
                message.context_message_id,
                ReportReceipt {
                    key: ReportKey {
                        source: message.source_session_id,
                        source_branch: message.source_branch_id,
                        turn,
                        destination: message.destination_session_id,
                        destination_branch: message.destination_branch_id,
                        final_message: report.message_id,
                    },
                    reply_to: message.in_reply_to,
                    request_event: report.request_event_id,
                    text: message.text,
                },
            );
        }
        Ok(projection)
    }
}

impl FinalReportProjection {
    pub(super) fn project(
        &self,
        context: &ContextAssembler,
        provider: &str,
        model: &str,
        system: Option<&str>,
        tools: &[ToolSpec],
        messages: &mut [Message],
    ) {
        if self.inputs.evidence.is_empty() {
            return;
        }
        // Account for the mailbox envelope and source references in the
        // last tool result without first charging the unbounded report bodies.
        if messages
            .iter()
            .rev()
            .take_while(|m| m.role != Role::Assistant)
            .any(|m| m.parts.iter().any(|part| mailbox_rows(part).is_some()))
        {
            self.render(messages, 0);
        }
        let budget = context.report_budget(provider, model, system, tools, messages);
        self.render(messages, budget);
    }

    /// Select an occurrence in the current window. Prefer an ordinary mail message over
    /// a tool result because compaction may shorten tool results to previews. Among
    /// mail messages, prefer the newest so suffix retention keeps the report body.
    fn render(&self, messages: &mut [Message], budget: u64) {
        // Repeated list_agents and wait_agent snapshots are views of the same
        // mail. They must not dilute the share of every other report.
        #[derive(Clone, Copy, Eq, PartialEq, Hash)]
        enum Body {
            Final(ReportKey),
            Update(MessageId),
        }
        let body = |id| {
            self.receipts
                .get(&id)
                .map(|r| Body::Final(r.key))
                .or_else(|| self.updates.contains_key(&id).then_some(Body::Update(id)))
        };
        let mut carriers = HashMap::new();
        for message in messages.iter() {
            if message.role == Role::User
                && let Some(key) = body(message.message_id)
                && matches!(message.parts.first(), Some(MessagePart::Text { .. }))
            {
                carriers.insert(key, message.message_id);
            }
            for key in message
                .parts
                .iter()
                .filter_map(mailbox_rows)
                .flatten()
                .filter_map(receipt_id)
                .filter_map(body)
            {
                carriers.entry(key).or_insert(message.message_id);
            }
        }
        let Some(share) = budget.checked_div(carriers.len() as u64) else {
            return;
        };
        let mut claim =
            |key, owner| carriers.get(&key) == Some(&owner) && carriers.remove(&key).is_some();
        for message in messages {
            let id = message.message_id;
            if let Some((source, kind, original)) = self.updates.get(&id)
                && let Some(MessagePart::Text { text }) = message.parts.first_mut()
                && claim(Body::Update(id), id)
            {
                let header = if share < 60 {
                    format!("[Agent {kind:?}. Inspect message {id}.]")
                } else {
                    format!(
                        "[Agent {kind:?} from session {source}. Inspect message {id} for the original.]"
                    )
                };
                *text = excerpt(&header, original, share);
            }
            if message.role == Role::User
                && let Some(receipt) = self.receipts.get(&message.message_id)
                && let Some(MessagePart::Text { text }) = message.parts.first_mut()
            {
                let assignment = receipt
                    .reply_to
                    .map_or_else(|| "unknown".into(), |id| id.to_string());
                let link = format!("assignment {assignment}, event {}", receipt.request_event);
                let primary = claim(Body::Final(receipt.key), id);
                let header = if share < 100 {
                    format!("[Agent report. Inspect message {id}.]")
                } else if primary {
                    format!(
                        "[Final report {} from session {}. Inspect message {id}.]",
                        receipt.key.final_message, receipt.key.source
                    )
                } else {
                    format!(
                        "[Shared final report {}. Inspect message {id}.]",
                        receipt.key.final_message
                    )
                };
                let footer = if share < 100 {
                    String::new()
                } else {
                    format!("\n[{link}]")
                };
                *text = excerpt(
                    &header,
                    if primary { &receipt.text } else { "" },
                    share.saturating_sub(footer.len().div_ceil(4) as u64),
                );
                text.push_str(&footer);
            }
            for row in message
                .parts
                .iter_mut()
                .filter_map(mailbox_rows_mut)
                .flatten()
            {
                let Some(id) = receipt_id(row) else {
                    continue;
                };
                if let Some((_, _, original)) = self.updates.get(&id) {
                    row["message"]["text"] = if claim(Body::Update(id), message.message_id) {
                        Value::String(excerpt("", original, share))
                    } else {
                        Value::String("[See inspect_message_id]".into())
                    };
                    row["inspect_message_id"] = serde_json::json!(id);
                    continue;
                }
                let Some(receipt) = self.receipts.get(&id) else {
                    continue;
                };
                row["message"]["text"] = if claim(Body::Final(receipt.key), message.message_id) {
                    Value::String(excerpt("", &receipt.text, share))
                } else {
                    Value::String(receipt.reference(id))
                };
                row["final_report"] = serde_json::json!({
                    "message_id": receipt.key.final_message,
                    "request_event_id": receipt.request_event,
                    "inspect_message_id": id,
                });
            }
        }
    }
}

/// The full evidence remains available by recipient-side message ID. No
/// truncation of a UTF-8 code point, even in a report from a scientific tool.
fn excerpt(header: &str, body: &str, tokens: u64) -> String {
    let mut text = if header.is_empty() {
        String::new()
    } else {
        format!("{header}\n")
    };
    let room = (tokens.saturating_sub(8) as usize)
        .saturating_mul(4)
        .saturating_sub(text.len());
    if body.len() <= room {
        text.push_str(body);
    } else if room >= "… [excerpt]".len() {
        let marker = "… [excerpt]";
        let end = body.floor_char_boundary(room.saturating_sub(marker.len()));
        text.push_str(&body[..end]);
        text.push_str(marker);
    }
    text
}

impl ReportReceipt {
    fn reference(&self, id: MessageId) -> String {
        format!(
            "Shared final report {}. Inspect message {id} for the original.",
            self.key.final_message
        )
    }
}

fn mailbox_rows(part: &MessagePart) -> Option<&Vec<Value>> {
    let MessagePart::ToolResult { result } = part else {
        return None;
    };
    if matches!(result.tool_name.as_str(), "list_agents" | "wait_agent") {
        return result.output.get("messages")?.as_array();
    }
    None
}

fn mailbox_rows_mut(part: &mut MessagePart) -> Option<&mut Vec<Value>> {
    let MessagePart::ToolResult { result } = part else {
        return None;
    };
    if matches!(result.tool_name.as_str(), "list_agents" | "wait_agent") {
        return result.output.get_mut("messages")?.as_array_mut();
    }
    None
}

fn receipt_id(row: &Value) -> Option<MessageId> {
    if row.get("direction")?.as_str()? != "received" {
        return None;
    }
    row.get("message")?
        .get("context_message_id")?
        .as_str()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REPORT: &str = "A report with exact\nUnicode: λ🦉.";

    #[test]
    fn many_reports_share_one_budget_and_preserve_their_source() {
        let mut reports = FinalReportProjection::default();
        let mut messages = Vec::new();
        let body = "result λ 🦉".repeat(5000);
        for _ in 0..8 {
            let m = Message::text(Role::User, body.clone());
            reports.inputs.evidence.insert(m.message_id);
            reports.updates.insert(
                m.message_id,
                (
                    SessionId::new(),
                    RelatedSessionMessageKind::Progress,
                    body.clone(),
                ),
            );
            messages.push(m);
        }
        reports.render(&mut messages, 2048);
        assert!(bt_context::estimate_messages_tokens(&messages) <= 2048);
        for m in &messages {
            let text = m.text_parts().next().unwrap();
            assert!(text.contains("result λ 🦉"));
            assert!(text.contains("[excerpt]"));
            assert!(text.contains(&m.message_id.to_string()));
            assert_eq!(reports.updates[&m.message_id].2, body);
        }
        let once = messages.clone();
        reports.render(&mut messages, 2048);
        assert_eq!(messages, once);
    }

    #[test]
    fn repeated_mailbox_pages_do_not_crowd_out_distinct_reports() {
        let mut reports = FinalReportProjection::default();
        let source = SessionId::new();
        let mut messages = Vec::new();
        let mut rows = Vec::new();
        // A long investigation with 126 updates, 87 still in the inline
        // history, and 391 appearances across overlapping mailbox pages.
        for i in 0..126 {
            let body = format!("Observation #{i}. {}", "λ".repeat(400));
            let message = Message::text(Role::User, &body);
            let id = message.message_id;
            reports.updates.insert(
                id,
                (source, RelatedSessionMessageKind::Progress, body.clone()),
            );
            rows.push(json!({"direction":"received", "status":"claimed",
                "message":{"context_message_id":id,"text":body}}));
            if i < 87 {
                messages.push(message);
            }
        }
        let pages: Vec<_> = rows.iter().cycle().take(391).cloned().collect();
        for (page, chunk) in pages.chunks(50).enumerate() {
            messages.push(Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        call_id: ToolCallId::new(format!("list-{page}")),
                        tool_name: "list_agents".into(),
                        is_error: false,
                        output: json!({"messages":chunk}),
                        duration_ms: None,
                        images: Vec::new(),
                    },
                },
            ));
        }
        reports.render(&mut messages, 12_800);
        let check = |window: &[Message]| {
            let rendered = serde_json::to_string(window).unwrap();
            for i in 0..126 {
                assert_eq!(rendered.matches(&format!("Observation #{i}.")).count(), 1);
            }
        };
        check(&messages);
        for m in &messages[..87] {
            assert!(m.text_parts().next().unwrap().contains("Observation #"));
        }
        // Recompute ownership from the surviving window, including after
        // compaction has removed both the inline update and its first page.
        let tail = &mut messages[88..];
        reports.render(tail, 12_800);
        check(tail);
    }

    #[test]
    fn keeps_mailbox_rows_and_promotes_the_surviving_report() {
        let key = ReportKey {
            source: SessionId::new(),
            source_branch: BranchId::new(),
            turn: TurnId::new(),
            destination: SessionId::new(),
            destination_branch: BranchId::new(),
            final_message: MessageId::new(),
        };
        let first = Message::text(Role::User, REPORT);
        let second = Message::text(Role::User, REPORT);
        let independent = Message::text(Role::User, REPORT);
        let mut projection = FinalReportProjection::default();
        for (id, report_key) in [
            (first.message_id, key),
            (second.message_id, key),
            (
                independent.message_id,
                ReportKey {
                    turn: TurnId::new(),
                    ..key
                },
            ),
        ] {
            projection.receipts.insert(
                id,
                ReportReceipt {
                    key: report_key,
                    reply_to: Some(RelatedSessionMessageId::new()),
                    request_event: EventId::new(),
                    text: REPORT.into(),
                },
            );
        }

        let output = json!({
            "next_after_seq_id": 42,
            "messages": [
                {
                    "direction": "received",
                    "status": "claimed",
                    "message": {"context_message_id": first.message_id, "text": REPORT},
                },
                {
                    "direction": "received",
                    "status": "claimed",
                    "message": {"context_message_id": second.message_id, "text": REPORT},
                },
            ],
        });
        let tool = Message::from_part(
            Role::Tool,
            MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    call_id: ToolCallId::new("wait"),
                    tool_name: "wait_agent".into(),
                    is_error: false,
                    output,
                    duration_ms: None,
                    images: Vec::new(),
                },
            },
        );
        let mut messages = vec![first, tool, second, independent];
        projection.render(&mut messages, 4096);

        let body_count = |messages: &[Message]| {
            messages
                .iter()
                .flat_map(Message::text_parts)
                .map(|part| part.matches(REPORT).count())
                .sum::<usize>()
        };
        assert_eq!(body_count(&messages), 2, "independent reports both survive");
        assert_eq!(
            body_count(&messages[..1]),
            0,
            "the latest receipt owns the body"
        );
        let rows = &messages[1].tool_result().unwrap().output;
        assert_eq!(rows["next_after_seq_id"], 42);
        for (status, row) in ["claimed", "claimed"]
            .iter()
            .zip(rows["messages"].as_array().unwrap())
        {
            assert_eq!(row["status"], *status);
            assert_eq!(row["final_report"]["message_id"], json!(key.final_message));
            assert!(!row["message"]["text"].as_str().unwrap().contains(REPORT));
        }
        assert_eq!(rows["messages"].as_array().unwrap().len(), 2);

        let mut tool_only = [messages[1].clone()];
        projection.render(&mut tool_only, 4096);
        let rows = tool_only[0].tool_result().unwrap().output["messages"]
            .as_array()
            .unwrap();
        assert_eq!(rows[0]["message"]["text"], REPORT);
        assert!(
            !rows[1]["message"]["text"]
                .as_str()
                .unwrap()
                .contains(REPORT)
        );

        messages.remove(2);
        projection.render(&mut messages, 4096);
        assert_eq!(
            body_count(&messages[..1]),
            1,
            "a surviving receipt restores the body"
        );
        assert_eq!(body_count(&messages), 2);
    }
}
