mod billing;
pub use billing::openrouter_generation_receipt;
mod catalog;
mod reasoning;
mod reasoning_audit;
mod request;
mod responses;
mod retention;

use self::request::{OpenAiChatRequest, build_chat_request, supports_structured_output};
use async_stream::try_stream;
use bt_core::{
    BelltowerError, CompletionChunk, CompletionDelta, CompletionRequest, ConnectionModelOption,
    ConnectionStatus, ModelEndpoint, Result, StructuredOutputSpec, TokenUsage,
    traits::{BoxFuture, BoxStream, Provider},
};
use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

#[derive(Clone)]
pub struct OpenAiCompatibleProvider {
    provider_id: String,
    base_url: Url,
    auth_token: Option<String>,
    http: Client,
    pub(super) routes: crate::ProviderRoutes,
}

impl OpenAiCompatibleProvider {
    pub fn new(
        provider_id: impl Into<String>,
        base_url: Url,
        auth_token: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            provider_id: provider_id.into(),
            base_url,
            auth_token,
            http: crate::shared_http_client(),
            routes: crate::ProviderRoutes::default(),
        })
    }

    fn chat_completions_url(&self) -> Result<Url> {
        self.endpoint("chat/completions")
    }

    fn models_url(&self) -> Result<Url> {
        self.endpoint("models")
    }

    fn endpoint(&self, path: &str) -> Result<Url> {
        let mut base = self.base_url.clone();
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        Ok(base.join(path)?)
    }

    fn build_request(&self, request: CompletionRequest) -> OpenAiChatRequest {
        build_chat_request(&self.provider_id, request)
    }
}

pub(super) fn reasoning_replay_sizer(profile: &str) -> Option<bt_core::ReplaySizer> {
    match profile {
        "openrouter" => {
            Some(|target, message| request::replay_chars("openrouter", target, message))
        }
        "kimi" => Some(|target, message| request::replay_chars("kimi", target, message)),
        "openai" => Some(responses::replay_chars),
        _ => None,
    }
}

impl Provider for OpenAiCompatibleProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn reasoning_replay_sizer(&self) -> Option<bt_core::ReplaySizer> {
        reasoning_replay_sizer(&self.provider_id)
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
            Ok(self
                .model_options()
                .await?
                .into_iter()
                .map(|m| m.model_id)
                .collect())
        })
    }

    fn model_options(&self) -> BoxFuture<'_, Result<Vec<ConnectionModelOption>>> {
        Box::pin(async move {
            let response = self
                .authorized(self.http.get(self.models_url()?))
                .send()
                .await
                .map_err(reqwest_error)?;
            let status = response.status();
            if !status.is_success() {
                return Err(BelltowerError::Provider(format!(
                    "model discovery failed with status {status}"
                )));
            }
            let payload = response.json::<Value>().await.map_err(reqwest_error)?;
            Ok(catalog::parse_model_options(
                payload,
                self.provider_id == "openrouter",
            ))
        })
    }

    fn model_endpoints<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Result<Vec<ModelEndpoint>>> {
        Box::pin(async move {
            if self.provider_id != "openrouter" {
                return Ok(Vec::new());
            }
            let url = catalog::endpoints_url(self.models_url()?, model)?;
            let response = self
                .authorized(self.http.get(url))
                .send()
                .await
                .map_err(reqwest_error)?
                .error_for_status()
                .map_err(reqwest_error)?;
            let mut endpoints =
                catalog::parse_endpoints(model, response.json().await.map_err(reqwest_error)?)?;
            retention::annotate(
                &self.http,
                &self.endpoint("endpoints/zdr")?,
                model,
                &mut endpoints,
            )
            .await;
            Ok(endpoints)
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
                bt_core::model_capability::validate_provider_endpoint(&self.provider_id, tag)?;
            }
            if request.structured_output.is_some() && !supports_structured_output(&self.provider_id)
            {
                return Err(BelltowerError::Unsupported(format!(
                    "structured output is not supported for provider `{}`",
                    self.provider_id
                )));
            }
            if request.seed.is_some()
                && !bt_core::model_capability::supports_seed(&self.provider_id, &request.model)
            {
                return Err(BelltowerError::Unsupported(
                    "seed is not supported by this provider profile".into(),
                ));
            }
            if request.structured_output.is_some() && !request.tools.is_empty() {
                return Err(BelltowerError::Unsupported(
                    "structured output is not supported together with tool calling yet".to_owned(),
                ));
            }
            if self.provider_id == "openai" {
                bt_core::model_capability::validate_openai_thinking(
                    &request.model,
                    request.thinking.as_ref(),
                )?;
                if bt_core::model_capability::openai_uses_responses(&request.model) {
                    let http = self.authorized(self.http.post(self.endpoint("responses")?));
                    return responses::stream(route, http, request);
                }
            }
            if self.provider_id == "kimi" {
                if request.model != "kimi-k3" {
                    return Err(BelltowerError::Unsupported(
                        "Kimi profile currently supports kimi-k3".into(),
                    ));
                }
                bt_core::model_capability::kimi_reasoning_effort(request.thinking.as_ref())?;
                if request.max_tokens.is_some_and(|n| n == 0 || n > 1_048_576) {
                    return Err(BelltowerError::Unsupported(
                        "Kimi completion budget must be between 1 and 1048576".into(),
                    ));
                }
            }
            let mut structured_output = request
                .structured_output
                .clone()
                .map(StructuredOutputAccumulator::new);
            let replay_model = (self.provider_id == "openrouter").then(|| request.model.clone());
            let provider_endpoint = request.provider_endpoint.clone();
            let body = serde_json::to_value(self.build_request(request))?;
            let request = self.authorized(self.http.post(self.chat_completions_url()?));
            let mut transport = crate::transport::stream_sse(route, request, body);
            let stream = try_stream! {
                let mut terminal = false;
                let mut finish_seen = false;
                let mut reasoning_details = replay_model.as_ref().map(|_| reasoning::ReasoningDetails::default());
                let mut tool_calls = Vec::new();
                while let Some(item) = transport.next().await {
                    let event = match item? {
                        crate::transport::SseItem::Evidence(chunk) => { yield chunk; continue; }
                        crate::transport::SseItem::Event(event) => event,
                    };
                    if event.data.trim() == "[DONE]" { terminal = true; }
                    let outputs = completion_chunks_from_sse_event(&event.data, &mut tool_calls, reasoning_details.as_mut())?;
                    for mut output in outputs {
                        finish_seen |= output.deltas.iter().any(|delta| matches!(delta, CompletionDelta::Finished { .. }));
                        output.raw = None;
                        if let Some(structured_output) = structured_output.as_mut() {
                            if let Some(output) = capture_structured_output_chunk(output, structured_output)? { yield output; }
                        } else { yield output; }
                    }
                }
                if !terminal || !finish_seen { Err(BelltowerError::Provider("completion stream ended without both finish_reason and [DONE]".into()))?; }

                for mut output in flush_tool_calls(&mut tool_calls) {
                    output.raw = None;
                    yield output;
                }

                if let (Some(details), Some(model)) = (reasoning_details, replay_model)
                    && let Some(delta) = details.replay(&model, provider_endpoint.as_deref())
                {
                    yield CompletionChunk { llm_call_ordinal: None, deltas: vec![delta], usage: None, raw: None, serving_provider: None, response_model: None, reported_cost_usd: None };
                }

                if let Some(structured_output) = structured_output.take() {
                    let finished_output = structured_output.finish()?;
                    if let Some(output) = finished_output {
                        yield output;
                    }
                }
            };

            let stream: BoxStream<Result<CompletionChunk>> = Box::pin(stream);
            Ok(if self.provider_id == "openrouter" {
                self.recover_stream_receipt(stream)
            } else {
                stream
            })
        })
    }
}

fn reqwest_error(error: reqwest::Error) -> BelltowerError {
    BelltowerError::Provider(error.to_string())
}

impl OpenAiCompatibleProvider {
    fn authorized(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(auth_token) = &self.auth_token {
            request.bearer_auth(auth_token)
        } else {
            request
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiStreamResponse {
    #[serde(default)]
    choices: Vec<OpenAiStreamChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiStreamChoice {
    #[serde(default)]
    delta: OpenAiStreamDelta,
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct OpenAiStreamDelta {
    content: Option<String>,
    refusal: Option<String>,
    // Reasoning field names vary by backend: ollama's OpenAI-compat layer
    // streams `reasoning`, DeepSeek/vLLM stream `reasoning_content`.
    reasoning: Option<String>,
    reasoning_content: Option<String>,
    reasoning_details: Option<Vec<Value>>,
    tool_calls: Option<Vec<OpenAiToolCallDelta>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiToolCallDelta {
    index: usize,
    id: Option<String>,
    function: Option<OpenAiToolCallFunctionDelta>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiToolCallFunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiUsage {
    #[serde(default, alias = "input_tokens")]
    prompt_tokens: Option<u64>,
    #[serde(default, alias = "output_tokens")]
    completion_tokens: Option<u64>,
    #[serde(default)]
    total_tokens: Option<u64>,
    #[serde(default, alias = "input_tokens_details")]
    prompt_tokens_details: Option<OpenAiPromptTokensDetails>,
    #[serde(default, alias = "output_tokens_details")]
    completion_tokens_details: Option<OpenAiCompletionTokensDetails>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiPromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiCompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ToolCallAccumulator {
    id: Option<String>,
    name: Option<String>,
    opened: bool,
    buffered_arguments: Vec<String>,
    source_raw: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
struct StructuredOutputAccumulator {
    schema_name: Option<String>,
    buffered_text: String,
    saw_refusal: bool,
    raw_evidence: Vec<Value>,
}

impl StructuredOutputAccumulator {
    fn new(spec: StructuredOutputSpec) -> Self {
        Self {
            schema_name: spec.schema_name,
            buffered_text: String::new(),
            saw_refusal: false,
            raw_evidence: Vec::new(),
        }
    }

    fn finish(self) -> Result<Option<CompletionChunk>> {
        if self.saw_refusal || self.buffered_text.trim().is_empty() {
            return Ok(None);
        }

        let value = serde_json::from_str(&self.buffered_text).map_err(|error| {
            BelltowerError::Provider(format!("structured output did not parse as JSON: {error}"))
        })?;
        let source_raw = self.raw_evidence.last().cloned();

        Ok(Some(CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: vec![CompletionDelta::SetStructuredOutput {
                schema_name: self.schema_name,
                value,
            }],
            usage: None,
            raw: source_raw,
        }))
    }
}

fn capture_structured_output_chunk(
    mut chunk: CompletionChunk,
    structured_output: &mut StructuredOutputAccumulator,
) -> Result<Option<CompletionChunk>> {
    let mut filtered_deltas = Vec::new();
    let mut captured_text = false;
    for delta in chunk.deltas {
        match delta {
            CompletionDelta::AppendText { text } => {
                structured_output.buffered_text.push_str(&text);
                captured_text = true;
            }
            CompletionDelta::AppendRefusal { .. } => {
                structured_output.saw_refusal = true;
                filtered_deltas.push(delta);
            }
            other => filtered_deltas.push(other),
        }
    }
    if captured_text && let Some(raw) = chunk.raw.as_ref() {
        structured_output.raw_evidence.push(raw.clone());
    }
    chunk.deltas = filtered_deltas;
    if chunk.deltas.is_empty()
        && chunk.usage.is_none()
        && chunk.reported_cost_usd.is_none()
        && chunk.raw.is_none()
        && chunk.serving_provider.is_none()
        && chunk.response_model.is_none()
    {
        return Ok(None);
    }
    Ok(Some(chunk))
}

fn completion_chunks_from_sse_event(
    data: &str,
    tool_calls: &mut Vec<ToolCallAccumulator>,
    mut replay: Option<&mut reasoning::ReasoningDetails>,
) -> Result<Vec<CompletionChunk>> {
    if data.trim() == "[DONE]" {
        return Ok(attach_raw_to_all(
            flush_tool_calls(tool_calls),
            Value::String("[DONE]".to_owned()),
        ));
    }

    let raw_json: Value = serde_json::from_str(data)?;
    // A gateway may accept the HTTP request, then fail inside the stream.
    // Keep the original event in transport evidence. Never retry from here
    // or copy the provider's untrusted message into the chat.
    if let Some(error) = raw_json.get("error").filter(|v| !v.is_null()).or_else(|| {
        raw_json["choices"]
            .as_array()?
            .iter()
            .find_map(|choice| choice.get("error").filter(|v| !v.is_null()))
    }) {
        let code = &error["code"];
        let status = code
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .or_else(|| code.as_str()?.parse::<u16>().ok())
            .and_then(|n| reqwest::StatusCode::from_u16(n).ok())
            .filter(|s| s.is_client_error() || s.is_server_error());
        let reason = status.map_or_else(|| "an error".to_owned(), |s| s.to_string());
        return Err(BelltowerError::Provider(format!(
            "Provider reported {reason} during streaming. See the recorded provider evidence."
        )));
    }
    let parsed: OpenAiStreamResponse = serde_json::from_value(raw_json.clone())?;
    let usage = parsed.usage.as_ref().and_then(token_usage_from_openai);
    let mut chunks = Vec::new();
    let mut should_flush_tool_calls = false;

    for mut choice in parsed.choices {
        for delta in reasoning::visible_deltas(&mut choice.delta, replay.as_deref_mut()) {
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

        if let Some(content) = choice.delta.content.filter(|value| !value.is_empty()) {
            chunks.push(CompletionChunk {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                llm_call_ordinal: None,
                deltas: vec![CompletionDelta::AppendText { text: content }],
                usage: None,
                raw: None,
            });
        }

        if let Some(refusal) = choice.delta.refusal.filter(|value| !value.is_empty()) {
            chunks.push(CompletionChunk {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                llm_call_ordinal: None,
                deltas: vec![CompletionDelta::AppendRefusal {
                    text: Some(refusal),
                    provider_reason: Some("refusal".to_owned()),
                    opaque_metadata: None,
                }],
                usage: None,
                raw: None,
            });
        }

        if let Some(deltas) = choice.delta.tool_calls {
            for delta in deltas {
                for semantic_delta in apply_tool_call_delta(tool_calls, delta, &raw_json) {
                    chunks.push(CompletionChunk {
                        response_model: None,
                        reported_cost_usd: None,
                        serving_provider: None,
                        llm_call_ordinal: None,
                        deltas: vec![semantic_delta],
                        usage: None,
                        raw: None,
                    });
                }
            }
        }

        if let Some(reason) = choice.finish_reason.as_deref() {
            let normalized = match reason {
                "stop" => bt_core::FinishReason::Stop,
                "tool_calls" => bt_core::FinishReason::ToolUse,
                "length" => bt_core::FinishReason::MaxTokens,
                _ => bt_core::FinishReason::Error,
            };
            chunks.push(crate::transport::finished(normalized, reason));
        }
        if matches!(choice.finish_reason.as_deref(), Some("tool_calls")) {
            should_flush_tool_calls = true;
        }
    }

    if should_flush_tool_calls {
        chunks.extend(attach_raw_to_all(
            flush_tool_calls(tool_calls),
            raw_json.clone(),
        ));
    }

    if let Some(usage) = usage {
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

    chunks[0].response_model = raw_json["model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if replay.is_some() {
        // OpenRouter's account charge includes any BYOK adjustment. Upstream
        // cost_details describe a different amount and are kept in the raw SSE.
        chunks[0].reported_cost_usd = raw_json["usage"]["cost"]
            .as_f64()
            .filter(|usd| usd.is_finite() && *usd >= 0.0);
        chunks[0].serving_provider = raw_json["provider"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    Ok(attach_raw_to_all(chunks, raw_json))
}

fn apply_tool_call_delta(
    accumulators: &mut Vec<ToolCallAccumulator>,
    delta: OpenAiToolCallDelta,
    raw_json: &Value,
) -> Vec<CompletionDelta> {
    while accumulators.len() <= delta.index {
        accumulators.push(ToolCallAccumulator::default());
    }

    let accumulator = &mut accumulators[delta.index];
    accumulator.source_raw = Some(raw_json.clone());
    let mut emitted = Vec::new();
    if let Some(id) = delta.id {
        accumulator.id = Some(id);
    }
    if let Some(function) = delta.function {
        if let Some(name) = function.name {
            accumulator.name = Some(name);
        }
        maybe_emit_tool_call_open(accumulator, &mut emitted);
        if let Some(arguments) = function.arguments {
            if accumulator.opened {
                if let Some(call_id) = &accumulator.id {
                    emitted.push(CompletionDelta::AppendToolCallArguments {
                        call_id: call_id.clone(),
                        partial_json: arguments,
                    });
                }
            } else {
                accumulator.buffered_arguments.push(arguments);
            }
        }
    }
    maybe_emit_tool_call_open(accumulator, &mut emitted);
    emitted
}

fn flush_tool_calls(accumulators: &mut Vec<ToolCallAccumulator>) -> Vec<CompletionChunk> {
    let mut chunks = Vec::new();
    for accumulator in accumulators.drain(..) {
        let Some(id) = accumulator.id else {
            continue;
        };
        let Some(name) = accumulator.name else {
            continue;
        };
        let mut deltas = Vec::new();
        if !accumulator.opened {
            deltas.push(CompletionDelta::OpenToolCall {
                call_id: id.clone(),
                tool_name: name,
                arguments: None,
            });
        }
        for buffered in accumulator.buffered_arguments {
            deltas.push(CompletionDelta::AppendToolCallArguments {
                call_id: id.clone(),
                partial_json: buffered,
            });
        }
        deltas.push(CompletionDelta::CloseToolCall { call_id: id });
        chunks.push(CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas,
            usage: None,
            raw: accumulator.source_raw,
        });
    }
    chunks
}

fn attach_raw_to_all(mut chunks: Vec<CompletionChunk>, raw: Value) -> Vec<CompletionChunk> {
    for chunk in &mut chunks {
        if chunk.raw.is_none() {
            chunk.raw = Some(raw.clone());
        }
    }
    chunks
}

fn maybe_emit_tool_call_open(
    accumulator: &mut ToolCallAccumulator,
    emitted: &mut Vec<CompletionDelta>,
) {
    if accumulator.opened {
        return;
    }
    let (Some(call_id), Some(tool_name)) = (&accumulator.id, &accumulator.name) else {
        return;
    };
    emitted.push(CompletionDelta::OpenToolCall {
        call_id: call_id.clone(),
        tool_name: tool_name.clone(),
        arguments: None,
    });
    accumulator.opened = true;
    for buffered in accumulator.buffered_arguments.drain(..) {
        emitted.push(CompletionDelta::AppendToolCallArguments {
            call_id: call_id.clone(),
            partial_json: buffered,
        });
    }
}

fn token_usage_from_openai(usage: &OpenAiUsage) -> Option<TokenUsage> {
    let prompt_tokens = usage.prompt_tokens?;
    let completion_tokens = usage.completion_tokens?;
    Some(TokenUsage {
        reported: Some(true),
        prompt_tokens,
        completion_tokens,
        total_tokens: usage
            .total_tokens
            .unwrap_or(prompt_tokens + completion_tokens),
        cache_read_tokens: usage
            .prompt_tokens_details
            .as_ref()
            .and_then(|d| d.cached_tokens),
        cache_write_tokens: None,
        reasoning_tokens: usage
            .completion_tokens_details
            .as_ref()
            .and_then(|d| d.reasoning_tokens),
    })
}

#[cfg(test)]
mod replay_tests;

#[cfg(test)]
mod tests;
