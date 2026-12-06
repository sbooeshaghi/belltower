// records.rs keeps one bounded runtime concern out of `runtime.rs`; cross-crate ownership remains unchanged.
use super::support::*;
use super::*;

impl BelltowerRuntime {
    pub fn rename_session(
        &self,
        id: SessionId,
        branch: bt_core::BranchId,
        name: &str,
    ) -> Result<()> {
        if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
            return Err(bt_core::BelltowerError::Protocol(
                "Use a chat name of 1 to 100 characters".into(),
            ));
        }
        let event =
            operator_command_event(id, branch, "rename".into(), name.into(), name.into(), true);
        self.append_event_with_store_mutation(event, |store, event| {
            store.rename_session_with_event(name, event)
        })?;
        Ok(())
    }

    pub fn set_chat_approval_auto(
        &self,
        id: SessionId,
        branch: bt_core::BranchId,
        participant: &bt_core::ParticipantName,
        enabled: bool,
    ) -> Result<()> {
        let mode = if enabled { "auto" } else { "prompt" };
        let event = operator_command_event(
            id,
            branch,
            "approval_mode".into(),
            format!("approval_mode {mode}"),
            format!("{participant} set tool approvals to {mode} for this chat."),
            true,
        );
        self.append_event_with_store_mutation(event, |store, event| {
            let seq = store.save_chat_auto_approval(enabled, event)?;
            self.approval_evaluator
                .set_auto_approval(id, enabled, false);
            Ok(seq)
        })?;
        Ok(())
    }

    pub fn record_operator_command(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        command_type: String,
        raw_input: String,
        output: String,
        success: bool,
    ) -> Result<i64> {
        self.append_event(operator_command_event(
            session_id,
            branch_id,
            command_type,
            raw_input,
            output,
            success,
        ))
    }

    pub fn append_message(
        &self,
        session: &SessionRecord,
        branch: &BranchRecord,
        role: Role,
        text: impl Into<String>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(role, text),
            },
        );
        self.append_event(event)
    }

    pub fn append_raw_message(
        &self,
        session: &SessionRecord,
        branch: &BranchRecord,
        message: Message,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended { message },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    /// Appends all non-tool result messages only if the exact turn still owns
    /// the session and no canonical cancellation has won serialization.
    /// Returns `true` when cancellation won and no messages were appended.
    pub(crate) fn append_turn_result_messages_unless_cancelled(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        messages: Vec<Message>,
    ) -> Result<bool> {
        let events = messages
            .into_iter()
            .map(|message| {
                apply_turn_id(
                    EventEnvelope::new(
                        session_id,
                        branch_id,
                        SpanKind::Agent,
                        EventPayload::MessageAppended { message },
                    ),
                    Some(turn_id),
                )
            })
            .collect::<Vec<_>>();
        if events.is_empty() {
            return self.is_cancelled(session_id);
        }
        self.ensure_session_started_for(session_id, branch_id)?;
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        if store
            .load_session_control(session_id)?
            .is_some_and(|control| control.cancel_requested)
        {
            return Ok(true);
        }
        let commit = store.commit_live_events(events, Some((session_id, branch_id, turn_id)))?;
        self.publish_commit(&store, commit);
        Ok(false)
    }

    pub fn record_session_spawn_requested(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        child_session_id: SessionId,
        objective: String,
        connection_id: String,
        model_id: Option<String>,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Chain,
            EventPayload::SessionSpawnRequested {
                child_session_id,
                objective,
                connection_id,
                model_id,
            },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    pub fn record_session_spawned(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        child_session_id: SessionId,
        child_branch_id: bt_core::BranchId,
        objective: String,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Chain,
            EventPayload::SessionSpawned {
                child_session_id,
                child_branch_id,
                objective,
            },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    pub fn record_session_handoff(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        parent_session_id: SessionId,
        parent_branch_id: bt_core::BranchId,
        parent_turn_id: Option<TurnId>,
        objective: String,
        summary: String,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Chain,
            EventPayload::SessionHandoffRecorded {
                parent_session_id,
                parent_branch_id,
                parent_turn_id,
                objective,
                summary,
            },
        );
        self.append_event(event)
    }

    pub fn record_approval(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        call_id: ToolCallId,
        tool_name: String,
        decision: ApprovalDecision,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let call_id_for_state = call_id.clone();
        let decision_for_state = decision.clone();
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Tool,
            EventPayload::ToolApprovalResolved {
                call_id,
                tool_name,
                request_fingerprint: None,
                resolution: None,
                decision,
            },
        );
        let event = apply_turn_id(event, turn_id);
        let seq_id = self.append_optional_active_turn_event(event, turn_id)?;
        self.approvals
            .record_call(session_id, call_id_for_state, decision_for_state)?;
        Ok(seq_id)
    }

    pub fn record_approval_for_request(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        request: &ApprovalRequest,
        decision: ApprovalDecision,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let decision_for_state = decision.clone();
        let (seq_id, _) =
            self.persist_approval_for_request(session_id, branch_id, request, decision, turn_id)?;
        self.approvals
            .record_for_request(request, decision_for_state)?;
        Ok(seq_id)
    }

    pub(crate) fn record_evaluated_approval_for_request(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        request: &ApprovalRequest,
        decision: ApprovalDecision,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let decision_for_state = decision.clone();
        let (seq_id, request_fingerprint) =
            self.persist_approval_for_request(session_id, branch_id, request, decision, turn_id)?;
        self.approvals.seed_reusable_decision(
            request.session_id,
            request_fingerprint,
            decision_for_state,
        )?;
        Ok(seq_id)
    }

    fn persist_approval_for_request(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        request: &ApprovalRequest,
        decision: ApprovalDecision,
        turn_id: Option<TurnId>,
    ) -> Result<(i64, String)> {
        let request_fingerprint = approval_request_fingerprint(request);
        let resolution = bt_core::ApprovalResolution {
            request_fingerprint: request_fingerprint.clone(),
            decision: decision.clone(),
        };
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Tool,
            EventPayload::ToolApprovalResolved {
                call_id: request.call_id.clone(),
                tool_name: request.tool_name.clone(),
                request_fingerprint: Some(request_fingerprint.clone()),
                resolution: Some(resolution),
                decision,
            },
        );
        let event = apply_turn_id(event, turn_id);
        let seq_id = match turn_id {
            Some(turn_id) => self
                .append_active_turn_events(session_id, branch_id, turn_id, vec![event])?
                .into_iter()
                .next()
                .expect("one approval resolution event"),
            None => self.append_event(event)?,
        };
        Ok((seq_id, request_fingerprint))
    }

    pub fn record_approval_requested(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        call_id: ToolCallId,
        tool_name: String,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Tool,
            EventPayload::ToolApprovalRequested {
                call_id,
                tool_name,
                snapshot: None,
            },
        );
        let event = apply_turn_id(event, turn_id);
        match turn_id {
            Some(turn_id) => Ok(self
                .append_active_turn_events(session_id, branch_id, turn_id, vec![event])?
                .into_iter()
                .next()
                .expect("one approval request event")),
            None => self.append_event(event),
        }
    }

    pub fn record_approval_requested_for_request(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        request: &ApprovalRequest,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Tool,
            EventPayload::ToolApprovalRequested {
                call_id: request.call_id.clone(),
                tool_name: request.tool_name.clone(),
                snapshot: Some(request.snapshot(
                    bt_core::ToolOperationInitiator::Agent,
                    "agent_turn",
                    None,
                    None,
                )),
            },
        );
        let event = apply_turn_id(event, turn_id);
        match turn_id {
            Some(turn_id) => Ok(self
                .append_active_turn_events(session_id, branch_id, turn_id, vec![event])?
                .into_iter()
                .next()
                .expect("one approval request event")),
            None => self.append_event(event),
        }
    }

    pub fn record_tool_call_requested(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        call_id: ToolCallId,
        tool_name: String,
        arguments: serde_json::Value,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        self.record_tool_call_requested_with_context(
            session_id,
            branch_id,
            call_id,
            tool_name,
            arguments,
            bt_core::ToolOperationContext::default(),
            turn_id,
        )
    }

    pub fn record_tool_call_requested_with_context(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        call_id: ToolCallId,
        tool_name: String,
        arguments: serde_json::Value,
        operation: bt_core::ToolOperationContext,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let events = vec![
            apply_turn_id(
                EventEnvelope::new(
                    session_id,
                    branch_id,
                    SpanKind::Tool,
                    EventPayload::ToolOperationRecorded {
                        call_id: call_id.clone(),
                        tool_name: tool_name.clone(),
                        operation,
                    },
                ),
                turn_id,
            ),
            apply_turn_id(
                EventEnvelope::new(
                    session_id,
                    branch_id,
                    SpanKind::Tool,
                    EventPayload::ToolCallRequested {
                        call_id,
                        tool_name,
                        arguments,
                    },
                ),
                turn_id,
            ),
        ];
        self.append_optional_active_turn_events(session_id, branch_id, turn_id, events)
            .map(|seq_ids| {
                *seq_ids
                    .last()
                    .expect("tool request transition contains a request event")
            })
    }

    pub fn record_tool_operation(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        call_id: ToolCallId,
        tool_name: String,
        operation: bt_core::ToolOperationContext,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Tool,
            EventPayload::ToolOperationRecorded {
                call_id,
                tool_name,
                operation,
            },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    pub fn record_tool_execution(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        result: ToolResultEnvelope,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Tool,
            EventPayload::ToolExecutionFinished {
                call_id: result.call_id.clone(),
                tool_name: result.tool_name.clone(),
                result,
            },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    pub fn record_plan_updated(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        items: Vec<PlanItem>,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Chain,
            EventPayload::PlanUpdated { items },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    pub fn record_context_compacted(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        report: &ContextCompactionReport,
        turn_id: Option<TurnId>,
    ) -> Result<(i64, bt_core::EventId)> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Chain,
            EventPayload::ContextCompacted {
                compaction_id: report.compaction_id,
                window_number: report.window_number,
                previous_compaction_id: report.previous_compaction_id,
                first_compaction_id: report.first_compaction_id,
                trigger: report.trigger,
                phase: report.phase,
                status: report.status,
                reason: report.reason.clone(),
                provider: report.provider.clone(),
                model: report.model.clone(),
                context_boundary_seq_id: report.context_boundary_seq_id,
                summary_message_id: report.summary_message_id,
                first_kept_message_id: report.first_kept_message_id,
                first_kept_branch_id: report.first_kept_branch_id,
                first_kept_seq_id: report.first_kept_seq_id,
                latency_ms: report.latency_ms,
                summary: report.summary.clone(),
                messages_before: report.messages_before,
                messages_after: report.messages_after,
                tokens_before: report.tokens_before,
                tokens_after: report.tokens_after,
                files_read: report.files_read.clone(),
                files_modified: report.files_modified.clone(),
            },
        );
        let event = apply_turn_id(event, turn_id);
        let event_id = event.event_id;
        self.append_optional_active_turn_event(event, turn_id)
            .map(|seq_id| (seq_id, event_id))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn append_raw_chunk(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: Option<TurnId>,
        provider: &str,
        stream_name: &str,
        llm_call_ordinal: Option<u32>,
        content: &[u8],
    ) -> Result<i64> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .append_raw_chunk(
                session_id,
                branch_id,
                turn_id,
                llm_call_ordinal,
                None,
                provider,
                stream_name,
                content,
            )
    }

    pub fn record_billing_receipt(
        &self,
        request: &bt_core::PendingReceipt,
        receipt: serde_json::Value,
    ) -> Result<()> {
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        if let Some((event, seq)) = store.settle_billing_receipt(request, &receipt)? {
            self.publish_committed_event(&store, event, seq);
        }
        Ok(())
    }

    pub fn record_raw_chunk(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        provider: String,
        stream: String,
        llm_call_ordinal: Option<u32>,
        content: &[u8],
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let preview_event = apply_turn_id(
            EventEnvelope::new(
                session_id,
                branch_id,
                SpanKind::Llm,
                EventPayload::RawChunkPersisted {
                    provider: provider.clone(),
                    chunk_index: 0,
                    stream: stream.clone(),
                    llm_call_ordinal,
                },
            ),
            turn_id,
        );
        self.ensure_session_started(&preview_event)?;
        self.take_store_append_fault_for_test()?;

        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let (chunk_index, event, seq_id) = store.append_raw_chunk_with_event(
            session_id,
            branch_id,
            turn_id,
            llm_call_ordinal,
            &provider,
            &stream,
            content,
            |chunk_index| {
                Ok(apply_turn_id(
                    EventEnvelope::new(
                        session_id,
                        branch_id,
                        SpanKind::Llm,
                        EventPayload::RawChunkPersisted {
                            provider: provider.clone(),
                            chunk_index,
                            stream: stream.clone(),
                            llm_call_ordinal,
                        },
                    ),
                    turn_id,
                ))
            },
        )?;
        self.publish_committed_event(&store, event, seq_id);
        Ok(chunk_index)
    }

    /// Records one live streamed completion delta: the raw provider chunk
    /// (when present), its `raw.chunk` event, and the `completion.chunk`
    /// event commit in a single store transaction, then broadcast in order.
    /// Live streaming previously paid two lock/transaction cycles per delta.
    pub fn record_live_completion_chunk(
        &self,
        session: &bt_core::SessionRecord,
        branch: &bt_core::BranchRecord,
        connection: &bt_core::ConnectionDescriptor,
        turn_id: TurnId,
        chunk: &bt_core::CompletionChunk,
    ) -> Result<()> {
        let session_id = session.session_id;
        let branch_id = branch.branch_id;
        let provider = connection.provider.clone();
        let llm_call_ordinal = chunk.llm_call_ordinal;
        let raw_content = chunk.raw.as_ref().map(serde_json::to_vec).transpose()?;
        let probe_event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Llm,
            EventPayload::CompletionChunk {
                llm_call_ordinal,
                deltas: Vec::new(),
                raw_chunk_index: None,
            },
        );
        self.ensure_session_started(&probe_event)?;
        self.take_store_append_fault_for_test()?;

        // Keep the writer lock through publication, as for messages and other event batches.
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let (_, events) = store.append_live_completion_chunk(
            session_id,
            branch_id,
            Some(turn_id),
            llm_call_ordinal,
            &provider,
            "completion",
            raw_content.as_deref(),
            |chunk_index| {
                Ok(apply_turn_id(
                    EventEnvelope::new(
                        session_id,
                        branch_id,
                        SpanKind::Llm,
                        EventPayload::RawChunkPersisted {
                            provider: provider.clone(),
                            chunk_index,
                            stream: "completion".to_owned(),
                            llm_call_ordinal,
                        },
                    ),
                    Some(turn_id),
                ))
            },
            |raw_chunk_index| {
                Ok(apply_turn_id(
                    EventEnvelope::new(
                        session_id,
                        branch_id,
                        SpanKind::Llm,
                        EventPayload::CompletionChunk {
                            llm_call_ordinal,
                            deltas: chunk.deltas.clone(),
                            raw_chunk_index,
                        },
                    ),
                    Some(turn_id),
                ))
            },
        )?;

        for event in events {
            self.publish_sequenced_event(&store, event);
        }
        Ok(())
    }

    pub fn record_completion_chunk(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        llm_call_ordinal: Option<u32>,
        deltas: Vec<CompletionDelta>,
        raw_chunk_index: Option<i64>,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Llm,
            EventPayload::CompletionChunk {
                llm_call_ordinal,
                deltas,
                raw_chunk_index,
            },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    pub fn record_raw_chunk_persisted(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        provider: String,
        chunk_index: i64,
        stream: String,
        llm_call_ordinal: Option<u32>,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Llm,
            EventPayload::RawChunkPersisted {
                provider,
                chunk_index,
                stream,
                llm_call_ordinal,
            },
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    pub fn record_completion_requested(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        llm_call_ordinal: u32,
        provider: String,
        model: String,
        message_count: u32,
        turn_id: TurnId,
    ) -> Result<i64> {
        let event = completion_request_event(
            session_id,
            branch_id,
            turn_id,
            llm_call_ordinal,
            provider,
            model,
            message_count,
        );
        match self.try_admit_provider_request(&event)? {
            bt_session::CompletionAdmission::Admitted(seq) => Ok(seq),
            bt_session::CompletionAdmission::Cancelled => {
                Err(bt_core::BelltowerError::InvalidState(
                    "turn was cancelled before provider dispatch".into(),
                ))
            }
            bt_session::CompletionAdmission::Busy => Err(bt_core::BelltowerError::InvalidState(
                "shared spend limit has a request in flight".into(),
            )),
            bt_session::CompletionAdmission::Exhausted(scope) => Err(
                bt_core::BelltowerError::Protocol(format!("budget exhausted in session {scope}")),
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn admit_provider_request(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        llm_call_ordinal: u32,
        provider: String,
        model: String,
        message_count: u32,
    ) -> Result<bool> {
        let event = completion_request_event(
            session_id,
            branch_id,
            turn_id,
            llm_call_ordinal,
            provider,
            model,
            message_count,
        );
        let mut updates = self.subscribe();
        loop {
            match self.try_admit_provider_request(&event)? {
                bt_session::CompletionAdmission::Admitted(_) => return Ok(true),
                bt_session::CompletionAdmission::Exhausted(_)
                | bt_session::CompletionAdmission::Cancelled => return Ok(false),
                bt_session::CompletionAdmission::Busy => {}
            }
            // Subscribe before checking to close the lost-wakeup window. Chunk
            // traffic cannot release a request slot.
            loop {
                match updates.recv().await {
                    Ok(event)
                        if matches!(
                            event.payload,
                            EventPayload::CompletionFinished { .. }
                                | EventPayload::TurnFinished { .. }
                                | EventPayload::BudgetConfigured { .. }
                        ) =>
                    {
                        break;
                    }
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(bt_core::BelltowerError::InvalidState(
                            "journal event stream closed".into(),
                        ));
                    }
                }
            }
        }
    }

    fn try_admit_provider_request(
        &self,
        event: &EventEnvelope,
    ) -> Result<bt_session::CompletionAdmission> {
        self.ensure_session_started(event)?;
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?;
        let result = store.admit_completion(event)?;
        if let bt_session::CompletionAdmission::Admitted(seq) = result {
            self.publish_committed_event(&store, event.clone(), seq);
        }
        Ok(result)
    }

    pub fn record_context_manifest(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        manifest: bt_core::ContextManifest,
    ) -> Result<i64> {
        let turn_id = manifest.turn_id;
        let provider = manifest.provider.clone();
        let model = manifest.model.clone();
        let settings_revision_id = manifest.settings_revision_id;
        let connection_id = manifest
            .request
            .as_ref()
            .and_then(|request| request["connection_id"].as_str())
            .map(str::to_owned);
        let rate = connection_id
            .as_deref()
            .and_then(|id| {
                self.config
                    .billing_rates
                    .iter()
                    .find(|rate| rate.connection.0 == id && rate.model == manifest.model)
            })
            .cloned();
        let mut event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Llm,
            EventPayload::TurnContextManifestRecorded { manifest },
        )
        .with_turn_id(turn_id)
        .with_attribute(
            bt_core::oi_attrs::LLM_PROVIDER,
            serde_json::Value::String(provider),
        )
        .with_attribute(
            bt_core::oi_attrs::LLM_MODEL_NAME,
            serde_json::Value::String(model),
        )
        .with_attribute(
            "settings.revision_id",
            serde_json::Value::Number(settings_revision_id.into()),
        );
        if let Some(id) = &connection_id {
            event = event.with_attribute(bt_core::BILLING_CONNECTION_ATTRIBUTE, id.as_str().into());
        }
        if let Some(rate) = rate {
            event =
                event.with_attribute(bt_core::BILLING_RATE_ATTRIBUTE, serde_json::to_value(rate)?);
        }
        self.append_optional_active_turn_event(event, Some(turn_id))
    }

    pub fn record_completion_finished(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        summary: CompletionSummary,
        llm_call_ordinal: u32,
        turn_id: TurnId,
    ) -> Result<i64> {
        let CompletionSummary {
            reported_cost_usd,
            serving_provider,
            provider,
            model,
            finish_reason,
            usage,
            cost,
            latency_ms,
        } = summary;
        let reported_cost_usd = reported_cost_usd.filter(|usd| usd.is_finite() && *usd >= 0.0);
        let rated = if reported_cost_usd.is_none() {
            self.store
                .lock()
                .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
                .billing_rate(session_id, turn_id, llm_call_ordinal)?
                .and_then(|rate| rate.charge(&usage))
        } else {
            None
        };
        let cost = match (reported_cost_usd, rated, cost) {
            (Some(_), _, _) | (_, Some(_), _) => None,
            (_, _, Some(estimate)) => Some(estimate),
            _ => completion_cost_breakdown(&provider, &model, &usage)?,
        };
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Llm,
            EventPayload::CompletionFinished {
                serving_provider,
                llm_call_ordinal,
                provider,
                model,
                usage,
                cost,
                finish_reason: format!("{finish_reason:?}"),
                latency_ms,
            },
        );
        let event = match reported_cost_usd {
            Some(usd) => event.with_attribute(bt_core::oi_attrs::LLM_COST_TOTAL, usd.into()),
            None => event,
        };
        let event = if let Some(usd) = rated {
            event.with_attribute(bt_core::BILLING_RATED_USD_ATTRIBUTE, usd.to_string().into())
        } else {
            event
        };
        self.append_optional_active_turn_event(event.with_turn_id(turn_id), Some(turn_id))
    }

    pub fn record_session_error(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        error: &bt_core::BelltowerError,
        turn_id: Option<TurnId>,
        span_kind: SpanKind,
    ) -> Result<i64> {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            span_kind,
            EventPayload::SessionError {
                class: error.class(),
                code: error.code().to_owned(),
                message: error.to_string(),
                retryable: error.retryable(),
            },
        )
        .with_attribute(
            "error.class",
            serde_json::Value::String(error.class().to_string()),
        )
        .with_attribute(
            "error.code",
            serde_json::Value::String(error.code().to_owned()),
        )
        .with_attribute(
            "error.retryable",
            serde_json::Value::Bool(error.retryable()),
        );
        let event = apply_turn_id(event, turn_id);
        self.append_optional_active_turn_event(event, turn_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_turn_started(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        provider: String,
        model: String,
        message_count: u32,
        settings_revision_id: u64,
        source: TurnStartSource,
        resumed_from_call_id: Option<ToolCallId>,
    ) -> Result<i64> {
        let event = self.turn_started_event(
            session_id,
            branch_id,
            turn_id,
            provider,
            model,
            message_count,
            settings_revision_id,
            source,
            resumed_from_call_id,
        );
        self.append_event(event)
    }

    pub fn record_turn_instruction_provenance(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        provenance: bt_core::TurnInstructionProvenance,
        observed_model: Option<serde_json::Value>,
    ) -> Result<i64> {
        let turn_id = provenance.turn_id;
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Agent,
            EventPayload::TurnInstructionProvenanceRecorded {
                provenance: provenance.clone(),
            },
        )
        .with_turn_id(turn_id)
        .with_attribute(
            bt_core::oi_attrs::LLM_PROVIDER,
            serde_json::Value::String(provenance.provider),
        )
        .with_attribute(
            bt_core::oi_attrs::LLM_MODEL_NAME,
            serde_json::Value::String(provenance.model),
        )
        .with_attribute(
            "settings.revision_id",
            serde_json::Value::Number(provenance.settings_revision_id.into()),
        );
        let event = match observed_model {
            Some(value) => event.with_attribute("belltower.model.observed", value),
            None => event,
        };
        self.append_optional_active_turn_event(event, Some(turn_id))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_turn_finished(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        provider: String,
        model: String,
        status: String,
        finish_reason: Option<String>,
        latency_ms: u64,
    ) -> Result<i64> {
        self.append_event(self.turn_finished_event(
            session_id,
            branch_id,
            turn_id,
            provider,
            model,
            status,
            finish_reason,
            latency_ms,
        ))
    }

    pub(super) fn turn_finished_event(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        provider: String,
        model: String,
        status: String,
        finish_reason: Option<String>,
        latency_ms: u64,
    ) -> EventEnvelope {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Agent,
            EventPayload::TurnFinished {
                turn_id,
                provider: provider.clone(),
                model: model.clone(),
                status: status.clone(),
                finish_reason: finish_reason.clone(),
                latency_ms,
            },
        )
        .with_turn_id(turn_id)
        .with_attribute(
            bt_core::oi_attrs::LLM_PROVIDER,
            serde_json::Value::String(provider),
        )
        .with_attribute(
            bt_core::oi_attrs::LLM_MODEL_NAME,
            serde_json::Value::String(model),
        )
        .with_attribute("turn.status", serde_json::Value::String(status));
        if let Some(finish_reason) = finish_reason {
            event.with_attribute(
                "turn.finish_reason",
                serde_json::Value::String(finish_reason),
            )
        } else {
            event
        }
    }

    pub(super) fn turn_started_event(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        provider: String,
        model: String,
        message_count: u32,
        settings_revision_id: u64,
        source: TurnStartSource,
        resumed_from_call_id: Option<ToolCallId>,
    ) -> EventEnvelope {
        EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Agent,
            EventPayload::TurnStarted {
                turn_id,
                provider: provider.clone(),
                model: model.clone(),
                message_count,
                settings_revision_id,
                source,
                resumed_from_call_id,
            },
        )
        .with_turn_id(turn_id)
        .with_attribute(
            bt_core::oi_attrs::LLM_PROVIDER,
            serde_json::Value::String(provider),
        )
        .with_attribute(
            bt_core::oi_attrs::LLM_MODEL_NAME,
            serde_json::Value::String(model),
        )
    }

    pub(super) fn append_event(&self, event: EventEnvelope) -> Result<i64> {
        self.append_events(vec![event]).map(|seqs| seqs[0])
    }

    fn append_optional_active_turn_event(
        &self,
        event: EventEnvelope,
        turn_id: Option<TurnId>,
    ) -> Result<i64> {
        let session_id = event.session_id;
        let branch_id = event.branch_id;
        self.append_optional_active_turn_events(session_id, branch_id, turn_id, vec![event])
            .map(|seq_ids| {
                *seq_ids
                    .first()
                    .expect("single-event transition returns one sequence id")
            })
    }

    fn append_optional_active_turn_events(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: Option<TurnId>,
        events: Vec<EventEnvelope>,
    ) -> Result<Vec<i64>> {
        match turn_id {
            Some(turn_id) => self.append_active_turn_events(session_id, branch_id, turn_id, events),
            None => self.append_events(events),
        }
    }

    pub(super) fn append_event_with_store_mutation<F>(
        &self,
        event: EventEnvelope,
        commit: F,
    ) -> Result<i64>
    where
        F: FnOnce(&mut SqliteSessionStore, &EventEnvelope) -> Result<i64>,
    {
        if !matches!(&event.payload, EventPayload::SessionStarted { .. }) {
            self.ensure_session_started(&event)?;
        }
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let seq_id = commit(&mut store, &event)?;
        self.publish_committed_event(&store, event, seq_id);
        Ok(seq_id)
    }

    pub(super) fn publish_committed_event(
        &self,
        writer: &std::sync::MutexGuard<'_, SqliteSessionStore>,
        mut event: EventEnvelope,
        seq_id: i64,
    ) {
        event.seq_id = Some(seq_id);
        self.publish_sequenced_event(writer, event);
    }

    // Requiring the writer guard keeps concurrent commits and notifications in the same order.
    fn publish_sequenced_event(
        &self,
        _writer: &std::sync::MutexGuard<'_, SqliteSessionStore>,
        event: EventEnvelope,
    ) {
        bt_otel::mirror_event(&event);
        let _ = self.event_bus.send(event);
    }

    pub(super) fn append_events(&self, events: Vec<EventEnvelope>) -> Result<Vec<i64>> {
        for event in &events {
            if !matches!(&event.payload, EventPayload::SessionStarted { .. }) {
                self.ensure_session_started(event)?;
            }
        }
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let commit = store.commit_live_events(events, None)?;
        Ok(self.publish_commit(&store, commit))
    }

    pub(super) fn publish_commit(
        &self,
        store: &std::sync::MutexGuard<'_, SqliteSessionStore>,
        commit: bt_session::JournalCommit,
    ) -> Vec<i64> {
        for (event, seq) in commit.events {
            self.publish_committed_event(store, event, seq);
        }
        commit.seq_ids
    }

    pub(super) fn append_active_turn_events(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        turn_id: TurnId,
        events: Vec<EventEnvelope>,
    ) -> Result<Vec<i64>> {
        for event in &events {
            self.ensure_session_started(event)?;
        }
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let commit = store.commit_live_events(events, Some((session_id, branch_id, turn_id)))?;
        Ok(self.publish_commit(&store, commit))
    }

    pub(super) fn commit_turn_admission(
        &self,
        session_id: SessionId,
        expected_settings_revision_id: u64,
        cancel_clear_event: EventEnvelope,
        started_events: Vec<EventEnvelope>,
        queued_events: Vec<EventEnvelope>,
    ) -> Result<SessionTurnAdmission> {
        if let Some(event) = started_events.first().or_else(|| queued_events.first()) {
            self.ensure_session_started(event)?;
        }
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let mut outcome = store.admit_turn_or_queue(
            session_id,
            expected_settings_revision_id,
            &cancel_clear_event,
            &started_events,
            &queued_events,
        )?;
        match &mut outcome {
            SessionTurnAdmission::Started { commit }
            | SessionTurnAdmission::Queued { commit, .. } => {
                for (event, seq) in commit.events.drain(..) {
                    self.publish_committed_event(&store, event, seq);
                }
            }
            SessionTurnAdmission::RetryWithSettings { .. }
            | SessionTurnAdmission::BudgetExhausted => {}
        }
        Ok(outcome)
    }

    pub(super) fn commit_queued_continuation(
        &self,
        session_id: SessionId,
        queue_event_id: bt_core::EventId,
        events: Vec<EventEnvelope>,
    ) -> Result<ContinuationClaim> {
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let outcome = store.claim_queued_continuation(session_id, queue_event_id, &events)?;
        if let ContinuationClaim::Claimed { seq_ids } = &outcome {
            for (event, seq_id) in events.into_iter().zip(seq_ids.iter().copied()) {
                self.publish_committed_event(&store, event, seq_id);
            }
        }
        Ok(outcome)
    }

    pub(super) fn commit_steer_continuation(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        steer_event_ids: &[bt_core::EventId],
        events: Vec<EventEnvelope>,
    ) -> Result<ContinuationClaim> {
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let outcome =
            store.claim_steer_continuation(session_id, branch_id, steer_event_ids, &events)?;
        if let ContinuationClaim::Claimed { seq_ids } = &outcome {
            for (event, seq_id) in events.into_iter().zip(seq_ids.iter().copied()) {
                self.publish_committed_event(&store, event, seq_id);
            }
        }
        Ok(outcome)
    }

    pub(super) fn commit_resumed_continuation(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        call_id: &ToolCallId,
        tool_name: &str,
        expected_turn_id: TurnId,
        expected_request_seq_id: i64,
        settings_revision_id: u64,
        kind: bt_session::ResumedContinuationKind,
        events: Vec<EventEnvelope>,
    ) -> Result<ContinuationClaim> {
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let outcome = store.claim_resumed_continuation(
            session_id,
            branch_id,
            call_id,
            tool_name,
            expected_turn_id,
            expected_request_seq_id,
            settings_revision_id,
            kind,
            &events,
        )?;
        if let ContinuationClaim::Claimed { seq_ids } = &outcome {
            if kind == bt_session::ResumedContinuationKind::ApprovalForChat {
                self.approval_evaluator
                    .set_auto_approval(session_id, true, false);
            }
            for (event, seq_id) in events.into_iter().zip(seq_ids.iter().copied()) {
                self.publish_committed_event(&store, event, seq_id);
            }
        }
        Ok(outcome)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Injects a one-shot storage failure for cross-crate invariant tests.
    ///
    /// This is feature-gated so production runtime construction cannot
    /// accidentally bypass the concrete SQLite store path.
    pub fn inject_next_store_append_error_for_test(&self, message: impl Into<String>) {
        *self
            .store_append_fault
            .lock()
            .expect("store append fault lock") =
            Some((0, bt_core::BelltowerError::Storage(message.into())));
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Injects a one-shot storage failure after `successful_writes` guarded
    /// runtime commits. This pins ordering across multi-commit transitions.
    pub fn inject_store_append_error_after_successes_for_test(
        &self,
        successful_writes: usize,
        message: impl Into<String>,
    ) {
        *self
            .store_append_fault
            .lock()
            .expect("store append fault lock") = Some((
            successful_writes,
            bt_core::BelltowerError::Storage(message.into()),
        ));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn take_store_append_fault_for_test(&self) -> Result<()> {
        let mut fault = self
            .store_append_fault
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("fault lock poisoned".to_owned()))?;
        match fault.as_mut() {
            Some((remaining, _)) if *remaining > 0 => {
                *remaining -= 1;
                Ok(())
            }
            Some(_) => {
                let (_, error) = fault.take().expect("fault exists");
                Err(error)
            }
            None => Ok(()),
        }
    }

    #[cfg(not(any(test, feature = "test-support")))]
    pub(super) fn take_store_append_fault_for_test(&self) -> Result<()> {
        Ok(())
    }

    fn ensure_session_started(&self, event: &EventEnvelope) -> Result<()> {
        self.ensure_session_started_for(event.session_id, event.branch_id)
    }

    pub(super) fn ensure_session_started_for(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<()> {
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        if !store.session_has_events(session_id)? {
            let session = store.load_session(session_id)?.ok_or_else(|| {
                bt_core::BelltowerError::InvalidState("session not found".to_owned())
            })?;
            let mut started_event = EventEnvelope::new(
                session.session_id,
                branch_id,
                SpanKind::Session,
                EventPayload::SessionStarted {
                    project_root: session.project_root.to_string(),
                    connection_id: session.connection_id.to_string(),
                },
            );
            self.record_workspace(&mut started_event);
            let seq = store.append_event(&started_event)?;
            self.publish_committed_event(&store, started_event, seq);
        }
        Ok(())
    }
}

pub(super) fn operator_command_event(
    session_id: SessionId,
    branch_id: bt_core::BranchId,
    command_type: String,
    raw_input: String,
    output: String,
    success: bool,
) -> EventEnvelope {
    EventEnvelope::new(
        session_id,
        branch_id,
        SpanKind::Agent,
        EventPayload::OperatorCommandRecorded {
            command_type,
            raw_input: raw_input.clone(),
            output: output.clone(),
            success,
        },
    )
    .with_attribute(
        bt_core::oi_attrs::INPUT_VALUE,
        serde_json::Value::String(raw_input),
    )
    .with_attribute(
        bt_core::oi_attrs::OUTPUT_VALUE,
        serde_json::Value::String(output),
    )
}

fn completion_request_event(
    session_id: SessionId,
    branch_id: BranchId,
    turn_id: TurnId,
    llm_call_ordinal: u32,
    provider: String,
    model: String,
    message_count: u32,
) -> EventEnvelope {
    EventEnvelope::new(
        session_id,
        branch_id,
        SpanKind::Llm,
        EventPayload::CompletionRequested {
            llm_call_ordinal,
            provider,
            model,
            message_count,
        },
    )
    .with_turn_id(turn_id)
}
