//! Runtime-owned turn orchestration.
//!
//! This module owns turn-loop sequencing while callers provide adapters for
//! provider/auth/tool construction that are not yet runtime-owned.

use crate::runtime::{ObservedContextTokensInput, TurnContextCompactionInputs, TurnContextPlan};
use crate::{AdmittedTurn, BelltowerRuntime, BudgetEnforcementOutcome, PostTurnControlAction};
use bt_agent::{
    ToolCallRequestDisposition, ToolLifecycleObserver, TurnApproval, TurnApprovalRequest, TurnLoop,
    TurnRequest, TurnToolCallRequest,
};
use bt_context::{SystemPromptBuilder, SystemPromptInput};
use bt_core::{
    BelltowerError, BranchId, BranchRecord, CompletionDelta, CompletionRequest, CompletionSummary,
    ConnectionDescriptor, FinishReason, InstructionDocument, Message, Result, Role, SessionId,
    SessionRecord, TokenUsage, ToolResultEnvelope, ToolSpec, TurnId, TurnInstructionProvenance,
    traits::Provider,
};
use bt_tools::BuiltInToolRegistry;
use futures_util::StreamExt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;
use tracing::{Instrument, info_span};

pub type TurnAdapterFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

pub trait TurnExecutionAdapters: Send + Sync {
    /// An already admitted turn can outlive the authority to start new calls.
    fn check_dispatch(&self) -> Result<()> {
        Ok(())
    }

    fn build_tool_registry<'a>(
        &'a self,
        session: &'a SessionRecord,
        branch_id: BranchId,
    ) -> TurnAdapterFuture<'a, BuiltInToolRegistry>;

    fn provider_for_connection<'a>(
        &'a self,
        connection: &'a ConnectionDescriptor,
    ) -> TurnAdapterFuture<'a, Arc<dyn Provider>>;
}

#[derive(Debug, PartialEq)]
pub struct TurnRunRequest {
    session: SessionRecord,
    branch: BranchRecord,
    admitted_turn: AdmittedTurn,
}

impl TurnRunRequest {
    pub fn new(
        session: SessionRecord,
        branch: BranchRecord,
        admitted_turn: AdmittedTurn,
    ) -> Result<Self> {
        if branch.session_id != session.session_id
            || admitted_turn.session_id != session.session_id
            || admitted_turn.branch_id != branch.branch_id
        {
            return Err(BelltowerError::InvalidState(
                "admitted turn does not belong to the requested session and branch".to_owned(),
            ));
        }
        Ok(Self {
            session,
            branch,
            admitted_turn,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnRunOutcome {
    pub session_id: SessionId,
    pub final_branch_id: BranchId,
    pub stop_reason: TurnRunStopReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnRunStopReason {
    Complete,
    AwaitingApproval,
    AwaitingInput,
    BudgetExhausted,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnResultPersistenceStatus {
    Completed,
    AwaitingApproval,
    AwaitingInput,
}

struct PersistedTurnResult {
    persistence: TurnResultPersistenceStatus,
    status: String,
    finish_reason: String,
}

impl TurnResultPersistenceStatus {
    #[must_use]
    pub fn awaits_operator(&self) -> bool {
        matches!(self, Self::AwaitingApproval | Self::AwaitingInput)
    }
}

pub struct TurnOrchestrator<'runtime> {
    runtime: &'runtime BelltowerRuntime,
}

struct RuntimeToolLifecycleObserver<'runtime> {
    adapters: &'runtime dyn TurnExecutionAdapters,
    runtime: &'runtime BelltowerRuntime,
    session_id: SessionId,
    branch_id: BranchId,
    turn_id: TurnId,
    settings_revision_id: u64,
    initial_context_seq: i64,
    tool_request: Option<(bt_core::ToolCallId, bt_core::EventId)>,
    checkpoint_boundary: Option<i64>,
    session: &'runtime SessionRecord,
    branch: &'runtime BranchRecord,
    connection: &'runtime ConnectionDescriptor,
    client: &'runtime dyn Provider,
    cancellation: &'runtime bt_core::CancellationSignal,
    context: &'runtime bt_context::ContextAssembler,
    summary_thinking: &'runtime tokio::sync::OnceCell<Option<bt_core::ThinkingConfig>>,
    compaction_attachment: Option<bt_core::ContextAttachment>,
    pending_terminal: Option<ToolResultEnvelope>,
    last_tool_tokens: Option<u64>,
    budget_blocked: bool,
}

impl ToolLifecycleObserver for RuntimeToolLifecycleObserver<'_> {
    fn prepare_after_tools<'a>(
        &'a mut self,
        request: &'a mut CompletionRequest,
        next_ordinal: u32,
        previous_total: Option<u64>,
        appended_from: usize,
    ) -> futures_util::future::BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            if self.budget_blocked {
                return Ok(false);
            }
            self.runtime.project_final_reports(
                self.session_id,
                self.branch_id,
                self.context,
                &self.connection.provider,
                request,
            )?;
            let observed = previous_total.map(|total| {
                let baseline = crate::runtime::ObservedContextSize {
                    total,
                    tool_tokens: self.last_tool_tokens,
                }
                .with_tools(&request.tools);
                request.messages[appended_from..]
                    .iter()
                    .filter(|m| m.role != Role::Assistant)
                    .fold(baseline, |n, m| {
                        n.saturating_add(bt_context::estimate_messages_tokens(
                            std::slice::from_ref(m),
                        ))
                    })
            });
            // After an approval/input resume there is no in-memory previous call.
            // Reload its manifest and measurement before testing newly promoted tools.
            if self.last_tool_tokens.is_some()
                && !self
                    .context
                    .needs_compaction(&self.connection.provider, request, observed)
            {
                return Ok(true);
            }
            let mut frame = self
                .runtime
                .context_frame(self.session_id, self.branch_id)?;
            if self.last_tool_tokens.is_none()
                && !self.context.needs_compaction(
                    &self.connection.provider,
                    request,
                    frame.observed_for(&request.tools, &request.messages),
                )
            {
                return Ok(true);
            }
            if let Some(total) = observed {
                frame.set_observed(total);
            }
            let plan = self.runtime.plan_turn_context_compaction(
                self.context,
                &frame,
                self.connection,
                &request.model,
                request.system_prompt.as_deref(),
                &request.tools,
                false,
            )?;
            self.adapters.check_dispatch()?;
            let Some(inputs) = self
                .runtime
                .turn_orchestrator()
                .run_planned_summarization(
                    self.context,
                    self.client,
                    self.connection,
                    self.session,
                    self.branch,
                    self.turn_id,
                    &plan,
                    self.cancellation,
                    bt_core::post_tool_maintenance_ordinal(next_ordinal),
                    self.summary_thinking,
                )
                .await?
            else {
                return Ok(false);
            };
            if self.cancellation.is_cancelled() {
                return Ok(false);
            }
            let prepared = self.runtime.prepare_turn_context_for_resolved_settings(
                self.context,
                self.session,
                self.branch,
                self.connection.clone(),
                request.model.clone(),
                request.system_prompt.clone(),
                request.tools.clone(),
                request.thinking.clone(),
                Some(self.turn_id),
                self.settings_revision_id,
                bt_core::ContextCompactionPhase::PostTool,
                frame,
                inputs,
            )?;
            request.messages = prepared.request.messages;
            self.checkpoint_boundary = prepared.context_boundary_seq_id;
            self.compaction_attachment = prepared.compaction_attachment;
            Ok(true)
        })
    }

    fn admit_completion<'a>(
        &'a mut self,
        call: &'a bt_agent::LlmCallStarted,
    ) -> futures_util::future::BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            self.adapters.check_dispatch()?;
            // A maintenance completion may have used the remaining allowance.
            if self.runtime.active_budget_exhausted(self.session_id)? {
                return Ok(false);
            }
            self.context
                .check_request_fit(&self.connection.provider, &call.request)?;
            self.last_tool_tokens = Some(bt_context::estimate_tool_tokens(&call.request.tools));
            let (boundary, sources) = self.runtime.context_message_sources_for_request(
                self.session_id,
                self.branch_id,
                &call.request,
            )?;
            let mut manifest = bt_core::ContextManifest::from_completion_request(
                self.turn_id,
                self.branch_id,
                call.ordinal,
                self.connection.provider.clone(),
                call.model.clone(),
                self.settings_revision_id,
                boundary.max(self.checkpoint_boundary),
                &call.request,
                self.compaction_attachment.is_some(),
                &sources,
            );
            manifest
                .attachments
                .extend(self.compaction_attachment.clone());
            self.runtime.record_context_manifest_with_window(
                self.session_id,
                self.branch_id,
                manifest,
                Some(
                    self.context
                        .context_window_with_source(&self.connection.provider, &call.model),
                ),
            )?;
            self.runtime
                .admit_provider_request(
                    self.session_id,
                    self.branch_id,
                    self.turn_id,
                    call.ordinal,
                    self.connection.provider.clone(),
                    call.model.clone(),
                    call.message_count,
                )
                .await
        })
    }

    fn hydrate_images(&self, request: &mut CompletionRequest) -> Result<()> {
        for image in request
            .messages
            .iter_mut()
            .flat_map(bt_core::Message::images_mut)
        {
            image.hydrate(&self.runtime.image_bytes(self.session_id, &image.hash)?)?;
        }
        Ok(())
    }

    fn model_message(&self, message: Message) -> Message {
        let limits = &self.runtime.config().context;
        bt_context::model_message(
            message,
            limits.max_tool_result_lines,
            limits.max_tool_result_bytes,
        )
    }

    fn followups_before_next_call(&mut self) -> Result<Vec<Message>> {
        if self.runtime.active_budget_exhausted(self.session_id)? {
            self.budget_blocked = true;
            return Ok(Vec::new());
        }
        self.runtime.active_followups(
            self.session_id,
            self.branch_id,
            self.turn_id,
            self.settings_revision_id,
            self.initial_context_seq,
        )
    }

    fn assistant_message(&mut self, message: &Message) -> Result<()> {
        self.runtime.append_turn_result_messages_unless_cancelled(
            self.session_id,
            self.branch_id,
            self.turn_id,
            vec![message.clone()],
        )?;
        Ok(())
    }

    fn tool_call_requested(
        &mut self,
        request: &TurnToolCallRequest,
        _message: &bt_core::Message,
    ) -> Result<ToolCallRequestDisposition> {
        self.adapters.check_dispatch()?;
        let recorded = self.runtime.record_tool_batch_transition(
            self.session_id,
            self.branch_id,
            self.turn_id,
            request.call_id.clone(),
            request.tool_name.clone(),
            request.arguments.clone(),
            bt_core::ToolOperationContext {
                initiator: bt_core::ToolOperationInitiator::Agent,
                risk_class: Some(request.metadata.risk_class),
                is_read_only: Some(request.metadata.is_read_only),
                execution_mode: Some(request.metadata.execution_mode),
                artifact_refs: Vec::new(),
            },
            request.batch_span,
            request.new_proposals,
        )?;
        // The loop consults policy immediately after each admitted call.
        self.tool_request = recorded.map(|id| (request.call_id.clone(), id));
        Ok(if recorded.is_some() {
            ToolCallRequestDisposition::Recorded
        } else {
            ToolCallRequestDisposition::Cancelled
        })
    }

    fn tool_approval_requested(
        &mut self,
        request: &TurnApprovalRequest,
    ) -> Result<ToolCallRequestDisposition> {
        let (_, event_id) = self
            .tool_request
            .take()
            .filter(|(id, _)| id == &request.request.call_id)
            .ok_or_else(|| {
                bt_core::BelltowerError::InvalidState("missing tool call for approval".into())
            })?;
        let recorded = self.runtime.record_approval_requested_for_request(
            self.session_id,
            self.branch_id,
            &request.request,
            Some(self.turn_id),
            Some(event_id),
        )?;
        Ok(if recorded {
            ToolCallRequestDisposition::Recorded
        } else {
            ToolCallRequestDisposition::Cancelled
        })
    }

    fn tool_approval_resolved(&mut self, approval: &TurnApproval) -> Result<()> {
        self.runtime.record_approval_for_request(
            self.session_id,
            self.branch_id,
            &approval.request,
            approval.decision.clone(),
            Some(self.turn_id),
        )?;
        Ok(())
    }

    fn tool_execution_finished(
        &mut self,
        result: &mut ToolResultEnvelope,
        message: &mut bt_core::Message,
    ) -> Result<()> {
        self.pending_terminal = Some(result.clone());
        self.runtime.record_tool_terminal_transition(
            self.session_id,
            self.branch_id,
            self.turn_id,
            result.clone(),
            message.clone(),
        )?;
        // Subsequent requests hydrate these references from the committed journal.
        for image in result.images.iter_mut().chain(message.images_mut()) {
            image.data = None;
        }
        self.pending_terminal = None;
        Ok(())
    }
}

impl BelltowerRuntime {
    #[must_use]
    pub fn turn_orchestrator(&self) -> TurnOrchestrator<'_> {
        TurnOrchestrator { runtime: self }
    }

    fn record_turn_result(
        &self,
        session: &SessionRecord,
        branch: &BranchRecord,
        turn_id: TurnId,
        result: bt_agent::TurnResult,
    ) -> Result<PersistedTurnResult> {
        let bt_agent::TurnResult {
            messages: _,
            tool_results: _,
            usage: _,
            approvals: _,
            approval_requests,
            input_requests,
            finish_reason,
        } = result;
        let awaiting_input = !input_requests.is_empty();
        let awaiting_approval = !approval_requests.is_empty();
        let finish_reason_label = format!("{finish_reason:?}");

        let cancelled = self.append_turn_result_messages_unless_cancelled(
            session.session_id,
            branch.branch_id,
            turn_id,
            Vec::new(),
        )?;

        let persistence = if cancelled {
            TurnResultPersistenceStatus::Completed
        } else if awaiting_input {
            TurnResultPersistenceStatus::AwaitingInput
        } else if awaiting_approval {
            TurnResultPersistenceStatus::AwaitingApproval
        } else {
            TurnResultPersistenceStatus::Completed
        };
        Ok(PersistedTurnResult {
            persistence,
            status: if cancelled {
                "cancelled".to_owned()
            } else if awaiting_input {
                "awaiting_input".to_owned()
            } else if awaiting_approval {
                "awaiting_approval".to_owned()
            } else {
                "completed".to_owned()
            },
            finish_reason: if cancelled {
                "Cancelled".to_owned()
            } else {
                finish_reason_label
            },
        })
    }
}

/// Summary text is accumulated only for context assembly; evidence is committed live.
struct CollectedSummarization {
    summary_text: String,
    finish_reason: FinishReason,
}

impl TurnOrchestrator<'_> {
    fn finish_cancelled_turn(
        &self,
        session: &SessionRecord,
        branch: &BranchRecord,
        turn_id: TurnId,
        provider: String,
        model: String,
        latency_ms: u64,
    ) -> Result<TurnRunStopReason> {
        // Interrupted before dispatch (including maintenance). Persist why
        // so repairing a child's obligation after a crash yields the same reply.
        let exhausted = self.runtime.active_budget_exhausted(session.session_id)?;
        let outcome = self
            .runtime
            .record_active_turn_finished_with_cancel_precedence(
                session.session_id,
                branch.branch_id,
                turn_id,
                provider,
                model,
                "cancelled".to_owned(),
                Some(
                    if exhausted {
                        "BudgetExhausted"
                    } else {
                        "Cancelled"
                    }
                    .to_owned(),
                ),
                latency_ms,
            )?;
        let reason = if exhausted && !outcome.cancelled {
            TurnRunStopReason::BudgetExhausted
        } else {
            TurnRunStopReason::Cancelled
        };
        self.runtime.record_related_turn_outcome(
            session.session_id,
            branch.branch_id,
            turn_id,
            reason,
        )?;
        if reason == TurnRunStopReason::Cancelled {
            self.runtime.consume_post_turn_controls(session, branch)?;
        }
        Ok(reason)
    }

    /// Runs the planned compaction summarization (when any) via the normal
    /// provider seam and returns the compaction inputs for the final context
    /// build. Provider failures fall back to the deterministic digest —
    /// compaction never fails a turn for summarizer reasons. Record-path
    /// failures propagate: they mean the canonical log itself is broken.
    async fn run_planned_summarization(
        &self,
        context: &bt_context::ContextAssembler,
        provider: &dyn Provider,
        connection: &ConnectionDescriptor,
        session: &SessionRecord,
        branch: &BranchRecord,
        turn_id: TurnId,
        plan: &TurnContextPlan,
        cancellation: &bt_core::CancellationSignal,
        ordinal: u32,
        thinking_cache: &tokio::sync::OnceCell<Option<bt_core::ThinkingConfig>>,
    ) -> Result<Option<TurnContextCompactionInputs>> {
        let observed_context_tokens =
            ObservedContextTokensInput::Provided(plan.observed_context_tokens);
        let Some(summarization) = &plan.summarization else {
            return Ok(Some(TurnContextCompactionInputs {
                observed_context_tokens,
                summary_override: None,
                reason_suffix: None,
            }));
        };

        let endpoint = session
            .provider_endpoint
            .clone()
            .filter(|_| session.model_id.as_deref() == Some(&summarization.summarizer_model));
        let profile = connection.provider_profile();
        let model = &summarization.summarizer_model;
        let thinking = tokio::select! {
            biased;
            () = bt_tools::wait_for_cancellation(cancellation) => return Ok(None),
            value = thinking_cache.get_or_init(|| async {
                let advertised = if profile == "openrouter" {
                    let discovery = async {
                        if endpoint.is_some() {
                            let route = self.runtime.endpoint_cache().selected_endpoint(
                                provider, &connection.id, model, endpoint.as_deref()).await;
                            Ok::<_, BelltowerError>(route.is_some_and(|r| r.supported_parameters.iter().any(|p| p == "reasoning")))
                        } else {
                            Ok(provider.model_options().await?.iter().any(|option|
                                option.model_id == *model && option.details.as_ref().is_some_and(|d| d.reasoning)))
                        }
                    };
                    tokio::time::timeout(std::time::Duration::from_secs(3), discovery).await
                        .is_ok_and(|v| v.unwrap_or(false))
                } else { false };
                bt_core::model_capability::summary_thinking(profile, model, advertised)
            }) => value.clone(),
        };
        let request = CompletionRequest {
            provider_endpoint: endpoint,
            connection_id: connection.id.clone(),
            model: summarization.summarizer_model.clone(),
            system_prompt: Some(bt_core::COMPACTION_SUMMARY_PROMPT.to_owned()),
            messages: vec![Message::text(Role::User, summarization.transcript.clone())],
            tools: Vec::new(),
            structured_output: None,
            max_tokens: Some(summarization.summary_budget_tokens),
            seed: None,
            temperature: None,
            thinking,
        };
        if let Err(error) = context.check_request_fit(&connection.provider, &request) {
            return Ok(Some(TurnContextCompactionInputs {
                observed_context_tokens,
                summary_override: None,
                reason_suffix: Some(format!("summary=fallback_digest; {error}")),
            }));
        }
        self.runtime.record_context_manifest_with_window(
            session.session_id,
            branch.branch_id,
            bt_core::ContextManifest::from_completion_request(
                turn_id,
                branch.branch_id,
                ordinal,
                connection.provider.clone(),
                request.model.clone(),
                session.settings_revision_id,
                plan.boundary,
                &request,
                false,
                &[],
            ),
            Some(context.context_window_with_source(&connection.provider, &request.model)),
        )?;
        let admitted = tokio::select! {
            biased;
            () = bt_tools::wait_for_cancellation(cancellation) => false,
            result = self
            .runtime
            .admit_provider_request(
                session.session_id,
                branch.branch_id,
                turn_id,
                ordinal,
                connection.provider.clone(),
                request.model.clone(),
                1,
            ) => result?,
        };
        if !admitted {
            return Ok(None);
        }
        let started = Instant::now();
        let mut usage = None;
        let mut serving_provider = None;
        let mut response_model = None;
        let mut reported_cost_usd = None;
        let mut record_failed = false;
        let collection = collect_summarization_with_cancel_precedence(cancellation, async {
            let mut stream = provider.stream_completion(request).await?;
            let mut summary_text = String::new();
            let mut terminal = None;
            while let Some(chunk) = stream.next().await {
                let mut chunk = chunk?;
                chunk.llm_call_ordinal = Some(ordinal);
                if let Err(error) = self
                    .runtime
                    .record_live_completion_chunk(session, branch, connection, turn_id, &chunk)
                {
                    record_failed = true;
                    return Err(error);
                }
                if let Some(usd) = chunk.reported_cost_usd {
                    reported_cost_usd = Some(usd);
                }
                if let Some(name) = chunk.serving_provider {
                    serving_provider = Some(name);
                }
                if let Some(model) = chunk.response_model {
                    response_model = Some(model);
                }
                if let Some(value) = chunk.usage {
                    usage = Some(value);
                }
                for delta in chunk.deltas {
                    match delta {
                        CompletionDelta::AppendText { text } => summary_text.push_str(&text),
                        CompletionDelta::Finished { reason, .. } => terminal = Some(reason),
                        _ => {}
                    }
                }
            }
            let reason = terminal.unwrap_or(FinishReason::Stop);
            if !matches!(reason, FinishReason::Stop | FinishReason::MaxTokens) {
                return Err(BelltowerError::Provider(format!(
                    "context summary ended with {reason:?}; continuing with a deterministic digest"
                )));
            }
            if reason == FinishReason::Stop && summary_text.trim().is_empty() {
                return Err(BelltowerError::Provider(
                    "summarization completion returned no text".into(),
                ));
            }
            Ok(CollectedSummarization {
                summary_text,
                finish_reason: reason,
            })
        })
        .await;
        if record_failed {
            return match collection {
                Some(Err(error)) => Err(error),
                _ => Err(BelltowerError::Storage(
                    "summarization evidence write failed".into(),
                )),
            };
        }
        let finish_reason = match &collection {
            None => FinishReason::Cancelled,
            Some(Err(_)) => FinishReason::Error,
            Some(Ok(collected)) => collected.finish_reason.clone(),
        };
        self.runtime.record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model,
                reported_cost_usd,
                serving_provider,
                provider: connection.provider.clone(),
                model: summarization.summarizer_model.clone(),
                finish_reason,
                usage: usage.unwrap_or_else(TokenUsage::unavailable),
                cost: None,
                latency_ms: started.elapsed().as_millis() as u64,
            },
            ordinal,
            turn_id,
        )?;
        let Some(collection) = collection else {
            return Ok(None);
        };
        match collection {
            Ok(collected) if collected.finish_reason == FinishReason::MaxTokens => {
                Ok(Some(TurnContextCompactionInputs {
                    observed_context_tokens,
                    summary_override: None,
                    reason_suffix: Some("summary=fallback_digest; finish_reason=MaxTokens".into()),
                }))
            }
            Ok(collected) => {
                let summary_text = collected.summary_text.clone();
                Ok(Some(TurnContextCompactionInputs {
                    observed_context_tokens,
                    summary_override: Some(summary_text),
                    reason_suffix: Some(format!(
                        "summary=model:{}",
                        summarization.summarizer_model
                    )),
                }))
            }
            Err(error) => {
                self.runtime.record_session_error(
                    session.session_id,
                    branch.branch_id,
                    &error,
                    Some(turn_id),
                    bt_core::SpanKind::Llm,
                )?;
                tracing::warn!(
                    session_id = %session.session_id,
                    branch_id = %branch.branch_id,
                    turn_id = %turn_id,
                    summarizer_model = %summarization.summarizer_model,
                    error = %error,
                    "compaction summarization failed; falling back to deterministic digest"
                );
                Ok(Some(TurnContextCompactionInputs {
                    observed_context_tokens,
                    summary_override: None,
                    reason_suffix: Some(format!(
                        "summary=fallback_digest; summarizer_error={}",
                        error.code()
                    )),
                }))
            }
        }
    }

    fn record_pre_turn_failure(
        &self,
        session: &SessionRecord,
        branch_id: BranchId,
        turn_id: TurnId,
        settings_revision_id: u64,
        error: &BelltowerError,
    ) -> Result<crate::ActiveTurnFinishOutcome> {
        let (provider, model) = self
            .runtime
            .resolve_turn_settings(session.session_id, settings_revision_id)
            .map(|(connection, model)| (connection.provider, model))
            .unwrap_or_else(|_| {
                (
                    session.connection_id.to_string(),
                    session
                        .model_id
                        .clone()
                        .unwrap_or_else(|| "unknown".to_owned()),
                )
            });
        self.runtime.record_turn_failure_transition_with_outcome(
            session.session_id,
            branch_id,
            &provider,
            &model,
            turn_id,
            Vec::new(),
            error,
            0,
        )
    }

    pub async fn run_session_turns<A>(
        &self,
        adapters: &A,
        request: TurnRunRequest,
    ) -> Result<TurnRunOutcome>
    where
        A: TurnExecutionAdapters,
    {
        let session_span = session_scope_span(&request.session, request.branch.branch_id);
        async {
            let mut pending_batch = request.admitted_turn.pending_batch;
            let mut current_branch = request.branch;
            let mut next_turn_id = Some(request.admitted_turn.turn_id);
            let mut next_settings_revision_id = request.admitted_turn.settings_revision_id;

            loop {
                let turn_id = next_turn_id.take().ok_or_else(|| {
                    BelltowerError::InvalidState("admitted turn id missing".to_owned())
                })?;
                let settings_revision_id = next_settings_revision_id;
                let cancellation_guard = self.runtime.begin_active_turn_cancellation(
                    request.session.session_id,
                    current_branch.branch_id,
                    turn_id,
                )?;
                let cancellation = cancellation_guard.signal();

                // Once a maintenance request has started, its collection owns
                // cancellation so it can journal a terminal record and release its spend slot.
                let summarizing = std::sync::atomic::AtomicBool::new(false);
                let summary_thinking = tokio::sync::OnceCell::new();
                let preflight_future = async {
                    let mut turn_session = self
                        .runtime
                        .session_for_settings_revision(&request.session, settings_revision_id)?;
                    if turn_session.model_id.is_none() {
                        let (_,model) = self.runtime.admitted_turn_settings(turn_session.session_id, current_branch.branch_id, turn_id)?;
                        turn_session.model_id = Some(model);
                    }
                    let execution = self.runtime.execution_for_settings(&turn_session)?;
                    let tools = if !execution.tools_enabled { BuiltInToolRegistry::default() } else { tokio::select! {
                        tools = adapters.build_tool_registry(&turn_session, current_branch.branch_id) => tools?,
                        () = bt_tools::wait_for_cancellation(&cancellation) => return Ok(None),
                    }};
                    let instructions = if execution.load_instructions {
                        self.runtime.resolve_instructions(Some(&turn_session.project_root)).await?
                    } else { Vec::new() };
                    let (connection, model_id) = self
                        .runtime
                        .resolve_model(&turn_session.connection_id, turn_session.model_id.as_deref())?;
                    execution.validate_model(&connection, &model_id)?;
                    let provider = tokio::select! {
                        provider = adapters.provider_for_connection(&connection) => provider?,
                        () = bt_tools::wait_for_cancellation(&cancellation) => return Ok(None),
                    };
                    // Freeze the catalog row for this admitted turn, including all tool rounds.
                    // A cold process refreshes the existing picker cache; automatic routing
                    // has no selected endpoint whose window could be applied here.
                    let route = self.runtime.endpoint_cache().selected_endpoint(
                        provider.as_ref(), &connection.id, &model_id, turn_session.provider_endpoint.as_deref(),
                    ).await;
                    let context = bt_context::ContextAssembler::new(self.runtime.config().clone())?
                        .with_route_limits(&connection.provider, &model_id,
                            route.as_ref().and_then(|r| r.context_tokens),
                            route.as_ref().and_then(|r| r.max_output_tokens))
                        .with_replay_sizing(provider.reasoning_replay_sizer(), &connection, &model_id, turn_session.provider_endpoint.clone(), execution.thinking());
                    // Compaction check point: runs for the initial pre-turn
                    // preflight and for every continuation dispatch
                    // (steer/queued/related-session follow-ups), since each
                    // loop iteration re-enters this preflight. The plan
                    // freezes the provider-observed context size so the
                    // recorded summarization completion cannot shift the
                    // trigger decision for the build below.
                    let frame = self.runtime.context_frame(turn_session.session_id, current_branch.branch_id)?;
                    let tool_specs = frame.tool_specs(&tools);
                    let built_system_prompt = build_turn_system_prompt(
                        self.runtime,
                        &turn_session,
                        current_branch.branch_id, turn_id,
                        &tool_specs,
                        &instructions,
                    ).await?;
                    let mut context_plan = self.runtime.plan_turn_context_compaction(
                        &context, &frame, &connection, &model_id, Some(built_system_prompt.prompt.as_str()), &tool_specs, false)?;
                    // The unresolved proposals form the newest indivisible context unit.
                    // Use local compaction until every result can reach the next model step.
                    if pending_batch.is_some() {
                        context_plan.summarization = None;
                    }
                    adapters.check_dispatch()?;
                    summarizing.store(true, std::sync::atomic::Ordering::Relaxed);
                    let compaction_inputs = self
                        .run_planned_summarization(
                            &context,
                            provider.as_ref(),
                            &connection,
                            &turn_session,
                            &current_branch,
                            turn_id,
                            &context_plan,
                            &cancellation,
                            bt_core::CONTEXT_MAINTENANCE_LLM_CALL_ORDINAL,
                            &summary_thinking,
                        )
                        .await?;
                    summarizing.store(false, std::sync::atomic::Ordering::Relaxed);
                    let Some(compaction_inputs) = compaction_inputs else {
                        return Ok(None);
                    };
                    if cancellation.is_cancelled() {
                        return Ok(None);
                    }
                    let prepared = self.runtime.prepare_turn_context_for_resolved_settings(
                        &context,
                        &turn_session,
                        &current_branch,
                        connection,
                        model_id,
                        Some(built_system_prompt.prompt.clone()),
                        tool_specs,
                        execution.thinking(),
                        Some(turn_id),
                        settings_revision_id,
                        bt_core::ContextCompactionPhase::PreTurn,
                        frame,
                        compaction_inputs,
                    )?;
                    let connection = prepared.connection;
                    let model_id = prepared.model_id;
                    let context_compaction = prepared.compaction_attachment;
                    let mut completion_request = prepared.request;
                    completion_request.seed = execution.seed;
                    let observed_model = self.runtime.observe_model(&connection, &model_id).await;
                    Ok(Some((
                        context,
                        turn_session,
                        tools,
                        instructions,
                        built_system_prompt,
                        prepared.settings_revision_id,
                        prepared.file_versions,
                        prepared.context_boundary_seq_id.unwrap_or_default(),
                        context_compaction,
                        connection,
                        model_id,
                        completion_request,
                        observed_model,
                        provider,
                    )))
                };
                let preflight = preflight_with_cancellation(preflight_future, &summarizing, &cancellation).await;
                let (
                    context,
                    turn_session,
                    tools,
                    instructions,
                    built_system_prompt,
                    prepared_settings_revision_id,
                    file_versions,
                    initial_context_seq,
                    context_compaction,
                    connection,
                    model_id,
                    completion_request,
                    observed_model,
                    provider,
                ) = match preflight {
                    Ok(Some(preflight)) => preflight,
                    Ok(None) => {
                        let (connection, model_id) = self
                            .runtime
                            .resolve_turn_settings(request.session.session_id, settings_revision_id)?;
                        let stop_reason = self.finish_cancelled_turn(
                            &request.session,
                            &current_branch,
                            turn_id,
                            connection.provider,
                            model_id,
                            0,
                        )?;
                        return Ok(TurnRunOutcome {
                            session_id: request.session.session_id,
                            final_branch_id: current_branch.branch_id,
                            stop_reason,
                        });
                    }
                    Err(error) => {
                        let finish = self.record_pre_turn_failure(
                            &request.session,
                            current_branch.branch_id,
                            turn_id,
                            settings_revision_id,
                            &error,
                        )?;
                        if finish.cancelled {
                            self.runtime.record_related_turn_outcome(
                                request.session.session_id,
                                current_branch.branch_id,
                                turn_id,
                                TurnRunStopReason::Cancelled,
                            )?;
                            self.runtime
                                .consume_post_turn_controls(&request.session, &current_branch)?;
                            return Ok(TurnRunOutcome {
                                session_id: request.session.session_id,
                                final_branch_id: current_branch.branch_id,
                                stop_reason: TurnRunStopReason::Cancelled,
                            });
                        }
                        self.runtime.record_related_turn_failure(
                            request.session.session_id,
                            current_branch.branch_id,
                            turn_id,
                            &error,
                        )?;
                        return Err(error);
                    }
                };
                let turn_span = turn_scope_span(
                    &turn_session,
                    &current_branch,
                    turn_id,
                    &connection,
                    &model_id,
                );
                let post_turn_action = async {
                    self.runtime.record_turn_instruction_provenance(
                        turn_session.session_id,
                        current_branch.branch_id,
                        TurnInstructionProvenance {
                            turn_id,
                            provider: connection.provider.clone(),
                            model: model_id.clone(),
                            settings_revision_id: prepared_settings_revision_id,
                            core_prompt: built_system_prompt.core_prompt.clone(),
                            provider_overlay: built_system_prompt.provider_overlay.clone(),
                            instructions: instructions.clone(),
                            rendered_system_prompt: built_system_prompt.prompt.clone(),
                        },
                        observed_model,
                    )?;

                    let started = Instant::now();
                    let turn_loop =
                        TurnLoop::new(provider.clone(), tools, self.runtime.approval_evaluator())
                            .with_image_capabilities(self.runtime.image_capabilities().clone())
                            .with_file_versions(file_versions)
                            .with_pending_batch(pending_batch.take());
                    let mut tool_lifecycle = RuntimeToolLifecycleObserver {
                        adapters,
                        runtime: self.runtime,
                        session_id: turn_session.session_id,
                        branch_id: current_branch.branch_id,
                        turn_id,
                        settings_revision_id: prepared_settings_revision_id,
                        initial_context_seq,
                        tool_request: None,
                        checkpoint_boundary: Some(initial_context_seq).filter(|seq| *seq > 0),
                        session: &turn_session,
                        branch: &current_branch,
                        connection: &connection,
                        client: provider.as_ref(),
                        cancellation: &cancellation,
                        context: &context,
                        summary_thinking: &summary_thinking,
                        compaction_attachment: context_compaction,
                        pending_terminal: None,
                        last_tool_tokens: None,
                        budget_blocked: false,
                    };
                    let result = match turn_loop
                        .run_turn_with_tool_observer_and_cancellation(
                            TurnRequest {
                                session_id: turn_session.session_id,
                                project_root: turn_session.project_root.clone(),
                                request: completion_request,
                            },
                            |_| Ok(()),
                            |chunk| {
                                self.runtime.record_live_completion_chunk(
                                    &turn_session,
                                    &current_branch,
                                    &connection,
                                    turn_id,
                                    chunk,
                                )
                            },
                            |llm_call| {
                                let mut summary = llm_call.summary.clone();
                                summary.provider = connection.provider.clone();
                                self.runtime.record_completion_finished(
                                    turn_session.session_id,
                                    current_branch.branch_id,
                                    summary,
                                    llm_call.ordinal,
                                    turn_id,
                                )?;
                                Ok(())
                            },
                            &mut tool_lifecycle,
                            Some(cancellation.clone()),
                        )
                        .await
                    {
                        Ok(result) => result,
                        Err(error) => {
                            let latency_ms = started.elapsed().as_millis() as u64;
                            let finish = self
                                .runtime
                                .record_turn_failure_transition_with_outcome(
                                turn_session.session_id,
                                current_branch.branch_id,
                                &connection.provider,
                                &model_id,
                                turn_id,
                                tool_lifecycle.pending_terminal.take().into_iter().collect(),
                                &error,
                                latency_ms,
                            )?;
                            if finish.cancelled {
                                self.runtime.record_related_turn_outcome(
                                    turn_session.session_id,
                                    current_branch.branch_id,
                                    turn_id,
                                    TurnRunStopReason::Cancelled,
                                )?;
                                self.runtime.consume_post_turn_controls(
                                    &turn_session,
                                    &current_branch,
                                )?;
                                return Ok((
                                    PostTurnControlAction::Stop,
                                    TurnRunStopReason::Cancelled,
                                ));
                            }
                            self.runtime.record_related_turn_failure(
                                turn_session.session_id,
                                current_branch.branch_id,
                                turn_id,
                                &error,
                            )?;
                            return Err(error);
                        }
                    };

                    let latency_ms = started.elapsed().as_millis() as u64;
                    if result.finish_reason == FinishReason::Cancelled
                        && result.approval_requests.is_empty() && result.input_requests.is_empty()
                    {
                        let reason = self.finish_cancelled_turn(
                            &turn_session, &current_branch, turn_id,
                            connection.provider.clone(), model_id.clone(), latency_ms,
                        )?;
                        return Ok((PostTurnControlAction::Stop, reason));
                    }
                    let persisted = self.runtime.record_turn_result(
                        &turn_session,
                        &current_branch,
                        turn_id,
                        result,
                    )?;
                    let finish_outcome = self
                        .runtime
                        .record_active_turn_finished_with_cancel_precedence(
                        turn_session.session_id,
                        current_branch.branch_id,
                        turn_id,
                        connection.provider.clone(),
                        model_id.clone(),
                        persisted.status,
                        Some(persisted.finish_reason),
                        latency_ms,
                    )?;

                    if finish_outcome.cancelled {
                        self.runtime.record_related_turn_outcome(
                            turn_session.session_id,
                            current_branch.branch_id,
                            turn_id,
                            TurnRunStopReason::Cancelled,
                        )?;
                        self.runtime.consume_post_turn_controls(
                            &turn_session,
                            &current_branch,
                        )?;
                        return Ok((PostTurnControlAction::Stop, TurnRunStopReason::Cancelled));
                    }
                    if persisted.persistence.awaits_operator() {
                        let stop_reason = match persisted.persistence {
                            TurnResultPersistenceStatus::AwaitingApproval => {
                                TurnRunStopReason::AwaitingApproval
                            }
                            TurnResultPersistenceStatus::AwaitingInput => {
                                TurnRunStopReason::AwaitingInput
                            }
                            TurnResultPersistenceStatus::Completed => TurnRunStopReason::Complete,
                        };
                        if let Err(error) = self.runtime.record_related_turn_outcome(
                            turn_session.session_id,
                            current_branch.branch_id,
                            turn_id,
                            stop_reason,
                        ) {
                            tracing::warn!(
                                session_id = %turn_session.session_id,
                                %turn_id,
                                %error,
                                "failed to record nonterminal related-session progress"
                            );
                        }
                        return Ok((PostTurnControlAction::Stop, stop_reason));
                    }
                    let stop_reason = TurnRunStopReason::Complete;
                    self.runtime.record_related_turn_outcome(
                        turn_session.session_id,
                        current_branch.branch_id,
                        turn_id,
                        stop_reason,
                    )?;
                    // Preserve an answer delivered on the final allowed call, but
                    // do not start queued work after the allowance is exhausted.
                    if finish_outcome.budget == BudgetEnforcementOutcome::Exhausted {
                        return Ok((PostTurnControlAction::Stop, stop_reason));
                    }
                    self.runtime
                        .consume_post_turn_controls(&turn_session, &current_branch)
                        .map(|action| (action, stop_reason))
                }
                .instrument(turn_span)
                .await?;

                match post_turn_action.0 {
                    PostTurnControlAction::ContinueQueuedBranch(dispatch) => {
                        next_turn_id = Some(dispatch.turn_id);
                        next_settings_revision_id = dispatch.settings_revision_id;
                        current_branch = self
                            .runtime
                            .load_branch(turn_session.session_id, dispatch.branch_id)?
                            .ok_or_else(|| {
                                BelltowerError::InvalidState("queued branch not found".to_owned())
                            })?;
                        continue;
                    }
                    PostTurnControlAction::ContinueRelatedSessionBranch(dispatch) => {
                        next_turn_id = Some(dispatch.turn_id);
                        next_settings_revision_id = dispatch.settings_revision_id;
                        current_branch = self
                            .runtime
                            .load_branch(turn_session.session_id, dispatch.branch_id)?
                            .ok_or_else(|| {
                                BelltowerError::InvalidState(
                                    "related-session branch not found".to_owned(),
                                )
                            })?;
                        continue;
                    }
                    PostTurnControlAction::ContinueCurrentBranch(dispatch) => {
                        next_turn_id = Some(dispatch.turn_id);
                        next_settings_revision_id = dispatch.settings_revision_id;
                        continue;
                    }
                    PostTurnControlAction::Stop => {
                        return Ok(TurnRunOutcome {
                            session_id: request.session.session_id,
                            final_branch_id: current_branch.branch_id,
                            stop_reason: post_turn_action.1,
                        });
                    }
                }
            }
        }
        .instrument(session_span)
        .await
    }
}

async fn preflight_with_cancellation<T>(
    preflight: impl Future<Output = Result<Option<T>>>,
    summarizing: &std::sync::atomic::AtomicBool,
    cancellation: &bt_core::CancellationSignal,
) -> Result<Option<T>> {
    tokio::pin!(preflight);
    tokio::select! {
        biased;
        () = bt_tools::wait_for_cancellation(cancellation) => {
            if summarizing.load(std::sync::atomic::Ordering::Relaxed) {
                preflight.await.map(|_| None)
            } else { Ok(None) }
        }
        result = &mut preflight => {
            if cancellation.is_cancelled() { Ok(None) } else { result }
        }
    }
}

async fn collect_summarization_with_cancel_precedence<F>(
    cancellation: &bt_core::CancellationSignal,
    collection: F,
) -> Option<Result<CollectedSummarization>>
where
    F: Future<Output = Result<CollectedSummarization>>,
{
    tokio::select! {
        biased;
        () = bt_tools::wait_for_cancellation(cancellation) => None,
        collected = collection => {
            if cancellation.is_cancelled() {
                None
            } else {
                Some(collected)
            }
        },
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::{CollectedSummarization, collect_summarization_with_cancel_precedence};
    use bt_core::CancellationSignal;

    #[tokio::test]
    async fn ready_cancellation_beats_a_ready_compaction_result() {
        let cancellation = CancellationSignal::new();
        cancellation.cancel();
        let collected = CollectedSummarization {
            summary_text: "must not be recorded".to_owned(),
            finish_reason: bt_core::FinishReason::Stop,
        };

        let result = collect_summarization_with_cancel_precedence(
            &cancellation,
            std::future::ready(Ok(collected)),
        )
        .await;

        assert!(result.is_none(), "canonical cancellation must win the tie");
    }
}

#[derive(Clone, Debug)]
struct BuiltTurnSystemPrompt {
    prompt: String,
    core_prompt: InstructionDocument,
    provider_overlay: Option<InstructionDocument>,
}

async fn build_turn_system_prompt(
    runtime: &BelltowerRuntime,
    session: &SessionRecord,
    branch: BranchId,
    turn: TurnId,
    tools: &[ToolSpec],
    instructions: &[InstructionDocument],
) -> Result<BuiltTurnSystemPrompt> {
    let connection = runtime.connection(&session.connection_id).ok_or_else(|| {
        BelltowerError::InvalidState(format!("connection `{}` not found", session.connection_id))
    })?;
    let core_prompt = runtime.core_prompt_document(tools);
    let provider_overlay = runtime.provider_prompt_overlay(&connection.provider);

    let surfaces = if tools.is_empty() {
        vec![]
    } else {
        runtime
            .workspace()
            .validation(&session.project_root)
            .await?
    };
    let mut prompt = SystemPromptBuilder::build_with_validation(
        SystemPromptInput {
            session,
            provider_family: &connection.provider,
            core_prompt: &core_prompt,
            provider_overlay: provider_overlay.as_ref(),
            instructions,
            plan: runtime
                .plan_for_prompt(session.session_id, branch, tools)?
                .as_ref(),
            tools,
        },
        &surfaces,
    );

    let model = session
        .model_id
        .as_deref()
        .unwrap_or(&connection.default_model);
    prompt.push_str(&format!("\n\nYou are {model} on connection {} for this turn. Earlier replies can come from other models. Verify their claims against the work.", connection.id));

    if let Some(previous) = runtime.preceding_turn_model(session.session_id, branch, turn)?
        && previous != model
    {
        prompt.push_str(&format!(" The preceding turn used {previous}."));
    }

    if session.parent_session_id.is_some() && tools.iter().any(|tool| tool.name == "spawn_agent") {
        let remaining = runtime.remaining_descendants(session.session_id)?;
        prompt.push_str(&format!(
            "\nAt turn start, your remaining delegation allowance is {remaining}. Each new agent in your subtree uses one place."
        ));
    }

    Ok(BuiltTurnSystemPrompt {
        prompt,
        core_prompt,
        provider_overlay,
    })
}

pub(crate) fn compaction_context_attachment(
    id: bt_core::CompactionId,
    source_event_id: Option<bt_core::EventId>,
    summary_id: bt_core::MessageId,
) -> bt_core::ContextAttachment {
    bt_core::ContextAttachment {
        id: id.to_string(),
        attachment_type: bt_core::ContextAttachmentType::Compaction,
        producer: bt_core::ContextAttachmentProducer::Runtime,
        source_event_id,
        source_tool_call_id: None,
        source_uri: Some(format!("message:{summary_id}")),
        digest: None,
        visibility: bt_core::ContextAttachmentVisibility {
            model_visible: true,
            operator_visible: true,
            exportable: true,
        },
        placement: bt_core::ContextPromptPlacement::MessageHistory,
        token_estimate: None,
        truncation: bt_core::ContextTruncationStatus::None,
    }
}

fn session_scope_span(session: &SessionRecord, branch_id: BranchId) -> tracing::Span {
    info_span!(
        "session",
        session_id = %session.session_id,
        branch_id = %branch_id,
        connection_id = %session.connection_id,
        project_root = %session.project_root,
    )
}

fn turn_scope_span(
    session: &SessionRecord,
    branch: &BranchRecord,
    turn_id: TurnId,
    connection: &ConnectionDescriptor,
    model_id: &str,
) -> tracing::Span {
    info_span!(
        "turn",
        session_id = %session.session_id,
        branch_id = %branch.branch_id,
        turn_id = %turn_id,
        connection_id = %connection.id,
        provider = %connection.provider,
        model = %model_id,
    )
}

#[cfg(test)]
#[path = "turn_orchestrator_evidence_tests.rs"]
mod evidence_tests;
