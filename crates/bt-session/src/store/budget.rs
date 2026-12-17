//! Evaluate each ancestor's limits against its own inclusive subtree. A billable
//! request claims a slot by appending its ordinary completion.requested event.
use super::*;
use bt_core::SessionBudgetScope;

pub enum CompletionAdmission {
    Admitted(i64),
    Busy,
    Cancelled,
    Exhausted(SessionId),
}

impl SqliteSessionStore {
    /// Facts used by a turn checkpoint, in journal order. The turn index also
    /// resolves older starts and finishes that carry the ID only in their payload.
    pub fn turn_budget_events(
        &self,
        session: SessionId,
        turn: TurnId,
    ) -> Result<Vec<EventEnvelope>> {
        let mut stmt = self
            .connection
            .prepare_cached(
                "SELECT e.event_json, i.seq_id FROM execution_event_index i
             CROSS JOIN events e ON e.seq_id=i.seq_id
             WHERE i.session_id=?1 AND i.turn_id=?2 AND e.event_kind IN
                ('turn.started','completion.finished','budget.checkpoint','turn.finished')
             ORDER BY i.seq_id",
            )
            .map_err(storage_error)?;
        let rows = stmt
            .query_map(params![session.to_string(), turn.to_string()], |row| {
                let mut event: EventEnvelope =
                    serde_json::from_str(&row.get::<_, String>(0)?).map_err(to_sql_conversion)?;
                event.seq_id = Some(row.get(1)?);
                Ok(event)
            })
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)
    }

    /// Recheck all stopped descendants under the same writer transaction.
    /// An operator stop remains binding even if a later budget stop masked it.
    pub(super) fn clear_renewed_budget_stops(
        tx: &Transaction<'_>,
        configuration: &EventEnvelope,
    ) -> Result<Vec<(EventEnvelope, i64)>> {
        let mut query = tx.prepare(
            "WITH RECURSIVE subtree(id) AS (SELECT ?1 UNION
                 SELECT session_id FROM sessions JOIN subtree ON parent_session_id = id),
             stops(latest) AS (
                 SELECT max(e.seq_id) FROM subtree
                 JOIN events e ON e.session_id = id
                 WHERE e.event_kind = 'session.cancelled'
                   AND e.seq_id > COALESCE((SELECT max(seq_id) FROM events
                       WHERE session_id = id AND event_kind = 'session.cancel.cleared'), 0)
                 GROUP BY id
                 HAVING count(*) = count(*) FILTER (WHERE
                     json_extract(e.event_json, '$.payload.SessionCancelled.reason') = 'budget_exhausted'
                     AND json_type(e.event_json, '$.attributes.\"belltower.budget.scope\"') = 'text')
             )
             SELECT session_id, branch_id FROM events JOIN stops ON seq_id = latest ORDER BY latest"
        ).map_err(storage_error)?;
        let stops = query
            .query_map([configuration.session_id.to_string()], |row| {
                Ok((
                    row.get::<_, String>(0)?
                        .parse::<SessionId>()
                        .map_err(to_sql_conversion)?,
                    row.get::<_, String>(1)?
                        .parse::<BranchId>()
                        .map_err(to_sql_conversion)?,
                ))
            })
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        let mut cleared = Vec::new();
        for (session, stopped_branch) in stops {
            if Self::session_budget_exhausted_in_tx(tx, session)? {
                continue;
            }
            let branch = if session == configuration.session_id {
                configuration.branch_id
            } else {
                stopped_branch
            };
            let event = EventEnvelope::new(
                session,
                branch,
                SpanKind::Agent,
                EventPayload::SessionCancelCleared {
                    reason: "budget renewed".into(),
                },
            );
            let seq = Self::append_event_in_tx(tx, &event)?;
            cleared.push((event, seq));
        }
        Ok(cleared)
    }

    pub fn budget_scopes(&self, session_id: SessionId) -> Result<Vec<SessionBudgetScope>> {
        Self::budget_scopes_with(&self.connection, session_id)
    }

    pub(super) fn budget_scopes_with(
        connection: &Connection,
        session_id: SessionId,
    ) -> Result<Vec<SessionBudgetScope>> {
        let mut query = connection
            .prepare_cached(
                "WITH RECURSIVE ancestors(id) AS (SELECT ?1 UNION
                SELECT s.parent_session_id FROM sessions s JOIN ancestors ON s.session_id = id
                WHERE s.parent_session_id IS NOT NULL)
             SELECT b.session_id, b.max_cost_usd, b.max_wall_clock_seconds,
                (SELECT occurred_at FROM events WHERE session_id = b.session_id
                 AND event_kind = 'budget.configured' ORDER BY seq_id DESC LIMIT 1)
             FROM session_budget_projection b JOIN ancestors ON b.session_id = id
             WHERE b.max_cost_usd IS NOT NULL OR b.max_wall_clock_seconds IS NOT NULL",
            )
            .map_err(storage_error)?;
        let rows = query
            .query_map([session_id.to_string()], |row| {
                Ok((
                    row.get::<_, String>(0)?
                        .parse()
                        .map_err(to_sql_conversion)?,
                    row.get::<_, Option<f64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, String>(3).and_then(parse_time)?,
                ))
            })
            .map_err(storage_error)?;
        let mut scopes = Vec::new();
        for row in rows {
            let (scope_id, max_cost_usd, seconds, configured_at) = row.map_err(storage_error)?;
            let deadline = seconds
                .map(|s| {
                    configured_at
                        .checked_add(time::Duration::seconds(s))
                        .ok_or_else(|| {
                            BelltowerError::InvalidState("budget deadline is out of range".into())
                        })
                })
                .transpose()?;
            let mut scope = SessionBudgetScope {
                session_id: scope_id,
                deadline,
                max_cost_usd,
                settled_usd: bt_core::Decimal::ZERO,
                pending_calls: 0,
            };
            if max_cost_usd.is_some() {
                let mut subtree = connection
                    .prepare_cached(
                        "WITH RECURSIVE subtree(id) AS (SELECT ?1 UNION
                       SELECT session_id FROM sessions JOIN subtree ON parent_session_id = id)
                     SELECT id FROM subtree",
                    )
                    .map_err(storage_error)?;
                let members = subtree
                    .query_map([scope_id.to_string()], |row| {
                        row.get::<_, String>(0)?.parse().map_err(to_sql_conversion)
                    })
                    .map_err(storage_error)?;
                for member in members {
                    let usage =
                        Self::exact_session_usage_with(connection, member.map_err(storage_error)?)?;
                    scope.settled_usd = scope
                        .settled_usd
                        .checked_add(usage.cost.usd)
                        .ok_or_else(|| BelltowerError::Storage("subtree charge overflow".into()))?;
                    scope.pending_calls += usage.cost.pending_calls;
                }
            }
            scopes.push(scope);
        }
        Ok(scopes)
    }

    /// Before consuming followups check the same limits as provider admission.
    /// Only this session's active turn can have receipts beyond its checkpoint.
    pub fn active_budget_exhausted(&self, session: SessionId) -> Result<bool> {
        Ok(Self::active_token_limit_reached(&self.connection, session)?
            || self
                .budget_scopes(session)?
                .iter()
                .any(|s| s.exhausted(OffsetDateTime::now_utc())))
    }

    pub(super) fn active_token_limit_reached(db: &Connection, session: SessionId) -> Result<bool> {
        // The session/kind index skips streaming chunks. A budget can be set
        // after earlier turns, so lifetime totals are not the allowance used.
        db.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM session_budget_projection b
                JOIN active_turn_projection a USING (session_id)
                WHERE b.session_id=?1 AND b.max_tokens IS NOT NULL
                AND b.tokens_used + COALESCE((
                    SELECT SUM(json_extract(event_json, '$.payload.CompletionFinished.usage.total_tokens'))
                    FROM events WHERE session_id=?1 AND event_kind='completion.finished'
                    AND seq_id > MAX(a.started_seq_id, COALESCE((
                        SELECT MAX(seq_id) FROM events
                        WHERE session_id=?1 AND event_kind='budget.checkpoint'
                    ), 0))
                ), 0) >= b.max_tokens
            )",
            [session.to_string()], |row| row.get(0)
        ).map_err(storage_error)
    }

    /// Check and acquire all overlapping cost scopes in the request append
    /// transaction. A completed call with a missing price releases its slot.
    /// Recovery releases abandoned requests by terminalizing their turn owner.
    pub fn admit_completion(&mut self, request: &EventEnvelope) -> Result<CompletionAdmission> {
        let turn = request
            .turn_id
            .ok_or_else(|| BelltowerError::InvalidState("completion requires a turn".into()))?;
        if !matches!(&request.payload, EventPayload::CompletionRequested { .. }) {
            return Err(BelltowerError::InvalidState(
                "expected completion.requested".into(),
            ));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        Self::ensure_active_turn_owner_in_tx(&tx, request.session_id, request.branch_id, turn)?;
        if Self::cancel_requested_in_tx(&tx, request.session_id)? {
            return Ok(CompletionAdmission::Cancelled);
        }
        if Self::active_token_limit_reached(&tx, request.session_id)? {
            return Ok(CompletionAdmission::Exhausted(request.session_id));
        }
        let scopes = Self::budget_scopes_with(&tx, request.session_id)?;
        let now = OffsetDateTime::now_utc();
        if let Some(scope) = scopes.iter().find(|scope| scope.exhausted(now)) {
            return Ok(CompletionAdmission::Exhausted(scope.session_id));
        }
        for scope in scopes {
            if scope.max_cost_usd.is_some()
                && Self::scope_has_active_request(&tx, scope.session_id)?
            {
                return Ok(CompletionAdmission::Busy);
            }
        }
        let seq = Self::append_event_in_tx(&tx, request)?;
        Self::register_receipt_recovery(&tx, request, turn)?;
        tx.commit().map_err(storage_error)?;
        Ok(CompletionAdmission::Admitted(seq))
    }

    fn scope_has_active_request(connection: &Connection, scope_id: SessionId) -> Result<bool> {
        connection.query_row(
            "WITH RECURSIVE subtree(id) AS (SELECT ?1 UNION
                 SELECT session_id FROM sessions JOIN subtree ON parent_session_id = id)
             SELECT EXISTS(SELECT 1 FROM active_turn_projection a JOIN subtree ON id = a.session_id
               JOIN events r ON r.session_id = a.session_id AND r.seq_id >= a.started_seq_id
                  AND r.event_kind = 'completion.requested' AND json_extract(r.event_json,'$.turn_id') = a.turn_id
               WHERE NOT EXISTS(SELECT 1 FROM events f WHERE f.session_id = a.session_id
                 AND f.seq_id > r.seq_id AND f.event_kind = 'completion.finished'
                 AND json_extract(f.event_json,'$.turn_id') = a.turn_id
                 AND json_extract(f.event_json,'$.payload.CompletionFinished.llm_call_ordinal') =
                     json_extract(r.event_json,'$.payload.CompletionRequested.llm_call_ordinal')))",
             [scope_id.to_string()], |row| row.get(0)
        ).map_err(storage_error)
    }
}
