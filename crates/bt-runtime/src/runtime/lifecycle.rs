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
            if self.recover_committed_prompt(&turn)? {
                continue;
            }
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
            let terminal_results = self.interrupted_tool_results(&turn, true)?;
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

    // A prompt commits before the turn pauses. Closing that gap as a failure
    // would hide the pending decision and mark its queued siblings as skipped.
    fn recover_committed_prompt(&self, turn: &bt_session::TurnRecoveryRecord) -> Result<bool> {
        let id = turn.session_id;
        let owns = |branch, owner| branch == turn.branch_id && owner == turn.turn_id;
        let reason = if self
            .pending_approvals(id)?
            .iter()
            .any(|p| owns(p.branch_id, p.turn_id))
        {
            TurnRunStopReason::AwaitingApproval
        } else if self
            .pending_inputs(id)?
            .iter()
            .any(|p| owns(p.branch_id, p.turn_id))
        {
            TurnRunStopReason::AwaitingInput
        } else {
            return Ok(false);
        };
        let session = self
            .load_session(id)?
            .ok_or_else(|| bt_core::BelltowerError::NotFound("prompt session".into()))?;
        let branch = self
            .load_branch(id, turn.branch_id)?
            .ok_or_else(|| bt_core::BelltowerError::NotFound("prompt branch".into()))?;
        self.turn_orchestrator().finish_turn(
            &session,
            &branch,
            turn.turn_id,
            reason,
            "interrupted_after_prompt".into(),
            0,
        )?;
        Ok(true)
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
        let turn = {
            let store = self
                .store
                .lock()
                .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
            let Some(turn) = store.load_unfinished_turns()?.into_iter().find(|t| {
                t.session_id == session_id && t.branch_id == branch_id && t.turn_id == turn_id
            }) else {
                return Ok(());
            };
            turn
        };
        if self.recover_committed_prompt(&turn)? {
            return Ok(());
        }
        let error = bt_core::BelltowerError::Runtime(failure.to_owned());
        let finish = self.record_turn_failure_transition_with_reason(
            session_id,
            branch_id,
            &turn.provider,
            &turn.model,
            turn_id,
            self.interrupted_tool_results(&turn, false)?,
            &error,
            "interrupted_worker",
            0,
        )?;
        self.settle_interrupted_turn(session_id, branch_id, turn_id, finish, &error)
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
                            bt_core::ProviderLimit::Authentication => {
                                "Check the host’s model provider credentials before continuing."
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
    fn interrupted_tool_results(
        &self,
        turn: &bt_session::TurnRecoveryRecord,
        restarted: bool,
    ) -> Result<Vec<ToolResultEnvelope>> {
        let tools = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .interrupted_tools(turn)?;
        Ok(tools.into_iter().map(|(call_id, tool_name, decision)| {
            if let Some(bt_core::ApprovalDecision::Denied { reason, .. }) = decision {
                return bt_agent::denied_tool_result(call_id, tool_name, reason.as_deref());
            }
            ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name,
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
            }
        }).collect())
    }
}
