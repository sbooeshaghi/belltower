//! OpenAI-compatible request translation.
//!
//! This module owns provider-specific request DTOs, message conversion, and
//! tool/structured-output request knobs. Streaming response parsing stays in
//! the parent `openai` module.

use bt_core::{
    CompletionRequest, Message, MessagePart, Role, StructuredOutputSpec, ThinkingConfig,
    ThinkingEffort, ToolSpec,
};
use serde::Serialize;
use serde_json::{Value, json};

pub(super) fn build_chat_request(
    provider_id: &str,
    request: CompletionRequest,
) -> OpenAiChatRequest {
    let tool_choice = (!request.tools.is_empty()).then(|| "auto".to_owned());
    let response_format =
        structured_output_response_format(provider_id, request.structured_output.as_ref());
    let mut messages = Vec::new();
    if let Some(system_prompt) = request
        .system_prompt
        .filter(|value| !value.trim().is_empty())
    {
        messages.push(OpenAiMessage {
            tool_images: Vec::new(),
            role: "system".to_owned(),
            content: Some(json!(system_prompt)),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
            reasoning: None,
            reasoning_details: Vec::new(),
        });
    }
    for message in &request.messages {
        let mut translated = message_to_openai(
            provider_id,
            &request.model,
            request.provider_endpoint.as_deref(),
            message,
        );
        // One native message per proposal, one assistant tool_calls array on the wire.
        if message.role == Role::Assistant
            && message
                .parts
                .iter()
                .all(|part| matches!(part, MessagePart::ToolCall { .. }))
            && let Some(previous) = messages
                .last_mut()
                .and_then(|message| message.tool_calls.as_mut())
            && let Some(calls) = translated.tool_calls.take()
        {
            previous.extend(calls);
        } else {
            messages.push(translated);
        }
    }

    if matches!(provider_id, "kimi" | "openrouter") {
        messages = coalesce_tool_history(messages);
        if provider_id == "openrouter" {
            for message in &mut messages {
                let flat = message
                    .reasoning_content
                    .take()
                    .filter(|text| !text.is_empty());
                if message.reasoning_details.is_empty() {
                    message.reasoning = flat;
                }
            }
        }
    }

    if messages.iter().any(|m| !m.tool_images.is_empty()) {
        messages = append_tool_images(messages);
    }
    let uses_reasoning_token_budget =
        uses_openai_reasoning_token_budget(provider_id, &request.model);
    let reasoning_effort =
        openai_reasoning_effort(provider_id, &request.model, request.thinking.as_ref());
    let (max_tokens, max_completion_tokens) = if uses_reasoning_token_budget {
        (None, request.max_tokens)
    } else {
        (request.max_tokens, None)
    };
    OpenAiChatRequest {
        model: request.model,
        provider: request
            .provider_endpoint
            .map(|tag| json!({"only":[tag], "allow_fallbacks":false})),
        reasoning: request
            .thinking
            .as_ref()
            .filter(|_| provider_id == "openrouter")
            .map(|thinking| {
                if !thinking.enabled {
                    json!({"enabled":false})
                } else if let Some(tokens) = thinking.budget_tokens {
                    json!({"max_tokens":tokens})
                } else if let Some(effort) = thinking.effort {
                    json!({"effort":effort})
                } else {
                    json!({"enabled":true})
                }
            }),
        stream: true,
        stream_options: Some(OpenAiStreamOptions {
            include_usage: true,
        }),
        seed: request.seed,
        max_tokens,
        max_completion_tokens,
        temperature: if provider_id == "kimi" {
            None
        } else {
            request.temperature
        },
        tool_choice,
        tools: (!request.tools.is_empty()).then(|| {
            request
                .tools
                .iter()
                .map(tool_spec_to_openai)
                .collect::<Vec<_>>()
        }),
        response_format,
        reasoning_effort,
        messages,
    }
}

fn uses_openai_reasoning_token_budget(provider_id: &str, model: &str) -> bool {
    provider_id == "kimi"
        || (provider_id == "openai" && bt_core::model_capability::openai_reasoning_family(model))
}

fn openai_reasoning_effort(
    provider_id: &str,
    model: &str,
    thinking: Option<&ThinkingConfig>,
) -> Option<ThinkingEffort> {
    if provider_id == "kimi" {
        return Some(
            thinking
                .and_then(|t| t.effort)
                .unwrap_or(ThinkingEffort::Max),
        );
    }
    if !uses_openai_reasoning_token_budget(provider_id, model) {
        return None;
    }
    let thinking = thinking?;
    if thinking.enabled {
        thinking.effort
    } else {
        Some(ThinkingEffort::None)
    }
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiChatRequest {
    pub(super) model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) provider: Option<Value>,
    pub(super) messages: Vec<OpenAiMessage>,
    pub(super) stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reasoning: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) stream_options: Option<OpenAiStreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_completion_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tools: Option<Vec<OpenAiTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) response_format: Option<OpenAiResponseFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reasoning_effort: Option<ThinkingEffort>,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiStreamOptions {
    include_usage: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiMessage {
    #[serde(skip)]
    tool_images: Vec<Value>,
    pub(super) role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_calls: Option<Vec<OpenAiMessageToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reasoning: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) reasoning_details: Vec<Value>,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiMessageToolCall {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) kind: &'static str,
    pub(super) function: OpenAiMessageToolCallFunction,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiMessageToolCallFunction {
    pub(super) name: String,
    pub(super) arguments: String,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: OpenAiFunctionSpec,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiFunctionSpec {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiResponseFormat {
    #[serde(rename = "type")]
    kind: &'static str,
    json_schema: OpenAiJsonSchema,
}

#[derive(Debug, Serialize)]
pub(super) struct OpenAiJsonSchema {
    name: String,
    schema: Value,
    strict: bool,
}

pub(super) fn message_to_openai(
    provider_id: &str,
    model: &str,
    provider_endpoint: Option<&str>,
    message: &Message,
) -> OpenAiMessage {
    let role = match message.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };

    let mut tool_images = Vec::new();
    if let Some(result) = message.tool_result()
        && !result.images.is_empty()
    {
        tool_images.push(
            json!({"type":"text","text":format!("Images from tool call {}", result.call_id)}),
        );
        tool_images.extend(result.images.iter().map(chat_image_block));
    }
    let content = if message.role == Role::User && message.images().next().is_some() {
        Value::Array(
            message
                .parts
                .iter()
                .filter_map(|part| {
                    if let MessagePart::Image { image } = part {
                        return Some(chat_image_block(image));
                    }
                    let text = render_message_text_for_openai(std::slice::from_ref(part));
                    (!text.is_empty()).then(|| json!({"type":"text","text":text}))
                })
                .collect(),
        )
    } else {
        json!(render_message_text_for_openai(&message.parts))
    };
    let tool_calls = message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::ToolCall { call } => Some(OpenAiMessageToolCall {
                id: call.call_id.clone(),
                kind: "function",
                function: OpenAiMessageToolCallFunction {
                    name: call.tool_name.clone(),
                    arguments: stringify_openai_message_value(&call.arguments),
                },
            }),
            _ => None,
        })
        .collect::<Vec<_>>();
    let tool_call_id = message
        .tool_result()
        .map(|result| result.call_id.to_string());

    let (reasoning_details, reasoning_content) =
        chat_replay(provider_id, model, provider_endpoint, message);
    OpenAiMessage {
        tool_images,
        role: role.to_owned(),
        content: Some(content),
        tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
        tool_call_id,
        reasoning: None,
        reasoning_details,
        reasoning_content,
    }
}

fn chat_replay(
    provider_id: &str,
    model: &str,
    provider_endpoint: Option<&str>,
    message: &Message,
) -> (Vec<Value>, Option<String>) {
    let mut reasoning_details = Vec::new();
    let mut typed_history = false;
    if provider_id == "openrouter" && message.role == Role::Assistant {
        for part in &message.parts {
            if let MessagePart::Reasoning {
                opaque_replay: Some(replay),
                ..
            } = part
                && replay["provider"] == "openrouter"
                && let Some(details) = replay["details"].as_array()
            {
                typed_history = true;
                if replay["model"] == model
                    && replay["provider_endpoint"].as_str() == provider_endpoint
                {
                    reasoning_details.extend_from_slice(details);
                }
            }
        }
    }
    let flat = (matches!(provider_id, "openrouter" | "kimi")
        && message.role == Role::Assistant
        && !typed_history)
        .then(|| {
            message
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Reasoning {
                        text: Some(text),
                        redacted: false,
                        summary: false,
                        ..
                    } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>()
        });
    (reasoning_details, flat)
}

pub(super) fn replay_chars(
    provider: &str,
    target: &bt_core::ReplayTarget,
    message: &Message,
) -> usize {
    let (details, flat) = chat_replay(provider, &target.model, target.endpoint.as_deref(), message);
    if details.is_empty() {
        flat.as_deref().map_or(0, |s| s.chars().count())
    } else {
        serde_json::to_string(&details)
            .expect("JSON values serialize")
            .chars()
            .count()
    }
}

fn chat_image_block(image: &bt_core::ImageInput) -> Value {
    json!({"type":"image_url","image_url":{"url":image.data_url()}})
}

// Chat Completions accepts pictures on user messages. Keep the complete batch
// of tool replies contiguous, then attach the pictures with their call IDs.
fn append_tool_images(messages: Vec<OpenAiMessage>) -> Vec<OpenAiMessage> {
    let mut output = Vec::with_capacity(messages.len());
    let mut images = Vec::new();
    let flush = |output: &mut Vec<OpenAiMessage>, images: &mut Vec<Value>| {
        if !images.is_empty() {
            output.push(OpenAiMessage {
                role: "user".into(),
                content: Some(Value::Array(std::mem::take(images))),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
                reasoning: None,
                reasoning_details: Vec::new(),
                tool_images: Vec::new(),
            });
        }
    };
    for mut message in messages {
        if message.role != "tool" {
            flush(&mut output, &mut images);
        }
        images.append(&mut message.tool_images);
        output.push(message);
    }
    flush(&mut output, &mut images);
    output
}

fn render_message_text_for_openai(parts: &[MessagePart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.clone()),
            MessagePart::ToolResult { result } => {
                Some(stringify_openai_message_value(&result.output))
            }
            MessagePart::Refusal {
                text: Some(text), ..
            } => Some(text.clone()),
            MessagePart::Structured { value, .. } => Some(stringify_openai_message_value(value)),
            MessagePart::Image { .. }
            | MessagePart::Reasoning { .. }
            | MessagePart::ToolCall { .. }
            | MessagePart::Refusal { text: None, .. } => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

pub(super) fn stringify_openai_message_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

fn tool_spec_to_openai(spec: &ToolSpec) -> OpenAiTool {
    OpenAiTool {
        kind: "function",
        function: OpenAiFunctionSpec {
            name: spec.name.clone(),
            description: spec.description.clone(),
            parameters: spec.parameters_schema.clone(),
        },
    }
}

pub(super) fn supports_structured_output(provider_id: &str) -> bool {
    matches!(provider_id, "openai" | "kimi")
}

fn structured_output_response_format(
    provider_id: &str,
    structured_output: Option<&StructuredOutputSpec>,
) -> Option<OpenAiResponseFormat> {
    if !supports_structured_output(provider_id) {
        return None;
    }

    structured_output.map(|structured_output| OpenAiResponseFormat {
        kind: "json_schema",
        json_schema: OpenAiJsonSchema {
            name: structured_output
                .schema_name
                .clone()
                .unwrap_or_else(|| "belltower_structured_output".to_owned()),
            schema: structured_output.schema.clone(),
            strict: true,
        },
    })
}

/// Canonical tool lifecycle messages are separate. Kimi requires one complete
/// assistant message (reasoning + all calls) followed by its tool results.
fn coalesce_tool_history(messages: Vec<OpenAiMessage>) -> Vec<OpenAiMessage> {
    let mut output = Vec::new();
    let mut assistant: Option<OpenAiMessage> = None;
    let mut results = Vec::new();
    for message in messages {
        if message.role == "assistant" {
            let starts_response = !message.reasoning_details.is_empty()
                || message
                    .reasoning_content
                    .as_ref()
                    .is_some_and(|s| !s.is_empty())
                || message
                    .content
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
            if starts_response && !results.is_empty() {
                if let Some(previous) = assistant.take() {
                    output.push(previous);
                }
                output.append(&mut results);
            }
            if let Some(previous) = assistant.as_mut() {
                previous.reasoning_details.extend(message.reasoning_details);
                if let Some(calls) = message.tool_calls {
                    previous
                        .tool_calls
                        .get_or_insert_with(Vec::new)
                        .extend(calls);
                }
                if let Some(text) = message.reasoning_content {
                    previous
                        .reasoning_content
                        .get_or_insert_with(String::new)
                        .push_str(&text);
                }
                if let Some(text) = message.content.and_then(|v| v.as_str().map(str::to_owned)) {
                    let mut content = previous
                        .content
                        .take()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    content.push_str(&text);
                    previous.content = Some(json!(content));
                }
            } else {
                assistant = Some(message);
            }
        } else if message.role == "tool" && assistant.is_some() {
            results.push(message);
        } else {
            if let Some(previous) = assistant.take() {
                output.push(previous);
            }
            output.append(&mut results);
            output.push(message);
        }
    }
    if let Some(previous) = assistant {
        output.push(previous);
    }
    output.append(&mut results);
    output
}
