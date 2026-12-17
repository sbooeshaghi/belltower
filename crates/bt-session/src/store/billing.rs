//! One replay of model requests and their receipts, shared by live and offline readers.
mod cache;
use super::{SqliteSessionStore, storage_error, to_sql_conversion};
use bt_core::{
    BILLING_CONNECTION_ATTRIBUTE, BILLING_RATE_ATTRIBUTE, BILLING_RATED_USD_ATTRIBUTE, BillingRate,
    BranchId, ConnectionId, Decimal, EventEnvelope, EventPayload, InspectionCallCharge, ModelCost,
    PendingReceipt, Result, SessionId, SessionRecord, SessionUsageSummary, TaskSessionUsage,
    TaskUsage, TurnId, billing_receipt::OpenRouterReceiptReader,
};
pub use cache::UsageCacheUpdates;
use cache::{ReceiptRow, SessionRow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The journal and its reconciled charges as observed at the same SQLite snapshot.
pub struct SessionTelemetrySnapshot {
    pub session: SessionRecord,
    pub events: Vec<EventEnvelope>,
    pub charges: BTreeMap<(TurnId, u32), InspectionCallCharge>,
}

impl SqliteSessionStore {
    pub fn session_telemetry_snapshot(
        &self,
        session: SessionId,
    ) -> Result<(SessionTelemetrySnapshot, UsageCacheUpdates)> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let record = self
            .load_session(session)?
            .ok_or_else(|| bt_core::BelltowerError::NotFound(format!("session {session}")))?;
        let events = self.load_all_events(session)?;
        let mut updates = UsageCacheUpdates::default();
        let charges = charges_for_events(&tx, session, &events, &mut updates)?;
        tx.commit().map_err(storage_error)?;
        Ok((
            SessionTelemetrySnapshot {
                session: record,
                events,
                charges,
            },
            updates,
        ))
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    attempt: u64,
    url: Option<String>,
    id: Option<String>,
    usd: Option<Decimal>,
    ambiguous: bool,
}

#[derive(Serialize, Deserialize)]
struct UsageView {
    summary: SessionUsageSummary,
    evidence: Vec<(TurnId, u32, InspectionCallCharge)>,
}

fn dollars(value: &str) -> Option<Decimal> {
    Decimal::from_str_exact(value)
        .or_else(|_| Decimal::from_scientific(value))
        .ok()
        .filter(|n| *n >= Decimal::ZERO)
}

fn completion_ordinal(event: &EventEnvelope) -> Option<u32> {
    match &event.payload {
        EventPayload::CompletionRequested {
            llm_call_ordinal, ..
        }
        | EventPayload::CompletionFinished {
            llm_call_ordinal, ..
        } => Some(*llm_call_ordinal),
        _ => None,
    }
}

fn active_turn(db: &Connection, session: &str) -> Result<Option<String>> {
    db.query_row(
        "SELECT turn_id FROM active_turn_projection WHERE session_id=?1",
        [session],
        |row| row.get(0),
    )
    .optional()
    .map_err(storage_error)
}

/// Reconcile just the calls whose events were selected for inspection. As in
/// the full usage view, the last request/finish for a call determines its price.
pub(super) fn charges_for_events(
    db: &Connection,
    session: SessionId,
    events: &[EventEnvelope],
    updates: &mut UsageCacheUpdates,
) -> Result<BTreeMap<(TurnId, u32), InspectionCallCharge>> {
    let active = active_turn(db, &session.to_string())?;
    let calls: BTreeMap<_, _> = events
        .iter()
        .filter_map(|event| Some(((event.turn_id?, completion_ordinal(event)?), event)))
        .collect();
    let mut charges = BTreeMap::new();
    for (key, event) in calls {
        let (_, evidence) = price_request(db, event, key.1, active.as_deref(), updates)?;
        if let Some(charge) = evidence {
            charges.insert(key, charge);
        }
    }
    Ok(charges)
}

/// The cache is disposable. Its key includes the last chunk of this particular call;
/// importing or receiving a late generation receipt makes the next read recompute it.
fn receipts(
    db: &Connection,
    session: SessionId,
    branch: BranchId,
    turn: TurnId,
    ordinal: u32,
) -> Result<Vec<Receipt>> {
    let mut updates = UsageCacheUpdates::default();
    let found = read_receipts(db, session, branch, turn, ordinal, &mut updates)?;
    updates.apply(db)?;
    Ok(found)
}

fn read_receipts(
    db: &Connection,
    session: SessionId,
    branch: BranchId,
    turn: TurnId,
    ordinal: u32,
    updates: &mut UsageCacheUpdates,
) -> Result<Vec<Receipt>> {
    let (sid, bid, tid) = (session.to_string(), branch.to_string(), turn.to_string());
    let high: i64 = db.query_row(
        "SELECT coalesce(max(chunk_id),0) FROM raw_chunks WHERE session_id=?1 AND branch_id=?2 AND turn_id=?3 AND llm_call_ordinal=?4",
        params![sid,bid,tid,ordinal], |r| r.get(0)).map_err(storage_error)?;
    if high == 0 {
        return Ok(Vec::new());
    }
    if let Some(value) = db.query_row(
        "SELECT attempts FROM model_receipt_cache WHERE session_id=?1 AND turn_id=?2 AND ordinal=?3 AND through_chunk=?4",
        params![sid,tid,ordinal,high], |r| r.get::<_,String>(0)).optional().map_err(storage_error)? {
        return Ok(serde_json::from_str(&value)?);
    }
    let mut reader = OpenRouterReceiptReader::default();
    let mut statement = db.prepare("SELECT content FROM raw_chunks WHERE session_id=?1 AND branch_id=?2 AND turn_id=?3 AND llm_call_ordinal=?4 AND provider='openrouter' ORDER BY chunk_id").map_err(storage_error)?;
    let mut rows = statement
        .query(params![sid, bid, tid, ordinal])
        .map_err(storage_error)?;
    while let Some(row) = rows.next().map_err(storage_error)? {
        let bytes = row
            .get_ref(0)
            .map_err(storage_error)?
            .as_blob()
            .map_err(|err| bt_core::BelltowerError::Storage(err.to_string()))?;
        if let Ok(value) = serde_json::from_slice(bytes) {
            reader.observe(&value);
        }
    }
    let attempts: Vec<_> = reader
        .attempts()
        .filter(|(_, a)| {
            a.ambiguous_generation()
                || a.generation_id().is_some()
                || a.receipt().is_some()
                || a.request_url().is_some() && a.status().is_none_or(|s| (200..300).contains(&s))
        })
        .map(|(attempt, a)| Receipt {
            attempt,
            url: a.request_url().map(str::to_owned),
            id: a.generation_id().map(str::to_owned),
            usd: a.receipt().and_then(dollars),
            ambiguous: a.ambiguous_generation(),
        })
        .collect();
    updates.receipts.push(ReceiptRow {
        session,
        turn,
        ordinal,
        through_chunk: high,
        attempts: serde_json::to_string(&attempts)?,
    });
    Ok(attempts)
}

/// A request has one terminal usage report. Earlier billable retries each have
/// their own generation receipt. Only the final attempt can use that terminal
/// usage as a fallback. An ambiguous provider response cannot settle itself.
fn price_request(
    db: &Connection,
    event: &EventEnvelope,
    ordinal: u32,
    active: Option<&str>,
    updates: &mut UsageCacheUpdates,
) -> Result<(ModelCost, Option<InspectionCallCharge>)> {
    let (provider, terminal, estimate) = match &event.payload {
        EventPayload::CompletionRequested { provider, .. } => (provider, false, None),
        EventPayload::CompletionFinished { provider, cost, .. } => (provider, true, cost.as_ref()),
        _ => unreachable!("called only for a model request"),
    };
    let mut generations = BTreeMap::new();
    let mut last_key = (None, 0);
    let mut ambiguous = false;
    if provider == "openrouter"
        && let Some(turn) = event.turn_id
        && (terminal || active != Some(turn.to_string().as_str()))
    {
        for receipt in read_receipts(
            db,
            event.session_id,
            event.branch_id,
            turn,
            ordinal,
            updates,
        )? {
            let number = if receipt.id.is_some() {
                0
            } else {
                receipt.attempt
            };
            last_key = (receipt.id, number);
            ambiguous = receipt.ambiguous;
            let amount = generations.entry(last_key.clone()).or_insert(None);
            if receipt.usd.is_some() {
                *amount = receipt.usd;
            }
        }
    }
    let last_reported = generations.remove(&last_key).flatten().or_else(|| {
        if ambiguous {
            return None;
        }
        event
            .attributes
            .get(bt_core::oi_attrs::LLM_COST_TOTAL)
            .filter(|v| v.is_number())
            .and_then(|v| dollars(&v.to_string()))
    });
    let configured = if last_reported.is_none() && !ambiguous {
        event
            .attributes
            .get(BILLING_RATED_USD_ATTRIBUTE)
            .and_then(|v| v.as_str())
            .and_then(dollars)
    } else {
        None
    };
    let mut cost = ModelCost::default();
    let mut reported = last_reported;
    for amount in generations.into_values() {
        if let Some(usd) = amount {
            reported = Some(add_usd(reported.unwrap_or(Decimal::ZERO), usd)?);
            cost.settled_calls += 1;
        } else {
            cost.pending_calls += 1;
        }
    }
    let final_settled = last_reported.is_some() || configured.is_some();
    if final_settled {
        cost.settled_calls += 1;
    } else if let Some(usd) = estimate.and_then(|e| dollars(&e.total_usd.to_string())) {
        cost.estimated_usd = usd;
        cost.estimated_calls = 1;
    } else {
        cost.pending_calls += 1;
    }
    cost.usd = add_usd(
        reported.unwrap_or(Decimal::ZERO),
        configured.unwrap_or(Decimal::ZERO),
    )?;
    let evidence =
        (reported.is_some() || configured.is_some() || ambiguous).then_some(InspectionCallCharge {
            reported_usd: reported,
            configured_usd: configured,
            replaces_estimate: final_settled,
        });
    Ok((cost, evidence))
}

impl SqliteSessionStore {
    pub fn exact_session_usage(&self, session: SessionId) -> Result<SessionUsageSummary> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let result = Self::exact_session_usage_with(&tx, session)?;
        tx.commit().map_err(storage_error)?;
        Ok(result)
    }

    pub(super) fn exact_session_usage_with(
        db: &Connection,
        session: SessionId,
    ) -> Result<SessionUsageSummary> {
        let mut updates = UsageCacheUpdates::default();
        let view = Self::usage_view(db, session, &mut updates)?;
        updates.apply(db)?;
        Ok(view.summary)
    }

    pub fn inspection_call_charges(
        &self,
        session: SessionId,
    ) -> Result<BTreeMap<(TurnId, u32), InspectionCallCharge>> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let mut updates = UsageCacheUpdates::default();
        let view = Self::usage_view(&tx, session, &mut updates)?;
        updates.apply(&tx)?;
        tx.commit().map_err(storage_error)?;
        Ok(view
            .evidence
            .into_iter()
            .map(|(turn, ordinal, charge)| ((turn, ordinal), charge))
            .collect())
    }

    fn usage_view(
        db: &Connection,
        session: SessionId,
        updates: &mut UsageCacheUpdates,
    ) -> Result<UsageView> {
        let sid = session.to_string();
        // Both indexes are append-only. Repeated reads of an idle root or child
        // need no historical replay, including when enforcing ancestor budgets.
        let (through_event, through_chunk): (i64, i64) = db
            .query_row(
                "SELECT
            (SELECT COALESCE(MAX(seq_id),0) FROM events WHERE session_id=?1),
            (SELECT COALESCE(MAX(chunk_id),0) FROM raw_chunks WHERE session_id=?1)",
                [&sid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(storage_error)?;
        if let Some(cached) = db.query_row("SELECT usage FROM session_usage_cache WHERE session_id=?1 AND through_event=?2 AND through_chunk=?3",
            params![sid,through_event,through_chunk], |row|row.get::<_,String>(0)).optional().map_err(storage_error)? {
            return Ok(serde_json::from_str(&cached)?);
        }
        let mut summary = SessionUsageSummary {
            tool_calls: u64::from(Self::committed_tool_call_count(db, session)?),
            ..Default::default()
        };
        let mut evidence = Vec::new();
        let mut provider_reported = 0;
        let mut calls = BTreeMap::new();
        let mut stmt = db.prepare("SELECT event_json FROM events WHERE session_id=?1 AND event_kind IN ('completion.requested','completion.finished','turn.finished') ORDER BY seq_id").map_err(storage_error)?;
        let mut rows = stmt.query([&sid]).map_err(storage_error)?;
        while let Some(row) = rows.next().map_err(storage_error)? {
            let event: EventEnvelope = serde_json::from_str(
                row.get_ref(0)
                    .map_err(storage_error)?
                    .as_str()
                    .map_err(|e| bt_core::BelltowerError::Storage(e.to_string()))?,
            )?;
            let Some(ordinal) = completion_ordinal(&event) else {
                summary.observe(&event);
                continue;
            };
            let key = (
                event
                    .turn_id
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| event.event_id.to_string()),
                ordinal,
            );
            calls.insert(key, event);
        }
        let active = active_turn(db, &sid)?;
        for ((_, ordinal), event) in calls {
            let (model, terminal) = match &event.payload {
                EventPayload::CompletionRequested { model, .. } => (model, false),
                EventPayload::CompletionFinished { model, .. } => (model, true),
                _ => unreachable!(),
            };
            if terminal {
                summary.observe(&event);
            } else {
                summary.calls += 1;
                summary.calls_without_usage += 1;
                summary.models.insert(model.clone());
            }
            let (cost, source) = price_request(db, &event, ordinal, active.as_deref(), updates)?;
            summary.cost.add(&cost)?;
            if let Some(source) = source {
                provider_reported += u64::from(source.reported_usd.is_some());
                if let Some(turn) = event.turn_id {
                    evidence.push((turn, ordinal, source));
                }
            }
        }
        // Older clients consume these compatibility fields as JSON numbers.
        // Round once at that boundary. The native accounting object stays decimal.
        summary.reported_cost_calls = provider_reported;
        summary.unpriced_calls = summary.cost.pending_calls;
        summary.cost_usd = add_usd(summary.cost.usd, summary.cost.estimated_usd)?
            .to_string()
            .parse::<f64>()
            .map_err(|e| bt_core::BelltowerError::Storage(e.to_string()))?;
        let view = UsageView { summary, evidence };
        if through_event > 0 || through_chunk > 0 {
            updates.sessions.push(SessionRow {
                session,
                through_event,
                through_chunk,
                usage: serde_json::to_string(&view)?,
            });
        }
        Ok(view)
    }

    pub fn task_usage(&self, session: SessionId) -> Result<TaskUsage> {
        let (task, updates) = self.task_usage_snapshot(session)?;
        self.save_usage_cache(&updates)?;
        Ok(task)
    }

    pub fn save_usage_cache(&self, updates: &UsageCacheUpdates) -> Result<()> {
        if updates.is_empty() || self.connection.is_readonly("main").map_err(storage_error)? {
            return Ok(());
        }
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        updates.apply(&tx)?;
        tx.commit().map_err(storage_error)
    }

    pub fn session_usage_snapshot(
        &self,
        session: SessionId,
    ) -> Result<(SessionUsageSummary, UsageCacheUpdates)> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let mut updates = UsageCacheUpdates::default();
        let summary = Self::usage_view(&tx, session, &mut updates)?.summary;
        tx.commit().map_err(storage_error)?;
        Ok((summary, updates))
    }

    /// All usage, budgets and child links in the report share one SQLite snapshot.
    pub fn task_usage_snapshot(
        &self,
        session: SessionId,
    ) -> Result<(TaskUsage, UsageCacheUpdates)> {
        let mut updates = UsageCacheUpdates::default();
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let mut root = self
            .load_session(session)?
            .ok_or_else(|| bt_core::BelltowerError::NotFound(session.to_string()))?;
        let mut seen = BTreeSet::new();
        while let Some(parent) = root.parent_session_id {
            if !seen.insert(root.session_id) {
                return Err(bt_core::BelltowerError::Storage(
                    "cyclic task lineage".into(),
                ));
            }
            root = self
                .load_session(parent)?
                .ok_or_else(|| bt_core::BelltowerError::NotFound(parent.to_string()))?;
        }
        let mut task = TaskUsage {
            title_usage: None,
            root_session_id: root.session_id,
            total: Default::default(),
            sessions: Vec::new(),
        };
        let mut todo = vec![root];
        seen.clear();
        while let Some(member) = todo.pop() {
            if !seen.insert(member.session_id) {
                return Err(bt_core::BelltowerError::Storage(
                    "cyclic task lineage".into(),
                ));
            }
            let usage = Self::usage_view(&tx, member.session_id, &mut updates)?.summary;
            task.total.add_session(&usage)?;
            let mut reached_limits = Vec::new();
            let record = self.load_session_budget(member.session_id)?;
            if let Some(ref record) = record {
                use bt_core::BudgetLimit;
                let limits = &record.budget;
                if limits
                    .max_tokens
                    .is_some_and(|max| record.tokens_used >= max)
                    || Self::active_token_limit_reached(&tx, member.session_id)?
                {
                    reached_limits.push(BudgetLimit::Tokens);
                }
                if limits.max_turns.is_some_and(|max| record.turns_used >= max) {
                    reached_limits.push(BudgetLimit::Turns);
                }
                if limits.max_wall_clock_seconds.is_some() || limits.max_cost_usd.is_some() {
                    reached_limits.extend(
                        Self::budget_scopes_with(&tx, member.session_id)?
                            .iter()
                            .filter(|s| s.session_id == member.session_id)
                            .filter_map(|s| s.reached_limit(time::OffsetDateTime::now_utc())),
                    );
                }
            }
            let budget = record.map(|r| r.budget);
            task.sessions.push(TaskSessionUsage {
                session_id: member.session_id,
                parent_session_id: member.parent_session_id,
                usage,
                budget,
                last_prompt_tokens: Self::last_prompt_tokens(&tx, member.session_id)?,
                reached_limits,
            });
            todo.extend(
                self.load_child_sessions(member.session_id)?
                    .into_iter()
                    .rev(),
            );
        }
        tx.commit().map_err(storage_error)?;
        Ok((task, updates))
    }

    // The usage accumulator reconciles retries by call identity, not time.
    // Use commit order for the last primary prompt, excluding summarization.
    fn last_prompt_tokens(db: &Connection, session: SessionId) -> Result<Option<u64>> {
        let mut stmt = db
            .prepare_cached(
                "SELECT event_json FROM events
            WHERE session_id=?1 AND event_kind='completion.finished' ORDER BY seq_id DESC",
            )
            .map_err(storage_error)?;
        let mut rows = stmt.query([session.to_string()]).map_err(storage_error)?;
        while let Some(row) = rows.next().map_err(storage_error)? {
            let event: EventEnvelope =
                serde_json::from_str(&row.get::<_, String>(0).map_err(storage_error)?)?;
            if let EventPayload::CompletionFinished {
                llm_call_ordinal,
                usage,
                ..
            } = event.payload
                && !bt_core::is_context_maintenance(llm_call_ordinal)
            {
                return Ok(usage.is_reported().then_some(usage.prompt_tokens));
            }
        }
        Ok(None)
    }

    pub fn billing_rate(
        &self,
        session: SessionId,
        turn: TurnId,
        ordinal: u32,
    ) -> Result<Option<BillingRate>> {
        Ok(Self::billing_terms_with(&self.connection, session, turn, ordinal)?.1)
    }

    fn billing_terms_with(
        db: &Connection,
        session: SessionId,
        turn: TurnId,
        ordinal: u32,
    ) -> Result<(Option<ConnectionId>, Option<BillingRate>)> {
        let attrs: Option<String> = db.query_row(
            "SELECT json_extract(e.event_json,'$.attributes') FROM context_manifest_projection m JOIN events e ON e.seq_id=m.recorded_seq_id WHERE m.session_id=?1 AND m.turn_id=?2 AND m.llm_call_ordinal=?3",
            params![session.to_string(),turn.to_string(),ordinal], |r|r.get(0)).optional().map_err(storage_error)?.flatten();
        let Some(attrs) = attrs else {
            return Ok((None, None));
        };
        let value: serde_json::Value = serde_json::from_str(&attrs)?;
        let rate = value
            .get(BILLING_RATE_ATTRIBUTE)
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?;
        Ok((
            value[BILLING_CONNECTION_ATTRIBUTE]
                .as_str()
                .map(ConnectionId::new),
            rate,
        ))
    }

    pub(super) fn register_receipt_recovery(
        db: &Connection,
        request: &EventEnvelope,
        turn: TurnId,
    ) -> Result<()> {
        if let EventPayload::CompletionRequested {
            provider,
            llm_call_ordinal,
            ..
        } = &request.payload
            && provider == "openrouter"
            && let Some(connection) =
                Self::billing_terms_with(db, request.session_id, turn, *llm_call_ordinal)?.0
        {
            db.execute("INSERT OR IGNORE INTO live_billing_recovery(session_id,branch_id,turn_id,ordinal,connection_id) VALUES (?1,?2,?3,?4,?5)",
                params![request.session_id.to_string(),request.branch_id.to_string(),turn.to_string(),llm_call_ordinal,connection.0]).map_err(storage_error)?;
        }
        Ok(())
    }

    pub fn pending_billing_receipts(&self) -> Result<Vec<PendingReceipt>> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let mut outstanding = Vec::new();
        {
            let mut stmt = tx.prepare("SELECT session_id,branch_id,turn_id,ordinal,connection_id FROM live_billing_recovery r WHERE NOT EXISTS (SELECT 1 FROM active_turn_projection a WHERE a.session_id=r.session_id AND a.turn_id=r.turn_id) OR EXISTS (SELECT 1 FROM events e WHERE e.session_id=r.session_id AND e.event_kind='completion.finished' AND json_extract(e.event_json,'$.turn_id')=r.turn_id AND json_extract(e.event_json,'$.payload.CompletionFinished.llm_call_ordinal')=r.ordinal)").map_err(storage_error)?;
            let locals = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                        row.get::<_, String>(1)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                        row.get::<_, String>(2)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                        row.get(3)?,
                        ConnectionId::new(row.get::<_, String>(4)?),
                    ))
                })
                .map_err(storage_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_error)?;
            for (session, branch, turn, ordinal, connection) in locals {
                let count = outstanding.len();
                for receipt in receipts(&tx, session, branch, turn, ordinal)? {
                    if receipt.usd.is_none()
                        && let (Some(url), Some(id)) = (receipt.url, receipt.id)
                    {
                        outstanding.push(PendingReceipt {
                            session_id: session,
                            branch_id: branch,
                            turn_id: turn,
                            ordinal,
                            attempt: receipt.attempt,
                            connection_id: connection.clone(),
                            request_url: url,
                            generation_id: id,
                        });
                    }
                }
                if count == outstanding.len() {
                    tx.execute("DELETE FROM live_billing_recovery WHERE session_id=?1 AND turn_id=?2 AND ordinal=?3",params![session.to_string(),turn.to_string(),ordinal]).map_err(storage_error)?;
                }
            }
        }
        tx.commit().map_err(storage_error)?;
        Ok(outstanding)
    }

    /// Late accounting can annotate a closed turn only when its local dispatch,
    /// connection, attempt, and generation all match the original evidence.
    pub fn settle_billing_receipt(
        &mut self,
        request: &PendingReceipt,
        receipt: &serde_json::Value,
    ) -> Result<Option<(EventEnvelope, i64)>> {
        let amount = receipt["body"].as_str().and_then(|body| {
            bt_core::billing_receipt::openrouter_lookup_cost(body, &request.generation_id)
        });
        if receipt["kind"] != "openrouter_generation_receipt"
            || receipt["version"].as_u64() != Some(1)
            || receipt["generation_id"].as_str() != Some(request.generation_id.as_str())
            || receipt["request_url"].as_str() != Some(request.request_url.as_str())
            || receipt["attempt"].as_u64() != Some(request.attempt)
            || amount.and_then(dollars).is_none()
            || amount != receipt["total_cost"].as_str()
        {
            return Err(bt_core::BelltowerError::InvalidState(
                "receipt does not match its generation".into(),
            ));
        }
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let local: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM live_billing_recovery WHERE
            session_id=?1 AND branch_id=?2 AND turn_id=?3 AND ordinal=?4 AND connection_id=?5)",
                params![
                    request.session_id.to_string(),
                    request.branch_id.to_string(),
                    request.turn_id.to_string(),
                    request.ordinal,
                    request.connection_id.0
                ],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if !local {
            return Ok(None);
        }
        let pending = receipts(
            &tx,
            request.session_id,
            request.branch_id,
            request.turn_id,
            request.ordinal,
        )?
        .into_iter()
        .any(|attempt| {
            attempt.usd.is_none()
                && attempt.attempt == request.attempt
                && attempt.id.as_deref() == Some(&request.generation_id)
                && attempt.url.as_deref() == Some(&request.request_url)
        });
        if !pending {
            return Ok(None);
        }
        let ordinal = Some(request.ordinal);
        let (_, event, seq) = Self::append_raw_event_in_tx(
            &tx,
            request.session_id,
            request.branch_id,
            Some(request.turn_id),
            ordinal,
            "openrouter",
            "billing_receipt",
            &serde_json::to_vec(receipt)?,
            |chunk_index| {
                Ok(EventEnvelope::new(
                    request.session_id,
                    request.branch_id,
                    bt_core::SpanKind::Llm,
                    EventPayload::RawChunkPersisted {
                        provider: "openrouter".into(),
                        chunk_index,
                        stream: "billing_receipt".into(),
                        llm_call_ordinal: ordinal,
                    },
                )
                .with_turn_id(request.turn_id))
            },
        )?;
        tx.commit().map_err(storage_error)?;
        Ok(Some((event, seq)))
    }
}

fn add_usd(left: Decimal, right: Decimal) -> Result<Decimal> {
    left.checked_add(right).ok_or_else(|| {
        bt_core::BelltowerError::Storage("model spend exceeds decimal precision".into())
    })
}
