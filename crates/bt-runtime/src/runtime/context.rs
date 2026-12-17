// context.rs keeps one bounded runtime concern out of `runtime.rs`; cross-crate ownership remains unchanged.
use super::report_context::FinalReportProjection;
use super::support::*;
use super::*;
use bt_context::{SystemPromptBuilder, SystemPromptInput};
use bt_core::{BelltowerError, InstructionDocument};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct SessionPrompt {
    pub prompt: String,
    pub core_prompt: InstructionDocument,
    pub provider_overlay: Option<InstructionDocument>,
}

pub(super) fn related_context_message(message: &RelatedSessionMessage) -> Message {
    let text = if message.requests_reply() {
        format!(
            "[Assignment {} from session {}, branch {}. Your final answer is delivered automatically. Use progress only for a new interim update.]\n{}",
            message.message_id, message.source_session_id, message.source_branch_id, message.text
        )
    } else {
        format!(
            "[related-session message from {} ({:?})]\n{}",
            message.source_session_id, message.kind, message.text
        )
    };
    let mut context = Message::text(Role::User, text);
    context.message_id = message.context_message_id;
    context.created_at = message.created_at;
    context
}

/// Observed-context input for a prepare call: compute from the store now, or
/// reuse a value already computed by the plan phase so the trigger decision
/// stays consistent across plan -> summarize -> build (the recorded
/// summarization completion must not shift the observation).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum ObservedContextTokensInput {
    #[default]
    Compute,
    Provided(Option<u64>),
}

/// Compaction inputs threaded from the orchestrator preflight into the final
/// context build.
#[derive(Clone, Debug, Default)]
pub(crate) struct TurnContextCompactionInputs {
    pub(crate) observed_context_tokens: ObservedContextTokensInput,
    /// Model-written summary body from the recorded summarization
    /// completion; `None` falls back to the deterministic digest.
    pub(crate) summary_override: Option<String>,
    /// Appended to the recorded compaction reason (summarizer provenance or
    /// fallback cause).
    pub(crate) reason_suffix: Option<String>,
}

/// Plan-phase output for one preflight: the frozen observation plus the
/// summarization work (when the trigger fires and there is content to
/// summarize).
#[derive(Clone, Debug)]
pub(crate) struct TurnContextPlan {
    pub(crate) observed_context_tokens: Option<u64>,
    pub(crate) boundary: Option<i64>,
    pub(crate) summarization: Option<TurnContextSummarizationPlan>,
}

#[derive(Clone, Debug)]
pub(crate) struct TurnContextSummarizationPlan {
    pub(crate) transcript: String,
    pub(crate) summary_budget_tokens: u64,
    pub(crate) summarizer_model: String,
}

/// Chain state of the most recent `context.compacted` event on a branch.
#[derive(Clone, Debug)]
struct PreviousCompactionState {
    /// Number of `context.compacted` events already on the branch.
    count: u64,
    last_compaction_id: bt_core::CompactionId,
    first_compaction_id: bt_core::CompactionId,
    summary: String,
    event_id: bt_core::EventId,
    seq_id: Option<i64>,
    summary_id: Option<bt_core::MessageId>,
    checkpoint: Option<bt_core::ContextCheckpoint>,
}

/// Frozen once before asking a provider to summarize. History arriving while
/// it works remains beyond this frame and can be admitted to the next call.
pub(crate) struct ContextFrame {
    reports: FinalReportProjection,
    records: Vec<ContextMessageRecord>,
    sources: Vec<bt_core::ContextMessageSourceRef>,
    file_versions: bt_tools::FileVersions,
    through: Option<ContextFrontier>,
    previous: Option<PreviousCompactionState>,
    observed: Option<ObservedContextSize>,
    appended: std::collections::HashSet<bt_core::MessageId>,
}

/// The measured total already includes the tools on that call. Apply only
/// the estimated difference when the next call's definitions change.
#[derive(Clone, Copy)]
pub(crate) struct ObservedContextSize {
    pub(crate) total: u64,
    pub(crate) tool_tokens: Option<u64>,
}

impl ObservedContextSize {
    pub(crate) fn with_tools(self, tools: &[ToolSpec]) -> u64 {
        let Some(previous) = self.tool_tokens else {
            return self.total;
        };
        let next = bt_context::estimate_tool_tokens(tools);
        self.total
            .saturating_sub(previous.saturating_sub(next))
            .saturating_add(next.saturating_sub(previous))
    }
}

#[derive(Clone, Copy)]
struct ContextFrontier {
    seq: i64,
    event: bt_core::EventId,
    message: bt_core::MessageId,
    time: time::OffsetDateTime,
}

impl ContextFrame {
    pub(crate) fn tool_specs(
        &self,
        registry: &bt_tools::BuiltInToolRegistry,
    ) -> Vec<bt_core::ToolSpec> {
        let mut specs = registry.specs();
        for record in &self.records {
            if record.message.role == Role::Tool
                && let Some(result) = record.message.tool_result()
            {
                registry.include_catalogue_result(&mut specs, result);
            }
        }
        specs
    }

    pub(crate) fn observed_for(&self, tools: &[ToolSpec], messages: &[Message]) -> Option<u64> {
        let total = self.observed?.with_tools(tools);
        Some(
            messages
                .iter()
                .filter(|m| self.appended.contains(&m.message_id))
                .fold(total, |n, m| {
                    n.saturating_add(bt_context::estimate_messages_tokens(std::slice::from_ref(
                        m,
                    )))
                }),
        )
    }

    pub(crate) fn set_observed(&mut self, total: u64) {
        self.appended.clear();
        self.observed = Some(ObservedContextSize {
            total,
            tool_tokens: None,
        });
    }
}

impl BelltowerRuntime {
    pub(crate) fn context_message_sources_for_request(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        request: &bt_core::CompletionRequest,
    ) -> Result<(Option<i64>, Vec<bt_core::ContextMessageSourceRef>)> {
        let ids = request.messages.iter().map(|m| m.message_id).collect();
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .context_message_sources(session_id, branch_id, &ids)
    }

    pub fn messages(
        &self,
        session_id: SessionId,
        branch_id: Option<bt_core::BranchId>,
    ) -> Result<Vec<Message>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_messages(session_id, branch_id)
    }

    pub fn prepare_turn_context(
        &self,
        session: &SessionRecord,
        branch: &BranchRecord,
        system_prompt: Option<String>,
        tools: Vec<ToolSpec>,
        thinking: Option<ThinkingConfig>,
        turn_id: Option<TurnId>,
        settings_revision_id: u64,
    ) -> Result<PreparedTurnContext> {
        let session = self.session_for_settings_revision(session, settings_revision_id)?;
        let frame = self.context_frame(session.session_id, branch.branch_id)?;
        self.prepare_branch_context(
            &session,
            branch,
            system_prompt,
            tools,
            thinking,
            turn_id,
            settings_revision_id,
            bt_core::ContextCompactionPhase::PreTurn,
            frame,
        )
    }

    pub async fn compact_branch_context(
        &self,
        session: &SessionRecord,
        branch: &BranchRecord,
        registry: &bt_tools::BuiltInToolRegistry,
        instructions: &[InstructionDocument],
    ) -> Result<PreparedTurnContext> {
        let revision = self.current_settings_revision(session.session_id)?;
        let session = self.session_for_settings_revision(session, revision)?;
        let frame = self.context_frame(session.session_id, branch.branch_id)?;
        let tools = frame.tool_specs(registry);
        let built = self
            .session_prompt(&session, branch.branch_id, None, &tools, instructions)
            .await?;
        self.prepare_branch_context(
            &session,
            branch,
            Some(built.prompt),
            tools,
            None,
            None,
            revision,
            bt_core::ContextCompactionPhase::Manual,
            frame,
        )
    }

    pub fn local_branch_messages(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<Vec<Message>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_local_branch_messages(session_id, branch_id)
    }

    pub async fn resolve_instructions(
        &self,
        project_root: Option<&camino::Utf8Path>,
    ) -> Result<Vec<bt_core::InstructionDocument>> {
        let mut docs = self.instructions.resolve(None)?;
        if let Some(root) = project_root {
            docs.extend(self.workspace.project_instructions(root).await?);
            docs.sort_by(|a, b| a.source.cmp(&b.source));
        }
        Ok(docs)
    }

    /// Build the same prompt for token planning and execution. Manual
    /// compaction has no admitted turn or per-turn delegation allowance.
    pub async fn session_prompt(
        &self,
        session: &SessionRecord,
        branch: BranchId,
        turn: Option<TurnId>,
        tools: &[ToolSpec],
        instructions: &[InstructionDocument],
    ) -> Result<SessionPrompt> {
        let connection = self.connection(&session.connection_id).ok_or_else(|| {
            BelltowerError::InvalidState(format!(
                "connection `{}` not found",
                session.connection_id
            ))
        })?;
        let core_prompt = self.instructions.core_prompt(!tools.is_empty());
        let provider_overlay = self.instructions.provider_overlay(&connection.provider);

        let surfaces = if tools.is_empty() {
            vec![]
        } else {
            self.workspace().validation(&session.project_root).await?
        };
        let plan = if tools.iter().any(|tool| tool.name == "plan") {
            self.current_plan(session.session_id, branch)?
        } else {
            None
        };
        let mut prompt = SystemPromptBuilder::build_with_validation(
            SystemPromptInput {
                session,
                provider_family: &connection.provider,
                core_prompt: &core_prompt,
                provider_overlay: provider_overlay.as_ref(),
                instructions,
                plan: plan.as_ref(),
                tools,
            },
            &surfaces,
        );

        if let Some(turn) = turn {
            let model = session
                .model_id
                .as_deref()
                .unwrap_or(&connection.default_model);
            prompt.push_str(&format!("\n\nYou are {model} on connection {} for this turn. Earlier replies can come from other models. Verify their claims against the work.", connection.id));

            if let Some(previous) = self.preceding_turn_model(session.session_id, branch, turn)?
                && previous != model
            {
                prompt.push_str(&format!(" The preceding turn used {previous}."));
            }

            if session.parent_session_id.is_some()
                && tools.iter().any(|tool| tool.name == "spawn_agent")
            {
                let remaining = self.remaining_descendants(session.session_id)?;
                prompt.push_str(&format!(
                    "\nAt turn start, your remaining delegation allowance is {remaining}. Each new agent in your subtree uses one place."
                ));
            }
        }
        Ok(SessionPrompt {
            prompt,
            core_prompt,
            provider_overlay,
        })
    }

    fn prepare_branch_context(
        &self,
        session: &SessionRecord,
        branch: &BranchRecord,
        system_prompt: Option<String>,
        tools: Vec<ToolSpec>,
        thinking: Option<ThinkingConfig>,
        turn_id: Option<TurnId>,
        settings_revision_id: u64,
        phase: bt_core::ContextCompactionPhase,
        frame: ContextFrame,
    ) -> Result<PreparedTurnContext> {
        let (connection, model_id) =
            self.resolve_model(&session.connection_id, session.model_id.as_deref())?;
        let execution = self.execution_for_settings(session)?;
        execution.validate_model(&connection, &model_id)?;
        let route = session.provider_endpoint.as_deref().and_then(|tag| {
            self.endpoint_cache()
                .cached_endpoint(&connection.id, &model_id, tag)
        });
        let thinking = execution.thinking().or(thinking);
        let assembler = ContextAssembler::new(self.config.clone())?
            .with_route_limits(
                &connection.provider,
                &model_id,
                route.as_ref().and_then(|r| r.context_tokens),
                route.as_ref().and_then(|r| r.max_output_tokens),
            )
            .with_replay_sizing(
                (self.replay_sizer_for_profile)(connection.provider_profile()),
                &connection,
                &model_id,
                session.provider_endpoint.clone(),
                thinking.clone(),
            );
        self.prepare_turn_context_for_resolved_settings(
            &assembler,
            session,
            branch,
            connection,
            model_id,
            system_prompt,
            tools,
            thinking,
            turn_id,
            settings_revision_id,
            phase,
            frame,
            TurnContextCompactionInputs::default(),
        )
    }

    /// Provider-observed context size for the branch: the usage total of the
    /// last measured primary completion plus subsequent input. An interrupted
    /// stream with no usage must not erase the preceding measurement.
    fn observed_context_tokens(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        after: Option<i64>,
    ) -> Result<Option<(ObservedContextSize, Option<i64>)>> {
        let finished = self.events_of_kind(session_id, "completion.finished", Some(branch_id))?;
        let last = finished
            .iter()
            .rev()
            .find_map(|event| match &event.payload {
                EventPayload::CompletionFinished {
                    llm_call_ordinal,
                    usage,
                    ..
                } if usage.is_reported()
                    && !bt_core::is_context_maintenance(*llm_call_ordinal)
                    && event.seq_id > after =>
                {
                    Some((event.seq_id, event.turn_id, *llm_call_ordinal, usage))
                }
                _ => None,
            });
        let Some((boundary_seq_id, turn, ordinal, usage)) = last else {
            return Ok(None);
        };
        let tool_tokens = if let Some(turn) = turn {
            self.store
                .lock()
                .map_err(|_| bt_core::BelltowerError::Storage("store lock poisoned".into()))?
                .completion_tools(session_id, turn, ordinal)?
                .map(|tools| bt_context::estimate_tool_tokens(&tools))
        } else {
            None
        };
        Ok(Some((
            ObservedContextSize {
                total: usage.total_tokens,
                tool_tokens,
            },
            boundary_seq_id,
        )))
    }

    /// Chain state from the most recent `context.compacted` event on the
    /// branch (kind-indexed lookup, never a full log replay).
    fn previous_compaction_state(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<Option<PreviousCompactionState>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::Storage("store lock poisoned".into()))?;
        let Some(event) =
            store.latest_lineage_event_of_kind(session_id, branch_id, "context.compacted")?
        else {
            return Ok(None);
        };
        match event.payload {
            EventPayload::ContextCompacted {
                compaction_id,
                window_number,
                first_compaction_id,
                summary,
                summary_message_id,
                checkpoint,
                ..
            } => Ok(Some(PreviousCompactionState {
                count: window_number.unwrap_or(1),
                last_compaction_id: compaction_id,
                first_compaction_id: first_compaction_id.unwrap_or(compaction_id),
                summary,
                summary_id: summary_message_id,
                event_id: event.event_id,
                seq_id: event.seq_id,
                checkpoint,
            })),
            _ => unreachable!("queried context.compacted"),
        }
    }

    pub(crate) fn context_frame(
        &self,
        session: SessionId,
        branch: BranchId,
    ) -> Result<ContextFrame> {
        let previous = self.previous_compaction_state(session, branch)?;
        let mut records = self.load_context_messages_with_related_sessions(session, branch)?;
        let sources = records
            .iter()
            .filter_map(|r| {
                Some(bt_core::ContextMessageSourceRef {
                    message_id: r.message.message_id,
                    branch_id: r.source_branch_id?,
                    seq_id: r.source_seq_id?,
                })
            })
            .collect();
        let file_versions =
            bt_tools::FileVersions::from_messages(records.iter().map(|r| &r.message));
        let through = records
            .iter()
            .filter_map(|r| {
                Some(ContextFrontier {
                    seq: r.visible_seq_id?,
                    event: r.visible_event_id?,
                    message: r.message.message_id,
                    time: r.message.created_at,
                })
            })
            .max_by_key(|r| r.seq);
        let through_event = previous
            .as_ref()
            .and_then(|p| p.checkpoint.as_ref())
            .and_then(|c| c.through_event_id);
        let covered_seq = match through_event {
            Some(event) => self
                .store
                .lock()
                .map_err(|_| bt_core::BelltowerError::Storage("store lock poisoned".into()))?
                .visible_event_seq(session, branch, event)?,
            None => None,
        };
        let restored = previous
            .as_ref()
            .is_some_and(|prev| restore_checkpoint(&mut records, prev, covered_seq));
        let after = previous
            .as_ref()
            .filter(|_| restored)
            .and_then(|prev| prev.seq_id);
        let reports =
            self.final_report_projection(session, branch, records.iter().map(|r| &r.message))?;
        let measured = self.observed_context_tokens(session, branch, after)?;
        let observed = measured.map(|(size, _)| size);
        let boundary = measured.and_then(|(_, seq)| seq);
        // Charge the excerpt actually delivered, not the full journal body.
        let appended = records
            .iter()
            .filter(|r| {
                r.message.role != Role::Assistant
                    && r.visible_seq_id
                        .zip(boundary)
                        .is_some_and(|(seq, prior)| seq > prior)
            })
            .map(|r| r.message.message_id)
            .collect();
        Ok(ContextFrame {
            appended,
            reports,
            records,
            sources,
            file_versions,
            through,
            previous,
            observed,
        })
    }

    /// Plan phase of a turn preflight: loads the branch context once,
    /// computes the provider-observed size, and — when the compaction
    /// trigger fires — describes the summarization completion the
    /// orchestrator should run. Pure with respect to the store: nothing is
    /// recorded here.
    pub(crate) fn plan_turn_context_compaction(
        &self,
        assembler: &ContextAssembler,
        frame: &ContextFrame,
        connection: &ConnectionDescriptor,
        model_id: &str,
        system_prompt: Option<&str>,
        tools: &[ToolSpec],
        force_compaction: bool,
    ) -> Result<TurnContextPlan> {
        let previous = &frame.previous;
        let mut messages = frame
            .records
            .iter()
            .map(|record| record.message.clone())
            .collect::<Vec<_>>();
        let summarizer_model = self
            .config
            .context
            .summarizer_model
            .clone()
            .unwrap_or_else(|| model_id.to_owned());
        let assembler = assembler.clone().with_inputs(frame.reports.inputs.clone());
        frame.reports.project(
            &assembler,
            &connection.provider,
            model_id,
            system_prompt,
            tools,
            &mut messages,
        );
        let observed = frame.observed_for(tools, &messages);
        let plan = assembler.plan_compaction_with_tools(
            &connection.provider,
            model_id,
            &summarizer_model,
            system_prompt,
            &messages,
            tools,
            force_compaction,
            observed,
            previous.as_ref().map(|state| state.summary.as_str()),
        );
        Ok(TurnContextPlan {
            boundary: frame.through.map(|r| r.seq),
            observed_context_tokens: observed,
            summarization: plan.map(|plan| TurnContextSummarizationPlan {
                transcript: plan.summarization_transcript,
                summary_budget_tokens: plan.summary_budget_tokens,
                summarizer_model,
            }),
        })
    }

    // This is the runtime's resolved context boundary: keeping the typed
    // provider, turn, settings, and compaction inputs explicit makes caller
    // ownership clearer than hiding them in a loosely scoped options bag.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_turn_context_for_resolved_settings(
        &self,
        context: &ContextAssembler,
        session: &SessionRecord,
        branch: &BranchRecord,
        connection: ConnectionDescriptor,
        model_id: String,
        system_prompt: Option<String>,
        tools: Vec<ToolSpec>,
        thinking: Option<ThinkingConfig>,
        turn_id: Option<TurnId>,
        settings_revision_id: u64,
        phase: bt_core::ContextCompactionPhase,
        mut frame: ContextFrame,
        mut compaction_inputs: TurnContextCompactionInputs,
    ) -> Result<PreparedTurnContext> {
        // A manual checkpoint can land while the provider writes a summary.
        // Only its actual successor may change the branch's working context.
        for _ in 0..3 {
            let force_compaction = phase == bt_core::ContextCompactionPhase::Manual;
            let mut messages = std::mem::take(&mut frame.records)
                .into_iter()
                .map(|record| record.message)
                .collect::<Vec<_>>();
            let build_started = Instant::now();
            let assembler = context.clone().with_inputs(frame.reports.inputs.clone());
            frame.reports.project(
                &assembler,
                &connection.provider,
                &model_id,
                system_prompt.as_deref(),
                &tools,
                &mut messages,
            );
            let observed_context_tokens = match compaction_inputs.observed_context_tokens {
                ObservedContextTokensInput::Compute => frame.observed_for(&tools, &messages),
                ObservedContextTokensInput::Provided(value) => value,
            };
            let previous_compaction = frame.previous;
            let context_boundary_seq_id = frame.through.map(|r| r.seq);
            let message_sources = frame.sources;
            let file_versions = frame.file_versions;
            let mut output = assembler.build_request_with_options(
                connection.id.clone(),
                &connection.provider,
                &model_id,
                system_prompt.clone(),
                messages,
                tools.clone(),
                thinking.clone(),
                bt_context::ContextBuildOptions {
                    force_compaction,
                    observed_context_tokens,
                    previous_summary: previous_compaction
                        .as_ref()
                        .map(|state| state.summary.clone()),
                    summary_override: compaction_inputs.summary_override,
                },
            );
            output
                .request
                .provider_endpoint
                .clone_from(&session.provider_endpoint);
            let build_latency_ms =
                u64::try_from(build_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let mut compaction = output.compaction.map(|compaction| {
                let mut report = compaction_report_from_context(compaction);
                report.phase = phase;
                report.checkpoint = frame.through.map(|through| {
                    let visible: std::collections::HashSet<_> =
                        message_sources.iter().map(|s| s.message_id).collect();
                    let message_ids: Vec<_> = output
                        .request
                        .messages
                        .iter()
                        .map(|m| m.message_id)
                        .filter(|id| visible.contains(id) || Some(*id) == report.summary_message_id)
                        .collect();
                    let retained: std::collections::HashSet<_> =
                        message_ids.iter().copied().collect();
                    let mut previews = std::collections::BTreeMap::new();
                    let previous = previous_compaction
                        .as_ref()
                        .and_then(|p| p.checkpoint.as_ref());
                    for preview in previous
                        .into_iter()
                        .flat_map(|c| &c.tool_previews)
                        .chain(&output.tool_previews)
                    {
                        if retained.contains(&preview.message_id) {
                            previews
                                .insert((preview.message_id, preview.part_index), preview.clone());
                        }
                    }
                    bt_core::ContextCheckpoint {
                        through_message_id: through.message,
                        through_event_id: Some(through.event),
                        message_ids,
                        tool_previews: previews.into_values().collect(),
                    }
                });
                report.provider = Some(connection.provider.clone());
                report.model = Some(model_id.clone());
                report.context_boundary_seq_id = context_boundary_seq_id;
                report.latency_ms = Some(build_latency_ms);
                report.window_number = Some(
                    previous_compaction
                        .as_ref()
                        .map(|state| state.count)
                        .unwrap_or(0)
                        + 1,
                );
                report.previous_compaction_id = previous_compaction
                    .as_ref()
                    .map(|state| state.last_compaction_id);
                report.first_compaction_id = Some(
                    previous_compaction
                        .as_ref()
                        .map(|state| state.first_compaction_id)
                        .unwrap_or(report.compaction_id),
                );
                if let Some(message_id) = report.first_kept_message_id
                    && let Some(source) = message_sources
                        .iter()
                        .find(|source| source.message_id == message_id)
                {
                    report.first_kept_branch_id = Some(source.branch_id);
                    report.first_kept_seq_id = Some(source.seq_id);
                }
                // Portable identity lives in message ids; the branch ref must
                // always accompany them (seq ids are stripped from bundles).
                if report.first_kept_branch_id.is_none() {
                    report.first_kept_branch_id = Some(branch.branch_id);
                }
                if let Some(suffix) = &compaction_inputs.reason_suffix {
                    report.reason = Some(match report.reason.take() {
                        Some(base) => format!("{base}; {suffix}"),
                        None => suffix.clone(),
                    });
                }
                report
            });
            if let Some(compaction) = &mut compaction {
                if let Some(through) = frame.through
                    && let Some(summary) = output
                        .request
                        .messages
                        .iter_mut()
                        .find(|m| Some(m.message_id) == compaction.summary_message_id)
                {
                    summary.created_at = through.time;
                }
                let recorded = self.try_record_context_compacted(
                    session.session_id,
                    branch.branch_id,
                    compaction,
                    turn_id,
                )?;
                let Some((_, event_id)) = recorded else {
                    frame = self.context_frame(session.session_id, branch.branch_id)?;
                    compaction_inputs = TurnContextCompactionInputs {
                        reason_suffix: Some("digest after concurrent checkpoint".into()),
                        ..Default::default()
                    };
                    continue;
                };
                compaction.source_event_id = Some(event_id);
            }
            let active = compaction
                .as_ref()
                .map(|c| (c.compaction_id, c.source_event_id, c.summary_message_id))
                .or_else(|| {
                    previous_compaction
                        .as_ref()
                        .map(|p| (p.last_compaction_id, Some(p.event_id), p.summary_id))
                });
            let compaction_attachment = active.and_then(|(id, event, message_id)| {
                let message_id = message_id?;
                output
                    .request
                    .messages
                    .iter()
                    .any(|m| m.message_id == message_id)
                    .then(|| {
                        crate::turn_orchestrator::compaction_context_attachment(
                            id, event, message_id,
                        )
                    })
            });
            return Ok(PreparedTurnContext {
                settings_revision_id,
                connection,
                model_id,
                context_boundary_seq_id,
                message_sources,
                request: output.request,
                file_versions,
                compaction_attachment,
                compaction,
            });
        }
        Err(bt_core::BelltowerError::InvalidState(
            "The branch changed repeatedly during compaction. Retry the turn.".into(),
        ))
    }

    pub(super) fn participant_directory(
        &self,
        session_id: SessionId,
    ) -> Result<Option<bt_core::ParticipantDirectory>> {
        let Some(directory) = std::env::var_os("BELLTOWER_PARTICIPANT_DIR") else {
            return Ok(None);
        };
        let Some(session) = self.load_session(session_id)? else {
            return Ok(None);
        };
        let root = lineage_root_session(self, session)?.session_id;
        let path = std::path::Path::new(&directory).join(format!("{root}.json"));
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn load_context_messages_with_related_sessions(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<Vec<ContextMessageRecord>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let mut records = store.load_context_messages(session_id, branch_id)?;
        // A wake can arrive during another turn. It enters the model conversation
        // when claimed. Its source reference still points at the original receipt.
        for receipt in store.visible_related_messages(session_id, branch_id)? {
            records.push(ContextMessageRecord {
                visible_event_id: Some(receipt.visible_event_id),
                visible_seq_id: Some(receipt.visible_seq_id),
                source_seq_id: Some(receipt.source_seq_id),
                source_branch_id: Some(receipt.message.destination_branch_id),
                message: related_context_message(&receipt.message),
            });
        }
        // A claimed wake must stay before subsequent tool results on every rebuild.
        records.sort_by_key(|record| record.visible_seq_id);
        drop(store);
        if let Some(record) = records.iter_mut().rfind(|r| r.message.role == Role::User)
            && let Some(names) = self.participant_directory(session_id)?
        {
            record.message.parts.push(bt_core::MessagePart::Text {
                text: format!(
                    "{}{}",
                    bt_core::CHAT_DIRECTORY_PREFIX,
                    serde_json::to_string(&names)?
                ),
            });
        }
        Ok(records)
    }
}

/// Restore only IDs visible on this branch. A fork can have its own derived
/// handoff prefix, which has no canonical message ID. Preserve that prefix.
fn restore_checkpoint(
    records: &mut Vec<ContextMessageRecord>,
    previous: &PreviousCompactionState,
    covered_seq: Option<i64>,
) -> bool {
    let (Some(checkpoint), Some(summary_id)) = (&previous.checkpoint, previous.summary_id) else {
        return false;
    };
    let Some(frontier) = records
        .iter()
        .find(|r| r.message.message_id == checkpoint.through_message_id)
    else {
        return false;
    };
    let Some(cut) = (if checkpoint.through_event_id.is_some() {
        covered_seq
    } else {
        frontier.visible_seq_id
    }) else {
        return false;
    };
    let timestamp = frontier.message.created_at;
    let mut originals = HashMap::new();
    let mut kept = Vec::new();
    let mut later = Vec::new();
    for record in records.drain(..) {
        match record.visible_seq_id {
            None => kept.push(record),
            Some(seq) if seq > cut => later.push(record),
            Some(_) => {
                originals.insert(record.message.message_id, record);
            }
        }
    }
    for preview in &checkpoint.tool_previews {
        if let Some(record) = originals.get_mut(&preview.message_id) {
            bt_context::restore_tool_preview(&mut record.message, preview);
        }
    }
    for id in &checkpoint.message_ids {
        if *id == summary_id {
            let mut message = Message::text(Role::System, &previous.summary);
            message.message_id = summary_id;
            message.created_at = timestamp;
            // The checkpoint is a working message, not an original user or tool event.
            kept.push(ContextMessageRecord {
                message,
                visible_event_id: None,
                visible_seq_id: None,
                source_branch_id: None,
                source_seq_id: None,
            });
        } else if let Some(record) = originals.remove(id) {
            kept.push(record);
        }
    }
    kept.extend(later);
    *records = kept;
    true
}
