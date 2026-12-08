use super::messages_to_anthropic;
use bt_core::{Message, MessagePart, Role};
use serde_json::json;

#[test]
fn signed_thinking_replays_only_when_thinking_enabled() {
    let assistant = Message {
        participant: None,
        message_id: bt_core::MessageId::new(),
        role: Role::Assistant,
        parts: vec![
            MessagePart::Reasoning {
                text: Some("visible trace".to_owned()),
                summary: false,
                redacted: false,
                opaque_replay: None,
            },
            MessagePart::Reasoning {
                text: None,
                summary: false,
                redacted: false,
                opaque_replay: Some(json!({
                    "provider": "anthropic",
                    "block": {"type":"thinking","thinking":"t","signature":"s"},
                })),
            },
            MessagePart::Reasoning {
                text: None,
                summary: false,
                redacted: false,
                opaque_replay: Some(json!({
                    "provider": "openai-chatgpt",
                    "item": {"type":"reasoning"},
                })),
            },
            MessagePart::Text {
                text: "answer".to_owned(),
            },
        ],
        created_at: time::OffsetDateTime::now_utc(),
    };

    let (_, with_thinking) = messages_to_anthropic(None, vec![assistant.clone()], true);
    assert_eq!(with_thinking.len(), 1);
    assert_eq!(with_thinking[0].content.len(), 2);
    assert_eq!(with_thinking[0].content[0]["type"], "thinking");
    assert_eq!(with_thinking[0].content[0]["signature"], "s");
    assert_eq!(with_thinking[0].content[1]["type"], "text");

    let (_, without_thinking) = messages_to_anthropic(None, vec![assistant], false);
    assert_eq!(without_thinking[0].content.len(), 1);
    assert_eq!(without_thinking[0].content[0]["type"], "text");
}
