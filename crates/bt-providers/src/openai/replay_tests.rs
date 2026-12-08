use super::{OpenAiCompatibleProvider, request::message_to_openai};
use bt_core::{CompletionRequest, ConnectionId, Message, MessagePart, Role, traits::Provider};
use serde_json::json;
use url::Url;

#[test]
fn router_replay_sizing_tracks_the_actual_route_and_counts_the_wire_form_once() {
    let provider =
        OpenAiCompatibleProvider::new("openrouter", Url::parse("http://localhost/").unwrap(), None)
            .unwrap();
    let detail = serde_json::json!({"type":"reasoning.text","text":"readings ".repeat(500)});
    let message = Message::new(
        Role::Assistant,
        vec![
            MessagePart::Reasoning {
                text: Some("readings ".repeat(500)),
                summary: false,
                redacted: false,
                opaque_replay: None,
            },
            MessagePart::Reasoning {
                text: None,
                summary: false,
                redacted: false,
                opaque_replay: Some(
                    serde_json::json!({"provider":"openrouter", "model":"m", "provider_endpoint":"p", "details":[detail]}),
                ),
            },
        ],
    );
    let mut target = bt_core::ReplayTarget {
        connection: ConnectionId::new("c"),
        model: "m".into(),
        endpoint: Some("p".into()),
        thinking_enabled: false,
    };
    let size = provider.reasoning_replay_sizer().unwrap();
    for route in ["p", "other"] {
        target.endpoint = Some(route.into());
        let request = CompletionRequest {
            provider_endpoint: target.endpoint.clone(),
            connection_id: target.connection.clone(),
            model: target.model.clone(),
            system_prompt: None,
            messages: vec![message.clone()],
            tools: vec![],
            structured_output: None,
            max_tokens: Some(256),
            seed: None,
            temperature: None,
            thinking: None,
        };
        let wire = serde_json::to_value(provider.build_request(request)).unwrap();
        assert!(wire["messages"][0].get("reasoning").is_none());
        let expected = wire["messages"][0]
            .get("reasoning_details")
            .map_or(0, |d| d.to_string().chars().count());
        assert_eq!(size(&target, &message), expected);
        assert_eq!(expected > 0, route == "p");
    }
}

#[test]
fn reasoning_only_assistant_messages_for_openai_compatible_backends_include_empty_content() {
    let translated = message_to_openai(
        "local",
        "model",
        None,
        &Message {
            participant: None,
            message_id: bt_core::MessageId::new(),
            role: Role::Assistant,
            parts: vec![MessagePart::Reasoning {
                text: Some("thinking".to_owned()),
                summary: false,
                redacted: false,
                opaque_replay: None,
            }],
            created_at: time::OffsetDateTime::now_utc(),
        },
    );

    assert_eq!(translated.role, "assistant");
    assert_eq!(translated.content, Some(json!("")));
    assert!(translated.tool_calls.is_none());
    assert!(translated.tool_call_id.is_none());
}

#[test]
fn reasoning_only_assistant_messages_for_openai_include_empty_content() {
    let translated = message_to_openai(
        "openai",
        "model",
        None,
        &Message {
            participant: None,
            message_id: bt_core::MessageId::new(),
            role: Role::Assistant,
            parts: vec![MessagePart::Reasoning {
                text: Some("thinking".to_owned()),
                summary: false,
                redacted: false,
                opaque_replay: None,
            }],
            created_at: time::OffsetDateTime::now_utc(),
        },
    );

    assert_eq!(translated.role, "assistant");
    assert_eq!(translated.content, Some(json!("")));
    assert!(translated.tool_calls.is_none());
    assert!(translated.tool_call_id.is_none());
}
