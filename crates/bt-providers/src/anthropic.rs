use crate::SseEvent;
use async_stream::try_stream;
use bt_core::{
    BelltowerError, CompletionChunk, CompletionDelta, CompletionRequest, ConnectionStatus, Message,
    MessagePart, Result, Role, ThinkingConfig, TokenUsage, ToolSpec,
    traits::{BoxFuture, BoxStream, Provider},
};
use futures_util::StreamExt;
use reqwest::Client;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use url::Url;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u64 = 4096;

#[derive(Clone)]
pub struct AnthropicProvider {
    provider_id: String,
    base_url: Url,
    api_key: Option<String>,
    http: Client,
    pub(super) routes: crate::ProviderRoutes,
}

impl AnthropicProvider {
    pub fn new(
        provider_id: impl Into<String>,
        base_url: Url,
        api_key: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            provider_id: provider_id.into(),
            base_url,
            api_key,
            http: crate::shared_http_client(),
            routes: crate::ProviderRoutes::default(),
        })
    }

    fn messages_url(&self) -> Result<Url> {
        self.endpoint("v1/messages")
    }

    fn models_url(&self) -> Result<Url> {
        self.endpoint("v1/models")
    }

    fn endpoint(&self, path: &str) -> Result<Url> {
        let mut base = self.base_url.clone();
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        Ok(base.join(path)?)
    }

    fn build_request(&self, request: CompletionRequest) -> AnthropicMessagesRequest {
        let CompletionRequest {
            model,
            system_prompt,
            messages,
            tools,
            structured_output: _,
            max_tokens,
            temperature,
            thinking,
            ..
        } = request;
        let thinking = thinking.and_then(thinking_to_anthropic);
        let (system, messages) = messages_to_anthropic(system_prompt, messages, thinking.is_some());

        AnthropicMessagesRequest {
            model,
            system,
            messages,
            max_tokens: max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            stream: true,
            temperature,
            tools: (!tools.is_empty()).then(|| tools.iter().map(tool_spec_to_anthropic).collect()),
            thinking,
        }
    }
}

pub(super) fn replay_chars(target: &bt_core::ReplayTarget, message: &Message) -> usize {
    if !target.thinking_enabled || message.role == Role::System {
        return 0;
    }
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Reasoning {
                opaque_replay: Some(replay),
                ..
            } => anthropic_replay_block(replay),
            _ => None,
        })
        .map(|block| block.to_string().chars().count())
        .sum()
}

impl Provider for AnthropicProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn reasoning_replay_sizer(&self) -> Option<bt_core::ReplaySizer> {
        Some(replay_chars)
    }

    fn validate(&self) -> BoxFuture<'_, Result<ConnectionStatus>> {
        Box::pin(async move {
            let response = self
                .authorized(self.http.get(self.models_url()?))
                .send()
                .await
                .map_err(reqwest_error)?;
            if response.status().is_success() {
                Ok(ConnectionStatus::Healthy)
            } else {
                Ok(ConnectionStatus::Degraded {
                    reason: format!("unexpected status {}", response.status()),
                })
            }
        })
    }

    fn list_models(&self) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            let payload =
                crate::model_catalog(self.authorized(self.http.get(self.models_url()?))).await?;
            Ok(crate::catalog_rows(&payload)?
                .iter()
                .filter_map(crate::catalog_model_id)
                .map(ToOwned::to_owned)
                .collect())
        })
    }

    fn stream_completion(
        &self,
        request: CompletionRequest,
    ) -> BoxFuture<'_, Result<BoxStream<Result<CompletionChunk>>>> {
        Box::pin(async move {
            request.validate_image_inputs()?;
            let route = self.routes.route(&request, &self.provider_id);
            if let Some(tag) = &request.provider_endpoint {
                bt_core::model_capability::validate_provider_endpoint("anthropic", tag)?;
            }
            if request.seed.is_some() {
                return Err(BelltowerError::Unsupported(
                    "seed is not supported by this provider profile".into(),
                ));
            }
            if request.structured_output.is_some() {
                return Err(BelltowerError::Unsupported(
                    "structured output is not supported for anthropic yet".to_owned(),
                ));
            }
            let body = self.build_request(request);
            let request = self.authorized(self.http.post(self.messages_url()?));
            let mut transport =
                crate::transport::stream_sse(route, request, serde_json::to_value(body)?);
            let stream = try_stream! {
                let mut terminal = false;
                let mut state = AnthropicStreamState::default();

                while let Some(item) = transport.next().await {
                    let event = match item? {
                        crate::transport::SseItem::Evidence(chunk) => { yield chunk; continue; }
                        crate::transport::SseItem::Event(event) => event,
                    };
                    let value: Value = serde_json::from_str(&event.data)?;
                    let kind = value["type"].as_str().or(event.event.as_deref()).unwrap_or_default();
                    if kind == "error" { Err(BelltowerError::Provider("Anthropic stream error; see raw evidence".into()))?; }
                    terminal |= kind == "message_stop";
                    if let Some(reason) = value["delta"]["stop_reason"].as_str() {
                        let normalized = match reason {
                            "end_turn" | "stop_sequence" | "refusal" => bt_core::FinishReason::Stop,
                            "tool_use" => bt_core::FinishReason::ToolUse,
                            "max_tokens" => bt_core::FinishReason::MaxTokens,
                            _ => bt_core::FinishReason::Error,
                        };
                        yield crate::transport::finished(normalized, reason);
                    }
                    for mut output in completion_chunks_from_sse_event(&event, &mut state)? {
                        output.raw = None;
                        yield output;
                    }
                }
                if !terminal { Err(BelltowerError::Provider("Anthropic stream ended before message_stop".into()))?; }

                for mut output in state.flush_all() {
                    output.raw = None;
                    yield output;
                }
            };

            let stream: BoxStream<Result<CompletionChunk>> = Box::pin(stream);
            Ok(stream)
        })
    }
}

impl AnthropicProvider {
    fn authorized(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let request = request.header("anthropic-version", ANTHROPIC_VERSION);
        if let Some(api_key) = &self.api_key {
            request.header("x-api-key", api_key)
        } else {
            request
        }
    }
}

fn reqwest_error(error: reqwest::Error) -> BelltowerError {
    BelltowerError::Provider(error.to_string())
}

#[derive(Debug, Serialize)]
struct AnthropicMessagesRequest {
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    messages: Vec<AnthropicMessage>,
    max_tokens: u64,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<AnthropicTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<AnthropicThinking>,
}

#[derive(Debug, Serialize)]
struct AnthropicMessage {
    role: String,
    content: Vec<Value>,
}

#[derive(Debug, Serialize)]
struct AnthropicTool {
    name: String,
    description: String,
    input_schema: Value,
}

#[derive(Debug, Serialize)]
struct AnthropicThinking {
    #[serde(rename = "type")]
    kind: &'static str,
    budget_tokens: u64,
}

fn messages_to_anthropic(
    system_prompt: Option<String>,
    messages: Vec<Message>,
    include_thinking: bool,
) -> (Option<String>, Vec<AnthropicMessage>) {
    let mut system_parts = Vec::new();
    if let Some(system_prompt) = system_prompt.filter(|value| !value.trim().is_empty()) {
        system_parts.push(system_prompt);
    }

    let mut translated = Vec::<AnthropicMessage>::new();
    for message in messages {
        if message.role == Role::System {
            system_parts.push(render_system_message(&message.parts));
            continue;
        }

        let role = anthropic_role(&message.role);
        let content = message_to_anthropic_blocks(&message.parts, include_thinking);
        if content.is_empty() {
            continue;
        }

        if let Some(last) = translated.last_mut()
            && last.role == role
        {
            last.content.extend(content);
            continue;
        }

        translated.push(AnthropicMessage { role, content });
    }

    let system = (!system_parts.is_empty()).then(|| system_parts.join("\n\n"));
    (system, translated)
}

fn render_system_message(parts: &[MessagePart]) -> String {
    parts
        .iter()
        .filter_map(render_message_part_as_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn anthropic_role(role: &Role) -> String {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "user",
        Role::System => "user",
    }
    .to_owned()
}

fn message_to_anthropic_blocks(parts: &[MessagePart], include_thinking: bool) -> Vec<Value> {
    parts
        .iter()
        .flat_map(|part| message_part_to_anthropic_blocks(part, include_thinking))
        .collect()
}

/// A signed provider block captured at stream time, replayable only to the
/// provider that signed it.
fn anthropic_replay_block(replay: &Value) -> Option<&Value> {
    (replay.get("provider").and_then(Value::as_str) == Some("anthropic"))
        .then(|| replay.get("block"))
        .flatten()
}

fn image_block(image: &bt_core::ImageInput) -> Value {
    json!({"type":"image", "source":{"type":"base64","media_type":image.media_type,"data":image.data}})
}

fn message_part_to_anthropic_blocks(part: &MessagePart, include_thinking: bool) -> Vec<Value> {
    match part {
        MessagePart::Image { image } => vec![image_block(image)],
        MessagePart::Text { text } => vec![json!({
            "type": "text",
            "text": text,
        })],
        MessagePart::ToolCall { call } => vec![json!({
            "type": "tool_use",
            "id": call.call_id,
            "name": call.tool_name,
            "input": call.arguments,
        })],
        MessagePart::ToolResult { result } => vec![json!({
            "type": "tool_result",
            "tool_use_id": result.call_id,
            "is_error": result.is_error,
            "content": if result.images.is_empty() { json!(render_value_as_text(&result.output)) } else {
                let mut blocks = vec![json!({"type":"text","text":render_value_as_text(&result.output)})];
                blocks.extend(result.images.iter().map(image_block));
                Value::Array(blocks)
            },
        })],
        MessagePart::Refusal {
            text: Some(text), ..
        } => vec![json!({
            "type": "text",
            "text": text,
        })],
        MessagePart::Structured { value, .. } => vec![json!({
            "type": "text",
            "text": render_value_as_text(value),
        })],
        // Signed thinking / redacted-thinking blocks are replayed verbatim so
        // same-turn tool loops satisfy Anthropic's preserved-thinking rule.
        // Display-only reasoning parts (no opaque replay) and foreign-signed
        // blocks are omitted; when thinking is disabled on this request,
        // thinking blocks must not be sent at all.
        MessagePart::Reasoning {
            opaque_replay: Some(replay),
            ..
        } if include_thinking => anthropic_replay_block(replay)
            .cloned()
            .into_iter()
            .collect(),
        MessagePart::Reasoning { .. } | MessagePart::Refusal { text: None, .. } => Vec::new(),
    }
}

fn render_message_part_as_text(part: &MessagePart) -> Option<String> {
    match part {
        MessagePart::Image { image } => Some(image.label()),
        MessagePart::Text { text } => Some(text.clone()),
        MessagePart::ToolCall { call } => Some(format!(
            "Tool call {}({})",
            call.tool_name,
            render_value_as_text(&call.arguments)
        )),
        MessagePart::ToolResult { result } => Some(render_value_as_text(&result.output)),
        MessagePart::Refusal {
            text: Some(text), ..
        } => Some(text.clone()),
        MessagePart::Structured { value, .. } => Some(render_value_as_text(value)),
        MessagePart::Reasoning { .. } | MessagePart::Refusal { text: None, .. } => None,
    }
}

fn render_value_as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

fn tool_spec_to_anthropic(spec: &ToolSpec) -> AnthropicTool {
    AnthropicTool {
        name: spec.name.clone(),
        description: spec.description.clone(),
        input_schema: spec.parameters_schema.clone(),
    }
}

fn thinking_to_anthropic(thinking: ThinkingConfig) -> Option<AnthropicThinking> {
    if !thinking.enabled {
        return None;
    }

    Some(AnthropicThinking {
        kind: "enabled",
        budget_tokens: thinking.budget_tokens.unwrap_or(1_024),
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
struct AnthropicToolUseAccumulator {
    id: Option<String>,
    name: Option<String>,
    source_raw: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct AnthropicThinkingAccumulator {
    thinking: String,
    signature: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct AnthropicStreamState {
    tool_uses: BTreeMap<usize, AnthropicToolUseAccumulator>,
    thinking_blocks: BTreeMap<usize, AnthropicThinkingAccumulator>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    final_output_reported: bool,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    reasoning_tokens: Option<u64>,
}

impl AnthropicStreamState {
    fn flush_all(&mut self) -> Vec<CompletionChunk> {
        let indices = self.tool_uses.keys().copied().collect::<Vec<_>>();
        indices
            .into_iter()
            .filter_map(|index| {
                self.finish_tool_use(index)
                    .map(|(delta, source_raw)| CompletionChunk {
                        response_model: None,
                        reported_cost_usd: None,
                        serving_provider: None,
                        llm_call_ordinal: None,
                        deltas: vec![delta],
                        usage: None,
                        raw: source_raw,
                    })
            })
            .collect()
    }

    fn start_tool_use(
        &mut self,
        index: usize,
        block: &Value,
        raw_json: &Value,
    ) -> Option<CompletionDelta> {
        let accumulator = self.tool_uses.entry(index).or_default();
        accumulator.source_raw = Some(raw_json.clone());
        accumulator.id = block.get("id").and_then(Value::as_str).map(str::to_owned);
        accumulator.name = block.get("name").and_then(Value::as_str).map(str::to_owned);
        let (Some(call_id), Some(tool_name)) = (&accumulator.id, &accumulator.name) else {
            return None;
        };
        if call_id.trim().is_empty() || tool_name.trim().is_empty() {
            return None;
        }
        Some(CompletionDelta::OpenToolCall {
            call_id: call_id.clone(),
            tool_name: tool_name.clone(),
            arguments: block.get("input").cloned(),
        })
    }

    fn push_tool_input(
        &mut self,
        index: usize,
        partial_json: &str,
        raw_json: &Value,
    ) -> Option<CompletionDelta> {
        let accumulator = self.tool_uses.entry(index).or_default();
        accumulator.source_raw = Some(raw_json.clone());
        let call_id = accumulator.id.clone()?;
        Some(CompletionDelta::AppendToolCallArguments {
            call_id,
            partial_json: partial_json.to_owned(),
        })
    }

    fn finish_tool_use(&mut self, index: usize) -> Option<(CompletionDelta, Option<Value>)> {
        let accumulator = self.tool_uses.remove(&index)?;
        let id = accumulator.id?;
        Some((
            CompletionDelta::CloseToolCall { call_id: id },
            accumulator.source_raw,
        ))
    }

    fn start_thinking(&mut self, index: usize, initial_text: &str) {
        let accumulator = self.thinking_blocks.entry(index).or_default();
        accumulator.thinking.push_str(initial_text);
    }

    fn push_thinking(&mut self, index: usize, text: &str) {
        if let Some(accumulator) = self.thinking_blocks.get_mut(&index) {
            accumulator.thinking.push_str(text);
        }
    }

    fn push_signature(&mut self, index: usize, signature: &str) {
        if let Some(accumulator) = self.thinking_blocks.get_mut(&index) {
            accumulator.signature.push_str(signature);
        }
    }

    /// Closes a thinking block, returning the verbatim signed block for
    /// replay. Unsigned blocks yield nothing — without the signature the
    /// provider would reject the replay, and the display text was already
    /// streamed.
    fn finish_thinking(&mut self, index: usize) -> Option<Value> {
        let accumulator = self.thinking_blocks.remove(&index)?;
        if accumulator.signature.is_empty() {
            return None;
        }
        Some(serde_json::json!({
            "type": "thinking",
            "thinking": accumulator.thinking,
            "signature": accumulator.signature,
        }))
    }

    fn update_usage(&mut self, usage: &Value) {
        if let Some(prompt_tokens) = usage.get("input_tokens").and_then(Value::as_u64) {
            self.prompt_tokens = Some(prompt_tokens);
        }
        if let Some(completion_tokens) = usage.get("output_tokens").and_then(Value::as_u64) {
            self.completion_tokens = Some(completion_tokens);
        }
        if let Some(cache_read_tokens) =
            usage.get("cache_read_input_tokens").and_then(Value::as_u64)
        {
            self.cache_read_tokens = Some(cache_read_tokens);
        }
        if let Some(cache_write_tokens) = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
        {
            self.cache_write_tokens = Some(cache_write_tokens);
        }
        if let Some(reasoning_tokens) = usage
            .get("output_tokens_details")
            .and_then(|details| {
                details
                    .get("thinking_tokens")
                    .or_else(|| details.get("reasoning_tokens"))
            })
            .and_then(Value::as_u64)
        {
            self.reasoning_tokens = Some(reasoning_tokens);
        }
    }

    pub(crate) fn usage_snapshot(&self) -> Option<TokenUsage> {
        if self.prompt_tokens.is_none() && self.completion_tokens.is_none() {
            return None;
        }
        // Anthropic reports uncached input and both cache classes separately.
        let prompt_tokens = self
            .prompt_tokens
            .unwrap_or(0)
            .saturating_add(self.cache_read_tokens.unwrap_or(0))
            .saturating_add(self.cache_write_tokens.unwrap_or(0));
        let completion_tokens = self.completion_tokens.unwrap_or(0);
        let total_tokens = prompt_tokens.saturating_add(completion_tokens);
        Some(TokenUsage {
            reported: Some(self.prompt_tokens.is_some() && self.final_output_reported),
            prompt_tokens,
            completion_tokens,
            total_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens,
        })
    }
}

pub(crate) fn completion_chunks_from_sse_event(
    event: &SseEvent,
    state: &mut AnthropicStreamState,
) -> Result<Vec<CompletionChunk>> {
    let raw_json: Value = serde_json::from_str(&event.data)?;
    let event_type = raw_json
        .get("type")
        .and_then(Value::as_str)
        .or(event.event.as_deref())
        .unwrap_or_default();

    let mut chunks = Vec::new();
    match event_type {
        "message_start" => {
            if let Some(usage) = raw_json
                .get("message")
                .and_then(|message| message.get("usage"))
            {
                state.update_usage(usage);
            }
        }
        "message_delta" => {
            if let Some(usage) = raw_json.get("usage") {
                state.update_usage(usage);
                // message_start may already include a provisional output count.
                state.final_output_reported =
                    raw_json["delta"]["stop_reason"].is_string() && usage["output_tokens"].is_u64();
            }
            if let Some("refusal") = raw_json
                .get("delta")
                .and_then(|delta| delta.get("stop_reason"))
                .and_then(Value::as_str)
            {
                chunks.push(CompletionChunk {
                    response_model: None,
                    reported_cost_usd: None,
                    serving_provider: None,
                    llm_call_ordinal: None,
                    deltas: vec![CompletionDelta::AppendRefusal {
                        text: None,
                        provider_reason: Some("refusal".to_owned()),
                        opaque_metadata: raw_json.get("delta").cloned(),
                    }],
                    usage: None,
                    raw: None,
                });
            }
        }
        "content_block_start" => {
            let index = raw_json
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or_default() as usize;
            if let Some(block) = raw_json.get("content_block") {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            chunks.push(CompletionChunk {
                                response_model: None,
                                reported_cost_usd: None,
                                serving_provider: None,
                                llm_call_ordinal: None,
                                deltas: vec![CompletionDelta::AppendText {
                                    text: text.to_owned(),
                                }],
                                usage: None,
                                raw: None,
                            });
                        }
                    }
                    Some("thinking") => {
                        let text = block.get("thinking").and_then(Value::as_str).unwrap_or("");
                        state.start_thinking(index, text);
                        if !text.is_empty() {
                            chunks.push(CompletionChunk {
                                response_model: None,
                                reported_cost_usd: None,
                                serving_provider: None,
                                llm_call_ordinal: None,
                                deltas: vec![CompletionDelta::AppendReasoning {
                                    text: Some(text.to_owned()),
                                    summary: false,
                                    redacted: false,
                                    opaque_replay: None,
                                }],
                                usage: None,
                                raw: None,
                            });
                        }
                    }
                    Some("redacted_thinking") => {
                        // Redacted thinking arrives as one complete block;
                        // its opaque data is the replay material.
                        let opaque_replay = block.get("data").and_then(Value::as_str).map(|data| {
                            serde_json::json!({
                                "provider": "anthropic",
                                "block": {
                                    "type": "redacted_thinking",
                                    "data": data,
                                },
                            })
                        });
                        chunks.push(CompletionChunk {
                            response_model: None,
                            reported_cost_usd: None,
                            serving_provider: None,
                            llm_call_ordinal: None,
                            deltas: vec![CompletionDelta::AppendReasoning {
                                text: None,
                                summary: false,
                                redacted: true,
                                opaque_replay,
                            }],
                            usage: None,
                            raw: None,
                        });
                    }
                    Some("tool_use") => {
                        let delta =
                            state
                                .start_tool_use(index, block, &raw_json)
                                .ok_or_else(|| {
                                    BelltowerError::Provider(format!(
                                        "tool use at index {index} is missing its ID or name"
                                    ))
                                })?;
                        chunks.push(CompletionChunk {
                            response_model: None,
                            reported_cost_usd: None,
                            serving_provider: None,
                            llm_call_ordinal: None,
                            deltas: vec![delta],
                            usage: None,
                            raw: None,
                        });
                    }
                    _ => {}
                }
            }
        }
        "content_block_delta" => {
            let index = raw_json
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or_default() as usize;
            if let Some(delta) = raw_json.get("delta") {
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            chunks.push(CompletionChunk {
                                response_model: None,
                                reported_cost_usd: None,
                                serving_provider: None,
                                llm_call_ordinal: None,
                                deltas: vec![CompletionDelta::AppendText {
                                    text: text.to_owned(),
                                }],
                                usage: None,
                                raw: None,
                            });
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta.get("thinking").and_then(Value::as_str) {
                            state.push_thinking(index, text);
                            chunks.push(CompletionChunk {
                                response_model: None,
                                reported_cost_usd: None,
                                serving_provider: None,
                                llm_call_ordinal: None,
                                deltas: vec![CompletionDelta::AppendReasoning {
                                    text: Some(text.to_owned()),
                                    summary: false,
                                    redacted: false,
                                    opaque_replay: None,
                                }],
                                usage: None,
                                raw: None,
                            });
                        }
                    }
                    Some("signature_delta") => {
                        if let Some(signature) = delta.get("signature").and_then(Value::as_str) {
                            state.push_signature(index, signature);
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial_json) =
                            delta.get("partial_json").and_then(Value::as_str)
                            && let Some(delta) =
                                state.push_tool_input(index, partial_json, &raw_json)
                        {
                            chunks.push(CompletionChunk {
                                response_model: None,
                                reported_cost_usd: None,
                                serving_provider: None,
                                llm_call_ordinal: None,
                                deltas: vec![delta],
                                usage: None,
                                raw: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "content_block_stop" => {
            let index = raw_json
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or_default() as usize;
            if let Some((chunk, _source_raw)) = state.finish_tool_use(index) {
                chunks.push(CompletionChunk {
                    response_model: None,
                    reported_cost_usd: None,
                    serving_provider: None,
                    llm_call_ordinal: None,
                    deltas: vec![chunk],
                    usage: None,
                    raw: None,
                });
            }
            if let Some(block) = state.finish_thinking(index) {
                // The signed block closes as a discrete replay-bearing part
                // (opaque parts never coalesce with the streamed text part).
                chunks.push(CompletionChunk {
                    response_model: None,
                    reported_cost_usd: None,
                    serving_provider: None,
                    llm_call_ordinal: None,
                    deltas: vec![CompletionDelta::AppendReasoning {
                        text: None,
                        summary: false,
                        redacted: false,
                        opaque_replay: Some(serde_json::json!({
                            "provider": "anthropic",
                            "block": block,
                        })),
                    }],
                    usage: None,
                    raw: None,
                });
            }
        }
        _ => {}
    }

    if let Some(usage) = state.usage_snapshot().filter(|_| {
        matches!(
            event_type,
            "message_start" | "message_delta" | "message_stop"
        )
    }) {
        chunks.push(CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: Vec::new(),
            usage: Some(usage),
            raw: None,
        });
    }

    if chunks.is_empty() {
        chunks.push(CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: Vec::new(),
            usage: None,
            raw: None,
        });
    }

    Ok(attach_raw_to_all(chunks, raw_json))
}

fn attach_raw_to_all(mut chunks: Vec<CompletionChunk>, raw: Value) -> Vec<CompletionChunk> {
    for chunk in &mut chunks {
        if chunk.raw.is_none() {
            chunk.raw = Some(raw.clone());
        }
    }
    chunks
}

#[cfg(test)]
mod replay_tests;

#[cfg(test)]
mod tests;
