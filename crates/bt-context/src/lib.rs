#![forbid(unsafe_code)]

mod instructions;
pub use instructions::load_markdown_dir;

use bt_core::{
    BelltowerConfig, CompletionRequest, ConnectionId, ContextCompactionTrigger,
    ContextWindowCatalog, InstructionDocument, Message, MessageId, MessagePart, PlanInspection,
    PlanStatus, Result, Role, SessionRecord, ThinkingConfig, ThinkingEffort, ToolSpec,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

/// Stable prefix marking synthetic compaction summary messages. A previous
/// summary message found in the input history is folded into the next
/// summarization input and never retained alongside the new summary
/// (chain-not-stack composition).
pub const COMPACTION_SUMMARY_MARKER: &str = "[compaction summary]";

/// First line of the deterministic fallback digest. Summary messages written
/// before the marker existed start with this line; recognize them so legacy
/// summaries still fold into the chain.
const LEGACY_SUMMARY_FIRST_LINE: &str =
    "Earlier conversation compacted to fit the model context window.";

/// Fraction of the model window used for the proactive trigger when the
/// configured value is out of range.
const DEFAULT_TRIGGER_FRACTION: f64 = 0.9;

/// Bounds for the token budget reserved for the summary inside the compacted
/// context (an eighth of the available budget, clamped).
const SUMMARY_BUDGET_MIN_TOKENS: u64 = 64;
const SUMMARY_BUDGET_MAX_TOKENS: u64 = 4_096;

/// Estimated prompt overhead reserved when sizing the summarization input.
const SUMMARIZATION_PROMPT_OVERHEAD_TOKENS: u64 = 768;

/// Provider roles alone cannot distinguish a person's request from a child report.
/// These IDs are supplied by the journal, never inferred from message text.
#[derive(Clone, Debug, Default)]
pub struct ContextInputs {
    pub active: BTreeSet<MessageId>,
    pub assignments: BTreeSet<MessageId>,
    pub evidence: BTreeSet<MessageId>,
}

impl ContextInputs {
    pub fn is_task(&self, m: &Message) -> bool {
        m.role == Role::User && !self.evidence.contains(&m.message_id)
    }

    fn agent_label(&self, m: &Message) -> Option<&'static str> {
        if self.assignments.contains(&m.message_id) {
            Some("agent assignment")
        } else if self.evidence.contains(&m.message_id) {
            Some("agent update")
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
pub struct ContextAssembler {
    inputs: ContextInputs,
    config: BelltowerConfig,
    windows: ContextWindowCatalog,
    route: Option<RouteLimits>,
    replay: Option<(bt_core::ReplayTarget, bt_core::ReplaySizer)>,
}

#[derive(Clone, Debug)]
struct RouteLimits {
    provider: String,
    model: String,
    window: Option<u64>,
    max_output: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextBuildOutput {
    pub request: CompletionRequest,
    pub compaction: Option<ContextCompaction>,
    pub tool_previews: Vec<bt_core::ContextToolPreview>,
}

/// Compaction-relevant inputs for one request build. The assembler stays
/// pure: provider-observed usage and the previous summary chain state are
/// computed by the runtime and passed in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextBuildOptions {
    pub force_compaction: bool,
    /// Provider-observed context size: last real `completion.finished` usage
    /// total plus an estimate of messages appended since. `None` when no
    /// prior completion exists; the whole-history estimate then decides.
    pub observed_context_tokens: Option<u64>,
    /// Summary text of the previous `context.compacted` event on this
    /// branch. Folded into the new summary input, never retained.
    pub previous_summary: Option<String>,
    /// Model-written summary body from the recorded summarization
    /// completion. `None` falls back to the deterministic digest.
    pub summary_override: Option<String>,
}

/// Pure description of the summarization work a triggered compaction needs.
/// The runtime runs the actual completion and passes the result back through
/// [`ContextBuildOptions::summary_override`].
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionPlan {
    pub trigger: ContextCompactionTrigger,
    /// Plaintext transcript of the previous summary plus the messages that
    /// will be dropped, sized to the summarizer model's window. Submit as
    /// the single user message of the summarization completion.
    pub summarization_transcript: String,
    /// Completion budget, including room for model reasoning. The retained
    /// summary has its own, smaller budget in the compacted context.
    pub summary_budget_tokens: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextCompaction {
    pub summary: String,
    pub trigger: ContextCompactionTrigger,
    pub reason: Option<String>,
    pub summary_message_id: Option<MessageId>,
    pub first_kept_message_id: Option<MessageId>,
    pub messages_before: u32,
    pub messages_after: u32,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BranchSummary {
    pub summary: String,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
}

#[derive(Clone, Debug)]
struct MessageUnit {
    messages: Vec<Message>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FileActivity {
    files_read: BTreeSet<String>,
    files_modified: BTreeSet<String>,
}

#[derive(Clone, Debug)]
pub struct SystemPromptBuilder;

#[derive(Clone, Debug)]
pub struct SystemPromptInput<'a> {
    pub session: &'a SessionRecord,
    pub provider_family: &'a str,
    pub core_prompt: &'a InstructionDocument,
    pub provider_overlay: Option<&'a InstructionDocument>,
    pub instructions: &'a [InstructionDocument],
    pub plan: Option<&'a PlanInspection>,
    pub tools: &'a [ToolSpec],
}

impl ContextAssembler {
    pub fn new(config: BelltowerConfig) -> Result<Self> {
        Ok(Self {
            config,
            inputs: ContextInputs::default(),
            route: None,
            replay: None,
            windows: BelltowerConfig::context_window_catalog()?,
        })
    }

    #[must_use]
    pub fn with_inputs(mut self, inputs: ContextInputs) -> Self {
        self.inputs = inputs;
        self
    }

    #[must_use]
    pub fn with_route_limits(
        mut self,
        provider: &str,
        model: &str,
        window: Option<u64>,
        max_output: Option<u64>,
    ) -> Self {
        let window = window.filter(|n| *n > 0);
        let max_output = max_output.filter(|n| *n > 0);
        self.route = (window.is_some() || max_output.is_some()).then(|| RouteLimits {
            provider: provider.to_owned(),
            model: model.to_owned(),
            window,
            max_output,
        });
        self
    }

    /// Bind the adapter's history projection to the same admitted route and effective
    /// thinking settings used to construct ordinary requests throughout this turn.
    #[must_use]
    pub fn with_replay_sizing(
        mut self,
        sizer: Option<bt_core::ReplaySizer>,
        connection: &bt_core::ConnectionDescriptor,
        model: &str,
        endpoint: Option<String>,
        thinking: Option<ThinkingConfig>,
    ) -> Self {
        let thinking = effective_thinking_config(
            connection.provider_profile(),
            model,
            self.output_reserve_for(&connection.provider, model),
            thinking,
        );
        self.replay = sizer.map(|sizer| {
            (
                bt_core::ReplayTarget {
                    connection: connection.id.clone(),
                    model: model.to_owned(),
                    endpoint,
                    thinking_enabled: thinking.is_some_and(|t| t.enabled),
                },
                sizer,
            )
        });
        self
    }

    fn replay_costs(&self, messages: &[Message]) -> ReplayCosts {
        let mut costs = BTreeMap::new();
        if let Some((target, sizer)) = &self.replay {
            for message in messages.iter().filter(|m| {
                m.parts
                    .iter()
                    .any(|p| matches!(p, MessagePart::Reasoning { .. }))
            }) {
                let chars = sizer(target, message);
                if chars > 0 {
                    costs.insert(message.message_id, chars as u64 / 4 + 8);
                }
            }
        }
        let mut inputs = self.inputs.clone();
        // Approval continuations may have no new human message. Preserve the
        // task that led to the unfinished tool exchange across these turns.
        if let Some(last) = messages.iter().rposition(|m| inputs.is_task(m))
            && messages[last + 1..]
                .iter()
                .any(|m| m.role == Role::Tool || inputs.evidence.contains(&m.message_id))
        {
            inputs.active.insert(messages[last].message_id);
        }
        ReplayCosts {
            reasoning: costs,
            inputs,
        }
    }

    fn route_limits(&self, provider: &str, model: &str) -> Option<&RouteLimits> {
        self.route
            .as_ref()
            .filter(|r| r.provider == provider && r.model == model)
    }

    fn max_output_for(&self, provider: &str, model: &str) -> Option<u64> {
        self.route_limits(provider, model)
            .and_then(|r| r.max_output)
    }

    /// Share a single allowance across incoming agent reports. Leave space
    /// for the task, the current tool exchange and the model's answer.
    pub fn report_budget(
        &self,
        provider: &str,
        model: &str,
        system: Option<&str>,
        tools: &[ToolSpec],
        messages: &[Message],
    ) -> u64 {
        let mut available = self
            .context_window_for(provider, model)
            .saturating_sub(self.output_reserve_for(provider, model))
            .saturating_sub(estimate_fixed_input(system, tools));
        let task = messages.iter().rposition(|m| self.inputs.is_task(m));
        let exchange = messages.iter().rposition(|m| m.role == Role::Assistant);
        for (i, m) in messages.iter().enumerate() {
            if Some(i) == task
                || self.inputs.active.contains(&m.message_id)
                || (exchange.is_some_and(|start| i >= start)
                    && matches!(m.role, Role::Assistant | Role::Tool))
            {
                available = available.saturating_sub(estimate_message_tokens(m));
            }
        }
        (available / 8).min(self.config.context.max_tool_result_bytes as u64 / 4)
    }

    fn output_reserve_for(&self, provider: &str, model: &str) -> u64 {
        let configured = self.config.context.reserve_tokens;
        self.max_output_for(provider, model)
            .map_or(configured, |cap| cap.min(configured))
    }

    pub fn build_request(
        &self,
        connection_id: ConnectionId,
        provider: &str,
        model: &str,
        system_prompt: Option<String>,
        messages: Vec<Message>,
        tools: Vec<ToolSpec>,
        thinking: Option<ThinkingConfig>,
    ) -> CompletionRequest {
        self.build_request_with_metadata(
            connection_id,
            provider,
            model,
            system_prompt,
            messages,
            tools,
            thinking,
        )
        .request
    }

    pub fn build_request_with_options(
        &self,
        connection_id: ConnectionId,
        provider: &str,
        model: &str,
        system_prompt: Option<String>,
        messages: Vec<Message>,
        tools: Vec<ToolSpec>,
        thinking: Option<ThinkingConfig>,
        options: ContextBuildOptions,
    ) -> ContextBuildOutput {
        let window_tokens = self.context_window_for(provider, model);
        let output_tokens = self.output_reserve_for(provider, model);
        let max_prompt_tokens = window_tokens.saturating_sub(output_tokens);
        let fixed_tokens = estimate_fixed_input(system_prompt.as_deref(), &tools);
        let normalized_messages = normalize_messages(
            messages,
            self.config.context.max_tool_result_lines,
            self.config.context.max_tool_result_bytes,
        );
        let costs = self.replay_costs(&normalized_messages);
        let tokens_before = costs
            .messages(&normalized_messages)
            .saturating_add(fixed_tokens);

        let plan = compaction_budget(
            options.force_compaction,
            tokens_before,
            max_prompt_tokens,
            options.observed_context_tokens,
            trigger_tokens(
                window_tokens,
                self.config.context.compaction_trigger_fraction,
            ),
        );
        let plan = plan.filter(|_| fixed_tokens < max_prompt_tokens);
        let (selected_messages, compaction, tool_previews) =
            if let Some((trigger, effective_budget)) = plan {
                // Preview pointers and the shortened results belong to the same checkpoint.
                let mut candidate = normalized_messages.clone();
                let previews = bound_recent_tool_batch(
                    &costs,
                    &mut candidate,
                    effective_budget.saturating_sub(fixed_tokens),
                );
                let (candidate_messages, candidate_compaction) = compact_messages(
                    &costs,
                    candidate,
                    effective_budget.saturating_sub(fixed_tokens),
                    trigger,
                    self.config.context.compaction_user_message_budget_tokens,
                    options.previous_summary.as_deref(),
                    options.summary_override.as_deref(),
                    !previews.is_empty(),
                );
                let candidate_tokens = costs
                    .messages(&candidate_messages)
                    .saturating_add(fixed_tokens);
                match candidate_compaction {
                    Some(mut compaction) if candidate_tokens < tokens_before => {
                        compaction.tokens_before = tokens_before;
                        compaction.tokens_after = candidate_tokens;
                        compaction.messages_after = candidate_messages.len() as u32;
                        (candidate_messages, Some(compaction), previews)
                    }
                    _ => (normalized_messages, None, Vec::new()),
                }
            } else {
                (normalized_messages, None, Vec::new())
            };
        let profile = self
            .config
            .connections
            .iter()
            .find(|conn| conn.id == connection_id && conn.provider == provider)
            .map_or(provider, bt_core::ConnectionDescriptor::provider_profile);
        let thinking = effective_thinking_config(profile, model, output_tokens, thinking);

        ContextBuildOutput {
            request: CompletionRequest {
                provider_endpoint: None,
                connection_id,
                model: model.to_owned(),
                system_prompt,
                messages: selected_messages,
                tools,
                structured_output: None,
                max_tokens: Some(output_tokens),
                seed: None,
                temperature: None,
                thinking,
            },
            compaction,
            tool_previews,
        }
    }

    pub fn build_request_with_metadata(
        &self,
        connection_id: ConnectionId,
        provider: &str,
        model: &str,
        system_prompt: Option<String>,
        messages: Vec<Message>,
        tools: Vec<ToolSpec>,
        thinking: Option<ThinkingConfig>,
    ) -> ContextBuildOutput {
        self.build_request_with_options(
            connection_id,
            provider,
            model,
            system_prompt,
            messages,
            tools,
            thinking,
            ContextBuildOptions::default(),
        )
    }

    /// Decides whether the next build for these inputs will compact and, if
    /// so, describes the summarization work: which content is being dropped
    /// (rendered as a plaintext transcript sized for `summarizer_model`) and
    /// the summary token budget. Pure — runs no completion and records
    /// nothing. Returns `None` when no compaction would occur or when there
    /// is nothing to summarize.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn plan_compaction(
        &self,
        provider: &str,
        model: &str,
        summarizer_model: &str,
        system_prompt: Option<&str>,
        messages: &[Message],
        force_compaction: bool,
        observed_context_tokens: Option<u64>,
        previous_summary: Option<&str>,
    ) -> Option<CompactionPlan> {
        self.plan_compaction_with_tools(
            provider,
            model,
            summarizer_model,
            system_prompt,
            messages,
            &[],
            force_compaction,
            observed_context_tokens,
            previous_summary,
        )
    }

    /// Plan against the tool definitions that will accompany this exact call.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn plan_compaction_with_tools(
        &self,
        provider: &str,
        model: &str,
        summarizer_model: &str,
        system_prompt: Option<&str>,
        messages: &[Message],
        tools: &[ToolSpec],
        force_compaction: bool,
        observed_context_tokens: Option<u64>,
        previous_summary: Option<&str>,
    ) -> Option<CompactionPlan> {
        let window_tokens = self.context_window_for(provider, model);
        let output_tokens = self.output_reserve_for(provider, model);
        let max_prompt_tokens = window_tokens.saturating_sub(output_tokens);
        let fixed_tokens = estimate_fixed_input(system_prompt, tools);
        if fixed_tokens >= max_prompt_tokens {
            return None;
        }
        let mut normalized_messages = normalize_messages(
            messages.to_vec(),
            self.config.context.max_tool_result_lines,
            self.config.context.max_tool_result_bytes,
        );
        let costs = self.replay_costs(&normalized_messages);
        let tokens_before = costs
            .messages(&normalized_messages)
            .saturating_add(fixed_tokens);
        let (trigger, effective_budget) = compaction_budget(
            force_compaction,
            tokens_before,
            max_prompt_tokens,
            observed_context_tokens,
            trigger_tokens(
                window_tokens,
                self.config.context.compaction_trigger_fraction,
            ),
        )?;
        bound_recent_tool_batch(
            &costs,
            &mut normalized_messages,
            effective_budget.saturating_sub(fixed_tokens),
        );
        let selection = resolve_retention_selection(
            &costs,
            normalized_messages,
            effective_budget.saturating_sub(fixed_tokens),
            self.config.context.compaction_user_message_budget_tokens,
            trigger == ContextCompactionTrigger::Forced,
            previous_summary,
        );
        if selection.dropped.is_empty() {
            return None;
        }

        let summarizer_window = self.context_window_for(provider, summarizer_model);
        let summarizer_reserve = self.output_reserve_for(provider, summarizer_model);
        let generation_budget = (selection.summary_budget
            + selection.summary_budget.min(summarizer_reserve))
        .min((summarizer_window / 2).max(1))
        .min(
            self.max_output_for(provider, summarizer_model)
                .unwrap_or(u64::MAX),
        );
        let input_budget = summarizer_window
            .saturating_sub(summarizer_reserve)
            .saturating_sub(generation_budget)
            .saturating_sub(SUMMARIZATION_PROMPT_OVERHEAD_TOKENS)
            .max(512);
        // Even an inherited summary or a very small route cannot push the
        // maintenance request beyond its own input plus output allowance.
        let transcript_limit = summarizer_window
            .saturating_sub(generation_budget)
            .saturating_sub(estimate_text_tokens(bt_core::COMPACTION_SUMMARY_PROMPT));
        if transcript_limit < SUMMARY_BUDGET_MIN_TOKENS {
            return None;
        }
        let transcript = render_summarization_transcript(
            &costs.inputs,
            &selection.folded_summaries,
            &selection.dropped,
            input_budget.min(transcript_limit),
        );
        Some(CompactionPlan {
            trigger,
            summarization_transcript: truncate_to_token_estimate(&transcript, transcript_limit),
            summary_budget_tokens: generation_budget,
        })
    }

    #[must_use]
    pub fn context_window_for(&self, provider: &str, model: &str) -> u64 {
        self.context_window_with_source(provider, model).0
    }

    #[must_use]
    pub fn context_window_with_source(&self, provider: &str, model: &str) -> (u64, &'static str) {
        if let Some(window) = self
            .route_limits(provider, model)
            .and_then(|route| route.window)
        {
            return (window, "endpoint_catalog");
        }
        self.windows
            .window
            .iter()
            .find(|entry| entry.provider == provider && model.contains(&entry.model_pattern))
            .map(|entry| (entry.context_window_tokens, "model_window_table"))
            .unwrap_or((32_768, "default"))
    }

    /// Fast check for a request whose tools and messages already have their
    /// model-facing representation. No journal read or provider call is needed.
    pub fn needs_compaction(
        &self,
        provider: &str,
        request: &CompletionRequest,
        observed: Option<u64>,
    ) -> bool {
        let window = self.context_window_for(provider, &request.model);
        let estimate = estimate_request_input(request, &self.replay_costs(&request.messages));
        compaction_budget(
            false,
            estimate,
            window.saturating_sub(
                request
                    .max_tokens
                    .unwrap_or_else(|| self.output_reserve_for(provider, &request.model)),
            ),
            observed,
            trigger_tokens(window, self.config.context.compaction_trigger_fraction),
        )
        .is_some()
    }

    /// An indivisible tool proposal or user instruction may exceed even an
    /// otherwise empty window. Detect that before spending a provider request.
    pub fn check_request_fit(&self, provider: &str, request: &CompletionRequest) -> Result<()> {
        let window = self.context_window_for(provider, &request.model);
        let output = request
            .max_tokens
            .unwrap_or_else(|| self.output_reserve_for(provider, &request.model));
        if let Some(cap) = self.max_output_for(provider, &request.model)
            && output > cap
        {
            return Err(bt_core::BelltowerError::InvalidState(format!(
                "The request asks for {output} output tokens. The selected route for {} advertises a maximum of {cap}.",
                request.model
            )));
        }
        let needed = estimate_request_input(request, &self.replay_costs(&request.messages));
        if output > window || (output == window && needed > 0) {
            return Err(bt_core::BelltowerError::InvalidState(format!(
                "The {output}-token output allowance leaves no input space in the {window}-token context window for {}. Lower context.reserve_tokens or select a larger route.",
                request.model
            )));
        }
        let available = window - output;
        if needed > available {
            return Err(bt_core::BelltowerError::InvalidState(format!(
                "The retained messages, instructions and tool definitions need about {needed} input tokens. The configured limit for {} is {available}. Continue with a larger context window or shorten the request.",
                request.model
            )));
        }
        Ok(())
    }
}

/// Trigger threshold in tokens: `fraction` of the full model window,
/// falling back to the default fraction when the configured value is out of
/// the valid `(0, 1]` range.
fn trigger_tokens(window_tokens: u64, fraction: f64) -> u64 {
    let fraction = if fraction > 0.0 && fraction <= 1.0 {
        fraction
    } else {
        DEFAULT_TRIGGER_FRACTION
    };
    (window_tokens as f64 * fraction).floor() as u64
}

/// Make the same decision for preflight, summary planning and request assembly.
/// Target below the trigger: fitting the full window can leave a long turn
/// above the trigger even immediately after paying for a summary.
fn compaction_budget(
    force_compaction: bool,
    estimated_tokens: u64,
    max_prompt_tokens: u64,
    observed_context_tokens: Option<u64>,
    trigger_tokens: u64,
) -> Option<(ContextCompactionTrigger, u64)> {
    let observed = observed_context_tokens.unwrap_or(0);
    let (trigger, target) = if force_compaction {
        (ContextCompactionTrigger::Forced, max_prompt_tokens)
    } else if estimated_tokens > max_prompt_tokens || observed > trigger_tokens {
        let ceiling = max_prompt_tokens.min(trigger_tokens);
        (ContextCompactionTrigger::TokenBudget, ceiling - ceiling / 8)
    } else {
        return None;
    };
    // Convert the target to local estimates without expanding it if the
    // estimate was conservative. Use the provider's full count, including cache.
    let budget = if observed > estimated_tokens {
        (u128::from(target) * u128::from(estimated_tokens) / u128::from(observed)) as u64
    } else {
        target
    };
    Some((trigger, budget))
}

fn effective_thinking_config(
    provider: &str,
    model: &str,
    reserve_tokens: u64,
    requested: Option<ThinkingConfig>,
) -> Option<ThinkingConfig> {
    if requested.is_some() {
        return requested;
    }

    if matches!(provider, "openai" | "openai-chatgpt") && openai_reasoning_effort(model).is_some() {
        return Some(ThinkingConfig {
            enabled: true,
            effort: openai_reasoning_effort(model),
            budget_tokens: None,
            include_summaries: true,
        });
    }

    if provider == "kimi" && model == "kimi-k3" {
        return Some(ThinkingConfig {
            enabled: true,
            effort: Some(ThinkingEffort::Max),
            budget_tokens: None,
            include_summaries: false,
        });
    }
    if provider == "anthropic" && supports_anthropic_thinking(model) {
        return Some(ThinkingConfig {
            enabled: true,
            effort: Some(ThinkingEffort::High),
            budget_tokens: Some(default_anthropic_thinking_budget(reserve_tokens)),
            include_summaries: true,
        });
    }

    None
}

fn openai_reasoning_effort(model: &str) -> Option<ThinkingEffort> {
    bt_core::model_capability::openai_default_reasoning_effort(model)
}

fn supports_anthropic_thinking(model: &str) -> bool {
    bt_core::model_capability::anthropic_supports_thinking(model)
}

fn default_anthropic_thinking_budget(reserve_tokens: u64) -> u64 {
    let upper = reserve_tokens.saturating_sub(1);
    if upper < 1_024 {
        upper.max(1)
    } else {
        reserve_tokens
            .saturating_sub(1_024)
            .clamp(1_024, 32_768)
            .min(upper)
    }
}

impl SystemPromptBuilder {
    #[must_use]
    pub fn build(input: SystemPromptInput<'_>) -> String {
        let surfaces = if input.tools.is_empty() {
            Vec::new()
        } else {
            validation_surfaces_for_project(&input.session.project_root)
        };
        Self::build_with_validation(input, &surfaces)
    }

    pub fn build_with_validation(input: SystemPromptInput<'_>, surfaces: &[String]) -> String {
        let mut sections = vec![input.core_prompt.body.trim().to_owned()];

        if let Some(objective) = &input.session.objective
            && !objective.trim().is_empty()
        {
            sections.push(format!("Objective:\n{}", objective.trim()));
        }

        if input.tools.is_empty() {
            sections.push(
                "Tools are disabled for this turn. Work directly from the information supplied."
                    .into(),
            );
        } else {
            sections.push(render_runtime_context(input.session, input.tools, surfaces));
        }

        if let Some(tool_guidance) = render_tool_guidance(input.tools) {
            sections.push(tool_guidance);
        }

        if let Some(overlay) = input.provider_overlay
            && !overlay.body.trim().is_empty()
        {
            sections.push(format!(
                "Provider notes ({provider}):\n{}",
                overlay.body.trim(),
                provider = input.provider_family
            ));
        }

        if !input.instructions.is_empty() {
            sections.push(render_instruction_documents(input.instructions));
        }

        if let Some(plan) = input.plan
            && !plan.items.is_empty()
        {
            sections.push(render_active_plan(plan));
        }

        sections.join("\n\n")
    }
}

fn render_runtime_context(
    session: &SessionRecord,
    tools: &[ToolSpec],
    validation_surfaces: &[String],
) -> String {
    let mut lines = vec![
        "Runtime context:".to_owned(),
        format!("- cwd: {}", session.project_root),
        format!("- connection: {}", session.connection_id),
    ];

    if let Some(model_id) = &session.model_id
        && !model_id.trim().is_empty()
    {
        lines.push(format!("- model: {model_id}"));
    }

    lines.push(format!(
        "- tool mode: {}",
        match session.tool_mode {
            bt_core::SessionToolMode::Standard => "standard",
            bt_core::SessionToolMode::Extended => "extended",
        }
    ));
    if tools.iter().any(|tool| tool.name == "shell") {
        lines.push("- shell commands run from this cwd/project root.".to_owned());
    }
    if tools.iter().any(|tool| {
        matches!(
            tool.name.as_str(),
            "read" | "write" | "edit" | "list" | "search"
        )
    }) {
        lines.push("- Use workspace-relative paths for file operations.".to_owned());
    }

    if !validation_surfaces.is_empty() {
        lines.push("- validation surfaces detected:".to_owned());
        for surface in validation_surfaces {
            lines.push(format!("  - {surface}"));
        }
    }

    lines.join("\n")
}

const MAX_VALIDATION_SURFACES: usize = 12;
const MAX_VALIDATION_SCAN_DEPTH: usize = 3;
const MAX_VALIDATION_SCAN_ENTRIES: usize = 256;

#[must_use]
pub fn validation_surfaces_for_project(project_root: &camino::Utf8Path) -> Vec<String> {
    let mut surfaces = BTreeSet::new();
    let mut visited_entries = 0;
    scan_validation_surfaces(
        project_root,
        project_root,
        0,
        &mut visited_entries,
        &mut surfaces,
    );
    surfaces.into_iter().take(MAX_VALIDATION_SURFACES).collect()
}

fn scan_validation_surfaces(
    project_root: &camino::Utf8Path,
    dir: &camino::Utf8Path,
    depth: usize,
    visited_entries: &mut usize,
    surfaces: &mut BTreeSet<String>,
) {
    if depth > MAX_VALIDATION_SCAN_DEPTH || *visited_entries >= MAX_VALIDATION_SCAN_ENTRIES {
        return;
    }

    let Ok(entries) = fs::read_dir(dir.as_std_path()) else {
        return;
    };
    let mut entries = entries.filter_map(|entry| entry.ok()).collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_string());

    for entry in entries {
        if *visited_entries >= MAX_VALIDATION_SCAN_ENTRIES {
            break;
        }
        *visited_entries += 1;

        let name = entry.file_name().to_string_lossy().to_string();
        if should_skip_validation_scan_entry(&name) {
            continue;
        }

        let path = entry.path();
        let Ok(path) = camino::Utf8PathBuf::from_path_buf(path) else {
            continue;
        };
        let is_dir = entry
            .file_type()
            .map(|file_type| file_type.is_dir())
            .unwrap_or(false);

        if is_validation_surface_name(&name, is_dir)
            && let Some(surface) = relative_surface_path(project_root, &path, is_dir)
        {
            surfaces.insert(surface);
        }

        if is_dir && should_descend_validation_scan(&name, depth) {
            scan_validation_surfaces(project_root, &path, depth + 1, visited_entries, surfaces);
        }
    }
}

fn relative_surface_path(
    project_root: &camino::Utf8Path,
    path: &camino::Utf8Path,
    is_dir: bool,
) -> Option<String> {
    let relative = path.strip_prefix(project_root).ok()?;
    let mut rendered = relative.as_str().to_owned();
    if rendered.is_empty() {
        return None;
    }
    if is_dir && !rendered.ends_with('/') {
        rendered.push('/');
    }
    Some(rendered)
}

fn should_skip_validation_scan_entry(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".belltower" | "target" | "node_modules" | ".venv" | "venv" | "__pycache__"
    ) || name.starts_with('.')
}

fn should_descend_validation_scan(name: &str, depth: usize) -> bool {
    if depth == 0 {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "test"
            | "tests"
            | "spec"
            | "specs"
            | "fixture"
            | "fixtures"
            | "schema"
            | "schemas"
            | "expected"
            | "golden"
    )
}

fn is_validation_surface_name(name: &str, is_dir: bool) -> bool {
    let lower = name.to_ascii_lowercase();
    if is_dir {
        return matches!(
            lower.as_str(),
            "test"
                | "tests"
                | "spec"
                | "specs"
                | "fixture"
                | "fixtures"
                | "schema"
                | "schemas"
                | "expected"
                | "golden"
        );
    }

    matches!(
        lower.as_str(),
        "agents.md" | "readme.md" | "makefile" | "justfile" | "pyproject.toml" | "package.json"
    ) || lower.contains("test")
        || lower.contains("spec")
        || lower.contains("schema")
        || lower.contains("fixture")
        || lower.contains("expected")
        || lower.contains("golden")
}

fn render_tool_guidance(tools: &[ToolSpec]) -> Option<String> {
    const TOOL_GUIDANCE_ORDER: [(&str, &str); 12] = [
        ("search", "discover files or matching content"),
        ("read", "inspect a known file"),
        ("list", "inspect directory structure"),
        ("edit", "make deliberate local file changes"),
        ("write", "create or replace a file intentionally"),
        (
            "shell",
            "use only when the structured tools are not the right fit",
        ),
        ("web_search", "discover external web sources by topic"),
        ("web_fetch", ""),
        ("plan", "track multi-step work explicitly when it helps"),
        (
            "ask",
            "pause and ask the human when required input is missing",
        ),
        (
            "session_search",
            "find earlier messages and tool evidence by text, then open a hit with inspect(query=event) using its event_id and any part_index and offset",
        ),
        (
            "inspect",
            "read an original message by ID with query=message, or inspect recorded harness state",
        ),
    ];

    let active_tools = tools
        .iter()
        .map(|tool| (tool.name.as_str(), tool))
        .collect::<BTreeMap<_, _>>();
    let mut lines = Vec::new();

    for (name, description) in TOOL_GUIDANCE_ORDER {
        if let Some(tool) = active_tools.get(name) {
            let description = if description.is_empty() {
                &tool.description
            } else {
                description
            };
            lines.push(format!("- `{name}`: {description}"));
        }
    }

    if active_tools.contains_key("catalogue") {
        lines.push(
            "- `catalogue`: discover additional external tools when the visible set is not enough."
                .to_owned(),
        );
    }

    (!lines.is_empty()).then(|| format!("Tool guidance:\n{}", lines.join("\n")))
}

fn render_instruction_documents(instructions: &[InstructionDocument]) -> String {
    instructions
        .iter()
        .map(|doc| format!("## {}\n{}", doc.title, doc.body.trim()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn render_active_plan(plan: &PlanInspection) -> String {
    let items = plan
        .items
        .iter()
        .map(|item| {
            format!(
                "- [{}] {}: {}",
                render_plan_status(&item.status),
                item.id,
                item.content
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("Active plan:\n{items}")
}

fn render_plan_status(status: &PlanStatus) -> &'static str {
    match status {
        PlanStatus::Pending => "pending",
        PlanStatus::InProgress => "in_progress",
        PlanStatus::Completed => "completed",
        PlanStatus::Blocked => "blocked",
    }
}

pub fn summarize_messages(messages: &[Message], max_tokens: u64) -> Option<BranchSummary> {
    let normalized = normalize_messages(messages.to_vec(), 2_000, 51_200);
    let file_activity = collect_file_activity(&normalized);
    let summary = build_summary(
        &ContextInputs::default(),
        &normalized,
        &file_activity,
        max_tokens,
    )?;
    Some(BranchSummary {
        summary,
        files_read: file_activity.files_read.into_iter().collect(),
        files_modified: file_activity.files_modified.into_iter().collect(),
    })
}

/// One compaction retention decision: what stays verbatim, what gets
/// summarized, and which previous summaries fold into the chain.
#[derive(Clone, Debug)]
struct RetentionSelection {
    pinned_prefix: Vec<Message>,
    /// Older real user messages kept verbatim (chronological order),
    /// selected newest-first within the user budget.
    retained_users: Vec<Message>,
    /// Recent tail kept verbatim, all roles, cut only at message-unit
    /// boundaries (chronological order).
    tail: Vec<Message>,
    /// Messages leaving the selected context; the summarization input
    /// (chronological order, excludes retained user messages).
    dropped: Vec<Message>,
    /// Bodies of previous compaction summaries (event chain state plus any
    /// summary messages found in the history), oldest first. Folded into
    /// the summarization input and never retained.
    folded_summaries: Vec<String>,
    /// Token budget reserved for the summary message.
    summary_budget: u64,
    messages_before: u32,
}

/// Selects retention for one compaction: [pinned system prefix] + [older
/// user messages within budget] + [summary] + [assistant-boundary tail],
/// then shrinks deterministically until the estimated total (with the
/// summary budget as a placeholder) fits `budget_tokens`.
fn resolve_retention_selection(
    costs: &ReplayCosts,
    messages: Vec<Message>,
    budget_tokens: u64,
    user_budget_config: u64,
    force_compaction: bool,
    previous_summary: Option<&str>,
) -> RetentionSelection {
    let messages_before = messages.len() as u32;
    let (mut folded_summaries, messages) = extract_summary_messages(messages);
    if let Some(previous) = previous_summary {
        let body = normalize_summary_body(previous);
        if !body.is_empty() && !folded_summaries.contains(&body) {
            folded_summaries.insert(0, body);
        }
    }

    let (pinned_prefix, remainder) = split_system_prefix(messages);
    let active = &costs.inputs.active;
    // Message timestamps can precede claim time. Preserve journal visibility
    // order even when a provisional retention decision is reversed.
    let order: BTreeMap<_, _> = remainder
        .iter()
        .enumerate()
        .map(|(i, m)| (m.message_id, i))
        .collect();
    let prefix_tokens = costs.messages(&pinned_prefix);
    let units = build_message_units(remainder, costs);

    let available = budget_tokens.saturating_sub(prefix_tokens);
    let summary_budget =
        (available / 8).clamp(SUMMARY_BUDGET_MIN_TOKENS, SUMMARY_BUDGET_MAX_TOKENS);
    let content_budget = available.saturating_sub(summary_budget);
    let user_budget = user_budget_config.min(content_budget / 2);
    let tail_budget = content_budget.saturating_sub(user_budget);

    // Tail: walk backward from the newest unit, cutting only at unit
    // boundaries; the last unit is always kept.
    // A report arriving after a tool result does not supersede that exchange.
    let last_exchange = units
        .iter()
        .rposition(|unit| unit.messages.iter().any(|m| m.role == Role::Assistant))
        .filter(|&i| units[i].messages.iter().any(|m| m.tool_call().is_some()));
    let required_tail = last_exchange.map_or(1, |i| units.len() - i);
    let mut tail_units: Vec<MessageUnit> = Vec::new();
    let mut tail_tokens = 0u64;
    let mut cut_index = units.len();
    for (index, unit) in units.iter().enumerate().rev() {
        let unit_tokens = costs.messages(&unit.messages);
        if tail_units.len() < required_tail
            || tail_tokens.saturating_add(unit_tokens) <= tail_budget
        {
            tail_units.insert(0, unit.clone());
            tail_tokens = tail_tokens.saturating_add(unit_tokens);
            cut_index = index;
        } else {
            break;
        }
    }
    let mut dropped_units: Vec<MessageUnit> = units[..cut_index].to_vec();
    // The retained tail must never open on an orphan tool-result message.
    while tail_units.len() > 1
        && tail_units
            .first()
            .and_then(|unit| unit.messages.first())
            .is_some_and(|message| message.role == Role::Tool)
    {
        dropped_units.push(tail_units.remove(0));
    }

    // Older real user messages: newest-first selection within the user
    // budget, retained verbatim in chronological order.
    let dropped_messages = flatten_units(&dropped_units);
    let mut retained_user_ids = BTreeSet::new();
    let mut user_tokens = 0u64;
    for message in dropped_messages.iter().rev() {
        if !costs.inputs.is_task(message) {
            continue;
        }
        if message.text_parts().next().is_none() && !active.contains(&message.message_id) {
            continue;
        }
        let message_tokens = costs.message(message);
        if !active.contains(&message.message_id)
            && user_tokens.saturating_add(message_tokens) > user_budget
        {
            continue;
        }
        user_tokens = user_tokens.saturating_add(message_tokens);
        retained_user_ids.insert(message.message_id);
    }
    let mut retained_users: Vec<Message> = dropped_messages
        .iter()
        .filter(|message| retained_user_ids.contains(&message.message_id))
        .cloned()
        .collect();
    let mut dropped: Vec<Message> = dropped_messages
        .into_iter()
        .filter(|message| !retained_user_ids.contains(&message.message_id))
        .collect();

    // Moving a tail boundary must not discard the active task or steering.
    let split = |unit: MessageUnit, retained: &mut Vec<Message>, dropped: &mut Vec<Message>| {
        for message in unit.messages {
            if active.contains(&message.message_id) && costs.inputs.is_task(&message) {
                retained.push(message);
            } else {
                dropped.push(message);
            }
        }
    };
    while force_compaction && dropped.is_empty() && tail_units.len() > required_tail {
        split(tail_units.remove(0), &mut retained_users, &mut dropped);
    }

    // Deterministic shrink until the placeholder-estimated total fits.
    loop {
        let tail_messages = flatten_units(&tail_units);
        let total = prefix_tokens
            .saturating_add(costs.messages(&retained_users))
            .saturating_add(summary_budget)
            .saturating_add(costs.messages(&tail_messages));
        if total <= budget_tokens {
            break;
        }
        if let Some(index) = retained_users
            .iter()
            .position(|m| !active.contains(&m.message_id))
        {
            let removed = retained_users.remove(index);
            dropped.push(removed);

            continue;
        }
        if tail_units.len() > required_tail {
            split(tail_units.remove(0), &mut retained_users, &mut dropped);
            continue;
        }
        // When a mailbox burst follows the last tool result, keep the
        // exchange and newest input, but earlier updates may be summarized.
        if let Some(i) = tail_units
            .iter()
            .take(tail_units.len().saturating_sub(1))
            .position(|u| {
                u.messages
                    .iter()
                    .all(|m| costs.inputs.evidence.contains(&m.message_id))
            })
        {
            dropped.extend(tail_units.remove(i).messages);
            continue;
        }
        break;
    }

    dropped.sort_by_key(|m| order[&m.message_id]);
    RetentionSelection {
        pinned_prefix,
        retained_users,
        tail: flatten_units(&tail_units),
        dropped,
        folded_summaries,
        summary_budget,
        messages_before,
    }
}

fn compact_messages(
    costs: &ReplayCosts,
    messages: Vec<Message>,
    budget_tokens: u64,
    trigger: ContextCompactionTrigger,
    user_budget_config: u64,
    previous_summary: Option<&str>,
    summary_override: Option<&str>,
    shortened_results: bool,
) -> (Vec<Message>, Option<ContextCompaction>) {
    let selection = resolve_retention_selection(
        costs,
        messages,
        budget_tokens,
        user_budget_config,
        trigger == ContextCompactionTrigger::Forced,
        previous_summary,
    );
    let file_activity = collect_file_activity(&selection.dropped);

    let non_summary_tokens = costs
        .messages(&selection.pinned_prefix)
        .saturating_add(costs.messages(&selection.retained_users))
        .saturating_add(costs.messages(&selection.tail));
    let summary_token_room = budget_tokens
        .saturating_sub(non_summary_tokens)
        .clamp(16, selection.summary_budget.max(16));
    if selection.dropped.is_empty() && !shortened_results {
        let mut original = selection.pinned_prefix;
        original.extend(selection.retained_users);
        original.extend(selection.tail);
        return (original, None);
    }
    let sources = source_pointers(&costs.inputs, &selection.dropped, summary_token_room);
    let prose_room = if sources.is_empty() {
        summary_token_room
    } else {
        summary_token_room
            .saturating_sub(estimate_text_tokens(&sources))
            .max(1)
    };
    let summary_body = match summary_override {
        Some(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        _ => compose_fallback_summary_body(
            &costs.inputs,
            &selection.dropped,
            &selection.folded_summaries,
            &file_activity,
            prose_room,
        )
        .or_else(|| {
            shortened_results.then(|| "Large tool results can be read by message ID.".to_owned())
        }),
    };

    let Some(summary_body) = summary_body else {
        // Nothing dropped and no chain to carry: leave the context as-is.
        let mut original = selection.pinned_prefix;
        original.extend(selection.retained_users);
        original.extend(selection.dropped);
        original.extend(selection.tail);
        return (original, None);
    };

    let summary_text = format!(
        "{COMPACTION_SUMMARY_MARKER}\n{}{sources}",
        truncate_to_token_estimate(&summary_body, prose_room)
    );
    let summary_message = Message::text(Role::System, summary_text.clone());
    let summary_message_id = summary_message.message_id;
    let first_kept_message_id = selection
        .tail
        .first()
        .or_else(|| selection.retained_users.first())
        .map(|message| message.message_id);

    let mut selected_messages = selection.pinned_prefix;
    selected_messages.extend(selection.retained_users);
    selected_messages.push(summary_message);
    selected_messages.extend(selection.tail);

    let compaction = ContextCompaction {
        summary: summary_text,
        trigger,
        reason: Some(match trigger {
            ContextCompactionTrigger::Forced => "forced".to_owned(),
            ContextCompactionTrigger::TokenBudget => "token_budget".to_owned(),
        }),
        summary_message_id: Some(summary_message_id),
        first_kept_message_id,
        messages_before: selection.messages_before,
        messages_after: 0,
        tokens_before: 0,
        tokens_after: 0,
        files_read: file_activity.files_read.into_iter().collect(),
        files_modified: file_activity.files_modified.into_iter().collect(),
    };
    (selected_messages, Some(compaction))
}

/// Removes synthetic compaction summary messages from the history and
/// returns their bodies (oldest first) for chain folding.
fn extract_summary_messages(messages: Vec<Message>) -> (Vec<String>, Vec<Message>) {
    let mut folded = Vec::new();
    let mut remaining = Vec::with_capacity(messages.len());
    for message in messages {
        if let Some(body) = summary_message_body(&message) {
            if !folded.contains(&body) {
                folded.push(body);
            }
        } else {
            remaining.push(message);
        }
    }
    (folded, remaining)
}

/// Recognizes a synthetic compaction summary message (marker prefix, or the
/// legacy digest first line) and returns its body text.
fn summary_message_body(message: &Message) -> Option<String> {
    if message.role != Role::System {
        return None;
    }
    let text = message.text_parts().collect::<Vec<_>>().join("\n");
    let trimmed = text.trim_start();
    if trimmed.starts_with(COMPACTION_SUMMARY_MARKER)
        || trimmed.starts_with(LEGACY_SUMMARY_FIRST_LINE)
    {
        let body = normalize_summary_body(trimmed);
        (!body.is_empty()).then_some(body)
    } else {
        None
    }
}

/// Strips the summary marker prefix (when present) and surrounding
/// whitespace, leaving the summary body.
fn normalize_summary_body(text: &str) -> String {
    let trimmed = text.trim();
    trimmed
        .strip_prefix(COMPACTION_SUMMARY_MARKER)
        .unwrap_or(trimmed)
        .trim()
        .to_owned()
}

/// Deterministic digest fallback: the rule-based digest of the dropped
/// messages first (legacy shape), then previous summaries carried forward so
/// the chain never loses its accumulated state.
fn compose_fallback_summary_body(
    inputs: &ContextInputs,
    dropped: &[Message],
    folded_summaries: &[String],
    file_activity: &FileActivity,
    budget_tokens: u64,
) -> Option<String> {
    let mut sections = Vec::new();
    if !folded_summaries.is_empty() {
        let folded_budget = (budget_tokens / 2).max(SUMMARY_BUDGET_MIN_TOKENS);
        sections.push(truncate_to_token_estimate(
            &format!("Previous summary:\n{}", folded_summaries.join("\n\n")),
            folded_budget,
        ));
    }
    let folded_tokens = sections
        .iter()
        .map(|section| estimate_text_tokens(section))
        .sum::<u64>();
    if let Some(digest) = build_summary(
        inputs,
        dropped,
        file_activity,
        budget_tokens.saturating_sub(folded_tokens).max(64),
    ) {
        sections.insert(0, digest);
    }
    (!sections.is_empty()).then(|| sections.join("\n"))
}

fn truncate_to_token_estimate(text: &str, budget_tokens: u64) -> String {
    if estimate_text_tokens(text) <= budget_tokens {
        return text.to_owned();
    }
    let characters =
        usize::try_from(budget_tokens.saturating_sub(8).saturating_mul(4)).unwrap_or(usize::MAX);
    let prefix: String = text.chars().take(characters.saturating_sub(3)).collect();
    format!("{prefix}...")
}

/// A small set of real IDs gives even a fallback digest a route back to
/// original evidence. Leave most of the handoff budget for its prose.
fn source_pointers(inputs: &ContextInputs, dropped: &[Message], room: u64) -> String {
    let mut sources = String::new();
    let limit = room / 3;
    for message in dropped
        .iter()
        .rev()
        .filter(|m| inputs.is_task(m))
        .chain(
            dropped
                .iter()
                .rev()
                .filter(|m| m.role != Role::System && !inputs.is_task(m)),
        )
        .take(4)
    {
        let candidate = if sources.is_empty() {
            format!(
                "\nSource messages (inspect by message_id): {}",
                message.message_id
            )
        } else {
            format!("{sources}, {}", message.message_id)
        };
        if estimate_text_tokens(&candidate) > limit {
            break;
        }
        sources = candidate;
    }
    sources
}

/// Renders the summarization input: previous summaries first, then the
/// dropped messages as a plaintext transcript. When the input budget binds,
/// the oldest dropped messages are elided (they are covered by the previous
/// summary chain) and the elision is stated.
fn render_summarization_transcript(
    inputs: &ContextInputs,
    folded_summaries: &[String],
    dropped: &[Message],
    input_budget_tokens: u64,
) -> String {
    let mut header = String::new();
    if !folded_summaries.is_empty() {
        header.push_str(
            "Previous compaction summary (fold its still-relevant content into the new summary):\n",
        );
        header.push_str(&folded_summaries.join("\n\n"));
        header.push_str("\n\n");
    }

    let lines: Vec<String> = dropped
        .iter()
        .map(|m| render_message_for_transcript(inputs, m))
        .collect();
    let line_tokens: Vec<u64> = lines
        .iter()
        .map(|line| estimate_text_tokens(line))
        .collect();
    let header_tokens = estimate_text_tokens(&header).saturating_add(64);
    let body_budget = input_budget_tokens.saturating_sub(header_tokens);
    let mut start = lines.len();
    let mut used = 0u64;
    while start > 0 {
        let next = used.saturating_add(line_tokens[start - 1]);
        if next > body_budget {
            break;
        }
        used = next;
        start -= 1;
    }

    let mut transcript = header;
    if start > 0 {
        transcript.push_str(&format!(
            "[{start} earlier messages omitted from this excerpt; originals are available in session history]\n"
        ));
    }
    transcript.push_str("Messages being dropped from the model-visible context:\n");
    if lines.is_empty() {
        transcript.push_str("(No additional messages.)");
    } else if start == lines.len() {
        // A single large message can exceed the entire summarizer window.
        // Keep its reference and a bounded excerpt.
        transcript.push_str(&truncate_to_token_estimate(
            lines.last().expect("nonempty"),
            body_budget,
        ));
    } else {
        transcript.push_str(&lines[start..].join("\n"));
    }
    // Give the maintenance call a current assignment after the quoted history,
    // whose last line can itself be an old instruction to the assistant.
    transcript.push_str("\n\nEnd of archived messages. Write the handoff for the next agent now.");
    transcript
}

fn render_message_for_transcript(inputs: &ContextInputs, message: &Message) -> String {
    let role = match message.role {
        Role::System => "system",
        Role::User => inputs.agent_label(message).unwrap_or("user"),
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    let rendered = message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Image { image } => Some(image.label()),
            MessagePart::Text { text } => Some(text.clone()),
            MessagePart::ToolCall { call } => Some(format!(
                "[tool_call {} {}]",
                call.tool_name,
                truncate_chars(&call.arguments.to_string(), 400)
            )),
            MessagePart::ToolResult { result } => Some(format!(
                "[tool_result {}{} {}]",
                result.tool_name,
                if result.is_error { " error" } else { "" },
                truncate_chars(&result.output.to_string(), 800)
            )),
            MessagePart::Refusal {
                text: Some(text), ..
            } => Some(format!("[refusal] {text}")),
            MessagePart::Structured { value, .. } => Some(format!(
                "[structured] {}",
                truncate_chars(&value.to_string(), 400)
            )),
            MessagePart::Reasoning { .. } | MessagePart::Refusal { text: None, .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let rendered = if rendered.is_empty() {
        "[non-text message]".to_owned()
    } else {
        rendered
    };
    format!("[{role}] [message_id={}] {rendered}", message.message_id)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut truncated = text.chars().take(max_chars).collect::<String>();
    if truncated.chars().count() < text.chars().count() {
        truncated.push_str("...");
    }
    truncated.replace('\n', " ")
}

fn split_system_prefix(messages: Vec<Message>) -> (Vec<Message>, Vec<Message>) {
    let split_index = messages
        .iter()
        .position(|message| message.role != Role::System)
        .unwrap_or(messages.len());
    let mut messages = messages;
    let remainder = messages.split_off(split_index);
    (messages, remainder)
}

/// Groups messages into indivisible retention units. A unit opens at any
/// message and, while it has tool calls awaiting results, absorbs following
/// messages (matching results, further same-step tool calls, and anything
/// interposed between a call and its result). Cuts happen only at unit
/// boundaries, so a tool_use and its tool_result — and an approval-paused
/// assistant call and its later result — are never split.
fn build_message_units(messages: Vec<Message>, costs: &ReplayCosts) -> Vec<MessageUnit> {
    let mut units = Vec::new();
    let mut index = 0usize;
    while index < messages.len() {
        let mut unit_messages = Vec::new();
        if costs.reasoning.contains_key(&messages[index].message_id)
            && messages[index].role == Role::Assistant
            && messages[index + 1..]
                .first()
                .is_some_and(|m| m.tool_call().is_some())
        {
            unit_messages.push(messages[index].clone());
            index += 1;
        }
        let mut pending = message_tool_call_ids(&messages[index])
            .into_iter()
            .collect::<BTreeSet<_>>();
        unit_messages.push(messages[index].clone());
        index += 1;
        while !pending.is_empty() && index < messages.len() {
            let next = &messages[index];
            for call_id in message_tool_result_ids(next) {
                pending.remove(&call_id);
            }
            for call_id in message_tool_call_ids(next) {
                pending.insert(call_id);
            }
            unit_messages.push(next.clone());
            index += 1;
        }
        units.push(MessageUnit {
            messages: unit_messages,
        });
    }
    units
}

/// A single parallel batch must keep every call and answer. Replace oversized
/// result bodies in the working copy with a preview and a journal pointer so
/// the current assignment and a handoff still fit. The journal keeps every byte.
fn bound_recent_tool_batch(
    costs: &ReplayCosts,
    messages: &mut [Message],
    budget: u64,
) -> Vec<bt_core::ContextToolPreview> {
    let mut previews = Vec::new();
    let Some(call) = messages
        .iter()
        .rposition(|message| message.role == Role::Assistant)
    else {
        return previews;
    };
    if messages[call].tool_call().is_none() {
        return previews;
    }
    // Native parallel proposals are consecutive assistant messages. Include all
    // siblings before deciding how many result bodies need a journal preview.
    let first_call = messages[..call]
        .iter()
        .rposition(|m| m.tool_call().is_none())
        .map_or(0, |i| i + 1);
    let start = first_call
        .checked_sub(1)
        .filter(|&i| {
            messages[i].role == Role::Assistant
                && costs.reasoning.contains_key(&messages[i].message_id)
        })
        .unwrap_or(first_call);
    let (history, batch) = messages.split_at_mut(start);
    // Include the assistant's arguments and any user steering inside the batch.
    let prefix = history
        .iter()
        .take_while(|m| m.role == Role::System && summary_message_body(m).is_none())
        .map(|m| costs.message(m))
        .sum::<u64>();
    let user: u64 = history
        .iter()
        .filter(|m| costs.inputs.is_task(m) && costs.inputs.active.contains(&m.message_id))
        .map(|m| costs.message(m))
        .sum();
    let available = budget.saturating_sub(prefix);
    let summary = (available / 8).clamp(SUMMARY_BUDGET_MIN_TOKENS, SUMMARY_BUDGET_MAX_TOKENS);
    let batch_budget = available.saturating_sub(summary).saturating_sub(user);
    let mut size = costs.messages(batch);
    if size <= batch_budget {
        return previews;
    }

    let mut outputs = Vec::new();
    for (index, message) in batch.iter().enumerate() {
        for (part_index, part) in message.parts.iter().enumerate() {
            if let MessagePart::ToolResult { result } = part {
                outputs.push((
                    estimate_text_tokens(&result.output.to_string()),
                    index,
                    part_index,
                ));
            }
        }
    }
    // Keep as much original output as will fit. The largest reduction comes first.
    outputs.sort_unstable_by(|a, b| b.cmp(a));
    for (old_size, index, part_index) in outputs {
        let message = &mut batch[index];
        let MessagePart::ToolResult { result } = &message.parts[part_index] else {
            continue;
        };
        let text = result.output.to_string();
        if text.chars().count() <= 200 {
            continue;
        }
        let preview = bt_core::ContextToolPreview {
            message_id: message.message_id,
            part_index,
            preview: truncate_chars(&text, 200),
        };
        let replacement = preview_output(&preview);
        let new_size = estimate_text_tokens(&replacement.to_string());
        if new_size >= old_size {
            continue;
        }
        if let MessagePart::ToolResult { result } = &mut message.parts[part_index] {
            result.output = replacement;
        }
        previews.push(preview);
        size = size.saturating_sub(old_size - new_size);
        if size <= batch_budget {
            break;
        }
    }
    previews
}

/// Reapply the same excerpt after restoring a checkpoint from its journal.
pub fn restore_tool_preview(message: &mut Message, preview: &bt_core::ContextToolPreview) {
    if let Some(MessagePart::ToolResult { result }) = message.parts.get_mut(preview.part_index) {
        result.output = preview_output(preview);
    }
}

fn preview_output(preview: &bt_core::ContextToolPreview) -> Value {
    serde_json::json!({
        "truncated": true, "message_id": preview.message_id,
        "part_index": preview.part_index, "preview": preview.preview
    })
}

fn message_tool_call_ids(message: &Message) -> Vec<String> {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::ToolCall { call } => Some(call.call_id.clone()),
            _ => None,
        })
        .collect()
}

fn message_tool_result_ids(message: &Message) -> Vec<String> {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::ToolResult { result } => Some(result.call_id.to_string()),
            _ => None,
        })
        .collect()
}

fn flatten_units(units: &[MessageUnit]) -> Vec<Message> {
    units
        .iter()
        .flat_map(|unit| unit.messages.iter().cloned())
        .collect()
}

fn normalize_messages(messages: Vec<Message>, max_lines: usize, max_bytes: usize) -> Vec<Message> {
    messages
        .into_iter()
        .map(|m| model_message(m, max_lines, max_bytes))
        .collect()
}

/// Apply the same model-facing limits and authorship at admission and between tool calls.
pub fn model_message(mut message: Message, max_lines: usize, max_bytes: usize) -> Message {
    if message.role == Role::User
        && let Some(participant) = &message.participant
    {
        message.parts.insert(
            0,
            MessagePart::Text {
                text: format!("[{participant}] "),
            },
        );
    }
    for part in &mut message.parts {
        if let MessagePart::ToolResult { result } = part {
            result.output = truncate_tool_output(&result.output, max_lines, max_bytes);
        }
    }
    message
}

fn truncate_tool_output(output: &Value, max_lines: usize, max_bytes: usize) -> Value {
    match output {
        Value::Object(map) => {
            let mut truncated = Map::new();
            for (key, value) in map {
                let next = if matches!(key.as_str(), "content" | "stdout" | "stderr" | "body") {
                    match value {
                        Value::String(text) => {
                            Value::String(truncate_text(text, max_lines, max_bytes))
                        }
                        other => other.clone(),
                    }
                } else {
                    value.clone()
                };
                truncated.insert(key.clone(), next);
            }
            Value::Object(truncated)
        }
        Value::String(text) => Value::String(truncate_text(text, max_lines, max_bytes)),
        other => other.clone(),
    }
}

fn truncate_text(text: &str, max_lines: usize, max_bytes: usize) -> String {
    let byte_end = text.floor_char_boundary(max_bytes.min(text.len()));
    let end: usize = text[..byte_end]
        .split_inclusive('\n')
        .take(max_lines)
        .map(str::len)
        .sum();
    let mut output = text[..end].to_owned();
    if end < text.len() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("...[truncated]");
    }
    output
}

fn collect_file_activity(messages: &[Message]) -> FileActivity {
    let mut activity = FileActivity::default();
    for message in messages {
        let Some(result) = message.tool_result() else {
            continue;
        };
        match result.tool_name.as_str() {
            "read" => {
                if let Some(path) = result.output.get("path").and_then(Value::as_str) {
                    activity.files_read.insert(path.to_owned());
                }
            }
            "write" | "edit" => {
                if let Some(path) = result.output.get("path").and_then(Value::as_str) {
                    activity.files_modified.insert(path.to_owned());
                }
            }
            "search" => {
                if let Some(matches) = result.output.get("matches").and_then(Value::as_array) {
                    for path in matches
                        .iter()
                        .filter_map(|entry| entry.get("path").and_then(Value::as_str))
                    {
                        activity.files_read.insert(path.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    activity
}

fn build_summary(
    inputs: &ContextInputs,
    dropped_messages: &[Message],
    file_activity: &FileActivity,
    max_tokens: u64,
) -> Option<String> {
    if dropped_messages.is_empty() || max_tokens == 0 {
        return None;
    }

    let mut lines =
        vec!["Earlier conversation compacted to fit the model context window.".to_owned()];
    if !file_activity.files_read.is_empty() {
        lines.push(format!(
            "Files read: {}",
            file_activity
                .files_read
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !file_activity.files_modified.is_empty() {
        lines.push(format!(
            "Files modified: {}",
            file_activity
                .files_modified
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    let mut message_lines = dropped_messages
        .iter()
        .rev()
        .take(8)
        .map(|m| summary_line(inputs, m))
        .collect::<Vec<_>>();
    message_lines.reverse();
    lines.extend(message_lines);
    let protected_line_count = lines.len().min(
        1 + usize::from(!file_activity.files_read.is_empty())
            + usize::from(!file_activity.files_modified.is_empty()),
    );

    while !lines.is_empty() {
        let candidate = lines.join("\n");
        if estimate_text_tokens(&candidate) <= max_tokens {
            return Some(candidate);
        }
        if lines.len() > protected_line_count {
            lines.pop();
            continue;
        }
        let approx_bytes = (max_tokens.saturating_mul(4)) as usize;
        let mut truncated = candidate.chars().take(approx_bytes).collect::<String>();
        if truncated.len() < candidate.len() {
            truncated.push_str("...");
        }
        return Some(truncated);
    }

    None
}

fn summary_line(inputs: &ContextInputs, message: &Message) -> String {
    if let Some(call) = message.tool_call() {
        return format!(
            "- Assistant requested tool {} with {}",
            call.tool_name,
            truncate_text(&call.arguments.to_string(), 4, 160).replace('\n', " ")
        );
    }
    if let Some(result) = message.tool_result() {
        return format!(
            "- Tool {} returned {}",
            result.tool_name,
            truncate_text(&result.output.to_string(), 4, 200).replace('\n', " ")
        );
    }

    let rendered = render_message_parts_for_summary(&message.parts);
    format!(
        "- {}: {}",
        inputs
            .agent_label(message)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{:?}", message.role)),
        truncate_text(&rendered, 4, 240).replace('\n', " ")
    )
}

/// The model receives names, descriptions and JSON schemas. Runtime policy
/// metadata belongs to Belltower and contributes no provider input.
#[must_use]
pub fn estimate_tool_tokens(tools: &[ToolSpec]) -> u64 {
    tools
        .iter()
        .map(|tool| {
            let definition = serde_json::json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters_schema
                }
            });
            estimate_text_tokens(&definition.to_string())
        })
        .sum()
}

fn estimate_fixed_input(system_prompt: Option<&str>, tools: &[ToolSpec]) -> u64 {
    system_prompt
        .map_or(0, estimate_text_tokens)
        .saturating_add(estimate_tool_tokens(tools))
}

#[derive(Default)]
struct ReplayCosts {
    reasoning: BTreeMap<MessageId, u64>,
    inputs: ContextInputs,
}

impl ReplayCosts {
    fn message(&self, message: &Message) -> u64 {
        estimate_message_tokens(message).saturating_add(
            self.reasoning
                .get(&message.message_id)
                .copied()
                .unwrap_or_default(),
        )
    }

    fn messages(&self, messages: &[Message]) -> u64 {
        messages.iter().map(|m| self.message(m)).sum()
    }
}

fn estimate_request_input(request: &CompletionRequest, costs: &ReplayCosts) -> u64 {
    costs
        .messages(&request.messages)
        .saturating_add(estimate_fixed_input(
            request.system_prompt.as_deref(),
            &request.tools,
        ))
}

#[must_use]
pub fn estimate_messages_tokens(messages: &[Message]) -> u64 {
    messages.iter().map(estimate_message_tokens).sum()
}

fn estimate_message_tokens(message: &Message) -> u64 {
    message.parts.iter().map(estimate_message_part_tokens).sum()
}

const IMAGE_TOKEN_ESTIMATE: u64 = 1024;

fn estimate_message_part_tokens(part: &MessagePart) -> u64 {
    match part {
        // Images have a provider-specific token cost. Reserve an estimate per
        // image; observed usage corrects it on the following call.
        MessagePart::Image { .. } => IMAGE_TOKEN_ESTIMATE,
        MessagePart::Text { text } => estimate_text_tokens(text),
        MessagePart::ToolCall { call } => {
            estimate_text_tokens(&call.tool_name)
                + estimate_text_tokens(&call.arguments.to_string())
        }
        MessagePart::ToolResult { result } => {
            estimate_text_tokens(&result.tool_name)
                + estimate_text_tokens(&result.output.to_string())
                + IMAGE_TOKEN_ESTIMATE * result.images.len() as u64
        }
        MessagePart::Refusal {
            text: Some(text), ..
        } => estimate_text_tokens(text),
        MessagePart::Structured { value, .. } => estimate_text_tokens(&value.to_string()),
        MessagePart::Reasoning { .. } | MessagePart::Refusal { text: None, .. } => 0,
    }
}

fn render_message_parts_for_summary(parts: &[MessagePart]) -> String {
    let rendered = parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Image { image } => Some(image.label()),
            MessagePart::Text { text } => Some(text.clone()),
            MessagePart::Refusal {
                text: Some(text), ..
            } => Some(text.clone()),
            MessagePart::Structured { value, .. } => Some(value.to_string()),
            MessagePart::Reasoning { .. }
            | MessagePart::ToolCall { .. }
            | MessagePart::ToolResult { .. }
            | MessagePart::Refusal { text: None, .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    if rendered.is_empty() {
        "[non-text message]".to_owned()
    } else {
        rendered
    }
}

#[must_use]
pub fn estimate_text_tokens(text: &str) -> u64 {
    let chars = text.chars().count() as u64;
    (chars / 4).saturating_add(8)
}

#[cfg(test)]
mod tests {
    use super::{
        ContextAssembler, SystemPromptBuilder, SystemPromptInput, estimate_messages_tokens,
    };
    use bt_core::{
        BranchId, ConnectionId, InstructionDocument, Message, MessagePart, PlanInspection,
        PlanItem, PlanStatus, Role, SessionRecord, SessionStatus, SessionToolMode, ThinkingConfig,
        ThinkingEffort, ToolCall, ToolDisplayGroup, ToolExecutionMode, ToolInterruptBehavior,
        ToolMetadata, ToolResultEnvelope, ToolRiskClass, ToolSpec, default_settings_revision_id,
    };
    use camino::Utf8PathBuf;
    use serde_json::json;

    #[test]
    fn tool_output_marks_truncation_only_when_bytes_are_omitted() {
        for text in [
            "sample,value\nA,17\nB,28\n",
            "a\r\nb\r\n",
            "\n\n",
            "last line",
            "",
        ] {
            let raw = json!({"content": text});
            assert_eq!(
                super::truncate_tool_output(&raw, text.lines().count(), text.len()),
                raw
            );
        }
        assert_eq!(super::truncate_text("a\nb\n", 1, 32), "a\n...[truncated]");
        assert_eq!(super::truncate_text("xβz", 2, 2), "x\n...[truncated]");
    }

    fn test_session() -> SessionRecord {
        SessionRecord {
            provider_endpoint: None,
            session_id: bt_core::SessionId::new(),
            project_root: Utf8PathBuf::from("/tmp/workspace"),
            connection_id: ConnectionId::new("local"),
            model_id: Some("qwen3:latest".to_owned()),
            tool_mode: SessionToolMode::Extended,
            settings_revision_id: default_settings_revision_id(),
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            status: SessionStatus::Active,
            display_name: None,
            objective: Some("Summarize the current workspace honestly.".to_owned()),
            parent_session_id: None,
            parent_branch_id: None,
            parent_turn_id: None,
        }
    }

    fn test_tool(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_owned(),
            description: format!("{name} description"),
            parameters_schema: json!({"type": "object"}),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::Safe,
                is_read_only: true,
                is_concurrency_safe: true,
                interrupt_behavior: ToolInterruptBehavior::WaitForCompletion,
                execution_mode: ToolExecutionMode::Immediate,
                should_defer: name == "external_lookup",
                catalogue_tags: Vec::new(),
                display_group: ToolDisplayGroup::Codebase,
            },
        }
    }

    #[test]
    fn estimate_is_non_zero_for_simple_message() {
        let messages = vec![bt_core::Message::text(bt_core::Role::User, "hello world")];
        assert!(estimate_messages_tokens(&messages) > 0);
    }

    #[test]
    fn assembler_defaults_chatgpt_reasoning_models_to_high_effort() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("chatgpt"),
            "openai-chatgpt",
            "gpt-5.4-mini",
            None,
            vec![Message::text(Role::User, "hello")],
            Vec::new(),
            None,
        );

        assert_eq!(
            output.request.thinking,
            Some(ThinkingConfig {
                enabled: true,
                effort: Some(ThinkingEffort::High),
                budget_tokens: None,
                include_summaries: true,
            })
        );
    }

    #[test]
    fn assembler_defaults_codex_max_to_xhigh_effort() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("chatgpt"),
            "openai-chatgpt",
            "gpt-5.1-codex-max",
            None,
            vec![Message::text(Role::User, "hello")],
            Vec::new(),
            None,
        );

        assert_eq!(
            output.request.thinking.and_then(|t| t.effort),
            Some(ThinkingEffort::XHigh)
        );
    }

    #[test]
    fn assembler_does_not_default_local_openai_compatible_thinking() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("local"),
            "openai-compatible",
            "gpt-5.4-mini",
            None,
            vec![Message::text(Role::User, "hello")],
            Vec::new(),
            None,
        );

        assert_eq!(output.request.thinking, None);
    }

    #[test]
    fn assembler_preserves_explicit_thinking_config() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let explicit = ThinkingConfig {
            enabled: true,
            effort: Some(ThinkingEffort::Low),
            budget_tokens: Some(512),
            include_summaries: false,
        };

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("chatgpt"),
            "openai-chatgpt",
            "gpt-5.4-mini",
            None,
            vec![Message::text(Role::User, "hello")],
            Vec::new(),
            Some(explicit.clone()),
        );

        assert_eq!(output.request.thinking, Some(explicit));
    }

    #[test]
    fn assembler_defaults_anthropic_thinking_budget_below_output_reserve() {
        let mut config = bt_core::BelltowerConfig::from_embedded().expect("config");
        config.context.reserve_tokens = 4_096;
        let assembler = ContextAssembler::new(config).expect("assembler");

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("anthropic"),
            "anthropic",
            "claude-sonnet-4-6",
            None,
            vec![Message::text(Role::User, "hello")],
            Vec::new(),
            None,
        );

        assert_eq!(
            output.request.thinking,
            Some(ThinkingConfig {
                enabled: true,
                effort: Some(ThinkingEffort::High),
                budget_tokens: Some(3_072),
                include_summaries: true,
            })
        );
    }

    #[test]
    fn system_prompt_builder_emits_sections_in_expected_order() {
        let session = test_session();
        let plan = PlanInspection {
            session_id: session.session_id,
            branch_id: BranchId::new(),
            items: vec![PlanItem {
                id: "p1".to_owned(),
                content: "Inspect Cargo.toml".to_owned(),
                status: PlanStatus::InProgress,
            }],
            updated_at: time::OffsetDateTime::now_utc(),
        };
        let core = InstructionDocument {
            source: "builtin:core".to_owned(),
            title: "core".to_owned(),
            body: "Core harness rules.".to_owned(),
        };
        let overlay = InstructionDocument {
            source: "builtin:provider".to_owned(),
            title: "provider".to_owned(),
            body: "Use tool calls deliberately.".to_owned(),
        };
        let instruction = InstructionDocument {
            source: "/tmp/project.md".to_owned(),
            title: "Project Rules".to_owned(),
            body: "Prefer Rust idioms.".to_owned(),
        };
        let tools = vec![
            test_tool("search"),
            test_tool("read"),
            test_tool("write"),
            test_tool("web_search"),
            test_tool("web_fetch"),
            test_tool("plan"),
            test_tool("ask"),
            test_tool("inspect"),
        ];

        let prompt = SystemPromptBuilder::build(SystemPromptInput {
            session: &session,
            provider_family: "openai-compatible",
            core_prompt: &core,
            provider_overlay: Some(&overlay),
            instructions: &[instruction],
            plan: Some(&plan),
            tools: &tools,
        });

        let core_index = prompt.find("Core harness rules.").expect("core");
        let objective_index = prompt
            .find("Objective:\nSummarize the current workspace honestly.")
            .expect("objective");
        let context_index = prompt.find("Runtime context:").expect("context");
        let tool_index = prompt.find("Tool guidance:").expect("tools");
        let provider_index = prompt
            .find("Provider notes (openai-compatible):")
            .expect("provider");
        let instructions_index = prompt.find("## Project Rules").expect("instructions");
        let plan_index = prompt.find("Active plan:").expect("plan");

        assert!(core_index < objective_index);
        assert!(objective_index < context_index);
        assert!(context_index < tool_index);
        assert!(tool_index < provider_index);
        assert!(provider_index < instructions_index);
        assert!(instructions_index < plan_index);
    }

    #[test]
    fn system_prompt_builder_renders_runtime_context_and_tool_guidance() {
        let mut session = test_session();
        session.tool_mode = SessionToolMode::Standard;
        session.model_id = None;
        let core = InstructionDocument {
            source: "builtin:core".to_owned(),
            title: "core".to_owned(),
            body: "Core harness rules.".to_owned(),
        };
        let prompt = SystemPromptBuilder::build(SystemPromptInput {
            session: &session,
            provider_family: "openai-compatible",
            core_prompt: &core,
            provider_overlay: None,
            instructions: &[],
            plan: None,
            tools: &[
                test_tool("search"),
                test_tool("read"),
                test_tool("write"),
                test_tool("catalogue"),
            ],
        });

        assert!(prompt.contains("- cwd: /tmp/workspace"));
        assert!(prompt.contains("- connection: local"));
        assert!(prompt.contains("- tool mode: standard"));
        assert!(!prompt.contains("- model:"));
        assert!(prompt.contains("- `search`: discover files or matching content"));
        assert!(prompt.contains("- `read`: inspect a known file"));
        assert!(prompt.contains("- `write`: create or replace a file intentionally"));
        assert!(prompt.contains("- `catalogue`: discover additional external tools"));
        assert!(!prompt.contains("- `web_search`:"));
        assert!(!prompt.contains("- `web_fetch`:"));
    }

    #[test]
    fn system_prompt_builder_renders_detected_validation_surfaces() {
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let project_root =
            Utf8PathBuf::from_path_buf(temp_dir.path().to_path_buf()).expect("utf8 path");
        std::fs::write(project_root.join("README.md").as_std_path(), "instructions")
            .expect("write readme");
        std::fs::create_dir_all(project_root.join("tests").as_std_path()).expect("mkdir tests");
        std::fs::write(
            project_root.join("tests/test_outputs.py").as_std_path(),
            "do not copy this test body into the prompt",
        )
        .expect("write test");
        std::fs::create_dir_all(project_root.join("schemas").as_std_path()).expect("mkdir schemas");
        std::fs::create_dir_all(project_root.join("target/tests").as_std_path())
            .expect("mkdir ignored target");
        std::fs::write(
            project_root.join("target/tests/test_leak.py").as_std_path(),
            "ignored generated output",
        )
        .expect("write ignored target test");

        let mut session = test_session();
        session.project_root = project_root;
        let core = InstructionDocument {
            source: "builtin:core".to_owned(),
            title: "core".to_owned(),
            body: "Core harness rules.".to_owned(),
        };

        let prompt = SystemPromptBuilder::build(SystemPromptInput {
            session: &session,
            provider_family: "openai-compatible",
            core_prompt: &core,
            provider_overlay: None,
            instructions: &[],
            plan: None,
            tools: &[test_tool("read")],
        });
        let chat = SystemPromptBuilder::build(SystemPromptInput {
            session: &session,
            provider_family: "ollama",
            core_prompt: &core,
            provider_overlay: None,
            instructions: &[],
            plan: None,
            tools: &[],
        });
        assert!(chat.contains("Tools are disabled"));
        assert!(!chat.contains("cwd:") && !chat.contains("validation surfaces"));
        assert!(!chat.contains("workspace-relative paths"));
        assert!(!prompt.contains("shell commands run"));
        assert!(prompt.contains("workspace-relative paths"));
        assert!(prompt.contains("- validation surfaces detected:"));
        assert!(prompt.contains("  - README.md"));
        assert!(prompt.contains("  - schemas/"));
        assert!(prompt.contains("  - tests/"));
        assert!(prompt.contains("  - tests/test_outputs.py"));
        assert!(!prompt.contains("do not copy this test body into the prompt"));
        assert!(!prompt.contains("target/tests/test_leak.py"));
    }

    #[test]
    fn agent_updates_do_not_displace_the_task_or_the_latest_tool_exchange() {
        let human = Message::text(
            Role::User,
            "[Agent report] is part of my actual request. ".repeat(60),
        );
        let assignment = Message::text(Role::User, "Check the lemma.");
        let steer = Message::text(Role::User, "Do not change its statement.");
        let mut inputs = super::ContextInputs::default();
        inputs
            .active
            .extend([human.message_id, assignment.message_id, steer.message_id]);
        inputs.assignments.insert(assignment.message_id);
        let call = Message::from_part(
            Role::Assistant,
            MessagePart::ToolCall {
                call: ToolCall {
                    tool_name: "read".into(),
                    call_id: "read-1".into(),
                    arguments: json!({}),
                },
            },
        );
        let result = Message::from_part(
            Role::Tool,
            MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    tool_name: "read".into(),
                    call_id: bt_core::ToolCallId::new("read-1"),
                    is_error: false,
                    images: vec![],
                    duration_ms: None,
                    output: json!("newest evidence"),
                },
            },
        );
        let mut messages = vec![
            human.clone(),
            assignment.clone(),
            steer.clone(),
            call.clone(),
            result.clone(),
        ];
        for i in 0..16 {
            let update = Message::text(Role::User, format!("update {i} {}", "study ".repeat(380)));
            inputs.evidence.insert(update.message_id);
            messages.push(update);
        }
        let newest = messages.last().unwrap().message_id;
        let mut cfg = bt_core::BelltowerConfig::from_embedded().unwrap();
        cfg.context.compaction_user_message_budget_tokens = 80;
        let ctx = ContextAssembler::new(cfg)
            .unwrap()
            .with_route_limits("local", "fixture", Some(8192), Some(1024))
            .with_inputs(inputs);
        for force in [false, true] {
            let plan = ctx
                .plan_compaction(
                    "local", "fixture", "fixture", None, &messages, force, None, None,
                )
                .unwrap();
            assert!(plan.summarization_transcript.contains("[agent update]"));
            assert!(!plan.summarization_transcript.contains("actual request"));
            let after = ctx.build_request_with_options(
                ConnectionId::new("local"),
                "local",
                "fixture",
                None,
                messages.clone(),
                vec![],
                None,
                super::ContextBuildOptions {
                    force_compaction: force,
                    ..Default::default()
                },
            );
            let kept = after.request.messages;
            assert!(estimate_messages_tokens(&kept) < 7168);
            let ids = kept.iter().map(|m| m.message_id).collect::<Vec<_>>();
            for id in [
                human.message_id,
                assignment.message_id,
                steer.message_id,
                call.message_id,
                result.message_id,
                newest,
            ] {
                assert!(ids.contains(&id));
            }
            assert_eq!(ids.last(), Some(&newest));
            assert!(after.compaction.unwrap().summary.contains("agent update"));
        }
    }

    #[test]
    fn assembler_compacts_when_over_budget() {
        let mut config = bt_core::BelltowerConfig::from_embedded().expect("config");
        config.context.reserve_tokens = 32_700;
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            bt_core::Message::text(Role::User, "first task context ".repeat(300)),
            bt_core::Message::text(Role::Assistant, "acknowledged ".repeat(200)),
            bt_core::Message::text(Role::User, "current request"),
        ];

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
        );

        let compaction = output.compaction.expect("compaction report");
        assert!(
            compaction
                .summary
                .contains("Earlier conversation compacted")
        );
        assert_eq!(
            compaction.trigger,
            bt_core::ContextCompactionTrigger::TokenBudget
        );
        let summary_message_id = compaction
            .summary_message_id
            .expect("summary message id should be recorded");
        assert!(output.request.messages.iter().any(|message| {
            message.message_id == summary_message_id
                && message.role == Role::System
                && message
                    .text_parts()
                    .any(|text| text.contains("Earlier conversation compacted"))
        }));
        assert!(compaction.first_kept_message_id.is_some());
        assert!(output.request.messages.len() <= 3);
        assert!(
            super::estimate_messages_tokens(&output.request.messages)
                <= assembler
                    .context_window_for("openai-compatible", "qwen3:latest")
                    .saturating_sub(assembler.clone().config.context.reserve_tokens)
        );
    }

    #[test]
    fn compaction_keeps_tool_call_and_result_together() {
        let mut config = bt_core::BelltowerConfig::from_embedded().expect("config");
        config.context.reserve_tokens = 32_700;
        config.context.max_tool_result_lines = 8;
        config.context.max_tool_result_bytes = 160;
        let assembler = ContextAssembler::new(config).expect("assembler");
        let tool_call = Message {
            participant: None,
            message_id: bt_core::MessageId::new(),
            role: Role::Assistant,
            parts: vec![MessagePart::ToolCall {
                call: ToolCall {
                    tool_name: "read".to_owned(),
                    call_id: "call-1".to_owned(),
                    arguments: json!({"path": "src/lib.rs"}),
                },
            }],
            created_at: time::OffsetDateTime::now_utc(),
        };
        let tool_result = Message {
            participant: None,
            message_id: bt_core::MessageId::new(),
            role: Role::Tool,
            parts: vec![MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: bt_core::ToolCallId::new("call-1"),
                    tool_name: "read".to_owned(),
                    is_error: false,
                    output: json!({"path": "src/lib.rs", "content": "fn main() {}\n".repeat(400)}),
                    duration_ms: None,
                },
            }],
            created_at: time::OffsetDateTime::now_utc(),
        };
        let messages = vec![
            Message::text(Role::User, "old context ".repeat(400)),
            tool_call.clone(),
            tool_result.clone(),
            Message::text(Role::User, "latest request"),
        ];

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
        );

        let tool_call_retained = output.request.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-1")
        });
        let tool_result_retained = output.request.messages.iter().any(|message| {
            message
                .tool_result()
                .is_some_and(|result| result.call_id.to_string() == "call-1")
        });
        assert_eq!(tool_call_retained, tool_result_retained);
    }

    #[test]
    fn compaction_tracks_files_from_dropped_messages() {
        let mut config = bt_core::BelltowerConfig::from_embedded().expect("config");
        config.context.reserve_tokens = 32_650;
        let assembler = ContextAssembler::new(config).expect("assembler");
        let dropped = vec![
            Message {
                participant: None,
                message_id: bt_core::MessageId::new(),
                role: Role::Tool,
                parts: vec![MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        images: Vec::new(),
                        call_id: bt_core::ToolCallId::new("read-1"),
                        tool_name: "read".to_owned(),
                        is_error: false,
                        output: json!({"path": "src/lib.rs", "content": "x".repeat(8000)}),
                        duration_ms: None,
                    },
                }],
                created_at: time::OffsetDateTime::now_utc(),
            },
            Message {
                participant: None,
                message_id: bt_core::MessageId::new(),
                role: Role::Tool,
                parts: vec![MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        images: Vec::new(),
                        call_id: bt_core::ToolCallId::new("edit-1"),
                        tool_name: "edit".to_owned(),
                        is_error: false,
                        output: json!({"path": "src/main.rs", "edited": true, "diff": "y".repeat(4000)}),
                        duration_ms: None,
                    },
                }],
                created_at: time::OffsetDateTime::now_utc(),
            },
            Message::text(Role::User, "latest request"),
        ];

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            dropped,
            Vec::new(),
            None,
        );

        let compaction = output.compaction.expect("compaction report");
        assert!(compaction.files_read.contains(&"src/lib.rs".to_owned()));
        assert!(
            compaction
                .files_modified
                .contains(&"src/main.rs".to_owned())
        );
        assert!(compaction.summary.contains("src/lib.rs"));
        assert!(compaction.summary.contains("src/main.rs"));
    }

    #[test]
    fn forced_compaction_summarizes_when_it_reduces_context() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            Message::text(Role::User, "first task context ".repeat(1_000)),
            Message::text(Role::Assistant, "acknowledged"),
            Message::text(Role::User, "latest request"),
        ];

        let output = assembler.build_request_with_options(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
            super::ContextBuildOptions {
                force_compaction: true,
                ..Default::default()
            },
        );

        let compaction = output.compaction.expect("forced compaction report");
        assert!(
            compaction
                .summary
                .contains("Earlier conversation compacted")
        );
        assert!(output.request.messages.len() <= 3);
    }

    #[test]
    fn compaction_is_a_noop_when_summary_would_grow_context() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            Message::text(Role::User, "Hi"),
            Message::text(Role::Assistant, "Hi"),
            Message::text(Role::User, "Next?"),
        ];

        for options in [
            super::ContextBuildOptions {
                force_compaction: true,
                ..Default::default()
            },
            compaction_options(Some(31_000), None),
        ] {
            let output = assembler.build_request_with_options(
                ConnectionId::new("local"),
                "openai-compatible",
                "qwen3:latest",
                None,
                messages.clone(),
                Vec::new(),
                None,
                options,
            );

            assert!(output.compaction.is_none());
            assert_eq!(output.request.messages, messages);
        }
    }

    fn compaction_options(
        observed_context_tokens: Option<u64>,
        previous_summary: Option<&str>,
    ) -> super::ContextBuildOptions {
        super::ContextBuildOptions {
            force_compaction: false,
            observed_context_tokens,
            previous_summary: previous_summary.map(ToOwned::to_owned),
            summary_override: None,
        }
    }

    fn message_text(message: &Message) -> String {
        message.text_parts().collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn compaction_orders_prefix_users_summary_tail_with_verbatim_users() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            Message::text(Role::System, "pinned system preamble"),
            Message::text(Role::User, "old user question alpha"),
            Message::text(Role::Assistant, "assistant chatter ".repeat(4_000)),
            Message::text(Role::User, "old user question beta"),
            Message::text(Role::Assistant, "more assistant chatter ".repeat(4_000)),
            Message::text(Role::User, "latest request"),
        ];
        let latest_id = messages.last().expect("latest").message_id;

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
        );

        let compaction = output.compaction.expect("compaction fires over budget");
        let rendered: Vec<(Role, String)> = output
            .request
            .messages
            .iter()
            .map(|message| (message.role.clone(), message_text(message)))
            .collect();
        assert_eq!(rendered[0].0, Role::System);
        assert_eq!(rendered[0].1, "pinned system preamble");
        assert_eq!(
            rendered[1],
            (Role::User, "old user question alpha".to_owned())
        );
        assert_eq!(
            rendered[2],
            (Role::User, "old user question beta".to_owned())
        );
        assert_eq!(rendered[3].0, Role::System);
        assert!(rendered[3].1.starts_with(super::COMPACTION_SUMMARY_MARKER));
        assert_eq!(rendered[4], (Role::User, "latest request".to_owned()));
        assert_eq!(
            rendered.len(),
            5,
            "assistant chatter must be summarized away"
        );
        assert_eq!(compaction.first_kept_message_id, Some(latest_id));
        assert_eq!(
            compaction.summary_message_id,
            Some(output.request.messages[3].message_id)
        );
    }

    #[test]
    fn compaction_never_splits_tool_call_from_delayed_result() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let call_message = Message::from_part(
            Role::Assistant,
            MessagePart::ToolCall {
                call: ToolCall {
                    tool_name: "shell".to_owned(),
                    call_id: "call-delayed".to_owned(),
                    arguments: json!({"command": "cargo test"}),
                },
            },
        );
        // The approval pause interposes a message between the call and its
        // result: the unit must absorb it so the pair is never split.
        let interposed = Message::text(Role::User, "steer note during approval");
        let result_message = Message::from_part(
            Role::Tool,
            MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: bt_core::ToolCallId::new("call-delayed"),
                    tool_name: "shell".to_owned(),
                    is_error: false,
                    output: json!({"stdout": "x".repeat(200_000)}),
                    duration_ms: None,
                },
            },
        );
        let messages = vec![
            Message::text(Role::User, "old context ".repeat(4_000)),
            call_message,
            interposed,
            result_message,
            Message::text(Role::User, "latest request"),
        ];

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
        );

        assert!(output.compaction.is_some());
        let call_retained = output.request.messages.iter().any(|message| {
            message
                .tool_call()
                .is_some_and(|call| call.call_id == "call-delayed")
        });
        let result_retained = output.request.messages.iter().any(|message| {
            message
                .tool_result()
                .is_some_and(|result| result.call_id.to_string() == "call-delayed")
        });
        assert_eq!(
            call_retained, result_retained,
            "tool_use and its delayed tool_result must be kept or dropped together"
        );
        for message in &output.request.messages {
            assert!(
                message.tool_result().is_none()
                    || output.request.messages.iter().any(|candidate| {
                        candidate.tool_call().is_some_and(|call| {
                            Some(call.call_id.clone())
                                == message
                                    .tool_result()
                                    .map(|result| result.call_id.to_string())
                        })
                    }),
                "the retained tail must never open on an orphan tool result"
            );
        }
    }

    #[test]
    fn compaction_user_budget_keeps_newest_users_within_budget() {
        let mut config = bt_core::BelltowerConfig::from_embedded().expect("config");
        config.context.compaction_user_message_budget_tokens = 30;
        let assembler = ContextAssembler::new(config).expect("assembler");
        let old_long_user = "much older long user question ".repeat(20);
        let messages = vec![
            Message::text(Role::User, old_long_user.clone()),
            Message::text(Role::Assistant, "assistant chatter ".repeat(4_000)),
            Message::text(Role::User, "newer short ask"),
            Message::text(Role::Assistant, "more chatter ".repeat(4_000)),
            Message::text(Role::User, "latest request"),
        ];

        let output = assembler.build_request_with_metadata(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
        );

        assert!(output.compaction.is_some());
        let texts: Vec<String> = output.request.messages.iter().map(message_text).collect();
        assert!(
            texts.iter().any(|text| text == "newer short ask"),
            "the newest user message within budget is retained verbatim"
        );
        assert!(
            !texts.contains(&old_long_user),
            "the older user message over budget is summarized, not retained"
        );
    }

    #[test]
    fn compaction_folds_previous_summary_and_never_retains_it() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let previous_summary_message = Message::text(
            Role::System,
            format!(
                "{}\nkey earlier facts: path /tmp/alpha.rs decided",
                super::COMPACTION_SUMMARY_MARKER
            ),
        );
        let previous_summary_id = previous_summary_message.message_id;
        let messages = vec![
            previous_summary_message,
            Message::text(Role::User, "old question ".repeat(4_000)),
            Message::text(Role::Assistant, "old answer ".repeat(4_000)),
            Message::text(Role::User, "latest request"),
        ];

        let output = assembler.build_request_with_options(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages.clone(),
            Vec::new(),
            None,
            compaction_options(None, Some("event-recorded earlier summary body")),
        );

        let compaction = output.compaction.expect("compaction fires");
        let summary_messages: Vec<&Message> = output
            .request
            .messages
            .iter()
            .filter(|message| {
                message.role == Role::System
                    && message_text(message).starts_with(super::COMPACTION_SUMMARY_MARKER)
            })
            .collect();
        assert_eq!(
            summary_messages.len(),
            1,
            "chain-not-stack: exactly one summary message after compaction"
        );
        assert_ne!(
            summary_messages[0].message_id, previous_summary_id,
            "the previous summary message is never retained"
        );
        assert!(
            compaction.summary.contains("key earlier facts"),
            "previous in-history summary folds into the new summary"
        );
        assert!(
            compaction
                .summary
                .contains("event-recorded earlier summary body"),
            "previous event summary folds into the new summary"
        );

        let plan = assembler
            .plan_compaction(
                "openai-compatible",
                "qwen3:latest",
                "qwen3:latest",
                None,
                &messages,
                false,
                None,
                Some("event-recorded earlier summary body"),
            )
            .expect("plan for over-budget history");
        assert!(
            plan.summarization_transcript.contains("key earlier facts"),
            "summarizer input includes previous in-history summary"
        );
        assert!(
            plan.summarization_transcript
                .contains("event-recorded earlier summary body"),
            "summarizer input includes previous event summary"
        );
    }

    #[test]
    fn observed_tokens_trigger_compaction_when_estimate_fits() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            Message::text(Role::User, "first task context ".repeat(1_000)),
            Message::text(Role::Assistant, "acknowledged"),
            Message::text(Role::User, "latest request"),
        ];

        // qwen3 window 32768; default fraction 0.9 -> threshold 29491.
        let over = assembler.build_request_with_options(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages.clone(),
            Vec::new(),
            None,
            compaction_options(Some(30_000), None),
        );
        assert!(
            over.compaction.is_some(),
            "provider-observed usage beats the local estimate"
        );
        assert_eq!(
            over.compaction.expect("compaction").trigger,
            bt_core::ContextCompactionTrigger::TokenBudget
        );

        let under = assembler.build_request_with_options(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages.clone(),
            Vec::new(),
            None,
            compaction_options(Some(20_000), None),
        );
        assert!(under.compaction.is_none());
    }

    #[test]
    fn long_tool_turn_reclaims_room_below_the_observed_trigger() {
        let config = bt_core::BelltowerConfig::from_embedded().unwrap();
        let window = 1_048_576;
        let assembler = ContextAssembler::new(config).unwrap().with_route_limits(
            "gateway",
            "large",
            Some(window),
            None,
        );
        // Measured prompt is larger than our estimate but still fits the hard
        // window. Previously we would keep everything or remove just one unit.
        let mut messages: Vec<_> = (0..700)
            .map(|_| Message::text(Role::Assistant, "abcd".repeat(1000)))
            .collect();
        let latest = Message::text(Role::User, "Check the next lemma.");
        messages.push(latest.clone());
        let estimate = estimate_messages_tokens(&messages);
        let observed = 995_000;
        let plan = assembler.plan_compaction(
            "gateway",
            "large",
            "large",
            None,
            &messages,
            false,
            Some(observed),
            None,
        );
        assert!(plan.is_some());
        let output = assembler.build_request_with_options(
            ConnectionId::new("test"),
            "gateway",
            "large",
            None,
            messages,
            vec![],
            None,
            compaction_options(Some(observed), None),
        );
        let stats = output.compaction.unwrap();
        let projected = stats.tokens_after * observed / estimate;
        assert!(
            projected < window * 85 / 100,
            "still near the limit: {projected}"
        );
        assert_eq!(output.request.messages.last(), Some(&latest));
        assert!(!assembler.needs_compaction("gateway", &output.request, Some(projected + 20_000)));
    }

    #[test]
    fn compaction_trigger_fraction_config_is_respected() {
        let mut config = bt_core::BelltowerConfig::from_embedded().expect("config");
        config.context.compaction_trigger_fraction = 0.95;
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            Message::text(Role::User, "first task context ".repeat(1_000)),
            Message::text(Role::Assistant, "acknowledged"),
            Message::text(Role::User, "latest request"),
        ];

        // threshold at 0.95 * 32768 = 31129; 30_000 stays under it.
        let output = assembler.build_request_with_options(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages.clone(),
            Vec::new(),
            None,
            compaction_options(Some(30_000), None),
        );
        assert!(output.compaction.is_none());

        let output = assembler.build_request_with_options(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
            compaction_options(Some(31_500), None),
        );
        assert!(output.compaction.is_some());
    }

    #[test]
    fn summary_override_is_used_verbatim_with_marker() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            Message::text(Role::User, "old question ".repeat(4_000)),
            Message::text(Role::Assistant, "old answer ".repeat(4_000)),
            Message::text(Role::User, "latest request"),
        ];

        let output = assembler.build_request_with_options(
            ConnectionId::new("local"),
            "openai-compatible",
            "qwen3:latest",
            None,
            messages,
            Vec::new(),
            None,
            super::ContextBuildOptions {
                force_compaction: false,
                observed_context_tokens: None,
                previous_summary: None,
                summary_override: Some("model-written checkpoint body".to_owned()),
            },
        );

        let compaction = output.compaction.expect("compaction fires");
        assert!(
            compaction
                .summary
                .starts_with(super::COMPACTION_SUMMARY_MARKER)
        );
        assert!(compaction.summary.contains("model-written checkpoint body"));
        assert!(
            !compaction
                .summary
                .contains("Earlier conversation compacted"),
            "the model summary replaces the deterministic digest"
        );
    }

    #[test]
    fn route_budget_reserves_the_current_tools_in_planning_build_and_admission() {
        let mut config = bt_core::BelltowerConfig::from_embedded().unwrap();
        config.context.reserve_tokens = 256;
        let default = ContextAssembler::new(config).unwrap();
        let context = default
            .clone()
            .with_route_limits("gateway", "model", Some(2048), None);
        let mut tool = test_tool("promoted");
        tool.parameters_schema = json!({"type":"object","description":"x".repeat(3600)});
        let messages = vec![
            Message::text(Role::User, "old question"),
            Message::text(Role::Assistant, "old answer ".repeat(400)),
            Message::text(Role::User, "new question"),
        ];
        let build = |context: &ContextAssembler, tools| {
            context.build_request_with_metadata(
                ConnectionId::new("test"),
                "gateway",
                "model",
                Some("instructions".into()),
                messages.clone(),
                tools,
                None,
            )
        };
        let mut uncompressed = build(&default, vec![tool.clone()]).request;
        assert!(context.needs_compaction("gateway", &uncompressed, None));
        assert!(context.check_request_fit("gateway", &uncompressed).is_err());
        assert!(default.check_request_fit("gateway", &uncompressed).is_ok());
        assert_eq!(context.context_window_for("gateway", "other"), 32_768);
        assert_eq!(context.context_window_for("other", "model"), 32_768);
        assert!(build(&context, vec![]).compaction.is_none());
        let plan = context
            .plan_compaction_with_tools(
                "gateway",
                "model",
                "model",
                Some("instructions"),
                &messages,
                &uncompressed.tools,
                false,
                None,
                None,
            )
            .expect("plan before admission");
        assert!(plan.summarization_transcript.contains("old answer"));
        let built = build(&context, vec![tool]);
        let stats = built.compaction.expect("compacted");
        assert_eq!(
            stats.tokens_before,
            super::estimate_request_input(&uncompressed, &Default::default())
        );
        assert_eq!(
            stats.tokens_after,
            super::estimate_request_input(&built.request, &Default::default())
        );
        context
            .check_request_fit("gateway", &built.request)
            .unwrap();
        uncompressed.messages.clear();
        uncompressed.tools[0].description = "x".repeat(9000);
        assert!(context.check_request_fit("gateway", &uncompressed).is_err());
        assert!(
            context
                .plan_compaction_with_tools(
                    "gateway",
                    "model",
                    "model",
                    Some("instructions"),
                    &messages,
                    &uncompressed.tools,
                    false,
                    None,
                    None
                )
                .is_none()
        );
    }

    #[test]
    fn preview_budget_includes_earlier_parallel_arguments_and_replayed_reasoning() {
        let mut config = bt_core::BelltowerConfig::from_embedded().unwrap();
        config.context.reserve_tokens = 800;
        let connection = config.connections[0].clone();
        let route = ContextAssembler::new(config).unwrap().with_route_limits(
            &connection.provider,
            "m",
            Some(2400),
            None,
        );
        let sizing = |_: &bt_core::ReplayTarget, m: &Message| {
            m.parts
                .iter()
                .find_map(|p| match p {
                    MessagePart::Reasoning { text: Some(s), .. } => Some(s.chars().count()),
                    _ => None,
                })
                .unwrap_or(0)
        };
        let route = route.with_replay_sizing(Some(sizing), &connection, "m", None, None);
        let question = Message::text(Role::User, "Read both files");
        let thought = Message::from_part(
            Role::Assistant,
            MessagePart::Reasoning {
                text: Some("working ".repeat(100)),
                redacted: false,
                summary: false,
                opaque_replay: None,
            },
        );
        let call = |id: &str, n| {
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: ToolCall {
                        tool_name: "read".into(),
                        call_id: id.into(),
                        arguments: json!({"path": "a".repeat(n)}),
                    },
                },
            )
        };
        let result = |id: &str, n| {
            Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        call_id: bt_core::ToolCallId::new(id),
                        tool_name: "read".into(),
                        output: json!("x".repeat(n)),
                        is_error: false,
                        duration_ms: None,
                        images: vec![],
                    },
                },
            )
        };
        let history = vec![
            question,
            thought.clone(),
            call("a", 2000),
            call("b", 4),
            result("a", 2500),
            result("b", 2200),
        ];
        let built = route.build_request_with_metadata(
            connection.id.clone(),
            &connection.provider,
            "m",
            None,
            history.clone(),
            vec![],
            None,
        );
        assert!(!built.tool_previews.is_empty());
        assert!(
            built
                .request
                .messages
                .iter()
                .any(|m| m.message_id == thought.message_id)
        );
        route
            .check_request_fit(&connection.provider, &built.request)
            .unwrap();

        let mut no_room = built.request;
        no_room.messages = history;
        assert!(route.needs_compaction(&connection.provider, &no_room, None));
        assert!(
            route
                .check_request_fit(&connection.provider, &no_room)
                .is_err()
        );
    }

    #[test]
    fn route_output_maximum_applies_only_to_calls_on_the_selected_model() {
        let config = bt_core::BelltowerConfig::from_embedded().unwrap();
        let reserve = config.context.reserve_tokens;
        let fallback = ContextAssembler::new(config).unwrap();
        let context =
            fallback
                .clone()
                .with_route_limits("gateway", "pinned", Some(4096), Some(128));
        let messages = vec![
            Message::text(Role::Assistant, "old answer ".repeat(2000)),
            Message::text(Role::User, "continue"),
        ];
        let build = |context: &ContextAssembler, messages| {
            context.build_request_with_metadata(
                ConnectionId::new("test"),
                "gateway",
                "pinned",
                None,
                messages,
                vec![],
                None,
            )
        };
        let built = build(&context, messages.clone());
        assert!(built.compaction.is_some());
        assert_eq!(built.request.max_tokens, Some(128));
        context
            .check_request_fit("gateway", &built.request)
            .unwrap();
        assert!(!context.needs_compaction("gateway", &built.request, None));
        let plan = |summary_model| {
            context
                .plan_compaction(
                    "gateway",
                    "pinned",
                    summary_model,
                    None,
                    &messages,
                    false,
                    None,
                    None,
                )
                .unwrap()
        };
        assert_eq!(plan("pinned").summary_budget_tokens, 128);
        assert!(plan("other-model").summary_budget_tokens > 128);
        let mut invalid = built.request;
        invalid.max_tokens = Some(129);
        assert!(
            context
                .check_request_fit("gateway", &invalid)
                .unwrap_err()
                .to_string()
                .contains("maximum of 128")
        );
        let unknown_output = fallback.with_route_limits("gateway", "pinned", Some(4096), Some(0));
        let request = build(&unknown_output, vec![Message::text(Role::User, "go")]).request;
        assert_eq!(request.max_tokens, Some(reserve));
        let error = unknown_output
            .check_request_fit("gateway", &request)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&format!("{reserve}-token output allowance")));
        assert!(error.contains("4096-token context window"));
    }

    #[test]
    fn plan_compaction_is_none_when_context_fits() {
        let config = bt_core::BelltowerConfig::from_embedded().expect("config");
        let assembler = ContextAssembler::new(config).expect("assembler");
        let messages = vec![
            Message::text(Role::User, "small question"),
            Message::text(Role::Assistant, "small answer"),
        ];
        assert!(
            assembler
                .plan_compaction(
                    "openai-compatible",
                    "qwen3:latest",
                    "qwen3:latest",
                    None,
                    &messages,
                    false,
                    None,
                    None,
                )
                .is_none()
        );
    }
}
