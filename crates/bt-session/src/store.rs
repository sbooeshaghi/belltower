use crate::migration::{NodeClaim, migrate_claimed};
use crate::{CompletionCostReprojector, ReprojectionReport, StoredSessionEvent};
use bt_core::{
    ApprovalScope, BelltowerError, BranchHead, BranchId, BranchRecord, BudgetConfig, ConnectionId,
    EventEnvelope, EventPayload, MAX_RELATED_SESSION_DEPTH, MAX_RELATED_SESSION_DESCENDANTS,
    Message, RelatedSessionDeliveryMode, RelatedSessionMessage, RelatedSessionMessageDirection,
    RelatedSessionMessageId, RelatedSessionMessageKind, RelatedSessionMessageReceipt,
    RelatedSessionMessageRecord, RelatedSessionMessageSettlement, RelatedSessionMessageStatus,
    RelatedSessionSettlementReceipt, Result, Role, SessionId, SessionRecord,
    SessionSettingsSnapshot, SessionToolMode, SpanKind, ToolCallId, ToolOperationContext, TurnId,
    TurnInspection, TurnStartSource,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::HashSet;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;

const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

// Match the web composer's 56-character title including the ellipsis.
fn chat_title(text: &str) -> Option<String> {
    let mut title = String::new();
    for word in text.split_whitespace() {
        if !title.is_empty() {
            title.push(' ');
        }
        title.extend(word.chars().take(57));
        if title.chars().count() > 56 {
            let prefix: String = title.chars().take(55).collect();
            return Some(format!("{}…", prefix.trim_end()));
        }
    }
    (!title.is_empty()).then_some(title)
}

fn parse_related_message_status(value: &str) -> Result<RelatedSessionMessageStatus> {
    match value {
        "delivered" => Ok(RelatedSessionMessageStatus::Delivered),
        "pending" => Ok(RelatedSessionMessageStatus::Pending),
        "claimed" => Ok(RelatedSessionMessageStatus::Claimed),
        "dropped" => Ok(RelatedSessionMessageStatus::Dropped),
        other => Err(BelltowerError::Storage(format!(
            "unknown related-session message status `{other}`"
        ))),
    }
}

fn parse_related_message_record(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<RelatedSessionMessageRecord> {
    let message_json: String = row.get(0)?;
    let direction: String = row.get(1)?;
    let status: String = row.get(2)?;
    let event_id: String = row.get(3)?;
    let counterpart_event_id: String = row.get(4)?;
    let resulting_turn_id: Option<String> = row.get(6)?;
    let resolved_at: Option<String> = row.get(7)?;
    let settlement_event_id: Option<String> = row.get(8)?;
    let settlement_reply_message_id: Option<String> = row.get(9)?;
    let settlement_reply_kind: Option<String> = row.get(10)?;
    let settling_turn_id: Option<String> = row.get(11)?;
    let settlement_seq_id: Option<i64> = row.get(12)?;
    let settled_at: Option<String> = row.get(13)?;
    let settlement = match (
        settlement_event_id,
        settlement_reply_message_id,
        settlement_reply_kind,
        settling_turn_id,
        settlement_seq_id,
        settled_at,
    ) {
        (
            Some(event_id),
            Some(reply_message_id),
            Some(reply_kind),
            Some(turn_id),
            Some(seq_id),
            Some(settled_at),
        ) => Some(RelatedSessionMessageSettlement {
            obligation_message_id: serde_json::from_str::<RelatedSessionMessage>(&message_json)
                .map_err(to_sql_conversion)?
                .message_id,
            reply_message_id: reply_message_id.parse().map_err(to_sql_conversion)?,
            reply_kind: serde_json::from_str(&reply_kind).map_err(to_sql_conversion)?,
            settling_turn_id: turn_id.parse().map_err(to_sql_conversion)?,
            settlement_event_id: event_id.parse().map_err(to_sql_conversion)?,
            settlement_seq_id: seq_id,
            settled_at: parse_time(settled_at)?,
        }),
        (None, None, None, None, None, None) => None,
        _ => {
            return Err(to_sql_conversion(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "related-session settlement projection is incomplete",
            )));
        }
    };
    Ok(RelatedSessionMessageRecord {
        message: serde_json::from_str(&message_json).map_err(to_sql_conversion)?,
        direction: match direction.as_str() {
            "sent" => RelatedSessionMessageDirection::Sent,
            "received" => RelatedSessionMessageDirection::Received,
            other => {
                return Err(to_sql_conversion(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("unknown related-session message direction `{other}`"),
                )));
            }
        },
        status: parse_related_message_status(&status).map_err(to_sql_conversion)?,
        event_id: event_id.parse().map_err(to_sql_conversion)?,
        counterpart_event_id: counterpart_event_id.parse().map_err(to_sql_conversion)?,
        seq_id: row.get(5)?,
        resulting_turn_id: resulting_turn_id
            .map(|turn_id| turn_id.parse().map_err(to_sql_conversion))
            .transpose()?,
        resolved_at: resolved_at.map(parse_time).transpose()?,
        settlement,
    })
}

#[derive(Debug)]
pub struct SqliteSessionStore {
    connection: Connection,
    _controller_lock: Option<File>,
    // Fields drop in declaration order. Keep ownership through SQLite close.
    node_claim: Option<Arc<NodeClaim>>,
}

mod codec;
use codec::{
    approval_status, count_query, format_time, load_session_event_log_from_connection,
    optional_i64_query, parse_branch_record, parse_raw_chunk_record, parse_session_record,
    parse_session_tool_mode, parse_time, queued_message_resolution_status, session_status_to_str,
    session_tool_mode_to_str, span_kind_to_str, steer_resolution_status, storage_error,
    to_sql_conversion,
};
mod admission;
mod billing;
pub use billing::{SessionTelemetrySnapshot, UsageCacheUpdates};

/// Distinguish unsent drafts from conversations with no incoming messages.
#[derive(Default)]
pub struct ChatActivity {
    pub incoming: std::collections::BTreeMap<SessionId, i64>,
    pub agent_replies: std::collections::BTreeMap<SessionId, i64>,
    pub empty: Vec<SessionId>,
}
mod execution;
pub use execution::ExecutionWindow;
pub(crate) use execution::backfill_execution_index;
mod capture;
mod chat_window;
mod paging;
pub(crate) use chat_window::{CHAT_INDEX_FILTER, CHAT_MESSAGE_FILTER, CHAT_STREAM_FILTER};
use paging::visible_branch_ranges;
mod attachments;
mod budget;
mod delegation;
pub use attachments::JournalCommit;
pub use budget::CompletionAdmission;
mod projections;
mod tools;
pub(crate) use tools::rebuild_tool_projections;
mod reports;
mod search;
use admission::{
    validate_queued_continuation_events, validate_resumed_continuation_events,
    validate_steer_continuation_events, validate_turn_admission_events,
};
mod types;
pub use types::{
    ApprovalProjection, ChunkPage, CommittedBudgetCheckpoint, CommittedBudgetConfiguration,
    CommittedSessionSettingsUpdate, ContextManifestProjection, ContextMessageRecord,
    ContinuationClaim, CostSummaryProjection, PlanProjection, QueuedMessageProjection,
    RawChunkInsert, RawChunkRecord, RecordedOperatorCommandRecord, RelatedMessageProjection,
    ResumedContinuationKind, ReusableApprovalProjection, SequencedMessageRecord,
    SessionBudgetProjection, SessionControlProjection, SessionInspectionMetrics,
    SessionSettingsRevisionProjection, SessionTurnAdmission, SteerProjection,
    ToolOperationRecoveryRecord, ToolRunProjection, TranscriptPage, TurnRecoveryRecord,
    UserMessageReceipt, VisibleRelatedMessage,
};

impl SqliteSessionStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open(path).map_err(storage_error)?;
        Self::from_connection(connection, None)
    }

    /// Only the controller may recover unfinished work. Readers and exporters can open normally.
    pub fn open_for_controller(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let connection = Connection::open(path).map_err(storage_error)?;
        if connection.path() == Some("") {
            return Self::from_connection(connection, None);
        }
        let database = connection
            .path()
            .map(Path::new)
            .unwrap_or(path)
            .canonicalize()?;
        let mut lock_path = database.clone();
        lock_path.as_mut_os_string().push(".controller.lock");
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        match lock.try_lock() {
            Ok(()) => Self::from_connection(connection, Some(lock)),
            Err(std::fs::TryLockError::WouldBlock) => Err(BelltowerError::JournalInUse(database)),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn from_connection(connection: Connection, controller_lock: Option<File>) -> Result<Self> {
        let node_claim = NodeClaim::for_database(&connection)
            .map_err(storage_error)?
            .map(Arc::new);
        let store = Self {
            connection,
            _controller_lock: controller_lock,
            node_claim,
        };
        store
            .connection
            .busy_timeout(SQLITE_BUSY_TIMEOUT)
            .map_err(storage_error)?;
        migrate_claimed(&store.connection, store.node_claim.as_deref()).map_err(storage_error)?;
        Ok(store)
    }

    /// Bind before recovering interrupted work. Older journals belong to local execution.
    pub fn bind_workspace(&mut self, target: &str) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT target FROM workspace_binding WHERE singleton=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)?;
        let has_sessions: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM sessions)", [], |row| {
                row.get(0)
            })
            .map_err(storage_error)?;
        let previous = existing.as_deref().or(has_sessions.then_some("local"));
        if let Some(previous) = previous
            && previous != target
        {
            return Err(BelltowerError::Config(format!(
                "journal belongs to workspace {previous}, requested {target}"
            )));
        }
        tx.execute(
            "INSERT OR IGNORE INTO workspace_binding VALUES (1, ?1)",
            [target],
        )
        .map_err(storage_error)?;
        tx.commit().map_err(storage_error)
    }

    /// Independent reader for a consistent export while the runtime continues writing.
    pub fn independent_reader(&self) -> Result<Option<Self>> {
        let Some(path) = self.connection.path().filter(|p| !p.is_empty()) else {
            return Ok(None);
        };
        let path = Path::new(path);
        let connection =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(storage_error)?;
        connection
            .busy_timeout(SQLITE_BUSY_TIMEOUT)
            .map_err(storage_error)?;
        Ok(Some(Self {
            connection,
            _controller_lock: None,
            node_claim: self.node_claim.clone(),
        }))
    }

    pub(crate) fn read_export_snapshot<T>(
        &self,
        session_id: SessionId,
        read: impl FnOnce() -> Result<T>,
    ) -> Result<(SessionRecord, T)> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let session = self
            .load_session(session_id)?
            .ok_or_else(|| BelltowerError::NotFound("session not found".to_owned()))?;
        let view = read()?;
        tx.commit().map_err(storage_error)?;
        Ok((session, view))
    }

    pub fn freeze_task_evidence(&self, root: SessionId, directory: &Path) -> Result<()> {
        self.freeze_task_evidence_with_artifacts(root, directory, &Default::default())
    }

    pub fn freeze_task_evidence_with_artifacts(
        &self,
        root: SessionId,
        directory: &Path,
        root_options: &crate::SessionBundleExportOptions,
    ) -> Result<()> {
        self.freeze_task_bundles(root, directory, root_options, false)
    }

    /// Repackage a task offline, retaining checkpoint assets from unchanged imports.
    pub fn repack_task_evidence(&self, root: SessionId, directory: &Path) -> Result<()> {
        self.freeze_task_bundles(root, directory, &Default::default(), true)
    }

    fn freeze_task_bundles(
        &self,
        root: SessionId,
        directory: &Path,
        root_options: &crate::SessionBundleExportOptions,
        preserve_imported_assets: bool,
    ) -> Result<()> {
        let trace_only = crate::SessionBundleExportOptions::default();
        let snapshot = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let session = self
            .load_session(root)?
            .ok_or_else(|| BelltowerError::NotFound(format!("session {root}")))?;
        if session.parent_session_id.is_some() {
            return Err(BelltowerError::InvalidState(
                "select the task root to export".into(),
            ));
        }
        let mut pending = vec![root];
        let mut seen = HashSet::new();
        let mut children = self
            .connection
            .prepare_cached("SELECT session_id FROM sessions WHERE parent_session_id = ?1")
            .map_err(storage_error)?;
        while let Some(id) = pending.pop() {
            if !seen.insert(id) || seen.len() > 256 {
                return Err(BelltowerError::InvalidState(
                    "cyclic or oversized task".into(),
                ));
            }
            crate::export::export_session_bundle_directory(
                self,
                id,
                &directory.join(id.to_string()),
                if id == root {
                    root_options
                } else {
                    &trace_only
                },
                preserve_imported_assets,
            )?;
            for row in children
                .query_map([id.to_string()], |row| row.get::<_, String>(0))
                .map_err(storage_error)?
            {
                pending.push(
                    row.map_err(storage_error)?
                        .parse()
                        .map_err(|_| BelltowerError::Storage("invalid child session ID".into()))?,
                );
            }
        }
        snapshot.commit().map_err(storage_error)
    }

    pub fn open_in_memory() -> Result<Self> {
        let connection = Connection::open_in_memory().map_err(storage_error)?;
        Self::from_connection(connection, None)
    }

    /// Claim a host-generated root before allocating its folder. An existing
    /// claim with a different creator or input never discloses the root.
    pub fn reserve_private_chat(
        &self,
        request_id: &str,
        input: &[u8],
    ) -> Result<Option<SessionId>> {
        use sha2::{Digest, Sha256};
        let fingerprint = Sha256::digest(input);
        self.connection
            .execute(
                "INSERT INTO private_chat_requests(request_id, fingerprint, session_id)
                 VALUES (?1, ?2, ?3) ON CONFLICT(request_id) DO NOTHING",
                params![request_id, &fingerprint[..], SessionId::new().to_string()],
            )
            .map_err(storage_error)?;
        self.connection
            .query_row(
                "SELECT session_id FROM private_chat_requests WHERE request_id=?1 AND fingerprint=?2",
                params![request_id, &fingerprint[..]],
                |row| row.get::<_, String>(0)?.parse().map_err(to_sql_conversion),
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn create_session(&mut self, session: &SessionRecord, branch: &BranchRecord) -> Result<()> {
        self.create_session_with_events(session, branch, &[])?;
        Ok(())
    }

    pub fn create_session_with_events(
        &mut self,
        session: &SessionRecord,
        branch: &BranchRecord,
        events: &[EventEnvelope],
    ) -> Result<Vec<i64>> {
        if events.iter().any(|event| {
            event.session_id != session.session_id || event.branch_id != branch.branch_id
        }) {
            return Err(BelltowerError::InvalidState(
                "initial events must belong to the new session".into(),
            ));
        }
        let tx = self.connection.transaction().map_err(storage_error)?;
        Self::insert_session_in_tx(&tx, session)?;
        Self::insert_session_settings_revision_in_tx(&tx, session)?;
        Self::insert_branch_in_tx(&tx, branch)?;
        let seq_ids = Self::append_events_in_tx(&tx, events)?;
        tx.commit().map_err(storage_error)?;
        Ok(seq_ids)
    }

    pub fn commit_child_session_spawn(
        &mut self,
        child_session: &SessionRecord,
        child_branch: &BranchRecord,
        spawn_requested: &EventEnvelope,
        child_started: &EventEnvelope,
        child_handoff: &EventEnvelope,
        spawn_completed: &EventEnvelope,
    ) -> Result<Vec<i64>> {
        self.commit_child_session_spawn_transition(
            child_session,
            child_branch,
            spawn_requested,
            child_started,
            child_handoff,
            spawn_completed,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_child_session_spawn_with_initial_message(
        &mut self,
        child_session: &SessionRecord,
        child_branch: &BranchRecord,
        spawn_requested: &EventEnvelope,
        child_started: &EventEnvelope,
        child_handoff: &EventEnvelope,
        spawn_completed: &EventEnvelope,
        sent: &EventEnvelope,
        received: &EventEnvelope,
    ) -> Result<Vec<i64>> {
        self.commit_child_session_spawn_transition(
            child_session,
            child_branch,
            spawn_requested,
            child_started,
            child_handoff,
            spawn_completed,
            Some((sent, received)),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_child_session_spawn_transition(
        &mut self,
        child_session: &SessionRecord,
        child_branch: &BranchRecord,
        spawn_requested: &EventEnvelope,
        child_started: &EventEnvelope,
        child_handoff: &EventEnvelope,
        spawn_completed: &EventEnvelope,
        initial_message: Option<(&EventEnvelope, &EventEnvelope)>,
        configuration: Option<(&EventEnvelope, Option<&EventEnvelope>)>,
    ) -> Result<Vec<i64>> {
        let objective = child_session.objective.as_deref().ok_or_else(|| {
            BelltowerError::InvalidState("child session spawn requires an objective".to_owned())
        })?;
        let parent_session_id = child_session.parent_session_id.ok_or_else(|| {
            BelltowerError::InvalidState("child session spawn requires a parent session".to_owned())
        })?;
        let parent_branch_id = child_session.parent_branch_id.ok_or_else(|| {
            BelltowerError::InvalidState("child session spawn requires a parent branch".to_owned())
        })?;
        let child_connection_id = child_session.connection_id.to_string();
        let valid_scope = child_branch.session_id == child_session.session_id
            && spawn_requested.session_id == parent_session_id
            && spawn_requested.branch_id == parent_branch_id
            && spawn_requested.turn_id == child_session.parent_turn_id
            && child_started.session_id == child_session.session_id
            && child_started.branch_id == child_branch.branch_id
            && child_started.turn_id.is_none()
            && child_handoff.session_id == child_session.session_id
            && child_handoff.branch_id == child_branch.branch_id
            && child_handoff.turn_id.is_none()
            && spawn_completed.session_id == parent_session_id
            && spawn_completed.branch_id == parent_branch_id
            && spawn_completed.turn_id == child_session.parent_turn_id;
        let valid_payloads = matches!(
            &spawn_requested.payload,
            EventPayload::SessionSpawnRequested {
                child_session_id,
                objective: event_objective,
                connection_id,
                model_id,
            } if *child_session_id == child_session.session_id
                && event_objective == objective
                && connection_id == &child_connection_id
                && model_id == &child_session.model_id
        ) && matches!(
            &child_started.payload,
            EventPayload::SessionStarted {
                project_root,
                connection_id,
            } if project_root == child_session.project_root.as_str()
                && connection_id == &child_connection_id
        ) && matches!(
            &child_handoff.payload,
            EventPayload::SessionHandoffRecorded {
                parent_session_id: event_parent_session_id,
                parent_branch_id: event_parent_branch_id,
                parent_turn_id,
                objective: event_objective,
                summary,
            } if *event_parent_session_id == parent_session_id
                && *event_parent_branch_id == parent_branch_id
                && *parent_turn_id == child_session.parent_turn_id
                && event_objective == objective
                && summary == objective
        ) && matches!(
            &spawn_completed.payload,
            EventPayload::SessionSpawned {
                child_session_id,
                child_branch_id,
                objective: event_objective,
            } if *child_session_id == child_session.session_id
                && *child_branch_id == child_branch.branch_id
                && event_objective == objective
        );
        if !valid_scope || !valid_payloads {
            return Err(BelltowerError::InvalidState(
                "child session spawn events do not match the canonical parent/child records"
                    .to_owned(),
            ));
        }

        if let Some((sent, received)) = initial_message {
            let message = Self::validate_related_session_message_envelopes(sent, received)?;
            if message.source_session_id != parent_session_id
                || message.source_branch_id != parent_branch_id
                || message.destination_session_id != child_session.session_id
                || message.destination_branch_id != child_branch.branch_id
                || !matches!(message.delivery_mode, RelatedSessionDeliveryMode::Wake)
            {
                return Err(BelltowerError::InvalidState(
                    "initial child message does not match the canonical spawn".to_owned(),
                ));
            }
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let child_allowance = child_started
            .attributes
            .get(bt_core::SPAWN_MAX_DESCENDANTS_ATTRIBUTE)
            .map(|value| serde_json::from_value::<u32>(value.clone()))
            .transpose()?;
        Self::spawn_capacity_with(&tx, parent_session_id)?.admit(child_allowance)?;
        if Self::session_budget_exhausted_in_tx(&tx, parent_session_id)? {
            return Err(BelltowerError::Protocol(
                "session budget exhausted before child spawn".into(),
            ));
        }
        Self::insert_session_in_tx(&tx, child_session)?;
        Self::insert_session_settings_revision_in_tx(&tx, child_session)?;
        Self::insert_branch_in_tx(&tx, child_branch)?;
        let mut events = vec![
            spawn_requested.clone(),
            child_started.clone(),
            child_handoff.clone(),
            spawn_completed.clone(),
        ];
        if let Some((sent, received)) = initial_message {
            let message = Self::validate_related_session_message_envelopes(sent, received)?;
            Self::ensure_related_session_message_constraints_in_tx(&tx, message)?;
            events.push(sent.clone());
            events.push(received.clone());
        }
        if let Some((event, cancel)) = configuration {
            if event.session_id != child_session.session_id
                || event.branch_id != child_branch.branch_id
                || !matches!(&event.payload, EventPayload::BudgetConfigured { .. })
            {
                return Err(BelltowerError::InvalidState(
                    "invalid child budget configuration".into(),
                ));
            }
            events.push(event.clone());
            if let Some(cancel) = cancel {
                if cancel.session_id != child_session.session_id
                    || cancel.branch_id != child_branch.branch_id
                    || !matches!(&cancel.payload, EventPayload::SessionCancelled { reason } if reason == "budget_exhausted")
                {
                    return Err(BelltowerError::InvalidState(
                        "invalid initial budget cancellation".into(),
                    ));
                }
                events.push(cancel.clone());
            }
        }
        let seq_ids = Self::append_events_in_tx(&tx, &events)?;
        tx.commit().map_err(storage_error)?;
        Ok(seq_ids)
    }

    pub fn commit_related_session_message(
        &mut self,
        sent: &EventEnvelope,
        received: &EventEnvelope,
    ) -> Result<RelatedSessionMessageReceipt> {
        let sent_message = Self::validate_related_session_message_envelopes(sent, received)?;

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if let Some(receipt) = Self::load_related_message_receipt_in_tx(
            &tx,
            sent_message.source_session_id,
            sent_message.destination_session_id,
            sent_message.message_id,
            Some(sent_message),
        )? {
            tx.commit().map_err(storage_error)?;
            return Ok(receipt);
        }

        if sent_message.kind == RelatedSessionMessageKind::Progress
            && let Some(turn) = sent_message.caused_by_turn_id
        {
            let previous: Option<String> = tx
                .query_row(
                    "SELECT message_json FROM related_session_message_projection
                 WHERE session_id = ?1 AND direction = 'sent' AND source_branch_id = ?2
                   AND caused_by_turn_id = ?3 AND destination_session_id = ?4
                   AND destination_branch_id = ?5 AND in_reply_to IS ?6
                 ORDER BY source_seq DESC LIMIT 1",
                    params![
                        sent_message.source_session_id.to_string(),
                        sent_message.source_branch_id.to_string(),
                        turn.to_string(),
                        sent_message.destination_session_id.to_string(),
                        sent_message.destination_branch_id.to_string(),
                        sent_message.in_reply_to.map(|id| id.to_string())
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage_error)?;
            if let Some(previous) = previous {
                let prior: RelatedSessionMessage = serde_json::from_str(&previous)?;
                if prior.kind == sent_message.kind
                    && prior.text == sent_message.text
                    && prior.delivery_mode == sent_message.delivery_mode
                    && prior.artifact_refs == sent_message.artifact_refs
                {
                    return Self::load_related_message_receipt_in_tx(
                        &tx,
                        prior.source_session_id,
                        prior.destination_session_id,
                        prior.message_id,
                        Some(&prior),
                    )?
                    .ok_or_else(|| {
                        BelltowerError::InvalidState("missing progress receipt".into())
                    });
                }
            }
        }

        Self::ensure_related_session_message_constraints_in_tx(&tx, sent_message)?;

        let sent_seq_id = Self::append_event_in_tx(&tx, sent)?;
        let received_seq_id = Self::append_event_in_tx(&tx, received)?;
        tx.commit().map_err(storage_error)?;
        Ok(RelatedSessionMessageReceipt {
            message_id: sent_message.message_id,
            sent_event_id: sent.event_id,
            sent_seq_id,
            received_event_id: received.event_id,
            received_seq_id,
            status: if matches!(sent_message.delivery_mode, RelatedSessionDeliveryMode::Wake) {
                RelatedSessionMessageStatus::Pending
            } else {
                RelatedSessionMessageStatus::Delivered
            },
        })
    }

    pub fn settle_related_session_message(
        &mut self,
        obligation_message_id: RelatedSessionMessageId,
        reply_sent: &EventEnvelope,
        reply_received: &EventEnvelope,
        settlement_event: &EventEnvelope,
    ) -> Result<RelatedSessionSettlementReceipt> {
        let reply = Self::validate_related_session_message_envelopes(reply_sent, reply_received)?;
        let EventPayload::RelatedSessionMessageSettled {
            message_id,
            reply_message_id,
            reply_kind,
            settling_turn_id,
        } = &settlement_event.payload
        else {
            return Err(BelltowerError::InvalidState(
                "related-session settlement requires a settlement event".to_owned(),
            ));
        };
        if *message_id != obligation_message_id
            || *reply_message_id != reply.message_id
            || *reply_kind != reply.kind
            || settlement_event.session_id != reply.source_session_id
            || settlement_event.branch_id != reply.source_branch_id
            || settlement_event.turn_id != Some(*settling_turn_id)
            || reply.caused_by_turn_id != Some(*settling_turn_id)
            || reply.in_reply_to != Some(obligation_message_id)
        {
            return Err(BelltowerError::InvalidState(
                "related-session settlement events do not describe one terminal reply".to_owned(),
            ));
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let obligation = tx
            .query_row(
                "SELECT message_json, direction, status, event_id, counterpart_event_id,
                        source_seq, resulting_turn_id, resolved_at, settlement_event_id,
                        settlement_reply_message_id, settlement_reply_kind, settling_turn_id,
                        settlement_seq, settled_at
                 FROM related_session_message_projection
                 WHERE session_id = ?1 AND message_id = ?2 AND direction = 'received'",
                params![
                    settlement_event.session_id.to_string(),
                    obligation_message_id.to_string(),
                ],
                parse_related_message_record,
            )
            .optional()
            .map_err(storage_error)?
            .ok_or_else(|| {
                BelltowerError::InvalidState(format!(
                    "related-session obligation {obligation_message_id} was not received by session {}",
                    settlement_event.session_id
                ))
            })?;

        if !obligation.message.accepts_terminal_reply(reply.kind) {
            return Err(BelltowerError::InvalidState(
                "reply kind cannot settle this related-session message".to_owned(),
            ));
        }
        if let Some(existing) = obligation.settlement {
            let reply_receipt = Self::load_related_message_receipt_in_tx(
                &tx,
                obligation.message.destination_session_id,
                obligation.message.source_session_id,
                existing.reply_message_id,
                None,
            )?
            .ok_or_else(|| {
                BelltowerError::InvalidState(format!(
                    "settlement for {obligation_message_id} references missing reply {}",
                    existing.reply_message_id
                ))
            })?;
            tx.commit().map_err(storage_error)?;
            return Ok(RelatedSessionSettlementReceipt {
                settlement: existing,
                reply: reply_receipt,
                newly_committed: false,
            });
        }

        if obligation.status != RelatedSessionMessageStatus::Claimed
            || obligation.resulting_turn_id.is_none()
            || reply.source_session_id != obligation.message.destination_session_id
            || reply.source_branch_id != obligation.message.destination_branch_id
            || reply.destination_session_id != obligation.message.source_session_id
            || reply.destination_branch_id != obligation.message.source_branch_id
        {
            return Err(BelltowerError::InvalidState(format!(
                "related-session message {obligation_message_id} is not a claimed reply obligation"
            )));
        }

        Self::ensure_related_session_message_constraints_in_tx(&tx, reply)?;
        let seq_ids = Self::append_events_in_tx(
            &tx,
            &[
                reply_sent.clone(),
                reply_received.clone(),
                settlement_event.clone(),
            ],
        )?;
        let [sent_seq_id, received_seq_id, settlement_seq_id] = seq_ids.as_slice() else {
            unreachable!("three settlement events always produce three sequence ids");
        };
        let settlement = RelatedSessionMessageSettlement {
            obligation_message_id,
            reply_message_id: reply.message_id,
            reply_kind: reply.kind,
            settling_turn_id: *settling_turn_id,
            settlement_event_id: settlement_event.event_id,
            settlement_seq_id: *settlement_seq_id,
            settled_at: settlement_event.occurred_at,
        };
        let reply_receipt = RelatedSessionMessageReceipt {
            message_id: reply.message_id,
            sent_event_id: reply_sent.event_id,
            sent_seq_id: *sent_seq_id,
            received_event_id: reply_received.event_id,
            received_seq_id: *received_seq_id,
            status: if reply.delivery_mode == RelatedSessionDeliveryMode::Wake {
                RelatedSessionMessageStatus::Pending
            } else {
                RelatedSessionMessageStatus::Delivered
            },
        };
        tx.commit().map_err(storage_error)?;
        Ok(RelatedSessionSettlementReceipt {
            settlement,
            reply: reply_receipt,
            newly_committed: true,
        })
    }

    fn validate_related_session_message_envelopes<'a>(
        sent: &'a EventEnvelope,
        received: &EventEnvelope,
    ) -> Result<&'a RelatedSessionMessage> {
        let (
            EventPayload::RelatedSessionMessageRecorded {
                direction: RelatedSessionMessageDirection::Sent,
                counterpart_event_id: sent_counterpart,
                message: sent_message,
            },
            EventPayload::RelatedSessionMessageRecorded {
                direction: RelatedSessionMessageDirection::Received,
                counterpart_event_id: received_counterpart,
                message: received_message,
            },
        ) = (&sent.payload, &received.payload)
        else {
            return Err(BelltowerError::InvalidState(
                "related-session delivery requires one sent and one received event".to_owned(),
            ));
        };
        if sent_message != received_message
            || sent.event_id != *received_counterpart
            || received.event_id != *sent_counterpart
            || sent.session_id != sent_message.source_session_id
            || sent.branch_id != sent_message.source_branch_id
            || sent.turn_id != sent_message.caused_by_turn_id
            || received.session_id != sent_message.destination_session_id
            || received.branch_id != sent_message.destination_branch_id
            || received.turn_id.is_some()
            || sent_message.text.trim().is_empty()
        {
            return Err(BelltowerError::InvalidState(
                "related-session delivery envelopes do not match the canonical message".to_owned(),
            ));
        }
        Ok(sent_message)
    }

    /// Walks to the lineage root inside the delivery transaction so the
    /// same-tree constraint is checked against committed parent links.
    fn lineage_root_in_tx(tx: &Transaction<'_>, session_id: SessionId) -> Result<SessionId> {
        let mut visited = std::collections::HashSet::new();
        let mut cursor = session_id;
        visited.insert(cursor);
        while let Some(parent) = Self::parent_session_id_in_tx(tx, cursor)? {
            if !visited.insert(parent) {
                return Err(BelltowerError::InvalidState(
                    "session lineage contains a cycle".to_owned(),
                ));
            }
            cursor = parent;
        }
        Ok(cursor)
    }

    fn ensure_related_session_message_constraints_in_tx(
        tx: &Transaction<'_>,
        message: &RelatedSessionMessage,
    ) -> Result<()> {
        // Messaging is tree-scoped: any two distinct sessions sharing a
        // lineage root may exchange messages (parent-child, siblings,
        // cousins); nothing crosses trees and nothing messages itself.
        if message.source_session_id == message.destination_session_id
            || Self::lineage_root_in_tx(tx, message.source_session_id)?
                != Self::lineage_root_in_tx(tx, message.destination_session_id)?
        {
            return Err(BelltowerError::Protocol(
                "related-session messages are limited to sessions in the same lineage tree"
                    .to_owned(),
            ));
        }
        Self::ensure_branch_owner_in_tx(tx, message.source_session_id, message.source_branch_id)?;
        Self::ensure_branch_owner_in_tx(
            tx,
            message.destination_session_id,
            message.destination_branch_id,
        )?;
        if let Some(turn_id) = message.caused_by_turn_id {
            let owns_causal_turn: i64 = tx
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM active_turn_projection
                        WHERE session_id = ?1 AND branch_id = ?2 AND turn_id = ?3
                        UNION ALL
                        SELECT 1 FROM turn_projection
                        WHERE session_id = ?1 AND branch_id = ?2 AND turn_id = ?3
                    )",
                    params![
                        message.source_session_id.to_string(),
                        message.source_branch_id.to_string(),
                        turn_id.to_string(),
                    ],
                    |row| row.get(0),
                )
                .map_err(storage_error)?;
            if owns_causal_turn == 0 {
                return Err(BelltowerError::Protocol(
                    "related-session message causal turn does not belong to the sender".to_owned(),
                ));
            }
        }
        if let Some(reply_id) = message.in_reply_to {
            let original_raw: Option<String> = tx
                .query_row(
                    "SELECT message_json
                     FROM related_session_message_projection
                     WHERE session_id = ?1 AND message_id = ?2 AND direction = 'received'",
                    params![message.source_session_id.to_string(), reply_id.to_string(),],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage_error)?;
            let Some(original_raw) = original_raw else {
                return Err(BelltowerError::Protocol(
                    "related-session reply target was not received by the sender".to_owned(),
                ));
            };
            let original: RelatedSessionMessage = serde_json::from_str(&original_raw)?;
            if message.source_session_id != original.destination_session_id
                || message.source_branch_id != original.destination_branch_id
                || message.destination_session_id != original.source_session_id
                || message.destination_branch_id != original.source_branch_id
            {
                return Err(BelltowerError::Protocol(
                    "related-session reply must reverse the original session and branch edge"
                        .to_owned(),
                ));
            }
        }
        Ok(())
    }

    fn parent_session_id_in_tx(
        tx: &Transaction<'_>,
        session_id: SessionId,
    ) -> Result<Option<SessionId>> {
        let raw = tx
            .query_row(
                "SELECT parent_session_id FROM sessions WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(storage_error)?
            .ok_or_else(|| BelltowerError::NotFound(format!("session `{session_id}`")))?;
        raw.map(|value| {
            value.parse().map_err(|error| {
                BelltowerError::Storage(format!("invalid parent session id `{value}`: {error}"))
            })
        })
        .transpose()
    }

    fn ensure_branch_owner_in_tx(
        tx: &Transaction<'_>,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<()> {
        let owns_branch: i64 = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM branches WHERE branch_id = ?1 AND session_id = ?2)",
                params![branch_id.to_string(), session_id.to_string()],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if owns_branch == 0 {
            return Err(BelltowerError::Protocol(format!(
                "branch `{branch_id}` does not belong to session `{session_id}`"
            )));
        }
        Ok(())
    }

    fn load_related_message_receipt_in_tx(
        tx: &Transaction<'_>,
        source_session_id: SessionId,
        destination_session_id: SessionId,
        message_id: RelatedSessionMessageId,
        expected: Option<&RelatedSessionMessage>,
    ) -> Result<Option<RelatedSessionMessageReceipt>> {
        let sent = tx
            .query_row(
                "SELECT event_id, counterpart_event_id, message_json, source_seq
                 FROM related_session_message_projection
                 WHERE session_id = ?1 AND message_id = ?2 AND direction = 'sent'",
                params![source_session_id.to_string(), message_id.to_string()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(storage_error)?;
        let Some((sent_event_id, received_event_id, message_json, sent_seq_id)) = sent else {
            return Ok(None);
        };
        let stored_message: RelatedSessionMessage = serde_json::from_str(&message_json)?;
        if expected.is_some_and(|expected| expected != &stored_message) {
            return Err(BelltowerError::Protocol(format!(
                "related-session message id `{message_id}` was reused with different content"
            )));
        }
        let (received_seq_id, status) = tx
            .query_row(
                "SELECT source_seq, status FROM related_session_message_projection
                 WHERE session_id = ?1 AND message_id = ?2 AND direction = 'received'",
                params![destination_session_id.to_string(), message_id.to_string()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .map_err(storage_error)?;
        Ok(Some(RelatedSessionMessageReceipt {
            message_id,
            sent_event_id: sent_event_id.parse().map_err(|error| {
                BelltowerError::Storage(format!("invalid related message event id: {error}"))
            })?,
            sent_seq_id,
            received_event_id: received_event_id.parse().map_err(|error| {
                BelltowerError::Storage(format!("invalid related message event id: {error}"))
            })?,
            received_seq_id,
            status: parse_related_message_status(&status)?,
        }))
    }

    pub fn import_session_with_raw_chunks_and_events<F>(
        &mut self,
        session: &SessionRecord,
        branches: &[BranchRecord],
        raw_chunks: &[RawChunkInsert],
        build_events: F,
    ) -> Result<(Vec<i64>, Vec<i64>)>
    where
        F: FnOnce(&[i64]) -> Result<Vec<EventEnvelope>>,
    {
        self.import_session_with_raw_chunks_events_and_assets(
            session,
            branches,
            raw_chunks,
            None,
            build_events,
        )
    }

    pub(crate) fn load_imported_bundle_assets(
        &self,
        session_id: SessionId,
    ) -> Result<Option<serde_json::Value>> {
        let raw: Option<String> = self
            .connection
            .query_row(
                "SELECT assets_json FROM imported_bundle_assets WHERE session_id = ?1",
                [session_id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)?;
        raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    pub(crate) fn import_session_with_raw_chunks_events_and_assets<F>(
        &mut self,
        session: &SessionRecord,
        branches: &[BranchRecord],
        raw_chunks: &[RawChunkInsert],
        assets: Option<&serde_json::Value>,
        build_events: F,
    ) -> Result<(Vec<i64>, Vec<i64>)>
    where
        F: FnOnce(&[i64]) -> Result<Vec<EventEnvelope>>,
    {
        let tx = self.connection.transaction().map_err(storage_error)?;
        Self::insert_session_in_tx(&tx, session)?;
        Self::insert_session_settings_revision_in_tx(&tx, session)?;
        for branch in branches {
            Self::insert_branch_in_tx(&tx, branch)?;
        }

        let mut raw_chunk_ids = Vec::with_capacity(raw_chunks.len());
        for raw_chunk in raw_chunks {
            raw_chunk_ids.push(Self::append_raw_chunk_in_tx(&tx, raw_chunk)?);
        }

        let events = build_events(&raw_chunk_ids)?;
        let mut seq_ids = Vec::with_capacity(events.len());
        for event in &events {
            seq_ids.push(Self::append_event_in_tx(&tx, event)?);
        }

        if let Some(assets) = assets {
            tx.execute(
                "INSERT INTO imported_bundle_assets (session_id, assets_json) VALUES (?1, ?2)",
                params![
                    session.session_id.to_string(),
                    serde_json::to_string(assets)?
                ],
            )
            .map_err(storage_error)?;
        }
        tx.commit().map_err(storage_error)?;
        Ok((raw_chunk_ids, seq_ids))
    }

    pub fn create_branch(&mut self, branch: &BranchRecord) -> Result<()> {
        Self::insert_branch_in_connection(&self.connection, branch)?;
        Ok(())
    }

    pub fn fork_branch(
        &mut self,
        branch: &BranchRecord,
        created: EventEnvelope,
        activate: bool,
        files_read: Vec<String>,
        files_modified: Vec<String>,
    ) -> Result<Vec<(EventEnvelope, i64)>> {
        if created.session_id != branch.session_id || created.branch_id != branch.branch_id {
            return Err(BelltowerError::InvalidState(
                "event does not belong to new branch".into(),
            ));
        }
        let mut events = Vec::new();
        if let Some(parent) = branch.parent_branch_id
            && let Some(items) =
                self.plan_at_fork(branch.session_id, parent, branch.parent_event_id)?
        {
            events.push(EventEnvelope::new(
                branch.session_id,
                branch.branch_id,
                SpanKind::Chain,
                EventPayload::PlanUpdated { items },
            ));
        }
        events.push(created);
        let branch_id = branch.branch_id;
        if let Some(summary) = &branch.summary {
            events.push(EventEnvelope::new(
                branch.session_id,
                branch_id,
                SpanKind::Chain,
                EventPayload::BranchSummarized {
                    branch_id,
                    summary: summary.clone(),
                    files_read,
                    files_modified,
                },
            ));
        }
        if activate {
            events.push(EventEnvelope::new(
                branch.session_id,
                branch_id,
                SpanKind::Chain,
                EventPayload::BranchActivated { branch_id },
            ));
        }
        let tx = self.connection.transaction().map_err(storage_error)?;
        Self::insert_branch_in_tx(&tx, branch)?;
        let mut committed = Vec::with_capacity(events.len());
        for event in events {
            let seq = Self::append_event_in_tx(&tx, &event)?;
            committed.push((event, seq));
        }
        if activate {
            Self::set_default_branch_in_tx(&tx, branch.session_id, branch.branch_id)?;
        }
        tx.commit().map_err(storage_error)?;
        Ok(committed)
    }

    fn latest_participants(
        db: &Connection,
        session: SessionId,
    ) -> Result<Option<bt_core::ParticipantDirectory>> {
        let previous: Option<String> = db.query_row(
            "SELECT event_json FROM events WHERE session_id=?1 AND event_kind='session.participants.recorded' ORDER BY seq_id DESC LIMIT 1",
            [session.to_string()], |row| row.get(0)
        ).optional().map_err(storage_error)?;
        let Some(previous) = previous else {
            return Ok(None);
        };
        let EventPayload::SessionParticipantsRecorded { participants } =
            serde_json::from_str::<EventEnvelope>(&previous)?.payload
        else {
            return Err(BelltowerError::InvalidState(
                "invalid participant record".into(),
            ));
        };
        Ok(Some(participants))
    }

    /// A child without a recorded directory sees the labels of its root chat.
    pub fn participant_directory(
        &self,
        session: SessionId,
    ) -> Result<Option<bt_core::ParticipantDirectory>> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let mut labels = Self::latest_participants(&tx, session)?;
        if labels.is_none() {
            let root = Self::lineage_root_in_tx(&tx, session)?;
            if root != session {
                labels = Self::latest_participants(&tx, root)?;
            }
        }
        tx.commit().map_err(storage_error)?;
        Ok(labels)
    }

    /// Compare and record under one writer transaction, including across controllers.
    pub fn record_participants(
        &mut self,
        session: SessionId,
        branch: BranchId,
        participants: bt_core::ParticipantDirectory,
    ) -> Result<Option<(EventEnvelope, i64)>> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let record = Self::record_participants_in_tx(&tx, session, branch, participants)?;
        tx.commit().map_err(storage_error)?;
        Ok(record)
    }

    fn record_participants_in_tx(
        tx: &Transaction<'_>,
        session: SessionId,
        branch: BranchId,
        participants: bt_core::ParticipantDirectory,
    ) -> Result<Option<(EventEnvelope, i64)>> {
        if Self::latest_participants(tx, session)?.as_ref() == Some(&participants) {
            return Ok(None);
        }
        let event = EventEnvelope::new(
            session,
            branch,
            bt_core::SpanKind::Session,
            EventPayload::SessionParticipantsRecorded { participants },
        );
        let seq = Self::append_event_in_tx(tx, &event)?;
        Ok(Some((event, seq)))
    }

    /// A stale Stop must never latch onto a paused decision or a successor turn.
    /// Resolve the target and record the request under one writer transaction.
    pub fn request_cancellation(
        &self,
        session: SessionId,
        branch: BranchId,
        expected: Option<TurnId>,
        reason: String,
    ) -> Result<Option<(EventEnvelope, i64)>> {
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let active = self.active_turn_claim(session)?;
        if expected.is_some_and(|turn| active != Some((branch, turn))) {
            return Ok(None);
        }
        if let Some((owner, _)) = active
            && owner != branch
        {
            return Err(BelltowerError::Protocol(format!(
                "branch {branch} does not own the active turn on branch {owner}"
            )));
        }
        if Self::awaiting_decision_in_tx(&tx, session)? {
            return Ok(None);
        }
        let mut event = EventEnvelope::new(
            session,
            branch,
            SpanKind::Agent,
            EventPayload::SessionCancelled { reason },
        );
        event.turn_id = active.map(|(_, turn)| turn);
        let seq = Self::append_event_in_tx(&tx, &event)?;
        tx.commit().map_err(storage_error)?;
        Ok(Some((event, seq)))
    }

    pub fn append_event(&mut self, event: &EventEnvelope) -> Result<i64> {
        Ok(self.commit_live_events(vec![event.clone()], None)?.seq_ids[0])
    }

    pub fn append_events(&mut self, events: &[EventEnvelope]) -> Result<Vec<i64>> {
        Ok(self.commit_live_events(events.to_vec(), None)?.seq_ids)
    }

    pub fn commit_active_turn_events(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        events: &[EventEnvelope],
    ) -> Result<Vec<i64>> {
        Ok(self
            .commit_live_events(events.to_vec(), Some((session_id, branch_id, turn_id)))?
            .seq_ids)
    }

    pub fn commit_turn_terminal_transition(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        terminal_events: &[EventEnvelope],
    ) -> Result<JournalCommit> {
        Self::validate_turn_terminal_events(session_id, branch_id, turn_id, terminal_events)?;
        self.commit_event_batch(
            terminal_events.to_vec(),
            Some((session_id, branch_id, turn_id)),
        )
    }

    pub fn commit_budget_checkpoint(
        &mut self,
        checkpoint: &EventEnvelope,
        cancellation: &EventEnvelope,
    ) -> Result<CommittedBudgetCheckpoint> {
        self.commit_budget_checkpoint_transition(checkpoint, cancellation, &[], false)
    }

    pub fn commit_budget_terminal_transition(
        &mut self,
        checkpoint: &EventEnvelope,
        cancellation: &EventEnvelope,
        terminal_events: &[EventEnvelope],
    ) -> Result<CommittedBudgetCheckpoint> {
        self.commit_budget_checkpoint_transition(checkpoint, cancellation, terminal_events, true)
    }

    fn commit_budget_checkpoint_transition(
        &mut self,
        checkpoint: &EventEnvelope,
        cancellation: &EventEnvelope,
        terminal_events: &[EventEnvelope],
        require_terminal_finish: bool,
    ) -> Result<CommittedBudgetCheckpoint> {
        if checkpoint.session_id != cancellation.session_id
            || checkpoint.branch_id != cancellation.branch_id
            || !matches!(&checkpoint.payload, EventPayload::BudgetCheckpoint { .. })
            || !matches!(&cancellation.payload, EventPayload::SessionCancelled { .. })
        {
            return Err(BelltowerError::InvalidState(
                "budget checkpoint transition contains inconsistent events".to_owned(),
            ));
        }
        if terminal_events.iter().any(|event| {
            event.session_id != checkpoint.session_id
                || event.branch_id != checkpoint.branch_id
                || event.turn_id != checkpoint.turn_id
        }) {
            return Err(BelltowerError::InvalidState(
                "budget terminal transition contains events outside the checkpoint turn".to_owned(),
            ));
        }
        if require_terminal_finish
            && !matches!(
                terminal_events.last().map(|event| &event.payload),
                Some(EventPayload::TurnFinished { turn_id, .. })
                    if Some(*turn_id) == checkpoint.turn_id
            )
        {
            return Err(BelltowerError::InvalidState(
                "budget terminal transition must end with turn.finished".to_owned(),
            ));
        }

        let turn_id = checkpoint.turn_id.ok_or_else(|| {
            BelltowerError::InvalidState(
                "budget checkpoint transition is missing a turn id".to_owned(),
            )
        })?;
        if require_terminal_finish {
            Self::validate_turn_terminal_events(
                checkpoint.session_id,
                checkpoint.branch_id,
                turn_id,
                terminal_events,
            )?;
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        Self::ensure_active_turn_owner_in_tx(
            &tx,
            checkpoint.session_id,
            checkpoint.branch_id,
            turn_id,
        )?;
        let checkpoint_seq_id = Self::append_event_in_tx(&tx, checkpoint)?;
        let exhausted = Self::session_budget_exhausted_in_tx(&tx, checkpoint.session_id)?;
        let cancellation_seq_id = exhausted
            .then(|| Self::append_event_in_tx(&tx, cancellation))
            .transpose()?;
        let mut terminal = JournalCommit::default();
        for event in terminal_events {
            terminal.append(&tx, event.clone())?;
        }
        tx.commit().map_err(storage_error)?;
        Ok(CommittedBudgetCheckpoint {
            checkpoint_seq_id,
            cancellation_seq_id,
            terminal,
            exhausted,
        })
    }

    pub fn commit_budget_configuration(
        &mut self,
        configuration: &EventEnvelope,
    ) -> Result<CommittedBudgetConfiguration> {
        if !matches!(
            &configuration.payload,
            EventPayload::BudgetConfigured { .. }
        ) {
            return Err(BelltowerError::InvalidState(
                "budget configuration transition contains inconsistent events".to_owned(),
            ));
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if Self::active_turn_exists_in_tx(&tx, configuration.session_id)? {
            return Err(BelltowerError::InvalidState(
                "session budget can only be configured while the session is idle".to_owned(),
            ));
        }
        let configuration_seq_id = Self::append_event_in_tx(&tx, configuration)?;
        // Derive both the stop and its scope from the newly committed limits.
        let cancellation = if let Some(scope) =
            Self::exhausted_budget_scope_in_tx(&tx, configuration.session_id)?
        {
            let event = EventEnvelope::new(
                configuration.session_id,
                configuration.branch_id,
                SpanKind::Agent,
                EventPayload::SessionCancelled {
                    reason: "budget_exhausted".into(),
                },
            )
            .with_attribute("belltower.budget.scope", serde_json::json!(scope));
            let seq = Self::append_event_in_tx(&tx, &event)?;
            Some((event, seq))
        } else {
            None
        };
        let cleared = Self::clear_renewed_budget_stops(&tx, configuration)?;
        tx.commit().map_err(storage_error)?;
        Ok(CommittedBudgetConfiguration {
            cleared,
            configuration_seq_id,
            cancellation,
        })
    }

    pub fn commit_session_settings_update(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        connection_id: Option<ConnectionId>,
        model_id: Option<Option<String>>,
        tool_mode: Option<SessionToolMode>,
        route: impl Into<bt_core::SessionRouteSelection>,
    ) -> Result<CommittedSessionSettingsUpdate> {
        self.commit_settings(
            session_id,
            branch_id,
            connection_id,
            model_id,
            tool_mode,
            route.into(),
            None,
        )
    }

    /// A turn keeps the reasoning choice from the settings revision at admission.
    pub fn reasoning_at_revision(
        &self,
        id: SessionId,
        revision: u64,
    ) -> Result<Option<bt_core::ThinkingEffort>> {
        let mut query = self.connection.prepare_cached(
            r#"SELECT json_extract(event_json, '$.attributes."belltower.reasoning_effort"')
               FROM events WHERE session_id = ?1 AND event_kind = 'session.settings.updated'
               AND json_extract(event_json, '$.payload.SessionSettingsUpdated.settings_revision_id') <= ?2
               AND json_type(event_json, '$.attributes."belltower.reasoning_effort"') IS NOT NULL
               ORDER BY seq_id DESC LIMIT 1"#,
        ).map_err(storage_error)?;
        let value = query
            .query_row(params![id.to_string(), revision], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()
            .map_err(storage_error)?
            .flatten();
        value
            .map(|name| serde_json::from_value(serde_json::Value::String(name)).map_err(Into::into))
            .transpose()
    }

    pub fn commit_reasoning_effort(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        revision: u64,
        effort: Option<bt_core::ThinkingEffort>,
    ) -> Result<CommittedSessionSettingsUpdate> {
        self.commit_settings(
            session_id,
            branch_id,
            None,
            None,
            None,
            None.into(),
            Some((revision, effort)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_settings(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        connection_id: Option<ConnectionId>,
        model_id: Option<Option<String>>,
        tool_mode: Option<SessionToolMode>,
        route: bt_core::SessionRouteSelection,
        reasoning: Option<(u64, Option<bt_core::ThinkingEffort>)>,
    ) -> Result<CommittedSessionSettingsUpdate> {
        let bt_core::SessionRouteSelection {
            provider_endpoint,
            picker_retention,
        } = route;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let current = tx
            .query_row(
                "SELECT connection_id, model_id, tool_mode, settings_revision_id, provider_endpoint
                 FROM sessions WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| {
                    Ok((
                        ConnectionId::new(row.get::<_, String>(0)?),
                        row.get::<_, Option<String>>(1)?,
                        parse_session_tool_mode(row.get::<_, String>(2)?),
                        row.get::<_, i64>(3)?.max(1) as u64,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(storage_error)?
            .ok_or_else(|| BelltowerError::InvalidState("session not found".to_owned()))?;
        let settings_revision_id = current.3.checked_add(1).ok_or_else(|| {
            BelltowerError::InvalidState("session settings revision exhausted".to_owned())
        })?;
        i64::try_from(settings_revision_id).map_err(|_| {
            BelltowerError::InvalidState("session settings revision exhausted".to_owned())
        })?;
        // A model selection (including selecting the same model) specifies its
        // complete route. Other settings edits retain the current route.
        let provider_endpoint = if model_id.is_some() || connection_id.is_some() {
            provider_endpoint
        } else {
            current.4.clone()
        };
        if reasoning.is_some_and(|(revision, _)| revision != current.3) {
            return Err(BelltowerError::InvalidState(
                "Chat settings changed. Choose the reasoning level again.".into(),
            ));
        }
        let route_changed = connection_id.as_ref().is_some_and(|id| *id != current.0)
            || model_id.as_ref().is_some_and(|id| *id != current.1)
            || provider_endpoint != current.4;
        let connection_id = connection_id.unwrap_or(current.0);
        let model_id = model_id.unwrap_or(current.1);
        let tool_mode = tool_mode.unwrap_or(current.2);
        let mut event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Session,
            EventPayload::SessionSettingsUpdated {
                settings_revision_id,
                connection_id: connection_id.to_string(),
                model_id: model_id.clone(),
                provider_endpoint,
                tool_mode: session_tool_mode_to_str(tool_mode).to_owned(),
            },
        );
        if let Some((_, effort)) = reasoning {
            event.attributes.insert(
                bt_core::REASONING_EFFORT_ATTRIBUTE.into(),
                serde_json::to_value(effort)?,
            );
        } else if route_changed {
            event.attributes.insert(
                bt_core::REASONING_EFFORT_ATTRIBUTE.into(),
                serde_json::Value::Null,
            );
        }
        if let Some(disclosure) = picker_retention {
            event.attributes.insert(
                bt_core::PICKER_RETENTION_ATTRIBUTE.into(),
                serde_json::to_value(disclosure)?,
            );
        }
        let seq_id = Self::append_event_in_tx(&tx, &event)?;
        let session = tx
            .query_row(
                "SELECT session_id, project_root, connection_id, model_id, tool_mode,
                        settings_revision_id, created_at, updated_at, status, display_name,
                        objective, parent_session_id, parent_branch_id, parent_turn_id, provider_endpoint
                 FROM sessions WHERE session_id = ?1",
                params![session_id.to_string()],
                parse_session_record,
            )
            .map_err(storage_error)?;
        tx.commit().map_err(storage_error)?;
        Ok(CommittedSessionSettingsUpdate {
            session,
            event,
            seq_id,
        })
    }

    pub fn admit_turn_or_queue(
        &mut self,
        session_id: SessionId,
        expected_settings_revision_id: u64,
        cancel_clear_event: &EventEnvelope,
        started_events: &[EventEnvelope],
        queued_audit: Option<&EventEnvelope>,
        participants: Option<bt_core::ParticipantDirectory>,
    ) -> Result<SessionTurnAdmission> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let current_settings_revision_id = tx
            .query_row(
                "SELECT settings_revision_id FROM sessions WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(storage_error)?
            .ok_or_else(|| BelltowerError::InvalidState("session not found".to_owned()))?
            .max(1) as u64;
        if current_settings_revision_id != expected_settings_revision_id {
            return Ok(SessionTurnAdmission::RetryWithSettings {
                settings_revision_id: current_settings_revision_id,
            });
        }
        let (branch, message) = validate_turn_admission_events(
            session_id,
            expected_settings_revision_id,
            cancel_clear_event,
            started_events,
            queued_audit,
        )?;
        let event_id = bt_core::EventId(message.message_id.0);
        if let Some(receipt) = Self::user_message_receipt_in(&tx, session_id, branch, message)? {
            return Ok(SessionTurnAdmission::Existing(receipt));
        }
        if Self::session_budget_exhausted_in_tx(&tx, session_id)? {
            return Ok(SessionTurnAdmission::BudgetExhausted);
        }

        let mut commit = JournalCommit::default();
        if let Some(names) = participants
            && let Some(record) = Self::record_participants_in_tx(&tx, session_id, branch, names)?
        {
            commit.events.push(record);
        }
        if Self::session_has_pending_work_in_tx(&tx, session_id)? {
            let mut queued = EventEnvelope::new(
                session_id,
                branch,
                SpanKind::Agent,
                EventPayload::SessionQueuedMessageEnqueued {
                    message: message.clone(),
                    settings_revision_id: expected_settings_revision_id,
                },
            );
            queued.event_id = event_id;
            commit.append(&tx, queued)?;
            if let Some(audit) = queued_audit {
                commit.append(&tx, audit.clone())?;
            }
            let position = tx
                .query_row(
                    "SELECT COUNT(*) FROM controller_queue
                     WHERE session_id = ?1 AND status = 'pending'",
                    params![session_id.to_string()],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(storage_error)?
                .max(0) as usize;
            tx.commit().map_err(storage_error)?;
            return Ok(SessionTurnAdmission::Queued { commit, position });
        }

        if Self::cancel_requested_in_tx(&tx, session_id)? {
            commit.append(&tx, cancel_clear_event.clone())?;
        }
        for mut event in started_events.iter().cloned() {
            if matches!(event.payload, EventPayload::MessageAppended { .. }) {
                event.event_id = event_id;
            }
            commit.append(&tx, event)?;
        }
        tx.commit().map_err(storage_error)?;
        Ok(SessionTurnAdmission::Started { commit })
    }

    /// Serialize explicit clears and post-turn cancellation with both dispatch
    /// paths. Only the current pending rows can have a drop and its audit recorded.
    pub fn drop_queued_messages(
        &mut self,
        session: SessionId,
        cancelled_branch: Option<BranchId>,
        reason: &str,
        audit: impl Fn(&QueuedMessageProjection) -> EventEnvelope,
    ) -> Result<(Vec<QueuedMessageProjection>, JournalCommit)> {
        // Reuse the controller views on this connection inside the write transaction.
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let mut commit = JournalCommit::default();
        if let Some(branch) = cancelled_branch {
            if !Self::cancel_requested_in_tx(&tx, session)? {
                return Ok((Vec::new(), commit));
            }
            let steers = self.load_pending_steers(session)?;
            commit.append(
                &tx,
                EventEnvelope::new(
                    session,
                    branch,
                    SpanKind::Agent,
                    EventPayload::SessionCancelCleared {
                        reason: "cancel request consumed after turn completion".into(),
                    },
                ),
            )?;
            if !steers.is_empty() {
                commit.append(
                    &tx,
                    EventEnvelope::new(
                        session,
                        branch,
                        SpanKind::Agent,
                        EventPayload::SessionSteersResolved {
                            steer_event_ids: steers.into_iter().map(|s| s.steer_event_id).collect(),
                            outcome: bt_core::SteerResolutionOutcome::Dropped,
                            combined_message: None,
                            reason: Some(reason.to_owned()),
                        },
                    ),
                )?;
            }
        }
        let pending = self.load_pending_queued_messages(session)?;
        for queued in &pending {
            commit.append(
                &tx,
                EventEnvelope::new(
                    session,
                    queued.branch_id,
                    SpanKind::Agent,
                    EventPayload::SessionQueuedMessageResolved {
                        queue_event_id: queued.queue_event_id,
                        outcome: bt_core::QueuedMessageResolutionOutcome::Dropped,
                        reason: Some(reason.to_owned()),
                    },
                ),
            )?;
            commit.append(&tx, audit(queued))?;
        }
        tx.commit().map_err(storage_error)?;
        Ok((pending, commit))
    }

    /// Consume a compatible FIFO prefix between provider calls. Resolving the queue
    /// and appending the original participant messages is one journal transaction.
    pub fn admit_active_followups(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        revision: u64,
    ) -> Result<Vec<(EventEnvelope, i64)>> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        Self::ensure_active_turn_owner_in_tx(&tx, session_id, branch_id, turn_id)?;
        let mut events = Vec::new();
        {
            let mut stmt = tx
                .prepare_cached(
                    "SELECT queue_event_id, branch_id, settings_revision_id, message_json
                FROM controller_queue WHERE session_id=?1 AND status='pending' ORDER BY source_seq",
                )
                .map_err(storage_error)?;
            let mut rows = stmt
                .query([session_id.to_string()])
                .map_err(storage_error)?;
            while let Some(row) = rows.next().map_err(storage_error)? {
                let branch: String = row.get(1).map_err(storage_error)?;
                let settings: u64 = row.get(2).map_err(storage_error)?;
                if settings != revision || branch != branch_id.to_string() {
                    break;
                }
                let id: String = row.get(0).map_err(storage_error)?;
                let json: String = row.get(3).map_err(storage_error)?;
                let message = serde_json::from_str(&json)?;
                for payload in [
                    EventPayload::SessionQueuedMessageResolved {
                        queue_event_id: id.parse().map_err(|_| {
                            BelltowerError::Storage("invalid queued event ID".into())
                        })?,
                        outcome: bt_core::QueuedMessageResolutionOutcome::Dispatched,
                        reason: Some("Delivered before the active turn's next model call.".into()),
                    },
                    EventPayload::MessageAppended { message },
                ] {
                    events.push(
                        EventEnvelope::new(
                            session_id,
                            branch_id,
                            bt_core::SpanKind::Agent,
                            payload,
                        )
                        .with_turn_id(turn_id),
                    );
                }
            }
        }
        let sequences = Self::append_events_in_tx(&tx, &events)?;
        tx.commit().map_err(storage_error)?;
        Ok(events.into_iter().zip(sequences).collect())
    }

    pub fn claim_queued_continuation(
        &mut self,
        session_id: SessionId,
        queue_event_id: bt_core::EventId,
        events: &[EventEnvelope],
    ) -> Result<ContinuationClaim> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if Self::cancel_requested_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::CancelPending);
        }
        if Self::session_occupied_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::Busy);
        }
        if Self::session_budget_exhausted_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::BudgetExhausted);
        }
        let next_queue = tx
            .query_row(
                "SELECT queue_event_id, settings_revision_id FROM controller_queue
                 WHERE session_id = ?1 AND status = 'pending'
                 ORDER BY source_seq ASC LIMIT 1",
                params![session_id.to_string()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?.max(1) as u64,
                    ))
                },
            )
            .optional()
            .map_err(storage_error)?;
        let expected_queue_event_id = queue_event_id.to_string();
        let Some((next_queue_event_id, settings_revision_id)) = next_queue else {
            return Ok(ContinuationClaim::Stale);
        };
        if next_queue_event_id != expected_queue_event_id {
            return Ok(ContinuationClaim::Stale);
        }
        validate_queued_continuation_events(
            session_id,
            queue_event_id,
            settings_revision_id,
            events,
        )?;
        let seq_ids = Self::append_events_in_tx(&tx, events)?;
        tx.commit().map_err(storage_error)?;
        Ok(ContinuationClaim::Claimed { seq_ids })
    }

    pub fn claim_steer_continuation(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        steer_event_ids: &[bt_core::EventId],
        events: &[EventEnvelope],
    ) -> Result<ContinuationClaim> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if Self::cancel_requested_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::CancelPending);
        }
        if Self::session_occupied_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::Busy);
        }
        if Self::session_budget_exhausted_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::BudgetExhausted);
        }
        let pending_sources = {
            let mut statement = tx
                .prepare(
                    "SELECT steer_event_id, settings_revision_id FROM controller_steers
                     WHERE session_id = ?1 AND branch_id = ?2 AND status = 'pending'
                     ORDER BY source_seq ASC",
                )
                .map_err(storage_error)?;
            let rows = statement
                .query_map(
                    params![session_id.to_string(), branch_id.to_string()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?.max(1) as u64,
                        ))
                    },
                )
                .map_err(storage_error)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(storage_error)?
        };
        let pending_ids = pending_sources
            .iter()
            .map(|(event_id, _)| event_id.clone())
            .collect::<Vec<_>>();
        let expected_ids = steer_event_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if pending_ids != expected_ids {
            return Ok(ContinuationClaim::Stale);
        }
        let Some((_, settings_revision_id)) = pending_sources.last() else {
            return Ok(ContinuationClaim::Stale);
        };
        validate_steer_continuation_events(
            session_id,
            branch_id,
            steer_event_ids,
            *settings_revision_id,
            events,
        )?;
        let seq_ids = Self::append_events_in_tx(&tx, events)?;
        tx.commit().map_err(storage_error)?;
        Ok(ContinuationClaim::Claimed { seq_ids })
    }

    pub fn claim_related_message_continuation(
        &mut self,
        session_id: SessionId,
        message_id: RelatedSessionMessageId,
        expected_settings_revision_id: u64,
        events: &[EventEnvelope],
    ) -> Result<ContinuationClaim> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if Self::cancel_requested_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::CancelPending);
        }
        if Self::session_has_pending_work_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::Busy);
        }
        if Self::session_budget_exhausted_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::BudgetExhausted);
        }
        let current_settings_revision_id = tx
            .query_row(
                "SELECT settings_revision_id FROM sessions WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| row.get::<_, u64>(0),
            )
            .optional()
            .map_err(storage_error)?;
        if current_settings_revision_id != Some(expected_settings_revision_id) {
            return Ok(ContinuationClaim::Stale);
        }
        let pending = tx
            .query_row(
                "SELECT message_id, message_json FROM controller_mailbox
                 WHERE session_id = ?1 AND direction = 'received' AND status = 'pending'
                 ORDER BY source_seq ASC LIMIT 1",
                params![session_id.to_string()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let Some((pending_message_id, message_json)) = pending else {
            return Ok(ContinuationClaim::Stale);
        };
        if pending_message_id != message_id.to_string() {
            return Ok(ContinuationClaim::Stale);
        }
        let message: RelatedSessionMessage = serde_json::from_str(&message_json)?;
        // A late sibling report must not restart paid work after a billing
        // stop, including after restart. Keep it pending for an explicit turn.
        let stopped = tx.query_row(
            "SELECT t.finish_reason, old.connection_id = current.connection_id
             FROM turn_projection t
             JOIN session_settings_revision_projection old
               ON old.session_id = t.session_id AND old.settings_revision_id = t.settings_revision_id
             JOIN session_settings_revision_projection current
               ON current.session_id = t.session_id AND current.settings_revision_id = ?3
             WHERE t.session_id = ?1 AND t.branch_id = ?2
             ORDER BY t.event_seq_start DESC LIMIT 1",
            params![session_id.to_string(), message.destination_branch_id.to_string(), expected_settings_revision_id],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, bool>(1)?)),
        ).optional().map_err(storage_error)?;
        if let Some((Some(code), true)) = stopped
            && matches!(
                bt_core::ProviderLimit::from_code(&code),
                Some(bt_core::ProviderLimit::Billing | bt_core::ProviderLimit::CreditWait)
            )
        {
            return Ok(ContinuationClaim::Busy);
        }
        let claimed_turn_id = events.first().and_then(|event| match &event.payload {
            EventPayload::RelatedSessionMessageResolved {
                message_id: event_message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(turn_id),
                ..
            } if *event_message_id == message_id => Some(*turn_id),
            _ => None,
        });
        if events.len() != 2
            || !matches!(message.delivery_mode, RelatedSessionDeliveryMode::Wake)
            || events.iter().any(|event| {
                event.session_id != session_id || event.branch_id != message.destination_branch_id
            })
            || events[0].turn_id.is_some()
            || claimed_turn_id.is_none()
            || events[1].turn_id != claimed_turn_id
            || !matches!(
                &events[1].payload,
                EventPayload::TurnStarted {
                    turn_id,
                    source: TurnStartSource::RelatedSessionMessage,
                    settings_revision_id,
                    ..
                } if Some(*turn_id) == claimed_turn_id
                    && *settings_revision_id == expected_settings_revision_id
            )
        {
            return Err(BelltowerError::InvalidState(
                "related-session continuation events are malformed".to_owned(),
            ));
        }
        let seq_ids = Self::append_events_in_tx(&tx, events)?;
        tx.commit().map_err(storage_error)?;
        Ok(ContinuationClaim::Claimed { seq_ids })
    }

    pub fn claim_related_messages_for_active_turn(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        message_ids: &[RelatedSessionMessageId],
        events: &[EventEnvelope],
    ) -> Result<ContinuationClaim> {
        if message_ids.is_empty() || message_ids.len() != events.len() {
            return Err(BelltowerError::InvalidState(
                "active-turn related-message claim requires one resolution event per message"
                    .to_owned(),
            ));
        }
        if message_ids.iter().copied().collect::<HashSet<_>>().len() != message_ids.len() {
            return Err(BelltowerError::InvalidState(
                "active-turn related-message claim contains duplicate message ids".to_owned(),
            ));
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if let Err(error) =
            Self::ensure_active_turn_owner_in_tx(&tx, session_id, branch_id, turn_id)
        {
            return match error {
                BelltowerError::InvalidState(_) => Ok(ContinuationClaim::Busy),
                error => Err(error),
            };
        }

        for (message_id, event) in message_ids.iter().zip(events) {
            if event.session_id != session_id
                || event.branch_id != branch_id
                || event.turn_id != Some(turn_id)
                || !matches!(
                    &event.payload,
                    EventPayload::RelatedSessionMessageResolved {
                        message_id: event_message_id,
                        status: RelatedSessionMessageStatus::Claimed,
                        resulting_turn_id: Some(resulting_turn_id),
                        ..
                    } if event_message_id == message_id && *resulting_turn_id == turn_id
                )
            {
                return Err(BelltowerError::InvalidState(
                    "active-turn related-message claim contains a malformed resolution event"
                        .to_owned(),
                ));
            }

            let pending = tx
                .query_row(
                    "SELECT message_json, status
                     FROM controller_mailbox
                     WHERE session_id = ?1 AND message_id = ?2 AND direction = 'received'",
                    params![session_id.to_string(), message_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(storage_error)?;
            let Some((message_json, status)) = pending else {
                return Ok(ContinuationClaim::Stale);
            };
            let message: RelatedSessionMessage = serde_json::from_str(&message_json)?;
            if !matches!(
                (status.as_str(), message.delivery_mode),
                ("pending", RelatedSessionDeliveryMode::Wake)
                    | ("delivered", RelatedSessionDeliveryMode::Notify)
            ) || message.destination_session_id != session_id
                || message.destination_branch_id != branch_id
            {
                return Ok(ContinuationClaim::Stale);
            }
        }

        let seq_ids = Self::append_events_in_tx(&tx, events)?;
        tx.commit().map_err(storage_error)?;
        Ok(ContinuationClaim::Claimed { seq_ids })
    }

    pub fn claim_resumed_continuation(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        call_id: &ToolCallId,
        tool_name: &str,
        expected_turn_id: TurnId,
        expected_request_seq_id: i64,
        expected_settings_revision_id: u64,
        kind: ResumedContinuationKind,
        events: &mut Vec<EventEnvelope>,
    ) -> Result<ContinuationClaim> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if Self::session_budget_exhausted_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::BudgetExhausted);
        }
        if Self::active_turn_exists_in_tx(&tx, session_id)? {
            return Ok(ContinuationClaim::Busy);
        }
        let source = match kind {
            ResumedContinuationKind::Approval | ResumedContinuationKind::ApprovalForChat =>
                "SELECT a.request_event_id FROM controller_approvals a JOIN controller_tools t USING(request_event_id)
                 WHERE a.status='pending' AND t.status='requested' AND a.session_id=?1 AND a.call_id=?2 AND a.tool_name=?3
                 AND a.branch_id=?4 AND a.turn_id=?5 AND a.requested_seq_id=?6",
            ResumedContinuationKind::Input =>
                "SELECT request_event_id FROM controller_tools WHERE status='requested' AND session_id=?1 AND call_id=?2 AND tool_name=?3
                 AND branch_id=?4 AND turn_id=?5 AND requested_seq_id=?6",
        };
        let Some(request_id) = tx
            .query_row(
                source,
                params![
                    session_id.to_string(),
                    call_id.to_string(),
                    tool_name,
                    branch_id.to_string(),
                    expected_turn_id.to_string(),
                    expected_request_seq_id
                ],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(storage_error)?
        else {
            return Ok(ContinuationClaim::Stale);
        };
        for event in events.iter_mut() {
            if matches!(
                event.payload,
                EventPayload::TurnStarted { .. }
                    | EventPayload::ToolApprovalResolved { .. }
                    | EventPayload::ToolExecutionFinished { .. }
            ) {
                event.attributes.insert(
                    bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE.into(),
                    request_id.clone().into(),
                );
            }
        }
        validate_resumed_continuation_events(
            session_id,
            branch_id,
            call_id,
            expected_settings_revision_id,
            kind,
            events,
        )?;
        if kind == ResumedContinuationKind::ApprovalForChat {
            tx.execute(
                "INSERT OR IGNORE INTO chat_auto_approvals (session_id) VALUES (?1)",
                params![session_id.to_string()],
            )
            .map_err(storage_error)?;
        }
        // A stop can already be latched when a process dies during suspension.
        // Only an explicit decision matching this exact prompt can release it.
        // Budget, ownership and request identity have all been checked above.
        if Self::cancel_requested_in_tx(&tx, session_id)? {
            events.insert(
                0,
                EventEnvelope::new(
                    session_id,
                    branch_id,
                    SpanKind::Agent,
                    EventPayload::SessionCancelCleared {
                        reason: "operator resumed pending decision".into(),
                    },
                ),
            );
        }
        let seq_ids = Self::append_events_in_tx(&tx, events)?;
        tx.commit().map_err(storage_error)?;
        Ok(ContinuationClaim::Claimed { seq_ids })
    }

    pub fn append_raw_chunk_with_event<F>(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: Option<TurnId>,
        llm_call_ordinal: Option<u32>,
        provider: &str,
        stream_name: &str,
        content: &[u8],
        build_event: F,
    ) -> Result<(i64, EventEnvelope, i64)>
    where
        F: FnOnce(i64) -> Result<EventEnvelope>,
    {
        let tx = self.connection.transaction().map_err(storage_error)?;
        if let Some(turn_id) = turn_id {
            Self::ensure_active_turn_owner_in_tx(&tx, session_id, branch_id, turn_id)?;
        }
        let record = Self::append_raw_event_in_tx(
            &tx,
            session_id,
            branch_id,
            turn_id,
            llm_call_ordinal,
            provider,
            stream_name,
            content,
            build_event,
        )?;
        tx.commit().map_err(storage_error)?;
        Ok(record)
    }

    fn append_raw_event_in_tx<F>(
        tx: &Transaction<'_>,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: Option<TurnId>,
        llm_call_ordinal: Option<u32>,
        provider: &str,
        stream_name: &str,
        content: &[u8],
        build_event: F,
    ) -> Result<(i64, EventEnvelope, i64)>
    where
        F: FnOnce(i64) -> Result<EventEnvelope>,
    {
        tx.execute(
            "INSERT INTO raw_chunks (session_id, branch_id, turn_id, llm_call_ordinal, event_id, provider, stream_name, content, received_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
            params![
                session_id.to_string(),
                branch_id.to_string(),
                turn_id.map(|id| id.to_string()),
                llm_call_ordinal.map(i64::from),
                provider,
                stream_name,
                content,
                format_time(OffsetDateTime::now_utc())?
            ],
        )
        .map_err(storage_error)?;
        let chunk_id = tx.last_insert_rowid();
        let event = build_event(chunk_id)?;
        tx.execute(
            "UPDATE raw_chunks SET event_id = ?1 WHERE chunk_id = ?2",
            params![event.event_id.to_string(), chunk_id],
        )
        .map_err(storage_error)?;
        let seq_id = Self::append_event_in_tx(tx, &event)?;
        Ok((chunk_id, event, seq_id))
    }

    /// Appends one live streamed completion delta atomically: the raw
    /// provider chunk row (when present) with its `raw.chunk` event, plus the
    /// `completion.chunk` event, in a single transaction. Live streaming
    /// previously paid two lock/transaction/fsync cycles per delta.
    /// Returned envelopes carry their assigned seq ids, in append order.
    #[allow(clippy::too_many_arguments)]
    pub fn append_live_completion_chunk<R, C>(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: Option<TurnId>,
        llm_call_ordinal: Option<u32>,
        provider: &str,
        stream_name: &str,
        raw_content: Option<&[u8]>,
        build_raw_event: R,
        build_chunk_event: C,
    ) -> Result<(Option<i64>, Vec<EventEnvelope>)>
    where
        R: FnOnce(i64) -> Result<EventEnvelope>,
        C: FnOnce(Option<i64>) -> Result<EventEnvelope>,
    {
        let tx = self.connection.transaction().map_err(storage_error)?;
        if let Some(turn_id) = turn_id {
            Self::ensure_active_turn_owner_in_tx(&tx, session_id, branch_id, turn_id)?;
        }
        let mut events = Vec::with_capacity(2);
        let raw_chunk_index = if let Some(content) = raw_content {
            tx.execute(
                "INSERT INTO raw_chunks (session_id, branch_id, turn_id, llm_call_ordinal, event_id, provider, stream_name, content, received_at)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
                params![
                    session_id.to_string(),
                    branch_id.to_string(),
                    turn_id.map(|id| id.to_string()),
                    llm_call_ordinal.map(i64::from),
                    provider,
                    stream_name,
                    content,
                    format_time(OffsetDateTime::now_utc())?
                ],
            )
            .map_err(storage_error)?;
            let chunk_id = tx.last_insert_rowid();
            let mut raw_event = build_raw_event(chunk_id)?;
            tx.execute(
                "UPDATE raw_chunks SET event_id = ?1 WHERE chunk_id = ?2",
                params![raw_event.event_id.to_string(), chunk_id],
            )
            .map_err(storage_error)?;
            raw_event.seq_id = Some(Self::append_event_in_tx(&tx, &raw_event)?);
            events.push(raw_event);
            Some(chunk_id)
        } else {
            None
        };
        let mut chunk_event = build_chunk_event(raw_chunk_index)?;
        // The transport yields before sleeping and again before sending. Keep
        // both checks in the owner's transaction without taking another slot.
        let retry = chunk_event
            .attributes
            .get(bt_core::PROVIDER_RETRY_ATTRIBUTE)
            .and_then(|v| v.as_i64());
        if retry.is_some()
            || chunk_event
                .attributes
                .contains_key(bt_core::PROVIDER_ATTEMPT_ATTRIBUTE)
        {
            if Self::cancel_requested_in_tx(&tx, session_id)? {
                return Err(BelltowerError::InvalidState(
                    "turn cancelled before provider dispatch".into(),
                ));
            }
            let now = OffsetDateTime::now_utc();
            let at = retry
                .and_then(|ms| {
                    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()
                })
                .unwrap_or(now)
                .max(now);
            for scope in Self::budget_scopes_with(&tx, session_id)? {
                if scope.exhausted(at) {
                    if retry.is_some() {
                        let seconds = (at - now).as_seconds_f64().ceil();
                        let reason = chunk_event
                            .attributes
                            .get(bt_core::PROVIDER_RETRY_REASON_ATTRIBUTE)
                            .and_then(|v| v.as_str())
                            .and_then(bt_core::ProviderLimit::from_code)
                            .unwrap_or(bt_core::ProviderLimit::Busy);
                        let why = if reason == bt_core::ProviderLimit::CreditWait {
                            "Waiting for provider credits to settle"
                        } else {
                            "Waiting for the provider"
                        };
                        return Err(reason.error(format!(
                            "{why} for {seconds}s would exceed the task budget."
                        )));
                    }
                    return Err(BelltowerError::InvalidState(
                        "task budget exhausted before provider dispatch".into(),
                    ));
                }
            }
        }
        chunk_event.seq_id = Some(Self::append_event_in_tx(&tx, &chunk_event)?);
        events.push(chunk_event);
        tx.commit().map_err(storage_error)?;
        Ok((raw_chunk_index, events))
    }

    pub fn append_raw_chunk(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: Option<TurnId>,
        llm_call_ordinal: Option<u32>,
        event_id: Option<String>,
        provider: &str,
        stream_name: &str,
        content: &[u8],
    ) -> Result<i64> {
        let tx = self.connection.transaction().map_err(storage_error)?;
        if let Some(turn_id) = turn_id {
            Self::ensure_active_turn_owner_in_tx(&tx, session_id, branch_id, turn_id)?;
        }
        tx.execute(
            "INSERT INTO raw_chunks (session_id, branch_id, turn_id, llm_call_ordinal, event_id, provider, stream_name, content, received_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                session_id.to_string(),
                branch_id.to_string(),
                turn_id.map(|id| id.to_string()),
                llm_call_ordinal.map(i64::from),
                event_id,
                provider,
                stream_name,
                content,
                format_time(OffsetDateTime::now_utc())?
            ],
        )
            .map_err(storage_error)?;
        let chunk_id = tx.last_insert_rowid();
        tx.commit().map_err(storage_error)?;
        Ok(chunk_id)
    }

    pub fn load_raw_chunks(
        &self,
        session_id: SessionId,
        limit: usize,
    ) -> Result<Vec<RawChunkRecord>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT chunk_id, session_id, branch_id, turn_id, llm_call_ordinal, event_id, provider, stream_name, content, received_at
             FROM raw_chunks
             WHERE session_id = ?1
             ORDER BY chunk_id ASC
             LIMIT ?2",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string(), limit as i64],
                parse_raw_chunk_record,
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_image_bytes(
        &self,
        session_id: SessionId,
        hash: &bt_core::PortableHash,
    ) -> Result<Option<Vec<u8>>> {
        Self::image_bytes_in(&self.connection, session_id, hash)
    }

    fn image_bytes_in(
        connection: &Connection,
        session_id: SessionId,
        hash: &bt_core::PortableHash,
    ) -> Result<Option<Vec<u8>>> {
        connection.query_row(
            "SELECT content FROM raw_chunks WHERE session_id = ?1 AND provider = 'belltower' AND stream_name = ?2 LIMIT 1",
            params![session_id.to_string(), format!("image/{hash}")], |row| row.get(0),
        ).optional().map_err(storage_error)
    }

    pub fn load_all_raw_chunks(&self, session_id: SessionId) -> Result<Vec<RawChunkRecord>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT chunk_id, session_id, branch_id, turn_id, llm_call_ordinal, event_id, provider, stream_name, content, received_at
                 FROM raw_chunks
                 WHERE session_id = ?1
                 ORDER BY chunk_id ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![session_id.to_string()], parse_raw_chunk_record)
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_turn_raw_chunks_page(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        llm_call_ordinal: Option<u32>,
        before_chunk_id: Option<i64>,
        limit: usize,
    ) -> Result<ChunkPage<RawChunkRecord>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT chunk_id, session_id, branch_id, turn_id, llm_call_ordinal, event_id, provider, stream_name, content, received_at
                 FROM raw_chunks
                 WHERE session_id = ?1 AND branch_id = ?2 AND turn_id = ?3
                   AND (?4 IS NULL OR llm_call_ordinal = ?4)
                   AND (?5 IS NULL OR chunk_id < ?5)
                 ORDER BY chunk_id DESC
                 LIMIT ?6",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![
                    session_id.to_string(),
                    branch_id.to_string(),
                    turn_id.to_string(),
                    llm_call_ordinal.map(i64::from),
                    before_chunk_id,
                    (limit.saturating_add(1)) as i64
                ],
                parse_raw_chunk_record,
            )
            .map_err(storage_error)?;
        let mut items = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)?;
        let has_more_before = items.len() > limit;
        if has_more_before {
            items.pop();
        }
        items.reverse();
        let oldest_chunk_id = items.first().map(|chunk| chunk.chunk_id);
        let newest_chunk_id = items.last().map(|chunk| chunk.chunk_id);
        Ok(ChunkPage {
            items,
            oldest_chunk_id,
            newest_chunk_id,
            has_more_before,
        })
    }

    fn append_event_in_tx(tx: &Transaction<'_>, event: &EventEnvelope) -> Result<i64> {
        let event_json = serde_json::to_string(event)?;
        tx.prepare_cached(
            "INSERT INTO events (
                event_id, session_id, branch_id, span_id, parent_span_id, span_kind, event_kind, event_json, occurred_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .map_err(storage_error)?
        .execute(params![
            event.event_id.to_string(),
            event.session_id.to_string(),
            event.branch_id.to_string(),
            event.span_id.to_string(),
            event.parent_span_id.map(|value| value.to_string()),
            span_kind_to_str(&event.span_kind),
            event.kind(),
            event_json,
            format_time(event.occurred_at)?,
        ])
        .map_err(storage_error)?;
        let seq_id = tx.last_insert_rowid();
        execution::index_execution_event(tx, event, seq_id).map_err(storage_error)?;
        Self::refresh_projections(tx, event, seq_id)?;
        Ok(seq_id)
    }

    fn append_events_in_tx(tx: &Transaction<'_>, events: &[EventEnvelope]) -> Result<Vec<i64>> {
        events
            .iter()
            .map(|event| Self::append_event_in_tx(tx, event))
            .collect()
    }

    fn active_turn_exists_in_tx(tx: &Transaction<'_>, session_id: SessionId) -> Result<bool> {
        tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM active_turn_projection WHERE session_id = ?1
            )",
            params![session_id.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value != 0)
        .map_err(storage_error)
    }

    fn ensure_active_turn_owner_in_tx(
        tx: &Transaction<'_>,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
    ) -> Result<()> {
        let owns_active_turn = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM active_turn_projection
                    WHERE session_id = ?1 AND branch_id = ?2 AND turn_id = ?3
                )",
                params![
                    session_id.to_string(),
                    branch_id.to_string(),
                    turn_id.to_string(),
                ],
                |row| row.get::<_, i64>(0),
            )
            .map_err(storage_error)?
            != 0;
        if !owns_active_turn {
            return Err(BelltowerError::InvalidState(
                "terminal transition does not own the active turn".to_owned(),
            ));
        }
        Ok(())
    }

    fn validate_active_turn_events(
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        events: &[EventEnvelope],
    ) -> Result<()> {
        if events.is_empty()
            || events.iter().any(|event| {
                event.session_id != session_id
                    || event.branch_id != branch_id
                    || event.turn_id != Some(turn_id)
                    || matches!(&event.payload, EventPayload::TurnFinished { .. })
            })
        {
            return Err(BelltowerError::InvalidState(
                "active turn transition must contain non-terminal events for exactly one turn"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    fn validate_turn_terminal_events(
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        terminal_events: &[EventEnvelope],
    ) -> Result<()> {
        if terminal_events.iter().any(|event| {
            event.session_id != session_id
                || event.branch_id != branch_id
                || event.turn_id != Some(turn_id)
        }) || !matches!(
            terminal_events.last().map(|event| &event.payload),
            Some(EventPayload::TurnFinished {
                turn_id: finished_turn_id,
                ..
            }) if *finished_turn_id == turn_id
        ) {
            return Err(BelltowerError::InvalidState(
                "terminal transition must contain one turn and end with turn.finished".to_owned(),
            ));
        }
        Ok(())
    }

    fn cancel_requested_in_tx(tx: &Transaction<'_>, session_id: SessionId) -> Result<bool> {
        tx.query_row(
            "SELECT COALESCE((
                SELECT cancel_requested FROM session_control_projection WHERE session_id = ?1
            ), 0)",
            params![session_id.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value != 0)
        .map_err(storage_error)
    }

    fn session_budget_exhausted_in_tx(tx: &Transaction<'_>, session_id: SessionId) -> Result<bool> {
        Ok(Self::exhausted_budget_scope_in_tx(tx, session_id)?.is_some())
    }

    fn exhausted_budget_scope_in_tx(
        tx: &Transaction<'_>,
        session_id: SessionId,
    ) -> Result<Option<SessionId>> {
        let locally_exhausted: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_budget_projection WHERE session_id = ?1
                     AND (tokens_used >= max_tokens OR turns_used >= max_turns))",
                [session_id.to_string()],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if locally_exhausted {
            return Ok(Some(session_id));
        }
        Ok(Self::budget_scopes_with(tx, session_id)?
            .iter()
            .find(|scope| scope.exhausted(OffsetDateTime::now_utc()))
            .map(|scope| scope.session_id))
    }

    fn awaiting_decision_in_tx(tx: &Transaction<'_>, session_id: SessionId) -> Result<bool> {
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM controller_approvals
                          WHERE session_id = ?1 AND status = 'pending')
                OR EXISTS(SELECT 1 FROM controller_tools
                          WHERE session_id = ?1 AND tool_name = 'ask' AND status = 'requested')",
            [session_id.to_string()],
            |row| row.get(0),
        )
        .map_err(storage_error)
    }

    fn session_occupied_in_tx(tx: &Transaction<'_>, session: SessionId) -> Result<bool> {
        Ok(Self::active_turn_exists_in_tx(tx, session)?
            || Self::awaiting_decision_in_tx(tx, session)?)
    }

    fn session_has_pending_work_in_tx(tx: &Transaction<'_>, session_id: SessionId) -> Result<bool> {
        if Self::session_occupied_in_tx(tx, session_id)? {
            return Ok(true);
        }
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM controller_queue
                          WHERE session_id = ?1 AND status = 'pending')
                OR EXISTS(SELECT 1 FROM controller_steers
                          WHERE session_id = ?1 AND status = 'pending')",
            params![session_id.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value != 0)
        .map_err(storage_error)
    }

    fn append_raw_chunk_in_tx(tx: &Transaction<'_>, raw_chunk: &RawChunkInsert) -> Result<i64> {
        tx.execute(
            "INSERT INTO raw_chunks (session_id, branch_id, turn_id, llm_call_ordinal, event_id, provider, stream_name, content, received_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                raw_chunk.session_id.to_string(),
                raw_chunk.branch_id.to_string(),
                raw_chunk.turn_id.map(|id| id.to_string()),
                raw_chunk.llm_call_ordinal.map(i64::from),
                raw_chunk.event_id.as_deref(),
                raw_chunk.provider.as_str(),
                raw_chunk.stream_name.as_str(),
                raw_chunk.content.as_slice(),
                format_time(OffsetDateTime::now_utc())?
            ],
        )
        .map_err(storage_error)?;
        Ok(tx.last_insert_rowid())
    }

    fn insert_session_in_tx(tx: &Transaction<'_>, session: &SessionRecord) -> Result<()> {
        tx.execute(
            "INSERT INTO sessions (
                session_id, project_root, connection_id, model_id, tool_mode, settings_revision_id, created_at, updated_at, status, display_name, objective, parent_session_id, parent_branch_id, parent_turn_id, provider_endpoint
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                session.session_id.to_string(),
                session.project_root.as_str(),
                session.connection_id.to_string(),
                session.model_id,
                session_tool_mode_to_str(session.tool_mode),
                session.settings_revision_id as i64,
                format_time(session.created_at)?,
                format_time(session.updated_at)?,
                session_status_to_str(&session.status),
                session.display_name,
                session.objective,
                session.parent_session_id.map(|id| id.to_string()),
                session.parent_branch_id.map(|id| id.to_string()),
                session.parent_turn_id.map(|id| id.to_string()),
                session.provider_endpoint,
            ],
        )
        .map_err(storage_error)?;
        Ok(())
    }

    fn insert_session_settings_revision_in_tx(
        tx: &Transaction<'_>,
        session: &SessionRecord,
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO session_settings_revision_projection (
                session_id, settings_revision_id, connection_id, model_id, tool_mode, updated_at, provider_endpoint
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                session.session_id.to_string(),
                session.settings_revision_id as i64,
                session.connection_id.to_string(),
                session.model_id,
                session_tool_mode_to_str(session.tool_mode),
                format_time(session.updated_at)?,
                session.provider_endpoint,
            ],
        )
        .map_err(storage_error)?;
        Ok(())
    }

    fn insert_branch_in_connection(connection: &Connection, branch: &BranchRecord) -> Result<()> {
        connection
            .execute(
                "INSERT INTO branches (
                    branch_id, session_id, parent_branch_id, parent_event_id, head_event_id, summary, created_at, is_default
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    branch.branch_id.to_string(),
                    branch.session_id.to_string(),
                    branch.parent_branch_id.map(|id| id.to_string()),
                    branch.parent_event_id.map(|id| id.to_string()),
                    branch.head_event_id.map(|id| id.to_string()),
                    branch.summary,
                    format_time(branch.created_at)?,
                    branch.is_default,
                ],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    fn insert_branch_in_tx(tx: &Transaction<'_>, branch: &BranchRecord) -> Result<()> {
        tx.execute(
            "INSERT INTO branches (
                branch_id, session_id, parent_branch_id, parent_event_id, head_event_id, summary, created_at, is_default
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                branch.branch_id.to_string(),
                branch.session_id.to_string(),
                branch.parent_branch_id.map(|id| id.to_string()),
                branch.parent_event_id.map(|id| id.to_string()),
                branch.head_event_id.map(|id| id.to_string()),
                branch.summary,
                format_time(branch.created_at)?,
                branch.is_default,
            ],
        )
        .map_err(storage_error)?;
        Ok(())
    }

    pub fn load_session(&self, session_id: SessionId) -> Result<Option<SessionRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT session_id, project_root, connection_id, model_id, tool_mode, settings_revision_id, created_at, updated_at, status, display_name, objective, parent_session_id, parent_branch_id, parent_turn_id, provider_endpoint
             FROM sessions
             WHERE session_id = ?1",
        ).map_err(storage_error)?;

        statement
            .query_row(params![session_id.to_string()], parse_session_record)
            .optional()
            .map_err(storage_error)
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT session_id, project_root, connection_id, model_id, tool_mode, settings_revision_id, created_at, updated_at, status, display_name, objective, parent_session_id, parent_branch_id, parent_turn_id, provider_endpoint
             FROM sessions
             ORDER BY created_at ASC",
        ).map_err(storage_error)?;
        let rows = statement
            .query_map([], parse_session_record)
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    /// Reserve an optional listing title once, only for the opening user message.
    /// A null title records an attempt without recording the prompt or completion.
    pub fn claim_chat_title(
        &self,
        session: SessionId,
        message: bt_core::MessageId,
        text: &str,
    ) -> Result<bool> {
        self.connection
            .execute(
                &format!(
                    "INSERT OR IGNORE INTO chat_titles(session_id)
             SELECT session_id FROM sessions
             WHERE session_id=?1 AND parent_session_id IS NULL
               AND (display_name IS NULL OR display_name IN ('New chat',?2))
               AND NOT EXISTS (SELECT 1 FROM chat_title_usage WHERE session_id=?1)
               AND ?3=(
                    SELECT json_extract(event_json,'$.payload.MessageAppended.message.message_id')
                    FROM events INDEXED BY idx_events_chat_role
                    WHERE session_id=?1 AND {CHAT_MESSAGE_FILTER}
                      AND json_extract(event_json,'$.payload.MessageAppended.message.role')='User'
                    ORDER BY seq_id LIMIT 1
               )"
                ),
                params![session.to_string(), chat_title(text), message.to_string()],
            )
            .map(|count| count == 1)
            .map_err(storage_error)
    }

    pub fn record_title_usage(
        &self,
        session: SessionId,
        usage: &bt_core::TitleUsage,
    ) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO chat_title_usage(session_id,usage_json) VALUES(?1,?2)
             ON CONFLICT(session_id) DO UPDATE SET usage_json=excluded.usage_json",
                params![session.to_string(), serde_json::to_string(usage)?],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn title_usage(&self, session: SessionId) -> Result<Option<bt_core::TitleUsage>> {
        let value = self
            .connection
            .query_row(
                "SELECT usage_json FROM chat_title_usage WHERE session_id=?1",
                [session.to_string()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(storage_error)?;
        Ok(value.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub fn finish_chat_title(&self, session: SessionId, title: &str) -> Result<()> {
        self.connection
            .execute(
                "UPDATE chat_titles SET title=?2 WHERE session_id=?1 AND title IS NULL",
                params![session.to_string(), title],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    /// Named root chats are discoverable before the first message. Also include
    /// existing unnamed roots with activity, so TUI sessions can be joined.
    pub fn list_chats(&self) -> Result<Vec<SessionRecord>> {
        // Seek directly to the first user message of unnamed CLI roots. Expand
        // only that message's parts, even in a long tool-heavy conversation.
        let mut statement = self.connection.prepare(&format!(
            "SELECT session_id, project_root, connection_id, model_id, tool_mode, settings_revision_id, created_at, updated_at, status,
                COALESCE(t.title,display_name) AS display_name, objective, parent_session_id, parent_branch_id, parent_turn_id, provider_endpoint,
                CASE WHEN t.title IS NULL AND display_name IS NULL THEN (
                    SELECT json_extract(p.value, '$.Text.text')
                    FROM json_each((
                        SELECT event_json FROM events INDEXED BY idx_events_chat_role
                        WHERE session_id=sessions.session_id AND {CHAT_MESSAGE_FILTER}
                          AND json_extract(event_json,'$.payload.MessageAppended.message.role')='User'
                        ORDER BY seq_id LIMIT 1
                    ), '$.payload.MessageAppended.message.parts') p
                    WHERE json_type(p.value,'$.Text.text')='text' LIMIT 1
                ) END AS first_text
             FROM sessions LEFT JOIN chat_titles t USING(session_id)
             WHERE parent_session_id IS NULL AND
                   (display_name IS NOT NULL OR EXISTS (SELECT 1 FROM events WHERE events.session_id = sessions.session_id))
             ORDER BY julianday(updated_at) DESC, updated_at DESC, session_id"
        )).map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                let mut session = parse_session_record(row)?;
                if let Some(text) = row.get::<_, Option<String>>("first_text")? {
                    session.display_name = chat_title(&text);
                }
                Ok(session)
            })
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn session_has_events(&self, session_id: SessionId) -> Result<bool> {
        let exists: i64 = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE session_id = ?1 LIMIT 1)",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        Ok(exists != 0)
    }

    /// Latest visible incoming message on each root chat's default branch.
    /// Read heads use canonical event sequences, including after a projection rebuild.
    /// An assistant can write progress and tool calls as separate messages.
    /// Only a successful turn makes its final reply eligible for notification.
    pub fn chat_activity(&self, participant: &bt_core::ParticipantName) -> Result<ChatActivity> {
        let mut query = self
            .connection
            .prepare(
                "SELECT s.session_id, head.seq_id,
                  NOT EXISTS (SELECT 1 FROM events e
                     WHERE e.session_id=s.session_id AND e.event_kind='message.appended'),
                  reply.role='Assistant' AND turn.turn_id IS NOT NULL
             FROM sessions s
             LEFT JOIN events head ON head.seq_id=(
                SELECT e.seq_id FROM events e
                JOIN message_projection m ON m.event_id=e.event_id
                JOIN branches b ON b.branch_id=e.branch_id AND b.is_default=1
                JOIN execution_event_index i ON i.seq_id=e.seq_id
                WHERE e.session_id=s.session_id AND e.event_kind='message.appended'
                  AND ((m.role='Assistant' AND (i.turn_id IS NULL OR EXISTS (
                           SELECT 1 FROM turn_projection t
                           WHERE t.session_id=e.session_id AND t.turn_id=i.turn_id
                             AND t.status='completed'
                             AND NOT EXISTS (
                               SELECT 1 FROM execution_event_index later
                               JOIN events next ON next.seq_id=later.seq_id
                               WHERE later.session_id=e.session_id AND later.turn_id=i.turn_id
                                 AND later.seq_id>e.seq_id AND next.event_kind='message.appended'
                             )
                       ))) OR
                       (m.role='User' AND json_extract(m.content_json,'$.participant') <> ?1))
                  AND EXISTS (SELECT 1 FROM json_each(m.content_json,'$.parts') p
                              WHERE length(trim(json_extract(p.value,'$.Text.text'))) > 0
                                 OR json_type(p.value,'$.Image')='object'
                                 OR length(trim(json_extract(p.value,'$.Refusal.text'))) > 0)
                  AND NOT EXISTS (SELECT 1 FROM json_each(m.content_json,'$.parts') p
                                  WHERE json_type(p.value,'$.ToolCall')='object')
                ORDER BY e.seq_id DESC LIMIT 1
             )
             LEFT JOIN message_projection reply ON reply.event_id=head.event_id
             LEFT JOIN execution_event_index turn ON turn.seq_id=head.seq_id
             WHERE s.parent_session_id IS NULL",
            )
            .map_err(storage_error)?;
        let rows = query
            .query_map([participant.to_string()], |row| {
                let id: String = row.get(0)?;
                let seq: Option<i64> = row.get(1)?;
                Ok((
                    id.parse::<SessionId>().map_err(to_sql_conversion)?,
                    seq,
                    row.get::<_, bool>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            })
            .map_err(storage_error)?;
        let mut activity = ChatActivity::default();
        for row in rows {
            let (id, seq, empty, agent) = row.map_err(storage_error)?;
            if let Some(seq) = seq {
                activity.incoming.insert(id, seq);
                if agent {
                    activity.agent_replies.insert(id, seq);
                }
            } else if empty {
                activity.empty.push(id);
            }
        }
        Ok(activity)
    }

    pub fn load_branches(&self, session_id: SessionId) -> Result<Vec<BranchRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT branch_id, session_id, parent_branch_id, parent_event_id, head_event_id, summary, created_at, is_default
             FROM branches
             WHERE session_id = ?1
             ORDER BY created_at ASC",
        ).map_err(storage_error)?;
        let rows = statement
            .query_map(params![session_id.to_string()], parse_branch_record)
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_child_sessions(&self, parent_session_id: SessionId) -> Result<Vec<SessionRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT session_id, project_root, connection_id, model_id, tool_mode, settings_revision_id, created_at, updated_at, status, display_name, objective, parent_session_id, parent_branch_id, parent_turn_id, provider_endpoint
             FROM sessions
             WHERE parent_session_id = ?1
             ORDER BY created_at ASC",
        ).map_err(storage_error)?;
        let rows = statement
            .query_map(params![parent_session_id.to_string()], parse_session_record)
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_related_session_messages(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<RelatedMessageProjection>> {
        self.load_related_session_messages_with_scope(session_id, false)
    }

    pub fn load_controller_related_session_messages(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<RelatedMessageProjection>> {
        self.load_related_session_messages_with_scope(session_id, true)
    }

    fn load_related_session_messages_with_scope(
        &self,
        session_id: SessionId,
        local_only: bool,
    ) -> Result<Vec<RelatedMessageProjection>> {
        let table = if local_only {
            "controller_mailbox"
        } else {
            "related_session_message_projection"
        };
        let mut statement = self
            .connection
            .prepare(&format!(
                "SELECT message_json, direction, status, event_id, counterpart_event_id,
                        source_seq, resulting_turn_id, resolved_at, settlement_event_id,
                        settlement_reply_message_id, settlement_reply_kind, settling_turn_id,
                        settlement_seq, settled_at
                 FROM {table}
                 WHERE session_id = ?1 ORDER BY source_seq ASC",
            ))
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string()],
                parse_related_message_record,
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    /// Unclaimed wakes and notifications that arrived after initial context assembly.
    pub fn load_active_related_messages(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        initial_context_seq: i64,
    ) -> Result<Vec<RelatedSessionMessage>> {
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT message_json FROM controller_mailbox
             WHERE session_id = ?1 AND destination_branch_id = ?2 AND direction = 'received'
               AND (status = 'pending' OR (status = 'delivered' AND source_seq > ?3))
             ORDER BY source_seq",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![
                    session_id.to_string(),
                    branch_id.to_string(),
                    initial_context_seq
                ],
                |row| serde_json::from_str(&row.get::<_, String>(0)?).map_err(to_sql_conversion),
            )
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage_error)
    }

    pub fn load_pending_related_session_messages(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<RelatedMessageProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT message_json, direction, status, event_id, counterpart_event_id,
                        source_seq, resulting_turn_id, resolved_at, settlement_event_id,
                        settlement_reply_message_id, settlement_reply_kind, settling_turn_id,
                        settlement_seq, settled_at
                 FROM controller_mailbox
                 WHERE session_id = ?1 AND direction = 'received' AND status = 'pending'
                 ORDER BY source_seq ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string()],
                parse_related_message_record,
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_all_pending_related_session_messages(
        &self,
    ) -> Result<Vec<RelatedMessageProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT message_json, direction, status, event_id, counterpart_event_id,
                        source_seq, resulting_turn_id, resolved_at, settlement_event_id,
                        settlement_reply_message_id, settlement_reply_kind, settling_turn_id,
                        settlement_seq, settled_at
                 FROM controller_mailbox
                 WHERE direction = 'received' AND status = 'pending'
                 ORDER BY source_seq ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], parse_related_message_record)
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_all_unsettled_related_session_obligations(
        &self,
    ) -> Result<Vec<RelatedMessageProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT message_json, direction, status, event_id, counterpart_event_id,
                        source_seq, resulting_turn_id, resolved_at, settlement_event_id,
                        settlement_reply_message_id, settlement_reply_kind, settling_turn_id,
                        settlement_seq, settled_at
                 FROM controller_mailbox
                 WHERE direction = 'received'
                   AND status = 'claimed'
                   AND delivery_mode = ?1 AND kind IN (?2, ?3)
                   AND settlement_event_id IS NULL
                 ORDER BY source_seq ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![
                    serde_json::to_string(&RelatedSessionDeliveryMode::Wake)?,
                    serde_json::to_string(&RelatedSessionMessageKind::Instruction)?,
                    serde_json::to_string(&RelatedSessionMessageKind::Question)?,
                ],
                parse_related_message_record,
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_branch(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<Option<BranchRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT branch_id, session_id, parent_branch_id, parent_event_id, head_event_id, summary, created_at, is_default
             FROM branches
             WHERE session_id = ?1 AND branch_id = ?2",
        ).map_err(storage_error)?;
        statement
            .query_row(
                params![session_id.to_string(), branch_id.to_string()],
                parse_branch_record,
            )
            .optional()
            .map_err(storage_error)
    }

    fn journal_head(&self, session_id: SessionId) -> Result<Option<i64>> {
        optional_i64_query(
            &self.connection,
            "SELECT MAX(seq_id) FROM events WHERE session_id = ?1",
            session_id,
        )
    }

    /// Read the page and its high-water mark from one SQLite snapshot. A commit
    /// between separate reads could otherwise advertise a missing next page.
    pub fn event_page(
        &self,
        session_id: SessionId,
        after_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<EventEnvelope>, Option<i64>)> {
        let snapshot = self
            .connection
            .unchecked_transaction()
            .map_err(storage_error)?;
        let head = self.journal_head(session_id)?;
        let events = self.load_events_after(session_id, after_seq_id, limit)?;
        snapshot.commit().map_err(storage_error)?;
        Ok((events, head))
    }

    /// A short page need not be the last. Advance by the last returned sequence
    /// until the head or an empty page. Never truncate or split a journal event.
    pub fn load_events_after(
        &self,
        session_id: SessionId,
        after_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<EventEnvelope>> {
        let after = after_seq_id.unwrap_or(0);
        let mut statement = self
            .connection
            .prepare(
                "SELECT event_json, seq_id
             FROM events
             WHERE session_id = ?1 AND seq_id > ?2
             ORDER BY seq_id ASC
             LIMIT ?3",
            )
            .map_err(storage_error)?;
        let mut rows = statement
            .query(params![session_id.to_string(), after, limit as i64])
            .map_err(storage_error)?;
        let mut page = Vec::new();
        let mut remaining = 4 * 1024 * 1024;
        while let Some(row) = rows.next().map_err(storage_error)? {
            let raw = row
                .get_ref(0)
                .map_err(storage_error)?
                .as_bytes()
                .map_err(|e| storage_error(to_sql_conversion(e)))?;
            if !page.is_empty() && raw.len() > remaining {
                break;
            }
            let mut event: EventEnvelope =
                serde_json::from_slice(raw).map_err(|e| storage_error(to_sql_conversion(e)))?;
            event.seq_id = Some(row.get(1).map_err(storage_error)?);
            page.push(event);
            remaining = remaining.saturating_sub(raw.len());
            if remaining == 0 {
                break;
            }
        }
        Ok(page)
    }

    /// Read one window of chat activity, in journal order. Page only between
    /// completed turns or idle team messages so calls keep their model and result.
    pub fn chat_history(
        &self,
        session_id: SessionId,
        through: Option<i64>,
    ) -> Result<TranscriptPage<EventEnvelope>> {
        let id = session_id.to_string();
        let high: Option<i64> = self
            .connection
            .query_row(
                "SELECT max(seq_id) FROM events WHERE session_id=?1 AND seq_id<=?2",
                params![id, through.unwrap_or(i64::MAX)],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        let boundary: Option<i64> = self.connection.query_row(
            "SELECT e.seq_id FROM events e
             WHERE e.session_id=?1 AND e.seq_id<?2 AND e.event_kind IN ('turn.finished','message.appended')
             AND (json_extract(e.event_json,'$.payload.TurnFinished.status') IN ('completed','failed','cancelled')
               OR (json_extract(e.event_json,'$.payload.MessageAppended.message.role')='User'
                 AND json_extract(e.event_json,'$.turn_id') IS NULL
                 AND NOT EXISTS (SELECT 1 FROM turn_projection t WHERE t.session_id=?1
                   AND t.event_seq_start<=e.seq_id AND
                   (t.event_seq_end>=e.seq_id OR t.finished_at IS NULL))))
             ORDER BY e.seq_id DESC LIMIT 1 OFFSET 7",
            params![id, high], |row| row.get(0),
        ).optional().map_err(storage_error)?;
        let mut statement = self.connection.prepare(
            r#"SELECT e.event_json, e.seq_id FROM events e
             WHERE e.session_id=?1 AND e.seq_id>?2 AND e.seq_id<=?3 AND (
               e.event_kind IN ('message.appended','turn.started','turn.finished','completion.requested',
                 'completion.finished','session.error','tool.call.requested','tool.execution.finished',
                 'tool.approval.requested','tool.approval.resolved','session.spawned','session.settings.updated',
                 'session.queued_message.enqueued','session.queued_message.resolved','session.related_message.recorded')
               OR e.event_kind='context.compacted'
               OR (e.event_kind='completion.chunk' AND (
                 instr(e.event_json,'"Finished"') OR instr(e.event_json,'"OpenToolCall"')
                 OR instr(e.event_json,'"AppendToolCallArguments"') OR EXISTS (
                   SELECT 1 FROM active_turn_projection a WHERE a.session_id=?1
                     AND a.turn_id=json_extract(e.event_json,'$.turn_id')))))
             ORDER BY e.seq_id"#,
        ).map_err(storage_error)?;
        let items = statement
            .query_map(params![id, boundary.unwrap_or(0), high], |row| {
                let raw: String = row.get(0)?;
                let mut event: EventEnvelope =
                    serde_json::from_str(&raw).map_err(to_sql_conversion)?;
                event.seq_id = Some(row.get(1)?);
                Ok(event)
            })
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        Ok(TranscriptPage {
            items,
            newest_seq_id: high,
            oldest_seq_id: boundary,
            has_more_before: boundary.is_some(),
        })
    }

    pub fn load_event(
        &self,
        session_id: SessionId,
        event_id: bt_core::EventId,
    ) -> Result<Option<EventEnvelope>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT event_json, seq_id
                 FROM events
                 WHERE session_id = ?1 AND event_id = ?2",
            )
            .map_err(storage_error)?;
        statement
            .query_row(
                params![session_id.to_string(), event_id.to_string()],
                |row| {
                    let raw: String = row.get(0)?;
                    let seq_id: i64 = row.get(1)?;
                    let mut event: EventEnvelope =
                        serde_json::from_str(&raw).map_err(to_sql_conversion)?;
                    event.seq_id = Some(seq_id);
                    Ok(event)
                },
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn load_all_events(&self, session_id: SessionId) -> Result<Vec<EventEnvelope>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT event_json, seq_id
                 FROM events
                 WHERE session_id = ?1
                 ORDER BY seq_id ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![session_id.to_string()], |row| {
                let raw: String = row.get(0)?;
                let seq_id: i64 = row.get(1)?;
                let mut event: EventEnvelope =
                    serde_json::from_str(&raw).map_err(to_sql_conversion)?;
                event.seq_id = Some(seq_id);
                Ok(event)
            })
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_session_event_log(&self, session_id: SessionId) -> Result<Vec<StoredSessionEvent>> {
        load_session_event_log_from_connection(&self.connection, session_id)
    }

    /// Loads only events of one kind (optionally branch-scoped) through the
    /// `events(session_id, event_kind, seq_id)` index, so control-flow
    /// lookups (latest turn boundary, finished-turn checks) stop replaying
    /// whole session logs.
    pub fn load_events_of_kind(
        &self,
        session_id: SessionId,
        event_kind: &str,
        branch_id: Option<BranchId>,
    ) -> Result<Vec<EventEnvelope>> {
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT event_json, seq_id
                 FROM events
                 WHERE session_id = ?1 AND event_kind = ?2
                   AND (?3 IS NULL OR branch_id = ?3)
                 ORDER BY seq_id ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![
                    session_id.to_string(),
                    event_kind,
                    branch_id.map(|id| id.to_string())
                ],
                |row| {
                    let raw: String = row.get(0)?;
                    let seq_id: i64 = row.get(1)?;
                    let mut event: EventEnvelope =
                        serde_json::from_str(&raw).map_err(to_sql_conversion)?;
                    event.seq_id = Some(seq_id);
                    Ok(event)
                },
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    /// The session's current active-turn claim, straight from the
    /// coordination projection.
    pub fn active_turn_claim(&self, session_id: SessionId) -> Result<Option<(BranchId, TurnId)>> {
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT branch_id, turn_id FROM active_turn_projection WHERE session_id = ?1",
            )
            .map_err(storage_error)?;
        let mut rows = statement
            .query_map(params![session_id.to_string()], |row| {
                let branch_id: String = row.get(0)?;
                let turn_id: String = row.get(1)?;
                Ok((
                    branch_id.parse().map_err(to_sql_conversion)?,
                    turn_id.parse().map_err(to_sql_conversion)?,
                ))
            })
            .map_err(storage_error)?;
        rows.next().transpose().map_err(storage_error)
    }

    pub fn load_unfinished_turns(&self) -> Result<Vec<TurnRecoveryRecord>> {
        let mut stmt = self.connection.prepare(
           "SELECT e.event_json,e.seq_id FROM active_turn_projection a JOIN controller_events e
            ON e.seq_id=a.started_seq_id AND e.session_id=a.session_id AND e.branch_id=a.branch_id
            ORDER BY a.started_seq_id").map_err(storage_error)?;
        let mut rows = stmt.query([]).map_err(storage_error)?;
        let mut turns = Vec::new();
        while let Some(row) = rows.next().map_err(storage_error)? {
            let event: EventEnvelope =
                serde_json::from_str(&row.get::<_, String>(0).map_err(storage_error)?)?;
            let EventPayload::TurnStarted {
                turn_id,
                provider,
                model,
                source,
                resumed_from_call_id,
                ..
            } = event.payload
            else {
                return Err(BelltowerError::Storage(
                    "active turn missing its start".into(),
                ));
            };
            turns.push(TurnRecoveryRecord {
                session_id: event.session_id,
                branch_id: event.branch_id,
                turn_id,
                provider,
                model,
                source,
                resumed_from_call_id,
                started_seq_id: row.get(1).map_err(storage_error)?,
            });
        }
        Ok(turns)
    }

    pub fn load_messages(
        &self,
        session_id: SessionId,
        branch_id: Option<BranchId>,
    ) -> Result<Vec<Message>> {
        if let Some(branch_id) = branch_id {
            self.load_messages_for_branch(session_id, branch_id)
        } else {
            self.load_session_messages_flat(session_id)
        }
    }

    pub fn load_context_messages(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<Vec<ContextMessageRecord>> {
        self.load_context_messages_for_branch(session_id, branch_id)
    }

    pub fn load_local_branch_messages(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<Vec<Message>> {
        self.load_messages_for_exact_branch(session_id, branch_id, None)
    }

    pub fn load_operator_command_events(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<Vec<EventEnvelope>> {
        let lineage = self.branch_lineage(session_id, branch_id)?;
        let mut events = Vec::new();
        for (branch, upper_bound) in visible_branch_ranges(&lineage) {
            events.extend(self.load_operator_command_events_for_exact_branch(
                session_id,
                branch,
                upper_bound,
            )?);
        }
        Ok(events)
    }

    /// The native proposal messages for this exact tool run, in model order.
    /// Historical single-call requests have no parent batch span.
    pub fn tool_batch_proposals(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        request_seq: i64,
    ) -> Result<Vec<EventEnvelope>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT m.event_json, m.seq_id FROM tool_run_projection r
             JOIN events request ON request.seq_id = r.requested_seq_id
             JOIN events m ON m.session_id = r.session_id AND m.branch_id = r.branch_id
               AND m.span_id = request.parent_span_id AND m.event_kind = 'message.appended'
             WHERE r.session_id = ?1 AND r.branch_id = ?2 AND r.requested_seq_id = ?3
             ORDER BY m.seq_id",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string(), branch_id.to_string(), request_seq],
                |row| {
                    let raw: String = row.get(0)?;
                    let mut event: EventEnvelope =
                        serde_json::from_str(&raw).map_err(to_sql_conversion)?;
                    event.seq_id = Some(row.get(1)?);
                    Ok(event)
                },
            )
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)
    }

    /// Calls proposed after the last tool reached by a stopped turn. If a
    /// human can still resume that tool, its siblings stay pending with it.
    pub fn unstarted_batch_calls(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
    ) -> Result<Vec<bt_core::ToolCall>> {
        let last = self.connection.query_row(
            "SELECT r.call_id, COALESCE(a.status = 'pending', 0)
                               OR (r.tool_name = 'ask' AND r.status = 'requested'), r.requested_seq_id
             FROM controller_tools r
             LEFT JOIN controller_approvals a USING(request_event_id)
             WHERE r.session_id = ?1 AND r.branch_id = ?2 AND r.owner_turn_id = ?3
             ORDER BY r.requested_seq_id DESC LIMIT 1",
            params![session_id.to_string(), branch_id.to_string(), turn_id.to_string()],
            |row| Ok((ToolCallId::new(row.get::<_, String>(0)?), row.get::<_, bool>(1)?,row.get::<_,i64>(2)?)),
        ).optional().map_err(storage_error)?;
        let Some((call_id, false, request_seq)) = last else {
            return Ok(Vec::new());
        };
        let mut proposals = self
            .tool_batch_proposals(session_id, branch_id, request_seq)?
            .into_iter()
            .filter_map(|event| match event.payload {
                EventPayload::MessageAppended { message } => message.tool_call().cloned(),
                _ => None,
            });
        proposals.find(|call| call.call_id == call_id.0);
        Ok(proposals.collect())
    }

    /// Journal boundary of the model request that produced a pending call.
    pub fn model_request_before(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        turn_id: TurnId,
        requested_seq_id: i64,
    ) -> Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT MAX(recorded_seq_id) FROM context_manifest_projection
             WHERE session_id = ?1 AND branch_id = ?2 AND turn_id = ?3 AND recorded_seq_id < ?4",
                params![
                    session_id.to_string(),
                    branch_id.to_string(),
                    turn_id.to_string(),
                    requested_seq_id
                ],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    /// Definitions actually offered on the measured call. Older manifests may
    /// carry references only, in which case their schema cost is unknown.
    pub fn completion_tools(
        &self,
        session_id: SessionId,
        turn_id: TurnId,
        ordinal: u32,
    ) -> Result<Option<Vec<bt_core::ToolSpec>>> {
        let json: Option<String> = self.connection.query_row(
            "SELECT json_extract(manifest_json, '$.request.tools') FROM context_manifest_projection
             WHERE session_id = ?1 AND turn_id = ?2 AND llm_call_ordinal = ?3",
            params![session_id.to_string(), turn_id.to_string(), ordinal],
            |row| row.get(0),
        ).optional().map_err(storage_error)?.flatten();
        Ok(json.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub fn load_turn_context_manifests(
        &self,
        session_id: SessionId,
        turn_id: TurnId,
    ) -> Result<Vec<ContextManifestProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT session_id, branch_id, turn_id, llm_call_ordinal, provider, model,
                        settings_revision_id, context_boundary_seq_id, message_count, tool_count,
                        attachment_count, compacted, manifest_json, recorded_event_id,
                        recorded_seq_id, recorded_at
                 FROM context_manifest_projection
                 WHERE session_id = ?1 AND turn_id = ?2
                 ORDER BY recorded_seq_id ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string(), turn_id.to_string()],
                |row| {
                    let session_id: String = row.get(0)?;
                    let branch_id: String = row.get(1)?;
                    let turn_id: String = row.get(2)?;
                    let llm_call_ordinal: i64 = row.get(3)?;
                    let settings_revision_id: i64 = row.get(6)?;
                    let message_count: i64 = row.get(8)?;
                    let tool_count: i64 = row.get(9)?;
                    let attachment_count: i64 = row.get(10)?;
                    let compacted: i64 = row.get(11)?;
                    let manifest_json: String = row.get(12)?;
                    let recorded_event_id: String = row.get(13)?;
                    let recorded_at: String = row.get(15)?;
                    Ok(ContextManifestProjection {
                        session_id: session_id.parse().map_err(to_sql_conversion)?,
                        branch_id: branch_id.parse().map_err(to_sql_conversion)?,
                        turn_id: turn_id.parse().map_err(to_sql_conversion)?,
                        llm_call_ordinal: u32::try_from(llm_call_ordinal)
                            .map_err(to_sql_conversion)?,
                        provider: row.get(4)?,
                        model: row.get(5)?,
                        settings_revision_id: u64::try_from(settings_revision_id)
                            .map_err(to_sql_conversion)?,
                        context_boundary_seq_id: row.get(7)?,
                        message_count: u32::try_from(message_count).map_err(to_sql_conversion)?,
                        tool_count: u32::try_from(tool_count).map_err(to_sql_conversion)?,
                        attachment_count: u32::try_from(attachment_count)
                            .map_err(to_sql_conversion)?,
                        compacted: compacted != 0,
                        manifest: serde_json::from_str(&manifest_json)
                            .map_err(to_sql_conversion)?,
                        recorded_event_id: recorded_event_id.parse().map_err(to_sql_conversion)?,
                        recorded_seq_id: row.get(14)?,
                        recorded_at: parse_time(recorded_at)?,
                    })
                },
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    /// Per-turn inspection summaries from the incrementally maintained
    /// `turn_projection` read model, ordered by each turn's first event
    /// sequence. This is the projection behind turn history; it never
    /// replays the event log.
    pub fn preceding_turn_model(
        &self,
        session: SessionId,
        branch: BranchId,
        turn: TurnId,
    ) -> Result<Option<String>> {
        self.connection.query_row(
            "SELECT model FROM turn_projection WHERE session_id=?1 AND branch_id=?2 AND turn_id<>?3 AND model<>'' ORDER BY event_seq_start DESC LIMIT 1",
            params![session.to_string(), branch.to_string(), turn.to_string()], |row| row.get(0))
            .optional().map_err(storage_error)
    }

    /// A settings revision can leave the model unset. The admission event
    /// fixes the actual connection default even if it changes on restart.
    pub fn admitted_turn_settings(
        &self,
        session: SessionId,
        branch: BranchId,
        turn: TurnId,
    ) -> Result<(u64, String, String)> {
        let event: Option<String> = self.connection.query_row(
            "SELECT e.event_json FROM execution_event_index i CROSS JOIN events e ON e.seq_id=i.seq_id
             WHERE i.session_id=?1 AND i.turn_id=?2 AND e.branch_id=?3 AND e.event_kind='turn.started'",
            params![session.to_string(),turn.to_string(),branch.to_string()],|row| row.get(0))
            .optional().map_err(storage_error)?;
        if let Some(raw) = event
            && let EventPayload::TurnStarted {
                settings_revision_id,
                provider,
                model,
                ..
            } = serde_json::from_str::<EventEnvelope>(&raw)?.payload
        {
            return Ok((settings_revision_id, provider, model));
        }
        Err(BelltowerError::InvalidState(format!(
            "turn `{turn}` is missing turn.started settings on its branch"
        )))
    }

    pub fn task_pending_approvals(&self, root: SessionId) -> Result<Vec<EventEnvelope>> {
        let mut stmt = self.connection.prepare_cached(
            "WITH RECURSIVE tree(id) AS (SELECT ?1 UNION SELECT session_id FROM sessions JOIN tree ON parent_session_id = tree.id)
             SELECT e.seq_id, e.event_json FROM tree JOIN controller_approvals a ON a.session_id = tree.id
             JOIN events e ON e.seq_id = a.requested_seq_id
             WHERE a.status='pending' AND e.event_kind='tool.approval.requested' ORDER BY e.seq_id"
        ).map_err(storage_error)?;
        let rows = stmt
            .query_map([root.to_string()], |row| {
                let mut event: EventEnvelope =
                    serde_json::from_str(&row.get::<_, String>(1)?).map_err(to_sql_conversion)?;
                event.seq_id = Some(row.get(0)?);
                Ok(event)
            })
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_turn_projections(&self, session_id: SessionId) -> Result<Vec<TurnInspection>> {
        crate::turn_projection::load_turn_projections_ordered(
            &self.connection,
            &session_id.to_string(),
        )
        .map_err(storage_error)
    }

    pub fn load_branch_messages_page(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        before_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<TranscriptPage<SequencedMessageRecord>> {
        let lineage = self.branch_lineage(session_id, branch_id)?;
        let summary = lineage
            .last()
            .and_then(|branch| branch.summary.as_ref())
            .filter(|summary| !summary.trim().is_empty())
            .map(|summary| {
                Message::text(Role::System, format!("Branch handoff summary:\n{summary}"))
            });
        let lineage_bounds = self.branch_lineage_bounds(session_id, branch_id)?;

        let (mut items, oldest_seq_id, newest_seq_id, has_more_before) = self.load_page_rows(
            "SELECT e.seq_id, mp.content_json
             FROM message_projection mp
             JOIN events e ON e.event_id = mp.event_id
             WHERE mp.session_id = ?1 AND {lineage_filter}
               AND (?{before_idx} IS NULL OR e.seq_id < ?{before_idx})
             ORDER BY e.seq_id DESC
             LIMIT ?{limit_idx}",
            session_id,
            &lineage_bounds,
            before_seq_id,
            limit,
            |row| {
                let seq_id: i64 = row.get(0)?;
                let raw: String = row.get(1)?;
                Ok(SequencedMessageRecord {
                    seq_id,
                    message: serde_json::from_str(&raw).map_err(to_sql_conversion)?,
                })
            },
        )?;

        if !has_more_before && let Some(summary) = summary {
            items.insert(
                0,
                SequencedMessageRecord {
                    seq_id: 0,
                    message: summary,
                },
            );
        }

        Ok(TranscriptPage {
            items,
            oldest_seq_id,
            newest_seq_id,
            has_more_before,
        })
    }

    pub fn load_branch_operator_commands_page(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        before_seq_id: Option<i64>,
        limit: usize,
    ) -> Result<TranscriptPage<RecordedOperatorCommandRecord>> {
        let lineage_bounds = self.branch_lineage_bounds(session_id, branch_id)?;
        let (items, oldest_seq_id, newest_seq_id, has_more_before) = self.load_page_rows(
            "SELECT e.seq_id, e.occurred_at, e.event_json
             FROM events e
             WHERE e.session_id = ?1 AND e.event_kind = 'operator.command.recorded'
               AND {lineage_filter}
               AND (?{before_idx} IS NULL OR e.seq_id < ?{before_idx})
             ORDER BY e.seq_id DESC
             LIMIT ?{limit_idx}",
            session_id,
            &lineage_bounds,
            before_seq_id,
            limit,
            |row| {
                let seq_id: i64 = row.get(0)?;
                let occurred_at = parse_time(row.get::<_, String>(1)?)?;
                let raw: String = row.get(2)?;
                let mut event: EventEnvelope =
                    serde_json::from_str(&raw).map_err(to_sql_conversion)?;
                event.seq_id = Some(seq_id);
                match event.payload {
                    EventPayload::OperatorCommandRecorded {
                        command_type,
                        raw_input,
                        output,
                        success,
                    } => Ok(RecordedOperatorCommandRecord {
                        seq_id,
                        occurred_at,
                        command_type,
                        raw_input,
                        output,
                        success,
                    }),
                    _ => Err(to_sql_conversion(std::io::Error::other(
                        "expected operator command event",
                    ))),
                }
            },
        )?;

        Ok(TranscriptPage {
            items,
            oldest_seq_id,
            newest_seq_id,
            has_more_before,
        })
    }

    pub fn save_chat_auto_approval(&mut self, enabled: bool, event: &EventEnvelope) -> Result<i64> {
        let tx = self.connection.transaction().map_err(storage_error)?;
        let statement = if enabled {
            "INSERT OR IGNORE INTO chat_auto_approvals (session_id) VALUES (?1)"
        } else {
            "DELETE FROM chat_auto_approvals WHERE session_id = ?1"
        };
        tx.execute(statement, params![event.session_id.to_string()])
            .map_err(storage_error)?;
        let seq = Self::append_event_in_tx(&tx, event)?;
        tx.commit().map_err(storage_error)?;
        Ok(seq)
    }

    pub fn load_chat_auto_approvals(&self) -> Result<Vec<SessionId>> {
        let mut query = self
            .connection
            .prepare("SELECT session_id FROM chat_auto_approvals")
            .map_err(storage_error)?;
        let rows = query
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(storage_error)?;
        rows.map(|row| {
            row.map_err(storage_error)?
                .parse::<SessionId>()
                .map_err(|err| BelltowerError::Storage(err.to_string()))
        })
        .collect()
    }

    pub fn rename_session_with_event(&mut self, name: &str, event: &EventEnvelope) -> Result<i64> {
        let tx = self.connection.transaction().map_err(storage_error)?;
        // A slow background response can never overwrite a manual rename.
        tx.execute(
            "DELETE FROM chat_titles WHERE session_id=?1",
            [event.session_id.to_string()],
        )
        .map_err(storage_error)?;
        tx.execute(
            "UPDATE sessions SET display_name = ?1 WHERE session_id = ?2",
            params![name, event.session_id.to_string()],
        )
        .map_err(storage_error)?;
        let seq = Self::append_event_in_tx(&tx, event)?;
        tx.commit().map_err(storage_error)?;
        Ok(seq)
    }

    pub fn set_default_branch(&mut self, session_id: SessionId, branch_id: BranchId) -> Result<()> {
        let tx = self.connection.transaction().map_err(storage_error)?;
        Self::set_default_branch_in_tx(&tx, session_id, branch_id)?;
        tx.commit().map_err(storage_error)?;
        Ok(())
    }

    pub fn set_default_branch_with_event(
        &mut self,
        session_id: SessionId,
        branch_id: BranchId,
        event: &EventEnvelope,
    ) -> Result<i64> {
        let tx = self.connection.transaction().map_err(storage_error)?;
        Self::set_default_branch_in_tx(&tx, session_id, branch_id)?;
        let seq_id = Self::append_event_in_tx(&tx, event)?;
        tx.commit().map_err(storage_error)?;
        Ok(seq_id)
    }

    fn set_default_branch_in_tx(
        tx: &Transaction<'_>,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<()> {
        let branch_exists = tx
            .query_row(
                "SELECT 1 FROM branches WHERE session_id = ?1 AND branch_id = ?2",
                params![session_id.to_string(), branch_id.to_string()],
                |_| Ok(()),
            )
            .optional()
            .map_err(storage_error)?
            .is_some();
        if !branch_exists {
            return Err(BelltowerError::InvalidState(format!(
                "branch {branch_id} not found in session {session_id}"
            )));
        }
        tx.execute(
            "UPDATE branches SET is_default = CASE WHEN branch_id = ?2 THEN 1 ELSE 0 END WHERE session_id = ?1",
            params![session_id.to_string(), branch_id.to_string()],
        )
        .map_err(storage_error)?;
        Ok(())
    }

    pub fn update_branch_summary(
        &mut self,
        branch_id: BranchId,
        summary: Option<&str>,
    ) -> Result<()> {
        self.connection
            .execute(
                "UPDATE branches SET summary = ?1 WHERE branch_id = ?2",
                params![summary, branch_id.to_string()],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn load_approvals(&self, session_id: SessionId) -> Result<Vec<ApprovalProjection>> {
        self.load_approvals_with_scope(session_id, false, None)
    }

    pub fn load_controller_approvals(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<ApprovalProjection>> {
        self.load_approvals_with_scope(session_id, true, None)
    }

    fn load_approvals_with_scope(
        &self,
        session_id: SessionId,
        local_only: bool,
        key: Option<bt_core::EventId>,
    ) -> Result<Vec<ApprovalProjection>> {
        let table = if local_only {
            "controller_approvals"
        } else {
            "approval_projection"
        };
        let filter = if local_only {
            "AND status='pending'"
        } else {
            ""
        };
        let mut statement = self
            .connection
            .prepare(&format!(
                "SELECT call_id, session_id, tool_name, status, branch_id, turn_id, requested_seq_id, request_fingerprint, request_snapshot_json, decision_json, resolution_json, updated_at, request_event_id
             FROM {table}
             WHERE session_id = ?1 {filter} AND (?2 IS NULL OR request_event_id=?2)
             ORDER BY requested_seq_id ASC",
            ))
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string(), key.map(|k| k.to_string())],
                |row| {
                    let request_snapshot_json: Option<String> = row.get(8)?;
                    let decision_json: Option<String> = row.get(9)?;
                    let resolution_json: Option<String> = row.get(10)?;
                    Ok(ApprovalProjection {
                        request_event_id: bt_core::EventId(
                            row.get::<_, String>(12)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        call_id: ToolCallId::new(row.get::<_, String>(0)?),
                        session_id: SessionId(
                            row.get::<_, String>(1)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        tool_name: row.get(2)?,
                        status: row.get(3)?,
                        branch_id: row
                            .get::<_, Option<String>>(4)?
                            .map(|value| value.parse().map(BranchId))
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        turn_id: row
                            .get::<_, Option<String>>(5)?
                            .map(|value| value.parse().map(TurnId))
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        requested_seq_id: row.get(6)?,
                        request_fingerprint: row.get(7)?,
                        request_snapshot: request_snapshot_json
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        decision: decision_json
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        resolution: resolution_json
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        updated_at: parse_time(row.get::<_, String>(11)?)?,
                    })
                },
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_session_control(
        &self,
        session_id: SessionId,
    ) -> Result<Option<SessionControlProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT session_id, cancel_requested, updated_at
                 FROM session_control_projection
                 WHERE session_id = ?1",
            )
            .map_err(storage_error)?;
        statement
            .query_row(params![session_id.to_string()], |row| {
                Ok(SessionControlProjection {
                    session_id: SessionId(
                        row.get::<_, String>(0)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                    ),
                    cancel_requested: row.get::<_, i64>(1)? != 0,
                    updated_at: parse_time(row.get::<_, String>(2)?)?,
                })
            })
            .optional()
            .map_err(storage_error)
    }

    pub fn load_pending_queued_messages(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<QueuedMessageProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT queue_event_id, session_id, branch_id, message_json, settings_revision_id, status, source_seq, enqueued_at, resolved_at
                 FROM controller_queue
                 WHERE session_id = ?1 AND status = 'pending'
                 ORDER BY source_seq ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![session_id.to_string()], |row| {
                let resolved_at: Option<String> = row.get(8)?;
                Ok(QueuedMessageProjection {
                    queue_event_id: row
                        .get::<_, String>(0)?
                        .parse()
                        .map_err(to_sql_conversion)?,
                    session_id: SessionId(
                        row.get::<_, String>(1)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                    ),
                    branch_id: row
                        .get::<_, String>(2)?
                        .parse()
                        .map_err(to_sql_conversion)?,
                    message: serde_json::from_str(&row.get::<_, String>(3)?)
                        .map_err(to_sql_conversion)?,
                    settings_revision_id: row.get::<_, i64>(4)?.max(1) as u64,
                    status: row.get(5)?,
                    source_seq: row.get(6)?,
                    enqueued_at: parse_time(row.get::<_, String>(7)?)?,
                    resolved_at: resolved_at.map(parse_time).transpose()?,
                })
            })
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_session_settings_revision(
        &self,
        session_id: SessionId,
        settings_revision_id: u64,
    ) -> Result<Option<SessionSettingsRevisionProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT session_id, settings_revision_id, connection_id, model_id, tool_mode, updated_at, provider_endpoint
                 FROM session_settings_revision_projection
                 WHERE session_id = ?1 AND settings_revision_id = ?2",
            )
            .map_err(storage_error)?;
        statement
            .query_row(
                params![session_id.to_string(), settings_revision_id as i64],
                |row| {
                    Ok(SessionSettingsRevisionProjection {
                        session_id: SessionId(
                            row.get::<_, String>(0)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        settings_revision_id: row.get::<_, i64>(1)?.max(1) as u64,
                        connection_id: bt_core::ConnectionId::new(row.get::<_, String>(2)?),
                        model_id: row.get(3)?,
                        provider_endpoint: row.get(6)?,
                        tool_mode: parse_session_tool_mode(row.get::<_, String>(4)?),
                        updated_at: parse_time(row.get::<_, String>(5)?)?,
                    })
                },
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn load_pending_steers(&self, session_id: SessionId) -> Result<Vec<SteerProjection>> {
        self.pending_steers(session_id, None)
    }

    pub fn load_pending_steers_for_branch(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<Vec<SteerProjection>> {
        self.pending_steers(session_id, Some(branch_id))
    }

    fn pending_steers(
        &self,
        session_id: SessionId,
        branch_id: Option<BranchId>,
    ) -> Result<Vec<SteerProjection>> {
        let mut statement = self
            .connection
            .prepare(
                r#"SELECT p.steer_event_id, p.session_id, p.branch_id, p.message, p.settings_revision_id,
                          p.status, p.source_seq, p.enqueued_at, p.resolved_at,
                          json_extract(e.event_json, '$.attributes."user.id"')
                   FROM controller_steers p JOIN events e ON e.seq_id = p.source_seq
                   WHERE p.session_id = ?1 AND (?2 IS NULL OR p.branch_id = ?2) AND p.status = 'pending'
                   ORDER BY p.source_seq ASC"#,
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string(), branch_id.map(|id| id.to_string())],
                |row| {
                    let resolved_at: Option<String> = row.get(8)?;
                    Ok(SteerProjection {
                        steer_event_id: row
                            .get::<_, String>(0)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                        session_id: SessionId(
                            row.get::<_, String>(1)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        branch_id: row
                            .get::<_, String>(2)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                        participant: row
                            .get::<_, Option<String>>(9)?
                            .map(|id| serde_json::from_value(serde_json::Value::String(id)))
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        message: row.get(3)?,
                        settings_revision_id: row.get::<_, i64>(4)?.max(1) as u64,
                        status: row.get(5)?,
                        source_seq: row.get(6)?,
                        enqueued_at: parse_time(row.get::<_, String>(7)?)?,
                        resolved_at: resolved_at.map(parse_time).transpose()?,
                    })
                },
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_session_settings_snapshot(
        &self,
        session_id: SessionId,
        settings_revision_id: u64,
    ) -> Result<Option<SessionSettingsSnapshot>> {
        Ok(self
            .load_session_settings_revision(session_id, settings_revision_id)?
            .map(|projection| SessionSettingsSnapshot {
                session_id: projection.session_id,
                settings_revision_id: projection.settings_revision_id,
                connection_id: projection.connection_id,
                model_id: projection.model_id,
                provider_endpoint: projection.provider_endpoint,
                tool_mode: projection.tool_mode,
                updated_at: projection.updated_at,
            }))
    }

    pub fn load_reusable_approvals(&self) -> Result<Vec<ReusableApprovalProjection>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT event_json, seq_id
                 FROM controller_events
                 WHERE event_kind = 'tool.approval.resolved'
                 ORDER BY seq_id ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                let raw: String = row.get(0)?;
                let seq_id: i64 = row.get(1)?;
                let mut event: EventEnvelope =
                    serde_json::from_str(&raw).map_err(to_sql_conversion)?;
                event.seq_id = Some(seq_id);
                Ok(event)
            })
            .map_err(storage_error)?;
        let mut approvals = Vec::new();
        for row in rows {
            let event = row.map_err(storage_error)?;
            let EventPayload::ToolApprovalResolved {
                request_fingerprint,
                resolution,
                decision,
                ..
            } = event.payload
            else {
                continue;
            };
            let fingerprint = resolution
                .map(|resolution| resolution.request_fingerprint)
                .or(request_fingerprint);
            let scope = match &decision {
                bt_core::ApprovalDecision::Approved { scope, .. }
                | bt_core::ApprovalDecision::Denied { scope, .. } => *scope,
            };
            if !matches!(scope, ApprovalScope::Session | ApprovalScope::Always) {
                continue;
            }
            if let Some(request_fingerprint) = fingerprint {
                approvals.push(ReusableApprovalProjection {
                    session_id: event.session_id,
                    request_fingerprint,
                    decision,
                });
            }
        }
        Ok(approvals)
    }

    pub fn load_unfinished_unbound_tool_operations(
        &self,
    ) -> Result<Vec<ToolOperationRecoveryRecord>> {
        // Operator context and request are committed together in that order.
        let mut stmt = self
            .connection
            .prepare(
                "SELECT e.event_json,e.seq_id,c.event_json FROM controller_tools r
             JOIN controller_events e ON e.seq_id=r.requested_seq_id
             LEFT JOIN controller_events c ON c.seq_id=e.seq_id-1 AND c.session_id=e.session_id
               AND c.branch_id=e.branch_id AND c.event_kind='tool.operation.recorded'
             WHERE r.owner_turn_id IS NULL AND r.status='requested' ORDER BY e.seq_id",
            )
            .map_err(storage_error)?;
        let rows = stmt
            .query_map([], |row| {
                let event: EventEnvelope =
                    serde_json::from_str(&row.get::<_, String>(0)?).map_err(to_sql_conversion)?;
                let EventPayload::ToolCallRequested {
                    call_id, tool_name, ..
                } = event.payload
                else {
                    return Err(rusqlite::Error::InvalidQuery);
                };
                let context = row
                    .get::<_, Option<String>>(2)?
                    .map(|s| serde_json::from_str::<EventEnvelope>(&s))
                    .transpose()
                    .map_err(to_sql_conversion)?;
                let operation = match context.map(|e| e.payload) {
                    Some(EventPayload::ToolOperationRecorded {
                        call_id: id,
                        tool_name: name,
                        operation,
                    }) if id == call_id && name == tool_name => operation,
                    _ => ToolOperationContext::default(),
                };
                Ok(ToolOperationRecoveryRecord {
                    session_id: event.session_id,
                    branch_id: event.branch_id,
                    call_id,
                    tool_name,
                    operation,
                    requested_seq_id: row.get(1)?,
                })
            })
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)
    }

    /// Same question validity as the action form, without loading completed tool
    /// bodies or hydrating call provenance for a display count.
    pub fn pending_input_count(&self, session: SessionId) -> Result<u32> {
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT json_extract(arguments_json,'$.question') FROM controller_tools
             WHERE session_id=?1 AND tool_name='ask' AND status='requested'
               AND json_type(arguments_json,'$.question')='text'",
            )
            .map_err(storage_error)?;
        let mut rows = statement
            .query([session.to_string()])
            .map_err(storage_error)?;
        let mut count = 0;
        while let Some(row) = rows.next().map_err(storage_error)? {
            let question: String = row.get(0).map_err(storage_error)?;
            if !question.trim().is_empty() {
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn load_tool_runs(&self, session_id: SessionId) -> Result<Vec<ToolRunProjection>> {
        self.load_tool_runs_with_scope(session_id, false, None)
    }

    pub fn load_controller_tool_runs(
        &self,
        session_id: SessionId,
    ) -> Result<Vec<ToolRunProjection>> {
        self.load_tool_runs_with_scope(session_id, true, None)
    }

    fn load_tool_runs_with_scope(
        &self,
        session_id: SessionId,
        local_only: bool,
        key: Option<bt_core::EventId>,
    ) -> Result<Vec<ToolRunProjection>> {
        let table = if local_only {
            "controller_tools"
        } else {
            "tool_run_projection"
        };
        let filter = if local_only {
            "AND status='requested'"
        } else {
            ""
        };
        let mut statement = self.connection.prepare(&format!(
            "SELECT call_id, session_id, tool_name, status, branch_id, turn_id, requested_seq_id, arguments_json, result_json, updated_at, request_event_id,finished_seq_id
             FROM {table}
             WHERE session_id = ?1 {filter} AND (?2 IS NULL OR request_event_id=?2)
             ORDER BY requested_seq_id ASC",
        )).map_err(storage_error)?;
        let rows = statement
            .query_map(
                params![session_id.to_string(), key.map(|k| k.to_string())],
                |row| {
                    Ok(ToolRunProjection {
                        request_event_id: bt_core::EventId(
                            row.get::<_, String>(10)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        finished_seq_id: row.get(11)?,
                        call_id: ToolCallId::new(row.get::<_, String>(0)?),
                        session_id: SessionId(
                            row.get::<_, String>(1)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        tool_name: row.get(2)?,
                        status: row.get(3)?,
                        branch_id: row
                            .get::<_, Option<String>>(4)?
                            .map(|value| value.parse().map(BranchId))
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        turn_id: row
                            .get::<_, Option<String>>(5)?
                            .map(|value| value.parse().map(TurnId))
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        requested_seq_id: row.get(6)?,
                        arguments: row
                            .get::<_, Option<String>>(7)?
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        result: row
                            .get::<_, Option<String>>(8)?
                            .as_deref()
                            .map(serde_json::from_str)
                            .transpose()
                            .map_err(to_sql_conversion)?,
                        updated_at: parse_time(row.get::<_, String>(9)?)?,
                    })
                },
            )
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    /// Walk backwards from the selected fork event, respecting each ancestor's own fork point.
    fn plan_at_fork(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        through: Option<bt_core::EventId>,
    ) -> Result<Option<Vec<bt_core::PlanItem>>> {
        let mut latest = self
            .connection
            .prepare_cached(
                "SELECT event_json FROM events
             WHERE session_id = ?1 AND branch_id = ?2 AND event_kind = 'plan.updated'
               AND seq_id <= (SELECT seq_id FROM events WHERE event_id = ?3)
             ORDER BY seq_id DESC LIMIT 1",
            )
            .map_err(storage_error)?;
        let lineage = self.branch_lineage(session_id, branch_id)?;
        for (branch, ancestor_end) in visible_branch_ranges(&lineage).rev() {
            if let Some(end) = ancestor_end.or(through) {
                let json: Option<String> = latest
                    .query_row(
                        params![session_id.to_string(), branch.to_string(), end.to_string()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(storage_error)?;
                if let Some(json) = json {
                    let event: EventEnvelope = serde_json::from_str(&json)?;
                    let EventPayload::PlanUpdated { items } = event.payload else {
                        return Err(BelltowerError::Storage(
                            "expected plan.updated payload".into(),
                        ));
                    };
                    return Ok(Some(items));
                }
            }
        }
        Ok(None)
    }

    pub fn load_branch_plan(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
    ) -> Result<Option<PlanProjection>> {
        self.connection
            .query_row(
                "SELECT session_id, branch_id, items_json, updated_at
                 FROM plan_projection
                 WHERE session_id = ?1 AND branch_id = ?2",
                params![session_id.to_string(), branch_id.to_string()],
                |row| {
                    Ok(PlanProjection {
                        session_id: SessionId(
                            row.get::<_, String>(0)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        branch_id: BranchId(
                            row.get::<_, String>(1)?
                                .parse()
                                .map_err(to_sql_conversion)?,
                        ),
                        items: serde_json::from_str(&row.get::<_, String>(2)?)
                            .map_err(to_sql_conversion)?,
                        updated_at: parse_time(row.get::<_, String>(3)?)?,
                    })
                },
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn load_branch_heads(&self, session_id: SessionId) -> Result<Vec<BranchHead>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT branch_id, session_id, head_event_seq, updated_at
             FROM branch_heads
             WHERE session_id = ?1
             ORDER BY updated_at ASC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![session_id.to_string()], |row| {
                Ok(BranchHead {
                    branch_id: BranchId(
                        row.get::<_, String>(0)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                    ),
                    session_id: SessionId(
                        row.get::<_, String>(1)?
                            .parse()
                            .map_err(to_sql_conversion)?,
                    ),
                    head_seq_id: row.get(2)?,
                    updated_at: parse_time(row.get::<_, String>(3)?)?,
                })
            })
            .map_err(storage_error)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(storage_error)
    }

    pub fn load_cost_summary(
        &self,
        session_id: SessionId,
    ) -> Result<Option<CostSummaryProjection>> {
        self.connection
            .query_row(
                "SELECT session_id, prompt_tokens, completion_tokens, total_tokens, total_cost_usd, unpriced_completion_count, updated_at
                 FROM cost_summary_projection
                 WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| {
                    Ok(CostSummaryProjection {
                        session_id: SessionId(row.get::<_, String>(0)?.parse().map_err(to_sql_conversion)?),
                        prompt_tokens: row.get(1)?,
                        completion_tokens: row.get(2)?,
                        total_tokens: row.get(3)?,
                        total_cost_usd: row.get(4)?,
                        unpriced_completion_count: row.get(5)?,
                        updated_at: parse_time(row.get::<_, String>(6)?)?,
                    })
                },
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn load_session_budget(
        &self,
        session_id: SessionId,
    ) -> Result<Option<SessionBudgetProjection>> {
        self.connection
            .query_row(
                "SELECT session_id, max_wall_clock_seconds, max_tokens, max_turns, max_cost_usd, tokens_used, turns_used, elapsed_seconds, cost_used_usd, updated_at
                 FROM session_budget_projection
                 WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| {
                    Ok(SessionBudgetProjection {
                        session_id: SessionId(
                            row.get::<_, String>(0)?.parse().map_err(to_sql_conversion)?,
                        ),
                        budget: BudgetConfig {
                            max_wall_clock_seconds: row
                                .get::<_, Option<i64>>(1)?
                                .map(|value| u64::try_from(value).map_err(to_sql_conversion))
                                .transpose()?,
                            max_tokens: row
                                .get::<_, Option<i64>>(2)?
                                .map(|value| u64::try_from(value).map_err(to_sql_conversion))
                                .transpose()?,
                            max_turns: row
                                .get::<_, Option<i64>>(3)?
                                .map(|value| u32::try_from(value).map_err(to_sql_conversion))
                                .transpose()?,
                            max_cost_usd: row.get(4)?,
                        },
                        tokens_used: row.get::<_, i64>(5)?.max(0) as u64,
                        turns_used: row.get::<_, i64>(6)?.max(0) as u32,
                        elapsed_seconds: row.get::<_, i64>(7)?.max(0) as u64,
                        cost_used_usd: row.get(8)?,
                        updated_at: parse_time(row.get::<_, String>(9)?)?,
                    })
                },
            )
            .optional()
            .map_err(storage_error)
    }

    pub fn reproject_completion_costs<R>(
        &mut self,
        session_id: SessionId,
        mut reprojector: R,
    ) -> Result<ReprojectionReport>
    where
        R: CompletionCostReprojector,
    {
        let tx = self.connection.transaction().map_err(storage_error)?;
        let events = load_session_event_log_from_connection(&tx, session_id)?;
        tx.execute(
            "DELETE FROM cost_summary_projection WHERE session_id = ?1",
            params![session_id.to_string()],
        )
        .map_err(storage_error)?;

        let mut report = ReprojectionReport::default();
        for stored in events {
            report.events_scanned += 1;
            let EventPayload::CompletionFinished {
                provider,
                model,
                usage,
                cost,
                ..
            } = &stored.event.payload
            else {
                continue;
            };

            report.completion_events_scanned += 1;
            let total = match stored.event.completion_charge() {
                Some(
                    charge @ (bt_core::CompletionCharge::Reported(_)
                    | bt_core::CompletionCharge::Configured(_)),
                ) => Some(charge.usd()),
                _ => {
                    let projected = reprojector.reproject_completion_cost(
                        provider,
                        model,
                        usage,
                        cost.as_ref(),
                    )?;
                    report.completion_costs_changed +=
                        u64::from(projected.as_ref() != cost.as_ref());
                    projected.map(|c| c.total_usd)
                }
            };
            Self::refresh_cost_summary_projection(
                &tx,
                stored.event.session_id,
                stored.event.occurred_at,
                usage,
                total,
            )?;
        }

        tx.commit().map_err(storage_error)?;
        Ok(report)
    }

    pub fn reproject_session_budget(&mut self, session_id: SessionId) -> Result<()> {
        let tx = self.connection.transaction().map_err(storage_error)?;
        let events = load_session_event_log_from_connection(&tx, session_id)?;
        tx.execute(
            "DELETE FROM session_budget_projection WHERE session_id = ?1",
            params![session_id.to_string()],
        )
        .map_err(storage_error)?;

        for stored in events {
            match &stored.event.payload {
                EventPayload::BudgetConfigured { budget } => {
                    Self::refresh_budget_projection_from_config(
                        &tx,
                        stored.event.session_id,
                        stored.event.occurred_at,
                        budget,
                    )?
                }
                EventPayload::BudgetCheckpoint {
                    tokens_used,
                    turns_used,
                    elapsed_seconds,
                    cost_used_usd,
                } => Self::refresh_budget_projection_from_checkpoint(
                    &tx,
                    stored.event.session_id,
                    stored.event.occurred_at,
                    *tokens_used,
                    *turns_used,
                    *elapsed_seconds,
                    *cost_used_usd,
                )?,
                _ => {}
            }
        }

        tx.commit().map_err(storage_error)?;
        Ok(())
    }

    fn committed_tool_call_count(db: &Connection, session: SessionId) -> Result<u32> {
        count_query(
            db,
            "SELECT COUNT(*) FROM events WHERE session_id = ?1 AND event_kind = 'tool.call.requested'",
            session,
        )
    }

    pub fn load_session_inspection_metrics(
        &self,
        session_id: SessionId,
    ) -> Result<SessionInspectionMetrics> {
        let message_count = count_query(
            &self.connection,
            "SELECT COUNT(*) FROM message_projection WHERE session_id = ?1",
            session_id,
        )?;
        let tool_call_count = Self::committed_tool_call_count(&self.connection, session_id)?;
        let (decided, pending_approval_count): (u32, u32) = self.connection.query_row(
            "SELECT
             (SELECT COUNT(*) FROM events WHERE session_id = ?1 AND event_kind = 'tool.approval.resolved'),
             (SELECT COUNT(*) FROM controller_approvals WHERE session_id = ?1 AND status = 'pending')",
            [session_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(storage_error)?;
        let approval_count = decided.saturating_add(pending_approval_count);
        let raw_chunk_count = count_query(
            &self.connection,
            "SELECT COUNT(*) FROM raw_chunks WHERE session_id = ?1",
            session_id,
        )?;
        let active_turn_count = count_query(
            &self.connection,
            "SELECT COUNT(*) FROM active_turn_projection WHERE session_id = ?1",
            session_id,
        )?;
        let turn_count = count_query(
            &self.connection,
            "SELECT COUNT(*) FROM events WHERE session_id = ?1 AND event_kind = 'turn.started'",
            session_id,
        )?;
        let last_seq_id = self.journal_head(session_id)?;
        let latest_turn_status = self.connection.query_row(
            "SELECT status FROM turn_projection WHERE session_id = ?1 ORDER BY event_seq_start DESC LIMIT 1",
            [session_id.to_string()],
            |row| row.get::<_, Option<String>>(0),
        ).optional().map_err(storage_error)?.flatten();
        Ok(SessionInspectionMetrics {
            last_seq_id,
            latest_turn_status,
            turn_count,
            message_count,
            tool_call_count,
            approval_count,
            pending_approval_count,
            raw_chunk_count,
            active_turn_count,
        })
    }
}

#[cfg(test)]
mod tests;
