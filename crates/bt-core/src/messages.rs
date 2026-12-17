use crate::{MessageId, ToolResultEnvelope};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

/// Chat-scoped display labels keyed by the participant identifiers used in messages.
pub type ParticipantDirectory = std::collections::BTreeMap<String, String>;

/// Prefix of the separate model-context text part containing the recorded participant directory.
pub const CHAT_DIRECTORY_PREFIX: &str =
    "\n\n[Chat directory: speaker IDs and @ID mentions refer to these display names]\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ToolCall {
    pub tool_name: String,
    pub call_id: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
pub enum MessagePart {
    Image {
        image: crate::ImageInput,
    },
    Text {
        text: String,
    },
    Reasoning {
        text: Option<String>,
        /// The provider identified this visible text as a summary.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        summary: bool,
        redacted: bool,
        opaque_replay: Option<Value>,
    },
    ToolCall {
        call: ToolCall,
    },
    ToolResult {
        result: ToolResultEnvelope,
    },
    Refusal {
        text: Option<String>,
        provider_reason: Option<String>,
        opaque_metadata: Option<Value>,
    },
    Structured {
        schema_name: Option<String>,
        value: Value,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Message {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant: Option<ParticipantName>,
    pub message_id: MessageId,
    pub role: Role,
    pub parts: Vec<MessagePart>,
    #[schemars(schema_with = "crate::schema_support::offset_date_time_schema")]
    pub created_at: OffsetDateTime,
}

/// A self-declared display name on a shared session, never an access credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(try_from = "String")]
pub struct ParticipantName(String);

impl TryFrom<String> for ParticipantName {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty()
            || value.chars().count() > 64
            || !value
                .chars()
                .all(|ch| ch.is_alphanumeric() || "._- ".contains(ch))
            || value.trim() != value
        {
            return Err(
                "participant must be 1–64 letters, digits, spaces, dots, underscores or hyphens without surrounding spaces",
            );
        }
        Ok(Self(value))
    }
}

impl std::fmt::Display for ParticipantName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Message {
    /// Project a journal message into model context without changing its identity.
    #[must_use]
    pub fn with_participant_label(mut self) -> Self {
        if self.role == Role::User
            && let Some(participant) = &self.participant
        {
            self.parts.insert(
                0,
                MessagePart::Text {
                    text: format!("[{participant}] "),
                },
            );
        }
        self
    }

    #[must_use]
    pub fn new(role: Role, parts: Vec<MessagePart>) -> Self {
        let mut coalesced = Vec::new();
        extend_message_parts(&mut coalesced, parts);
        Self {
            participant: None,
            message_id: MessageId::new(),
            role,
            parts: coalesced,
            created_at: OffsetDateTime::now_utc(),
        }
    }

    #[must_use]
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self::new(role, vec![MessagePart::Text { text: text.into() }])
    }

    #[must_use]
    pub fn from_part(role: Role, part: MessagePart) -> Self {
        Self::new(role, vec![part])
    }

    pub fn push_part(&mut self, part: MessagePart) {
        push_message_part(&mut self.parts, part);
    }

    #[must_use]
    pub fn first_part(&self) -> Option<&MessagePart> {
        self.parts.first()
    }

    #[must_use]
    pub fn tool_call(&self) -> Option<&ToolCall> {
        self.parts.iter().find_map(|part| match part {
            MessagePart::ToolCall { call } => Some(call),
            _ => None,
        })
    }

    #[must_use]
    pub fn tool_result(&self) -> Option<&ToolResultEnvelope> {
        self.parts.iter().find_map(|part| match part {
            MessagePart::ToolResult { result } => Some(result),
            _ => None,
        })
    }

    pub fn images_mut(&mut self) -> impl Iterator<Item = &mut crate::ImageInput> {
        self.parts.iter_mut().flat_map(|part| match part {
            MessagePart::Image { image } => std::slice::from_mut(image),
            MessagePart::ToolResult { result } => result.images.as_mut_slice(),
            _ => &mut [],
        })
    }

    pub fn images(&self) -> impl Iterator<Item = &crate::ImageInput> {
        self.parts.iter().flat_map(|part| match part {
            MessagePart::Image { image } => std::slice::from_ref(image),
            MessagePart::ToolResult { result } => result.images.as_slice(),
            _ => &[],
        })
    }

    pub fn text_parts(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(MessagePart::visible_text)
    }
}

impl MessagePart {
    #[must_use]
    pub fn visible_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text.as_str()),
            Self::Refusal {
                text: Some(text), ..
            } => Some(text.as_str()),
            _ => None,
        }
    }

    fn can_coalesce_with(&self, next: &Self) -> bool {
        match (self, next) {
            (Self::Text { .. }, Self::Text { .. }) => true,
            (
                Self::Reasoning {
                    redacted: left_redacted,
                    summary: left_summary,
                    opaque_replay: None,
                    ..
                },
                Self::Reasoning {
                    redacted: right_redacted,
                    summary: right_summary,
                    opaque_replay: None,
                    ..
                },
            ) => left_redacted == right_redacted && left_summary == right_summary,
            _ => false,
        }
    }

    fn coalesce_with(&mut self, next: Self) -> bool {
        if !self.can_coalesce_with(&next) {
            return false;
        }

        match (self, next) {
            (Self::Text { text }, Self::Text { text: next_text }) => {
                text.push_str(&next_text);
                true
            }
            (
                Self::Reasoning {
                    text,
                    opaque_replay: None,
                    ..
                },
                Self::Reasoning {
                    text: next_text,
                    opaque_replay: None,
                    ..
                },
            ) => {
                match (text.as_mut(), next_text) {
                    (Some(current), Some(next)) => current.push_str(&next),
                    (None, Some(next)) => *text = Some(next),
                    _ => {}
                }
                true
            }
            _ => false,
        }
    }
}

pub fn extend_message_parts(
    parts: &mut Vec<MessagePart>,
    new_parts: impl IntoIterator<Item = MessagePart>,
) {
    for part in new_parts {
        push_message_part(parts, part);
    }
}

pub fn push_message_part(parts: &mut Vec<MessagePart>, part: MessagePart) {
    if let Some(current) = parts.last_mut()
        && current.coalesce_with(part.clone())
    {
        return;
    }
    parts.push(part);
}

#[must_use]
pub fn render_queue_message_input(message: &Message) -> String {
    let rendered = message
        .parts
        .iter()
        .map(render_message_part_for_queue)
        .collect::<Vec<_>>()
        .join("\n");
    if rendered.is_empty() {
        "<empty message>".to_owned()
    } else {
        rendered
    }
}

fn render_message_part_for_queue(part: &MessagePart) -> String {
    match part {
        MessagePart::Image { image } => image.label(),
        MessagePart::Text { text } => text.clone(),
        MessagePart::Reasoning { text, redacted, .. } => {
            if *redacted {
                "[reasoning omitted]".to_owned()
            } else {
                text.clone().unwrap_or_else(|| "[reasoning]".to_owned())
            }
        }
        MessagePart::ToolCall { call } => {
            format!("[tool call] {} {}", call.tool_name, call.arguments)
        }
        MessagePart::ToolResult { result } => {
            format!("[tool result] {}", result.tool_name)
        }
        MessagePart::Refusal { text, .. } => text.clone().unwrap_or_else(|| "[refusal]".to_owned()),
        MessagePart::Structured { schema_name, value } => {
            let label = schema_name.as_deref().unwrap_or("structured");
            format!("[{label}] {value}")
        }
    }
}
