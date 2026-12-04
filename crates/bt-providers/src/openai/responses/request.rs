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
                MessagePart::ToolCall { call } => json!({
                    "type":"function_call", "name":call.tool_name, "call_id":call.call_id,
                    "arguments":serde_json::to_string(&call.arguments)?
                }),
                MessagePart::ToolResult { result } => json!({
                    "type":"function_call_output", "call_id":result.call_id,
                    "output":stringify_openai_message_value(&result.output)
                }),
                MessagePart::Reasoning {
                    opaque_replay: Some(replay),
                    ..
                } if role == "assistant"
                    && replay["provider"] == "openai"
                    && replay["model"] == request.model
                    && replay["connection"] == request.connection_id.0
                    && replay["item"]["type"] == "reasoning"
                    && replay["item"]["encrypted_content"].is_string() =>
                {
                    replay["item"].clone()
                }
                MessagePart::Reasoning { .. } | MessagePart::Refusal { text: None, .. } => continue,
            };
            if !text.is_empty() {
                input.push(json!({"role":role,"content":std::mem::take(&mut text)}));
            }
            input.push(item);
        }
        if !text.is_empty() {
            input.push(json!({"role":role,"content":text}));
        }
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
