// inspection.rs keeps one bounded runtime concern out of `runtime.rs`; cross-crate ownership remains unchanged.
use super::support::*;
use super::*;

impl BelltowerRuntime {
    pub fn inspect_session(&self, session_id: SessionId) -> Result<Option<SessionInspection>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let Some(session) = store.load_session(session_id)? else {
            return Ok(None);
        };
        let branches = store.load_branches(session_id)?;
        let active_branch = branches.iter().find(|branch| branch.is_default).cloned();
        let metrics = store.load_session_inspection_metrics(session_id)?;
        let pending_input_count = store.pending_input_count(session_id)?;
        let usage = store.exact_session_usage(session_id)?;
        let cost_projection = store.load_cost_summary(session_id)?;
        let cost_summary = match cost_projection {
            Some(summary) => Some(SessionCostSummary {
                prompt_tokens: summary.prompt_tokens,
                completion_tokens: summary.completion_tokens,
                total_tokens: summary.total_tokens,
                total_cost_usd: usage.cost_usd,
                unpriced_completion_count: usage.unpriced_calls,
                updated_at: summary.updated_at,
            }),
            None if usage.calls > 0 => Some(SessionCostSummary {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                total_cost_usd: usage.cost_usd,
                unpriced_completion_count: usage.unpriced_calls,
                updated_at: session.updated_at,
            }),
            None => None,
        };
        let budget_scopes = store.budget_scopes(session_id)?;
        let budget = store.load_session_budget(session_id)?.map(|projection| {
            let exhausted = projection
                .budget
                .max_turns
                .is_some_and(|max| projection.turns_used >= max)
                || projection
                    .budget
                    .max_tokens
                    .is_some_and(|max| projection.tokens_used >= max)
                || budget_scopes
                    .iter()
                    .any(|scope| scope.exhausted(time::OffsetDateTime::now_utc()));
            let local_charge = budget_scopes
                .iter()
                .find(|scope| scope.session_id == session_id && scope.max_cost_usd.is_some())
                .and_then(|scope| f64::try_from(scope.settled_usd).ok());
            SessionBudgetInspection {
                budget: projection.budget,
                tokens_used: projection.tokens_used,
                turns_used: projection.turns_used,
                elapsed_seconds: projection.elapsed_seconds,
                cost_used_usd: local_charge.or(projection.cost_used_usd),
                exhausted,
                updated_at: projection.updated_at,
            }
        });

        let related_sessions = related_session_summaries(&store, &session)?;
        drop(store);

        let control = self.load_session_control(session_id)?;
        let pending_steers = self.load_pending_steers(session_id)?;
        let cancel_requested = control.as_ref().is_some_and(|state| state.cancel_requested);
        let runtime_state = session_runtime_state(
            pending_input_count,
            metrics.pending_approval_count,
            metrics.active_turn_count,
            cancel_requested,
        );

        Ok(Some(SessionInspection {
            session,
            active_branch,
            branches,
            runtime_state,
            turn_count: metrics.turn_count,
            message_count: metrics.message_count,
            tool_call_count: metrics.tool_call_count,
            approval_count: metrics.approval_count,
            pending_approval_count: metrics.pending_approval_count,
            pending_input_count,
            raw_chunk_count: metrics.raw_chunk_count,
            last_seq_id: metrics.last_seq_id,
            cancel_requested,
            pending_steer_count: pending_steers.len() as u32,
            related_sessions,
            cost_summary,
            budget,
            budget_scopes,
        }))
    }

    pub fn inspect_queue(&self, session_id: SessionId) -> Result<Option<SessionQueueInspection>> {
        let Some(session_inspection) = self.inspect_session(session_id)? else {
            return Ok(None);
        };

        let pending_approvals = self.pending_approvals(session_id)?;
        let pending_inputs = self.pending_inputs(session_id)?;
        let queued_messages = self.load_pending_queued_messages(session_id)?;

        Ok(Some(SessionQueueInspection {
            session_id,
            runtime_state: session_inspection.runtime_state,
            cancel_requested: session_inspection.cancel_requested,
            pending_steer_count: session_inspection.pending_steer_count,
            queued_messages: queued_messages
                .into_iter()
                .map(|queued| QueuedMessageInspection {
                    branch_id: queued.branch_id,
                    enqueued_at: queued.enqueued_at,
                    message: queued.message,
                    settings_revision_id: queued.settings_revision_id,
                })
                .collect(),
            pending_approvals,
            pending_inputs,
        }))
    }

    pub fn session_errors(
        &self,
        session_id: SessionId,
    ) -> Result<Option<Vec<SessionErrorInspection>>> {
        if self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_session(session_id)?
            .is_none()
        {
            return Ok(None);
        }

        let errors = self
            .all_events(session_id)?
            .into_iter()
            .filter_map(|event| match event.payload {
                EventPayload::SessionError {
                    class,
                    code,
                    message,
                    retryable,
                } => Some(SessionErrorInspection {
                    seq_id: event.seq_id,
                    event_id: event.event_id,
                    branch_id: event.branch_id,
                    turn_id: event.turn_id,
                    span_kind: event.span_kind,
                    occurred_at: event.occurred_at,
                    class,
                    code,
                    message,
                    retryable,
                }),
                _ => None,
            })
            .collect::<Vec<_>>();

        Ok(Some(errors))
    }

    pub fn inspect_tool_call(
        &self,
        session_id: SessionId,
        call_id: ToolCallId,
    ) -> Result<Option<SessionToolCallInspection>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        if store.load_session(session_id)?.is_none() {
            return Ok(None);
        }

        let tool_run = store
            .load_tool_runs(session_id)?
            .into_iter()
            .find(|run| run.call_id == call_id);
        let approval = store
            .load_approvals(session_id)?
            .into_iter()
            .find(|decision| decision.call_id == call_id);
        drop(store);

        let mut branch_id = None;
        let mut turn_id = None;
        let mut requested_seq_id = None;
        let mut completed_seq_id = None;
        let mut requested_at = None;
        let mut completed_at = None;
        let mut event_tool_name = None;

        for event in self.all_events(session_id)? {
            match &event.payload {
                EventPayload::ToolCallRequested {
                    call_id: event_call_id,
                    tool_name,
                    ..
                } if *event_call_id == call_id => {
                    branch_id = Some(event.branch_id);
                    turn_id = event.turn_id;
                    requested_seq_id = event.seq_id;
                    completed_seq_id = None;
                    requested_at = Some(event.occurred_at);
                    completed_at = None;
                    event_tool_name = Some(tool_name.clone());
                }
                EventPayload::ToolApprovalRequested {
                    call_id: event_call_id,
                    tool_name,
                    ..
                }
                | EventPayload::ToolApprovalResolved {
                    call_id: event_call_id,
                    tool_name,
                    ..
                } if *event_call_id == call_id => {
                    branch_id.get_or_insert(event.branch_id);
                    if turn_id.is_none() {
                        turn_id = event.turn_id;
                    }
                    event_tool_name.get_or_insert_with(|| tool_name.clone());
                }
                EventPayload::ToolExecutionFinished {
                    call_id: event_call_id,
                    tool_name,
                    ..
                } if *event_call_id == call_id => {
                    if requested_seq_id.is_none_or(|requested| {
                        event.seq_id.is_some_and(|completed| completed > requested)
                    }) {
                        branch_id.get_or_insert(event.branch_id);
                        if turn_id.is_none() {
                            turn_id = event.turn_id;
                        }
                        completed_seq_id = event.seq_id;
                        completed_at = Some(event.occurred_at);
                        event_tool_name.get_or_insert_with(|| tool_name.clone());
                    }
                }
                _ => {}
            }
        }

        let tool_name = tool_run
            .as_ref()
            .map(|run| run.tool_name.clone())
            .or_else(|| approval.as_ref().map(|approval| approval.tool_name.clone()))
            .or(event_tool_name);

        let Some(tool_name) = tool_name else {
            return Ok(None);
        };

        Ok(Some(SessionToolCallInspection {
            session_id,
            call_id,
            tool_name,
            branch_id,
            turn_id,
            requested_seq_id,
            completed_seq_id,
            requested_at,
            completed_at,
            approval_status: approval.as_ref().map(|approval| approval.status.clone()),
            approval_decision: approval
                .as_ref()
                .and_then(|approval| approval.decision.clone()),
            approval_request_snapshot: approval
                .as_ref()
                .and_then(|approval| approval.request_snapshot.clone()),
            approval_resolution: approval
                .as_ref()
                .and_then(|approval| approval.resolution.clone()),
            approval_updated_at: approval.as_ref().map(|approval| approval.updated_at),
            execution_status: tool_run.as_ref().map(|run| run.status.clone()),
            arguments: tool_run.as_ref().and_then(|run| run.arguments.clone()),
            result: tool_run.as_ref().and_then(|run| run.result.clone()),
        }))
    }

    pub fn branch_for_tool_call(
        &self,
        session_id: SessionId,
        call_id: &ToolCallId,
    ) -> Result<Option<BranchRecord>> {
        let branch_id = self
            .inspect_tool_call(session_id, call_id.clone())?
            .and_then(|inspection| inspection.branch_id);
        branch_id.map_or(Ok(None), |branch_id| {
            self.load_branch(session_id, branch_id)
        })
    }

    pub(super) fn resumable_tool_call(
        &self,
        session_id: SessionId,
        call_id: ToolCallId,
        tool_name: &str,
        kind: ResumableToolCallKind,
    ) -> Result<Option<ResumableToolCall>> {
        let Some(inspection) = self.inspect_tool_call(session_id, call_id.clone())? else {
            return Ok(None);
        };
        if inspection.tool_name != tool_name {
            return Ok(None);
        }

        let is_pending = match kind {
            ResumableToolCallKind::Approval => {
                inspection.approval_status.as_deref() == Some("pending")
            }
            ResumableToolCallKind::Input => {
                inspection.execution_status.as_deref() == Some("requested")
            }
        };
        if !is_pending || inspection.completed_seq_id.is_some() || inspection.result.is_some() {
            return Ok(None);
        }

        let session = self
            .load_session(session_id)?
            .ok_or_else(|| bt_core::BelltowerError::InvalidState("session not found".to_owned()))?;
        let Some(request_identity) = ({
            let store = self.store.lock().map_err(|_| {
                bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned())
            })?;
            match kind {
                ResumableToolCallKind::Approval => store
                    .load_approvals(session_id)?
                    .into_iter()
                    .find(|approval| {
                        approval.call_id == call_id
                            && approval.tool_name == tool_name
                            && approval.status == "pending"
                    })
                    .map(|approval| {
                        (
                            approval.branch_id,
                            approval.turn_id,
                            approval.requested_seq_id,
                        )
                    }),
                ResumableToolCallKind::Input => store
                    .load_tool_runs(session_id)?
                    .into_iter()
                    .find(|run| {
                        run.call_id == call_id
                            && run.tool_name == tool_name
                            && run.status == "requested"
                    })
                    .map(|run| (run.branch_id, run.turn_id, run.requested_seq_id)),
            }
        }) else {
            return Ok(None);
        };
        let branch_id = request_identity.0.ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "tool call `{call_id}` is missing canonical branch metadata"
            ))
        })?;
        let turn_id = request_identity.1.ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "tool call `{call_id}` is missing canonical turn metadata"
            ))
        })?;
        let settings_revision_id = self.settings_revision_for_turn(session_id, turn_id)?;
        let requested_seq_id = request_identity.2.ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "tool call `{call_id}` is missing canonical request sequence metadata"
            ))
        })?;
        let arguments = inspection.arguments.ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "tool call `{call_id}` is missing canonical arguments"
            ))
        })?;
        let branch = self.load_branch(session_id, branch_id)?.ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "branch `{branch_id}` not found for tool call `{call_id}`"
            ))
        })?;
        let session = self.session_for_settings_revision(&session, settings_revision_id)?;

        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let proposals = store.tool_batch_proposals(session_id, branch_id, &call_id)?;
        let (mut source_turn, mut source_seq) = (turn_id, requested_seq_id);
        let mut pending_batch = None;
        if let Some(first) = proposals.first() {
            source_turn = first.turn_id.ok_or_else(|| {
                bt_core::BelltowerError::InvalidState("tool batch has no source turn".into())
            })?;
            source_seq = first.seq_id.ok_or_else(|| {
                bt_core::BelltowerError::InvalidState("tool batch has no journal sequence".into())
            })?;
            let span_id = first.span_id;
            let mut messages = proposals
                .into_iter()
                .filter_map(|event| match event.payload {
                    EventPayload::MessageAppended { message } => Some(message),
                    _ => None,
                });
            messages
                .find(|message| {
                    message
                        .tool_call()
                        .is_some_and(|call| call.call_id == call_id.0)
                })
                .ok_or_else(|| {
                    bt_core::BelltowerError::InvalidState(
                        "pending call is missing from its proposal batch".into(),
                    )
                })?;
            let remaining: Vec<_> = messages.collect();
            if !remaining.is_empty() {
                pending_batch = Some(bt_agent::PendingToolBatch {
                    span_id,
                    messages: remaining,
                    file_versions: Default::default(),
                });
            }
        }
        let mut versions = bt_tools::FileVersions::default();
        if (tool_name == "write"
            || pending_batch.as_ref().is_some_and(|batch| {
                batch.messages.iter().any(|message| {
                    message
                        .tool_call()
                        .is_some_and(|call| call.tool_name == "write")
                })
            }))
            && let Some(boundary) =
                store.model_request_before(session_id, branch_id, source_turn, source_seq)?
        {
            let history = store.load_context_messages(session_id, branch_id)?;
            versions = bt_tools::FileVersions::from_messages(
                history
                    .iter()
                    .filter(|record| record.visible_seq_id.is_some_and(|seq| seq < boundary))
                    .map(|record| &record.message),
            );
        }
        let expected_file_hash = (tool_name == "write")
            .then(|| versions.for_write(&session.project_root, &arguments))
            .flatten();
        if let Some(batch) = &mut pending_batch {
            batch.file_versions = versions;
        }
        Ok(Some(ResumableToolCall {
            pending_batch,
            session,
            branch,
            turn_id,
            requested_seq_id,
            expected_file_hash,
            settings_revision_id,
            tool_call: ToolCall {
                tool_name: inspection.tool_name,
                call_id: call_id.to_string(),
                arguments,
            },
            approval_request_snapshot: inspection.approval_request_snapshot,
        }))
    }

    pub(super) fn pending_tool_call_context(
        &self,
        session_id: SessionId,
        call_id: &ToolCallId,
    ) -> Result<PendingToolCallContext> {
        let inspection = self
            .inspect_tool_call(session_id, call_id.clone())?
            .ok_or_else(|| {
                bt_core::BelltowerError::InvalidState(format!(
                    "pending tool call `{call_id}` is missing canonical inspection data"
                ))
            })?;
        let branch_id = inspection.branch_id.ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "pending tool call `{call_id}` is missing canonical branch metadata"
            ))
        })?;
        let turn_id = inspection.turn_id.ok_or_else(|| {
            bt_core::BelltowerError::InvalidState(format!(
                "pending tool call `{call_id}` is missing canonical turn metadata"
            ))
        })?;
        let settings_revision_id = self.settings_revision_for_turn(session_id, turn_id)?;

        Ok(PendingToolCallContext {
            branch_id,
            turn_id,
            settings_revision_id,
        })
    }

    pub fn resumable_approval_call(
        &self,
        session_id: SessionId,
        call_id: ToolCallId,
        tool_name: &str,
    ) -> Result<Option<ResumableToolCall>> {
        self.resumable_tool_call(
            session_id,
            call_id,
            tool_name,
            ResumableToolCallKind::Approval,
        )
    }

    pub fn resumable_input_call(
        &self,
        session_id: SessionId,
        call_id: ToolCallId,
    ) -> Result<Option<ResumableToolCall>> {
        self.resumable_tool_call(session_id, call_id, "ask", ResumableToolCallKind::Input)
    }

    pub fn current_plan(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<Option<PlanInspection>> {
        let projection = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_branch_plan(session_id, branch_id)?;
        Ok(projection.map(|plan| PlanInspection {
            session_id: plan.session_id,
            branch_id: plan.branch_id,
            items: plan.items,
            updated_at: plan.updated_at,
        }))
    }

    pub fn pending_approvals(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<PendingApprovalInspection>> {
        let approvals = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_controller_approvals(session_id)?;
        approvals
            .into_iter()
            .filter(|approval| approval.status == "pending")
            .map(|approval| {
                let context = self.pending_tool_call_context(session_id, &approval.call_id)?;
                Ok(PendingApprovalInspection {
                    call_id: approval.call_id,
                    tool_name: approval.tool_name,
                    branch_id: context.branch_id,
                    turn_id: context.turn_id,
                    settings_revision_id: context.settings_revision_id,
                    requested_at: approval.updated_at,
                    request_snapshot: approval.request_snapshot,
                })
            })
            .collect()
    }

    pub fn has_pending_approvals_on_branch(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<bool> {
        Ok(self
            .pending_approvals(session_id)?
            .into_iter()
            .any(|approval| approval.branch_id == branch_id))
    }

    pub fn pending_inputs(&self, session_id: SessionId) -> Result<Vec<PendingInputInspection>> {
        let tool_runs = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_controller_tool_runs(session_id)?;
        tool_runs
            .into_iter()
            .filter(|run| run.tool_name == "ask" && run.status == "requested")
            .filter_map(|run| {
                let prompt = run
                    .arguments
                    .as_ref()
                    .and_then(|arguments| arguments.get("question"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|prompt| !prompt.is_empty())?
                    .to_owned();
                let choices = run
                    .arguments
                    .as_ref()
                    .and_then(|arguments| arguments.get("choices"))
                    .and_then(serde_json::Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                Some((run.call_id, prompt, choices, run.updated_at))
            })
            .map(|(call_id, prompt, choices, requested_at)| {
                let context = self.pending_tool_call_context(session_id, &call_id)?;
                Ok(PendingInputInspection {
                    call_id,
                    prompt,
                    choices,
                    branch_id: context.branch_id,
                    turn_id: context.turn_id,
                    settings_revision_id: context.settings_revision_id,
                    requested_at,
                })
            })
            .collect()
    }

    /// Turn history is an indexed read of the `turn_projection` read model,
    /// maintained per appended event by the session store. Inspection
    /// surfaces must not replay the session event log; the only replay is
    /// the marker-gated rebuild during store migration.
    pub fn turn_history(&self, session_id: SessionId) -> Result<Vec<TurnInspection>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_turn_projections(session_id)
    }

    pub fn session_execution(
        &self,
        session_id: SessionId,
    ) -> Result<Option<SessionExecutionInspection>> {
        self.execution_inspection(session_id, None)
    }

    pub fn recent_session_execution(
        &self,
        session_id: SessionId,
        limit: usize,
    ) -> Result<Option<SessionExecutionInspection>> {
        self.execution_inspection(session_id, Some(limit))
    }

    fn execution_inspection(
        &self,
        session_id: SessionId,
        limit: Option<usize>,
    ) -> Result<Option<SessionExecutionInspection>> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let Some(session) = store.load_session(session_id)? else {
            return Ok(None);
        };
        let related_sessions = related_session_summaries(&store, &session)?;
        if let Some(limit) = limit {
            let mut window = store.load_execution_window(session_id, limit)?;
            drop(store);
            let (mut turns, _) = build_trace_turns(&window.events, window.charges);
            for turn in &mut turns {
                turn.context_manifests = window.manifests.remove(&turn.turn_id).unwrap_or_default();
            }
            return Ok(Some(SessionExecutionInspection {
                session_id,
                total_events: window.total_events,
                event_counts: window.event_counts,
                related_sessions,
                turns,
            }));
        }
        let events = store.load_all_events(session_id)?;
        let charges = store.inspection_call_charges(session_id)?;
        drop(store);
        let (mut turns, event_counts) = build_trace_turns(&events, charges);
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        for turn in &mut turns {
            turn.context_manifests = store
                .load_turn_context_manifests(session_id, turn.turn_id)?
                .into_iter()
                .map(|projection| projection.manifest)
                .collect();
        }

        Ok(Some(SessionExecutionInspection {
            session_id,
            total_events: events.len() as u32,
            event_counts,
            related_sessions,
            turns,
        }))
    }
}

fn related_session_summaries(
    store: &bt_session::SqliteSessionStore,
    session: &SessionRecord,
) -> Result<Vec<RelatedSessionSummary>> {
    let mut related_sessions = Vec::new();
    if let Some(parent_session_id) = session.parent_session_id
        && let Some(parent) = store.load_session(parent_session_id)?
    {
        related_sessions.push(RelatedSessionSummary {
            relation: SessionRelationKind::Parent,
            session_id: parent.session_id,
            display_name: parent.display_name,
            objective: parent.objective,
            status: parent.status,
            connection_id: parent.connection_id,
            model_id: parent.model_id,
            origin_branch_id: session.parent_branch_id,
            origin_turn_id: session.parent_turn_id,
            updated_at: parent.updated_at,
        });
    }

    related_sessions.extend(
        store
            .load_child_sessions(session.session_id)?
            .into_iter()
            .map(|child| RelatedSessionSummary {
                relation: SessionRelationKind::Child,
                session_id: child.session_id,
                display_name: child.display_name,
                objective: child.objective,
                status: child.status,
                connection_id: child.connection_id,
                model_id: child.model_id,
                origin_branch_id: child.parent_branch_id,
                origin_turn_id: child.parent_turn_id,
                updated_at: child.updated_at,
            }),
    );
    Ok(related_sessions)
}
