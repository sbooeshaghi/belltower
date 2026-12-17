// lifecycle.rs keeps one bounded runtime concern out of `runtime.rs`; cross-crate ownership remains unchanged.
use super::support::*;
use super::*;
use crate::TurnRunStopReason;

impl BelltowerRuntime {
    pub fn open(
        config: BelltowerConfig,
        database_path: impl AsRef<std::path::Path>,
    ) -> Result<Self> {
        Self::open_with_workspace(config, database_path, Default::default())
    }

    pub fn workspace(&self) -> &bt_workspace::Workspace {
        &self.workspace
    }

    pub fn open_with_workspace(
        config: BelltowerConfig,
        database_path: impl AsRef<std::path::Path>,
        workspace: bt_workspace::Workspace,
    ) -> Result<Self> {
        if workspace.container_root().is_some() && config.mcp.servers.iter().any(|s| s.enabled) {
            return Err(bt_core::BelltowerError::Config(
                "container workspaces require a configuration without host MCP tools".into(),
            ));
        }
        let mut trace = StartupTrace::from_env("bt-runtime");
        trace.mark("runtime.open.start");
        trace.mark("store.open.start");
        let mut store = SqliteSessionStore::open_for_controller(database_path)?;
        store.bind_workspace(workspace.binding())?;
        trace.mark("store.open.done");
        let (event_bus, _) = broadcast::channel(1024);
        let global_skills = bt_core::config_dir().join("skills");
        let approvals = Arc::new(ApprovalState::default());
        trace.mark("approval.rehydrate.start");
        rehydrate_approval_state(&store, &approvals)?;
        trace.mark("approval.rehydrate.done");
        let approval_patterns = config.approval.auto_approve_patterns.clone();
        trace.mark("registries.construct.start");
        let approval_evaluator = Arc::new(PolicyApprovalEvaluator::new(
            approvals.clone(),
            approval_patterns,
        ));
        for id in store.load_chat_auto_approvals()? {
            approval_evaluator.set_auto_approval(id, true, false);
        }
        let runtime = Self {
            workspace,
            connections: ConnectionRegistry::from_config(&config),
            mcp: McpRegistry::from_config(&config),
            models: LocalModelManager::from_config(&config)?,
            instructions: MarkdownInstructionResolver::installed(global_skills)?,
            config,
            store: Mutex::new(store),
            usage_reports: Mutex::new(()),
            #[cfg(any(test, feature = "test-support"))]
            store_append_fault: Mutex::new(None),
            approval_evaluator,
            approvals,
            image_capabilities: Arc::default(),
            endpoints: Default::default(),
            replay_sizer_for_profile: |_| None,
            event_bus,
            active_cancellations: Mutex::new(HashMap::new()),
        };
        trace.mark("registries.construct.done");
        trace.mark("turn_recovery.start");
        runtime.recover_interrupted_turns()?;
        trace.mark("turn_recovery.done");
        trace.mark("operator_tool_recovery.start");
        runtime.recover_interrupted_operator_tools()?;
        trace.mark("operator_tool_recovery.done");
        trace.mark("runtime.open.done");
        Ok(runtime)
    }

    fn recover_interrupted_turns(&self) -> Result<()> {
        let interrupted_turns = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_unfinished_turns()?;

        for turn in interrupted_turns {
            let (message, finish_reason) = match turn.source {
                TurnStartSource::ApprovalResume | TurnStartSource::InputResume => (
                    "resumed turn interrupted before completion; recovered as failed during runtime startup",
                    "interrupted_after_resume",
                ),
                _ => (
                    "turn interrupted before completion; recovered as failed during runtime startup",
                    "interrupted_after_restart",
                ),
            };
            let error = bt_core::BelltowerError::Runtime(message.to_owned());
            let events = self
                .store
                .lock()
                .map_err(|_| {
                    bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned())
                })?
                .load_all_events(turn.session_id)?;
            let terminal_results = interrupted_tool_results(&events, &turn, true);
            self.record_turn_failure_transition_with_reason(
                turn.session_id,
                turn.branch_id,
                &turn.provider,
                &turn.model,
                turn.turn_id,
                terminal_results,
                &error,
                finish_reason,
                0,
            )?;
        }

        self.repair_related_session_reply_settlements()?;

        Ok(())
    }

    /// Recover only the abandoned worker's claim. A different worker may
    /// already own this session after its predecessor completed or paused.
    pub fn recover_abandoned_turn(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        failure: &str,
    ) -> Result<()> {
        let events = {
            let store = self
                .store
                .lock()
                .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
            if store.active_turn_claim(session_id)? != Some((branch_id, turn_id)) {
                return Ok(());
            }
            store.load_all_events(session_id)?
        };
        let turn = events
            .iter()
            .find_map(|event| match &event.payload {
                EventPayload::TurnStarted {
                    turn_id: started_turn,
                    provider,
                    model,
                    source,
                    resumed_from_call_id,
                    ..
                } if event.branch_id == branch_id && *started_turn == turn_id => {
                    Some(bt_session::TurnRecoveryRecord {
                        session_id,
                        branch_id,
                        turn_id,
                        provider: provider.clone(),
                        model: model.clone(),
                        source: source.clone(),
                        resumed_from_call_id: resumed_from_call_id.clone(),
                        started_seq_id: event.seq_id?,
                    })
                }
                _ => None,
            })
            .ok_or_else(|| {
                bt_core::BelltowerError::InvalidState("abandoned turn has no start event".into())
            })?;
        let error = bt_core::BelltowerError::Runtime(failure.to_owned());
        self.record_turn_failure_transition_with_reason(
            session_id,
            branch_id,
            &turn.provider,
            &turn.model,
            turn_id,
            interrupted_tool_results(&events, &turn, false),
            &error,
            "interrupted_worker",
            0,
        )?;
        self.record_related_turn_failure(session_id, branch_id, turn_id, &error)?;
        Ok(())
    }

    fn repair_related_session_reply_settlements(&self) -> Result<()> {
        for obligation in self.all_unsettled_related_session_obligations()? {
            let original_turn_id = obligation.resulting_turn_id.ok_or_else(|| {
                bt_core::BelltowerError::InvalidState(format!(
                    "claimed related-session obligation {} has no resulting turn",
                    obligation.message.message_id
                ))
            })?;
            let turns = self.turn_history(obligation.message.destination_session_id)?;
            let original_index = turns
                .iter()
                .position(|turn| turn.turn_id == original_turn_id)
                .ok_or_else(|| {
                    bt_core::BelltowerError::InvalidState(format!(
                        "claimed related-session obligation {} references missing turn {original_turn_id}",
                        obligation.message.message_id
                    ))
                })?;

            // A claimed obligation blocks unrelated admission on its branch.
            // Any later projected turn on that branch is therefore a queued or
            // approval/input continuation of the claimed work.
            let terminal = turns[original_index..]
                .iter()
                .rfind(|turn| turn.branch_id == obligation.message.destination_branch_id)
                .expect("the original turn is on the obligation branch");
            match terminal.status.as_deref() {
                None | Some("awaiting_approval" | "awaiting_input") => {}
                Some("completed") => {
                    self.record_related_turn_outcome(
                        obligation.message.destination_session_id,
                        terminal.branch_id,
                        terminal.turn_id,
                        TurnRunStopReason::Complete,
                    )?;
                }
                Some("cancelled") => {
                    self.record_related_turn_outcome(
                        obligation.message.destination_session_id,
                        terminal.branch_id,
                        terminal.turn_id,
                        if terminal.finish_reason.as_deref() == Some("BudgetExhausted") {
                            TurnRunStopReason::BudgetExhausted
                        } else {
                            TurnRunStopReason::Cancelled
                        },
                    )?;
                }
                Some(status) => {
                    let reason = terminal.finish_reason.as_deref().unwrap_or("unknown");
                    let error = if let Some(limit) = bt_core::ProviderLimit::from_code(reason) {
                        limit.error(match limit {
                            bt_core::ProviderLimit::Busy => {
                                "The provider was busy. Continue when ready."
                            }
                            bt_core::ProviderLimit::CreditWait => {
                                "Continue when provider charges settle."
                            }
                            bt_core::ProviderLimit::Billing => {
                                "Check provider credits and spending limits before continuing."
                            }
                        })
                    } else {
                        bt_core::BelltowerError::Runtime(format!(
                            "turn recovered with terminal status `{status}` ({reason}); it was not retried because side effects may have occurred"
                        ))
                    };
                    self.record_related_turn_failure(
                        obligation.message.destination_session_id,
                        terminal.branch_id,
                        terminal.turn_id,
                        &error,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn recover_interrupted_operator_tools(&self) -> Result<()> {
        let interrupted = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_unfinished_unbound_tool_operations()?;

        for operation in interrupted.into_iter().filter(|operation| {
            operation.operation.initiator == bt_core::ToolOperationInitiator::Human
        }) {
            let result = ToolResultEnvelope {
                images: Vec::new(),
                call_id: operation.call_id.clone(),
                tool_name: operation.tool_name.clone(),
                is_error: true,
                output: serde_json::json!({
                    "error": {
                        "class": "runtime",
                        "code": "tool_outcome_unknown_after_restart",
                        "message": "runtime restarted after operator tool execution began; the side effect may have occurred and the tool will not be retried automatically",
                        "retryable": false,
                    }
                }),
                duration_ms: None,
            };
            self.append_events(vec![
                EventEnvelope::new(
                    operation.session_id,
                    operation.branch_id,
                    SpanKind::Tool,
                    EventPayload::ToolExecutionFinished {
                        call_id: result.call_id.clone(),
                        tool_name: result.tool_name.clone(),
                        result,
                    },
                ),
                EventEnvelope::new(
                    operation.session_id,
                    operation.branch_id,
                    SpanKind::Session,
                    EventPayload::SessionError {
                        class: bt_core::ErrorClass::Runtime,
                        code: "tool_outcome_unknown_after_restart".to_owned(),
                        message: format!(
                            "operator tool `{}` outcome is unknown after runtime restart",
                            operation.tool_name
                        ),
                        retryable: false,
                    },
                ),
            ])?;
        }

        Ok(())
    }
}

fn interrupted_tool_results(
    events: &[EventEnvelope],
    turn: &bt_session::TurnRecoveryRecord,
    restarted: bool,
) -> Vec<ToolResultEnvelope> {
    #[derive(Clone)]
    struct Candidate {
        call_id: ToolCallId,
        tool_name: String,
        request_seq_id: i64,
        request_turn_id: Option<TurnId>,
    }

    let mut candidates = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::ToolCallRequested {
                call_id, tool_name, ..
            } if event.turn_id == Some(turn.turn_id) => Some(Candidate {
                call_id: call_id.clone(),
                tool_name: tool_name.clone(),
                request_seq_id: event.seq_id?,
                request_turn_id: event.turn_id,
            }),
            _ => None,
        })
        .collect::<Vec<_>>();

    if let Some(resumed_call_id) = &turn.resumed_from_call_id {
        let resumed_request = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::ToolCallRequested {
                    call_id, tool_name, ..
                } if call_id == resumed_call_id
                    && event
                        .seq_id
                        .is_some_and(|seq_id| seq_id < turn.started_seq_id) =>
                {
                    Some(Candidate {
                        call_id: call_id.clone(),
                        tool_name: tool_name.clone(),
                        request_seq_id: event.seq_id?,
                        request_turn_id: event.turn_id,
                    })
                }
                _ => None,
            })
            .max_by_key(|candidate| candidate.request_seq_id);
        if let Some(candidate) = resumed_request
            && !candidates
                .iter()
                .any(|existing| existing.request_seq_id == candidate.request_seq_id)
        {
            candidates.push(candidate);
        }
    }

    candidates.sort_by_key(|candidate| candidate.request_seq_id);
    candidates
        .into_iter()
        .filter_map(|candidate| {
            let mut terminal_recorded = false;
            let mut latest_approval_request = None;
            let mut latest_approval_resolution = None;

            for event in events.iter().filter(|event| {
                event
                    .seq_id
                    .is_some_and(|seq_id| seq_id > candidate.request_seq_id)
            }) {
                match &event.payload {
                    EventPayload::ToolExecutionFinished { call_id, .. }
                        if *call_id == candidate.call_id
                            && event.turn_id == Some(turn.turn_id) =>
                    {
                        terminal_recorded = true;
                    }
                    EventPayload::ToolApprovalRequested { call_id, .. }
                        if *call_id == candidate.call_id
                            && matches!(
                                event.turn_id,
                                Some(event_turn_id)
                                    if Some(event_turn_id) == candidate.request_turn_id
                                        || event_turn_id == turn.turn_id
                            ) =>
                    {
                        latest_approval_request = event.seq_id;
                    }
                    EventPayload::ToolApprovalResolved {
                        call_id, decision, ..
                    }
                        if *call_id == candidate.call_id
                            && matches!(
                                event.turn_id,
                                Some(event_turn_id)
                                    if Some(event_turn_id) == candidate.request_turn_id
                                        || event_turn_id == turn.turn_id
                            ) =>
                    {
                        latest_approval_resolution = event
                            .seq_id
                            .map(|seq_id| (seq_id, decision.clone()));
                    }
                    _ => {}
                }
            }

            let approval_pending = latest_approval_request
                .is_some_and(|requested| {
                    latest_approval_resolution
                        .as_ref()
                        .is_none_or(|(resolved, _)| requested > *resolved)
                });
            if terminal_recorded || approval_pending || candidate.tool_name == "ask" {
                return None;
            }
            if latest_approval_resolution
                .as_ref()
                .is_some_and(|(_, decision)| {
                    matches!(decision, bt_core::ApprovalDecision::Denied { .. })
                })
            {
                return Some(ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: candidate.call_id,
                    tool_name: candidate.tool_name.clone(),
                    is_error: true,
                    output: serde_json::json!({
                        "error": format!("invalid state: tool `{}` was denied", candidate.tool_name),
                    }),
                    duration_ms: None,
                });
            }
            Some(ToolResultEnvelope {
                images: Vec::new(),
                call_id: candidate.call_id,
                tool_name: candidate.tool_name,
                is_error: true,
                output: serde_json::json!({
                    "error": {
                        "class": "runtime",
                        "code": if restarted {
                            "tool_outcome_unknown_after_restart"
                        } else {
                            "tool_outcome_unknown_after_worker_failure"
                        },
                        "message": "tool execution was interrupted; the side effect may have occurred and the tool will not be retried automatically",
                        "retryable": false,
                    }
                }),
                duration_ms: None,
            })
        })
        .collect()
}
