//! Presentation labels derived while verifying native journal events.
use bt_core::{
    BranchId, CHAT_DIRECTORY_PREFIX, EventId, MessageId, PortableHash,
    RelatedSessionMessageDirection, Role, SessionId, ToolCallId, TurnId, is_context_maintenance,
};
use bt_session::{PortableEventEnvelope, PortableEventPayload as P};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Serialize)]
struct ChatImage {
    hash: PortableHash,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    requests: Vec<String>,
}

// A missing label cannot be paired. A result without a request ID permits
// only the conservative branch-local match for older records.
#[derive(Serialize)]
struct ToolLabel {
    branch: BranchId,
    #[serde(skip_serializing_if = "Option::is_none")]
    request: Option<String>,
}

#[derive(Default, Serialize)]
pub(super) struct ChatLabels {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    tools: BTreeMap<SessionId, BTreeMap<EventId, ToolLabel>>,
    participants: BTreeMap<SessionId, BTreeMap<String, String>>,
    peers: BTreeMap<EventId, SessionId>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) reports: BTreeMap<EventId, crate::native::ReportLabel>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    images: BTreeMap<SessionId, BTreeMap<String, Vec<ChatImage>>>,
    #[serde(skip)]
    calls: BTreeMap<(SessionId, TurnId, u32), String>,
    #[serde(skip)]
    current_calls: BTreeMap<(SessionId, TurnId), u32>,
    #[serde(skip)]
    replies: BTreeMap<(SessionId, String), (TurnId, u32)>,
    #[serde(skip)]
    image_entries: BTreeMap<(SessionId, BranchId, MessageId), Vec<String>>,
    #[serde(skip)]
    tool_entries: BTreeMap<(SessionId, BranchId, Option<TurnId>, ToolCallId), String>,
    #[serde(skip)]
    user_parts: BTreeMap<(SessionId, String), usize>,
}

impl ChatLabels {
    pub(super) fn reply_models(&self) -> BTreeMap<SessionId, BTreeMap<&str, &str>> {
        let mut labels = BTreeMap::<_, BTreeMap<_, _>>::new();
        for ((session, entry), (turn, call)) in &self.replies {
            if let Some(model) = self.calls.get(&(*session, *turn, *call)) {
                labels
                    .entry(*session)
                    .or_default()
                    .insert(entry.as_str(), model.as_str());
            }
        }
        labels
    }

    pub(super) fn observe(&mut self, event: &PortableEventEnvelope) {
        let session = event.session_id;
        match &event.payload {
            P::TurnStarted { turn_id, model, .. } => {
                self.calls.insert((session, *turn_id, 0), model.clone());
                self.current_calls.insert((session, *turn_id), 0);
            }
            P::CompletionRequested {
                llm_call_ordinal,
                model,
                ..
            }
            | P::CompletionFinished {
                llm_call_ordinal,
                model,
                ..
            } if !is_context_maintenance(*llm_call_ordinal) => {
                if let Some(turn) = event.turn_id {
                    let label = match &event.payload {
                        P::CompletionFinished {
                            serving_provider, ..
                        } => {
                            let model = event
                                .attributes
                                .get(bt_core::RESPONSE_MODEL_ATTRIBUTE)
                                .and_then(Value::as_str)
                                .unwrap_or(model);
                            match serving_provider {
                                Some(name) => format!("{model} · {name}"),
                                None => model.to_owned(),
                            }
                        }
                        _ => model.clone(),
                    };
                    self.calls.insert((session, turn, *llm_call_ordinal), label);
                    let current = self.current_calls.entry((session, turn)).or_default();
                    *current = (*current).max(*llm_call_ordinal);
                }
            }
            P::MessageAppended { message } if message.role == Role::Assistant => {
                if let Some(turn) = event.turn_id
                    && let Some(&ordinal) = self.current_calls.get(&(session, turn))
                {
                    for (index, part) in message.parts.iter().enumerate() {
                        if matches!(
                            part,
                            bt_core::MessagePart::Text { .. }
                                | bt_core::MessagePart::Refusal { .. }
                                | bt_core::MessagePart::Image { .. }
                        ) {
                            self.replies.insert(
                                (session, format!("{}-{index}", event.event_id)),
                                (turn, ordinal),
                            );
                        }
                    }
                }
            }
            P::MessageAppended { message } if message.role == Role::User => {
                for (index, part) in message.parts.iter().enumerate() {
                    if let bt_core::MessagePart::Image { image } = part {
                        let entry = format!("{}-{index}", event.event_id);
                        self.image_entries
                            .entry((session, event.branch_id, message.message_id))
                            .or_default()
                            .push(entry.clone());
                        self.images.entry(session).or_default().insert(
                            entry,
                            vec![ChatImage {
                                hash: image.hash.clone(),
                                requests: Vec::new(),
                            }],
                        );
                    }
                }
                // The normalized model request also has a separate speaker prefix.
                let count = message.parts.len() + usize::from(message.participant.is_some());
                self.user_parts
                    .insert((session, message.message_id.to_string()), count);
            }
            P::ToolCallRequested { .. } => {
                self.tools.entry(session).or_default().insert(
                    event.event_id,
                    ToolLabel {
                        branch: event.branch_id,
                        request: None,
                    },
                );
            }
            P::ToolExecutionFinished {
                call_id,
                tool_name,
                result,
            } => {
                let link = event.attributes.get(bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE);
                // Compare the original spelling to the canonical event ID in the viewer.
                // Never downgrade an invalid or skipped link to a provider-ID match.
                let legacy_skip = link.is_none()
                    && result.is_error
                    && result.output["error"]["code"] == "tool_not_started";
                if !legacy_skip
                    && link.is_none_or(Value::is_string)
                    && !event
                        .attributes
                        .contains_key(bt_core::TOOL_NOT_STARTED_ATTRIBUTE)
                    && result.call_id == *call_id
                    && result.tool_name == *tool_name
                {
                    self.tools.entry(session).or_default().insert(
                        event.event_id,
                        ToolLabel {
                            branch: event.branch_id,
                            request: link.and_then(Value::as_str).map(str::to_owned),
                        },
                    );
                }
                if result.images.is_empty() {
                    return;
                }
                let entry = event.event_id.to_string();
                self.tool_entries.insert(
                    (
                        session,
                        event.branch_id,
                        event.turn_id,
                        result.call_id.clone(),
                    ),
                    entry.clone(),
                );
                self.images.entry(session).or_default().insert(
                    entry,
                    result
                        .images
                        .iter()
                        .map(|image| ChatImage {
                            hash: image.hash.clone(),
                            requests: Vec::new(),
                        })
                        .collect(),
                );
            }
            P::MessageAppended { message } if message.role == Role::Tool => {
                for part in &message.parts {
                    if let bt_core::MessagePart::ToolResult { result } = part
                        && !result.images.is_empty()
                        && let Some(entry) = self.tool_entries.get(&(
                            session,
                            event.branch_id,
                            event.turn_id,
                            result.call_id.clone(),
                        ))
                    {
                        self.image_entries
                            .entry((session, event.branch_id, message.message_id))
                            .or_default()
                            .push(entry.clone());
                    }
                }
            }
            P::RelatedSessionMessageRecorded {
                direction, message, ..
            } => {
                let peer = match direction {
                    RelatedSessionMessageDirection::Received => {
                        self.user_parts
                            .insert((session, message.context_message_id.to_string()), 1);
                        message.source_session_id
                    }
                    RelatedSessionMessageDirection::Sent => message.destination_session_id,
                };
                self.peers.insert(event.event_id, peer);
            }
            P::TurnContextManifestRecorded { manifest } => {
                if !is_context_maintenance(manifest.llm_call_ordinal)
                    && let Some(entries) = self.images.get_mut(&session)
                {
                    // The verifier has checked all typed image slots before constructing this view.
                    let selected = manifest
                        .request_images()
                        .expect("verified image references");
                    for (message_id, selected_image) in selected {
                        let branch = manifest
                            .messages
                            .iter()
                            .find(|m| m.message_id == message_id)
                            .and_then(|m| m.source_branch_id)
                            .unwrap_or(manifest.branch_id);
                        if let Some(ids) = self.image_entries.get(&(session, branch, message_id)) {
                            let label = format!(
                                "{} · turn {} · call {}",
                                manifest.model, manifest.turn_id, manifest.llm_call_ordinal
                            );
                            for id in ids {
                                for image in entries.get_mut(id).into_iter().flatten() {
                                    if image.hash == selected_image.hash
                                        && image.requests.last() != Some(&label)
                                    {
                                        image.requests.push(label.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                let Some(last_user) = manifest
                    .request
                    .as_ref()
                    .and_then(|r| r["messages"].as_array())
                    .and_then(|msgs| msgs.iter().rfind(|m| m["role"] == "User"))
                else {
                    return;
                };
                let Some(id) = last_user["message_id"].as_str() else {
                    return;
                };
                if let Some(&count) = self.user_parts.get(&(session, id.to_owned()))
                    && let Some(names) = appended_directory(last_user, count)
                {
                    self.participants.entry(session).or_default().extend(names);
                }
            }
            _ => {}
        }
    }
}

fn appended_directory(
    message: &Value,
    normalized_part_count: usize,
) -> Option<BTreeMap<String, String>> {
    let parts = message["parts"].as_array()?;
    // A directory-shaped string posted by a user is part of the original count.
    if parts.len() != normalized_part_count + 1 {
        return None;
    }
    let json = parts.last()?["Text"]["text"]
        .as_str()?
        .strip_prefix(CHAT_DIRECTORY_PREFIX)?;
    serde_json::from_str(json).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skipped_or_invalid_results_cannot_fall_back_to_a_legacy_match() {
        let mut labels = ChatLabels::default();
        let call_id = ToolCallId::new("reused");
        let mut event = PortableEventEnvelope {
            session_id: SessionId::new(),
            branch_id: BranchId::new(),
            turn_id: None,
            event_id: EventId::new(),
            span_id: bt_core::SpanId::new(),
            parent_span_id: None,
            span_kind: bt_core::SpanKind::Tool,
            occurred_at: time::OffsetDateTime::now_utc(),
            attributes: Default::default(),
            payload: P::ToolExecutionFinished {
                call_id: call_id.clone(),
                tool_name: "read".into(),
                result: bt_core::ToolResultEnvelope {
                    call_id,
                    tool_name: "read".into(),
                    images: vec![],
                    is_error: false,
                    duration_ms: None,
                    output: Value::Null,
                },
            },
        };
        let legacy = event.event_id;
        labels.observe(&event);
        let request = EventId::new();
        event.attributes.insert(
            bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE.into(),
            serde_json::json!(request),
        );
        event.event_id = EventId::new();
        let linked = event.event_id;
        labels.observe(&event);
        for key in [
            bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE,
            bt_core::TOOL_NOT_STARTED_ATTRIBUTE,
        ] {
            event.attributes.clear();
            event.attributes.insert(key.into(), true.into());
            event.event_id = EventId::new();
            labels.observe(&event);
        }
        event.attributes.clear();
        if let P::ToolExecutionFinished { result, .. } = &mut event.payload {
            result.is_error = true;
            result.output = serde_json::json!({"error":{"code":"tool_not_started"}});
        }
        event.event_id = EventId::new();
        labels.observe(&event);
        let tools = &labels.tools[&event.session_id];
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[&linked].request, Some(request.to_string()));
        assert_eq!(tools[&legacy].request, None);
    }

    #[test]
    fn replies_keep_their_answer_route_across_a_late_finish_and_a_summary_call() {
        let session = SessionId::new();
        let branch = BranchId::new();
        let turn = TurnId::new();
        let mut labels = ChatLabels::default();
        let mut record = |payload, response_model: Option<&str>| {
            let mut event = PortableEventEnvelope {
                session_id: session,
                branch_id: branch,
                turn_id: Some(turn),
                event_id: EventId::new(),
                span_id: bt_core::SpanId::new(),
                parent_span_id: None,
                span_kind: bt_core::SpanKind::Llm,
                occurred_at: time::OffsetDateTime::now_utc(),
                attributes: Default::default(),
                payload,
            };
            if let Some(model) = response_model {
                event
                    .attributes
                    .insert(bt_core::RESPONSE_MODEL_ATTRIBUTE.into(), model.into());
            }
            labels.observe(&event);
            event.event_id
        };
        record(
            P::CompletionRequested {
                model: "answer".into(),
                provider: "test".into(),
                llm_call_ordinal: 1,
                message_count: 1,
            },
            None,
        );
        let reply = record(
            P::MessageAppended {
                message: bt_core::Message::text(Role::Assistant, "45"),
            },
            None,
        );
        let finish = |call, model: &str| P::CompletionFinished {
            llm_call_ordinal: call,
            model: model.into(),
            provider: "test".into(),
            serving_provider: Some("Endpoint".into()),
            usage: bt_core::TokenUsage::unavailable(),
            cost: None,
            latency_ms: 3,
            finish_reason: "Stop".into(),
        };
        record(finish(1, "answer"), Some("answer-v2"));
        record(finish(0, "summarizer"), None);
        let maintenance = bt_core::post_tool_maintenance_ordinal(2);
        record(
            P::CompletionRequested {
                model: "summarizer".into(),
                provider: "test".into(),
                llm_call_ordinal: maintenance,
                message_count: 1,
            },
            None,
        );
        record(finish(maintenance, "summarizer"), None);
        let after_summary = record(
            P::MessageAppended {
                message: bt_core::Message::text(Role::Assistant, "Checked."),
            },
            None,
        );
        let models = labels.reply_models();
        for id in [reply, after_summary] {
            assert_eq!(
                models[&session][format!("{id}-0").as_str()],
                "answer-v2 · Endpoint"
            );
        }
    }

    #[test]
    fn only_an_added_context_part_can_label_people() {
        let directory = format!("{CHAT_DIRECTORY_PREFIX}{}", r#"{"researcher":"Reviewer"}"#);
        let message = serde_json::json!({"parts":[{"Text":{"text":"[researcher] "}},{"Text":{"text":directory}}]});
        assert!(appended_directory(&message, 2).is_none());
        assert_eq!(
            appended_directory(&message, 1).unwrap()["researcher"],
            "Reviewer"
        );
    }

    #[test]
    fn repeated_pixels_are_attributed_to_the_selected_message_and_branch() {
        use serde_json::json;
        let mut labels = ChatLabels::default();
        let session = SessionId::new();
        let original = BranchId::new();
        let fork = BranchId::new();
        let turn = TurnId::new();
        let mut image = bt_core::ImageInput::from_bytes(include_bytes!(
            "../../../../fixtures/images/pixel.gif"
        ))
        .unwrap();
        image.data = None;
        let post = bt_core::Message::from_part(Role::User, bt_core::MessagePart::Image { image });
        let event = |branch_id, payload| PortableEventEnvelope {
            event_id: EventId::new(),
            session_id: session,
            branch_id,
            turn_id: Some(turn),
            span_id: bt_core::SpanId::new(),
            parent_span_id: None,
            span_kind: bt_core::SpanKind::Agent,
            occurred_at: time::OffsetDateTime::now_utc(),
            payload,
            attributes: Default::default(),
        };
        let first = event(
            original,
            P::MessageAppended {
                message: post.clone(),
            },
        );
        let sibling = event(
            fork,
            P::MessageAppended {
                message: post.clone(),
            },
        );
        labels.observe(&first);
        labels.observe(&sibling);
        let manifest = serde_json::from_value(json!({
            "turn_id":turn, "branch_id":fork, "llm_call_ordinal":1, "model":"vision", "provider":"local",
            "system_prompt":{"present":false,"char_count":0}, "tools":[], "compacted":false,
            "messages":[{"message_id":post.message_id,"role":"User","source_branch_id":original,"part_count":1,"visible_text_chars":0}],
            "request":{"messages":[post]}
        })).unwrap();
        labels.observe(&event(fork, P::TurnContextManifestRecorded { manifest }));
        let mut later = post;
        later.message_id = MessageId::new();
        let repost = event(original, P::MessageAppended { message: later });
        labels.observe(&repost);
        let requests = |event: &PortableEventEnvelope| {
            &labels.images[&session][&format!("{}-0", event.event_id)][0].requests
        };
        assert_eq!(requests(&first).len(), 1);
        assert!(requests(&sibling).is_empty());
        assert!(requests(&repost).is_empty());
    }
}
