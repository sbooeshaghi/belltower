use super::*;
use crate::TurnRunStopReason;

fn is_claimed_receipt(record: &RelatedSessionMessageRecord) -> bool {
    record.direction == RelatedSessionMessageDirection::Received
        && record.status == RelatedSessionMessageStatus::Claimed
}

impl BelltowerRuntime {
    pub fn remaining_descendants(&self, session_id: SessionId) -> Result<u32> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .remaining_descendants(session_id)
    }

    pub(super) fn validate_subagent_spawn(
        &self,
        parent_session_id: SessionId,
        max_descendants: Option<u32>,
    ) -> Result<()> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .check_subagent_spawn(parent_session_id, max_descendants)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_related_session_message(
        &self,
        source_session_id: SessionId,
        source_branch_id: BranchId,
        caused_by_turn_id: Option<TurnId>,
        destination_session_id: SessionId,
        destination_branch_id: BranchId,
        kind: RelatedSessionMessageKind,
        delivery_mode: RelatedSessionDeliveryMode,
        in_reply_to: Option<RelatedSessionMessageId>,
        text: String,
        artifact_refs: Vec<bt_core::ArtifactRef>,
    ) -> Result<RelatedSessionMessageReceipt> {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(bt_core::BelltowerError::Protocol(
                "related-session message cannot be empty".to_owned(),
            ));
        }
        let reply_turn = caused_by_turn_id.filter(|_| {
            matches!(
                kind,
                RelatedSessionMessageKind::Result
                    | RelatedSessionMessageKind::Error
                    | RelatedSessionMessageKind::Answer
            )
        });
        let reply_to = self.resolve_related_session_reply(
            source_session_id,
            source_branch_id,
            destination_session_id,
            destination_branch_id,
            in_reply_to,
            reply_turn.map(|turn| (turn, kind)),
        )?;
        let settling_turn = reply_turn.filter(|_| {
            reply_to.as_ref().is_some_and(|record| {
                is_claimed_receipt(record) && record.message.accepts_terminal_reply(kind)
            })
        });
        let in_reply_to = reply_to.map(|record| record.message.message_id);
        let delivery_mode = if settling_turn.is_some() {
            RelatedSessionDeliveryMode::Wake
        } else {
            delivery_mode
        };
        let (message, sent, received) = Self::related_session_message_events(
            source_session_id,
            source_branch_id,
            caused_by_turn_id,
            destination_session_id,
            destination_branch_id,
            kind,
            delivery_mode,
            in_reply_to,
            text,
            artifact_refs,
        )?;

        if let (Some(turn), Some(obligation)) = (settling_turn, in_reply_to) {
            return Ok(self
                .commit_terminal_reply(obligation, turn, kind, sent, received)?
                .reply);
        }
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let receipt = store.commit_related_session_message(&sent, &received)?;
        if receipt.message_id == message.message_id {
            self.publish_committed_event(&store, sent, receipt.sent_seq_id);
            self.publish_committed_event(&store, received, receipt.received_seq_id);
        }
        Ok(receipt)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn related_session_message_events(
        source_session_id: SessionId,
        source_branch_id: BranchId,
        caused_by_turn_id: Option<TurnId>,
        destination_session_id: SessionId,
        destination_branch_id: BranchId,
        kind: RelatedSessionMessageKind,
        delivery_mode: RelatedSessionDeliveryMode,
        in_reply_to: Option<RelatedSessionMessageId>,
        text: String,
        artifact_refs: Vec<bt_core::ArtifactRef>,
    ) -> Result<(RelatedSessionMessage, EventEnvelope, EventEnvelope)> {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(bt_core::BelltowerError::Protocol(
                "related-session message cannot be empty".to_owned(),
            ));
        }
        let message = RelatedSessionMessage {
            message_id: RelatedSessionMessageId::new(),
            context_message_id: bt_core::MessageId::new(),
            source_session_id,
            source_branch_id,
            caused_by_turn_id,
            destination_session_id,
            destination_branch_id,
            kind,
            delivery_mode,
            in_reply_to,
            text,
            artifact_refs,
            created_at: time::OffsetDateTime::now_utc(),
        };
        let sent_event_id = bt_core::EventId::new();
        let received_event_id = bt_core::EventId::new();
        let mut sent = EventEnvelope::new(
            source_session_id,
            source_branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageRecorded {
                direction: RelatedSessionMessageDirection::Sent,
                counterpart_event_id: received_event_id,
                message: message.clone(),
            },
        );
        sent.event_id = sent_event_id;
        if let Some(turn_id) = caused_by_turn_id {
            sent = sent.with_turn_id(turn_id);
        }
        let mut received = EventEnvelope::new(
            destination_session_id,
            destination_branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageRecorded {
                direction: RelatedSessionMessageDirection::Received,
                counterpart_event_id: sent_event_id,
                message: message.clone(),
            },
        );
        received.event_id = received_event_id;

        Ok((message, sent, received))
    }

    pub fn related_session_messages(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<RelatedSessionMessageRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_related_session_messages(session_id)
    }

    fn controller_mailbox(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<RelatedSessionMessageRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
            .load_controller_related_session_messages(session_id)
    }

    /// Resolve the message being answered without changing the addressed session or branch.
    fn resolve_related_session_reply(
        &self,
        source_session_id: SessionId,
        source_branch_id: BranchId,
        destination_session_id: SessionId,
        requested_destination_branch_id: BranchId,
        in_reply_to: Option<RelatedSessionMessageId>,
        reply_turn: Option<(TurnId, RelatedSessionMessageKind)>,
    ) -> Result<Option<RelatedSessionMessageRecord>> {
        let reply = match (in_reply_to, reply_turn) {
            (Some(reply_id), _) => {
                let original = self
                    .controller_mailbox(source_session_id)?
                    .into_iter()
                    .find(|record| {
                        record.direction == RelatedSessionMessageDirection::Received
                            && record.message.message_id == reply_id
                    })
                    .ok_or_else(|| {
                        bt_core::BelltowerError::Protocol(
                            "related-session reply target was not received by the sender"
                                .to_owned(),
                        )
                    })?;
                let message = &original.message;
                if message.destination_session_id != source_session_id
                    || message.destination_branch_id != source_branch_id
                    || message.source_session_id != destination_session_id
                {
                    return Err(bt_core::BelltowerError::Protocol(
                        "related-session reply must reverse the original session and branch edge"
                            .to_owned(),
                    ));
                }
                if requested_destination_branch_id != message.source_branch_id {
                    return Err(bt_core::BelltowerError::Protocol(
                        "target_branch_id conflicts with the original related-session message"
                            .to_owned(),
                    ));
                }
                Some(original)
            }
            (None, Some((turn, kind))) => {
                let mut candidates = self
                    .controller_mailbox(source_session_id)?
                    .into_iter()
                    .filter(|record| {
                        is_claimed_receipt(record)
                            && record.message.accepts_terminal_reply(kind)
                            && record.message.destination_branch_id == source_branch_id
                            && record.message.source_session_id == destination_session_id
                            && record.message.source_branch_id == requested_destination_branch_id
                            && record
                                .settlement
                                .as_ref()
                                .is_none_or(|s| s.settling_turn_id == turn)
                    });
                let first = candidates.next();
                if candidates.next().is_some() {
                    return Err(bt_core::BelltowerError::Protocol(
                        "Multiple assignments match this session and branch. Set in_reply_to to the message ID of the assignment you are answering.".into(),
                    ));
                }
                first
            }
            (None, None) => None,
        };
        self.load_branch(destination_session_id, requested_destination_branch_id)?
            .ok_or_else(|| {
                bt_core::BelltowerError::NotFound(format!(
                    "branch `{requested_destination_branch_id}` in session `{destination_session_id}`"
                ))
            })?;
        Ok(reply)
    }

    pub fn pending_related_session_messages(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<RelatedSessionMessageRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_pending_related_session_messages(session_id)
    }

    pub fn all_pending_related_session_messages(&self) -> Result<Vec<RelatedSessionMessageRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_all_pending_related_session_messages()
    }

    pub fn all_unsettled_related_session_obligations(
        &self,
    ) -> Result<Vec<RelatedSessionMessageRecord>> {
        self.store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?
            .load_all_unsettled_related_session_obligations()
    }

    pub fn record_related_turn_outcome(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        stop_reason: TurnRunStopReason,
    ) -> Result<usize> {
        let (kind, text, final_message) = match stop_reason {
            TurnRunStopReason::Complete => {
                let assistant = self
                    .store
                    .lock()
                    .map_err(|_| {
                        bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned())
                    })?
                    .load_messages_for_turn(session_id, branch_id, turn_id)?
                    .into_iter()
                    .rev()
                    .find(|message| message.role == Role::Assistant);
                let (text, origin) = assistant
                    .map(|message| {
                        (
                            message.text_parts().collect::<Vec<_>>().join("\n"),
                            Some(message.message_id),
                        )
                    })
                    .filter(|(text, _)| !text.trim().is_empty())
                    .unwrap_or_else(|| ("Related-session turn completed.".to_owned(), None));
                (RelatedSessionMessageKind::Result, text, origin)
            }
            TurnRunStopReason::AwaitingApproval => (
                RelatedSessionMessageKind::Progress,
                "Related-session turn is waiting for tool approval.".to_owned(),
                None,
            ),
            TurnRunStopReason::AwaitingInput => (
                RelatedSessionMessageKind::Progress,
                "Related-session turn is waiting for operator input.".to_owned(),
                None,
            ),
            TurnRunStopReason::BudgetExhausted => (
                RelatedSessionMessageKind::Error,
                "Related-session turn stopped because its budget was exhausted.".to_owned(),
                None,
            ),
            TurnRunStopReason::Cancelled => (
                RelatedSessionMessageKind::Error,
                "Related-session turn was cancelled.".to_owned(),
                None,
            ),
        };
        self.record_related_reply_obligations(
            session_id,
            branch_id,
            turn_id,
            kind,
            text,
            final_message,
            None,
        )
    }

    pub fn record_related_turn_failure(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        error: &bt_core::BelltowerError,
    ) -> Result<usize> {
        self.record_related_reply_obligations(
            session_id,
            branch_id,
            turn_id,
            RelatedSessionMessageKind::Error,
            format!("Related-session turn failed: {error}"),
            None,
            bt_core::ProviderLimit::from_code(error.code()),
        )
    }

    pub fn fail_admitted_related_turn(
        &self,
        admitted: &AdmittedTurn,
        error: &bt_core::BelltowerError,
    ) -> Result<()> {
        let (_, provider, model) = self.admitted_turn_settings(
            admitted.session_id(),
            admitted.branch_id(),
            admitted.turn_id(),
        )?;
        let finish = self.record_turn_failure_transition_with_outcome(
            admitted.session_id(),
            admitted.branch_id(),
            &provider,
            &model,
            admitted.turn_id(),
            Vec::new(),
            error,
            0,
        )?;

        self.settle_interrupted_turn(
            admitted.session_id(),
            admitted.branch_id(),
            admitted.turn_id(),
            finish,
            error,
        )
    }

    pub(super) fn settle_interrupted_turn(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        finish: ActiveTurnFinishOutcome,
        error: &bt_core::BelltowerError,
    ) -> Result<()> {
        // A committed cancellation wins even if the worker failed concurrently.
        let settle = || {
            if finish.cancelled {
                self.record_related_turn_outcome(
                    session_id,
                    branch_id,
                    turn_id,
                    TurnRunStopReason::Cancelled,
                )
            } else {
                self.record_related_turn_failure(session_id, branch_id, turn_id, error)
            }
        };
        // Retry only the idempotent reply settlement. Startup handles a persistent failure.
        if settle().is_err() {
            settle()?;
        }
        if finish.cancelled {
            self.drop_cancelled_queue(session_id, branch_id)?;
        }
        Ok(())
    }

    // The failed turn used its pinned revision. Compare it to the route a
    // newly admitted recipient turn would use, including default models.
    fn same_reply_route(
        &self,
        sender: SessionId,
        turn_id: TurnId,
        recipient: SessionId,
        limit: bt_core::ProviderLimit,
    ) -> Result<bool> {
        let (Some(child), Some(parent)) =
            (self.load_session(sender)?, self.load_session(recipient)?)
        else {
            return Ok(false);
        };
        let Some(turn) = self
            .turn_history(sender)?
            .into_iter()
            .find(|turn| turn.turn_id == turn_id)
        else {
            return Ok(false);
        };
        let child = self.session_for_settings_revision(&child, turn.settings_revision_id)?;
        if child.connection_id != parent.connection_id {
            return Ok(false);
        }
        if limit != bt_core::ProviderLimit::Busy {
            return Ok(true);
        }
        if child.provider_endpoint != parent.provider_endpoint {
            return Ok(false);
        }
        let parent_model = parent.model_id.or_else(|| {
            self.configured_connection(&parent.connection_id)
                .ok()
                .map(|c| c.default_model)
        });
        Ok(parent_model
            .as_ref()
            .is_none_or(|model| *model == turn.model))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_related_reply_obligations(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        kind: RelatedSessionMessageKind,
        text: String,
        final_message: Option<bt_core::MessageId>,
        provider_limit: Option<bt_core::ProviderLimit>,
    ) -> Result<usize> {
        let records = self.controller_mailbox(session_id)?;
        let obligations = records
            .iter()
            .filter(|record| {
                is_claimed_receipt(record)
                    && record.message.requests_reply()
                    && record.settlement.is_none()
                    && record.message.destination_branch_id == branch_id
            })
            .cloned()
            .collect::<Vec<_>>();
        let terminal = matches!(
            kind,
            RelatedSessionMessageKind::Result | RelatedSessionMessageKind::Error
        );
        let mut recorded = 0usize;
        for obligation in obligations {
            if !terminal {
                let duplicate = records.iter().any(|candidate| {
                    candidate.direction == RelatedSessionMessageDirection::Sent
                        && candidate.message.in_reply_to == Some(obligation.message.message_id)
                        && candidate.message.kind == kind
                        && candidate.message.text == text
                });
                if !duplicate {
                    self.send_related_session_message(
                        session_id,
                        branch_id,
                        Some(turn_id),
                        obligation.message.source_session_id,
                        obligation.message.source_branch_id,
                        kind,
                        RelatedSessionDeliveryMode::Notify,
                        Some(obligation.message.message_id),
                        text.clone(),
                        Vec::new(),
                    )?;
                    recorded = recorded.saturating_add(1);
                }
                continue;
            }

            let (_, mut sent, mut received) = Self::related_session_message_events(
                session_id,
                branch_id,
                Some(turn_id),
                obligation.message.source_session_id,
                obligation.message.source_branch_id,
                kind,
                if let Some(limit) = provider_limit
                    && self.same_reply_route(
                        session_id,
                        turn_id,
                        obligation.message.source_session_id,
                        limit,
                    )?
                {
                    RelatedSessionDeliveryMode::Notify
                } else {
                    RelatedSessionDeliveryMode::Wake
                },
                Some(obligation.message.message_id),
                text.clone(),
                Vec::new(),
            )?;
            if let Some(message_id) = final_message {
                let report = serde_json::json!(bt_core::FinalReportRef {
                    message_id,
                    request_event_id: obligation.counterpart_event_id,
                });
                sent = sent.with_attribute(bt_core::FINAL_REPORT_ATTRIBUTE, report.clone());
                received = received.with_attribute(bt_core::FINAL_REPORT_ATTRIBUTE, report);
            }
            if self
                .commit_terminal_reply(
                    obligation.message.message_id,
                    turn_id,
                    kind,
                    sent,
                    received,
                )?
                .newly_committed
            {
                recorded = recorded.saturating_add(1);
            }
        }
        Ok(recorded)
    }

    fn commit_terminal_reply(
        &self,
        obligation_id: RelatedSessionMessageId,
        turn_id: TurnId,
        kind: RelatedSessionMessageKind,
        sent: EventEnvelope,
        received: EventEnvelope,
    ) -> Result<bt_core::RelatedSessionSettlementReceipt> {
        let reply_message_id = match &sent.payload {
            EventPayload::RelatedSessionMessageRecorded { message, .. } => message.message_id,
            _ => unreachable!("related-session event constructor returns a message event"),
        };
        let settlement_event = EventEnvelope::new(
            sent.session_id,
            sent.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageSettled {
                message_id: obligation_id,
                reply_message_id,
                reply_kind: kind,
                settling_turn_id: turn_id,
            },
        )
        .with_turn_id(turn_id);
        self.take_store_append_fault_for_test()?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let receipt = store.settle_related_session_message(
            obligation_id,
            &sent,
            &received,
            &settlement_event,
        )?;
        if receipt.newly_committed {
            self.publish_committed_event(&store, sent, receipt.reply.sent_seq_id);
            self.publish_committed_event(&store, received, receipt.reply.received_seq_id);
            self.publish_committed_event(
                &store,
                settlement_event,
                receipt.settlement.settlement_seq_id,
            );
        }
        Ok(receipt)
    }

    pub(super) fn active_mailbox_followups(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        initial_context_seq: i64,
    ) -> Result<Vec<Message>> {
        loop {
            let mail = self
                .store
                .lock()
                .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".into()))?
                .load_active_related_messages(session_id, branch_id, initial_context_seq)?;
            if mail.is_empty() {
                return Ok(Vec::new());
            }
            let ids = mail.iter().map(|m| m.message_id).collect::<Vec<_>>();
            if self.claim_related_messages_for_active_turn(session_id, branch_id, turn_id, &ids)? {
                return Ok(mail
                    .iter()
                    .map(super::context::related_context_message)
                    .collect());
            }
        }
    }

    pub fn claim_related_messages_for_active_turn(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        message_ids: &[RelatedSessionMessageId],
    ) -> Result<bool> {
        let events = message_ids
            .iter()
            .map(|message_id| {
                EventEnvelope::new(
                    session_id,
                    branch_id,
                    SpanKind::Chain,
                    EventPayload::RelatedSessionMessageResolved {
                        message_id: *message_id,
                        status: RelatedSessionMessageStatus::Claimed,
                        resulting_turn_id: Some(turn_id),
                        reason: Some("Received by the active turn.".to_owned()),
                    },
                )
                .with_turn_id(turn_id)
            })
            .collect::<Vec<_>>();
        let mut store = self
            .store
            .lock()
            .map_err(|_| bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned()))?;
        let claim = store.claim_related_messages_for_active_turn(
            session_id,
            branch_id,
            turn_id,
            message_ids,
            &events,
        )?;
        match claim {
            ContinuationClaim::Claimed { seq_ids } => {
                for (event, seq_id) in events.into_iter().zip(seq_ids) {
                    self.publish_committed_event(&store, event, seq_id);
                }
                Ok(true)
            }
            ContinuationClaim::Stale => Ok(false),
            ContinuationClaim::Busy => Err(bt_core::BelltowerError::InvalidState(
                "mailbox recipient no longer owns the active turn".to_owned(),
            )),
            ContinuationClaim::BudgetExhausted | ContinuationClaim::CancelPending => {
                Err(bt_core::BelltowerError::InvalidState(
                    "active-turn related-message claim returned an impossible control state"
                        .to_owned(),
                ))
            }
        }
    }

    pub fn claim_next_related_session_message(
        &self,
        session_id: SessionId,
    ) -> Result<Option<AdmittedTurn>> {
        const MAX_STALE_RETRIES: usize = 8;

        for _ in 0..MAX_STALE_RETRIES {
            let Some(pending) = self
                .pending_related_session_messages(session_id)?
                .into_iter()
                .next()
            else {
                return Ok(None);
            };
            let session = self.load_session(session_id)?.ok_or_else(|| {
                bt_core::BelltowerError::NotFound(format!("session `{session_id}`"))
            })?;
            let settings_revision_id = session.settings_revision_id;
            let (connection, model_id) =
                self.resolve_turn_settings(session_id, settings_revision_id)?;
            let turn_id = TurnId::new();
            let branch_id = pending.message.destination_branch_id;
            let message_count = self
                .messages(session_id, Some(branch_id))?
                .len()
                .saturating_add(
                    self.related_session_messages(session_id)?
                        .into_iter()
                        .filter(|record| {
                            record.direction == RelatedSessionMessageDirection::Received
                                && record.message.destination_branch_id == branch_id
                        })
                        .count(),
                ) as u32;
            let events = vec![
                EventEnvelope::new(
                    session_id,
                    branch_id,
                    SpanKind::Chain,
                    EventPayload::RelatedSessionMessageResolved {
                        message_id: pending.message.message_id,
                        status: RelatedSessionMessageStatus::Claimed,
                        resulting_turn_id: Some(turn_id),
                        reason: Some("Dispatched to the destination session.".to_owned()),
                    },
                ),
                self.turn_started_event(
                    session_id,
                    branch_id,
                    turn_id,
                    connection.provider,
                    model_id,
                    message_count,
                    settings_revision_id,
                    TurnStartSource::RelatedSessionMessage,
                    None,
                ),
            ];
            self.take_store_append_fault_for_test()?;
            let mut store = self.store.lock().map_err(|_| {
                bt_core::BelltowerError::InvalidState("store lock poisoned".to_owned())
            })?;
            let claim = store.claim_related_message_continuation(
                session_id,
                pending.message.message_id,
                settings_revision_id,
                &events,
            )?;
            match claim {
                ContinuationClaim::Claimed { seq_ids } => {
                    for (event, seq_id) in events.into_iter().zip(seq_ids) {
                        self.publish_committed_event(&store, event, seq_id);
                    }
                    return Ok(Some(AdmittedTurn::new(
                        session_id,
                        branch_id,
                        turn_id,
                        settings_revision_id,
                    )));
                }
                ContinuationClaim::Stale => continue,
                ContinuationClaim::Busy
                | ContinuationClaim::BudgetExhausted
                | ContinuationClaim::CancelPending => return Ok(None),
            }
        }

        Err(bt_core::BelltowerError::InvalidState(format!(
            "related-session wake for `{session_id}` could not stabilize its settings revision"
        )))
    }
}
