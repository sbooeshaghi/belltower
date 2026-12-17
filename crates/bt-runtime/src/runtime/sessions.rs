// sessions.rs keeps one bounded runtime concern out of `runtime.rs`; cross-crate ownership remains unchanged.
use super::support::*;
use super::*;

impl BelltowerRuntime {
    pub(super) fn record_workspace(&self, event: &mut EventEnvelope) {
        let target = match self.workspace.container_id() {
            Some(id) => serde_json::json!({"backend":"docker","container_id":id}),
            None if self.workspace.model_only() => serde_json::json!({"backend":"model-only"}),
            None => serde_json::json!({"backend":"local"}),
        };
        event
            .attributes
            .insert("belltower.workspace".into(), target);
    }

    pub fn reserve_private_chat(
        &self,
        request_id: &str,
        input: &[u8],
    ) -> Result<Option<SessionId>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .reserve_private_chat(request_id, input)
    }

    pub fn create_session(
        &self,
        project_root: Utf8PathBuf,
        connection_id: ConnectionId,
        model_id: Option<String>,
        tool_mode: SessionToolMode,
        display_name: Option<String>,
        objective: Option<String>,
    ) -> Result<(SessionRecord, BranchRecord)> {
        self.create_session_with_execution(
            project_root,
            connection_id,
            model_id,
            tool_mode,
            display_name,
            objective,
            None,
        )
    }

    pub fn create_session_with_execution(
        &self,
        project_root: Utf8PathBuf,
        connection_id: ConnectionId,
        model_id: Option<String>,
        tool_mode: SessionToolMode,
        display_name: Option<String>,
        objective: Option<String>,
        execution: Option<bt_core::SessionExecutionConfig>,
    ) -> Result<(SessionRecord, BranchRecord)> {
        self.create_session_configured(
            SessionId::new(),
            project_root,
            connection_id,
            model_id,
            tool_mode,
            display_name,
            objective,
            execution,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_session_configured(
        &self,
        session_id: SessionId,
        project_root: Utf8PathBuf,
        connection_id: ConnectionId,
        model_id: Option<String>,
        tool_mode: SessionToolMode,
        display_name: Option<String>,
        objective: Option<String>,
        execution: Option<bt_core::SessionExecutionConfig>,
        budget: Option<BudgetConfig>,
    ) -> Result<(SessionRecord, BranchRecord)> {
        let project_root = if self.workspace.model_only() {
            Utf8PathBuf::from("/no-files")
        } else if self.workspace.container_id().is_some() {
            bt_workspace::container_project(&project_root)?
        } else {
            project_root
        };
        if let Some(options) = &execution {
            let connection = self
                .connection(&connection_id)
                .ok_or_else(|| bt_core::BelltowerError::Config("connection not found".into()))?;
            options.validate_model(
                &connection,
                model_id.as_deref().unwrap_or(&connection.default_model),
            )?;
        }
        self.configured_connection(&connection_id)?;

        let session = SessionRecord {
            provider_endpoint: None,
            session_id,
            project_root: project_root.clone(),
            connection_id: connection_id.clone(),
            model_id,
            tool_mode,
            settings_revision_id: default_settings_revision_id(),
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            status: SessionStatus::Active,
            display_name,
            objective,
            parent_session_id: None,
            parent_branch_id: None,
            parent_turn_id: None,
        };
        let branch = BranchRecord {
            branch_id: bt_core::BranchId::new(),
            session_id: session.session_id,
            parent_branch_id: None,
            parent_event_id: None,
            head_event_id: None,
            summary: None,
            created_at: time::OffsetDateTime::now_utc(),
            is_default: true,
        };

        let mut events =
            if budget.is_some() || execution.is_some() || self.workspace.container_id().is_some() {
                let mut event = EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Session,
                    EventPayload::SessionStarted {
                        project_root: session.project_root.to_string(),
                        connection_id: session.connection_id.to_string(),
                    },
                );
                self.record_workspace(&mut event);
                if let Some(execution) = execution {
                    event.attributes.insert(
                        bt_core::SESSION_EXECUTION_ATTRIBUTE.into(),
                        serde_json::to_value(execution)?,
                    );
                }
                vec![event]
            } else {
                vec![]
            };
        if let Some(budget) = budget {
            let (config, cancellation) =
                initial_budget_events(session.session_id, branch.branch_id, budget)?;
            events.push(config);
            events.extend(cancellation);
        }
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        let seq_ids = store.create_session_with_events(&session, &branch, &events)?;
        for (event, seq_id) in events.into_iter().zip(seq_ids) {
            self.publish_committed_event(&store, event, seq_id);
        }

        Ok((session, branch))
    }

    pub fn configure_session_budget(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        budget: BudgetConfig,
    ) -> Result<i64> {
        let configuration = budget_configuration_event(session_id, branch_id, budget)?;
        self.ensure_session_started_for(session_id, branch_id)?;
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let committed = store.commit_budget_configuration(&configuration)?;
        self.publish_committed_event(&store, configuration, committed.configuration_seq_id);
        if let Some((cancellation, seq_id)) = committed.cancellation {
            self.publish_committed_event(&store, cancellation, seq_id);
        }
        for (event, seq) in committed.cleared {
            self.publish_committed_event(&store, event, seq);
        }
        for (id, active) in self
            .active_cancellations
            .lock()
            .map_err(|_| {
                bt_core::BelltowerError::InvalidState("active cancellation lock poisoned".into())
            })?
            .iter()
        {
            active.signal.set_deadline(
                store
                    .budget_scopes(*id)?
                    .iter()
                    .filter_map(|scope| scope.deadline)
                    .min(),
            );
        }
        drop(store);
        Ok(committed.configuration_seq_id)
    }

    pub fn session_budget(&self, session_id: SessionId) -> Result<Option<SessionBudgetProjection>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_session_budget(session_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn checkpoint_session_budget(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
    ) -> Result<BudgetEnforcementOutcome> {
        self.checkpoint_session_budget_at(
            session_id,
            branch_id,
            turn_id,
            Some(time::OffsetDateTime::now_utc()),
        )
    }

    pub fn record_active_turn_finished(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        provider: String,
        model: String,
        status: String,
        finish_reason: Option<String>,
        latency_ms: u64,
    ) -> Result<BudgetEnforcementOutcome> {
        Ok(self
            .record_active_turn_finished_with_cancel_precedence(
                session_id,
                branch_id,
                turn_id,
                provider,
                model,
                status,
                finish_reason,
                latency_ms,
            )?
            .budget)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_active_turn_finished_with_cancel_precedence(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        provider: String,
        model: String,
        status: String,
        finish_reason: Option<String>,
        latency_ms: u64,
    ) -> Result<ActiveTurnFinishOutcome> {
        self.commit_active_turn_terminal_events(
            session_id,
            branch_id,
            turn_id,
            time::OffsetDateTime::now_utc(),
            vec![self.turn_finished_event(
                session_id,
                branch_id,
                turn_id,
                provider,
                model,
                status,
                finish_reason,
                latency_ms,
            )],
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    fn checkpoint_session_budget_at(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        terminal_at: Option<time::OffsetDateTime>,
    ) -> Result<BudgetEnforcementOutcome> {
        let Some((checkpoint, cancellation)) =
            self.budget_checkpoint_transition_at(session_id, branch_id, turn_id, terminal_at)?
        else {
            return Ok(BudgetEnforcementOutcome::NotConfigured);
        };
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let committed = store.commit_budget_checkpoint(&checkpoint, &cancellation)?;
        self.publish_committed_event(&store, checkpoint, committed.checkpoint_seq_id);
        if let Some(seq_id) = committed.cancellation_seq_id {
            self.publish_committed_event(&store, cancellation, seq_id);
        }
        drop(store);

        if committed.exhausted {
            Ok(BudgetEnforcementOutcome::Exhausted)
        } else {
            Ok(BudgetEnforcementOutcome::WithinBudget)
        }
    }

    pub(super) fn commit_active_turn_terminal_events(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        terminal_at: time::OffsetDateTime,
        terminal_events: Vec<EventEnvelope>,
    ) -> Result<ActiveTurnFinishOutcome> {
        let Some((checkpoint, cancellation)) = self.budget_checkpoint_transition_at(
            session_id,
            branch_id,
            turn_id,
            Some(terminal_at),
        )?
        else {
            self.ensure_session_started_for(session_id, branch_id)?;
            self.take_store_append_fault_for_test()?;
            let mut store = self.store.lock().map_err(|_| {
                bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned())
            })?;
            let mut terminal_events = terminal_events;
            let scope = store
                .budget_scopes(session_id)?
                .into_iter()
                .find(|scope| scope.exhausted(terminal_at));
            if let Some(scope) = &scope {
                terminal_events.insert(
                    0,
                    EventEnvelope::new(
                        session_id,
                        branch_id,
                        SpanKind::Agent,
                        EventPayload::SessionCancelled {
                            reason: "budget_exhausted".into(),
                        },
                    )
                    .with_turn_id(turn_id)
                    .with_attribute(
                        "belltower.budget.scope",
                        serde_json::json!(scope.session_id),
                    ),
                );
            }
            let cancelled = prepare_terminal_events(&store, session_id, &mut terminal_events)?;
            let commit = store.commit_turn_terminal_transition(
                session_id,
                branch_id,
                turn_id,
                &terminal_events,
            )?;
            self.publish_commit(&store, commit);
            drop(store);
            return Ok(ActiveTurnFinishOutcome {
                budget: if scope.is_some() {
                    BudgetEnforcementOutcome::Exhausted
                } else {
                    BudgetEnforcementOutcome::NotConfigured
                },
                cancelled,
            });
        };
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let mut terminal_events = terminal_events;
        let cancelled = prepare_terminal_events(&store, session_id, &mut terminal_events)?;
        let mut cancellation = cancellation;
        let scope = store
            .budget_scopes(session_id)?
            .into_iter()
            .find(|scope| scope.exhausted(terminal_at));
        cancellation.attributes.insert(
            "belltower.budget.scope".into(),
            serde_json::json!(scope.map_or(session_id, |scope| scope.session_id)),
        );
        let committed = store.commit_budget_terminal_transition(
            &checkpoint,
            &cancellation,
            &terminal_events,
        )?;
        self.publish_committed_event(&store, checkpoint, committed.checkpoint_seq_id);
        if let Some(seq_id) = committed.cancellation_seq_id {
            self.publish_committed_event(&store, cancellation, seq_id);
        }
        self.publish_commit(&store, committed.terminal);
        drop(store);

        if committed.exhausted {
            Ok(ActiveTurnFinishOutcome {
                budget: BudgetEnforcementOutcome::Exhausted,
                cancelled,
            })
        } else {
            Ok(ActiveTurnFinishOutcome {
                budget: BudgetEnforcementOutcome::WithinBudget,
                cancelled,
            })
        }
    }

    fn budget_checkpoint_transition_at(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        terminal_at: Option<time::OffsetDateTime>,
    ) -> Result<Option<(EventEnvelope, EventEnvelope)>> {
        let Some(projection) = self.session_budget(session_id)? else {
            return Ok(None);
        };
        let turn_budget = self.turn_budget_window(session_id, turn_id, &projection, terminal_at)?;
        let elapsed_delta =
            rounded_elapsed_seconds(turn_budget.anchor_time, turn_budget.finished_at);
        let tokens_used = turn_budget.base_tokens_used + turn_budget.delta_usage.total_tokens;
        let turns_used = turn_budget.base_turns_used + u32::from(!turn_budget.already_checkpointed);
        let elapsed_seconds = turn_budget.base_elapsed_seconds + elapsed_delta;
        let cost_used_usd = if turn_budget.delta_cost_is_unknown {
            None
        } else {
            merge_cost_totals(
                turn_budget.base_cost_used_usd,
                turn_budget.delta_cost_used_usd,
            )
        };
        Ok(Some((
            EventEnvelope::new(
                session_id,
                branch_id,
                SpanKind::Agent,
                EventPayload::BudgetCheckpoint {
                    tokens_used,
                    turns_used,
                    elapsed_seconds,
                    cost_used_usd,
                },
            )
            .with_turn_id(turn_id),
            EventEnvelope::new(
                session_id,
                branch_id,
                SpanKind::Agent,
                EventPayload::SessionCancelled {
                    reason: "budget_exhausted".to_owned(),
                },
            ),
        )))
    }

    pub fn spawn_child_session(
        &self,
        parent_session_id: SessionId,
        parent_branch_id: bt_core::BranchId,
        parent_turn_id: Option<TurnId>,
        objective: String,
        display_name: Option<String>,
        connection_id: Option<ConnectionId>,
        model_id: Option<String>,
    ) -> Result<(SessionRecord, BranchRecord)> {
        let (session, branch, _) = self.spawn_child_session_configured(
            parent_session_id,
            parent_branch_id,
            parent_turn_id,
            objective,
            ChildSessionOptions {
                display_name,
                connection_id,
                model_id,
                ..Default::default()
            },
            SpawnActor::Runtime,
        )?;
        Ok((session, branch))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_child_session_with_initial_objective(
        &self,
        parent_session_id: SessionId,
        parent_branch_id: bt_core::BranchId,
        parent_turn_id: Option<TurnId>,
        objective: String,
        display_name: Option<String>,
        connection_id: Option<ConnectionId>,
        model_id: Option<String>,
    ) -> Result<(SessionRecord, BranchRecord, RelatedSessionMessageReceipt)> {
        let (session, branch, receipt) = self.spawn_child_session_configured(
            parent_session_id,
            parent_branch_id,
            parent_turn_id,
            objective,
            ChildSessionOptions {
                display_name,
                connection_id,
                model_id,
                dispatch: true,
                ..Default::default()
            },
            SpawnActor::AgentTool {
                session_id: parent_session_id,
            },
        )?;
        Ok((
            session,
            branch,
            receipt.expect("initial objective requested"),
        ))
    }

    pub fn spawn_child_session_configured(
        &self,
        parent_session_id: SessionId,
        parent_branch_id: bt_core::BranchId,
        parent_turn_id: Option<TurnId>,
        objective: String,
        options: ChildSessionOptions,
        actor: SpawnActor,
    ) -> Result<(
        SessionRecord,
        BranchRecord,
        Option<RelatedSessionMessageReceipt>,
    )> {
        self.validate_subagent_spawn(parent_session_id, options.max_descendants)?;
        let objective = objective.trim().to_owned();
        if objective.is_empty() {
            return Err(bt_core::BelltowerError::Protocol(
                "spawn objective cannot be empty".to_owned(),
            ));
        }

        let parent_session = self
            .load_session(parent_session_id)?
            .ok_or_else(|| bt_core::BelltowerError::InvalidState("session not found".to_owned()))?;
        let parent_branch = self
            .load_branch(parent_session_id, parent_branch_id)?
            .ok_or_else(|| bt_core::BelltowerError::InvalidState("branch not found".to_owned()))?;

        let mut turns = self
            .events_of_kind(parent_session_id, "turn.started", Some(parent_branch_id))?
            .into_iter()
            .filter_map(|event| match event.payload {
                EventPayload::TurnStarted {
                    turn_id,
                    settings_revision_id,
                    model,
                    ..
                } => Some((turn_id, settings_revision_id, model)),
                _ => None,
            });
        let origin = match parent_turn_id {
            Some(id) => Some(turns.find(|(turn, ..)| *turn == id).ok_or_else(|| {
                bt_core::BelltowerError::InvalidState(
                    "parent turn does not belong to the selected branch".to_owned(),
                )
            })?),
            None => turns.next_back(),
        };
        let origin_turn_id = origin.as_ref().map(|(id, ..)| *id);
        let parent_session = match (&actor, origin) {
            (SpawnActor::AgentTool { .. }, Some((_, revision, model))) => {
                let mut admitted = self.session_for_settings_revision(&parent_session, revision)?;
                admitted.model_id.get_or_insert(model);
                admitted
            }
            _ => parent_session,
        };

        let child_connection_id = options
            .connection_id
            .unwrap_or_else(|| parent_session.connection_id.clone());
        let child_model_id = if let Some(model_id) = options.model_id {
            Some(model_id)
        } else if child_connection_id == parent_session.connection_id {
            parent_session.model_id.clone()
        } else {
            None
        };
        self.configured_connection(&child_connection_id)?;
        if let Some(options) = &options.execution {
            let connection = self
                .connection(&child_connection_id)
                .expect("validated connection");
            options.validate_model(
                &connection,
                child_model_id
                    .as_deref()
                    .unwrap_or(&connection.default_model),
            )?;
        }

        let child_session = SessionRecord {
            provider_endpoint: if child_connection_id == parent_session.connection_id
                && child_model_id == parent_session.model_id
            {
                parent_session.provider_endpoint.clone()
            } else {
                None
            },
            session_id: SessionId::new(),
            project_root: parent_session.project_root.clone(),
            connection_id: child_connection_id.clone(),
            model_id: child_model_id.clone(),
            tool_mode: parent_session.tool_mode,
            settings_revision_id: default_settings_revision_id(),
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            status: SessionStatus::Active,
            display_name: options.display_name,
            objective: Some(objective.clone()),
            parent_session_id: Some(parent_session.session_id),
            parent_branch_id: Some(parent_branch.branch_id),
            parent_turn_id: origin_turn_id,
        };
        let child_branch = BranchRecord {
            branch_id: bt_core::BranchId::new(),
            session_id: child_session.session_id,
            parent_branch_id: None,
            parent_event_id: None,
            head_event_id: None,
            summary: None,
            created_at: time::OffsetDateTime::now_utc(),
            is_default: true,
        };

        self.ensure_session_started_for(parent_session.session_id, parent_branch.branch_id)?;
        let spawn_requested = apply_turn_id(
            EventEnvelope::new(
                parent_session.session_id,
                parent_branch.branch_id,
                SpanKind::Chain,
                EventPayload::SessionSpawnRequested {
                    child_session_id: child_session.session_id,
                    objective: objective.clone(),
                    connection_id: child_connection_id.to_string(),
                    model_id: child_model_id.clone(),
                },
            ),
            origin_turn_id,
        );
        let mut child_started = EventEnvelope::new(
            child_session.session_id,
            child_branch.branch_id,
            SpanKind::Session,
            EventPayload::SessionStarted {
                project_root: child_session.project_root.to_string(),
                connection_id: child_connection_id.to_string(),
            },
        );
        self.record_workspace(&mut child_started);
        if options.auto_approval {
            child_started
                .attributes
                .insert("belltower.spawn.auto_approval".into(), true.into());
        }
        if let Some(limit) = options.max_descendants {
            child_started.attributes.insert(
                bt_core::SPAWN_MAX_DESCENDANTS_ATTRIBUTE.into(),
                limit.into(),
            );
        }
        if let Some(execution) = options.execution {
            child_started.attributes.insert(
                bt_core::SESSION_EXECUTION_ATTRIBUTE.into(),
                serde_json::to_value(execution)?,
            );
        }
        let child_handoff = EventEnvelope::new(
            child_session.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::SessionHandoffRecorded {
                parent_session_id: parent_session.session_id,
                parent_branch_id: parent_branch.branch_id,
                parent_turn_id: origin_turn_id,
                objective: objective.clone(),
                summary: objective.clone(),
            },
        );
        let spawn_completed = apply_turn_id(
            EventEnvelope::new(
                parent_session.session_id,
                parent_branch.branch_id,
                SpanKind::Chain,
                EventPayload::SessionSpawned {
                    child_session_id: child_session.session_id,
                    child_branch_id: child_branch.branch_id,
                    objective: objective.clone(),
                },
            ),
            origin_turn_id,
        );

        self.take_store_append_fault_for_test()?;
        let mut events = vec![
            spawn_requested.with_attribute("belltower.spawn.actor", serde_json::to_value(&actor)?),
            child_started,
            child_handoff,
            spawn_completed.with_attribute("belltower.spawn.actor", serde_json::to_value(actor)?),
        ];
        let initial_message = options
            .dispatch
            .then(|| {
                Self::related_session_message_events(
                    parent_session.session_id,
                    parent_branch.branch_id,
                    origin_turn_id,
                    child_session.session_id,
                    child_branch.branch_id,
                    RelatedSessionMessageKind::Instruction,
                    RelatedSessionDeliveryMode::Wake,
                    None,
                    objective.clone(),
                    Vec::new(),
                )
            })
            .transpose()?;
        if let Some((_, sent, received)) = &initial_message {
            events.push(sent.clone());
            events.push(received.clone());
        }
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let configuration = options
            .budget
            .map(|budget| {
                initial_budget_events(child_session.session_id, child_branch.branch_id, budget)
            })
            .transpose()?;
        let seq_ids = store.commit_child_session_spawn_transition(
            &child_session,
            &child_branch,
            &events[0],
            &events[1],
            &events[2],
            &events[3],
            initial_message
                .as_ref()
                .map(|(_, sent, received)| (sent, received)),
            configuration
                .as_ref()
                .map(|(config, cancel)| (config, cancel.as_ref())),
        )?;
        // A wake cannot claim this child until its committed policy is installed.
        if options.auto_approval {
            self.set_session_approval_auto(child_session.session_id, true);
        }
        if let Some((configuration, cancellation)) = configuration {
            events.push(configuration);
            events.extend(cancellation);
        }
        let receipt =
            initial_message.map(|(message, sent, received)| RelatedSessionMessageReceipt {
                message_id: message.message_id,
                sent_event_id: sent.event_id,
                sent_seq_id: seq_ids[4],
                received_event_id: received.event_id,
                received_seq_id: seq_ids[5],
                status: RelatedSessionMessageStatus::Pending,
            });
        for (event, seq_id) in events.into_iter().zip(seq_ids) {
            self.publish_committed_event(&store, event, seq_id);
        }

        Ok((child_session, child_branch, receipt))
    }

    pub fn update_session_settings(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        connection_id: Option<ConnectionId>,
        model_id: Option<Option<String>>,
        tool_mode: Option<SessionToolMode>,
        route: impl Into<bt_core::SessionRouteSelection>,
    ) -> Result<SessionRecord> {
        let route = route.into();
        let current = self
            .load_session(session_id)?
            .ok_or_else(|| bt_core::BelltowerError::InvalidState("session not found".to_owned()))?;
        let target_connection_id = connection_id.clone().unwrap_or(current.connection_id);
        let connection = self.configured_connection(&target_connection_id)?;
        if connection_id.is_some() || model_id.is_some() {
            let target_model = model_id
                .as_ref()
                .unwrap_or(&current.model_id)
                .as_deref()
                .unwrap_or(&connection.default_model);
            self.session_execution_config(session_id)?
                .validate_model(&connection, target_model)?;
        }
        let connection_id = if let Some(tag) = &route.provider_endpoint {
            if model_id
                .as_ref()
                .and_then(Option::as_deref)
                .is_none_or(|id| id.trim().is_empty())
            {
                return Err(bt_core::BelltowerError::Protocol(
                    "a provider endpoint requires a model ID".into(),
                ));
            }
            bt_core::model_capability::validate_provider_endpoint(&connection.provider, tag)?;
            Some(target_connection_id)
        } else {
            connection_id
        };
        self.ensure_session_started_for(session_id, branch_id)?;
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let committed = store.commit_session_settings_update(
            session_id,
            branch_id,
            connection_id,
            model_id,
            tool_mode,
            route,
        )?;
        self.publish_committed_event(&store, committed.event, committed.seq_id);
        Ok(committed.session)
    }

    pub(super) fn configured_connection(
        &self,
        connection_id: &ConnectionId,
    ) -> Result<bt_core::ConnectionDescriptor> {
        self.connection(connection_id).ok_or_else(|| {
            // Callers are often models guessing an id; naming the valid
            // options makes a wrong guess self-correcting.
            let mut configured = self
                .connections()
                .into_iter()
                .map(|connection| connection.id.to_string())
                .collect::<Vec<_>>();
            configured.sort();
            bt_core::BelltowerError::Config(format!(
                "connection `{connection_id}` is not configured (configured connections: {})",
                configured.join(", ")
            ))
        })
    }

    pub fn create_branch(
        &self,
        session_id: SessionId,
        from_branch_id: bt_core::BranchId,
        from_event_id: Option<bt_core::EventId>,
        activate: bool,
        summary: Option<bt_context::BranchSummary>,
    ) -> Result<BranchRecord> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let source_branch = store
            .load_branch(session_id, from_branch_id)?
            .ok_or_else(|| {
                bt_core::BelltowerError::InvalidState("source branch not found".to_owned())
            })?;
        let parent_event_id = if let Some(event_id) = from_event_id {
            let event = store.load_event(session_id, event_id)?.ok_or_else(|| {
                bt_core::BelltowerError::NotFound(format!("fork event {event_id}"))
            })?;
            if event.branch_id != source_branch.branch_id {
                return Err(bt_core::BelltowerError::InvalidState(format!(
                    "fork event {event_id} belongs to branch {}, not source branch {}",
                    event.branch_id, source_branch.branch_id
                )));
            }
            Some(event_id)
        } else {
            source_branch.head_event_id
        };
        drop(store);

        let (summary, files_read, files_modified) = summary
            .map(|s| (Some(s.summary), s.files_read, s.files_modified))
            .unwrap_or_default();
        let branch = BranchRecord {
            branch_id: bt_core::BranchId::new(),
            session_id,
            parent_branch_id: Some(source_branch.branch_id),
            parent_event_id,
            head_event_id: None,
            summary,
            created_at: time::OffsetDateTime::now_utc(),
            is_default: false,
        };

        let event = EventEnvelope::new(
            session_id,
            branch.branch_id,
            SpanKind::Chain,
            EventPayload::BranchCreated {
                parent_branch_id: branch.parent_branch_id,
                parent_event_id: branch.parent_event_id,
            },
        );
        self.ensure_session_started_for(session_id, from_branch_id)?;
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        for (event, seq) in
            store.fork_branch(&branch, event, activate, files_read, files_modified)?
        {
            self.publish_committed_event(&store, event, seq);
        }

        store
            .load_branch(session_id, branch.branch_id)?
            .ok_or_else(|| bt_core::BelltowerError::InvalidState("committed branch missing".into()))
    }

    pub fn activate_branch(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
    ) -> Result<()> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Chain,
            EventPayload::BranchActivated { branch_id },
        );
        self.append_event_with_store_mutation(event, |store, event| {
            store.set_default_branch_with_event(session_id, branch_id, event)
        })?;
        Ok(())
    }

    pub fn record_branch_summary(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        summary: String,
        files_read: Vec<String>,
        files_modified: Vec<String>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Chain,
            EventPayload::BranchSummarized {
                branch_id,
                summary,
                files_read,
                files_modified,
            },
        );
        self.append_event(event)
    }
}

fn initial_budget_events(
    session_id: SessionId,
    branch_id: BranchId,
    budget: BudgetConfig,
) -> Result<(EventEnvelope, Option<EventEnvelope>)> {
    let exhausted = budget.is_exhausted(0, 0, 0, Some(0.0));
    let config = budget_configuration_event(session_id, branch_id, budget)?;
    let cancel = exhausted.then(|| {
        EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Agent,
            EventPayload::SessionCancelled {
                reason: "budget_exhausted".into(),
            },
        )
        .with_attribute("belltower.budget.scope", serde_json::json!(session_id))
    });
    Ok((config, cancel))
}

fn budget_configuration_event(
    session_id: SessionId,
    branch_id: BranchId,
    budget: BudgetConfig,
) -> Result<EventEnvelope> {
    budget.validate()?;
    Ok(EventEnvelope::new(
        session_id,
        branch_id,
        SpanKind::Agent,
        EventPayload::BudgetConfigured { budget },
    ))
}

fn prepare_terminal_events(
    store: &SqliteSessionStore,
    session_id: SessionId,
    events: &mut Vec<EventEnvelope>,
) -> Result<bool> {
    let cancelled = apply_cancel_precedence(store, session_id, events)?;
    if let Some(finish) = events.last()
        && let EventPayload::TurnFinished {
            turn_id, status, ..
        } = &finish.payload
        && matches!(status.as_str(), "cancelled" | "failed")
    {
        let branch = finish.branch_id;
        let turn = *turn_id;
        let skipped = store
            .unstarted_batch_calls(session_id, branch, turn)?
            .into_iter()
            .flat_map(|call| {
                let result = ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: ToolCallId::new(call.call_id),
                    tool_name: call.tool_name,
                    is_error: true,
                    duration_ms: None,
                    output: serde_json::json!({"error": {
                        "code": "tool_not_started",
                        "message": "The turn stopped before this tool ran."
                    }}),
                };
                let mut terminal = super::control_plane::tool_terminal_events(
                    session_id,
                    branch,
                    turn,
                    result.clone(),
                    tool_result_message(result),
                );
                terminal[0]
                    .attributes
                    .insert(bt_core::TOOL_NOT_STARTED_ATTRIBUTE.into(), true.into());
                terminal
            });
        let before_finish = events.len() - 1;
        events.splice(before_finish..before_finish, skipped);
    }
    Ok(cancelled)
}

fn apply_cancel_precedence(
    store: &SqliteSessionStore,
    session_id: SessionId,
    terminal_events: &mut [EventEnvelope],
) -> Result<bool> {
    let cancelled = store
        .load_session_control(session_id)?
        .is_some_and(|control| control.cancel_requested);
    if !cancelled {
        return Ok(false);
    }
    let Some(finish) = terminal_events.last_mut() else {
        return Ok(false);
    };
    let EventPayload::TurnFinished {
        status,
        finish_reason,
        ..
    } = &mut finish.payload
    else {
        return Ok(false);
    };
    *status = "cancelled".to_owned();
    *finish_reason = Some("Cancelled".to_owned());
    finish.attributes.insert(
        "turn.status".to_owned(),
        serde_json::Value::String("cancelled".to_owned()),
    );
    finish.attributes.insert(
        "turn.finish_reason".to_owned(),
        serde_json::Value::String("Cancelled".to_owned()),
    );
    Ok(true)
}

impl BelltowerRuntime {
    pub fn execution_for_settings(
        &self,
        session: &SessionRecord,
    ) -> Result<bt_core::SessionExecutionConfig> {
        let mut execution = self.session_execution_config(session.session_id)?;
        if execution.reasoning_effort.is_none() {
            execution.reasoning_effort = self
                .store
                .lock()
                .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
                .reasoning_at_revision(session.session_id, session.settings_revision_id)?;
        }
        Ok(execution)
    }

    pub fn set_reasoning_effort(
        &self,
        session: &SessionRecord,
        branch: bt_core::BranchId,
        revision: u64,
        effort: Option<bt_core::ThinkingEffort>,
    ) -> Result<SessionRecord> {
        let mut execution = self.session_execution_config(session.session_id)?;
        if execution.reasoning_effort.is_some() {
            return Err(bt_core::BelltowerError::InvalidState(
                "The launch configuration pins this chat’s reasoning level.".into(),
            ));
        }
        let (connection, model) =
            self.resolve_model(&session.connection_id, session.model_id.as_deref())?;
        execution.reasoning_effort = effort;
        execution.validate_model(&connection, &model)?;
        if revision != session.settings_revision_id {
            return Err(bt_core::BelltowerError::InvalidState(
                "Chat settings changed. Choose the reasoning level again.".into(),
            ));
        }
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        let committed =
            store.commit_reasoning_effort(session.session_id, branch, revision, effort)?;
        self.publish_committed_event(&store, committed.event, committed.seq_id);
        Ok(committed.session)
    }

    pub fn session_execution_config(
        &self,
        session_id: SessionId,
    ) -> Result<bt_core::SessionExecutionConfig> {
        let store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        let events = store.load_events_of_kind(session_id, "session.started", None)?;
        events
            .iter()
            .find_map(|e| e.attributes.get(bt_core::SESSION_EXECUTION_ATTRIBUTE))
            .map(|value| serde_json::from_value(value.clone()).map_err(Into::into))
            .unwrap_or_else(|| Ok(Default::default()))
    }
}
