#![forbid(unsafe_code)]

mod image_capabilities;
pub use image_capabilities::ImageCapabilities;

use bt_core::{
    ApprovalDecision, ApprovalRequest, ApprovalRequirement, CompletionChunk, CompletionDelta,
    CompletionRequest, CompletionSummary, FinishReason, Message, MessagePart, Result, Role,
    SessionId, TokenUsage, ToolCall, ToolCallId, ToolContext, ToolExecutionMode,
    ToolInterruptBehavior, ToolResultEnvelope, push_message_part,
    traits::{ApprovalEvaluator, Provider},
};
use bt_tools::{BuiltInToolRegistry, FileVersions};
use camino::Utf8PathBuf;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tracing::{Instrument, info_span};

pub struct TurnLoop {
    image_capabilities: Arc<ImageCapabilities>,
    provider: Arc<dyn Provider>,
    tools: BuiltInToolRegistry,
    approvals: Arc<dyn ApprovalEvaluator>,
    prior_file_versions: Option<FileVersions>,
    pending_batch: Option<PendingToolBatch>,
}

/// Unstarted siblings of a durably resolved approval or input request.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingToolBatch {
    pub span_id: bt_core::SpanId,
    pub messages: Vec<Message>,
    pub file_versions: FileVersions,
}

#[derive(Clone, Debug, PartialEq)]
struct StreamingToolCallAccumulator {
    call_id: String,
    tool_name: String,
    initial_arguments: Option<Value>,
    partial_json: String,
}

enum ToolExecutionOutcome {
    Finished(ToolResultEnvelope),
    Cancelled(ToolResultEnvelope),
    Failed(bt_core::BelltowerError),
}

#[derive(Clone, Debug)]
pub struct TurnRequest {
    pub session_id: SessionId,
    pub project_root: Utf8PathBuf,
    pub request: CompletionRequest,
}

#[derive(Clone, Debug)]
pub struct TurnResult {
    pub messages: Vec<Message>,
    pub tool_results: Vec<ToolResultEnvelope>,
    pub usage: Option<TokenUsage>,
    pub approvals: Vec<TurnApproval>,
    pub approval_requests: Vec<TurnApprovalRequest>,
    pub input_requests: Vec<TurnInputRequest>,
    pub finish_reason: FinishReason,
}

#[derive(Clone, Debug)]
pub struct TurnApproval {
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub request: ApprovalRequest,
    pub decision: ApprovalDecision,
}

#[derive(Clone, Debug)]
pub struct TurnApprovalRequest {
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub request: ApprovalRequest,
}

#[derive(Clone, Debug)]
pub struct TurnInputRequest {
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub prompt: String,
    pub choices: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct TurnToolCallRequest<'a> {
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub arguments: Value,
    pub metadata: bt_core::ToolMetadata,
    pub batch_span: Option<bt_core::SpanId>,
    /// All proposals to commit with the first admission, in provider order.
    pub new_proposals: &'a [Message],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolCallRequestDisposition {
    Recorded,
    Cancelled,
}

/// Synchronously observes tool lifecycle boundaries before the turn can advance.
///
/// Returning an error aborts the turn. In particular, a request error prevents
/// execution and a result error prevents the result from entering model context.
pub trait ToolLifecycleObserver {
    /// All tools in the batch have resolved and steering has been admitted.
    /// The runtime may replace the working messages before the next request.
    fn prepare_after_tools<'a>(
        &'a mut self,
        _request: &'a mut CompletionRequest,
        _next_ordinal: u32,
        _previous_total: Option<u64>,
        _appended_from: usize,
    ) -> futures_util::future::BoxFuture<'a, Result<bool>> {
        Box::pin(async { Ok(true) })
    }

    /// Wait for the runtime's provider-request admission, including any shared
    /// spend limit. Returning false stops the turn before dispatch.
    fn admit_completion<'a>(
        &'a mut self,
        _call: &'a LlmCallStarted,
    ) -> futures_util::future::BoxFuture<'a, Result<bool>> {
        Box::pin(async { Ok(true) })
    }

    fn hydrate_images(&self, _request: &mut CompletionRequest) -> Result<()> {
        Ok(())
    }

    fn model_message(&self, message: Message) -> Message {
        message
    }

    fn followups_before_next_call(&mut self) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }

    fn assistant_message(&mut self, _message: &Message) -> Result<()> {
        Ok(())
    }

    fn tool_call_requested(
        &mut self,
        request: &TurnToolCallRequest,
        message: &Message,
    ) -> Result<ToolCallRequestDisposition>;

    fn tool_approval_requested(&mut self, request: &TurnApprovalRequest) -> Result<()>;

    fn tool_approval_resolved(&mut self, approval: &TurnApproval) -> Result<()>;

    fn tool_execution_finished(
        &mut self,
        result: &mut ToolResultEnvelope,
        message: &mut Message,
    ) -> Result<()>;
}

#[derive(Clone, Debug)]
pub struct LlmCallStarted {
    pub ordinal: u32,
    pub provider: String,
    pub model: String,
    pub message_count: u32,
    pub request: CompletionRequest,
}

#[derive(Clone, Debug)]
pub struct LlmCallFinished {
    pub ordinal: u32,
    pub summary: CompletionSummary,
}

struct NoopToolLifecycleObserver;

async fn wait_for_cancellation(signal: &bt_core::CancellationSignal) {
    while !signal.is_cancelled() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

fn cancelled_tool_result(tool_call: &ParsedToolCall) -> ToolResultEnvelope {
    ToolResultEnvelope {
        images: Vec::new(),
        call_id: tool_call.call_id.clone(),
        tool_name: tool_call.tool_name.clone(),
        is_error: true,
        output: json!({
            "error": {
                "code": "cancelled",
                "message": "tool execution cancelled before completion"
            },
            "cancelled": true
        }),
        duration_ms: None,
    }
}

impl ToolLifecycleObserver for NoopToolLifecycleObserver {
    fn tool_call_requested(
        &mut self,
        _request: &TurnToolCallRequest,
        _message: &Message,
    ) -> Result<ToolCallRequestDisposition> {
        Ok(ToolCallRequestDisposition::Recorded)
    }

    fn tool_approval_requested(&mut self, _request: &TurnApprovalRequest) -> Result<()> {
        Ok(())
    }

    fn tool_approval_resolved(&mut self, _approval: &TurnApproval) -> Result<()> {
        Ok(())
    }

    fn tool_execution_finished(
        &mut self,
        _result: &mut ToolResultEnvelope,
        _message: &mut Message,
    ) -> Result<()> {
        Ok(())
    }
}

impl TurnLoop {
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        tools: BuiltInToolRegistry,
        approvals: Arc<dyn ApprovalEvaluator>,
    ) -> Self {
        Self {
            provider,
            tools,
            approvals,
            image_capabilities: Arc::default(),
            prior_file_versions: None,
            pending_batch: None,
        }
    }

    #[must_use]
    pub fn with_image_capabilities(mut self, capabilities: Arc<ImageCapabilities>) -> Self {
        self.image_capabilities = capabilities;
        self
    }

    /// The runtime can supply the branch's observations before model-context compaction.
    #[must_use]
    pub fn with_file_versions(mut self, versions: FileVersions) -> Self {
        self.prior_file_versions = Some(versions);
        self
    }

    #[must_use]
    pub fn with_pending_batch(mut self, batch: Option<PendingToolBatch>) -> Self {
        self.pending_batch = batch;
        self
    }

    pub async fn run_turn(&self, turn: TurnRequest) -> Result<TurnResult> {
        self.run_turn_with_callbacks(turn, |_| Ok(()), |_| Ok(()), |_| Ok(()))
            .await
    }

    pub async fn run_turn_with_chunk_callback<F>(
        &self,
        turn: TurnRequest,
        mut on_chunk: F,
    ) -> Result<TurnResult>
    where
        F: FnMut(&CompletionChunk) -> Result<()>,
    {
        self.run_turn_with_callbacks(turn, |_| Ok(()), |chunk| on_chunk(chunk), |_| Ok(()))
            .await
    }

    pub async fn run_turn_with_callbacks<FStart, FChunk, FFinish>(
        &self,
        turn: TurnRequest,
        on_llm_call_started: FStart,
        on_chunk: FChunk,
        on_llm_call_finished: FFinish,
    ) -> Result<TurnResult>
    where
        FStart: FnMut(&LlmCallStarted) -> Result<()>,
        FChunk: FnMut(&CompletionChunk) -> Result<()>,
        FFinish: FnMut(&LlmCallFinished) -> Result<()>,
    {
        let mut tool_lifecycle = NoopToolLifecycleObserver;
        self.run_turn_with_tool_observer(
            turn,
            on_llm_call_started,
            on_chunk,
            on_llm_call_finished,
            &mut tool_lifecycle,
        )
        .await
    }

    pub async fn run_turn_with_tool_observer<FStart, FChunk, FFinish, O>(
        &self,
        turn: TurnRequest,
        on_llm_call_started: FStart,
        on_chunk: FChunk,
        on_llm_call_finished: FFinish,
        tool_lifecycle: &mut O,
    ) -> Result<TurnResult>
    where
        FStart: FnMut(&LlmCallStarted) -> Result<()>,
        FChunk: FnMut(&CompletionChunk) -> Result<()>,
        FFinish: FnMut(&LlmCallFinished) -> Result<()>,
        O: ToolLifecycleObserver + ?Sized,
    {
        self.run_turn_with_tool_observer_and_cancellation(
            turn,
            on_llm_call_started,
            on_chunk,
            on_llm_call_finished,
            tool_lifecycle,
            None,
        )
        .await
    }

    /// Runs a turn while observing a process-local cancellation signal owned
    /// by the runtime's exact active-turn claim. The event log, rather than
    /// this signal, remains the canonical cancellation authority.
    pub async fn run_turn_with_tool_observer_and_cancellation<FStart, FChunk, FFinish, O>(
        &self,
        mut turn: TurnRequest,
        mut on_llm_call_started: FStart,
        mut on_chunk: FChunk,
        mut on_llm_call_finished: FFinish,
        tool_lifecycle: &mut O,
        cancellation: Option<bt_core::CancellationSignal>,
    ) -> Result<TurnResult>
    where
        FStart: FnMut(&LlmCallStarted) -> Result<()>,
        FChunk: FnMut(&CompletionChunk) -> Result<()>,
        FFinish: FnMut(&LlmCallFinished) -> Result<()>,
        O: ToolLifecycleObserver + ?Sized,
    {
        let mut result = TurnResult {
            messages: Vec::new(),
            tool_results: Vec::new(),
            usage: None,
            approvals: Vec::new(),
            approval_requests: Vec::new(),
            input_requests: Vec::new(),
            finish_reason: FinishReason::Cancelled,
        };
        let mut llm_call_ordinal = 0_u32;
        let mut previous_total = None;
        let mut appended_from = turn.request.messages.len();
        let mut accepts_images = None;
        let mut file_versions = self
            .prior_file_versions
            .clone()
            .unwrap_or_else(|| FileVersions::from_messages(&turn.request.messages));

        if let Some(batch) = &self.pending_batch {
            if let Some(reason) = self
                .run_tool_batch(
                    &mut turn,
                    &batch.messages,
                    Some(batch.span_id),
                    false,
                    &batch.file_versions,
                    tool_lifecycle,
                    &cancellation,
                    &mut result,
                )
                .await?
            {
                result.finish_reason = reason;
                return Ok(result);
            }
            for completed in &result.tool_results {
                file_versions.observe(completed);
            }
        }

        loop {
            if cancellation
                .as_ref()
                .is_some_and(bt_core::CancellationSignal::is_cancelled)
            {
                return Ok(result);
            }
            let next_llm_call_ordinal = llm_call_ordinal + 1;
            if bt_core::is_context_maintenance(next_llm_call_ordinal) {
                return Err(bt_core::BelltowerError::InvalidState(
                    "turn exhausted its model call ordinals".into(),
                ));
            }
            if llm_call_ordinal > 0 || self.pending_batch.is_some() {
                let followups = tool_lifecycle.followups_before_next_call()?;
                turn.request.messages.extend(
                    followups
                        .into_iter()
                        .map(|message| tool_lifecycle.model_message(message)),
                );
                if !tool_lifecycle
                    .prepare_after_tools(
                        &mut turn.request,
                        next_llm_call_ordinal,
                        previous_total,
                        appended_from,
                    )
                    .await?
                {
                    return Ok(result);
                }
            }
            let provider_id = self.provider.provider_id().to_owned();
            let connection_id = turn.request.connection_id.to_string();
            let model_id = turn.request.model.clone();
            let message_count = turn.request.messages.len() as u32;
            let llm_span = info_span!(
                "llm_call",
                session_id = %turn.session_id,
                provider = %provider_id,
                connection_id = %connection_id,
                model = %model_id,
                message_count = turn.request.messages.len(),
                tool_count = turn.request.tools.len(),
            );
            appended_from = turn.request.messages.len();
            let mut outbound = turn.request.clone();
            let has_images = outbound
                .messages
                .iter()
                .any(|message| message.images().next().is_some());
            if has_images && accepts_images.is_none() {
                let lookup = self.image_capabilities.accepts(
                    &outbound.connection_id,
                    &model_id,
                    self.provider.model_options(),
                );
                accepts_images = Some(match &cancellation {
                    Some(signal) => tokio::select! {
                        _ = wait_for_cancellation(signal) => return Ok(result),
                        accepts = lookup => accepts,
                    },
                    None => lookup.await,
                });
            }
            if has_images && accepts_images == Some(false) {
                outbound.omit_unsupported_images();
            }
            let started_call = LlmCallStarted {
                ordinal: next_llm_call_ordinal,
                provider: provider_id.clone(),
                model: model_id.clone(),
                message_count,
                request: outbound.clone(),
            };
            on_llm_call_started(&started_call)?;
            let admitted = match &cancellation {
                Some(signal) => tokio::select! {
                    biased;
                    () = wait_for_cancellation(signal) => return Ok(result),
                    admitted = tool_lifecycle.admit_completion(&started_call) => admitted?,
                },
                None => tool_lifecycle.admit_completion(&started_call).await?,
            };
            if !admitted {
                return Ok(result);
            }
            let started_at = std::time::Instant::now();
            let mut observed_usage = None;
            let mut reported_cost_usd = None;
            let mut serving_provider = None;
            let mut response_model = None;
            let response_future = async {
                tool_lifecycle.hydrate_images(&mut outbound)?;
                let stream = self.provider.stream_completion(outbound).await?;
                self.collect_response(
                    stream,
                    next_llm_call_ordinal,
                    &mut |chunk: &CompletionChunk| {
                        on_chunk(chunk)?;
                        if let Some(usd) = chunk.reported_cost_usd {
                            reported_cost_usd = Some(usd);
                        }
                        if let Some(name) = &chunk.serving_provider {
                            serving_provider = Some(name.clone());
                        }
                        if let Some(model) = &chunk.response_model {
                            response_model = Some(model.clone());
                        }
                        if let Some(usage) = &chunk.usage {
                            observed_usage = Some(usage.clone());
                        }
                        Ok(())
                    },
                )
                .await
            }
            .instrument(llm_span);
            let response = if let Some(signal) = cancellation.as_ref() {
                tokio::select! {
                    biased;
                    () = wait_for_cancellation(signal) => None,
                    response = response_future => {
                        if signal.is_cancelled() {
                            None
                        } else {
                            Some(response)
                        }
                    },
                }
            } else {
                Some(response_future.await)
            };
            let response = match response {
                Some(Ok(response)) => Some(response),
                Some(Err(error)) => {
                    on_llm_call_finished(&LlmCallFinished {
                        ordinal: next_llm_call_ordinal,
                        summary: CompletionSummary {
                            response_model,
                            reported_cost_usd,
                            serving_provider,
                            provider: provider_id,
                            model: model_id,
                            finish_reason: FinishReason::Error,
                            usage: observed_usage.unwrap_or_else(zero_token_usage),
                            cost: None,
                            latency_ms: started_at.elapsed().as_millis() as u64,
                        },
                    })?;
                    return Err(error);
                }
                None => None,
            };
            let Some(response) = response else {
                let summary = CompletionSummary {
                    response_model,
                    reported_cost_usd,
                    serving_provider,
                    provider: provider_id,
                    model: model_id,
                    finish_reason: FinishReason::Cancelled,
                    usage: observed_usage.unwrap_or_else(zero_token_usage),
                    cost: None,
                    latency_ms: started_at.elapsed().as_millis() as u64,
                };
                on_llm_call_finished(&LlmCallFinished {
                    ordinal: next_llm_call_ordinal,
                    summary,
                })?;
                return Ok(result);
            };
            if cancellation
                .as_ref()
                .is_some_and(bt_core::CancellationSignal::is_cancelled)
            {
                let summary = CompletionSummary {
                    response_model,
                    reported_cost_usd,
                    serving_provider,
                    provider: provider_id,
                    model: model_id,
                    finish_reason: FinishReason::Cancelled,
                    usage: response.usage.unwrap_or_else(zero_token_usage),
                    cost: None,
                    latency_ms: started_at.elapsed().as_millis() as u64,
                };
                on_llm_call_finished(&LlmCallFinished {
                    ordinal: next_llm_call_ordinal,
                    summary,
                })?;
                return Ok(result);
            }
            llm_call_ordinal = next_llm_call_ordinal;
            let summary = CompletionSummary {
                response_model,
                reported_cost_usd,
                serving_provider,
                provider: provider_id,
                model: model_id,
                finish_reason: response.finish_reason.clone(),
                usage: response.usage.clone().unwrap_or_else(zero_token_usage),
                cost: None,
                latency_ms: started_at.elapsed().as_millis() as u64,
            };
            on_llm_call_finished(&LlmCallFinished {
                ordinal: llm_call_ordinal,
                summary: summary.clone(),
            })?;
            result.usage = merge_turn_usage(result.usage, Some(summary.usage.clone()));
            previous_total = response
                .usage
                .as_ref()
                .filter(|u| u.reported != Some(false))
                .map(|u| u.total_tokens);

            let missing_final_output = response.finish_reason == FinishReason::Stop
                && response.tool_calls.is_empty()
                && !response.assistant_parts.iter().any(|part| match part {
                    MessagePart::Text { text } => !text.trim().is_empty(),
                    MessagePart::Structured { .. } | MessagePart::Refusal { .. } => true,
                    _ => false,
                });
            if !response.assistant_parts.is_empty() {
                let message = Message::new(Role::Assistant, response.assistant_parts);
                tool_lifecycle.assistant_message(&message)?;
                turn.request.messages.push(message.clone());
                result.messages.push(message);
            }

            if missing_final_output {
                return Err(bt_core::BelltowerError::Provider(
                    "model stopped without a final answer, structured output, or refusal".into(),
                ));
            }
            if response.tool_calls.is_empty() {
                result.finish_reason = response.finish_reason;
                return Ok(result);
            }

            let mut ids = std::collections::HashSet::new();
            if response
                .tool_calls
                .iter()
                .any(|call| !ids.insert(&call.call_id))
            {
                return Err(bt_core::BelltowerError::Provider(
                    "model returned duplicate tool call IDs in one response".into(),
                ));
            }
            if let Some(call) = response.tool_calls.iter().find(|call| {
                !started_call
                    .request
                    .tools
                    .iter()
                    .any(|spec| spec.name == call.tool_name)
            }) {
                return Err(bt_core::BelltowerError::Provider(format!(
                    "model requested tool `{}` that was not offered on this call",
                    call.tool_name
                )));
            }
            let messages = response
                .tool_calls
                .into_iter()
                .map(|mut call| {
                    call.arguments = normalize_tool_arguments(call.arguments);
                    Message::from_part(Role::Assistant, MessagePart::ToolCall { call })
                })
                .collect::<Vec<_>>();
            let batch_span = (messages.len() > 1).then(bt_core::SpanId::new);
            let start = result.tool_results.len();
            if let Some(reason) = self
                .run_tool_batch(
                    &mut turn,
                    &messages,
                    batch_span,
                    true,
                    &file_versions,
                    tool_lifecycle,
                    &cancellation,
                    &mut result,
                )
                .await?
            {
                result.finish_reason = reason;
                return Ok(result);
            }
            for completed in &result.tool_results[start..] {
                file_versions.observe(completed);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_tool_batch<O: ToolLifecycleObserver + ?Sized>(
        &self,
        turn: &mut TurnRequest,
        messages: &[Message],
        batch_span: Option<bt_core::SpanId>,
        fresh: bool,
        file_versions: &FileVersions,
        tool_lifecycle: &mut O,
        cancellation: &Option<bt_core::CancellationSignal>,
        outcome: &mut TurnResult,
    ) -> Result<Option<FinishReason>> {
        for (index, message) in messages.iter().enumerate() {
            let call = message.tool_call().ok_or_else(|| {
                bt_core::BelltowerError::InvalidState("tool proposal is missing its call".into())
            })?;
            let parsed = ParsedToolCall {
                session_id: turn.session_id,
                call_id: ToolCallId::new(&call.call_id),
                tool_name: call.tool_name.clone(),
                arguments: call.arguments.clone(),
            };
            let tool = self.tools.get(&parsed.tool_name).ok_or_else(|| {
                bt_core::BelltowerError::Unsupported(format!("unknown tool `{}`", parsed.tool_name))
            })?;
            let spec = tool.spec();
            let requirement = tool.approval_requirement(&parsed.arguments);
            let input_request =
                matches!(spec.metadata.execution_mode, ToolExecutionMode::UserInput)
                    .then(|| parse_input_request(&parsed))
                    .transpose()?;
            let request_disposition = tool_lifecycle.tool_call_requested(
                &TurnToolCallRequest {
                    call_id: parsed.call_id.clone(),
                    tool_name: parsed.tool_name.clone(),
                    arguments: parsed.arguments.clone(),
                    metadata: spec.metadata.clone(),
                    batch_span,
                    new_proposals: if fresh && index == 0 { messages } else { &[] },
                },
                message,
            )?;
            if request_disposition == ToolCallRequestDisposition::Cancelled {
                return Ok(Some(FinishReason::Cancelled));
            }
            if fresh && index == 0 {
                turn.request.messages.extend_from_slice(messages);
                outcome.messages.extend_from_slice(messages);
            }

            if cancellation
                .as_ref()
                .is_some_and(bt_core::CancellationSignal::is_cancelled)
            {
                let mut result = cancelled_tool_result(&parsed);
                let mut message = tool_result_message(result.clone());
                tool_lifecycle.tool_execution_finished(&mut result, &mut message)?;
                outcome.messages.push(message);
                outcome.tool_results.push(result);
                return Ok(Some(FinishReason::Cancelled));
            }

            if let Some(input_request) = input_request {
                outcome.input_requests.push(input_request);
                return Ok(Some(FinishReason::ToolUse));
            }

            let approval_outcome = match self.approval_outcome(&parsed, requirement, spec.metadata)
            {
                Ok(outcome) => outcome,
                Err(error) => {
                    observe_tool_lifecycle_failure(tool_lifecycle, &parsed, &error)?;
                    return Err(error);
                }
            };
            let result = match approval_outcome {
                ApprovalOutcome::NotNeeded => {
                    self.execute_tool_call(
                        &parsed,
                        &turn.project_root,
                        file_versions,
                        cancellation.clone(),
                    )
                    .await
                }
                ApprovalOutcome::Approved(request, decision) => {
                    let approval = TurnApproval {
                        call_id: parsed.call_id.clone(),
                        tool_name: parsed.tool_name.clone(),
                        request,
                        decision,
                    };
                    if let Err(error) = tool_lifecycle.tool_approval_resolved(&approval) {
                        observe_tool_lifecycle_failure(tool_lifecycle, &parsed, &error)?;
                        return Err(error);
                    }
                    outcome.approvals.push(approval);
                    self.execute_tool_call(
                        &parsed,
                        &turn.project_root,
                        file_versions,
                        cancellation.clone(),
                    )
                    .await
                }
                ApprovalOutcome::Denied(request, decision) => {
                    let approval = TurnApproval {
                        call_id: parsed.call_id.clone(),
                        tool_name: parsed.tool_name.clone(),
                        request,
                        decision: decision.clone(),
                    };
                    if let Err(error) = tool_lifecycle.tool_approval_resolved(&approval) {
                        observe_tool_lifecycle_failure(tool_lifecycle, &parsed, &error)?;
                        return Err(error);
                    }
                    outcome.approvals.push(approval);
                    ToolExecutionOutcome::Finished(tool_error_result(
                        &parsed,
                        bt_core::BelltowerError::InvalidState(format!(
                            "tool `{}` was denied",
                            parsed.tool_name
                        )),
                    ))
                }
                ApprovalOutcome::Pending(request) => {
                    let approval_request = TurnApprovalRequest {
                        call_id: parsed.call_id.clone(),
                        tool_name: parsed.tool_name.clone(),
                        request,
                    };
                    if let Err(error) = tool_lifecycle.tool_approval_requested(&approval_request) {
                        observe_tool_lifecycle_failure(tool_lifecycle, &parsed, &error)?;
                        return Err(error);
                    }
                    outcome.approval_requests.push(approval_request);
                    return Ok(Some(FinishReason::ToolUse));
                }
            };
            let (mut result, cancelled_during_tool) = match result {
                ToolExecutionOutcome::Finished(result) => (result, false),
                ToolExecutionOutcome::Cancelled(result) => (result, true),
                ToolExecutionOutcome::Failed(error) => (tool_error_result(&parsed, error), false),
            };
            let mut message = tool_result_message(result.clone());
            tool_lifecycle.tool_execution_finished(&mut result, &mut message)?;
            self.tools
                .include_catalogue_result(&mut turn.request.tools, &result);
            turn.request
                .messages
                .push(tool_lifecycle.model_message(message.clone()));
            outcome.messages.push(message);
            outcome.tool_results.push(result);
            if cancelled_during_tool
                || cancellation
                    .as_ref()
                    .is_some_and(bt_core::CancellationSignal::is_cancelled)
            {
                return Ok(Some(FinishReason::Cancelled));
            }
        }
        Ok(None)
    }

    async fn collect_response<F>(
        &self,
        mut stream: bt_core::traits::BoxStream<Result<CompletionChunk>>,
        llm_call_ordinal: u32,
        on_chunk: &mut F,
    ) -> Result<CollectedResponse>
    where
        F: FnMut(&CompletionChunk) -> Result<()>,
    {
        let mut assistant_parts = Vec::new();
        let mut tool_calls = Vec::new();
        let mut open_tool_calls = Vec::new();
        let mut usage = None;
        let mut provider_finish = None;

        while let Some(chunk) = stream.next().await {
            let mut chunk = chunk?;
            chunk.llm_call_ordinal = Some(llm_call_ordinal);
            on_chunk(&chunk)?;
            if let Some(chunk_usage) = chunk.usage.clone() {
                usage = Some(chunk_usage);
            }
            for delta in &chunk.deltas {
                match delta {
                    CompletionDelta::Finished { reason, .. } => {
                        provider_finish = Some(reason.clone())
                    }
                    CompletionDelta::AppendText { text } => {
                        push_message_part(
                            &mut assistant_parts,
                            MessagePart::Text { text: text.clone() },
                        );
                    }
                    CompletionDelta::AppendReasoning {
                        text,
                        summary,
                        redacted,
                        opaque_replay,
                    } => {
                        push_message_part(
                            &mut assistant_parts,
                            MessagePart::Reasoning {
                                text: text.clone(),
                                summary: *summary,
                                redacted: *redacted,
                                opaque_replay: opaque_replay.clone(),
                            },
                        );
                    }
                    CompletionDelta::AppendRefusal {
                        text,
                        provider_reason,
                        opaque_metadata,
                    } => {
                        push_message_part(
                            &mut assistant_parts,
                            MessagePart::Refusal {
                                text: text.clone(),
                                provider_reason: provider_reason.clone(),
                                opaque_metadata: opaque_metadata.clone(),
                            },
                        );
                    }
                    CompletionDelta::SetStructuredOutput { schema_name, value } => {
                        assistant_parts.push(MessagePart::Structured {
                            schema_name: schema_name.clone(),
                            value: value.clone(),
                        });
                    }
                    CompletionDelta::OpenToolCall {
                        call_id,
                        tool_name,
                        arguments,
                    } => open_tool_call(
                        &mut open_tool_calls,
                        call_id.clone(),
                        tool_name.clone(),
                        arguments.clone(),
                    ),
                    CompletionDelta::AppendToolCallArguments {
                        call_id,
                        partial_json,
                    } => append_tool_call_arguments(&mut open_tool_calls, call_id, partial_json)?,
                    CompletionDelta::CloseToolCall { call_id } => {
                        if let Some(tool_call) = close_tool_call(&mut open_tool_calls, call_id)? {
                            tool_calls.push(tool_call);
                        }
                    }
                }
            }
        }

        if matches!(provider_finish, Some(FinishReason::Error)) {
            return Err(bt_core::BelltowerError::Provider(
                "provider reported an unsuccessful completion; see raw evidence".into(),
            ));
        }
        if matches!(provider_finish, Some(FinishReason::MaxTokens)) {
            tool_calls.clear();
        } else {
            tool_calls.extend(finish_open_tool_calls(open_tool_calls)?);
        }

        let finish_reason = provider_finish.unwrap_or({
            if tool_calls.is_empty() {
                FinishReason::Stop
            } else {
                FinishReason::ToolUse
            }
        });

        Ok(CollectedResponse {
            assistant_parts,
            tool_calls,
            usage,
            finish_reason,
        })
    }

    async fn execute_tool_call(
        &self,
        tool_call: &ParsedToolCall,
        project_root: &Utf8PathBuf,
        file_versions: &FileVersions,
        cancellation: Option<bt_core::CancellationSignal>,
    ) -> ToolExecutionOutcome {
        let tool_span = info_span!(
            "tool_execution",
            session_id = %tool_call.session_id,
            tool_name = %tool_call.tool_name,
            call_id = %tool_call.call_id,
            project_root = %project_root,
        );
        let outcome = async {
            let tool = self.tools.get(&tool_call.tool_name).ok_or_else(|| {
                bt_core::BelltowerError::Unsupported(format!(
                    "unknown tool `{}`",
                    tool_call.tool_name
                ))
            })?;
            let interrupt_behavior = tool.spec().metadata.interrupt_behavior;
            if cancellation
                .as_ref()
                .is_some_and(bt_core::CancellationSignal::is_cancelled)
            {
                return Ok(ToolExecutionOutcome::Cancelled(cancelled_tool_result(
                    tool_call,
                )));
            }
            let execution = tool.execute(
                execution_arguments(tool_call),
                ToolContext {
                    project_root: project_root.clone(),
                    session_id: Some(tool_call.session_id),
                    cancellation: cancellation.clone(),
                    expected_file_hash: if tool_call.tool_name == "write" {
                        file_versions.for_write(project_root, &tool_call.arguments)
                    } else {
                        None
                    },
                },
            );
            if matches!(interrupt_behavior, ToolInterruptBehavior::Immediate)
                && let Some(signal) = cancellation.as_ref()
            {
                return tokio::select! {
                    biased;
                    () = wait_for_cancellation(signal) => Ok(ToolExecutionOutcome::Cancelled(
                        cancelled_tool_result(tool_call),
                    )),
                    result = execution => result.map(ToolExecutionOutcome::Finished),
                };
            }
            let result = execution.await?;
            if cancellation
                .as_ref()
                .is_some_and(bt_core::CancellationSignal::is_cancelled)
            {
                // WaitForCompletion retains the real terminal result. A
                // TerminateProcess tool is responsible for returning its own
                // cancellation result after stopping its process tree.
                if matches!(interrupt_behavior, ToolInterruptBehavior::WaitForCompletion) {
                    return Ok(ToolExecutionOutcome::Cancelled(result));
                }
                return Ok(ToolExecutionOutcome::Cancelled(result));
            }
            Ok(ToolExecutionOutcome::Finished(result))
        }
        .instrument(tool_span)
        .await;
        match outcome {
            Ok(outcome) => outcome,
            Err(error) => ToolExecutionOutcome::Failed(error),
        }
    }

    fn approval_outcome(
        &self,
        tool_call: &ParsedToolCall,
        requirement: ApprovalRequirement,
        tool_metadata: bt_core::ToolMetadata,
    ) -> Result<ApprovalOutcome> {
        if matches!(requirement, ApprovalRequirement::Never) {
            return Ok(ApprovalOutcome::NotNeeded);
        }

        let request = ApprovalRequest {
            session_id: tool_call.session_id,
            call_id: tool_call.call_id.clone(),
            tool_name: tool_call.tool_name.clone(),
            arguments: tool_call.arguments.clone(),
            requirement,
            tool_metadata,
            requested_at: time::OffsetDateTime::now_utc(),
        };

        match self.approvals.evaluate(&request)? {
            Some(decision @ ApprovalDecision::Approved { .. }) => {
                Ok(ApprovalOutcome::Approved(request, decision))
            }
            Some(decision @ ApprovalDecision::Denied { .. }) => {
                Ok(ApprovalOutcome::Denied(request, decision))
            }
            None => Ok(ApprovalOutcome::Pending(request)),
        }
    }
}

struct CollectedResponse {
    assistant_parts: Vec<MessagePart>,
    tool_calls: Vec<ToolCall>,
    usage: Option<TokenUsage>,
    finish_reason: FinishReason,
}

enum ApprovalOutcome {
    NotNeeded,
    Approved(ApprovalRequest, ApprovalDecision),
    Denied(ApprovalRequest, ApprovalDecision),
    Pending(ApprovalRequest),
}

fn parse_input_request(tool_call: &ParsedToolCall) -> Result<TurnInputRequest> {
    let prompt = tool_call
        .arguments
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            bt_core::BelltowerError::Tool("ask tool call is missing `question`".to_owned())
        })?
        .to_owned();
    let choices = tool_call
        .arguments
        .get("choices")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(TurnInputRequest {
        call_id: tool_call.call_id.clone(),
        tool_name: tool_call.tool_name.clone(),
        prompt,
        choices,
    })
}

fn merge_turn_usage(existing: Option<TokenUsage>, next: Option<TokenUsage>) -> Option<TokenUsage> {
    match (existing, next) {
        (Some(existing), Some(next)) => Some(TokenUsage {
            reported: bt_core::combine_usage_reporting(existing.reported, next.reported),
            prompt_tokens: existing.prompt_tokens + next.prompt_tokens,
            completion_tokens: existing.completion_tokens + next.completion_tokens,
            total_tokens: existing.total_tokens + next.total_tokens,
            cache_read_tokens: combine_optional_usage(
                existing.cache_read_tokens,
                next.cache_read_tokens,
            ),
            cache_write_tokens: combine_optional_usage(
                existing.cache_write_tokens,
                next.cache_write_tokens,
            ),
            reasoning_tokens: combine_optional_usage(
                existing.reasoning_tokens,
                next.reasoning_tokens,
            ),
        }),
        (Some(existing), None) => Some(existing),
        (None, Some(next)) => Some(next),
        (None, None) => None,
    }
}

fn combine_optional_usage(existing: Option<u64>, next: Option<u64>) -> Option<u64> {
    match (existing, next) {
        (Some(existing), Some(next)) => Some(existing + next),
        (Some(existing), None) => Some(existing),
        (None, Some(next)) => Some(next),
        (None, None) => None,
    }
}

fn zero_token_usage() -> TokenUsage {
    TokenUsage {
        reported: Some(false),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
    }
}

struct ParsedToolCall {
    session_id: SessionId,
    call_id: ToolCallId,
    tool_name: String,
    arguments: Value,
}

fn normalize_tool_arguments(arguments: Value) -> Value {
    match arguments {
        Value::Object(mut object) => {
            object.remove("call_id");
            Value::Object(object)
        }
        other => other,
    }
}

fn tool_error_result(
    tool_call: &ParsedToolCall,
    error: bt_core::BelltowerError,
) -> ToolResultEnvelope {
    ToolResultEnvelope {
        images: Vec::new(),
        call_id: tool_call.call_id.clone(),
        tool_name: tool_call.tool_name.clone(),
        is_error: true,
        output: serde_json::json!({ "error": error.to_string() }),
        duration_ms: None,
    }
}

fn observe_tool_lifecycle_failure<O>(
    observer: &mut O,
    tool_call: &ParsedToolCall,
    error: &bt_core::BelltowerError,
) -> Result<()>
where
    O: ToolLifecycleObserver + ?Sized,
{
    let mut result = ToolResultEnvelope {
        images: Vec::new(),
        call_id: tool_call.call_id.clone(),
        tool_name: tool_call.tool_name.clone(),
        is_error: true,
        output: serde_json::json!({
            "error": {
                "class": error.class(),
                "code": error.code(),
                "message": error.to_string(),
                "retryable": error.retryable(),
            }
        }),
        duration_ms: None,
    };
    let mut message = tool_result_message(result.clone());
    observer.tool_execution_finished(&mut result, &mut message)
}

fn tool_result_message(result: ToolResultEnvelope) -> Message {
    Message {
        participant: None,
        message_id: bt_core::MessageId::new(),
        role: Role::Tool,
        parts: vec![MessagePart::ToolResult { result }],
        created_at: time::OffsetDateTime::now_utc(),
    }
}

fn execution_arguments(tool_call: &ParsedToolCall) -> Value {
    match tool_call.arguments.clone() {
        Value::Object(mut object) => {
            object.insert("call_id".to_owned(), json!(tool_call.call_id.to_string()));
            Value::Object(object)
        }
        value => json!({
            "call_id": tool_call.call_id.to_string(),
            "input": value,
        }),
    }
}

fn open_tool_call(
    open_tool_calls: &mut Vec<StreamingToolCallAccumulator>,
    call_id: String,
    tool_name: String,
    arguments: Option<Value>,
) {
    if let Some(existing) = open_tool_calls
        .iter_mut()
        .find(|existing| existing.call_id == call_id)
    {
        existing.tool_name = tool_name;
        if arguments.is_some() {
            existing.initial_arguments = arguments;
        }
        return;
    }

    open_tool_calls.push(StreamingToolCallAccumulator {
        call_id,
        tool_name,
        initial_arguments: arguments,
        partial_json: String::new(),
    });
}

fn append_tool_call_arguments(
    open_tool_calls: &mut [StreamingToolCallAccumulator],
    call_id: &str,
    partial_json: &str,
) -> Result<()> {
    let tool_call = open_tool_calls
        .iter_mut()
        .find(|existing| existing.call_id == call_id)
        .ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "tool call `{call_id}` received arguments before open"
            ))
        })?;
    tool_call.partial_json.push_str(partial_json);
    Ok(())
}

fn close_tool_call(
    open_tool_calls: &mut Vec<StreamingToolCallAccumulator>,
    call_id: &str,
) -> Result<Option<ToolCall>> {
    let Some(index) = open_tool_calls
        .iter()
        .position(|existing| existing.call_id == call_id)
    else {
        return Err(bt_core::BelltowerError::InvalidState(format!(
            "tool call `{call_id}` closed before open"
        )));
    };
    let accumulator = open_tool_calls.remove(index);
    Ok(Some(finalize_tool_call(accumulator)?))
}

fn finish_open_tool_calls(
    open_tool_calls: Vec<StreamingToolCallAccumulator>,
) -> Result<Vec<ToolCall>> {
    open_tool_calls
        .into_iter()
        .map(finalize_tool_call)
        .collect()
}

fn finalize_tool_call(accumulator: StreamingToolCallAccumulator) -> Result<ToolCall> {
    if accumulator.call_id.trim().is_empty() {
        return Err(bt_core::BelltowerError::InvalidState(
            "tool call missing `id`".to_owned(),
        ));
    }
    if accumulator.tool_name.trim().is_empty() {
        return Err(bt_core::BelltowerError::InvalidState(
            "tool call missing `name`".to_owned(),
        ));
    }

    let arguments = if !accumulator.partial_json.trim().is_empty() {
        serde_json::from_str(&accumulator.partial_json)
            .unwrap_or(Value::String(accumulator.partial_json))
    } else {
        accumulator
            .initial_arguments
            .unwrap_or_else(|| serde_json::json!({}))
    };

    Ok(ToolCall {
        call_id: accumulator.call_id,
        tool_name: accumulator.tool_name,
        arguments,
    })
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn token_limit_never_finalizes_or_executes_partial_tools() {
        let turn_loop = TurnLoop::new(
            Arc::new(MockProvider::new(Vec::new())),
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );
        let chunks = vec![
            CompletionChunk {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                llm_call_ordinal: None,
                deltas: vec![
                    CompletionDelta::OpenToolCall {
                        call_id: "partial".into(),
                        tool_name: "shell".into(),
                        arguments: None,
                    },
                    CompletionDelta::AppendToolCallArguments {
                        call_id: "partial".into(),
                        partial_json: "{invalid".into(),
                    },
                ],
                usage: None,
                raw: None,
            },
            CompletionChunk {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                llm_call_ordinal: None,
                deltas: vec![CompletionDelta::Finished {
                    reason: bt_core::FinishReason::MaxTokens,
                    provider_reason: "length".into(),
                }],
                usage: None,
                raw: None,
            },
        ];
        let mut recorded = Vec::new();
        let response = turn_loop
            .collect_response(
                Box::pin(futures_util::stream::iter(chunks.into_iter().map(Ok))),
                1,
                &mut |chunk| {
                    recorded.push(chunk.clone());
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert!(response.tool_calls.is_empty());
        assert_eq!(response.finish_reason, bt_core::FinishReason::MaxTokens);
        assert_eq!(recorded.len(), 2);
    }

    use super::{ToolLifecycleObserver, TurnLoop, TurnRequest, TurnToolCallRequest};
    use bt_core::{
        ApprovalDecision, ApprovalDecisionSource, ApprovalRequest, ApprovalRequirement,
        ApprovalScope, BelltowerError, CompletionChunk, CompletionDelta, CompletionRequest,
        ConnectionId, ConnectionStatus, Result, Role, SessionId, ToolContext, ToolDisplayGroup,
        ToolExecutionMode, ToolInterruptBehavior, ToolMetadata, ToolResultEnvelope, ToolRiskClass,
        ToolSpec,
        traits::{ApprovalEvaluator, BoxFuture, BoxStream, Provider, ToolExecutor},
    };
    use bt_tools::BuiltInToolRegistry;
    use camino::Utf8PathBuf;
    use futures_util::stream;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    struct MockProvider {
        responses: Mutex<VecDeque<Vec<CompletionChunk>>>,
        call_count: AtomicUsize,
        lifecycle_events: Option<Arc<Mutex<Vec<String>>>>,
    }

    struct HeldProvider {
        call_count: AtomicUsize,
    }

    impl Provider for HeldProvider {
        fn provider_id(&self) -> &str {
            "held"
        }

        fn validate(&self) -> BoxFuture<'_, Result<ConnectionStatus>> {
            Box::pin(async { Ok(ConnectionStatus::Healthy) })
        }

        fn stream_completion(
            &self,
            _request: CompletionRequest,
        ) -> BoxFuture<'_, Result<BoxStream<Result<CompletionChunk>>>> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(Box::pin(stream::pending()) as BoxStream<Result<CompletionChunk>>)
            })
        }
    }

    struct HeldImmediateTool;

    impl ToolExecutor for HeldImmediateTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "held_immediate".to_owned(),
                description: "hold until cancelled".to_owned(),
                parameters_schema: json!({"type": "object"}),
                metadata: ToolMetadata {
                    risk_class: ToolRiskClass::Safe,
                    is_read_only: true,
                    is_concurrency_safe: true,
                    interrupt_behavior: ToolInterruptBehavior::Immediate,
                    execution_mode: ToolExecutionMode::Immediate,
                    should_defer: false,
                    catalogue_tags: Vec::new(),
                    display_group: ToolDisplayGroup::Execution,
                },
            }
        }

        fn approval_requirement(&self, _arguments: &serde_json::Value) -> ApprovalRequirement {
            ApprovalRequirement::Never
        }

        fn execute(
            &self,
            _arguments: serde_json::Value,
            _context: ToolContext,
        ) -> bt_core::ToolFuture<'_> {
            Box::pin(std::future::pending())
        }
    }

    impl MockProvider {
        fn new(responses: Vec<Vec<CompletionChunk>>) -> Self {
            Self {
                responses: Mutex::new(VecDeque::from(responses)),
                call_count: AtomicUsize::new(0),
                lifecycle_events: None,
            }
        }

        fn recording(
            responses: Vec<Vec<CompletionChunk>>,
            lifecycle_events: Arc<Mutex<Vec<String>>>,
        ) -> Self {
            Self {
                responses: Mutex::new(VecDeque::from(responses)),
                call_count: AtomicUsize::new(0),
                lifecycle_events: Some(lifecycle_events),
            }
        }

        fn call_count(&self) -> usize {
            self.call_count.load(Ordering::SeqCst)
        }
    }

    impl Provider for MockProvider {
        fn provider_id(&self) -> &str {
            "mock"
        }

        fn validate(&self) -> BoxFuture<'_, Result<ConnectionStatus>> {
            Box::pin(async { Ok(ConnectionStatus::Healthy) })
        }

        fn stream_completion(
            &self,
            _request: CompletionRequest,
        ) -> BoxFuture<'_, Result<BoxStream<Result<CompletionChunk>>>> {
            Box::pin(async move {
                let call_number = self.call_count.fetch_add(1, Ordering::SeqCst) + 1;
                if let Some(events) = &self.lifecycle_events {
                    events
                        .lock()
                        .expect("lock")
                        .push(format!("provider_call_{call_number}"));
                }
                let response = self
                    .responses
                    .lock()
                    .expect("lock")
                    .pop_front()
                    .unwrap_or_default();
                let stream: BoxStream<Result<CompletionChunk>> =
                    Box::pin(stream::iter(response.into_iter().map(Ok)));
                Ok(stream)
            })
        }
    }

    struct TestToolLifecycleObserver {
        events: Arc<Mutex<Vec<String>>>,
        fail_request: bool,
        cancel_request: bool,
        fail_approval_requested: bool,
        fail_approval_resolved: bool,
        fail_result: bool,
    }

    impl TestToolLifecycleObserver {
        fn new(fail_request: bool, fail_result: bool) -> Self {
            Self {
                events: Arc::new(Mutex::new(Vec::new())),
                fail_request,
                cancel_request: false,
                fail_approval_requested: false,
                fail_approval_resolved: false,
                fail_result,
            }
        }

        fn failing_approval_requested() -> Self {
            Self {
                events: Arc::new(Mutex::new(Vec::new())),
                fail_request: false,
                cancel_request: false,
                fail_approval_requested: true,
                fail_approval_resolved: false,
                fail_result: false,
            }
        }

        fn failing_approval_resolved() -> Self {
            Self {
                events: Arc::new(Mutex::new(Vec::new())),
                fail_request: false,
                cancel_request: false,
                fail_approval_requested: false,
                fail_approval_resolved: true,
                fail_result: false,
            }
        }

        fn recording(events: Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                events,
                fail_request: false,
                cancel_request: false,
                fail_approval_requested: false,
                fail_approval_resolved: false,
                fail_result: false,
            }
        }

        fn cancelling_request() -> Self {
            Self {
                events: Arc::new(Mutex::new(Vec::new())),
                fail_request: false,
                cancel_request: true,
                fail_approval_requested: false,
                fail_approval_resolved: false,
                fail_result: false,
            }
        }
    }

    impl ToolLifecycleObserver for TestToolLifecycleObserver {
        fn tool_call_requested(
            &mut self,
            request: &TurnToolCallRequest,
            _message: &bt_core::Message,
        ) -> Result<super::ToolCallRequestDisposition> {
            self.events
                .lock()
                .expect("lock")
                .push(format!("tool_requested:{}", request.call_id));
            if self.fail_request {
                return Err(BelltowerError::Storage(
                    "tool request observation failed".to_owned(),
                ));
            }
            if self.cancel_request {
                return Ok(super::ToolCallRequestDisposition::Cancelled);
            }
            Ok(super::ToolCallRequestDisposition::Recorded)
        }

        fn tool_approval_requested(&mut self, request: &super::TurnApprovalRequest) -> Result<()> {
            self.events
                .lock()
                .expect("lock")
                .push(format!("approval_requested:{}", request.call_id));
            if self.fail_approval_requested {
                return Err(BelltowerError::Storage(
                    "approval request observation failed".to_owned(),
                ));
            }
            Ok(())
        }

        fn tool_approval_resolved(&mut self, approval: &super::TurnApproval) -> Result<()> {
            self.events
                .lock()
                .expect("lock")
                .push(format!("approval_resolved:{}", approval.call_id));
            if self.fail_approval_resolved {
                return Err(BelltowerError::Storage(
                    "approval resolution observation failed".to_owned(),
                ));
            }
            Ok(())
        }

        fn tool_execution_finished(
            &mut self,
            result: &mut ToolResultEnvelope,
            _message: &mut bt_core::Message,
        ) -> Result<()> {
            self.events
                .lock()
                .expect("lock")
                .push(format!("tool_finished:{}", result.call_id));
            if self.fail_result {
                return Err(BelltowerError::Storage(
                    "tool result observation failed".to_owned(),
                ));
            }
            Ok(())
        }
    }

    struct PendingApprovalEvaluator;

    impl ApprovalEvaluator for PendingApprovalEvaluator {
        fn evaluate(&self, _request: &ApprovalRequest) -> Result<Option<ApprovalDecision>> {
            Ok(None)
        }
    }

    struct AlwaysApproveEvaluator;

    impl ApprovalEvaluator for AlwaysApproveEvaluator {
        fn evaluate(&self, _request: &ApprovalRequest) -> Result<Option<ApprovalDecision>> {
            Ok(Some(ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Runtime,
            }))
        }
    }

    struct FailingApprovalEvaluator;

    impl ApprovalEvaluator for FailingApprovalEvaluator {
        fn evaluate(&self, _request: &ApprovalRequest) -> Result<Option<ApprovalDecision>> {
            Err(BelltowerError::Storage(
                "approval evaluation failed".to_owned(),
            ))
        }
    }

    #[derive(Clone)]
    struct AskTool;

    impl ToolExecutor for AskTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "ask".to_owned(),
                description: "Ask the human for input".to_owned(),
                parameters_schema: json!({
                    "type": "object",
                    "required": ["question"],
                    "properties": {
                        "question": {"type": "string"},
                        "choices": {
                            "type": "array",
                            "items": {"type": "string"}
                        }
                    }
                }),
                metadata: ToolMetadata {
                    risk_class: ToolRiskClass::Safe,
                    is_read_only: true,
                    is_concurrency_safe: false,
                    execution_mode: ToolExecutionMode::UserInput,
                    interrupt_behavior: ToolInterruptBehavior::Immediate,
                    should_defer: false,
                    catalogue_tags: vec!["ask".to_owned(), "input".to_owned()],
                    display_group: ToolDisplayGroup::Interaction,
                },
            }
        }

        fn approval_requirement(
            &self,
            _arguments: &serde_json::Value,
        ) -> bt_core::ApprovalRequirement {
            bt_core::ApprovalRequirement::Never
        }

        fn execute(
            &self,
            _arguments: serde_json::Value,
            _context: ToolContext,
        ) -> bt_core::traits::ToolFuture<'_> {
            Box::pin(async move {
                unreachable!("ask tool should pause before execution");
            })
        }
    }

    fn tool_call_chunk(
        call_id: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> CompletionChunk {
        CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: vec![
                CompletionDelta::OpenToolCall {
                    call_id: call_id.to_owned(),
                    tool_name: tool_name.to_owned(),
                    arguments: Some(arguments),
                },
                CompletionDelta::CloseToolCall {
                    call_id: call_id.to_owned(),
                },
            ],
            usage: None,
            raw: None,
        }
    }

    fn text_chunk(text: &str) -> CompletionChunk {
        CompletionChunk {
            response_model: None,
            reported_cost_usd: None,
            serving_provider: None,
            llm_call_ordinal: None,
            deltas: vec![CompletionDelta::AppendText {
                text: text.to_owned(),
            }],
            usage: None,
            raw: None,
        }
    }

    async fn assert_pre_execution_failure_is_terminalized(
        approvals: Arc<dyn ApprovalEvaluator>,
        mut observer: TestToolLifecycleObserver,
        expected_events: &[&str],
    ) {
        let root = TempDir::new().expect("tempdir");
        let project_root =
            Utf8PathBuf::from_path_buf(root.path().to_path_buf()).expect("utf8 path");
        let provider = Arc::new(MockProvider::new(vec![vec![tool_call_chunk(
            "call-approval-failure",
            "write",
            json!({
                "path": "should-not-exist.txt",
                "content": "not durable"
            }),
        )]]));
        let turn_loop = TurnLoop::new(provider.clone(), BuiltInToolRegistry::new(), approvals);

        let error = turn_loop
            .run_turn_with_tool_observer(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: project_root.clone(),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "write a file")],
                        tools: BuiltInToolRegistry::new().specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
            )
            .await
            .expect_err("approval boundary should fail the turn");

        assert!(matches!(error, BelltowerError::Storage(_)));
        assert_eq!(provider.call_count(), 1);
        assert!(!project_root.join("should-not-exist.txt").exists());
        assert_eq!(
            observer.events.lock().expect("lock").as_slice(),
            expected_events
        );
    }

    #[tokio::test]
    async fn approval_evaluator_failure_closes_committed_tool_request() {
        assert_pre_execution_failure_is_terminalized(
            Arc::new(FailingApprovalEvaluator),
            TestToolLifecycleObserver::new(false, false),
            &[
                "tool_requested:call-approval-failure",
                "tool_finished:call-approval-failure",
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn approval_request_observer_failure_closes_committed_tool_request() {
        assert_pre_execution_failure_is_terminalized(
            Arc::new(PendingApprovalEvaluator),
            TestToolLifecycleObserver::failing_approval_requested(),
            &[
                "tool_requested:call-approval-failure",
                "approval_requested:call-approval-failure",
                "tool_finished:call-approval-failure",
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn approval_resolution_observer_failure_closes_committed_tool_request() {
        assert_pre_execution_failure_is_terminalized(
            Arc::new(AlwaysApproveEvaluator),
            TestToolLifecycleObserver::failing_approval_resolved(),
            &[
                "tool_requested:call-approval-failure",
                "approval_resolved:call-approval-failure",
                "tool_finished:call-approval-failure",
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn tool_request_observer_failure_prevents_execution() {
        let root = TempDir::new().expect("tempdir");
        let project_root =
            Utf8PathBuf::from_path_buf(root.path().to_path_buf()).expect("utf8 path");
        let provider = Arc::new(MockProvider::new(vec![vec![tool_call_chunk(
            "call-request-failure",
            "write",
            json!({
                "path": "should-not-exist.txt",
                "content": "not durable"
            }),
        )]]));
        let turn_loop = TurnLoop::new(
            provider.clone(),
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );
        let mut observer = TestToolLifecycleObserver::new(true, false);

        let error = turn_loop
            .run_turn_with_tool_observer(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: project_root.clone(),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "write a file")],
                        tools: BuiltInToolRegistry::new().specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
            )
            .await
            .expect_err("request observation should fail the turn");

        assert!(matches!(error, BelltowerError::Storage(_)));
        assert_eq!(provider.call_count(), 1);
        assert!(!project_root.join("should-not-exist.txt").exists());
    }

    #[tokio::test]
    async fn unoffered_tool_rejects_the_whole_batch_before_proposal_or_execution() {
        let root = TempDir::new().unwrap();
        let project_root = Utf8PathBuf::from_path_buf(root.path().to_owned()).unwrap();
        let provider = Arc::new(MockProvider::new(vec![vec![
            tool_call_chunk(
                "first",
                "write",
                json!({"path":"first.txt", "content":"early"}),
            ),
            tool_call_chunk("unoffered", "ask", json!({"question":"Continue?"})),
        ]]));
        let mut registry = BuiltInToolRegistry::new();
        let offered = registry.specs();
        registry.register(AskTool);
        let turn_loop = TurnLoop::new(provider.clone(), registry, Arc::new(AlwaysApproveEvaluator));
        let mut observer = TestToolLifecycleObserver::new(false, false);
        let error = turn_loop
            .run_turn_with_tool_observer(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: project_root.clone(),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".into(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "write a file")],
                        tools: offered,
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, BelltowerError::Provider(msg) if msg.contains("`ask`") && msg.contains("not offered"))
        );
        assert!(observer.events.lock().unwrap().is_empty());
        assert!(!project_root.join("first.txt").exists());
        assert_eq!(provider.call_count(), 1);
    }

    #[tokio::test]
    async fn tool_result_observer_failure_prevents_reentry_and_sibling_execution() {
        let root = TempDir::new().expect("tempdir");
        let project_root =
            Utf8PathBuf::from_path_buf(root.path().to_path_buf()).expect("utf8 path");
        let provider = Arc::new(MockProvider::new(vec![
            vec![
                tool_call_chunk(
                    "call-first",
                    "write",
                    json!({
                        "path": "first.txt",
                        "content": "executed"
                    }),
                ),
                tool_call_chunk(
                    "call-sibling",
                    "write",
                    json!({
                        "path": "sibling.txt",
                        "content": "must not execute"
                    }),
                ),
            ],
            vec![text_chunk("provider re-entry must not happen")],
        ]));
        let turn_loop = TurnLoop::new(
            provider.clone(),
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );
        let mut observer = TestToolLifecycleObserver::new(false, true);

        let error = turn_loop
            .run_turn_with_tool_observer(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: project_root.clone(),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "write two files")],
                        tools: BuiltInToolRegistry::new().specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
            )
            .await
            .expect_err("result observation should fail the turn");

        assert!(matches!(error, BelltowerError::Storage(_)));
        assert_eq!(provider.call_count(), 1);
        assert_eq!(
            std::fs::read_to_string(project_root.join("first.txt").as_std_path())
                .expect("first tool should execute"),
            "executed"
        );
        assert!(!project_root.join("sibling.txt").exists());
    }

    #[tokio::test]
    async fn terminal_tool_observation_precedes_provider_reentry() {
        let root = TempDir::new().expect("tempdir");
        let project_root =
            Utf8PathBuf::from_path_buf(root.path().to_path_buf()).expect("utf8 path");
        let events = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(MockProvider::recording(
            vec![
                vec![tool_call_chunk(
                    "call-success",
                    "write",
                    json!({
                        "path": "observed.txt",
                        "content": "durable boundary"
                    }),
                )],
                vec![text_chunk("done")],
            ],
            events.clone(),
        ));
        let turn_loop = TurnLoop::new(
            provider.clone(),
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );
        let mut observer = TestToolLifecycleObserver::recording(events.clone());

        let result = turn_loop
            .run_turn_with_tool_observer(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root,
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "write a file")],
                        tools: BuiltInToolRegistry::new().specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
            )
            .await
            .expect("turn should complete");

        assert_eq!(provider.call_count(), 2);
        assert_eq!(result.tool_results.len(), 1);
        assert_eq!(
            *events.lock().expect("lock"),
            vec![
                "provider_call_1".to_owned(),
                "tool_requested:call-success".to_owned(),
                "approval_resolved:call-success".to_owned(),
                "tool_finished:call-success".to_owned(),
                "provider_call_2".to_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn pending_approval_is_reported_in_turn_result() {
        let provider = Arc::new(MockProvider::new(vec![
            vec![tool_call_chunk(
                "call-1",
                "write",
                json!({
                    "path": "note.txt",
                    "content": "hi"
                }),
            )],
            vec![text_chunk("waiting on approval")],
        ]));
        let turn_loop = TurnLoop::new(
            provider,
            BuiltInToolRegistry::new(),
            Arc::new(PendingApprovalEvaluator),
        );

        let result = turn_loop
            .run_turn(TurnRequest {
                session_id: SessionId::new(),
                project_root: Utf8PathBuf::from("."),
                request: CompletionRequest {
                    provider_endpoint: None,
                    connection_id: ConnectionId::new("local"),
                    model: "test".to_owned(),
                    system_prompt: None,
                    messages: vec![bt_core::Message::text(Role::User, "write a file")],
                    tools: BuiltInToolRegistry::new().specs(),
                    structured_output: None,
                    max_tokens: None,
                    seed: None,
                    temperature: None,
                    thinking: None,
                },
            })
            .await
            .expect("turn should complete");

        assert_eq!(result.approval_requests.len(), 1);
        assert!(result.tool_results.is_empty());
        assert!(result.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-1")
        }));
    }

    #[tokio::test]
    async fn pending_approval_suspends_later_tool_calls_in_same_response() {
        let provider = Arc::new(MockProvider::new(vec![vec![
            tool_call_chunk(
                "call-pending",
                "write",
                json!({
                    "path": "note.txt",
                    "content": "hi"
                }),
            ),
            tool_call_chunk(
                "call-later",
                "read",
                json!({
                    "path": "note.txt"
                }),
            ),
        ]]));
        let turn_loop = TurnLoop::new(
            provider,
            BuiltInToolRegistry::new(),
            Arc::new(PendingApprovalEvaluator),
        );

        let result = turn_loop
            .run_turn(TurnRequest {
                session_id: SessionId::new(),
                project_root: Utf8PathBuf::from("."),
                request: CompletionRequest {
                    provider_endpoint: None,
                    connection_id: ConnectionId::new("local"),
                    model: "test".to_owned(),
                    system_prompt: None,
                    messages: vec![bt_core::Message::text(Role::User, "write a file")],
                    tools: BuiltInToolRegistry::new().specs(),
                    structured_output: None,
                    max_tokens: None,
                    seed: None,
                    temperature: None,
                    thinking: None,
                },
            })
            .await
            .expect("turn should pause");

        assert_eq!(result.approval_requests.len(), 1);
        assert!(result.tool_results.is_empty());
        assert!(result.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-pending")
        }));
        assert!(result.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-later")
        }));
    }

    #[tokio::test]
    async fn tool_execution_injects_call_id_for_built_in_tools() {
        let root = TempDir::new().expect("tempdir");
        let project_root =
            Utf8PathBuf::from_path_buf(root.path().to_path_buf()).expect("utf8 path");
        let provider = Arc::new(MockProvider::new(vec![
            vec![tool_call_chunk(
                "call-2",
                "write",
                json!({
                    "path": "note.txt",
                    "content": "hello"
                }),
            )],
            vec![text_chunk("done")],
        ]));
        let turn_loop = TurnLoop::new(
            provider,
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );

        let result = turn_loop
            .run_turn(TurnRequest {
                session_id: SessionId::new(),
                project_root: project_root.clone(),
                request: CompletionRequest {
                    provider_endpoint: None,
                    connection_id: ConnectionId::new("local"),
                    model: "test".to_owned(),
                    system_prompt: None,
                    messages: vec![bt_core::Message::text(Role::User, "write a file")],
                    tools: BuiltInToolRegistry::new().specs(),
                    structured_output: None,
                    max_tokens: None,
                    seed: None,
                    temperature: None,
                    thinking: None,
                },
            })
            .await
            .expect("turn should complete");

        assert_eq!(result.approvals.len(), 1);
        assert!(!result.tool_results[0].is_error);
        assert_eq!(
            std::fs::read_to_string(project_root.join("note.txt").as_std_path()).expect("file"),
            "hello"
        );
    }

    #[tokio::test]
    async fn sibling_read_cannot_authorize_a_write_until_the_model_sees_its_result() {
        let dir = TempDir::new().unwrap();
        let project_root = Utf8PathBuf::from_path_buf(dir.path().into()).unwrap();
        std::fs::write(project_root.join("settings.toml"), "exposure_ms = 3\n").unwrap();
        let args = json!({"path": "settings.toml", "content": "exposure_ms = 5\n"});
        let provider = MockProvider::new(vec![
            vec![
                tool_call_chunk("read", "read", json!({"path": "settings.toml"})),
                tool_call_chunk("blind", "write", args.clone()),
            ],
            vec![tool_call_chunk("retry", "write", args)],
            vec![text_chunk("done")],
        ]);
        let tools = BuiltInToolRegistry::new();
        let request = CompletionRequest {
            provider_endpoint: None,
            connection_id: ConnectionId::new("local"),
            model: "test".into(),
            system_prompt: None,
            messages: vec![bt_core::Message::text(Role::User, "update settings")],
            tools: tools.specs(),
            structured_output: None,
            max_tokens: None,
            seed: None,
            temperature: None,
            thinking: None,
        };
        let turn = TurnLoop::new(Arc::new(provider), tools, Arc::new(AlwaysApproveEvaluator))
            .run_turn(TurnRequest {
                session_id: SessionId::new(),
                project_root,
                request,
            })
            .await
            .unwrap();
        let [read, blind, retry] = turn.tool_results.as_slice() else {
            panic!("three tool results")
        };
        assert!(!read.is_error);
        assert_eq!(blind.output["error"]["code"], "file_not_read");
        assert!(!retry.is_error);
        assert_eq!(
            std::fs::read(dir.path().join("settings.toml")).unwrap(),
            b"exposure_ms = 5\n"
        );
    }

    #[tokio::test]
    async fn model_supplied_call_id_is_ignored_for_execution_and_replay() {
        let root = TempDir::new().expect("tempdir");
        let project_root =
            Utf8PathBuf::from_path_buf(root.path().to_path_buf()).expect("utf8 path");
        let provider = Arc::new(MockProvider::new(vec![
            vec![tool_call_chunk(
                "call-provider",
                "write",
                json!({
                    "path": "note.txt",
                    "content": "hello",
                    "call_id": "call-model"
                }),
            )],
            vec![text_chunk("done")],
        ]));
        let turn_loop = TurnLoop::new(
            provider,
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );

        let result = turn_loop
            .run_turn(TurnRequest {
                session_id: SessionId::new(),
                project_root: project_root.clone(),
                request: CompletionRequest {
                    provider_endpoint: None,
                    connection_id: ConnectionId::new("local"),
                    model: "test".to_owned(),
                    system_prompt: None,
                    messages: vec![bt_core::Message::text(Role::User, "write a file")],
                    tools: BuiltInToolRegistry::new().specs(),
                    structured_output: None,
                    max_tokens: None,
                    seed: None,
                    temperature: None,
                    thinking: None,
                },
            })
            .await
            .expect("turn should complete");

        let tool_call = result
            .messages
            .iter()
            .find_map(|message| message.tool_call())
            .expect("tool call message");
        assert_eq!(tool_call.call_id, "call-provider");
        assert!(tool_call.arguments.get("call_id").is_none());
        assert_eq!(result.tool_results[0].call_id.to_string(), "call-provider");
        assert_eq!(
            std::fs::read_to_string(project_root.join("note.txt").as_std_path()).expect("file"),
            "hello"
        );
    }

    #[tokio::test]
    async fn turn_usage_sums_across_follow_up_model_calls() {
        let root = TempDir::new().expect("tempdir");
        let project_root =
            Utf8PathBuf::from_path_buf(root.path().to_path_buf()).expect("utf8 path");
        let provider = Arc::new(MockProvider::new(vec![
            vec![CompletionChunk {
                response_model: None,
                reported_cost_usd: Some(0.01),
                serving_provider: None,
                llm_call_ordinal: None,
                deltas: vec![
                    CompletionDelta::OpenToolCall {
                        call_id: "call-usage".to_owned(),
                        tool_name: "write".to_owned(),
                        arguments: Some(json!({
                            "path": "note.txt",
                            "content": "hello"
                        })),
                    },
                    CompletionDelta::CloseToolCall {
                        call_id: "call-usage".to_owned(),
                    },
                ],
                usage: Some(bt_core::TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 10,
                    completion_tokens: 2,
                    total_tokens: 12,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                }),
                raw: None,
            }],
            vec![
                CompletionChunk {
                    response_model: None,
                    reported_cost_usd: Some(0.02),
                    serving_provider: None,
                    llm_call_ordinal: None,
                    deltas: vec![CompletionDelta::AppendText {
                        text: "done".to_owned(),
                    }],
                    usage: Some(bt_core::TokenUsage {
                        reported: Some(true),
                        prompt_tokens: 4,
                        completion_tokens: 6,
                        total_tokens: 10,
                        cache_read_tokens: Some(1),
                        cache_write_tokens: None,
                        reasoning_tokens: Some(2),
                    }),
                    raw: None,
                },
                CompletionChunk {
                    reported_cost_usd: Some(0.02),
                    ..text_chunk("!")
                },
            ],
        ]));
        let turn_loop = TurnLoop::new(
            provider,
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );

        let mut ordinals = Vec::new();
        let mut charges = Vec::new();
        let result = turn_loop
            .run_turn_with_callbacks(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root,
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "write a file")],
                        tools: BuiltInToolRegistry::new().specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |chunk| {
                    ordinals.push(chunk.llm_call_ordinal);
                    Ok(())
                },
                |finished| {
                    charges.push(finished.summary.reported_cost_usd);
                    Ok(())
                },
            )
            .await
            .expect("turn should complete");

        let usage = result.usage.expect("usage should be aggregated");
        assert_eq!(usage.prompt_tokens, 14);
        assert_eq!(usage.completion_tokens, 8);
        assert_eq!(usage.total_tokens, 22);
        assert_eq!(usage.cache_read_tokens, Some(1));
        assert_eq!(usage.reasoning_tokens, Some(2));
        assert_eq!(ordinals, vec![Some(1), Some(2), Some(2)]);
        assert_eq!(charges, [Some(0.01), Some(0.02)]);
    }

    #[tokio::test]
    async fn user_input_tool_is_reported_in_turn_result() {
        let provider = Arc::new(MockProvider::new(vec![vec![tool_call_chunk(
            "call-ask",
            "ask",
            json!({
                "question": "Which file should I inspect?",
                "choices": ["src/lib.rs", "src/main.rs"]
            }),
        )]]));
        let mut tools = BuiltInToolRegistry::new();
        tools.register(AskTool);
        let turn_loop = TurnLoop::new(provider, tools.clone(), Arc::new(AlwaysApproveEvaluator));

        let result = turn_loop
            .run_turn(TurnRequest {
                session_id: SessionId::new(),
                project_root: Utf8PathBuf::from("."),
                request: CompletionRequest {
                    provider_endpoint: None,
                    connection_id: ConnectionId::new("local"),
                    model: "test".to_owned(),
                    system_prompt: None,
                    messages: vec![bt_core::Message::text(Role::User, "ask me something")],
                    tools: tools.specs(),
                    structured_output: None,
                    max_tokens: None,
                    seed: None,
                    temperature: None,
                    thinking: None,
                },
            })
            .await
            .expect("turn should pause for input");

        assert!(result.approval_requests.is_empty());
        assert!(result.tool_results.is_empty());
        assert_eq!(result.input_requests.len(), 1);
        assert_eq!(result.input_requests[0].tool_name, "ask");
        assert_eq!(
            result.input_requests[0].prompt,
            "Which file should I inspect?"
        );
        assert_eq!(
            result.input_requests[0].choices,
            vec!["src/lib.rs".to_owned(), "src/main.rs".to_owned()]
        );
        assert!(result.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-ask" && call.tool_name == "ask")
        }));
    }

    #[tokio::test]
    async fn user_input_tool_suspends_later_tool_calls_in_same_response() {
        let provider = Arc::new(MockProvider::new(vec![vec![
            tool_call_chunk(
                "call-ask",
                "ask",
                json!({
                    "question": "Which file should I inspect?",
                    "choices": ["src/lib.rs", "src/main.rs"]
                }),
            ),
            tool_call_chunk(
                "call-later",
                "read",
                json!({
                    "path": "src/lib.rs"
                }),
            ),
        ]]));
        let mut tools = BuiltInToolRegistry::new();
        tools.register(AskTool);
        let turn_loop = TurnLoop::new(provider, tools.clone(), Arc::new(AlwaysApproveEvaluator));

        let result = turn_loop
            .run_turn(TurnRequest {
                session_id: SessionId::new(),
                project_root: Utf8PathBuf::from("."),
                request: CompletionRequest {
                    provider_endpoint: None,
                    connection_id: ConnectionId::new("local"),
                    model: "test".to_owned(),
                    system_prompt: None,
                    messages: vec![bt_core::Message::text(Role::User, "ask me something")],
                    tools: tools.specs(),
                    structured_output: None,
                    max_tokens: None,
                    seed: None,
                    temperature: None,
                    thinking: None,
                },
            })
            .await
            .expect("turn should pause for input");

        assert_eq!(result.input_requests.len(), 1);
        assert!(result.tool_results.is_empty());
        assert!(result.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-ask")
        }));
        assert!(result.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-later")
        }));
    }

    #[tokio::test]
    async fn invalid_user_input_is_rejected_before_canonical_request_observation() {
        let provider = Arc::new(MockProvider::new(vec![vec![tool_call_chunk(
            "call-invalid-ask",
            "ask",
            json!({"choices": ["one", "two"]}),
        )]]));
        let mut tools = BuiltInToolRegistry::new();
        tools.register(AskTool);
        let turn_loop = TurnLoop::new(provider, tools.clone(), Arc::new(AlwaysApproveEvaluator));
        let mut observer = TestToolLifecycleObserver::new(false, false);

        let error = turn_loop
            .run_turn_with_tool_observer(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: Utf8PathBuf::from("."),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "ask me something")],
                        tools: tools.specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
            )
            .await
            .expect_err("invalid ask arguments should fail the turn");

        assert!(matches!(error, BelltowerError::Tool(_)));
        assert!(observer.events.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn cancellation_interrupts_a_held_provider_stream_and_closes_the_call() {
        let provider = Arc::new(HeldProvider {
            call_count: AtomicUsize::new(0),
        });
        let turn_loop = TurnLoop::new(
            provider.clone(),
            BuiltInToolRegistry::new(),
            Arc::new(AlwaysApproveEvaluator),
        );
        let signal = bt_core::CancellationSignal::new();
        let cancel = signal.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            cancel.cancel();
        });
        let finished = Arc::new(Mutex::new(Vec::new()));
        let finished_callback = Arc::clone(&finished);
        let mut observer = TestToolLifecycleObserver::new(false, false);

        let result = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            turn_loop.run_turn_with_tool_observer_and_cancellation(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: Utf8PathBuf::from("."),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "hold")],
                        tools: Vec::new(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                move |call| {
                    finished_callback
                        .lock()
                        .expect("lock")
                        .push(call.summary.finish_reason.clone());
                    Ok(())
                },
                &mut observer,
                Some(signal),
            ),
        )
        .await
        .expect("cancellation must bound a held provider")
        .expect("cancelled turn result");

        assert_eq!(result.finish_reason, bt_core::FinishReason::Cancelled);
        assert_eq!(provider.call_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            finished.lock().expect("lock").as_slice(),
            &[bt_core::FinishReason::Cancelled]
        );
    }

    #[tokio::test]
    async fn immediate_tool_cancellation_records_exactly_one_terminal_result() {
        let provider = Arc::new(MockProvider::new(vec![vec![tool_call_chunk(
            "call-held",
            "held_immediate",
            json!({}),
        )]]));
        let mut tools = BuiltInToolRegistry::default();
        tools.register(HeldImmediateTool);
        let turn_loop = TurnLoop::new(provider, tools.clone(), Arc::new(AlwaysApproveEvaluator));
        let signal = bt_core::CancellationSignal::new();
        let cancel = signal.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            cancel.cancel();
        });
        let mut observer = TestToolLifecycleObserver::new(false, false);

        let result = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            turn_loop.run_turn_with_tool_observer_and_cancellation(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: Utf8PathBuf::from("."),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "use tool")],
                        tools: tools.specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
                Some(signal),
            ),
        )
        .await
        .expect("immediate tool cancellation must be bounded")
        .expect("cancelled turn result");

        assert_eq!(result.finish_reason, bt_core::FinishReason::Cancelled);
        assert_eq!(result.tool_results.len(), 1);
        assert_eq!(result.tool_results[0].output["cancelled"], true);
        assert_eq!(
            observer.events.lock().expect("lock").as_slice(),
            &["tool_requested:call-held", "tool_finished:call-held"]
        );
    }

    #[tokio::test]
    async fn cancellation_winning_tool_request_boundary_never_executes_the_tool() {
        let provider = Arc::new(MockProvider::new(vec![vec![tool_call_chunk(
            "call-request-race",
            "held_immediate",
            json!({}),
        )]]));
        let mut tools = BuiltInToolRegistry::default();
        tools.register(HeldImmediateTool);
        let turn_loop = TurnLoop::new(provider, tools.clone(), Arc::new(AlwaysApproveEvaluator));
        let mut observer = TestToolLifecycleObserver::cancelling_request();

        let result = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            turn_loop.run_turn_with_tool_observer_and_cancellation(
                TurnRequest {
                    session_id: SessionId::new(),
                    project_root: Utf8PathBuf::from("."),
                    request: CompletionRequest {
                        provider_endpoint: None,
                        connection_id: ConnectionId::new("local"),
                        model: "test".to_owned(),
                        system_prompt: None,
                        messages: vec![bt_core::Message::text(Role::User, "use tool")],
                        tools: tools.specs(),
                        structured_output: None,
                        max_tokens: None,
                        seed: None,
                        temperature: None,
                        thinking: None,
                    },
                },
                |_| Ok(()),
                |_| Ok(()),
                |_| Ok(()),
                &mut observer,
                Some(bt_core::CancellationSignal::new()),
            ),
        )
        .await
        .expect("cancelled request boundary must not poll the held tool")
        .expect("cancelled turn result");

        assert_eq!(result.finish_reason, bt_core::FinishReason::Cancelled);
        assert!(result.tool_results.is_empty());
        assert_eq!(
            observer.events.lock().expect("lock").as_slice(),
            &["tool_requested:call-request-race"]
        );
    }
}
