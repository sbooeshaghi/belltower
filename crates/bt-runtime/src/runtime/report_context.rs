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
    receipt: RelatedSessionMessageId,
    reply_to: Option<RelatedSessionMessageId>,
    request_event: EventId,
    text: String,
}

#[derive(Default)]
pub(super) struct FinalReportProjection {
    receipts: HashMap<MessageId, ReportReceipt>,
}

impl BelltowerRuntime {
    pub(crate) fn project_final_reports(
        &self,
        session: SessionId,
        branch: BranchId,
        messages: &mut [Message],
    ) -> Result<()> {
        let reports = self.final_report_projection(session, branch, messages.iter())?;
        reports.render(messages.iter_mut());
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
        let mut receipts = HashMap::new();
        for visible in store.visible_related_messages(session, branch)? {
            let message = visible.message;
            if message.kind != RelatedSessionMessageKind::Result
                || !candidates.contains(&message.context_message_id)
            {
                continue;
            }
            let (Some(turn), Some(report)) =
                (message.caused_by_turn_id, store.final_report(&message)?)
            else {
                continue;
            };
            receipts.insert(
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
                    receipt: message.message_id,
                    reply_to: message.in_reply_to,
                    request_event: report.request_event_id,
                    text: message.text,
                },
            );
        }
        Ok(FinalReportProjection { receipts })
    }
}

impl FinalReportProjection {
    /// Select an occurrence in the current window. Prefer an ordinary mail message over
    /// a tool result because compaction may shorten tool results to previews. Among
    /// mail messages, prefer the newest so suffix retention keeps the report body.
    pub(super) fn render<'a>(&self, messages: impl IntoIterator<Item = &'a mut Message>) {
        if self.receipts.is_empty() {
            return;
        }

        let messages = messages.into_iter().collect::<Vec<_>>();
        let mut carriers = HashMap::new();
        for message in &messages {
            if message.role == Role::User
                && let Some(receipt) = self.receipts.get(&message.message_id)
                && matches!(message.parts.first(), Some(MessagePart::Text { .. }))
            {
                carriers.insert(receipt.key, (receipt.receipt, true));
            }
        }
        let mut emitted = HashSet::new();
        for message in messages {
            if message.role == Role::User
                && let Some(receipt) = self.receipts.get(&message.message_id)
                && let Some(MessagePart::Text { text }) = message.parts.first_mut()
            {
                let (carrier, _) = carriers[&receipt.key];
                let body = if carrier == receipt.receipt && emitted.insert(receipt.key) {
                    receipt.text.clone()
                } else {
                    receipt.reference(carrier)
                };
                let assignment = receipt
                    .reply_to
                    .map_or_else(|| "unknown".into(), |id| id.to_string());
                *text = format!(
                    "[Final report {} from session {}. Receipt {} answers assignment {} (event {}). Inspect message {} for the original.]\n{}",
                    receipt.key.final_message,
                    receipt.key.source,
                    receipt.receipt,
                    assignment,
                    receipt.request_event,
                    message.message_id,
                    body,
                );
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
                let Some(receipt) = self.receipts.get(&id) else {
                    continue;
                };
                let (carrier, has_mail_message) = *carriers
                    .entry(receipt.key)
                    .or_insert((receipt.receipt, false));
                row["message"]["text"] = if !has_mail_message && emitted.insert(receipt.key) {
                    Value::String(receipt.text.clone())
                } else {
                    Value::String(receipt.reference(carrier))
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

impl ReportReceipt {
    fn reference(&self, carrier: RelatedSessionMessageId) -> String {
        format!(
            "Shared final report {}. Its text appears with receipt {} in this request.",
            self.key.final_message, carrier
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
                    receipt: RelatedSessionMessageId::new(),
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
        projection.render(messages.iter_mut());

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

        let mut tool_only = vec![messages[1].clone()];
        projection.render(tool_only.iter_mut());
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
        projection.render(messages.iter_mut());
        assert_eq!(
            body_count(&messages[..1]),
            1,
            "a surviving receipt restores the body"
        );
        assert_eq!(body_count(&messages), 2);
    }
}
