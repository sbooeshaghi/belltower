//! Journal records for model requests, streamed responses, and charges.
use super::*;

impl BelltowerRuntime {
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
                let mut event = EventEnvelope::new(
                    session_id,
                    branch_id,
                    SpanKind::Llm,
                    EventPayload::CompletionChunk {
                        llm_call_ordinal,
                        deltas: chunk.deltas.clone(),
                        raw_chunk_index,
                    },
                )
                .with_turn_id(turn_id);
                if let Some(raw) = &chunk.raw {
                    match raw["kind"].as_str() {
                        Some("http_retry") => {
                            if let Some(at) = raw["retry_at_ms"].as_i64() {
                                event = event
                                    .with_attribute(bt_core::PROVIDER_RETRY_ATTRIBUTE, at.into());
                                if let Some(reason) = raw["reason"]
                                    .as_str()
                                    .and_then(bt_core::ProviderLimit::from_code)
                                {
                                    event = event.with_attribute(
                                        bt_core::PROVIDER_RETRY_REASON_ATTRIBUTE,
                                        reason.code().into(),
                                    );
                                }
                            }
                        }
                        Some("http_request") => {
                            if let Some(number) = raw["attempt"].as_u64() {
                                event = event.with_attribute(
                                    bt_core::PROVIDER_ATTEMPT_ATTRIBUTE,
                                    number.into(),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                Ok(event)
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
        self.record_context_manifest_with_window(session_id, branch_id, manifest, None)
    }

    pub(crate) fn record_context_manifest_with_window(
        &self,
        session_id: SessionId,
        branch_id: bt_core::BranchId,
        manifest: bt_core::ContextManifest,
        window: Option<(u64, &'static str)>,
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
        if let Some((tokens, source)) = window {
            event = event
                .with_attribute("context.window_tokens", tokens.into())
                .with_attribute("context.window_source", source.into());
        }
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
            response_model,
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
        let event = match response_model {
            Some(model) => event.with_attribute(bt_core::RESPONSE_MODEL_ATTRIBUTE, model.into()),
            None => event,
        };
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
