//! Translate the canonical transcript into stateless Responses input items.
use super::super::request::stringify_openai_message_value;
use bt_core::{BelltowerError, CompletionRequest, MessagePart, Result, Role, ThinkingEffort};
use serde_json::{Value, json};

pub(super) fn body(request: &CompletionRequest) -> Result<Value> {
    let mut input = Vec::new();
    for message in &request.messages {
        let role = match message.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let mut text = String::new();
        let mut blocks = Vec::new();
        for part in &message.parts {
            let item = match part {
                MessagePart::Text { text: fragment }
                | MessagePart::Refusal {
                    text: Some(fragment),
                    ..
                } => {
                    text.push_str(fragment);
                    continue;
                }
                MessagePart::Structured { value, .. } => {
                    text.push_str(&stringify_openai_message_value(value));
                    continue;
                }
                MessagePart::Image { image } => {
                    if !text.is_empty() {
                        blocks.push(json!({"type":"input_text","text":std::mem::take(&mut text)}));
                    }
                    blocks.push(responses_image(image));
                    continue;
                }
                MessagePart::ToolCall { call } => json!({
                    "type":"function_call", "name":call.tool_name, "call_id":call.call_id,
                    "arguments":serde_json::to_string(&call.arguments)?
                }),
                MessagePart::ToolResult { result } => json!({
                    "type":"function_call_output", "call_id":result.call_id,
                    "output":if result.images.is_empty() { json!(stringify_openai_message_value(&result.output)) } else {
                        let mut blocks = vec![json!({"type":"input_text","text":stringify_openai_message_value(&result.output)})];
                        blocks.extend(result.images.iter().map(responses_image));
                        Value::Array(blocks)
                    }
                }),
                MessagePart::Reasoning { .. } => {
                    let Some(item) =
                        replay_item(&request.connection_id, &request.model, &message.role, part)
                    else {
                        continue;
                    };
                    item.clone()
                }
                MessagePart::Refusal { text: None, .. } => continue,
            };
            flush_content(&mut input, role, &mut text, &mut blocks);
            input.push(item);
        }
        flush_content(&mut input, role, &mut text, &mut blocks);
    }
    let mut out = json!({"model":request.model, "input":input, "stream":true, "store":false});
    if let Some(instructions) = request.system_prompt.as_deref().filter(|s| !s.is_empty()) {
        out["instructions"] = json!(instructions);
    }
    if let Some(cap) = request.max_tokens {
        out["max_output_tokens"] = json!(cap);
    }
    if let Some(temp) = request.temperature {
        if request
            .model
            .to_ascii_lowercase()
            .starts_with("gpt-6-astra")
        {
            return Err(BelltowerError::Unsupported(format!(
                "{} does not accept a custom temperature",
                request.model
            )));
        }
        out["temperature"] = json!(temp);
    }
    if bt_core::model_capability::openai_reasoning_family(&request.model) {
        out["include"] = json!(["reasoning.encrypted_content"]);
    }
    if let Some(thinking) = &request.thinking {
        let effort = if thinking.enabled {
            thinking.effort
        } else {
            Some(ThinkingEffort::None)
        };
        if let Some(effort) = effort {
            out["reasoning"]["effort"] = json!(effort);
        }
        if thinking.enabled && thinking.include_summaries && effort != Some(ThinkingEffort::None) {
            out["reasoning"]["summary"] = json!("auto");
        }
    }
    if !request.tools.is_empty() {
        out["tools"] = Value::Array(
            request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type":"function", "name":tool.name, "description":tool.description,
                        "parameters":tool.parameters_schema, "strict":false
                    })
                })
                .collect(),
        );
    }
    if let Some(spec) = &request.structured_output {
        out["text"] = json!({"format":{"type":"json_schema", "strict":true,
            "name":spec.schema_name.as_deref().unwrap_or("belltower_structured_output"), "schema":spec.schema}});
    }
    Ok(out)
}

fn flush_content(input: &mut Vec<Value>, role: &str, text: &mut String, blocks: &mut Vec<Value>) {
    if blocks.is_empty() {
        if !text.is_empty() {
            input.push(json!({"role":role,"content":std::mem::take(text)}));
        }
    } else {
        if !text.is_empty() {
            blocks.push(json!({"type":"input_text","text":std::mem::take(text)}));
        }
        input.push(json!({"role":role,"content":std::mem::take(blocks)}));
    }
}

fn responses_image(image: &bt_core::ImageInput) -> Value {
    json!({"type":"input_image","image_url":image.data_url()})
}

pub(super) fn replay_item<'a>(
    connection: &bt_core::ConnectionId,
    model: &str,
    role: &Role,
    part: &'a MessagePart,
) -> Option<&'a Value> {
    let MessagePart::Reasoning {
        opaque_replay: Some(replay),
        ..
    } = part
    else {
        return None;
    };
    (role == &Role::Assistant
        && replay["provider"] == "openai"
        && replay["model"] == model
        && replay["connection"] == connection.0
        && replay["item"]["type"] == "reasoning"
        && replay["item"]["encrypted_content"].is_string())
    .then(|| &replay["item"])
}
