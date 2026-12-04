//! Presentation labels derived while verifying native journal events.
use bt_core::{CHAT_DIRECTORY_PREFIX, EventId, RelatedSessionMessageDirection, Role, SessionId};
use bt_session::{PortableEventEnvelope, PortableEventPayload as P};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default, Serialize)]
pub(super) struct ChatLabels {
    participants: BTreeMap<SessionId, BTreeMap<String, String>>,
    peers: BTreeMap<EventId, SessionId>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    images: BTreeMap<SessionId, BTreeMap<String, Vec<bt_core::PortableHash>>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    image_requests: BTreeMap<SessionId, BTreeMap<String, Vec<String>>>,
    #[serde(skip)]
    user_parts: BTreeMap<(SessionId, String), usize>,
}

impl ChatLabels {
    pub(super) fn observe(&mut self, event: &PortableEventEnvelope) {
        let session = event.session_id;
        match &event.payload {
            P::MessageAppended { message } if message.role == Role::User => {
                for (index, part) in message.parts.iter().enumerate() {
                    if let bt_core::MessagePart::Image { image } = part {
                        self.images.entry(session).or_default().insert(
                            format!("{}-{index}", event.event_id),
                            vec![image.hash.clone()],
                        );
                    }
                }
                // The normalized model request also has a separate speaker prefix.
                let count = message.parts.len() + usize::from(message.participant.is_some());
                self.user_parts
                    .insert((session, message.message_id.to_string()), count);
            }
            P::ToolExecutionFinished { result, .. } if !result.images.is_empty() => {
                self.images.entry(session).or_default().insert(
                    event.event_id.to_string(),
                    result
                        .images
                        .iter()
                        .map(|image| image.hash.clone())
                        .collect(),
                );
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
                if !self.images.is_empty()
                    && manifest.llm_call_ordinal > 0
                    && let Some(messages) = manifest
                        .request
                        .as_ref()
                        .and_then(|r| r["messages"].as_array())
                {
                    let mut hashes = std::collections::BTreeSet::new();
                    for part in messages
                        .iter()
                        .filter_map(|m| m["parts"].as_array())
                        .flatten()
                    {
                        if let Some(hash) = part["Image"]["image"]["hash"].as_str() {
                            hashes.insert(hash);
                        }
                        if let Some(images) = part["ToolResult"]["result"]["images"].as_array() {
                            hashes.extend(images.iter().filter_map(|image| image["hash"].as_str()));
                        }
                    }
                    for hash in hashes {
                        self.image_requests
                            .entry(session)
                            .or_default()
                            .entry(hash.to_owned())
                            .or_default()
                            .push(format!(
                                "{} · turn {} · call {}",
                                manifest.model, manifest.turn_id, manifest.llm_call_ordinal
                            ));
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
    fn only_an_added_context_part_can_label_people() {
        let directory = format!("{CHAT_DIRECTORY_PREFIX}{}", r#"{"researcher":"Reviewer"}"#);
        let message = serde_json::json!({"parts":[{"Text":{"text":"[researcher] "}},{"Text":{"text":directory}}]});
        assert!(appended_directory(&message, 2).is_none());
        assert_eq!(
            appended_directory(&message, 1).unwrap()["researcher"],
            "Reviewer"
        );
    }
}
