//! Tests for SQLite session store persistence, projections, replay, and export fidelity.

use super::{ContinuationClaim, ResumedContinuationKind, SessionTurnAdmission, SqliteSessionStore};
use crate::{
    LEGACY_SESSION_EXPORT_BUNDLE_SCHEMA_VERSION, LegacySessionExporter, PortableEventPayload,
    PortableSessionBundleExporter, PortableSessionBundleImporter, SESSION_BT_ARTIFACTS_DIR,
    SESSION_BT_CHECKSUMS, SESSION_BT_EVENTS, SESSION_BT_MANIFEST, SESSION_BT_PARENT_NODE_REF_ATTR,
    SESSION_BT_RAW_CHUNK_REFS, SessionBundleArtifactInput, SessionBundleDiffRelationship,
    SessionBundleEventRecord, SessionBundleExportOptions, continue_session_bundle_directory,
    diff_session_bundle_directories, instruction_provenance_for_turn,
    validate_session_bundle_directory,
};
use bt_core::{
    ApprovalDecision, ApprovalDecisionSource, ApprovalScope, BelltowerError, BranchRecord,
    BudgetConfig, CompletionRequest, ConnectionId, ContextManifest, ContextMessageSourceRef,
    ErrorClass, EventEnvelope, EventId, EventPayload, InstructionDocument,
    MAX_RELATED_SESSION_DESCENDANTS, Message, PortableHash, RelatedSessionDeliveryMode,
    RelatedSessionMessage, RelatedSessionMessageDirection, RelatedSessionMessageId,
    RelatedSessionMessageKind, RelatedSessionMessageStatus, Role, SessionBundleArtifactMode,
    SessionBundleManifest, SessionNodeRef, SessionRecord, SessionStatus, SessionToolMode, SpanKind,
    TokenUsage, ToolCallId, ToolOperationContext, ToolResultEnvelope, TurnId, TurnInspection,
    TurnInstructionProvenance, TurnStartSource, TurnToolCallSummary, default_settings_revision_id,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use tempfile::{NamedTempFile, tempdir};
use time::OffsetDateTime;

mod history;

fn sample_session() -> (SessionRecord, BranchRecord) {
    let session = SessionRecord {
        provider_endpoint: None,
        session_id: bt_core::SessionId::new(),
        project_root: "/tmp/project".into(),
        connection_id: ConnectionId::new("local"),
        model_id: None,
        settings_revision_id: default_settings_revision_id(),
        created_at: OffsetDateTime::now_utc(),
        updated_at: OffsetDateTime::now_utc(),
        status: SessionStatus::Active,
        tool_mode: SessionToolMode::Extended,
        display_name: Some("demo".to_owned()),
        objective: None,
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
        created_at: OffsetDateTime::now_utc(),
        is_default: true,
    };
    (session, branch)
}

#[test]
fn chat_list_follows_last_activity() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (mut older, older_branch) = sample_session();
    let (newer, newer_branch) = sample_session();
    older.created_at -= time::Duration::days(1);
    older.updated_at = older.created_at;
    store.create_session(&older, &older_branch).unwrap();
    store.create_session(&newer, &newer_branch).unwrap();
    assert_eq!(store.list_chats().unwrap()[0].session_id, newer.session_id);
    let mut event = turn_started_event(&older, &older_branch, TurnId::new());
    event.occurred_at = newer.updated_at + time::Duration::seconds(2);
    store.append_event(&event).unwrap();
    assert_eq!(store.list_chats().unwrap()[0].session_id, older.session_id);
}

#[test]
fn dormant_host_views_report_committed_roots_and_human_activity() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.sqlite");
    let mut store = SqliteSessionStore::open(&path).unwrap();
    let (root, branch) = sample_session();
    store.create_session(&root, &branch).unwrap();
    let (mut child, sub) = sample_session();
    child.parent_session_id = Some(root.session_id);
    child.parent_branch_id = Some(branch.branch_id);
    store.create_session(&child, &sub).unwrap();
    let names = [("ada".into(), "Ada".into())].into();
    store
        .record_participants(root.session_id, branch.branch_id, names)
        .unwrap();
    assert_eq!(
        store
            .participant_directory(child.session_id)
            .unwrap()
            .unwrap()["ada"],
        "Ada"
    );
    let mut user = Message::text(Role::User, "An observation");
    user.participant = Some("ada".to_owned().try_into().unwrap());
    let seq = store
        .append_event(&EventEnvelope::new(
            root.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::MessageAppended { message: user },
        ))
        .unwrap();
    store
        .append_event(&EventEnvelope::new(
            root.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "Thanks"),
            },
        ))
        .unwrap();
    drop(store);
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let roots: i64 = db
        .query_row("SELECT count(*) FROM host_chat_directory", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(roots, 1);
    let activity: i64 = db.query_row(
        "SELECT max(m.seq_id) FROM host_message_activity m JOIN host_chat_directory s USING(session_id)
         WHERE s.session_id=?1 AND s.display_name='demo' AND NOT s.empty AND m.participant='ada'",
        [root.session_id.to_string()], |row| row.get(0)
    ).unwrap();
    assert_eq!(activity, seq);
}

#[test]
fn unnamed_chat_uses_first_user_text_without_writing_on_read() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (mut session, branch) = sample_session();
    session.display_name = None;
    store.create_session(&session, &branch).unwrap();
    let first = format!("  α   β\n{} ", "🧪".repeat(60));
    for (role, text) in [
        (Role::System, "instructions"),
        (Role::User, &first[..]),
        (Role::Assistant, "output"),
        (Role::User, "second"),
    ] {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(role, text),
                },
            ))
            .unwrap();
    }
    let listed = store.list_chats().unwrap();
    assert_eq!(
        listed[0].display_name,
        Some(format!("α β {}…", "🧪".repeat(51)))
    );
    assert_eq!(
        store.list_chats().unwrap()[0].updated_at,
        listed[0].updated_at
    );
    assert!(store.list_sessions().unwrap()[0].display_name.is_none());
    assert_eq!(super::chat_title(&"δ".repeat(56)), Some("δ".repeat(56)));
}

#[test]
fn incoming_heads_use_committed_messages_from_other_speakers_and_visible_agent_replies() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let lin: bt_core::ParticipantName = "Lin".to_owned().try_into().unwrap();
    assert_eq!(
        store.chat_activity(&lin).unwrap().empty,
        vec![session.session_id]
    );
    let append = |store: &mut SqliteSessionStore, message: Message| {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended { message },
            ))
            .unwrap()
    };
    let mut user = Message::text(Role::User, "From Ada");
    user.participant = Some("Ada".to_owned().try_into().unwrap());
    let peer = append(&mut store, user);
    assert!(store.chat_activity(&lin).unwrap().empty.is_empty());
    let mut own = Message::text(Role::User, "My reply");
    own.participant = Some(lin.clone());
    append(&mut store, own);
    append(&mut store, Message::text(Role::Tool, "shell output"));
    let mut calling = Message::text(Role::Assistant, "Working");
    calling.parts.push(bt_core::MessagePart::ToolCall {
        call: bt_core::ToolCall {
            tool_name: "read".into(),
            call_id: "call".into(),
            arguments: serde_json::json!({}),
        },
    });
    append(&mut store, calling);
    assert_eq!(
        store.chat_activity(&lin).unwrap().incoming[&session.session_id],
        peer
    );
    assert!(store.chat_activity(&lin).unwrap().agent_replies.is_empty());
    let reply = append(&mut store, Message::text(Role::Assistant, "Finished"));
    assert!(store.chat_activity(&lin).unwrap().agent_replies.is_empty());
    assert_eq!(
        store.chat_activity(&lin).unwrap().incoming[&session.session_id],
        reply
    );
}

fn turn_started_event(
    session: &SessionRecord,
    branch: &BranchRecord,
    turn_id: TurnId,
) -> EventEnvelope {
    turn_started_event_with_source(session, branch, turn_id, TurnStartSource::UserMessage)
}

fn turn_started_event_with_source(
    session: &SessionRecord,
    branch: &BranchRecord,
    turn_id: TurnId,
    source: TurnStartSource,
) -> EventEnvelope {
    turn_started_event_with_source_and_revision(
        session,
        branch,
        turn_id,
        source,
        session.settings_revision_id,
    )
}

fn turn_started_event_with_source_and_revision(
    session: &SessionRecord,
    branch: &BranchRecord,
    turn_id: TurnId,
    source: TurnStartSource,
    settings_revision_id: u64,
) -> EventEnvelope {
    EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::TurnStarted {
            turn_id,
            provider: "test".to_owned(),
            model: "test-model".to_owned(),
            message_count: 1,
            settings_revision_id,
            source,
            resumed_from_call_id: None,
        },
    )
    .with_turn_id(turn_id)
}

fn turn_finished_event(
    session: &SessionRecord,
    branch: &BranchRecord,
    turn_id: TurnId,
) -> EventEnvelope {
    EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::TurnFinished {
            turn_id,
            provider: "test".to_owned(),
            model: "test-model".to_owned(),
            status: "completed".to_owned(),
            finish_reason: Some("stop".to_owned()),
            latency_ms: 1,
        },
    )
    .with_turn_id(turn_id)
}

#[test]
fn only_a_completed_turn_advances_the_incoming_reply_past_progress_and_tools() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let reader = "Lin".to_owned().try_into().unwrap();
    let head = |store: &SqliteSessionStore| {
        let activity = store.chat_activity(&reader).unwrap();
        assert_eq!(activity.agent_replies, activity.incoming);
        activity.incoming.get(&session.session_id).copied()
    };
    let mut expected = None;
    for status in [
        "completed",
        "failed",
        "cancelled",
        "awaiting_approval",
        "completed",
    ] {
        let turn = TurnId::new();
        store
            .append_event(&turn_started_event(&session, &branch, turn))
            .unwrap();
        let message = |role, text| {
            EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(role, text),
                },
            )
            .with_turn_id(turn)
        };
        store
            .append_event(&message(Role::Assistant, "Checking the file"))
            .unwrap();
        store
            .append_event(&message(Role::Tool, "File contents"))
            .unwrap();
        assert_eq!(head(&store), expected);
        let reply = store
            .append_event(&message(Role::Assistant, "Result"))
            .unwrap();
        assert_eq!(head(&store), expected);
        let mut finished = turn_finished_event(&session, &branch, turn);
        if let EventPayload::TurnFinished {
            status: outcome, ..
        } = &mut finished.payload
        {
            *outcome = status.into();
        }
        store.append_event(&finished).unwrap();
        if status == "completed" {
            expected = Some(reply);
        }
        assert_eq!(head(&store), expected);
    }
}

#[test]
fn child_replies_and_progress_before_a_final_tool_result_are_quiet() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (parent, branch) = sample_session();
    let child = child_session(&parent, &branch);
    for (session, branch) in [(parent, branch), child] {
        store.create_session(&session, &branch).unwrap();
        let turn = TurnId::new();
        store
            .append_event(&turn_started_event(&session, &branch, turn))
            .unwrap();
        let message = |role| {
            EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(role, "Details"),
                },
            )
            .with_turn_id(turn)
        };
        store.append_event(&message(Role::Assistant)).unwrap();
        if session.parent_session_id.is_none() {
            store.append_event(&message(Role::Tool)).unwrap();
        }
        store
            .append_event(&turn_finished_event(&session, &branch, turn))
            .unwrap();
    }
    let reader = "Lin".to_owned().try_into().unwrap();
    let activity = store.chat_activity(&reader).unwrap();
    assert!(activity.incoming.is_empty());
    assert!(activity.agent_replies.is_empty());
}

fn queued_message_event(
    session: &SessionRecord,
    branch: &BranchRecord,
    text: &str,
) -> EventEnvelope {
    EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::SessionQueuedMessageEnqueued {
            message: Message::text(Role::User, text),
            settings_revision_id: session.settings_revision_id,
        },
    )
}

fn cancel_clear_event(session: &SessionRecord, branch: &BranchRecord) -> EventEnvelope {
    EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::SessionCancelCleared {
            reason: "superseded by direct user operation".to_owned(),
        },
    )
}

fn child_session(
    parent: &SessionRecord,
    parent_branch: &BranchRecord,
) -> (SessionRecord, BranchRecord) {
    let (mut child, child_branch) = sample_session();
    child.parent_session_id = Some(parent.session_id);
    child.parent_branch_id = Some(parent_branch.branch_id);
    child.objective = Some("investigate the delegated question".to_owned());
    (child, child_branch)
}

fn related_message_events(
    source: &SessionRecord,
    source_branch: &BranchRecord,
    destination: &SessionRecord,
    destination_branch: &BranchRecord,
    message_id: RelatedSessionMessageId,
    text: &str,
    delivery_mode: RelatedSessionDeliveryMode,
) -> (EventEnvelope, EventEnvelope) {
    let message = RelatedSessionMessage {
        message_id,
        context_message_id: bt_core::MessageId::new(),
        source_session_id: source.session_id,
        source_branch_id: source_branch.branch_id,
        caused_by_turn_id: None,
        destination_session_id: destination.session_id,
        destination_branch_id: destination_branch.branch_id,
        kind: RelatedSessionMessageKind::Instruction,
        delivery_mode,
        in_reply_to: None,
        text: text.to_owned(),
        artifact_refs: Vec::new(),
        created_at: OffsetDateTime::now_utc(),
    };
    let sent_event_id = EventId::new();
    let received_event_id = EventId::new();
    let mut sent = EventEnvelope::new(
        source.session_id,
        source_branch.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageRecorded {
            direction: RelatedSessionMessageDirection::Sent,
            counterpart_event_id: received_event_id,
            message: message.clone(),
        },
    );
    sent.event_id = sent_event_id;
    let mut received = EventEnvelope::new(
        destination.session_id,
        destination_branch.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageRecorded {
            direction: RelatedSessionMessageDirection::Received,
            counterpart_event_id: sent_event_id,
            message,
        },
    );
    received.event_id = received_event_id;
    (sent, received)
}

fn related_reply_events(
    source: &SessionRecord,
    source_branch: &BranchRecord,
    destination: &SessionRecord,
    destination_branch: &BranchRecord,
    turn_id: TurnId,
    in_reply_to: RelatedSessionMessageId,
    kind: RelatedSessionMessageKind,
    text: &str,
) -> (RelatedSessionMessageId, EventEnvelope, EventEnvelope) {
    let message_id = RelatedSessionMessageId::new();
    let message = RelatedSessionMessage {
        message_id,
        context_message_id: bt_core::MessageId::new(),
        source_session_id: source.session_id,
        source_branch_id: source_branch.branch_id,
        caused_by_turn_id: Some(turn_id),
        destination_session_id: destination.session_id,
        destination_branch_id: destination_branch.branch_id,
        kind,
        delivery_mode: RelatedSessionDeliveryMode::Wake,
        in_reply_to: Some(in_reply_to),
        text: text.to_owned(),
        artifact_refs: Vec::new(),
        created_at: OffsetDateTime::now_utc(),
    };
    let sent_event_id = EventId::new();
    let received_event_id = EventId::new();
    let mut sent = EventEnvelope::new(
        source.session_id,
        source_branch.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageRecorded {
            direction: RelatedSessionMessageDirection::Sent,
            counterpart_event_id: received_event_id,
            message: message.clone(),
        },
    )
    .with_turn_id(turn_id);
    sent.event_id = sent_event_id;
    let mut received = EventEnvelope::new(
        destination.session_id,
        destination_branch.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageRecorded {
            direction: RelatedSessionMessageDirection::Received,
            counterpart_event_id: sent_event_id,
            message,
        },
    );
    received.event_id = received_event_id;
    (message_id, sent, received)
}

fn child_spawn_events(
    parent: &SessionRecord,
    parent_branch: &BranchRecord,
    child: &SessionRecord,
    child_branch: &BranchRecord,
) -> [EventEnvelope; 4] {
    let objective = child.objective.clone().expect("child objective");
    [
        EventEnvelope::new(
            parent.session_id,
            parent_branch.branch_id,
            SpanKind::Chain,
            EventPayload::SessionSpawnRequested {
                child_session_id: child.session_id,
                objective: objective.clone(),
                connection_id: child.connection_id.to_string(),
                model_id: child.model_id.clone(),
            },
        ),
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Session,
            EventPayload::SessionStarted {
                project_root: child.project_root.to_string(),
                connection_id: child.connection_id.to_string(),
            },
        ),
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::SessionHandoffRecorded {
                parent_session_id: parent.session_id,
                parent_branch_id: parent_branch.branch_id,
                parent_turn_id: child.parent_turn_id,
                objective: objective.clone(),
                summary: objective.clone(),
            },
        ),
        EventEnvelope::new(
            parent.session_id,
            parent_branch.branch_id,
            SpanKind::Chain,
            EventPayload::SessionSpawned {
                child_session_id: child.session_id,
                child_branch_id: child_branch.branch_id,
                objective,
            },
        ),
    ]
}

#[test]
fn migrations_and_session_creation_work() {
    let file = NamedTempFile::new().expect("tempfile");
    let mut store = SqliteSessionStore::open(file.path()).expect("open store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let loaded = store
        .load_session(session.session_id)
        .expect("load session")
        .expect("session present");
    assert_eq!(loaded.session_id, session.session_id);
    assert!(
        !store
            .session_has_events(session.session_id)
            .expect("event presence")
    );
}

#[test]
fn private_chat_reservation_survives_restart_before_the_first_session_commit() {
    let file = NamedTempFile::new().unwrap();
    let open = || SqliteSessionStore::open(file.path()).unwrap();
    let store = open();
    // Simulate a journal that predates private creation receipts.
    store
        .connection
        .execute_batch("DROP TABLE private_chat_requests; DROP TABLE chat_title_usage;")
        .unwrap();
    drop(store);
    let store = open();
    let id = store
        .reserve_private_chat("key", b"owner, draft")
        .unwrap()
        .unwrap();
    drop(store);
    let store = open();
    assert!(store.load_session(id).unwrap().is_none());
    assert_eq!(
        store.reserve_private_chat("key", b"other, draft").unwrap(),
        None
    );
    assert_eq!(
        store.reserve_private_chat("key", b"owner, draft").unwrap(),
        Some(id)
    );
}

#[test]
fn live_completion_chunk_appends_raw_row_and_events_atomically() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let turn_id = TurnId::new();
    store
        .append_events(&[turn_started_event(&session, &branch, turn_id)])
        .expect("start turn");

    let content = serde_json::to_vec(&serde_json::json!({"delta": "hi"})).expect("raw bytes");
    let (raw_index, events) = store
        .append_live_completion_chunk(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            Some(0),
            "openai",
            "completion",
            Some(&content),
            |chunk_index| {
                Ok(EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::RawChunkPersisted {
                        provider: "openai".to_owned(),
                        chunk_index,
                        stream: "completion".to_owned(),
                        llm_call_ordinal: Some(0),
                    },
                )
                .with_turn_id(turn_id))
            },
            |raw_chunk_index| {
                Ok(EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::CompletionChunk {
                        llm_call_ordinal: Some(0),
                        deltas: Vec::new(),
                        raw_chunk_index,
                    },
                )
                .with_turn_id(turn_id))
            },
        )
        .expect("append live chunk");

    let raw_index = raw_index.expect("raw chunk row id");
    assert_eq!(events.len(), 2, "raw + completion events in one append");
    let seq_ids: Vec<i64> = events
        .iter()
        .map(|event| event.seq_id.expect("assigned seq"))
        .collect();
    assert!(
        seq_ids[1] > seq_ids[0],
        "events must be sequenced in append order"
    );
    match &events[1].payload {
        EventPayload::CompletionChunk {
            raw_chunk_index, ..
        } => assert_eq!(*raw_chunk_index, Some(raw_index)),
        other => panic!("expected completion chunk event, got {other:?}"),
    }

    let stray_turn = TurnId::new();
    let error = store
        .append_live_completion_chunk(
            session.session_id,
            branch.branch_id,
            Some(stray_turn),
            Some(0),
            "openai",
            "completion",
            None,
            |_| unreachable!("raw builder must not run without raw content"),
            |raw_chunk_index| {
                Ok(EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::CompletionChunk {
                        llm_call_ordinal: Some(0),
                        deltas: Vec::new(),
                        raw_chunk_index,
                    },
                )
                .with_turn_id(stray_turn))
            },
        )
        .expect_err("a turn that does not own the session must not stream chunks");
    assert!(matches!(
        error,
        BelltowerError::InvalidState(_) | BelltowerError::Protocol(_)
    ));
}

#[test]
fn related_session_delivery_is_atomic_idempotent_and_lineage_scoped() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (parent, parent_branch) = sample_session();
    store
        .create_session(&parent, &parent_branch)
        .expect("create parent");
    let (child, child_branch) = child_session(&parent, &parent_branch);
    store
        .create_session(&child, &child_branch)
        .expect("create child");

    let message_id = RelatedSessionMessageId::new();
    let (sent, received) = related_message_events(
        &parent,
        &parent_branch,
        &child,
        &child_branch,
        message_id,
        "test the counterexample",
        RelatedSessionDeliveryMode::Wake,
    );
    let receipt = store
        .commit_related_session_message(&sent, &received)
        .expect("commit message");
    let retried = store
        .commit_related_session_message(&sent, &received)
        .expect("retry message");
    assert_eq!(receipt, retried);
    assert_eq!(receipt.status, RelatedSessionMessageStatus::Pending);

    let parent_messages = store
        .load_related_session_messages(parent.session_id)
        .expect("parent messages");
    let child_messages = store
        .load_related_session_messages(child.session_id)
        .expect("child messages");
    assert_eq!(parent_messages.len(), 1);
    assert_eq!(child_messages.len(), 1);
    assert_eq!(
        parent_messages[0].direction,
        RelatedSessionMessageDirection::Sent
    );
    assert_eq!(
        child_messages[0].direction,
        RelatedSessionMessageDirection::Received
    );

    let (changed_sent, changed_received) = related_message_events(
        &parent,
        &parent_branch,
        &child,
        &child_branch,
        message_id,
        "different content",
        RelatedSessionDeliveryMode::Wake,
    );
    assert!(matches!(
        store.commit_related_session_message(&changed_sent, &changed_received),
        Err(BelltowerError::Protocol(_))
    ));

    let (unrelated, unrelated_branch) = sample_session();
    store
        .create_session(&unrelated, &unrelated_branch)
        .expect("create unrelated session");
    let (unrelated_sent, unrelated_received) = related_message_events(
        &parent,
        &parent_branch,
        &unrelated,
        &unrelated_branch,
        RelatedSessionMessageId::new(),
        "this must not cross unrelated sessions",
        RelatedSessionDeliveryMode::Notify,
    );
    assert!(matches!(
        store.commit_related_session_message(&unrelated_sent, &unrelated_received),
        Err(BelltowerError::Protocol(_))
    ));

    // Siblings share a lineage root, so peer delivery commits.
    let (sibling, sibling_branch) = child_session(&parent, &parent_branch);
    store
        .create_session(&sibling, &sibling_branch)
        .expect("create sibling");
    let (sibling_sent, sibling_received) = related_message_events(
        &child,
        &child_branch,
        &sibling,
        &sibling_branch,
        RelatedSessionMessageId::new(),
        "peer traffic stays inside the tree",
        RelatedSessionDeliveryMode::Notify,
    );
    let sibling_receipt = store
        .commit_related_session_message(&sibling_sent, &sibling_received)
        .expect("sibling delivery commits");
    assert_eq!(
        sibling_receipt.status,
        RelatedSessionMessageStatus::Delivered
    );
}

#[test]
fn related_session_reply_must_reverse_the_exact_branch_edge_atomically() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (parent, parent_branch) = sample_session();
    let (child, child_branch) = child_session(&parent, &parent_branch);
    for (session, branch) in [(&parent, &parent_branch), (&child, &child_branch)] {
        store
            .create_session(session, branch)
            .expect("create session");
    }
    let alternate_parent_branch = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: parent.session_id,
        parent_branch_id: Some(parent_branch.branch_id),
        parent_event_id: None,
        head_event_id: None,
        summary: Some("alternate parent destination".to_owned()),
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store
        .create_branch(&alternate_parent_branch)
        .expect("create alternate parent branch");

    let question_id = RelatedSessionMessageId::new();
    let (question_sent, question_received) = related_message_events(
        &parent,
        &parent_branch,
        &child,
        &child_branch,
        question_id,
        "which branch received this?",
        RelatedSessionDeliveryMode::Notify,
    );
    store
        .commit_related_session_message(&question_sent, &question_received)
        .expect("commit question");

    let child_turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&child, &child_branch, child_turn_id))
        .expect("start causal child turn");
    let (_, reply_sent, reply_received) = related_reply_events(
        &child,
        &child_branch,
        &parent,
        &alternate_parent_branch,
        child_turn_id,
        question_id,
        RelatedSessionMessageKind::Answer,
        "a forged redirect",
    );
    let parent_event_count = store
        .load_events_after(parent.session_id, None, usize::MAX)
        .expect("parent events before rejection")
        .len();
    let child_event_count = store
        .load_events_after(child.session_id, None, usize::MAX)
        .expect("child events before rejection")
        .len();

    let error = store
        .commit_related_session_message(&reply_sent, &reply_received)
        .expect_err("reply must not redirect to another branch");
    assert!(matches!(error, BelltowerError::Protocol(_)));
    assert!(
        error
            .to_string()
            .contains("reverse the original session and branch edge")
    );
    assert_eq!(
        store
            .load_events_after(parent.session_id, None, usize::MAX)
            .expect("parent events after rejection")
            .len(),
        parent_event_count
    );
    assert_eq!(
        store
            .load_events_after(child.session_id, None, usize::MAX)
            .expect("child events after rejection")
            .len(),
        child_event_count
    );
    assert_eq!(
        store
            .load_related_session_messages(parent.session_id)
            .expect("parent mailbox")
            .len(),
        1
    );
    assert_eq!(
        store
            .load_related_session_messages(child.session_id)
            .expect("child mailbox")
            .len(),
        1
    );
}

#[test]
fn incoming_mail_recall_observes_claim_and_fork_boundaries() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (sender, sender_branch) = sample_session();
    let (recipient, root) = child_session(&sender, &sender_branch);
    store.create_session(&sender, &sender_branch).unwrap();
    store.create_session(&recipient, &root).unwrap();
    let notify_text = "\t  mailbox notice 🦉\r\n";
    let (notify_sent, notify) = related_message_events(
        &sender,
        &sender_branch,
        &recipient,
        &root,
        RelatedSessionMessageId::new(),
        notify_text,
        RelatedSessionDeliveryMode::Notify,
    );
    store
        .commit_related_session_message(&notify_sent, &notify)
        .unwrap();
    let notify_id = match &notify.payload {
        EventPayload::RelatedSessionMessageRecorded { message, .. } => message.message_id,
        _ => unreachable!(),
    };
    let between = EventEnvelope::new(
        recipient.session_id,
        root.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "recorded after notice"),
        },
    );
    let between_seq = store.append_event(&between).unwrap();
    let wake_id = RelatedSessionMessageId::new();
    let (wake_sent, wake) = related_message_events(
        &sender,
        &sender_branch,
        &recipient,
        &root,
        wake_id,
        "mailbox wake",
        RelatedSessionDeliveryMode::Wake,
    );
    store
        .commit_related_session_message(&wake_sent, &wake)
        .unwrap();
    let fork_at = |event: &EventEnvelope| BranchRecord {
        branch_id: bt_core::BranchId::new(),
        parent_branch_id: Some(root.branch_id),
        parent_event_id: Some(event.event_id),
        head_event_id: None,
        is_default: false,
        ..root.clone()
    };
    let before_claim = fork_at(&wake);
    store.create_branch(&before_claim).unwrap();
    let turn = TurnId::new();
    let claimed = EventEnvelope::new(
        recipient.session_id,
        root.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageResolved {
            message_id: wake_id,
            status: RelatedSessionMessageStatus::Claimed,
            resulting_turn_id: Some(turn),
            reason: None,
        },
    );
    let events = [
        claimed.clone(),
        turn_started_event_with_source(
            &recipient,
            &root,
            turn,
            TurnStartSource::RelatedSessionMessage,
        ),
    ];
    assert!(matches!(
        store
            .claim_related_message_continuation(
                recipient.session_id,
                wake_id,
                recipient.settings_revision_id,
                &events
            )
            .unwrap(),
        ContinuationClaim::Claimed { .. }
    ));
    let after_claim = fork_at(&claimed);
    store.create_branch(&after_claim).unwrap();

    let claimed_notify = EventEnvelope::new(
        recipient.session_id,
        root.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageResolved {
            message_id: notify_id,
            status: RelatedSessionMessageStatus::Claimed,
            resulting_turn_id: Some(turn),
            reason: None,
        },
    )
    .with_turn_id(turn);
    store
        .claim_related_messages_for_active_turn(
            recipient.session_id,
            root.branch_id,
            turn,
            &[notify_id],
            std::slice::from_ref(&claimed_notify),
        )
        .unwrap();
    let live = store
        .visible_related_messages(recipient.session_id, root.branch_id)
        .unwrap();
    let notified = live
        .iter()
        .find(|m| m.message.message_id == notify_id)
        .unwrap();
    assert_eq!(notified.resulting_turn_id, Some(turn));
    assert_eq!(notified.visible_event_id, notify.event_id);
    assert!(notified.visible_seq_id < between_seq);
    assert_eq!(
        store
            .visible_event_seq(
                recipient.session_id,
                before_claim.branch_id,
                notify.event_id
            )
            .unwrap(),
        Some(notified.visible_seq_id)
    );
    assert_eq!(
        store
            .visible_event_seq(
                recipient.session_id,
                before_claim.branch_id,
                claimed.event_id
            )
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .visible_event_seq(sender.session_id, sender_branch.branch_id, notify.event_id)
            .unwrap(),
        None
    );
    let ordinary = store
        .load_context_messages(recipient.session_id, before_claim.branch_id)
        .unwrap();
    assert!(
        ordinary
            .iter()
            .any(|m| m.visible_event_id == Some(between.event_id)
                && m.visible_seq_id == Some(between_seq))
    );
    let mail_before = store
        .visible_related_messages(recipient.session_id, before_claim.branch_id)
        .unwrap();
    assert_eq!(mail_before.len(), 1);
    assert_eq!(mail_before[0].source_event_id, notify.event_id);
    assert_eq!(mail_before[0].visible_event_id, notify.event_id);
    let mail_after = store
        .visible_related_messages(recipient.session_id, after_claim.branch_id)
        .unwrap();
    assert_eq!(mail_after.len(), 2);
    let visible_wake = &mail_after[1];
    assert_eq!(visible_wake.source_event_id, wake.event_id);
    assert_eq!(visible_wake.visible_event_id, claimed.event_id);
    assert!(visible_wake.visible_seq_id > visible_wake.source_seq_id);
    assert_eq!(visible_wake.resulting_turn_id, Some(turn));

    let search = |branch: &BranchRecord| {
        store
            .search_session_history(recipient.session_id, Some(branch.branch_id), "mailbox", 8)
            .unwrap()
    };
    let before = search(&before_claim);
    assert_eq!(before.len(), 1);
    let after = search(&after_claim);
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].event_id, wake.event_id);
    let can_fetch = |branch: &BranchRecord, event: &EventEnvelope| {
        store
            .branch_search_event(branch.session_id, branch.branch_id, event.event_id)
            .unwrap()
            .is_some()
    };
    assert!(can_fetch(&before_claim, &notify));
    assert!(!can_fetch(&before_claim, &wake));
    assert!(can_fetch(&after_claim, &wake));
    assert!(!can_fetch(&sender_branch, &notify_sent));
    assert!(!can_fetch(&sender_branch, &wake));
    assert!(!can_fetch(&after_claim, &claimed));
    assert_eq!(after[1].part_index, Some(0));
    assert_eq!(
        after[1].message_id,
        Some(visible_wake.message.context_message_id)
    );
    assert_eq!(
        after[0].message_id,
        Some(mail_before[0].message.context_message_id)
    );
    let exact = store
        .branch_message_by_id(
            recipient.session_id,
            before_claim.branch_id,
            before[0].message_id.unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(exact.text_parts().collect::<Vec<_>>(), vec![notify_text]);
    assert_eq!(exact.created_at, mail_before[0].message.created_at);
    assert!(
        store
            .branch_message_by_id(
                recipient.session_id,
                before_claim.branch_id,
                visible_wake.message.context_message_id
            )
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .branch_message_by_id(
                sender.session_id,
                sender_branch.branch_id,
                visible_wake.message.context_message_id
            )
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .search_session_history(sender.session_id, None, "mailbox", 8)
            .unwrap()
            .is_empty()
    );

    let (private_sent, private_receipt) = related_message_events(
        &sender,
        &sender_branch,
        &recipient,
        &after_claim,
        RelatedSessionMessageId::new(),
        "sibling-only receipt",
        RelatedSessionDeliveryMode::Notify,
    );
    store
        .commit_related_session_message(&private_sent, &private_receipt)
        .unwrap();
    let private_id = store
        .search_session_history(
            recipient.session_id,
            Some(after_claim.branch_id),
            "sibling-only",
            1,
        )
        .unwrap()[0]
        .message_id
        .unwrap();
    assert!(
        store
            .branch_message_by_id(recipient.session_id, before_claim.branch_id, private_id)
            .unwrap()
            .is_none()
    );

    // Neither lookup should decode an unrelated receipt, even on the selected branch.
    store
        .connection
        .execute(
            "UPDATE events SET event_json='{}' WHERE event_id=?1",
            [private_receipt.event_id.to_string()],
        )
        .unwrap();
    let selected = std::collections::HashSet::from([
        notified.message.context_message_id,
        visible_wake.message.context_message_id,
        ordinary[0].message.message_id,
    ]);
    let sources = |branch: &BranchRecord| {
        let (boundary, refs) = store
            .context_message_sources(recipient.session_id, branch.branch_id, &selected)
            .unwrap();
        assert!(refs.iter().all(|source| source.branch_id == root.branch_id));
        (
            boundary,
            refs.into_iter()
                .map(|source| source.seq_id)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        sources(&before_claim),
        (Some(between_seq), vec![notified.source_seq_id, between_seq])
    );
    assert_eq!(
        sources(&after_claim),
        (
            Some(visible_wake.visible_seq_id),
            vec![
                notified.source_seq_id,
                between_seq,
                visible_wake.source_seq_id
            ]
        )
    );
    assert!(
        store
            .context_message_sources(sender.session_id, sender_branch.branch_id, &selected)
            .unwrap()
            .1
            .is_empty()
    );
}

#[test]
fn related_session_terminal_reply_settlement_is_atomic_and_idempotent() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (parent, parent_branch) = sample_session();
    let (child, child_branch) = child_session(&parent, &parent_branch);
    for (session, branch) in [(&parent, &parent_branch), (&child, &child_branch)] {
        store
            .create_session(session, branch)
            .expect("create session");
    }

    let obligation_message_id = RelatedSessionMessageId::new();
    let (obligation_sent, obligation_received) = related_message_events(
        &parent,
        &parent_branch,
        &child,
        &child_branch,
        obligation_message_id,
        "prove or disprove the claim",
        RelatedSessionDeliveryMode::Wake,
    );
    store
        .commit_related_session_message(&obligation_sent, &obligation_received)
        .expect("commit obligation");

    let turn_id = TurnId::new();
    let claim_events = vec![
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageResolved {
                message_id: obligation_message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(turn_id),
                reason: None,
            },
        ),
        turn_started_event_with_source(
            &child,
            &child_branch,
            turn_id,
            TurnStartSource::RelatedSessionMessage,
        ),
    ];
    assert!(matches!(
        store
            .claim_related_message_continuation(
                child.session_id,
                obligation_message_id,
                child.settings_revision_id,
                &claim_events,
            )
            .expect("claim obligation"),
        ContinuationClaim::Claimed { .. }
    ));

    let (reply_message_id, reply_sent, reply_received) = related_reply_events(
        &child,
        &child_branch,
        &parent,
        &parent_branch,
        turn_id,
        obligation_message_id,
        RelatedSessionMessageKind::Result,
        "the claim holds",
    );
    let settlement_event = EventEnvelope::new(
        child.session_id,
        child_branch.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageSettled {
            message_id: obligation_message_id,
            reply_message_id,
            reply_kind: RelatedSessionMessageKind::Result,
            settling_turn_id: turn_id,
        },
    )
    .with_turn_id(turn_id);
    let before_child_events = store
        .load_all_events(child.session_id)
        .expect("child events before settlement")
        .len();
    let before_parent_events = store
        .load_all_events(parent.session_id)
        .expect("parent events before settlement")
        .len();

    let receipt = store
        .settle_related_session_message(
            obligation_message_id,
            &reply_sent,
            &reply_received,
            &settlement_event,
        )
        .expect("settle obligation");
    assert!(receipt.newly_committed);
    assert_eq!(receipt.settlement.reply_message_id, reply_message_id);
    assert_eq!(
        store
            .load_all_events(child.session_id)
            .expect("child events after settlement")
            .len(),
        before_child_events + 2
    );
    assert_eq!(
        store
            .load_all_events(parent.session_id)
            .expect("parent events after settlement")
            .len(),
        before_parent_events + 1
    );

    let child_obligation = store
        .load_related_session_messages(child.session_id)
        .expect("child mailbox")
        .into_iter()
        .find(|record| record.message.message_id == obligation_message_id)
        .expect("child obligation");
    assert_eq!(
        child_obligation
            .settlement
            .as_ref()
            .map(|settlement| settlement.reply_message_id),
        Some(reply_message_id)
    );
    let parent_obligation = store
        .load_related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .find(|record| record.message.message_id == obligation_message_id)
        .expect("parent obligation");
    assert!(parent_obligation.settlement.is_none());

    let retried = store
        .settle_related_session_message(
            obligation_message_id,
            &reply_sent,
            &reply_received,
            &settlement_event,
        )
        .expect("retry settlement");
    assert!(!retried.newly_committed);
    assert_eq!(retried.settlement, receipt.settlement);
    assert_eq!(
        store
            .load_all_events(child.session_id)
            .expect("child events after retry")
            .len(),
        before_child_events + 2
    );
    assert_eq!(
        store
            .load_all_events(parent.session_id)
            .expect("parent events after retry")
            .len(),
        before_parent_events + 1
    );

    let (conflicting_reply_message_id, conflicting_reply_sent, conflicting_reply_received) =
        related_reply_events(
            &child,
            &child_branch,
            &parent,
            &parent_branch,
            turn_id,
            obligation_message_id,
            RelatedSessionMessageKind::Error,
            "a later terminal reply must not replace the winner",
        );
    let conflicting_settlement_event = EventEnvelope::new(
        child.session_id,
        child_branch.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageSettled {
            message_id: obligation_message_id,
            reply_message_id: conflicting_reply_message_id,
            reply_kind: RelatedSessionMessageKind::Error,
            settling_turn_id: turn_id,
        },
    )
    .with_turn_id(turn_id);
    let conflicting = store
        .settle_related_session_message(
            obligation_message_id,
            &conflicting_reply_sent,
            &conflicting_reply_received,
            &conflicting_settlement_event,
        )
        .expect("first terminal settlement remains canonical");
    assert!(!conflicting.newly_committed);
    assert_eq!(conflicting.settlement, receipt.settlement);
    assert_eq!(conflicting.reply.message_id, reply_message_id);
    assert_eq!(
        store
            .load_all_events(child.session_id)
            .expect("child events after conflicting settlement")
            .len(),
        before_child_events + 2
    );
    assert_eq!(
        store
            .load_all_events(parent.session_id)
            .expect("parent events after conflicting settlement")
            .len(),
        before_parent_events + 1
    );
}

#[test]
fn related_session_wake_survives_restart_and_claims_in_order() {
    let file = NamedTempFile::new().expect("tempfile");
    let (parent, parent_branch) = sample_session();
    let (child, child_branch) = child_session(&parent, &parent_branch);
    let first_message_id = RelatedSessionMessageId::new();
    let second_message_id = RelatedSessionMessageId::new();
    {
        let mut store = SqliteSessionStore::open(file.path()).expect("store");
        store
            .create_session(&parent, &parent_branch)
            .expect("create parent");
        store
            .create_session(&child, &child_branch)
            .expect("create child");
        for (message_id, text) in [
            (first_message_id, "first instruction"),
            (second_message_id, "second instruction"),
        ] {
            let (sent, received) = related_message_events(
                &parent,
                &parent_branch,
                &child,
                &child_branch,
                message_id,
                text,
                RelatedSessionDeliveryMode::Wake,
            );
            store
                .commit_related_session_message(&sent, &received)
                .expect("commit wake message");
        }
    }

    let mut store = SqliteSessionStore::open(file.path()).expect("reopen store");
    let pending = store
        .load_pending_related_session_messages(child.session_id)
        .expect("pending messages");
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].message.message_id, first_message_id);

    let stale_turn_id = TurnId::new();
    let stale_events = vec![
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageResolved {
                message_id: second_message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(stale_turn_id),
                reason: None,
            },
        ),
        turn_started_event_with_source(
            &child,
            &child_branch,
            stale_turn_id,
            TurnStartSource::RelatedSessionMessage,
        ),
    ];
    assert_eq!(
        store
            .claim_related_message_continuation(
                child.session_id,
                second_message_id,
                child.settings_revision_id,
                &stale_events,
            )
            .expect("out-of-order claim"),
        ContinuationClaim::Stale
    );

    let turn_id = TurnId::new();
    let claim_events = vec![
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageResolved {
                message_id: first_message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(turn_id),
                reason: None,
            },
        ),
        turn_started_event_with_source(
            &child,
            &child_branch,
            turn_id,
            TurnStartSource::RelatedSessionMessage,
        ),
    ];
    assert!(matches!(
        store
            .claim_related_message_continuation(
                child.session_id,
                first_message_id,
                child.settings_revision_id,
                &claim_events,
            )
            .expect("claim first message"),
        ContinuationClaim::Claimed { .. }
    ));
    let pending = store
        .load_pending_related_session_messages(child.session_id)
        .expect("remaining pending messages");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message.message_id, second_message_id);
    let sender_messages = store
        .load_related_session_messages(parent.session_id)
        .expect("sender messages");
    assert_eq!(
        sender_messages[0].status,
        RelatedSessionMessageStatus::Claimed
    );
    assert_eq!(sender_messages[0].resulting_turn_id, Some(turn_id));
}

#[test]
fn related_message_resolution_is_scoped_to_the_exact_session_pair() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let shared_message_id = RelatedSessionMessageId::new();

    let (first_parent, first_parent_branch) = sample_session();
    let (first_child, first_child_branch) = child_session(&first_parent, &first_parent_branch);
    for (session, branch) in [
        (&first_parent, &first_parent_branch),
        (&first_child, &first_child_branch),
    ] {
        store
            .create_session(session, branch)
            .expect("create session");
    }
    let (first_sent, first_received) = related_message_events(
        &first_parent,
        &first_parent_branch,
        &first_child,
        &first_child_branch,
        shared_message_id,
        "first lineage",
        RelatedSessionDeliveryMode::Wake,
    );
    store
        .commit_related_session_message(&first_sent, &first_received)
        .expect("commit first message");

    let (second_parent, second_parent_branch) = sample_session();
    let (second_child, second_child_branch) = child_session(&second_parent, &second_parent_branch);
    for (session, branch) in [
        (&second_parent, &second_parent_branch),
        (&second_child, &second_child_branch),
    ] {
        store
            .create_session(session, branch)
            .expect("create session");
    }
    let (second_sent, second_received) = related_message_events(
        &second_parent,
        &second_parent_branch,
        &second_child,
        &second_child_branch,
        shared_message_id,
        "second lineage",
        RelatedSessionDeliveryMode::Wake,
    );
    store
        .commit_related_session_message(&second_sent, &second_received)
        .expect("commit second message");

    let first_turn_id = TurnId::new();
    let first_claim = vec![
        EventEnvelope::new(
            first_child.session_id,
            first_child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageResolved {
                message_id: shared_message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(first_turn_id),
                reason: None,
            },
        ),
        turn_started_event_with_source(
            &first_child,
            &first_child_branch,
            first_turn_id,
            TurnStartSource::RelatedSessionMessage,
        ),
    ];
    assert!(matches!(
        store
            .claim_related_message_continuation(
                first_child.session_id,
                shared_message_id,
                first_child.settings_revision_id,
                &first_claim,
            )
            .expect("claim first message"),
        ContinuationClaim::Claimed { .. }
    ));

    let second_sender = store
        .load_related_session_messages(second_parent.session_id)
        .expect("second sender mailbox");
    let second_receiver = store
        .load_related_session_messages(second_child.session_id)
        .expect("second receiver mailbox");
    assert_eq!(
        second_sender[0].status,
        RelatedSessionMessageStatus::Delivered
    );
    assert_eq!(
        second_receiver[0].status,
        RelatedSessionMessageStatus::Pending
    );

    let (third_parent, third_parent_branch) = sample_session();
    let (third_child, third_child_branch) = child_session(&third_parent, &third_parent_branch);
    for (session, branch) in [
        (&third_parent, &third_parent_branch),
        (&third_child, &third_child_branch),
    ] {
        store
            .create_session(session, branch)
            .expect("create session");
    }
    let (third_sent, third_received) = related_message_events(
        &third_parent,
        &third_parent_branch,
        &third_child,
        &third_child_branch,
        shared_message_id,
        "third lineage after first claim",
        RelatedSessionDeliveryMode::Wake,
    );
    store
        .commit_related_session_message(&third_sent, &third_received)
        .expect("commit third message");
    let third_receiver = store
        .load_related_session_messages(third_child.session_id)
        .expect("third receiver mailbox");
    assert_eq!(
        third_receiver[0].status,
        RelatedSessionMessageStatus::Pending
    );
}

#[test]
fn related_wake_claim_rejects_mismatched_turn_identity_and_pending_work() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (parent, parent_branch) = sample_session();
    let (child, child_branch) = child_session(&parent, &parent_branch);
    store
        .create_session(&parent, &parent_branch)
        .expect("create parent");
    store
        .create_session(&child, &child_branch)
        .expect("create child");

    let message_id = RelatedSessionMessageId::new();
    let (sent, received) = related_message_events(
        &parent,
        &parent_branch,
        &child,
        &child_branch,
        message_id,
        "claim me exactly once",
        RelatedSessionDeliveryMode::Wake,
    );
    store
        .commit_related_session_message(&sent, &received)
        .expect("commit message");

    let resolved_turn_id = TurnId::new();
    let payload_turn_id = TurnId::new();
    let mut mismatched_started = turn_started_event_with_source(
        &child,
        &child_branch,
        payload_turn_id,
        TurnStartSource::RelatedSessionMessage,
    );
    mismatched_started.turn_id = Some(resolved_turn_id);
    let malformed = vec![
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageResolved {
                message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(resolved_turn_id),
                reason: None,
            },
        ),
        mismatched_started,
    ];
    assert!(matches!(
        store.claim_related_message_continuation(
            child.session_id,
            message_id,
            child.settings_revision_id,
            &malformed,
        ),
        Err(BelltowerError::InvalidState(_))
    ));

    store
        .append_event(&queued_message_event(
            &child,
            &child_branch,
            "queued operator input",
        ))
        .expect("queue message");
    let valid_turn_id = TurnId::new();
    let valid = vec![
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageResolved {
                message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(valid_turn_id),
                reason: None,
            },
        ),
        turn_started_event_with_source(
            &child,
            &child_branch,
            valid_turn_id,
            TurnStartSource::RelatedSessionMessage,
        ),
    ];
    assert_eq!(
        store
            .claim_related_message_continuation(
                child.session_id,
                message_id,
                child.settings_revision_id,
                &valid,
            )
            .expect("pending work defers wake"),
        ContinuationClaim::Busy
    );
    assert_eq!(
        store
            .load_pending_related_session_messages(child.session_id)
            .expect("pending wake remains")
            .len(),
        1
    );
}

#[test]
fn failed_child_spawn_with_initial_message_rolls_back_everything() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (parent_session, parent_branch) = sample_session();
    store
        .create_session(&parent_session, &parent_branch)
        .expect("create parent session");
    let (mut child_session, child_branch) = sample_session();
    child_session.parent_session_id = Some(parent_session.session_id);
    child_session.parent_branch_id = Some(parent_branch.branch_id);
    child_session.objective = Some("inspect the evidence".to_owned());

    let spawn_requested = EventEnvelope::new(
        parent_session.session_id,
        parent_branch.branch_id,
        SpanKind::Chain,
        EventPayload::SessionSpawnRequested {
            child_session_id: child_session.session_id,
            objective: "inspect the evidence".to_owned(),
            connection_id: child_session.connection_id.to_string(),
            model_id: child_session.model_id.clone(),
        },
    );
    let child_started = EventEnvelope::new(
        child_session.session_id,
        child_branch.branch_id,
        SpanKind::Session,
        EventPayload::SessionStarted {
            project_root: child_session.project_root.to_string(),
            connection_id: child_session.connection_id.to_string(),
        },
    );
    let child_handoff = EventEnvelope::new(
        child_session.session_id,
        child_branch.branch_id,
        SpanKind::Chain,
        EventPayload::SessionHandoffRecorded {
            parent_session_id: parent_session.session_id,
            parent_branch_id: parent_branch.branch_id,
            parent_turn_id: None,
            objective: "inspect the evidence".to_owned(),
            summary: "inspect the evidence".to_owned(),
        },
    );
    let mut spawn_completed = EventEnvelope::new(
        parent_session.session_id,
        parent_branch.branch_id,
        SpanKind::Chain,
        EventPayload::SessionSpawned {
            child_session_id: child_session.session_id,
            child_branch_id: child_branch.branch_id,
            objective: "inspect the evidence".to_owned(),
        },
    );
    let (sent, received) = related_message_events(
        &parent_session,
        &parent_branch,
        &child_session,
        &child_branch,
        RelatedSessionMessageId::new(),
        "inspect the evidence",
        RelatedSessionDeliveryMode::Wake,
    );
    spawn_completed.event_id = sent.event_id;

    let error = store
        .commit_child_session_spawn_with_initial_message(
            &child_session,
            &child_branch,
            &spawn_requested,
            &child_started,
            &child_handoff,
            &spawn_completed,
            &sent,
            &received,
        )
        .expect_err("duplicate event id must fail the spawn transaction");
    assert!(matches!(error, BelltowerError::Storage(_)));
    assert!(
        store
            .load_session(child_session.session_id)
            .expect("child lookup")
            .is_none()
    );
    assert!(
        store
            .load_all_events(parent_session.session_id)
            .expect("parent events")
            .is_empty()
    );
    assert!(
        store
            .load_all_events(child_session.session_id)
            .expect("child events")
            .is_empty()
    );
}

#[test]
fn child_spawn_transaction_enforces_lineage_descendant_limit() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (parent, parent_branch) = sample_session();
    store
        .create_session(&parent, &parent_branch)
        .expect("create parent");

    for _ in 0..MAX_RELATED_SESSION_DESCENDANTS {
        let (child, child_branch) = child_session(&parent, &parent_branch);
        let events = child_spawn_events(&parent, &parent_branch, &child, &child_branch);
        store
            .commit_child_session_spawn(
                &child,
                &child_branch,
                &events[0],
                &events[1],
                &events[2],
                &events[3],
            )
            .expect("spawn within lineage bound");
    }

    let (overflow, overflow_branch) = child_session(&parent, &parent_branch);
    let events = child_spawn_events(&parent, &parent_branch, &overflow, &overflow_branch);
    let error = store
        .commit_child_session_spawn(
            &overflow,
            &overflow_branch,
            &events[0],
            &events[1],
            &events[2],
            &events[3],
        )
        .expect_err("the store must reject a lineage overflow");
    assert!(error.to_string().contains("subagent lineage limit"));
    assert!(
        store
            .load_session(overflow.session_id)
            .expect("overflow child lookup")
            .is_none()
    );
}

#[test]
fn nested_spawns_share_the_last_place_across_writers_and_restart() {
    fn spawn(
        store: &mut SqliteSessionStore,
        parent: &(SessionRecord, BranchRecord),
        limit: Option<u32>,
    ) -> bt_core::Result<(SessionRecord, BranchRecord)> {
        let (child, branch) = child_session(&parent.0, &parent.1);
        let mut events = child_spawn_events(&parent.0, &parent.1, &child, &branch);
        if let Some(limit) = limit {
            events[1].attributes.insert(
                bt_core::SPAWN_MAX_DESCENDANTS_ATTRIBUTE.into(),
                limit.into(),
            );
        }
        store.commit_child_session_spawn(
            &child, &branch, &events[0], &events[1], &events[2], &events[3],
        )?;
        Ok((child, branch))
    }

    let file = NamedTempFile::new().unwrap();
    let mut store = SqliteSessionStore::open(file.path()).unwrap();
    let root = sample_session();
    store.create_session(&root.0, &root.1).unwrap();
    let reviewer = spawn(&mut store, &root, Some(2)).unwrap();
    let too_wide = spawn(&mut store, &reviewer, Some(2)).unwrap_err();
    assert!(too_wide.to_string().contains("maximum is 1"));
    assert!(
        store
            .load_child_sessions(reviewer.0.session_id)
            .unwrap()
            .is_empty()
    );
    let helper = spawn(&mut store, &reviewer, None).unwrap();

    // Both connections see one place before trying to take it. One attempts a
    // direct child and the other a grandchild of the same reviewer.
    let second = SqliteSessionStore::open(file.path()).unwrap();
    assert_eq!(
        store.remaining_descendants(reviewer.0.session_id).unwrap(),
        1
    );
    assert_eq!(
        second.remaining_descendants(helper.0.session_id).unwrap(),
        1
    );
    let start = std::sync::Barrier::new(2);
    let try_spawn = |mut connection: SqliteSessionStore, parent: &(SessionRecord, BranchRecord)| {
        start.wait();
        spawn(&mut connection, parent, Some(0))
    };
    let commits = std::thread::scope(|scope| {
        let a = scope.spawn(|| try_spawn(store, &reviewer));
        let b = scope.spawn(|| try_spawn(second, &helper));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(commits.iter().filter(|r| r.is_ok()).count(), 1);
    let error = commits.iter().find_map(|r| r.as_ref().err()).unwrap();
    assert!(error.to_string().contains("descendant limit of 2"));

    let mut reopened = SqliteSessionStore::open(file.path()).unwrap();
    assert_eq!(
        reopened
            .remaining_descendants(reviewer.0.session_id)
            .unwrap(),
        0
    );
    assert_eq!(
        reopened.remaining_descendants(helper.0.session_id).unwrap(),
        0
    );
    assert_eq!(
        reopened.remaining_descendants(root.0.session_id).unwrap(),
        5
    );
    let independent = spawn(&mut reopened, &root, Some(0)).unwrap();
    let error = spawn(&mut reopened, &independent, None).unwrap_err();
    assert!(error.to_string().contains("descendant limit of 0"));
    assert_eq!(
        reopened.remaining_descendants(root.0.session_id).unwrap(),
        4
    );
}

#[test]
fn session_has_events_reflects_appended_activity() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    assert!(
        !store
            .session_has_events(session.session_id)
            .expect("no events before append")
    );

    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "hello"),
            },
        ))
        .expect("append message");

    assert!(
        store
            .session_has_events(session.session_id)
            .expect("events after append")
    );
}

#[test]
fn turn_admission_starts_once_then_queues_and_claims_oldest_continuation() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let first_turn_id = TurnId::new();
    let first_message = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "first"),
        },
    )
    .with_turn_id(first_turn_id);
    let first_start = turn_started_event(&session, &branch, first_turn_id);
    let admission = store
        .admit_turn_or_queue(
            session.session_id,
            session.settings_revision_id,
            &cancel_clear_event(&session, &branch),
            &[first_message, first_start],
            None,
            None,
        )
        .expect("admit first turn");
    assert!(matches!(
        admission,
        SessionTurnAdmission::Started { ref commit } if commit.seq_ids.len() == 2
    ));

    let second_turn_id = TurnId::new();
    let message = Message::text(Role::User, "second");
    let second_queue_id = bt_core::EventId(message.message_id.0);
    let second_message = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended { message },
    )
    .with_turn_id(second_turn_id);
    let second_start = turn_started_event(&session, &branch, second_turn_id);
    let admission = store
        .admit_turn_or_queue(
            session.session_id,
            session.settings_revision_id,
            &cancel_clear_event(&session, &branch),
            &[second_message, second_start],
            None,
            None,
        )
        .expect("queue second turn");
    assert!(matches!(
        admission,
        SessionTurnAdmission::Queued { position: 1, .. }
    ));

    let metrics = store
        .load_session_inspection_metrics(session.session_id)
        .expect("metrics");
    assert_eq!(metrics.active_turn_count, 1);
    assert_eq!(metrics.turn_count, 1);
    assert_eq!(metrics.message_count, 1);
    assert_eq!(metrics.latest_turn_status, None);

    store
        .append_event(&turn_finished_event(&session, &branch, first_turn_id))
        .expect("finish first turn");
    assert_eq!(
        store
            .load_session_inspection_metrics(session.session_id)
            .unwrap()
            .latest_turn_status
            .as_deref(),
        Some("completed")
    );
    let continuation_turn_id = TurnId::new();
    let continuation_events = vec![
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionQueuedMessageResolved {
                queue_event_id: second_queue_id,
                outcome: bt_core::QueuedMessageResolutionOutcome::Dispatched,
                reason: Some("test dispatch".to_owned()),
            },
        ),
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "second"),
            },
        )
        .with_turn_id(continuation_turn_id),
        turn_started_event_with_source(
            &session,
            &branch,
            continuation_turn_id,
            TurnStartSource::QueuedFollowUp,
        ),
    ];
    let claim = store
        .claim_queued_continuation(session.session_id, second_queue_id, &continuation_events)
        .expect("claim queue");
    assert!(matches!(
        claim,
        ContinuationClaim::Claimed { ref seq_ids } if seq_ids.len() == 3
    ));

    store
        .append_event(&turn_finished_event(
            &session,
            &branch,
            continuation_turn_id,
        ))
        .expect("finish continuation");
    assert_eq!(
        store
            .claim_queued_continuation(session.session_id, second_queue_id, &continuation_events,)
            .expect("reject consumed queue"),
        ContinuationClaim::Stale
    );
}

#[test]
fn turn_transition_primitives_reject_malformed_event_batches() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let error = store
        .admit_turn_or_queue(
            session.session_id,
            session.settings_revision_id,
            &cancel_clear_event(&session, &branch),
            &[],
            None,
            None,
        )
        .expect_err("empty started transition must fail");
    assert!(error.to_string().contains("turn transition"));
    assert!(
        store
            .load_all_events(session.session_id)
            .expect("events")
            .is_empty()
    );

    let queued = queued_message_event(&session, &branch, "queued");
    let queue_event_id = queued.event_id;
    store.append_event(&queued).expect("queue source");
    let error = store
        .claim_queued_continuation(session.session_id, queue_event_id, &[])
        .expect_err("empty continuation transition must fail");
    assert!(error.to_string().contains("turn transition"));
    assert_eq!(
        store
            .load_pending_queued_messages(session.session_id)
            .expect("pending queue")
            .len(),
        1
    );

    let turn_id = TurnId::new();
    let started_events = vec![
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "new input"),
            },
        )
        .with_turn_id(turn_id),
        turn_started_event(&session, &branch, turn_id),
    ];
    // Only an audit event is accepted alongside the canonical input.
    let extra_queue = queued_message_event(&session, &branch, "new input");
    let error = store
        .admit_turn_or_queue(
            session.session_id,
            session.settings_revision_id,
            &cancel_clear_event(&session, &branch),
            &started_events,
            Some(&extra_queue),
            None,
        )
        .expect_err("duplicate queued transition must fail");
    assert!(error.to_string().contains("audit event"));

    let continuation_turn_id = TurnId::new();
    let malformed_resolution = vec![
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionQueuedMessageResolved {
                queue_event_id,
                outcome: bt_core::QueuedMessageResolutionOutcome::Dispatched,
                reason: None,
            },
        ),
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionQueuedMessageResolved {
                queue_event_id: bt_core::EventId::new(),
                outcome: bt_core::QueuedMessageResolutionOutcome::Dropped,
                reason: Some("unexpected".to_owned()),
            },
        ),
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "queued"),
            },
        )
        .with_turn_id(continuation_turn_id),
        turn_started_event_with_source(
            &session,
            &branch,
            continuation_turn_id,
            TurnStartSource::QueuedFollowUp,
        ),
    ];
    let error = store
        .claim_queued_continuation(session.session_id, queue_event_id, &malformed_resolution)
        .expect_err("mismatched extra resolution must fail");
    assert!(error.to_string().contains("unexpected source"));

    let wrong_revision_events = vec![
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionQueuedMessageResolved {
                queue_event_id,
                outcome: bt_core::QueuedMessageResolutionOutcome::Dispatched,
                reason: None,
            },
        ),
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "queued"),
            },
        )
        .with_turn_id(continuation_turn_id),
        turn_started_event_with_source_and_revision(
            &session,
            &branch,
            continuation_turn_id,
            TurnStartSource::QueuedFollowUp,
            session.settings_revision_id + 1,
        ),
    ];
    let error = store
        .claim_queued_continuation(session.session_id, queue_event_id, &wrong_revision_events)
        .expect_err("continuation must inherit its queued settings revision");
    assert!(error.to_string().contains("settings revision"));
    assert_eq!(
        store
            .load_pending_queued_messages(session.session_id)
            .expect("pending queue after malformed claims")
            .len(),
        1
    );
}

#[test]
fn steer_continuation_claim_is_scoped_to_one_branch() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let child_branch = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: Some(branch.branch_id),
        parent_event_id: None,
        head_event_id: None,
        summary: None,
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store
        .create_branch(&child_branch)
        .expect("create child branch");

    let root_steer = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::SessionSteered {
            message: "root steer".to_owned(),
            settings_revision_id: session.settings_revision_id,
        },
    );
    let root_steer_id = root_steer.event_id;
    store.append_event(&root_steer).expect("root steer");
    let child_steer = EventEnvelope::new(
        session.session_id,
        child_branch.branch_id,
        SpanKind::Agent,
        EventPayload::SessionSteered {
            message: "child steer".to_owned(),
            settings_revision_id: session.settings_revision_id,
        },
    );
    let child_steer_id = child_steer.event_id;
    store.append_event(&child_steer).expect("child steer");

    let turn_id = TurnId::new();
    let events = vec![
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionSteersResolved {
                steer_event_ids: vec![root_steer_id],
                outcome: bt_core::SteerResolutionOutcome::Applied,
                combined_message: Some("root steer".to_owned()),
                reason: None,
            },
        ),
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "root steer"),
            },
        )
        .with_turn_id(turn_id),
        turn_started_event_with_source(&session, &branch, turn_id, TurnStartSource::SteerFollowUp),
    ];
    let mut wrong_revision_events = events.clone();
    wrong_revision_events.pop();
    wrong_revision_events.push(turn_started_event_with_source_and_revision(
        &session,
        &branch,
        turn_id,
        TurnStartSource::SteerFollowUp,
        session.settings_revision_id + 1,
    ));
    let error = store
        .claim_steer_continuation(
            session.session_id,
            branch.branch_id,
            &[root_steer_id],
            &wrong_revision_events,
        )
        .expect_err("continuation must inherit the latest steer settings revision");
    assert!(error.to_string().contains("settings revision"));
    let claim = store
        .claim_steer_continuation(
            session.session_id,
            branch.branch_id,
            &[root_steer_id],
            &events,
        )
        .expect("claim root steer");
    assert!(matches!(claim, ContinuationClaim::Claimed { .. }));
    let pending = store
        .load_pending_steers(session.session_id)
        .expect("pending steers");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].steer_event_id, child_steer_id);
    assert_eq!(pending[0].branch_id, child_branch.branch_id);
}

#[test]
fn reopening_without_rebuild_marker_recovers_active_turn_projection() {
    let file = NamedTempFile::new().expect("tempfile");
    let (session, branch) = sample_session();
    let turn_id = TurnId::new();
    {
        let mut store = SqliteSessionStore::open(file.path()).expect("store");
        store
            .create_session(&session, &branch)
            .expect("create session");
        store
            .append_event(&turn_started_event(&session, &branch, turn_id))
            .expect("start turn");
    }
    {
        let connection = rusqlite::Connection::open(file.path()).expect("raw connection");
        connection
            .execute("DELETE FROM active_turn_projection", [])
            .expect("clear projection");
        connection
            .execute(
                "DELETE FROM migration_metadata WHERE key = 'active_turn_projection_v1_rebuilt'",
                [],
            )
            .expect("clear marker");
    }

    let mut store = SqliteSessionStore::open(file.path()).expect("reopen store");
    assert_eq!(
        store
            .load_session_inspection_metrics(session.session_id)
            .expect("metrics")
            .active_turn_count,
        1
    );
    let follow_up_turn_id = TurnId::new();
    let admission = store
        .admit_turn_or_queue(
            session.session_id,
            session.settings_revision_id,
            &cancel_clear_event(&session, &branch),
            &[
                EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Agent,
                    EventPayload::MessageAppended {
                        message: Message::text(Role::User, "follow up"),
                    },
                )
                .with_turn_id(follow_up_turn_id),
                turn_started_event(&session, &branch, follow_up_turn_id),
            ],
            None,
            None,
        )
        .expect("queue behind reconstructed active turn");
    assert!(matches!(
        admission,
        SessionTurnAdmission::Queued { position: 1, .. }
    ));
}

#[test]
fn turn_admission_retries_stale_settings_without_appending_events() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let turn_id = TurnId::new();
    let admission = store
        .admit_turn_or_queue(
            session.session_id,
            session.settings_revision_id + 1,
            &cancel_clear_event(&session, &branch),
            &[turn_started_event(&session, &branch, turn_id)],
            None,
            None,
        )
        .expect("stale admission");
    assert_eq!(
        admission,
        SessionTurnAdmission::RetryWithSettings {
            settings_revision_id: session.settings_revision_id,
        }
    );
    assert!(
        !store
            .session_has_events(session.session_id)
            .expect("event presence")
    );
}

#[test]
fn exhausted_budget_blocks_direct_and_continuation_claims_without_consuming_work() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetConfigured {
                budget: BudgetConfig {
                    max_wall_clock_seconds: None,
                    max_tokens: None,
                    max_turns: Some(0),
                    max_cost_usd: None,
                },
            },
        ))
        .expect("configure exhausted budget");

    let direct_turn_id = TurnId::new();
    let admission = store
        .admit_turn_or_queue(
            session.session_id,
            session.settings_revision_id,
            &cancel_clear_event(&session, &branch),
            &[
                EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Agent,
                    EventPayload::MessageAppended {
                        message: Message::text(Role::User, "blocked direct work"),
                    },
                )
                .with_turn_id(direct_turn_id),
                turn_started_event(&session, &branch, direct_turn_id),
            ],
            None,
            None,
        )
        .expect("evaluate direct admission");
    assert_eq!(admission, SessionTurnAdmission::BudgetExhausted);

    let queued = queued_message_event(&session, &branch, "queued work");
    let queue_event_id = queued.event_id;
    store.append_event(&queued).expect("queue work");
    let queued_turn_id = TurnId::new();
    let queued_claim = store
        .claim_queued_continuation(
            session.session_id,
            queue_event_id,
            &[
                EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Agent,
                    EventPayload::SessionQueuedMessageResolved {
                        queue_event_id,
                        outcome: bt_core::QueuedMessageResolutionOutcome::Dispatched,
                        reason: Some("test dispatch".to_owned()),
                    },
                ),
                EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Agent,
                    EventPayload::MessageAppended {
                        message: Message::text(Role::User, "queued work"),
                    },
                )
                .with_turn_id(queued_turn_id),
                turn_started_event_with_source(
                    &session,
                    &branch,
                    queued_turn_id,
                    TurnStartSource::QueuedFollowUp,
                ),
            ],
        )
        .expect("evaluate queue claim");
    assert_eq!(queued_claim, ContinuationClaim::BudgetExhausted);

    let steer = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::SessionSteered {
            message: "steered work".to_owned(),
            settings_revision_id: session.settings_revision_id,
        },
    );
    let steer_event_id = steer.event_id;
    store.append_event(&steer).expect("steer work");
    let steer_turn_id = TurnId::new();
    let steer_claim = store
        .claim_steer_continuation(
            session.session_id,
            branch.branch_id,
            &[steer_event_id],
            &[
                EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Agent,
                    EventPayload::SessionSteersResolved {
                        steer_event_ids: vec![steer_event_id],
                        outcome: bt_core::SteerResolutionOutcome::Applied,
                        combined_message: Some("steered work".to_owned()),
                        reason: None,
                    },
                ),
                EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Agent,
                    EventPayload::MessageAppended {
                        message: Message::text(Role::User, "steered work"),
                    },
                )
                .with_turn_id(steer_turn_id),
                turn_started_event_with_source(
                    &session,
                    &branch,
                    steer_turn_id,
                    TurnStartSource::SteerFollowUp,
                ),
            ],
        )
        .expect("evaluate steer claim");
    assert_eq!(steer_claim, ContinuationClaim::BudgetExhausted);

    assert_eq!(
        store
            .load_pending_queued_messages(session.session_id)
            .expect("pending queue")
            .len(),
        1
    );
    assert_eq!(
        store
            .load_pending_steers(session.session_id)
            .expect("pending steers")
            .len(),
        1
    );
    assert_eq!(
        store
            .load_session_inspection_metrics(session.session_id)
            .expect("metrics")
            .active_turn_count,
        0
    );
}

#[test]
fn reasoning_choices_follow_the_admitted_settings_revision() {
    use bt_core::ThinkingEffort::{High, Low};
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let id = session.session_id;
    let branch = branch.branch_id;
    let first = store
        .commit_reasoning_effort(id, branch, 1, Some(High))
        .unwrap();
    assert_eq!(first.session.settings_revision_id, 2);
    assert!(
        store
            .commit_reasoning_effort(id, branch, 1, Some(Low))
            .is_err()
    );
    store.commit_reasoning_effort(id, branch, 2, None).unwrap();
    store
        .commit_reasoning_effort(id, branch, 3, Some(Low))
        .unwrap();
    store
        .commit_session_settings_update(
            id,
            branch,
            None,
            Some(Some("another-model".into())),
            None,
            None,
        )
        .unwrap();
    for (rev, expected) in [
        (1, None),
        (2, Some(High)),
        (3, None),
        (4, Some(Low)),
        (5, None),
    ] {
        assert_eq!(store.reasoning_at_revision(id, rev).unwrap(), expected);
    }
}

#[test]
fn committed_settings_updates_allocate_immutable_revisions() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let first = store
        .commit_session_settings_update(
            session.session_id,
            branch.branch_id,
            Some(ConnectionId::new("remote")),
            Some(Some("model-a".to_owned())),
            None,
            Some("morph/fp4".into()),
        )
        .expect("first settings update");
    assert_eq!(first.session.settings_revision_id, 2);
    assert_eq!(first.event.seq_id, None);

    let conflicting = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Session,
        EventPayload::SessionSettingsUpdated {
            provider_endpoint: None,
            settings_revision_id: 2,
            connection_id: "different".to_owned(),
            model_id: Some("different-model".to_owned()),
            tool_mode: "minimal".to_owned(),
        },
    );
    let error = store
        .append_event(&conflicting)
        .expect_err("revision snapshots are immutable");
    assert!(error.to_string().contains("immutable"));

    let snapshot = store
        .load_session_settings_revision(session.session_id, 2)
        .expect("load revision")
        .expect("revision exists");
    assert_eq!(snapshot.connection_id, ConnectionId::new("remote"));
    assert_eq!(snapshot.model_id.as_deref(), Some("model-a"));
    assert_eq!(snapshot.provider_endpoint.as_deref(), Some("morph/fp4"));
    assert_eq!(snapshot.tool_mode, SessionToolMode::Extended);

    let second = store
        .commit_session_settings_update(
            session.session_id,
            branch.branch_id,
            None,
            Some(Some("model-b".to_owned())),
            Some(SessionToolMode::Standard),
            None,
        )
        .expect("second settings update");
    assert_eq!(second.session.settings_revision_id, 3);
    assert_eq!(second.session.connection_id, ConnectionId::new("remote"));
    assert_eq!(second.session.model_id.as_deref(), Some("model-b"));
    assert_eq!(second.session.tool_mode, SessionToolMode::Standard);

    let identical_revision_replay = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Session,
        first.event.payload.clone(),
    );
    store
        .append_event(&identical_revision_replay)
        .expect("identical historical revision replay");
    let current = store
        .load_session(session.session_id)
        .expect("load current session")
        .expect("session exists");
    assert_eq!(current.settings_revision_id, 3);
    assert_eq!(current.model_id.as_deref(), Some("model-b"));
    assert_eq!(current.provider_endpoint, None);
    let replayed = store
        .load_session_settings_revision(session.session_id, 2)
        .expect("load replayed revision")
        .expect("replayed revision exists");
    assert_eq!(replayed.connection_id, ConnectionId::new("remote"));
    assert_eq!(replayed.model_id.as_deref(), Some("model-a"));
    assert_eq!(replayed.tool_mode, SessionToolMode::Extended);
}

#[test]
fn stale_turn_finish_does_not_clear_newer_active_turn() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let first_turn_id = TurnId::new();
    let second_turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, first_turn_id))
        .expect("start first");
    store
        .append_event(&turn_finished_event(&session, &branch, first_turn_id))
        .expect("finish first");
    store
        .append_event(&turn_started_event(&session, &branch, second_turn_id))
        .expect("start second");
    store
        .append_event(&turn_finished_event(&session, &branch, first_turn_id))
        .expect("append stale finish");
    assert_eq!(
        store
            .load_session_inspection_metrics(session.session_id)
            .expect("metrics")
            .active_turn_count,
        1
    );
}

#[test]
fn cancel_request_blocks_queued_continuation_claim() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let queued = queued_message_event(&session, &branch, "queued");
    let queue_event_id = queued.event_id;
    store.append_event(&queued).expect("queue message");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionCancelled {
                reason: "operator cancelled".to_owned(),
            },
        ))
        .expect("cancel");
    assert_eq!(
        store
            .claim_queued_continuation(session.session_id, queue_event_id, &[])
            .expect("cancel wins"),
        ContinuationClaim::CancelPending
    );
}

#[test]
fn set_default_branch_with_event_rejects_missing_branch_without_recording_event() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let missing_branch_id = bt_core::BranchId::new();
    let event = EventEnvelope::new(
        session.session_id,
        missing_branch_id,
        SpanKind::Chain,
        EventPayload::BranchActivated {
            branch_id: missing_branch_id,
        },
    );

    let error = store
        .set_default_branch_with_event(session.session_id, missing_branch_id, &event)
        .expect_err("missing branch should fail closed");
    assert!(error.to_string().contains("not found"));
    assert!(
        store
            .load_all_events(session.session_id)
            .expect("events")
            .is_empty()
    );
    let branches = store.load_branches(session.session_id).expect("branches");
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].branch_id, branch.branch_id);
    assert!(branches[0].is_default);
}

#[test]
fn context_manifest_projection_preserves_model_visible_message_sources() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let message = Message::text(Role::User, "summarize this project");
    let message_seq_id = store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: message.clone(),
            },
        ))
        .expect("append message");
    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: session.connection_id.clone(),
        model: "qwen3.5:latest".to_owned(),
        system_prompt: Some("system".to_owned()),
        messages: vec![message],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: None,
        seed: None,
        temperature: None,
        thinking: None,
    };
    let turn_id = TurnId::new();
    let manifest = ContextManifest::from_completion_request(
        turn_id,
        branch.branch_id,
        1,
        "openai-compatible",
        request.model.clone(),
        session.settings_revision_id,
        Some(message_seq_id),
        &request,
        false,
        &[ContextMessageSourceRef {
            message_id: request.messages[0].message_id,
            branch_id: branch.branch_id,
            seq_id: message_seq_id,
        }],
    );
    let manifest_seq_id = store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Llm,
                EventPayload::TurnContextManifestRecorded {
                    manifest: manifest.clone(),
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append manifest");

    let projections = store
        .load_turn_context_manifests(session.session_id, turn_id)
        .expect("load manifests");
    assert_eq!(projections.len(), 1);
    let projection = &projections[0];
    assert_eq!(projection.session_id, session.session_id);
    assert_eq!(projection.branch_id, branch.branch_id);
    assert_eq!(projection.llm_call_ordinal, 1);
    assert_eq!(projection.recorded_seq_id, manifest_seq_id);
    assert_eq!(projection.message_count, 1);
    assert_eq!(projection.tool_count, 0);
    assert_eq!(projection.attachment_count, 0);
    assert_eq!(projection.context_boundary_seq_id, Some(message_seq_id));
    assert_eq!(projection.manifest, manifest);
    assert_eq!(
        projection.manifest.messages[0].source_branch_id,
        Some(branch.branch_id)
    );
    assert_eq!(
        projection.manifest.messages[0].source_seq_id,
        Some(message_seq_id)
    );
}

#[test]
fn inspection_metrics_capture_counts_and_turn_boundaries() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let turn_id = bt_core::TurnId::new();
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "hello"),
            },
        ))
        .expect("append user message");
    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::TurnStarted {
                    turn_id,
                    provider: "test".to_owned(),
                    model: "demo".to_owned(),
                    message_count: 1,
                    settings_revision_id: default_settings_revision_id(),
                    source: bt_core::TurnStartSource::UserMessage,
                    resumed_from_call_id: None,
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append turn started");
    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolApprovalRequested {
                    call_id: ToolCallId::new("call-1"),
                    tool_name: "shell".to_owned(),
                    snapshot: None,
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append approval request");
    store
        .append_raw_chunk(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            None,
            None,
            "test",
            "chat",
            b"chunk",
        )
        .expect("append raw chunk");

    let metrics = store
        .load_session_inspection_metrics(session.session_id)
        .expect("inspection metrics");
    assert_eq!(metrics.message_count, 1);
    assert_eq!(metrics.turn_count, 1);
    assert_eq!(metrics.approval_count, 1);
    assert_eq!(metrics.pending_approval_count, 1);
    assert_eq!(metrics.raw_chunk_count, 1);
    assert_eq!(metrics.active_turn_count, 1);
}

#[test]
fn approval_projection_preserves_request_snapshot_and_resolution() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-approval-snapshot");
    let requested_at = OffsetDateTime::UNIX_EPOCH;
    let request = bt_core::ApprovalRequest {
        registry_schema_hash: Some("registry:test".to_owned()),
        session_id: session.session_id,
        call_id: call_id.clone(),
        tool_name: "shell".to_owned(),
        arguments: serde_json::json!({
            "command": "echo safe",
            "api_key": "should-not-leak"
        }),
        requirement: bt_core::ApprovalRequirement::Always,
        tool_metadata: bt_core::ToolMetadata {
            risk_class: bt_core::ToolRiskClass::High,
            is_read_only: false,
            is_concurrency_safe: false,
            interrupt_behavior: bt_core::ToolInterruptBehavior::TerminateProcess,
            execution_mode: bt_core::ToolExecutionMode::Immediate,
            should_defer: false,
            catalogue_tags: vec!["shell".to_owned()],
            display_group: bt_core::ToolDisplayGroup::Execution,
        },
        requested_at,
    };
    let snapshot = request.snapshot(
        bt_core::ToolOperationInitiator::Agent,
        "agent_turn",
        Some("requires_approval:shell".to_owned()),
    );
    let decision = bt_core::ApprovalDecision::Approved {
        decided_at: requested_at,
        decided_by: "bt-tui".to_owned(),
        scope: bt_core::ApprovalScope::Session,
        source: bt_core::ApprovalDecisionSource::Human,
    };
    let resolution = bt_core::ApprovalResolution::from_request(&request, decision.clone());

    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolApprovalRequested {
                    call_id: call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    snapshot: Some(snapshot.clone()),
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append approval request");
    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolApprovalResolved {
                    call_id: call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    request_fingerprint: None,
                    resolution: Some(resolution.clone()),
                    decision,
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append approval resolution");

    let approvals = store
        .load_approvals(session.session_id)
        .expect("load approvals");
    assert_eq!(approvals.len(), 1);
    let approval = &approvals[0];
    assert_eq!(
        approval.request_fingerprint.as_deref(),
        Some(snapshot.request_fingerprint.as_str())
    );
    assert_eq!(approval.request_snapshot.as_ref(), Some(&snapshot));
    assert_eq!(approval.resolution.as_ref(), Some(&resolution));
    assert_eq!(
        approval
            .request_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.redacted_arguments_preview.as_ref())
            .and_then(|preview| preview.get("api_key"))
            .and_then(|value| value.as_str()),
        Some("[redacted]")
    );
}

#[test]
fn tool_and_approval_projections_isolate_equal_call_ids_by_session() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (first_session, first_branch) = sample_session();
    let (second_session, second_branch) = sample_session();
    store
        .create_session(&first_session, &first_branch)
        .expect("create first session");
    store
        .create_session(&second_session, &second_branch)
        .expect("create second session");

    let call_id = ToolCallId::new("provider-call-id");
    for (session, branch, tool_name, decision) in [
        (
            &first_session,
            &first_branch,
            "first-tool",
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::UNIX_EPOCH,
                decided_by: "first-operator".to_owned(),
                scope: ApprovalScope::Session,
                source: ApprovalDecisionSource::Human,
            },
        ),
        (
            &second_session,
            &second_branch,
            "second-tool",
            ApprovalDecision::Denied {
                decided_at: OffsetDateTime::UNIX_EPOCH,
                decided_by: "second-operator".to_owned(),
                reason: Some("different session".to_owned()),
                scope: ApprovalScope::Session,
                source: ApprovalDecisionSource::Human,
            },
        ),
    ] {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolCallRequested {
                    call_id: call_id.clone(),
                    tool_name: tool_name.to_owned(),
                    arguments: serde_json::json!({ "session": session.session_id.to_string() }),
                },
            ))
            .expect("append tool request");
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolApprovalRequested {
                    call_id: call_id.clone(),
                    tool_name: tool_name.to_owned(),
                    snapshot: None,
                },
            ))
            .expect("append approval request");
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolApprovalResolved {
                    call_id: call_id.clone(),
                    tool_name: tool_name.to_owned(),
                    request_fingerprint: None,
                    resolution: None,
                    decision,
                },
            ))
            .expect("append approval resolution");
    }

    let first_tool_runs = store
        .load_tool_runs(first_session.session_id)
        .expect("load first tool runs");
    let second_tool_runs = store
        .load_tool_runs(second_session.session_id)
        .expect("load second tool runs");
    assert_eq!(first_tool_runs.len(), 1);
    assert_eq!(second_tool_runs.len(), 1);
    assert_eq!(first_tool_runs[0].tool_name, "first-tool");
    assert_eq!(second_tool_runs[0].tool_name, "second-tool");
    assert_eq!(
        first_tool_runs[0].arguments,
        Some(serde_json::json!({ "session": first_session.session_id.to_string() }))
    );
    assert_eq!(
        second_tool_runs[0].arguments,
        Some(serde_json::json!({ "session": second_session.session_id.to_string() }))
    );

    let first_approvals = store
        .load_approvals(first_session.session_id)
        .expect("load first approvals");
    let second_approvals = store
        .load_approvals(second_session.session_id)
        .expect("load second approvals");
    assert_eq!(first_approvals.len(), 1);
    assert_eq!(second_approvals.len(), 1);
    assert_eq!(first_approvals[0].tool_name, "first-tool");
    assert_eq!(first_approvals[0].status, "approved");
    assert_eq!(second_approvals[0].tool_name, "second-tool");
    assert_eq!(second_approvals[0].status, "denied");
}

#[test]
fn reused_call_id_preserves_both_request_instances() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let call_id = ToolCallId::new("reused-call-id");

    for payload in [
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            arguments: serde_json::json!({"command":"pwd"}),
        },
        EventPayload::ToolApprovalRequested {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            snapshot: None,
        },
        EventPayload::ToolApprovalResolved {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            request_fingerprint: Some("first-request".to_owned()),
            resolution: None,
            decision: ApprovalDecision::Approved {
                decided_at: OffsetDateTime::UNIX_EPOCH,
                decided_by: "operator".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        },
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: call_id.clone(),
                tool_name: "shell".to_owned(),
                is_error: false,
                output: serde_json::json!({"stdout":"first"}),
                duration_ms: Some(1),
            },
        },
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            arguments: serde_json::json!({"command":"ls"}),
        },
        EventPayload::ToolApprovalRequested {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            snapshot: None,
        },
    ] {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                payload,
            ))
            .expect("append lifecycle event");
    }

    let runs = store.load_tool_runs(session.session_id).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].status, "completed");
    assert_eq!(
        runs[0].result.as_ref().unwrap()["output"]["stdout"],
        "first"
    );
    let approvals = store.load_approvals(session.session_id).unwrap();
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[0].status, "approved");
    let tool_run = store
        .load_tool_runs(session.session_id)
        .expect("load tool runs")
        .pop()
        .expect("tool run");
    assert_eq!(tool_run.status, "requested");
    assert_eq!(
        tool_run.arguments,
        Some(serde_json::json!({"command":"ls"}))
    );
    assert!(tool_run.result.is_none());

    let approval = store
        .load_approvals(session.session_id)
        .expect("load approvals")
        .pop()
        .expect("approval");
    assert_eq!(approval.status, "pending");
    assert!(approval.decision.is_none());
    assert!(approval.resolution.is_none());
}

#[test]
fn stale_resume_cannot_claim_a_newer_request_with_the_same_call_id() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let call_id = ToolCallId::new("reused-call-id");
    let mut request_sequences = Vec::new();
    let request_turns = [TurnId::new(), TurnId::new()];

    for (turn_id, command) in request_turns.into_iter().zip(["pwd", "ls"]) {
        store
            .append_event(&turn_started_event(&session, &branch, turn_id))
            .expect("start request turn");
        store
            .append_event(
                &EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Tool,
                    EventPayload::ToolCallRequested {
                        call_id: call_id.clone(),
                        tool_name: "shell".to_owned(),
                        arguments: serde_json::json!({"command": command}),
                    },
                )
                .with_turn_id(turn_id),
            )
            .expect("append tool request");
        request_sequences.push(
            store
                .append_event(
                    &EventEnvelope::new(
                        session.session_id,
                        branch.branch_id,
                        SpanKind::Tool,
                        EventPayload::ToolApprovalRequested {
                            call_id: call_id.clone(),
                            tool_name: "shell".to_owned(),
                            snapshot: None,
                        },
                    )
                    .with_turn_id(turn_id),
                )
                .expect("append approval request"),
        );
        store
            .append_event(&turn_finished_event(&session, &branch, turn_id))
            .expect("finish request turn");
    }

    let approvals = store
        .load_approvals(session.session_id)
        .expect("load approvals");
    let latest = approvals.last().expect("latest approval");
    assert_eq!(latest.turn_id, Some(request_turns[1]));
    assert_eq!(latest.requested_seq_id, Some(request_sequences[1]));
    let event_count = store
        .load_all_events(session.session_id)
        .expect("events before stale claim")
        .len();
    let resumed_turn_id = TurnId::new();
    let mut resume_events = vec![
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::TurnStarted {
                turn_id: resumed_turn_id,
                provider: "test".to_owned(),
                model: "test-model".to_owned(),
                message_count: 1,
                settings_revision_id: session.settings_revision_id,
                source: TurnStartSource::ApprovalResume,
                resumed_from_call_id: Some(call_id.clone()),
            },
        )
        .with_turn_id(resumed_turn_id),
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Tool,
            EventPayload::ToolApprovalResolved {
                call_id: call_id.clone(),
                tool_name: "shell".to_owned(),
                request_fingerprint: None,
                resolution: None,
                decision: ApprovalDecision::Approved {
                    decided_at: OffsetDateTime::now_utc(),
                    decided_by: "operator".to_owned(),
                    scope: ApprovalScope::Once,
                    source: ApprovalDecisionSource::Human,
                },
            },
        )
        .with_turn_id(resumed_turn_id),
    ];

    let outcome = store
        .claim_resumed_continuation(
            session.session_id,
            branch.branch_id,
            &call_id,
            "shell",
            request_turns[0],
            request_sequences[0],
            session.settings_revision_id,
            ResumedContinuationKind::Approval,
            &mut resume_events,
        )
        .expect("stale claim result");
    assert_eq!(outcome, ContinuationClaim::Stale);
    assert_eq!(
        store
            .load_all_events(session.session_id)
            .expect("events after stale claim")
            .len(),
        event_count
    );
    let latest = store
        .load_approvals(session.session_id)
        .expect("load approval after claim")
        .pop()
        .expect("latest approval remains");
    assert_eq!(latest.status, "pending");
    assert_eq!(latest.requested_seq_id, Some(request_sequences[1]));
}

#[test]
fn published_tool_indexes_rebuild_without_changing_event_bytes() {
    let file = NamedTempFile::new().unwrap();
    let (session, branch) = sample_session();
    let mut store = SqliteSessionStore::open(file.path()).unwrap();
    let sid = session.session_id;
    store.create_session(&session, &branch).unwrap();
    let request = EventEnvelope::new(
        sid,
        branch.branch_id,
        SpanKind::Tool,
        EventPayload::ToolCallRequested {
            call_id: ToolCallId::new("question"),
            tool_name: "ask".into(),
            arguments: serde_json::json!({"question":"Proceed?"}),
        },
    );
    store.append_event(&request).unwrap();
    let before = store.load_all_events(sid).unwrap();
    store
        .connection
        .execute_batch(
            "DROP TABLE tool_run_projection; DROP TABLE approval_projection;
CREATE TABLE IF NOT EXISTS approval_projection (
    session_id      TEXT NOT NULL,
    call_id         TEXT NOT NULL,
    tool_name       TEXT NOT NULL,
    status          TEXT NOT NULL,
    branch_id       TEXT,
    turn_id         TEXT,
    requested_seq_id INTEGER,
    request_fingerprint TEXT,
    request_snapshot_json TEXT,
    decision_json   TEXT,
    resolution_json TEXT,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (session_id, call_id)
);

CREATE TABLE IF NOT EXISTS tool_run_projection (
    session_id      TEXT NOT NULL,
    call_id         TEXT NOT NULL,
    tool_name       TEXT NOT NULL,
    status          TEXT NOT NULL,
    branch_id       TEXT,
    turn_id         TEXT,
    requested_seq_id INTEGER,
    arguments_json  TEXT,
    result_json     TEXT,
    updated_at      TEXT NOT NULL,
    PRIMARY KEY (session_id, call_id)
);

",
        )
        .unwrap();
    drop(store);
    for _ in 0..2 {
        let store = SqliteSessionStore::open(file.path()).unwrap();
        assert_eq!(store.load_all_events(sid).unwrap(), before);
        assert_eq!(store.pending_input_count(sid).unwrap(), 1);
        assert_eq!(
            store.load_tool_runs(sid).unwrap()[0].request_event_id,
            request.event_id
        );
    }
}

#[test]
fn tool_links_cannot_cross_branches_or_bind_to_a_skipped_sibling() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    let sid = session.session_id;
    store.create_session(&session, &branch).unwrap();
    let other = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        is_default: false,
        ..branch.clone()
    };
    store.create_branch(&other).unwrap();
    let id = ToolCallId::new("reused");
    let request = |branch| {
        EventEnvelope::new(
            sid,
            branch,
            SpanKind::Tool,
            EventPayload::ToolCallRequested {
                call_id: id.clone(),
                tool_name: "list".into(),
                arguments: serde_json::json!({}),
            },
        )
    };
    let first = request(branch.branch_id);
    let second = request(other.branch_id);
    store
        .append_events(&[first.clone(), second.clone()])
        .unwrap();
    let result = EventEnvelope::new(
        sid,
        branch.branch_id,
        SpanKind::Tool,
        EventPayload::ToolExecutionFinished {
            call_id: id.clone(),
            tool_name: "list".into(),
            result: ToolResultEnvelope {
                images: vec![],
                call_id: id,
                tool_name: "list".into(),
                is_error: false,
                output: serde_json::json!({"error":{"code":"tool_not_started"}}),
                duration_ms: None,
            },
        },
    );
    let mismatched = result.clone().with_attribute(
        bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE,
        serde_json::json!(second.event_id),
    );
    assert!(store.commit_live_events(vec![mismatched], None).is_err());
    let mut skipped = result
        .clone()
        .with_attribute(bt_core::TOOL_NOT_STARTED_ATTRIBUTE, true.into());
    skipped.event_id = bt_core::EventId::new();
    let contradictory = skipped.clone().with_attribute(
        bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE,
        serde_json::json!(first.event_id),
    );
    assert!(store.commit_live_events(vec![contradictory], None).is_err());
    let committed = store
        .commit_live_events(vec![skipped, result], None)
        .unwrap();
    assert!(
        !committed.events[0]
            .0
            .attributes
            .contains_key(bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE)
    );
    assert_eq!(
        committed.events[1].0.attributes[bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE],
        serde_json::json!(first.event_id)
    );
    let page = store.chat_window(sid, None, None).unwrap();
    let preview = page
        .events
        .iter()
        .find(|e| e.event_id == committed.events[0].0.event_id)
        .unwrap();
    assert_eq!(
        preview.attributes[bt_core::TOOL_NOT_STARTED_ATTRIBUTE],
        true
    );
    let pending = store.load_controller_tool_runs(sid).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].request_event_id, second.event_id);
}

#[test]
fn published_journal_reopens_with_pending_work_and_settings_intact() {
    let file = NamedTempFile::new().unwrap();
    let (mut session, branch) = sample_session();
    session.provider_endpoint = Some("http://localhost:11434".into());
    let sid = session.session_id;
    let mut store = SqliteSessionStore::open(file.path()).unwrap();
    store.create_session(&session, &branch).unwrap();
    store
        .append_event(&turn_started_event(&session, &branch, TurnId::new()))
        .unwrap();
    let events = store.load_all_events(sid).unwrap();
    // Simulate a journal missing the related-message indexes.
    store
        .connection
        .execute_batch(
            "DROP INDEX idx_related_context_id;
             DROP INDEX idx_related_resolution_id;",
        )
        .unwrap();
    drop(store);

    let store = SqliteSessionStore::open(file.path()).unwrap();
    assert_eq!(store.load_all_events(sid).unwrap(), events);
    assert_eq!(
        store
            .load_session_inspection_metrics(sid)
            .unwrap()
            .active_turn_count,
        1
    );
    let settings = store
        .load_session_settings_revision(sid, session.settings_revision_id)
        .unwrap()
        .unwrap();
    assert_eq!(settings.provider_endpoint, session.provider_endpoint);
    assert_eq!(
        store
            .connection
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='index' AND name IN
                 ('idx_related_context_id','idx_related_resolution_id')",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
}

#[test]
#[ignore = "requires BT_NFS_TEST_DIR on a writable NFS mount"]
fn nfs_session_journal() {
    let root = std::env::var_os("BT_NFS_TEST_DIR").expect("set BT_NFS_TEST_DIR");
    let dir = tempfile::tempdir_in(root).unwrap();
    let path = dir.path().join("session.sqlite");
    let open = || {
        let store = SqliteSessionStore::open_for_controller(&path).unwrap();
        let db = &store.connection;
        let mode: String = db
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete", "expected an NFS mount");
        let sync: i64 = db
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sync, 2);
        let integrity: String = db
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        store
    };
    let mut store = open();
    assert!(matches!(
        SqliteSessionStore::open_for_controller(&path),
        Err(BelltowerError::JournalInUse(_))
    ));
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();

    // Reproduce an older controller that left committed data only in its WAL.
    let db = &store.connection;
    let mode: String = db
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    let message = |role, text: &str| {
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::MessageAppended {
                message: Message::text(role, text),
            },
        )
    };
    let request = message(Role::User, "Committed in WAL");
    let first = store.append_event(&request).unwrap();
    drop(store);
    assert!(
        dir.path()
            .join("session.sqlite-wal")
            .metadata()
            .unwrap()
            .len()
            > 32
    );

    let mut store = open();
    let reply = message(Role::Assistant, "Committed in rollback mode");
    let second = store.append_event(&reply).unwrap();
    assert!(second > first);
    drop(store);

    let reopened = open();
    let reader = reopened.independent_reader().unwrap().unwrap();
    drop(reopened);
    let claim = dir.path().join("session.sqlite.node");
    assert!(claim.is_symlink());
    for (event, sequence) in [(request, first), (reply, second)] {
        let saved = reader
            .load_event(session.session_id, event.event_id)
            .unwrap()
            .unwrap();
        assert_eq!(saved.seq_id, Some(sequence));
        assert_eq!(saved.payload, event.payload);
    }
    drop(reader);
    assert!(!claim.is_symlink());
}

#[test]
fn incompatible_session_layout_is_rejected_without_writing() {
    let file = NamedTempFile::new().unwrap();
    let (session, branch) = sample_session();
    let mut store = SqliteSessionStore::open(file.path()).unwrap();
    store.create_session(&session, &branch).unwrap();
    store
        .append_event(&turn_started_event(&session, &branch, TurnId::new()))
        .unwrap();
    store
        .connection
        .execute_batch(
            "PRAGMA journal_mode=DELETE;
             ALTER TABLE sessions DROP COLUMN provider_endpoint;",
        )
        .unwrap();
    drop(store);

    let before = fs::read(file.path()).unwrap();
    let err = SqliteSessionStore::open(file.path()).expect_err("incompatible layout");
    assert!(err.to_string().contains("unsupported journal schema"));
    assert_eq!(fs::read(file.path()).unwrap(), before);
}

#[test]
fn obsolete_tool_projection_is_rejected_before_the_journal_is_changed() {
    let file = NamedTempFile::new().unwrap();
    let old = rusqlite::Connection::open(file.path()).unwrap();
    old.execute_batch(
        "CREATE TABLE approval_projection(call_id TEXT PRIMARY KEY);
        INSERT INTO approval_projection VALUES ('original');",
    )
    .unwrap();
    let err = SqliteSessionStore::open(file.path()).expect_err("obsolete journal");
    assert!(
        err.to_string()
            .contains("unsupported tool/approval journal schema")
    );
    assert_eq!(
        old.query_row("SELECT call_id FROM approval_projection", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "original"
    );
    assert!(
        !old.prepare("SELECT 1 FROM sqlite_schema WHERE name='sessions'")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn unfinished_turn_recovery_reads_only_active_user_and_resumed_starts() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (user_session, user_branch) = sample_session();
    let (finished_session, finished_branch) = sample_session();
    let (unfinished_session, unfinished_branch) = sample_session();
    for (session, branch) in [
        (&user_session, &user_branch),
        (&finished_session, &finished_branch),
        (&unfinished_session, &unfinished_branch),
    ] {
        store
            .create_session(session, branch)
            .expect("create session");
    }

    let user_turn_id = TurnId::new();
    let finished_resume_id = TurnId::new();
    let unfinished_resume_id = TurnId::new();

    for (session, branch, turn_id, source) in [
        (
            &user_session,
            &user_branch,
            user_turn_id,
            TurnStartSource::UserMessage,
        ),
        (
            &finished_session,
            &finished_branch,
            finished_resume_id,
            TurnStartSource::ApprovalResume,
        ),
        (
            &unfinished_session,
            &unfinished_branch,
            unfinished_resume_id,
            TurnStartSource::InputResume,
        ),
    ] {
        store
            .append_event(
                &EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Agent,
                    EventPayload::TurnStarted {
                        turn_id,
                        provider: "test-provider".to_owned(),
                        model: "test-model".to_owned(),
                        message_count: 1,
                        settings_revision_id: default_settings_revision_id(),
                        source,
                        resumed_from_call_id: None,
                    },
                )
                .with_turn_id(turn_id),
            )
            .expect("append turn start");
    }

    store
        .append_event(
            &EventEnvelope::new(
                finished_session.session_id,
                finished_branch.branch_id,
                SpanKind::Agent,
                EventPayload::TurnFinished {
                    turn_id: finished_resume_id,
                    provider: "test-provider".to_owned(),
                    model: "test-model".to_owned(),
                    status: "completed".to_owned(),
                    finish_reason: Some("done".to_owned()),
                    latency_ms: 1,
                },
            )
            .with_turn_id(finished_resume_id),
        )
        .expect("append finished resumed turn");

    // Poison an unrelated finished turn: a full-history scan would fail here.
    store
        .connection
        .execute(
            "UPDATE events SET event_json='{}' WHERE session_id=?1",
            [finished_session.session_id.to_string()],
        )
        .unwrap();
    let unfinished = store.load_unfinished_turns().unwrap();
    assert_eq!(unfinished.len(), 2);
    assert_eq!(unfinished[0].turn_id, user_turn_id);
    assert_eq!(unfinished[0].source, TurnStartSource::UserMessage);
    let resumed = &unfinished[1];
    assert_eq!(resumed.source, TurnStartSource::InputResume);
    assert_eq!(resumed.session_id, unfinished_session.session_id);
    assert_eq!(resumed.branch_id, unfinished_branch.branch_id);
    assert_eq!(resumed.turn_id, unfinished_resume_id);
    assert_eq!(resumed.provider, "test-provider");
    assert_eq!(resumed.model, "test-model");
}

#[test]
fn event_log_reconstructs_turn_instruction_provenance() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let turn_id = TurnId::new();
    let core_prompt = InstructionDocument {
        source: "data/prompts/00-core.md".to_owned(),
        title: "00-core".to_owned(),
        body: "Core harness prompt.".to_owned(),
    };
    let provider_overlay = Some(InstructionDocument {
        source: "data/prompts/provider/openai-compatible.md".to_owned(),
        title: "openai-compatible".to_owned(),
        body: "Provider guidance.".to_owned(),
    });
    let instructions = vec![
        InstructionDocument {
            source: "/tmp/global/10-global.md".to_owned(),
            title: "10-global".to_owned(),
            body: "Global skill.".to_owned(),
        },
        InstructionDocument {
            source: "/tmp/project/.belltower/skills/20-project.md".to_owned(),
            title: "20-project".to_owned(),
            body: "Project skill.".to_owned(),
        },
    ];
    let provenance = TurnInstructionProvenance {
        turn_id,
        provider: "openai-compatible".to_owned(),
        model: "demo".to_owned(),
        settings_revision_id: default_settings_revision_id(),
        core_prompt,
        provider_overlay,
        instructions,
        rendered_system_prompt:
            "Core harness prompt.\n\nRuntime context:\n- cwd: /tmp/project\n\nGlobal skill.\n\nProject skill."
                .to_owned(),
    };

    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::TurnStarted {
                    turn_id,
                    provider: "openai-compatible".to_owned(),
                    model: "demo".to_owned(),
                    message_count: 1,
                    settings_revision_id: default_settings_revision_id(),
                    source: bt_core::TurnStartSource::UserMessage,
                    resumed_from_call_id: None,
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append turn started");
    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::TurnInstructionProvenanceRecorded {
                    provenance: provenance.clone(),
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append provenance");

    let events = store
        .load_session_event_log(session.session_id)
        .expect("load event log");
    let reconstructed = instruction_provenance_for_turn(&events, turn_id).expect("turn provenance");

    assert_eq!(reconstructed, provenance);
}

#[test]
fn chat_window_preserves_a_textless_refusal_without_exposing_provider_metadata() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let event = EventEnvelope::new(
        sid,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::new(
                Role::Assistant,
                vec![bt_core::MessagePart::Refusal {
                    text: None,
                    provider_reason: Some("refusal".into()),
                    opaque_metadata: Some(
                        serde_json::json!({"internal":"keep out of the transcript"}),
                    ),
                }],
            ),
        },
    );
    store.append_event(&event).unwrap();
    let page = store.chat_window(sid, None, None).unwrap();
    assert_eq!(page.events.len(), 1);
    let refusal = &page.events[0].payload["MessageAppended"]["message"]["parts"][0]["Refusal"];
    assert_eq!(refusal["provider_reason"], "refusal");
    assert!(refusal.get("opaque_metadata").is_none());
    assert_eq!(
        store
            .chat_display_source(sid, event.event_id)
            .unwrap()
            .unwrap()
            .payload,
        event.payload
    );
}

#[test]
fn chat_window_pages_inside_a_turn_without_losing_the_exchange_or_exact_sources() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let turn = TurnId::new();
    let event = |payload| {
        EventEnvelope::new(sid, branch.branch_id, SpanKind::Agent, payload).with_turn_id(turn)
    };
    let mut expected = vec![
        store
            .append_event(&turn_started_event(&session, &branch, turn))
            .unwrap(),
    ];
    for role in [Role::User, Role::Assistant, Role::System] {
        let message = event(EventPayload::MessageAppended {
            message: Message::text(role.clone(), "a real exchange"),
        });
        let seq = store.append_event(&message).unwrap();
        if role == Role::System {
            assert!(
                store
                    .chat_display_source(sid, message.event_id)
                    .unwrap()
                    .is_none()
            );
        } else {
            expected.push(seq);
        }
    }
    let call = ToolCallId::new("paired");
    expected.push(
        store
            .append_event(&event(EventPayload::ToolCallRequested {
                call_id: call.clone(),
                tool_name: "read".into(),
                arguments: serde_json::json!({"path":"a.txt"}),
            }))
            .unwrap(),
    );
    for i in 0..112 {
        expected.push(
            store
                .append_event(&event(EventPayload::ToolCallRequested {
                    call_id: ToolCallId::new(format!("other-{i}")),
                    tool_name: "list".into(),
                    arguments: serde_json::json!({}),
                }))
                .unwrap(),
        );
    }
    let result = event(EventPayload::ToolExecutionFinished {
        call_id: call.clone(),
        tool_name: "read".into(),
        result: bt_core::ToolResultEnvelope {
            call_id: call,
            tool_name: "read".into(),
            images: vec![],
            is_error: true,
            output: serde_json::json!({"stdout":"δ".repeat(1_000_000),"exit_code":2}),
            duration_ms: None,
        },
    });
    let end = store.append_event(&result).unwrap();
    expected.push(end);
    let mut page = store.chat_window(sid, None, None).unwrap();
    assert_eq!(page.cursor, end);
    assert!(serde_json::to_vec(&page).unwrap().len() < 64 * 1024);
    assert_eq!(page.events.len(), 48);
    let shown = page.events.last().unwrap();
    assert_eq!(shown.event_id, result.event_id);
    assert!(shown.deferred);
    assert_eq!(
        shown.payload["ToolExecutionFinished"]["result"]["is_error"],
        true
    );
    assert_eq!(
        page.context
            .iter()
            .filter(|e| e.payload.get("MessageAppended").is_some())
            .count(),
        2
    );
    assert!(
        page.context
            .iter()
            .any(|e| e.payload["ToolCallRequested"]["call_id"] == "paired")
    );
    assert_eq!(
        store
            .chat_display_source(sid, result.event_id)
            .unwrap()
            .unwrap()
            .payload,
        result.payload
    );
    assert!(
        store
            .chat_display_source(bt_core::SessionId::new(), result.event_id)
            .unwrap()
            .is_none()
    );
    store
        .append_event(&turn_finished_event(&session, &branch, turn))
        .unwrap();
    let mut actual = vec![];
    loop {
        actual.extend(page.events.iter().map(|e| e.seq_id));
        let Some(older) = page.older else { break };
        page = store.chat_window(sid, None, Some(older)).unwrap();
        assert_eq!(page.events.last().unwrap().seq_id, older);
    }
    actual.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn chat_window_pairs_across_turns_only_with_a_recorded_resume_of_that_call() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let original = TurnId::new();
    let resumed = TurnId::new();
    let event =
        |turn, p| EventEnvelope::new(sid, branch.branch_id, SpanKind::Agent, p).with_turn_id(turn);
    store
        .append_event(&turn_started_event(&session, &branch, original))
        .unwrap();
    let request = |turn, id: &str| {
        event(
            turn,
            EventPayload::ToolCallRequested {
                tool_name: "ask".into(),
                call_id: ToolCallId::new(id),
                arguments: serde_json::json!({"question":id}),
            },
        )
    };
    let good = request(original, "question-A");
    let unrelated = request(original, "other-id");
    store.append_event(&good).unwrap();
    store.append_event(&unrelated).unwrap();
    store
        .append_event(&turn_finished_event(&session, &branch, original))
        .unwrap();
    let mut resume =
        turn_started_event_with_source(&session, &branch, resumed, TurnStartSource::InputResume);
    if let EventPayload::TurnStarted {
        resumed_from_call_id,
        ..
    } = &mut resume.payload
    {
        *resumed_from_call_id = Some(ToolCallId::new("question-A"));
    }
    store.append_event(&resume).unwrap();
    for n in 0..54 {
        let filler = event(
            resumed,
            EventPayload::SessionError {
                class: bt_core::ErrorClass::Runtime,
                code: "note".into(),
                message: format!("note {n}"),
                retryable: false,
            },
        );
        store.append_event(&filler).unwrap();
    }
    for id in ["question-A", "other-id"] {
        let call_id = ToolCallId::new(id);
        let result = ToolResultEnvelope {
            tool_name: "ask".into(),
            call_id: call_id.clone(),
            images: vec![],
            is_error: false,
            output: serde_json::json!({"value":"green"}),
            duration_ms: None,
        };
        store
            .append_event(&event(
                resumed,
                EventPayload::ToolExecutionFinished {
                    call_id,
                    tool_name: "ask".into(),
                    result,
                },
            ))
            .unwrap();
    }
    let page = store.chat_window(sid, None, None).unwrap();
    assert!(!page.events.iter().any(|e| e.event_id == good.event_id));
    assert!(page.context.iter().any(|e| e.event_id == good.event_id));
    assert!(
        !page
            .context
            .iter()
            .any(|e| e.event_id == unrelated.event_id)
    );
}

#[test]
fn chat_window_preserves_reply_and_call_identity_when_previewing_large_records() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let event = |p| EventEnvelope::new(sid, branch.branch_id, SpanKind::Agent, p);
    let thought = || bt_core::MessagePart::Reasoning {
        text: Some("thinking ".repeat(2000)),
        summary: false,
        redacted: false,
        opaque_replay: Some(serde_json::json!({"internal":"test sentinel"})),
    };
    let answer = event(EventPayload::MessageAppended {
        message: Message::new(
            Role::Assistant,
            vec![
                thought(),
                bt_core::MessagePart::Text {
                    text: "The measured result is 7.".into(),
                },
            ],
        ),
    });
    store.append_event(&answer).unwrap();
    store
        .append_event(&event(EventPayload::MessageAppended {
            message: Message::new(Role::Assistant, vec![thought()]),
        }))
        .unwrap();
    for i in 0..56 {
        store
            .append_event(&event(EventPayload::ToolCallRequested {
                call_id: ToolCallId::new(format!("q{i}")),
                tool_name: "read".into(),
                arguments: serde_json::json!({"path":"./sample"}),
            }))
            .unwrap();
    }
    let actor = serde_json::json!({"origin":"operator","participant":"Lin"});
    let spawn = event(EventPayload::SessionSpawned {
        child_session_id: bt_core::SessionId::new(),
        child_branch_id: bt_core::BranchId::new(),
        objective: "Read sample".to_owned(),
    })
    .with_attribute("belltower.spawn.actor", actor.clone());
    store.append_event(&spawn).unwrap();
    let call_id = "i".repeat(450);
    let nested = serde_json::json!({"giant":vec!["parameter data";8_000]});
    let call = event(EventPayload::ToolCallRequested {
        call_id: ToolCallId::new(call_id.clone()),
        tool_name: "ask".into(),
        arguments: serde_json::json!({"question":"Which sample?","choices":nested}),
    });
    store.append_event(&call).unwrap();
    let page = store.chat_window(sid, None, None).unwrap();
    let view = page
        .context
        .iter()
        .find(|e| e.event_id == answer.event_id)
        .unwrap();
    assert!(view.deferred);
    let msg = &view.payload["MessageAppended"]["message"];
    assert_eq!(msg["role"], "Assistant");
    assert!(
        msg["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["Text"]["text"] == "The measured result is 7.")
    );
    assert!(!view.payload.to_string().contains("test sentinel"));
    let v = page.events.last().unwrap();
    assert!(v.deferred);
    let args = &v.payload["ToolCallRequested"];
    assert_eq!(args["call_id"], call_id);
    assert_eq!(
        page.events
            .iter()
            .find(|e| e.event_id == spawn.event_id)
            .unwrap()
            .attributes["belltower.spawn.actor"],
        actor
    );
    assert_eq!(args["tool_name"], "ask");
    assert_eq!(args["arguments"]["question"], "Which sample?");
    assert_eq!(
        store
            .chat_display_source(sid, call.event_id)
            .unwrap()
            .unwrap()
            .payload,
        call.payload
    );
}

#[test]
fn chat_window_recovers_partial_model_and_pending_actions_before_the_page() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let turn = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn))
        .unwrap();
    let event =
        |p| EventEnvelope::new(sid, branch.branch_id, SpanKind::Agent, p).with_turn_id(turn);
    let request = event(EventPayload::CompletionRequested {
        llm_call_ordinal: 1,
        provider: "local".into(),
        model: "sample".into(),
        message_count: 1,
    });
    store.append_event(&request).unwrap();
    let ask = event(EventPayload::ToolCallRequested {
        call_id: ToolCallId::new("pending"),
        tool_name: "ask".into(),
        arguments: serde_json::json!({"question":"Continue?"}),
    });
    store.append_event(&ask).unwrap();
    let approval = event(EventPayload::ToolApprovalRequested {
        call_id: ToolCallId::new("pending"),
        tool_name: "ask".into(),
        snapshot: None,
    });
    store.append_event(&approval).unwrap();
    let fragment = |s: &str| {
        event(EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![bt_core::CompletionDelta::AppendText { text: s.into() }],
        })
    };
    let internal = event(EventPayload::CompletionChunk {
        llm_call_ordinal: Some(0),
        raw_chunk_index: None,
        deltas: vec![bt_core::CompletionDelta::AppendText {
            text: "internal summary".to_owned(),
        }],
    })
    .with_attribute("probe", serde_json::json!({"Finished":{}}));
    store.append_event(&internal).unwrap();
    assert!(
        store
            .chat_display_source(sid, internal.event_id)
            .unwrap()
            .is_none()
    );
    let prefix = fragment("before ");
    store.append_event(&prefix).unwrap();
    for n in 0..60 {
        store
            .append_event(&event(EventPayload::ToolCallRequested {
                call_id: ToolCallId::new(n.to_string()),
                tool_name: "list".into(),
                arguments: serde_json::json!({}),
            }))
            .unwrap();
    }
    let end = store.append_event(&fragment("after")).unwrap();
    let page = store.chat_window(sid, None, None).unwrap();
    assert_eq!(page.cursor, end);
    let terminal = store
        .chat_window(sid, Some(branch.branch_id), None)
        .unwrap();
    assert_eq!(terminal.cursor, page.cursor);
    assert_eq!(terminal.partial, page.partial);
    for id in [ask.event_id, approval.event_id, request.event_id] {
        assert!(page.context.iter().any(|e| e.event_id == id));
    }
    let partial = page.partial.unwrap();
    assert_eq!(partial.text, "before after");
    assert_eq!(partial.event.event_id, prefix.event_id);
    assert!(!partial.truncated);
    assert!(
        store
            .chat_display_source(sid, prefix.event_id)
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .chat_window(sid, None, page.older)
            .unwrap()
            .partial
            .is_none()
    );
    store
        .append_event(&event(EventPayload::MessageAppended {
            message: Message::text(Role::Assistant, "saved"),
        }))
        .unwrap();
    assert!(
        store
            .chat_window(sid, None, None)
            .unwrap()
            .partial
            .is_none()
    );
}

#[test]
fn reconnecting_during_compaction_restores_the_activity_and_then_its_checkpoint() {
    let db = NamedTempFile::new().unwrap();
    let mut store = SqliteSessionStore::open(db.path()).unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let turn = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn))
        .unwrap();
    let event =
        |p| EventEnvelope::new(sid, branch.branch_id, SpanKind::Agent, p).with_turn_id(turn);
    let maintenance = bt_core::post_tool_maintenance_ordinal(2);
    for ordinal in [1, maintenance] {
        store
            .append_event(&event(EventPayload::CompletionRequested {
                llm_call_ordinal: ordinal,
                provider: "local".into(),
                model: "sample".into(),
                message_count: 1,
            }))
            .unwrap();
        store
            .append_event(&event(EventPayload::CompletionChunk {
                llm_call_ordinal: Some(ordinal),
                raw_chunk_index: None,
                deltas: vec![bt_core::CompletionDelta::AppendText {
                    text: "draft".into(),
                }],
            }))
            .unwrap();
    }
    let page = store.chat_window(sid, None, None).unwrap();
    assert!(page.partial.is_none());
    assert!(
        page.context
            .iter()
            .chain(&page.events)
            .any(|e| e.payload["CompletionRequested"]["llm_call_ordinal"] == maintenance)
    );
    let checkpoint = event(
        serde_json::from_value(serde_json::json!({"ContextCompacted":{
            "summary":"x".repeat(64 * 1024), "messages_before":80, "messages_after":16,
            "tokens_before":17_866, "tokens_after":8_937, "files_read":[], "files_modified":[],
            "reason":"token_budget"
        }}))
        .unwrap(),
    );
    store.append_event(&checkpoint).unwrap();
    // Reopen must restore the index used by chat_window.
    store
        .connection
        .execute_batch("DROP INDEX idx_events_chat_seq_v2")
        .unwrap();
    drop(store);
    let store = SqliteSessionStore::open(db.path()).unwrap();
    let page = store.chat_window(sid, None, None).unwrap();
    let shown = page
        .events
        .iter()
        .find(|e| e.event_id == checkpoint.event_id)
        .unwrap();
    assert!(shown.deferred);
    assert_eq!(shown.payload["ContextCompacted"]["reason"], "token_budget");
    assert_eq!(shown.payload["ContextCompacted"]["messages_after"], 16);
    assert!(
        store
            .chat_display_source(sid, checkpoint.event_id)
            .unwrap()
            .is_some()
    );
}

#[test]
fn latest_chat_window_recovers_only_the_pending_fifo_head_after_a_long_failed_turn() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let turn = TurnId::new();
    let append = |store: &mut SqliteSessionStore, payload| {
        store
            .append_event(
                &EventEnvelope::new(sid, branch.branch_id, SpanKind::Agent, payload)
                    .with_turn_id(turn),
            )
            .unwrap()
    };
    store
        .append_event(&turn_started_event(&session, &branch, turn))
        .unwrap();
    let first = queued_message_event(&session, &branch, "First follow-up");
    let next = queued_message_event(&session, &branch, "Second follow-up");
    for enqueued in [&first, &next] {
        store.append_event(enqueued).unwrap();
    }
    for index in 0..100 {
        append(
            &mut store,
            EventPayload::ToolCallRequested {
                call_id: ToolCallId::new(index.to_string()),
                tool_name: "list".into(),
                arguments: serde_json::json!({}),
            },
        );
    }
    let failed = append(
        &mut store,
        EventPayload::TurnFinished {
            turn_id: turn,
            provider: "test".into(),
            model: "test-model".into(),
            status: "failed".into(),
            finish_reason: Some("test".into()),
            latency_ms: 1,
        },
    );

    let queue_anchors = |page: bt_core::ChatWindowResponse| {
        page.context
            .into_iter()
            .filter(|e| e.payload.get("SessionQueuedMessageEnqueued").is_some())
            .map(|e| e.event_id)
            .collect::<Vec<_>>()
    };
    let recent = store.chat_window(sid, None, None).unwrap();
    assert_eq!(recent.cursor, failed);
    assert_eq!(recent.events.len(), 48);
    assert!(
        recent
            .events
            .iter()
            .all(|e| ![first.event_id, next.event_id].contains(&e.event_id))
    );
    assert_eq!(recent.pending_queue_event_id, Some(first.event_id));
    assert_eq!(queue_anchors(recent), [first.event_id]);
    let historical = store.chat_window(sid, None, Some(failed)).unwrap();
    assert_eq!(historical.pending_queue_event_id, None);
    assert!(queue_anchors(historical).is_empty());

    append(
        &mut store,
        EventPayload::SessionQueuedMessageResolved {
            queue_event_id: first.event_id,
            outcome: bt_core::QueuedMessageResolutionOutcome::Dropped,
            reason: None,
        },
    );
    let recent = store.chat_window(sid, None, None).unwrap();
    assert_eq!(recent.pending_queue_event_id, Some(next.event_id));
    assert_eq!(queue_anchors(recent), [next.event_id]);
}

#[test]
fn chat_history_pages_from_the_tail_without_splitting_turns_or_replaying_new_posts() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let note = || {
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "shared reading"),
            },
        )
    };
    for _ in 0..20 {
        store.append_event(&note()).unwrap();
    }
    let turn = TurnId::new();
    let start = store
        .append_event(&turn_started_event(&session, &branch, turn))
        .unwrap();
    for _ in 0..15 {
        store.append_event(&note()).unwrap();
    }
    let end = store
        .append_event(&turn_finished_event(&session, &branch, turn))
        .unwrap();
    let mut page = store.chat_history(session.session_id, None).unwrap();
    assert!(page.oldest_seq_id.unwrap() < start);
    assert_eq!(page.newest_seq_id, Some(end));
    let new_post = store.append_event(&note()).unwrap();
    let mut ids = Vec::new();
    loop {
        ids.extend(page.items.iter().map(|event| event.seq_id.unwrap()));
        let Some(older) = page.oldest_seq_id else {
            break;
        };
        page = store.chat_history(session.session_id, Some(older)).unwrap();
    }
    ids.sort_unstable();
    assert_eq!(ids, (1..=end).collect::<Vec<_>>());
    assert_eq!(
        store
            .load_events_after(session.session_id, Some(end), 10)
            .unwrap()[0]
            .seq_id,
        Some(new_post)
    );
}

#[test]
fn message_projection_and_replay_work() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let event = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "hello"),
        },
    );

    let seq_id = store.append_event(&event).expect("append event");
    assert_eq!(seq_id, 1);

    let events = store
        .load_events_after(session.session_id, None, 100)
        .expect("load events");
    assert_eq!(events.len(), 1);

    let messages = store
        .load_messages(session.session_id, Some(branch.branch_id))
        .expect("load messages");
    assert_eq!(messages.len(), 1);
}

#[test]
fn completion_updates_cost_projection() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let event = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Llm,
        EventPayload::CompletionFinished {
            serving_provider: None,
            llm_call_ordinal: 1,
            provider: "openai-compatible".to_owned(),
            model: "o4-mini".to_owned(),
            usage: bt_core::TokenUsage {
                reported: Some(true),
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
            },
            cost: Some(bt_core::CostBreakdown {
                prompt_usd: 0.01,
                completion_usd: 0.02,
                total_usd: 0.03,
                cache_read_usd: None,
                cache_write_usd: None,
                reasoning_usd: None,
            }),
            finish_reason: "stop".to_owned(),
            latency_ms: 42,
        },
    );

    store.append_event(&event).expect("append event");
    let projection = store
        .load_cost_summary(session.session_id)
        .expect("projection lookup")
        .expect("projection exists");
    assert_eq!(projection.total_tokens, 15);
    assert_eq!(projection.total_cost_usd, 0.03);
    assert_eq!(projection.unpriced_completion_count, 0);
}

#[test]
fn unpriced_completion_updates_counter_without_cost() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let event = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Llm,
        EventPayload::CompletionFinished {
            serving_provider: None,
            llm_call_ordinal: 1,
            provider: "openai-compatible".to_owned(),
            model: "unpriced-model".to_owned(),
            usage: bt_core::TokenUsage {
                reported: Some(true),
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
            },
            cost: None,
            finish_reason: "stop".to_owned(),
            latency_ms: 42,
        },
    );

    store.append_event(&event).expect("append event");
    let projection = store
        .load_cost_summary(session.session_id)
        .expect("projection lookup")
        .expect("projection exists");
    assert_eq!(projection.prompt_tokens, 10);
    assert_eq!(projection.completion_tokens, 5);
    assert_eq!(projection.total_tokens, 15);
    assert_eq!(projection.total_cost_usd, 0.0);
    assert_eq!(projection.unpriced_completion_count, 1);
}

#[test]
fn usage_and_inspection_count_each_committed_tool_request() {
    let tmp = tempdir().unwrap();
    let mut store = SqliteSessionStore::open(tmp.path().join("usage.sqlite")).unwrap();
    let (session, branch) = sample_session();
    let sid = session.session_id;
    store.create_session(&session, &branch).unwrap();
    // The fixture records two requests with the same call ID and one result.
    store
        .append_events(&turn_projection_fixture(&session, &branch).events)
        .unwrap();

    assert_eq!(
        store
            .load_session_inspection_metrics(sid)
            .unwrap()
            .tool_call_count,
        2
    );
    assert_eq!(store.task_usage(sid).unwrap().total.tool_calls, 2);

    let reader = store.independent_reader().unwrap().unwrap();
    let (usage, updates) = reader.task_usage_snapshot(sid).unwrap();
    assert_eq!(usage.total.tool_calls, 2);
    assert_eq!(usage.sessions[0].usage.tool_calls, 2);
    assert!(updates.is_empty());
}

#[test]
fn inspection_counts_repeated_approval_decisions_and_current_pending_requests() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let (sid, bid) = (session.session_id, branch.branch_id);
    let call_id = ToolCallId::new("reused");
    let tool = || EventPayload::ToolCallRequested {
        call_id: call_id.clone(),
        tool_name: "read".into(),
        arguments: serde_json::json!({"path":"data.csv"}),
    };
    let request = || EventPayload::ToolApprovalRequested {
        call_id: call_id.clone(),
        tool_name: "read".into(),
        snapshot: None,
    };
    let resolution = |decision| EventPayload::ToolApprovalResolved {
        call_id: call_id.clone(),
        tool_name: "read".into(),
        request_fingerprint: None,
        resolution: None,
        decision,
    };
    let decided_at = OffsetDateTime::now_utc();
    let denied = ApprovalDecision::Denied {
        decided_at,
        decided_by: "scientist".into(),
        reason: None,
        scope: ApprovalScope::Once,
        source: ApprovalDecisionSource::Human,
    };
    let automatic = ApprovalDecision::Approved {
        decided_at,
        decided_by: "policy".into(),
        scope: ApprovalScope::Once,
        source: ApprovalDecisionSource::Policy {
            rule: "fixture".into(),
        },
    };
    let events = [
        tool(),
        request(),
        resolution(denied),
        tool(),
        resolution(automatic),
        tool(),
        request(),
    ]
    .map(|payload| EventEnvelope::new(sid, bid, SpanKind::Tool, payload));
    store.append_events(&events).unwrap();

    let metrics = store.load_session_inspection_metrics(sid).unwrap();
    assert_eq!(metrics.approval_count, 3);
    assert_eq!(metrics.pending_approval_count, 1);

    let parent_event_id = events.last().map(|event| event.event_id);
    let copied = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        parent_branch_id: Some(bid),
        parent_event_id,
        is_default: false,
        ..branch
    };
    let fork = EventEnvelope::new(
        sid,
        copied.branch_id,
        SpanKind::Chain,
        EventPayload::BranchCreated {
            parent_branch_id: Some(bid),
            parent_event_id,
        },
    )
    .with_attribute(
        crate::SESSION_BT_FORK_WORKSPACE_ATTR,
        serde_json::json!({"project_root":"/tmp/copy","files":[]}),
    );
    store
        .fork_branch(&copied, fork, true, vec![], vec![])
        .unwrap();

    let metrics = store.load_session_inspection_metrics(sid).unwrap();
    assert_eq!(metrics.approval_count, 2);
    assert_eq!(metrics.pending_approval_count, 0);
}

#[test]
fn task_usage_keeps_each_generation_and_rejects_conflicting_attribution() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let mut store = SqliteSessionStore::open(tmp.path().join("usage.sqlite")).unwrap();
    let (session, branch) = sample_session();
    let (sid, bid, turn) = (session.session_id, branch.branch_id, TurnId::new());
    store.create_session(&session, &branch).unwrap();
    store
        .append_event(&turn_started_event(&session, &branch, turn))
        .unwrap();
    let url = "https://openrouter.ai/api/v1/chat/completions";
    let save = |store: &mut SqliteSessionStore, ordinal, value: serde_json::Value| {
        store
            .append_raw_chunk(
                sid,
                bid,
                Some(turn),
                Some(ordinal),
                None,
                "openrouter",
                "completion",
                &serde_json::to_vec(&value).unwrap(),
            )
            .unwrap();
    };
    for (ordinal, attempts) in [
        (
            1,
            vec![
                ("first", None),
                ("second", Some(("second", 0.021))),
                ("second", Some(("second", 0.021))),
            ],
        ),
        (2, vec![("from-header", Some(("different-body-id", 999.0)))]),
    ] {
        let request = EventEnvelope::new(
            sid,
            bid,
            SpanKind::Llm,
            EventPayload::CompletionRequested {
                llm_call_ordinal: ordinal,
                provider: "openrouter".into(),
                model: "test".into(),
                message_count: 1,
            },
        )
        .with_turn_id(turn);
        store.append_event(&request).unwrap();
        for (index, (id, frame)) in attempts.into_iter().enumerate() {
            let attempt = index + 1;
            save(
                &mut store,
                ordinal,
                json!({"kind":"http_request","version":1,"attempt":attempt,"method":"POST","url":url}),
            );
            save(
                &mut store,
                ordinal,
                json!({"kind":"http_response","version":1,"attempt":attempt,"status":200,"generation_id":id}),
            );
            if let Some((frame_id, cost)) = frame {
                let data = format!(
                    "data: {}\n\n",
                    json!({"id":frame_id,"choices":[],"usage":{"cost":cost}})
                );
                save(
                    &mut store,
                    ordinal,
                    json!({"kind":"http_response_bytes","version":1,"attempt":attempt,"offset":0,"bytes":data.into_bytes()}),
                );
            }
        }
        let finish = EventEnvelope::new(
            sid,
            bid,
            SpanKind::Llm,
            EventPayload::CompletionFinished {
                llm_call_ordinal: ordinal,
                provider: "openrouter".into(),
                model: "test".into(),
                serving_provider: None,
                usage: bt_core::TokenUsage::unavailable(),
                cost: None,
                finish_reason: "Stop".into(),
                latency_ms: 0,
            },
        )
        .with_turn_id(turn)
        .with_attribute(
            bt_core::oi_attrs::LLM_COST_TOTAL,
            json!(if ordinal == 1 { 0.021 } else { 999.0 }),
        );
        store.append_event(&finish).unwrap();
    }
    let reader = store.independent_reader().unwrap().unwrap();
    let (snapshot, old_cache) = reader.task_usage_snapshot(sid).unwrap();
    let usage = snapshot.total;
    assert_eq!(usage.calls, 2);
    assert_eq!(usage.cost.usd.to_string(), "0.021");
    assert_eq!((usage.cost.settled_calls, usage.cost.pending_calls), (1, 2));
    assert_eq!(store.exact_session_usage(sid).unwrap(), usage);
    let evidence = store.inspection_call_charges(sid).unwrap();
    assert_eq!(evidence[&(turn, 2)].reported_usd, None);
    save(
        &mut store,
        1,
        json!({"kind":"openrouter_generation_receipt","version":1,"attempt":1,
        "request_url":url,"generation_id":"first","total_cost":"0","body":r#"{"data":{"id":"first","total_cost":0}}"#}),
    );
    let updated = store.exact_session_usage(sid).unwrap();
    assert_eq!(updated.cost.usd, usage.cost.usd);
    assert_eq!(
        (updated.cost.settled_calls, updated.cost.pending_calls),
        (2, 1)
    );
    // A newer receipt may arrive while a dashboard is reading the old snapshot.
    // Saving that older report must preserve both newer cache entries.
    store.save_usage_cache(&old_cache).unwrap();
    let (fresh, misses) = reader.session_usage_snapshot(sid).unwrap();
    assert_eq!(fresh, updated);
    assert!(misses.is_empty());
    store
        .connection
        .execute("DELETE FROM session_usage_cache", [])
        .unwrap();
    let (reread, _) = reader.session_usage_snapshot(sid).unwrap();
    assert_eq!(reread, updated);
    let reception_is_current: bool = store.connection.query_row(
        "SELECT through_chunk=(SELECT max(chunk_id) FROM raw_chunks WHERE session_id=?1 AND llm_call_ordinal=1)
         FROM model_receipt_cache WHERE session_id=?1 AND ordinal=1",
        [sid.to_string()], |r| r.get(0),
    ).unwrap();
    assert!(reception_is_current);
}

#[test]
fn reprojection_repairs_cost_summary_without_mutating_events() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let event = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Llm,
        EventPayload::CompletionFinished {
            serving_provider: None,
            llm_call_ordinal: 1,
            provider: "openai-compatible".to_owned(),
            model: "newly-priced-model".to_owned(),
            usage: bt_core::TokenUsage {
                reported: Some(true),
                prompt_tokens: 100,
                completion_tokens: 50,
                total_tokens: 150,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
            },
            cost: None,
            finish_reason: "stop".to_owned(),
            latency_ms: 42,
        },
    );

    store.append_event(&event).expect("append event");
    let before = store
        .load_cost_summary(session.session_id)
        .expect("projection lookup")
        .expect("projection exists");
    assert_eq!(before.total_cost_usd, 0.0);
    assert_eq!(before.unpriced_completion_count, 1);

    let report = store
        .reproject_completion_costs(
            session.session_id,
            |provider: &str,
             model: &str,
             usage: &bt_core::TokenUsage,
             existing_cost: Option<&bt_core::CostBreakdown>|
             -> bt_core::Result<Option<bt_core::CostBreakdown>> {
                assert_eq!(provider, "openai-compatible");
                assert_eq!(model, "newly-priced-model");
                assert_eq!(usage.total_tokens, 150);
                assert!(existing_cost.is_none());
                Ok(Some(bt_core::CostBreakdown {
                    prompt_usd: 0.10,
                    completion_usd: 0.25,
                    total_usd: 0.35,
                    cache_read_usd: None,
                    cache_write_usd: None,
                    reasoning_usd: None,
                }))
            },
        )
        .expect("reproject costs");
    assert_eq!(report.events_scanned, 1);
    assert_eq!(report.completion_events_scanned, 1);
    assert_eq!(report.completion_costs_changed, 1);

    let after = store
        .load_cost_summary(session.session_id)
        .expect("projection lookup")
        .expect("projection exists");
    assert_eq!(after.prompt_tokens, 100);
    assert_eq!(after.completion_tokens, 50);
    assert_eq!(after.total_tokens, 150);
    assert_eq!(after.total_cost_usd, 0.35);
    assert_eq!(after.unpriced_completion_count, 0);

    let stored_events = store
        .load_all_events(session.session_id)
        .expect("load stored events");
    assert_eq!(stored_events.len(), 1);
    assert_eq!(stored_events[0].seq_id, Some(1));
    assert!(
        matches!(
            &stored_events[0].payload,
            EventPayload::CompletionFinished { cost: None, .. }
        ),
        "reprojection must not mutate the canonical event log"
    );
}

#[test]
fn budget_events_update_budget_projection() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let budget = BudgetConfig {
        max_wall_clock_seconds: Some(300),
        max_tokens: Some(25_000),
        max_turns: Some(8),
        max_cost_usd: Some(5.0),
    };
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetConfigured {
                budget: budget.clone(),
            },
        ))
        .expect("append budget configured");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetCheckpoint {
                tokens_used: 7_500,
                turns_used: 2,
                elapsed_seconds: 45,
                cost_used_usd: Some(1.25),
            },
        ))
        .expect("append budget checkpoint");

    let projection = store
        .load_session_budget(session.session_id)
        .expect("projection lookup")
        .expect("projection exists");
    assert_eq!(projection.budget, budget);
    assert_eq!(projection.tokens_used, 7_500);
    assert_eq!(projection.turns_used, 2);
    assert_eq!(projection.elapsed_seconds, 45);
    assert_eq!(projection.cost_used_usd, Some(1.25));

    let reconfigured_budget = BudgetConfig {
        max_turns: Some(12),
        ..budget
    };
    let mut reconfigured = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Session,
        EventPayload::BudgetConfigured {
            budget: reconfigured_budget.clone(),
        },
    );
    reconfigured.occurred_at = projection.updated_at + time::Duration::seconds(1);
    store
        .append_event(&reconfigured)
        .expect("append reconfigured budget");

    let reprojected = store
        .load_session_budget(session.session_id)
        .expect("reconfigured projection lookup")
        .expect("reconfigured projection exists");
    assert_eq!(reprojected.budget, reconfigured_budget);
    assert_eq!(reprojected.tokens_used, projection.tokens_used);
    assert_eq!(reprojected.turns_used, projection.turns_used);
    assert_eq!(reprojected.elapsed_seconds, projection.elapsed_seconds);
    assert_eq!(reprojected.cost_used_usd, projection.cost_used_usd);
    assert_eq!(reprojected.updated_at, reconfigured.occurred_at);
}

#[test]
fn fresh_cost_budget_starts_at_known_zero_without_cancelling() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let configuration = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Session,
        EventPayload::BudgetConfigured {
            budget: BudgetConfig {
                max_cost_usd: Some(5.0),
                ..BudgetConfig::default()
            },
        },
    );

    let committed = store
        .commit_budget_configuration(&configuration)
        .expect("configure cost budget");
    assert!(committed.cancellation.is_none());
    let projection = store
        .load_session_budget(session.session_id)
        .expect("budget lookup")
        .expect("budget projection");
    assert_eq!(projection.cost_used_usd, Some(0.0));
}

#[test]
fn turn_budget_reader_resolves_payload_ids_and_skips_unrelated_journal_bytes() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();

    let old = TurnId::new();
    let old_finish = turn_finished_event(&session, &branch, old);
    store.append_event(&old_finish).unwrap();

    let turn = TurnId::new();
    let mut start = turn_started_event(&session, &branch, turn);
    start.turn_id = None;
    store.append_event(&start).unwrap();
    let irrelevant =
        queued_message_event(&session, &branch, "leave this event unread").with_turn_id(turn);
    store.append_event(&irrelevant).unwrap();
    let mut finish = turn_finished_event(&session, &branch, turn);
    finish.turn_id = None;
    store.append_event(&finish).unwrap();

    let expected = store
        .load_all_events(session.session_id)
        .unwrap()
        .into_iter()
        .filter(|e| e.event_id == start.event_id || e.event_id == finish.event_id)
        .collect::<Vec<_>>();
    for id in [old_finish.event_id, irrelevant.event_id] {
        store
            .connection
            .execute(
                "UPDATE events SET event_json='{}' WHERE event_id=?1",
                [id.to_string()],
            )
            .unwrap();
    }
    assert_eq!(
        store.turn_budget_events(session.session_id, turn).unwrap(),
        expected
    );
    assert!(store.turn_budget_events(session.session_id, old).is_err());
}

#[test]
fn stale_budget_checkpoint_cannot_regress_durable_counters() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetConfigured {
                budget: BudgetConfig::default(),
            },
        ))
        .expect("configure budget");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::BudgetCheckpoint {
                tokens_used: 20,
                turns_used: 2,
                elapsed_seconds: 10,
                cost_used_usd: Some(1.0),
            },
        ))
        .expect("current checkpoint");
    let event_count = store
        .load_all_events(session.session_id)
        .expect("events")
        .len();

    let error = store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::BudgetCheckpoint {
                tokens_used: 10,
                turns_used: 1,
                elapsed_seconds: 5,
                cost_used_usd: Some(0.5),
            },
        ))
        .expect_err("stale checkpoint must fail");
    assert!(matches!(error, BelltowerError::InvalidState(_)));
    assert_eq!(
        store
            .load_all_events(session.session_id)
            .expect("events")
            .len(),
        event_count
    );
    let projection = store
        .load_session_budget(session.session_id)
        .expect("budget lookup")
        .expect("budget projection");
    assert_eq!(projection.tokens_used, 20);
    assert_eq!(projection.turns_used, 2);
    assert_eq!(projection.elapsed_seconds, 10);
    assert_eq!(projection.cost_used_usd, Some(1.0));
}

#[test]
fn budget_checkpoint_uses_current_limits_and_cancels_atomically() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetConfigured {
                budget: BudgetConfig {
                    max_tokens: Some(100),
                    ..BudgetConfig::default()
                },
            },
        ))
        .expect("initial budget");
    let turn_id = TurnId::new();
    let checkpoint = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::BudgetCheckpoint {
            tokens_used: 10,
            turns_used: 1,
            elapsed_seconds: 1,
            cost_used_usd: None,
        },
    )
    .with_turn_id(turn_id);

    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetConfigured {
                budget: BudgetConfig {
                    max_tokens: Some(5),
                    ..BudgetConfig::default()
                },
            },
        ))
        .expect("lower budget before checkpoint commit");
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start owning turn");
    let cancellation = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::SessionCancelled {
            reason: "budget_exhausted".to_owned(),
        },
    );
    let committed = store
        .commit_budget_checkpoint(&checkpoint, &cancellation)
        .expect("commit checkpoint");

    assert!(committed.exhausted);
    assert!(committed.cancellation_seq_id.is_some());
    let projection = store
        .load_session_budget(session.session_id)
        .expect("load budget")
        .expect("budget exists");
    assert_eq!(projection.budget.max_tokens, Some(5));
    assert_eq!(projection.tokens_used, 10);
    assert!(
        store
            .load_session_control(session.session_id)
            .expect("load control")
            .is_some_and(|control| control.cancel_requested)
    );
}

#[test]
fn budget_terminal_transition_commits_checkpoint_cancel_and_finish_in_order() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetConfigured {
                budget: BudgetConfig {
                    max_turns: Some(1),
                    ..BudgetConfig::default()
                },
            },
        ))
        .expect("configure budget");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start turn");
    let checkpoint = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::BudgetCheckpoint {
            tokens_used: 20,
            turns_used: 1,
            elapsed_seconds: 2,
            cost_used_usd: Some(0.0),
        },
    )
    .with_turn_id(turn_id);
    let cancellation = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::SessionCancelled {
            reason: "budget_exhausted".to_owned(),
        },
    );
    let finish = turn_finished_event(&session, &branch, turn_id);

    let committed = store
        .commit_budget_terminal_transition(&checkpoint, &cancellation, &[finish])
        .expect("commit terminal transition");

    let cancellation_seq_id = committed
        .cancellation_seq_id
        .expect("budget cancellation must be committed");
    assert!(committed.checkpoint_seq_id < cancellation_seq_id);
    assert_eq!(committed.terminal.seq_ids.len(), 1);
    assert!(cancellation_seq_id < committed.terminal.seq_ids[0]);
    assert_eq!(
        store
            .load_session_inspection_metrics(session.session_id)
            .expect("metrics")
            .active_turn_count,
        0
    );
    let events = store
        .load_all_events(session.session_id)
        .expect("load events");
    let terminal_kinds = events
        .iter()
        .rev()
        .take(3)
        .map(|event| event.kind().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        terminal_kinds,
        vec![
            "turn.finished".to_owned(),
            "session.cancelled".to_owned(),
            "budget.checkpoint".to_owned(),
        ]
    );

    let event_count = events.len();
    let duplicate_finish = turn_finished_event(&session, &branch, turn_id);
    let error = store
        .commit_budget_terminal_transition(&checkpoint, &cancellation, &[duplicate_finish])
        .expect_err("finished turn cannot commit a second terminal transition");
    assert!(error.to_string().contains("does not own the active turn"));
    assert_eq!(
        store
            .load_all_events(session.session_id)
            .expect("load events after rejected duplicate")
            .len(),
        event_count
    );

    let stale_checkpoint_error = store
        .commit_budget_checkpoint(&checkpoint, &cancellation)
        .expect_err("finished turn cannot commit a later budget checkpoint");
    assert!(
        stale_checkpoint_error
            .to_string()
            .contains("does not own the active turn")
    );
    assert_eq!(
        store
            .load_all_events(session.session_id)
            .expect("load events after rejected checkpoint")
            .len(),
        event_count
    );
}

#[test]
fn unbudgeted_terminal_transition_requires_the_exact_active_turn() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start turn");
    let active_event = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Tool,
        EventPayload::ToolOperationRecorded {
            call_id: ToolCallId::new("call-active-owner"),
            tool_name: "read".to_owned(),
            operation: ToolOperationContext::default(),
        },
    )
    .with_turn_id(turn_id);
    store
        .commit_active_turn_events(
            session.session_id,
            branch.branch_id,
            turn_id,
            std::slice::from_ref(&active_event),
        )
        .expect("active owner can append turn evidence");
    let finish = turn_finished_event(&session, &branch, turn_id);

    let committed = store
        .commit_turn_terminal_transition(session.session_id, branch.branch_id, turn_id, &[finish])
        .expect("commit terminal transition");
    assert_eq!(committed.seq_ids.len(), 1);

    let duplicate_finish = turn_finished_event(&session, &branch, turn_id);
    let error = store
        .commit_turn_terminal_transition(
            session.session_id,
            branch.branch_id,
            turn_id,
            &[duplicate_finish],
        )
        .expect_err("finished turn cannot commit a second terminal transition");
    assert!(error.to_string().contains("does not own the active turn"));

    let event_count = store
        .load_all_events(session.session_id)
        .expect("load events before stale active append")
        .len();
    let stale_event = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Tool,
        EventPayload::ToolOperationRecorded {
            call_id: ToolCallId::new("call-stale-owner"),
            tool_name: "shell".to_owned(),
            operation: ToolOperationContext::default(),
        },
    )
    .with_turn_id(turn_id);
    let error = store
        .commit_active_turn_events(
            session.session_id,
            branch.branch_id,
            turn_id,
            &[stale_event],
        )
        .expect_err("finished turn cannot append more active evidence");
    assert!(error.to_string().contains("does not own the active turn"));
    assert_eq!(
        store
            .load_all_events(session.session_id)
            .expect("load events after stale active append")
            .len(),
        event_count
    );
}

#[test]
fn budget_configuration_is_an_idle_boundary_and_cancels_if_already_exhausted() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start turn");
    let configuration = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::BudgetConfigured {
            budget: BudgetConfig {
                max_turns: Some(0),
                ..BudgetConfig::default()
            },
        },
    );

    let error = store
        .commit_budget_configuration(&configuration)
        .expect_err("active budget change must fail");
    assert!(matches!(error, BelltowerError::InvalidState(_)));
    assert!(
        store
            .load_session_budget(session.session_id)
            .expect("budget lookup")
            .is_none()
    );

    store
        .append_event(&turn_finished_event(&session, &branch, turn_id))
        .expect("finish turn");
    let committed = store
        .commit_budget_configuration(&configuration)
        .expect("idle budget configuration");
    assert!(committed.cancellation.is_some());
    assert!(
        store
            .load_session_control(session.session_id)
            .expect("control lookup")
            .is_some_and(|control| control.cancel_requested)
    );
}

#[test]
fn fork_rolls_back_creation_and_summary_if_activation_cannot_commit() {
    let file = NamedTempFile::new().unwrap();
    let mut store = SqliteSessionStore::open(file.path()).unwrap();
    let (session, root) = sample_session();
    let id = session.session_id;
    store.create_session(&session, &root).unwrap();
    let branch = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        parent_branch_id: Some(root.branch_id),
        summary: Some("handoff".into()),
        is_default: false,
        ..root.clone()
    };
    let created = EventEnvelope::new(
        id,
        branch.branch_id,
        SpanKind::Chain,
        EventPayload::BranchCreated {
            parent_branch_id: branch.parent_branch_id,
            parent_event_id: None,
        },
    );
    store.connection.execute_batch("CREATE TEMP TRIGGER reject_activation BEFORE INSERT ON events
           WHEN NEW.event_kind = 'branch.activated' BEGIN SELECT RAISE(ABORT, 'activation failed'); END;").unwrap();
    let fork = |store: &mut SqliteSessionStore| {
        store.fork_branch(
            &branch,
            created.clone(),
            true,
            vec!["input.csv".into()],
            vec![],
        )
    };
    assert!(
        fork(&mut store)
            .unwrap_err()
            .to_string()
            .contains("activation failed")
    );
    assert!(store.load_branch(id, branch.branch_id).unwrap().is_none());
    assert!(
        store
            .load_branch(id, root.branch_id)
            .unwrap()
            .unwrap()
            .is_default
    );
    assert!(store.load_all_events(id).unwrap().is_empty());
    drop(store);
    let mut store = SqliteSessionStore::open(file.path()).unwrap();
    fork(&mut store).unwrap();
    drop(store);
    let store = SqliteSessionStore::open(file.path()).unwrap();
    let events = store.load_all_events(id).unwrap();
    assert!(
        matches!(&events[1].payload, EventPayload::BranchSummarized {files_read, ..} if files_read == &["input.csv"])
    );
    assert_eq!(
        events.iter().map(|e| e.payload.kind()).collect::<Vec<_>>(),
        ["branch.created", "branch.summarized", "branch.activated"]
    );
    let actual = store.load_branch(id, branch.branch_id).unwrap().unwrap();
    assert!(actual.is_default);
    assert_eq!(actual.head_event_id, Some(events[2].event_id));
}

#[test]
fn exhausted_budget_configuration_records_its_reason_after_operator_cancel() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionCancelled {
                reason: "operator_request".to_owned(),
            },
        ))
        .expect("record operator cancellation");
    let configuration = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::BudgetConfigured {
            budget: BudgetConfig {
                max_turns: Some(0),
                ..BudgetConfig::default()
            },
        },
    );

    let committed = store
        .commit_budget_configuration(&configuration)
        .expect("configure exhausted budget");
    assert!(committed.cancellation.is_some());
    let cancellation_reasons = store
        .load_all_events(session.session_id)
        .expect("load events")
        .into_iter()
        .filter_map(|event| match event.payload {
            EventPayload::SessionCancelled { reason } => Some(reason),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        cancellation_reasons,
        vec!["operator_request".to_owned(), "budget_exhausted".to_owned()]
    );
    let raised = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::BudgetConfigured {
            budget: BudgetConfig {
                max_turns: Some(2),
                ..Default::default()
            },
        },
    );
    let renewed = store.commit_budget_configuration(&raised).unwrap();
    assert!(renewed.cancellation.is_none() && renewed.cleared.is_empty());
    assert!(
        store
            .load_session_control(session.session_id)
            .unwrap()
            .unwrap()
            .cancel_requested
    );
}

#[test]
fn budget_reprojection_restores_projection_without_mutating_events() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let budget = BudgetConfig {
        max_wall_clock_seconds: Some(120),
        max_tokens: Some(10_000),
        max_turns: Some(4),
        max_cost_usd: Some(2.0),
    };
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetConfigured {
                budget: budget.clone(),
            },
        ))
        .expect("append budget configured");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::BudgetCheckpoint {
                tokens_used: 4_000,
                turns_used: 1,
                elapsed_seconds: 30,
                cost_used_usd: Some(0.75),
            },
        ))
        .expect("append budget checkpoint");

    store
        .connection
        .execute(
            "DELETE FROM session_budget_projection WHERE session_id = ?1",
            rusqlite::params![session.session_id.to_string()],
        )
        .expect("delete budget projection");
    assert!(
        store
            .load_session_budget(session.session_id)
            .expect("load deleted projection")
            .is_none()
    );

    store
        .reproject_session_budget(session.session_id)
        .expect("reproject budget");

    let projection = store
        .load_session_budget(session.session_id)
        .expect("projection lookup")
        .expect("projection exists");
    assert_eq!(projection.budget, budget);
    assert_eq!(projection.tokens_used, 4_000);
    assert_eq!(projection.turns_used, 1);
    assert_eq!(projection.elapsed_seconds, 30);
    assert_eq!(projection.cost_used_usd, Some(0.75));

    let stored_events = store
        .load_all_events(session.session_id)
        .expect("load stored events");
    assert_eq!(stored_events.len(), 2);
    assert!(matches!(
        &stored_events[0].payload,
        EventPayload::BudgetConfigured { .. }
    ));
    assert!(matches!(
        &stored_events[1].payload,
        EventPayload::BudgetCheckpoint { .. }
    ));
}

#[test]
fn raw_chunk_round_trip_works() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start raw-chunk turn");
    let chunk_id = store
        .append_raw_chunk(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            None,
            None,
            "openai-compatible",
            "completion",
            b"{\"hello\":\"world\"}",
        )
        .expect("append raw chunk");
    store
        .append_event(&turn_finished_event(&session, &branch, turn_id))
        .expect("finish raw-chunk turn");
    assert_eq!(chunk_id, 1);

    let chunks = store
        .load_raw_chunks(session.session_id, 10)
        .expect("load raw chunks");
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].branch_id, Some(branch.branch_id));
    assert!(chunks[0].turn_id.is_some());
    assert_eq!(chunks[0].provider, "openai-compatible");
    assert_eq!(chunks[0].stream_name, "completion");
    assert_eq!(chunks[0].content, b"{\"hello\":\"world\"}");
}

#[test]
fn raw_chunk_pages_scope_to_branch_and_turn() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let turn_a = TurnId::new();
    let turn_b = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_a))
        .expect("start turn a");

    for (content, ordinal) in [
        (b"one".as_slice(), Some(1_u32)),
        (b"two".as_slice(), Some(1_u32)),
        (b"three".as_slice(), Some(2_u32)),
    ] {
        store
            .append_raw_chunk(
                session.session_id,
                branch.branch_id,
                Some(turn_a),
                ordinal,
                None,
                "openai-compatible",
                "completion",
                content,
            )
            .expect("append turn-a raw chunk");
    }
    store
        .append_event(&turn_finished_event(&session, &branch, turn_a))
        .expect("finish turn a");
    store
        .append_event(&turn_started_event(&session, &branch, turn_b))
        .expect("start turn b");
    store
        .append_raw_chunk(
            session.session_id,
            branch.branch_id,
            Some(turn_b),
            None,
            None,
            "openai-compatible",
            "completion",
            b"other-turn",
        )
        .expect("append turn-b raw chunk");
    store
        .append_event(&turn_finished_event(&session, &branch, turn_b))
        .expect("finish turn b");

    let latest = store
        .load_turn_raw_chunks_page(session.session_id, branch.branch_id, turn_a, None, None, 2)
        .expect("latest turn-a page");
    assert!(latest.has_more_before);
    assert_eq!(latest.items.len(), 2);
    assert_eq!(latest.items[0].content, b"two");
    assert_eq!(latest.items[1].content, b"three");

    let older = store
        .load_turn_raw_chunks_page(
            session.session_id,
            branch.branch_id,
            turn_a,
            None,
            latest.oldest_chunk_id,
            10,
        )
        .expect("older turn-a page");
    assert!(!older.has_more_before);
    assert_eq!(older.items.len(), 1);
    assert_eq!(older.items[0].content, b"one");

    let second_call_only = store
        .load_turn_raw_chunks_page(
            session.session_id,
            branch.branch_id,
            turn_a,
            Some(2),
            None,
            10,
        )
        .expect("second llm call page");
    assert!(!second_call_only.has_more_before);
    assert_eq!(second_call_only.items.len(), 1);
    assert_eq!(second_call_only.items[0].content, b"three");
    assert_eq!(second_call_only.items[0].llm_call_ordinal, Some(2));
}

#[test]
fn export_legacy_bundle_contains_session_branches_messages_events_and_raw_chunks() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "hello bundle"),
            },
        ))
        .expect("append event");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start legacy raw-chunk turn");
    store
        .append_raw_chunk(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            None,
            None,
            "openai-compatible",
            "completion",
            b"chunk-bytes",
        )
        .expect("append raw chunk");
    store
        .append_event(&turn_finished_event(&session, &branch, turn_id))
        .expect("finish legacy raw-chunk turn");

    let bundle = store
        .export_legacy_bundle(session.session_id)
        .expect("export legacy bundle");
    assert_eq!(
        bundle.schema_version,
        LEGACY_SESSION_EXPORT_BUNDLE_SCHEMA_VERSION
    );
    assert_eq!(bundle.session.session_id, session.session_id);
    assert_eq!(bundle.branches.len(), 1);
    assert_eq!(bundle.message_branch_id, Some(branch.branch_id));
    assert_eq!(bundle.messages.len(), 1);
    assert_eq!(bundle.events.len(), 3);
    assert_eq!(bundle.raw_chunks.len(), 1);
}

#[test]
fn lightweight_exports_read_only_their_projection_in_a_stable_snapshot() {
    let file = NamedTempFile::new().unwrap();
    let mut writer = SqliteSessionStore::open(file.path()).unwrap();
    let (session, branch) = sample_session();
    let id = session.session_id;
    writer.create_session(&session, &branch).unwrap();
    let message = |branch_id, text| {
        EventEnvelope::new(
            id,
            branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, text),
            },
        )
    };
    writer
        .append_event(&message(branch.branch_id, "default"))
        .unwrap();
    let sibling = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        is_default: false,
        ..branch.clone()
    };
    writer.create_branch(&sibling).unwrap();
    writer
        .append_event(&message(sibling.branch_id, "sibling"))
        .unwrap();
    writer
        .append_raw_chunk(
            id,
            branch.branch_id,
            None,
            None,
            None,
            "fixture",
            "completion",
            b"evidence",
        )
        .unwrap();

    let reader = writer.independent_reader().unwrap().unwrap();
    let bundle = reader.export_legacy_bundle(id).unwrap();
    assert_eq!(bundle.messages.len(), 1);
    assert_eq!(bundle.events.len(), 2);
    assert_eq!(bundle.raw_chunks.len(), 1);
    let (record, snapshot) = reader
        .read_export_snapshot(id, || {
            writer.append_event(&message(branch.branch_id, "newly committed"))?;
            reader.load_all_events(id)
        })
        .unwrap();
    assert_eq!(record, bundle.session);
    assert_eq!(snapshot, bundle.events);
    let (record, events) = reader.export_event_snapshot(id).unwrap();
    let (_, transcript) = reader.export_transcript_snapshot(id).unwrap();
    let current = writer.export_legacy_bundle(id).unwrap();
    assert_eq!(
        (record, events),
        (current.session.clone(), current.events.clone())
    );
    assert_eq!(transcript, current.messages);
    assert_eq!(current.events.len(), 3);
    assert_eq!(current.messages.len(), 2);

    // Poison the raw payload projection. Export readers must still produce
    // their same views even though the full bundle cannot read this chunk.
    writer
        .connection
        .execute(
            "UPDATE raw_chunks SET received_at = 'invalid timestamp' WHERE session_id = ?1",
            [id.to_string()],
        )
        .unwrap();
    assert!(reader.export_legacy_bundle(id).is_err());
    assert_eq!(
        reader.export_event_snapshot(id).unwrap(),
        (current.session.clone(), current.events)
    );
    assert_eq!(
        reader.export_transcript_snapshot(id).unwrap(),
        (current.session, transcript)
    );
}

#[test]
fn portable_bundle_round_trips_completion_chunk_with_null_raw_chunk_index() {
    // serde serializes raw_chunk_index: None as an explicit JSON null; the
    // exporter must treat that as "no raw chunk linkage", not a malformed
    // record (real sessions were unexportable before this fix).
    let file = NamedTempFile::new().expect("tempfile");
    let mut store = SqliteSessionStore::open(file.path()).expect("open store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start turn");
    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Llm,
                EventPayload::CompletionChunk {
                    llm_call_ordinal: Some(1),
                    deltas: Vec::new(),
                    raw_chunk_index: None,
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append rawless completion chunk");
    store
        .append_event(&turn_finished_event(&session, &branch, turn_id))
        .expect("finish turn");
    drop(store);

    let reopened = SqliteSessionStore::open(file.path()).expect("reopen store");
    let bundle_dir = tempdir().expect("bundle dir");
    reopened
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export must tolerate null raw_chunk_index");

    let report = validate_session_bundle_directory(bundle_dir.path()).expect("validate bundle");
    assert_eq!(report.session_id, session.session_id);
    assert_eq!(report.raw_chunk_reference_count, 0);
    assert_eq!(report.raw_chunk_content_count, 0);

    let import_file = NamedTempFile::new().expect("import tempfile");
    let mut import_store = SqliteSessionStore::open(import_file.path()).expect("import store");
    import_store
        .import_session_bundle_directory(bundle_dir.path())
        .expect("import round-trip");
    let imported_events = import_store
        .load_all_events(session.session_id)
        .expect("imported events");
    assert!(imported_events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::CompletionChunk {
            raw_chunk_index: None,
            ..
        }
    )));
}

#[test]
fn exported_picker_retention_follows_the_selected_revision() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let disclosure = serde_json::json!({
        "kind": "safety_retention", "source_url": "https://example.test/catalog",
        "checked_at": "2026-12-07T10:00:00Z"
    });
    let select = |store: &mut SqliteSessionStore, tag, picker_retention| {
        store
            .commit_session_settings_update(
                session.session_id,
                branch.branch_id,
                Some(ConnectionId::new("openrouter")),
                Some(Some("model".into())),
                None,
                bt_core::SessionRouteSelection {
                    expected_settings_revision: None,
                    provider_endpoint: tag,
                    picker_retention,
                },
            )
            .unwrap()
    };
    let legacy = select(&mut store, None, None);
    let pinned = select(
        &mut store,
        Some("p/regional".into()),
        Some(serde_json::from_value(disclosure.clone()).unwrap()),
    );
    let automatic = select(
        &mut store,
        None,
        Some(bt_core::PickerRetention::Uncatalogued(
            bt_core::PickerRetentionStatus::DependsOnRoute {},
        )),
    );

    let turn_id = TurnId::new();
    let turn = turn_started_event_with_source_and_revision(
        &session,
        &branch,
        turn_id,
        TurnStartSource::QueuedFollowUp,
        pinned.session.settings_revision_id,
    );
    store.append_event(&turn).unwrap();
    let completion = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Llm,
        EventPayload::CompletionFinished {
            llm_call_ordinal: 1,
            serving_provider: Some("Reported Service".into()),
            provider: "openrouter".into(),
            model: "model".into(),
            usage: TokenUsage::unavailable(),
            cost: None,
            finish_reason: "Stop".into(),
            latency_ms: 1,
        },
    )
    .with_turn_id(turn_id);
    store.append_event(&completion).unwrap();
    store
        .append_event(&turn_finished_event(&session, &branch, turn_id))
        .unwrap();

    let bundle_dir = tempdir().unwrap();
    store
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .unwrap();
    let mut restored = SqliteSessionStore::open_in_memory().unwrap();
    restored
        .import_session_bundle_directory(bundle_dir.path())
        .unwrap();
    let events = restored.load_all_events(session.session_id).unwrap();
    let event = |id| events.iter().find(|e| e.event_id == id).unwrap();
    let key = bt_core::PICKER_RETENTION_ATTRIBUTE;
    assert!(!event(legacy.event.event_id).attributes.contains_key(key));
    assert_eq!(event(pinned.event.event_id).attributes[key], disclosure);
    assert_eq!(event(pinned.event.event_id).branch_id, branch.branch_id);
    assert_eq!(
        event(automatic.event.event_id).attributes[key],
        serde_json::json!({"kind":"depends_on_route"})
    );
    assert!(
        matches!(&event(turn.event_id).payload, EventPayload::TurnStarted { settings_revision_id, .. }
        if *settings_revision_id == pinned.session.settings_revision_id)
    );
    assert_eq!(event(completion.event_id).payload, completion.payload);
    assert!(!event(completion.event_id).attributes.contains_key(key));
}

#[test]
fn portable_session_bundle_exports_and_validates_offline() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();

    let report = validate_session_bundle_directory(bundle_dir.path()).expect("validate bundle");
    assert_eq!(report.session_id, session_id);
    assert_eq!(report.event_count, 4);
    assert_eq!(report.raw_chunk_reference_count, 1);
    assert_eq!(report.raw_chunk_content_count, 1);
    assert_eq!(report.content_count, 1);

    let manifest_path = bundle_dir.path().join("manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    assert_eq!(manifest["session"]["session_id"], session_id.to_string());
    assert_eq!(manifest["schema_version"], 1);
    assert_eq!(manifest["redaction"], "none");

    let events =
        fs::read_to_string(bundle_dir.path().join(SESSION_BT_EVENTS)).expect("events jsonl");
    let event_lines = events.lines().collect::<Vec<_>>();
    let first_event: serde_json::Value =
        serde_json::from_str(event_lines.first().expect("first event")).expect("event json");
    assert!(first_event["event"].get("seq_id").is_none());
    let chunk_event: serde_json::Value = event_lines
        .iter()
        .map(|line| serde_json::from_str(line).expect("event json"))
        .find(|event: &serde_json::Value| event["event_kind"] == "completion.chunk")
        .expect("chunk event");
    let chunk_payload = &chunk_event["event"]["payload"]["CompletionChunk"];
    assert!(chunk_payload.get("raw_chunk_index").is_none());
    assert!(
        chunk_payload["raw_chunk_content_ref"]
            .as_str()
            .expect("raw content ref")
            .starts_with("sha256:")
    );
}

#[test]
fn portable_session_bundle_preserves_semantic_nested_locality_keys() {
    let mut source = SqliteSessionStore::open_in_memory().expect("source store");
    let (session, branch) = sample_session();
    source
        .create_session(&session, &branch)
        .expect("create session");
    let arguments = serde_json::json!({
        "source_seq_id": 11,
        "chunk_index": 12,
        "raw_chunk_index": 13,
        "raw_chunk_content_ref": "semantic-tool-value",
        "nested": {
            "context_boundary_seq_id": 14,
            "first_kept_seq_id": 15,
            "requested_seq_id": 16,
            "completed_seq_id": 17
        }
    });
    source
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolCallRequested {
                    call_id: ToolCallId::new("semantic-locality-call"),
                    tool_name: "semantic_locality_keys".to_owned(),
                    arguments: arguments.clone(),
                },
            )
            .with_attribute("semantic.locality", arguments.clone()),
        )
        .expect("append tool call");

    let bundle_dir = tempdir().expect("bundle dir");
    source
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export bundle");
    let validation = validate_session_bundle_directory(bundle_dir.path()).expect("validate bundle");
    assert_eq!(validation.raw_chunk_reference_count, 0);
    assert_eq!(validation.raw_chunk_content_count, 0);

    let record = fs::read_to_string(bundle_dir.path().join(SESSION_BT_EVENTS))
        .expect("events jsonl")
        .lines()
        .next()
        .map(|line| serde_json::from_str::<SessionBundleEventRecord>(line).expect("event record"))
        .expect("tool event");
    let PortableEventPayload::ToolCallRequested {
        arguments: portable_arguments,
        ..
    } = &record.event.payload
    else {
        panic!("expected portable tool call");
    };
    assert_eq!(portable_arguments, &arguments);
    assert_eq!(record.event.attributes["semantic.locality"], arguments);

    let mut imported = SqliteSessionStore::open_in_memory().expect("import store");
    imported
        .import_session_bundle_directory(bundle_dir.path())
        .expect("import bundle");
    let imported_event = imported
        .load_all_events(session.session_id)
        .expect("imported events")
        .into_iter()
        .next()
        .expect("imported tool event");
    let EventPayload::ToolCallRequested {
        arguments: imported_arguments,
        ..
    } = imported_event.payload
    else {
        panic!("expected imported tool call");
    };
    assert_eq!(imported_arguments, arguments);
    assert_eq!(imported_event.attributes["semantic.locality"], arguments);
}

#[test]
fn portable_session_bundle_import_round_trips_canonical_evidence() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();
    let original_event_hashes = bundle_event_hashes(bundle_dir.path());
    let manifest_path = bundle_dir.path().join(SESSION_BT_MANIFEST);
    let mut manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest.producer.version = "0.0.42".to_owned();
    let original_manifest = serde_json::to_vec_pretty(&manifest).unwrap();
    fs::write(&manifest_path, &original_manifest).unwrap();

    let mut imported = SqliteSessionStore::open_in_memory().expect("import store");
    let report = imported
        .import_session_bundle_directory(bundle_dir.path())
        .expect("import portable bundle");
    assert_eq!(report.session_id, session_id);
    assert_eq!(report.branch_count, 1);
    assert_eq!(report.event_count, 4);
    assert_eq!(report.raw_chunk_reference_count, 1);
    assert_eq!(report.raw_chunk_content_count, 1);

    let loaded_session = imported
        .load_session(session_id)
        .expect("load imported session")
        .expect("imported session");
    assert_eq!(loaded_session.session_id, session_id);
    assert_eq!(loaded_session.project_root, "/tmp/project");
    assert_eq!(
        imported.load_branches(session_id).expect("branches").len(),
        1
    );
    assert_eq!(
        imported.load_all_events(session_id).expect("events").len(),
        4
    );
    assert_eq!(
        imported
            .load_all_raw_chunks(session_id)
            .expect("raw chunks")
            .len(),
        1
    );

    let reexported_dir = tempdir().expect("reexport dir");
    imported
        .export_session_bundle_directory(session_id, reexported_dir.path())
        .expect("reexport portable bundle");
    validate_session_bundle_directory(reexported_dir.path()).expect("validate reexported bundle");
    assert_eq!(
        bundle_event_hashes(reexported_dir.path()),
        original_event_hashes
    );
    assert_eq!(
        fs::read(reexported_dir.path().join(SESSION_BT_MANIFEST)).unwrap(),
        original_manifest
    );

    imported
        .append_event(&EventEnvelope::new(
            session_id,
            manifest.branches[0].branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "Continue"),
            },
        ))
        .unwrap();
    let updated = tempdir().unwrap();
    let manifest = imported
        .export_session_bundle_directory(session_id, updated.path())
        .unwrap();
    assert_eq!(manifest.producer.version, env!("CARGO_PKG_VERSION"));
}

#[test]
fn portable_session_bundles_round_trip_related_session_mailboxes() {
    let file = NamedTempFile::new().expect("tempfile");
    let mut source = SqliteSessionStore::open(file.path()).expect("source store");
    let (parent, parent_branch) = sample_session();
    source
        .create_session(&parent, &parent_branch)
        .expect("create parent");
    let (child, child_branch) = child_session(&parent, &parent_branch);
    source
        .create_session(&child, &child_branch)
        .expect("create child");

    let message_id = RelatedSessionMessageId::new();
    let (sent, received) = related_message_events(
        &parent,
        &parent_branch,
        &child,
        &child_branch,
        message_id,
        "try the alternate model",
        RelatedSessionDeliveryMode::Wake,
    );
    source
        .commit_related_session_message(&sent, &received)
        .expect("commit related message");
    let turn_id = TurnId::new();
    let claim_events = vec![
        EventEnvelope::new(
            child.session_id,
            child_branch.branch_id,
            SpanKind::Chain,
            EventPayload::RelatedSessionMessageResolved {
                message_id,
                status: RelatedSessionMessageStatus::Claimed,
                resulting_turn_id: Some(turn_id),
                reason: Some("claimed before export".to_owned()),
            },
        ),
        turn_started_event_with_source(
            &child,
            &child_branch,
            turn_id,
            TurnStartSource::RelatedSessionMessage,
        ),
    ];
    assert!(matches!(
        source
            .claim_related_message_continuation(
                child.session_id,
                message_id,
                child.settings_revision_id,
                &claim_events,
            )
            .expect("claim related message"),
        ContinuationClaim::Claimed { .. }
    ));
    let (reply_message_id, reply_sent, reply_received) = related_reply_events(
        &child,
        &child_branch,
        &parent,
        &parent_branch,
        turn_id,
        message_id,
        RelatedSessionMessageKind::Result,
        "alternate model completed",
    );
    let settlement_event = EventEnvelope::new(
        child.session_id,
        child_branch.branch_id,
        SpanKind::Chain,
        EventPayload::RelatedSessionMessageSettled {
            message_id,
            reply_message_id,
            reply_kind: RelatedSessionMessageKind::Result,
            settling_turn_id: turn_id,
        },
    )
    .with_turn_id(turn_id);
    source
        .settle_related_session_message(message_id, &reply_sent, &reply_received, &settlement_event)
        .expect("settle related message before export");

    let parent_bundle = tempdir().expect("parent bundle");
    let child_bundle = tempdir().expect("child bundle");
    source
        .export_session_bundle_directory(parent.session_id, parent_bundle.path())
        .expect("export parent bundle");
    source
        .export_session_bundle_directory(child.session_id, child_bundle.path())
        .expect("export child bundle");

    let parent_events =
        fs::read_to_string(parent_bundle.path().join(SESSION_BT_EVENTS)).expect("parent events");
    let child_events =
        fs::read_to_string(child_bundle.path().join(SESSION_BT_EVENTS)).expect("child events");
    assert!(parent_events.contains("session.related_message.recorded"));
    assert!(!parent_events.contains("session.related_message.settled"));
    assert!(child_events.contains("session.related_message.recorded"));
    assert!(child_events.contains("session.related_message.settled"));

    let mut imported = SqliteSessionStore::open_in_memory().expect("import store");
    imported
        .import_session_bundle_directory(child_bundle.path())
        .expect("import child bundle");
    imported
        .import_session_bundle_directory(parent_bundle.path())
        .expect("import parent bundle after child bundle");

    let parent_messages = imported
        .load_related_session_messages(parent.session_id)
        .expect("parent mailbox");
    let child_messages = imported
        .load_related_session_messages(child.session_id)
        .expect("child mailbox");
    assert_eq!(parent_messages.len(), 2);
    assert_eq!(child_messages.len(), 2);
    let parent_obligation = parent_messages
        .iter()
        .find(|record| record.message.message_id == message_id)
        .expect("parent obligation");
    let child_obligation = child_messages
        .iter()
        .find(|record| record.message.message_id == message_id)
        .expect("child obligation");
    assert_eq!(
        parent_obligation.direction,
        RelatedSessionMessageDirection::Sent
    );
    assert_eq!(
        child_obligation.direction,
        RelatedSessionMessageDirection::Received
    );
    assert_eq!(
        parent_obligation.status,
        RelatedSessionMessageStatus::Claimed
    );
    assert_eq!(
        child_obligation.status,
        RelatedSessionMessageStatus::Claimed
    );
    assert_eq!(parent_obligation.resulting_turn_id, Some(turn_id));
    assert_eq!(child_obligation.resulting_turn_id, Some(turn_id));
    assert!(parent_obligation.settlement.is_none());
    let settlement = child_obligation
        .settlement
        .as_ref()
        .expect("portable settlement projection");
    assert_eq!(settlement.reply_message_id, reply_message_id);
    assert_eq!(settlement.reply_kind, RelatedSessionMessageKind::Result);
    assert_eq!(settlement.settling_turn_id, turn_id);
    assert!(parent_messages.iter().any(|record| {
        record.direction == RelatedSessionMessageDirection::Received
            && record.message.message_id == reply_message_id
            && record.message.in_reply_to == Some(message_id)
    }));
    assert!(child_messages.iter().any(|record| {
        record.direction == RelatedSessionMessageDirection::Sent
            && record.message.message_id == reply_message_id
            && record.message.in_reply_to == Some(message_id)
    }));
}

#[test]
fn portable_session_bundle_import_rejects_existing_session() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    store
        .import_session_bundle_directory(bundle_dir.path())
        .expect("first import");

    let error = store
        .import_session_bundle_directory(bundle_dir.path())
        .expect_err("duplicate import rejected");
    assert!(
        error
            .to_string()
            .contains(&format!("session {session_id} already exists"))
    );
}

#[test]
fn portable_session_bundle_validation_rejects_untracked_bundle_files() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    fs::write(bundle_dir.path().join("extra.json"), "{}\n").expect("write untracked file");

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    let message = error.to_string();
    assert!(
        message.contains("bundle contains untracked file extra.json"),
        "{message}"
    );
}

#[test]
fn portable_session_bundle_rejects_malformed_event_before_import() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();
    let events_path = bundle_dir.path().join(SESSION_BT_EVENTS);
    let mut event_records = fs::read_to_string(&events_path)
        .expect("events jsonl")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("event record"))
        .collect::<Vec<_>>();
    let completion = event_records
        .iter_mut()
        .find(|record| record["event_kind"] == "completion.chunk")
        .expect("completion chunk event");
    completion["event"]["payload"]["CompletionChunk"]
        .as_object_mut()
        .expect("completion chunk payload")
        .remove("deltas");
    let event_lines = event_records
        .iter()
        .map(|record| serde_json::to_string(record).expect("event record json"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&events_path, format!("{event_lines}\n")).expect("write events");
    refresh_bundle_checksum_for_path(bundle_dir.path(), SESSION_BT_EVENTS);

    let validation_error =
        validate_session_bundle_directory(bundle_dir.path()).expect_err("validation must fail");
    assert!(
        validation_error.to_string().contains("deltas"),
        "{validation_error}"
    );

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let error = store
        .import_session_bundle_directory(bundle_dir.path())
        .expect_err("import should fail during validation");
    assert!(
        error.to_string().contains("missing field") || error.to_string().contains("deltas"),
        "{error}"
    );
    assert!(
        store
            .load_session(session_id)
            .expect("load rejected session")
            .is_none(),
        "validation failure must not leave a partial session behind"
    );
}

#[test]
fn portable_session_bundle_continue_rejects_existing_parent_hash_mismatch() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();
    let manifest_path = bundle_dir.path().join(SESSION_BT_MANIFEST);
    let manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    let first_record = fs::read_to_string(bundle_dir.path().join(SESSION_BT_EVENTS))
        .expect("events jsonl")
        .lines()
        .next()
        .map(|line| serde_json::from_str::<SessionBundleEventRecord>(line).expect("event record"))
        .expect("first event");
    let branch_manifest = manifest.branches.first().expect("branch manifest");
    let branch = BranchRecord {
        branch_id: branch_manifest.branch_id,
        session_id,
        parent_branch_id: branch_manifest.parent_branch_id,
        parent_event_id: branch_manifest.parent_event_id,
        head_event_id: None,
        summary: branch_manifest.summary.clone(),
        created_at: manifest.session.created_at,
        is_default: true,
    };
    let mut local_event: EventEnvelope = serde_json::from_value(
        serde_json::to_value(&first_record.event).expect("portable event value"),
    )
    .expect("parse event");
    local_event.payload = EventPayload::MessageAppended {
        message: Message::text(Role::Assistant, "same event id, different payload"),
    };

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    store
        .create_session(&manifest.session, &branch)
        .expect("create existing session");
    store
        .append_event(&local_event)
        .expect("append mismatched parent event");

    let error = continue_session_bundle_directory(
        &mut store,
        bundle_dir.path(),
        Some(&first_record.event_hash),
    )
    .expect_err("hash mismatch should reject continuation");
    let message = error.to_string();
    assert!(
        message.contains("does not match bundle parent hash"),
        "{message}"
    );
}

#[test]
fn portable_session_bundle_exports_explicit_artifact_refs() {
    let project_root = tempdir().expect("project root");
    let artifact_path = project_root.path().join("paper.md");
    fs::write(&artifact_path, "# Result\n\nEvidence-backed draft.\n").expect("write artifact");

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (mut session, branch) = sample_session();
    session.project_root = project_root.path().display().to_string().into();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "drafted artifact"),
            },
        ))
        .expect("append event");

    let bundle_dir = tempdir().expect("bundle dir");
    let options = SessionBundleExportOptions {
        artifact_mode: SessionBundleArtifactMode::TracePlusArtifacts,
        artifacts: vec![SessionBundleArtifactInput::file("paper.md", "paper")],
    };
    let manifest = store
        .export_session_bundle_directory_with_options(
            session.session_id,
            bundle_dir.path(),
            &options,
        )
        .expect("export bundle with artifact");
    assert_eq!(
        manifest.artifact_mode,
        SessionBundleArtifactMode::TracePlusArtifacts
    );
    assert_eq!(manifest.artifacts.len(), 1);
    let artifact = &manifest.artifacts[0];
    assert_eq!(artifact.kind, "paper");
    let artifact_content_path = artifact
        .content
        .path
        .as_deref()
        .expect("artifact content path");
    assert!(artifact_content_path.starts_with(&format!("{SESSION_BT_ARTIFACTS_DIR}/")));
    assert_eq!(
        fs::read(bundle_dir.path().join(artifact_content_path)).expect("artifact content"),
        b"# Result\n\nEvidence-backed draft.\n"
    );

    let report = validate_session_bundle_directory(bundle_dir.path()).expect("validate bundle");
    assert_eq!(report.event_count, 1);
    assert_eq!(report.raw_chunk_reference_count, 0);
    assert_eq!(report.raw_chunk_content_count, 0);
    assert_eq!(report.artifact_count, 1);
}

#[test]
fn portable_session_bundle_export_rejects_root_escaping_artifact() {
    let project_root = tempdir().expect("project root");
    let outside_root = tempdir().expect("outside root");
    let outside_artifact_path = outside_root.path().join("secret.txt");
    fs::write(&outside_artifact_path, "not portable").expect("write outside artifact");

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (mut session, branch) = sample_session();
    session.project_root = project_root.path().display().to_string().into();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "created artifact"),
            },
        ))
        .expect("append event");

    let bundle_dir = tempdir().expect("bundle dir");
    let options = SessionBundleExportOptions {
        artifact_mode: SessionBundleArtifactMode::TracePlusArtifacts,
        artifacts: vec![SessionBundleArtifactInput::file(
            outside_artifact_path,
            "artifact",
        )],
    };
    let error = store
        .export_session_bundle_directory_with_options(
            session.session_id,
            bundle_dir.path(),
            &options,
        )
        .expect_err("root-escaping artifact rejected");
    assert!(error.to_string().contains("escapes project root"));
}

#[test]
fn portable_session_bundle_validation_rejects_missing_artifact_content() {
    let project_root = tempdir().expect("project root");
    fs::write(project_root.path().join("figure.svg"), "<svg></svg>").expect("write artifact");

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (mut session, branch) = sample_session();
    session.project_root = project_root.path().display().to_string().into();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "created figure"),
            },
        ))
        .expect("append event");

    let bundle_dir = tempdir().expect("bundle dir");
    let options = SessionBundleExportOptions {
        artifact_mode: SessionBundleArtifactMode::TracePlusArtifacts,
        artifacts: vec![SessionBundleArtifactInput::file("figure.svg", "figure")],
    };
    let manifest = store
        .export_session_bundle_directory_with_options(
            session.session_id,
            bundle_dir.path(),
            &options,
        )
        .expect("export bundle with artifact");
    let artifact_path = manifest.artifacts[0]
        .content
        .path
        .as_deref()
        .expect("artifact path");
    fs::remove_file(bundle_dir.path().join(artifact_path)).expect("remove artifact");

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    let message = error.to_string();
    assert!(
        message.contains("checksum path") && message.contains("does not exist in bundle"),
        "{message}"
    );
}

#[test]
fn portable_session_bundle_diff_reports_artifact_inventory_drift() {
    let project_root = tempdir().expect("project root");
    fs::write(project_root.path().join("report.md"), "report").expect("write artifact");

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (mut session, branch) = sample_session();
    session.project_root = project_root.path().display().to_string().into();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "created report"),
            },
        ))
        .expect("append event");

    let trace_only_dir = tempdir().expect("trace-only dir");
    store
        .export_session_bundle_directory(session.session_id, trace_only_dir.path())
        .expect("export trace-only bundle");

    let artifact_dir = tempdir().expect("artifact dir");
    let options = SessionBundleExportOptions {
        artifact_mode: SessionBundleArtifactMode::TracePlusArtifacts,
        artifacts: vec![SessionBundleArtifactInput::file("report.md", "report")],
    };
    store
        .export_session_bundle_directory_with_options(
            session.session_id,
            artifact_dir.path(),
            &options,
        )
        .expect("export artifact bundle");

    let report = diff_session_bundle_directories(trace_only_dir.path(), artifact_dir.path())
        .expect("diff bundles");
    assert_eq!(
        report.relationship,
        SessionBundleDiffRelationship::StructuralDifference
    );
    assert!(report.left_only_artifact_ids.is_empty());
    assert_eq!(report.right_only_artifact_ids.len(), 1);
}

#[test]
fn portable_session_bundle_diff_reports_equivalent_reexport() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();
    let reexported_dir =
        import_bundle_append_message_and_export(bundle_dir.path(), session_id, None);

    let report =
        diff_session_bundle_directories(bundle_dir.path(), reexported_dir.path()).expect("diff");
    assert_eq!(
        report.relationship,
        SessionBundleDiffRelationship::Equivalent
    );
    assert_eq!(report.common_event_count, 4);
    assert_eq!(report.left_only_event_count, 0);
    assert_eq!(report.right_only_event_count, 0);
    assert!(report.left_only_content_hashes.is_empty());
    assert!(report.right_only_content_hashes.is_empty());
}

#[test]
fn portable_session_bundle_diff_reports_same_lineage_update() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();
    let updated_dir =
        import_bundle_append_message_and_export(bundle_dir.path(), session_id, Some("new work"));

    let report =
        diff_session_bundle_directories(bundle_dir.path(), updated_dir.path()).expect("diff");
    assert_eq!(
        report.relationship,
        SessionBundleDiffRelationship::SameLineageUpdate
    );
    assert_eq!(report.common_event_count, 4);
    assert_eq!(report.left_only_event_count, 0);
    assert_eq!(report.right_only_event_count, 1);
}

#[test]
fn portable_session_bundle_diff_reports_fork_divergence() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();
    let left_dir =
        import_bundle_append_message_and_export(bundle_dir.path(), session_id, Some("left fork"));
    let right_dir =
        import_bundle_append_message_and_export(bundle_dir.path(), session_id, Some("right fork"));

    let report = diff_session_bundle_directories(left_dir.path(), right_dir.path()).expect("diff");
    assert_eq!(
        report.relationship,
        SessionBundleDiffRelationship::ForkDivergence
    );
    assert_eq!(report.common_event_count, 4);
    assert_eq!(report.left_only_event_count, 1);
    assert_eq!(report.right_only_event_count, 1);
}

#[test]
fn portable_session_bundle_continue_from_default_head_imports_and_activates_branch() {
    let (bundle_dir, session_id) = export_portable_bundle_fixture();

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let report =
        continue_session_bundle_directory(&mut store, bundle_dir.path(), None).expect("continue");
    assert_eq!(report.session_id, session_id);
    assert!(report.imported_session);

    let branches = store.load_branches(session_id).expect("branches");
    assert_eq!(branches.len(), 2);
    let continuation = branches
        .iter()
        .find(|branch| branch.branch_id == report.branch_id)
        .expect("continuation branch");
    assert!(continuation.is_default);
    assert_eq!(continuation.parent_branch_id, Some(report.parent_branch_id));
    assert_eq!(continuation.parent_event_id, Some(report.parent_event_id));

    let events = store.load_all_events(session_id).expect("events");
    let branch_created = events
        .iter()
        .find(|event| event.branch_id == report.branch_id)
        .expect("branch created event");
    let parent_ref: SessionNodeRef = serde_json::from_value(
        branch_created
            .attributes
            .get(SESSION_BT_PARENT_NODE_REF_ATTR)
            .expect("parent node ref")
            .clone(),
    )
    .expect("parent ref value");
    assert_eq!(parent_ref.event_hash, report.parent_event_hash);
    assert_eq!(parent_ref.event_id, report.parent_event_id);
}

#[test]
fn portable_session_bundle_continue_from_mid_node_bounds_context() {
    let (bundle_dir, session_id) = export_two_message_portable_bundle_fixture();
    let first_event_hash = bundle_event_hashes(bundle_dir.path())
        .first()
        .cloned()
        .expect("first event hash");

    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let report =
        continue_session_bundle_directory(&mut store, bundle_dir.path(), Some(&first_event_hash))
            .expect("continue from first event");

    let messages = store
        .load_messages(session_id, Some(report.branch_id))
        .expect("continuation messages");
    assert_eq!(messages.len(), 2);
    assert!(matches!(messages[0].role, Role::System));
    assert!(
        matches!(messages[1].parts.as_slice(), [bt_core::MessagePart::Text { text }] if text == "first")
    );
    assert!(
        !messages.iter().any(|message| {
            matches!(message.parts.as_slice(), [bt_core::MessagePart::Text { text }] if text == "second")
        }),
        "continuation context must not include events after the selected node"
    );
}

#[test]
fn portable_continuation_uses_the_plan_at_the_selected_hash() {
    let mut source = SqliteSessionStore::open_in_memory().unwrap();
    let (session, root) = sample_session();
    let id = session.session_id;
    source.create_session(&session, &root).unwrap();
    let plan = vec![bt_core::PlanItem {
        id: "one".into(),
        content: "Check the input".into(),
        status: bt_core::PlanStatus::Pending,
    }];
    for items in [plan.clone(), vec![]] {
        source
            .append_event(&EventEnvelope::new(
                id,
                root.branch_id,
                SpanKind::Chain,
                EventPayload::PlanUpdated { items },
            ))
            .unwrap();
    }
    let bundle = tempdir().unwrap();
    source
        .export_session_bundle_directory(id, bundle.path())
        .unwrap();
    let hashes = bundle_event_hashes(bundle.path());
    let mut offline = SqliteSessionStore::open_in_memory().unwrap();
    let fork =
        continue_session_bundle_directory(&mut offline, bundle.path(), Some(&hashes[0])).unwrap();
    assert_eq!(
        offline
            .load_branch_plan(id, fork.branch_id)
            .unwrap()
            .unwrap()
            .items,
        plan
    );
    assert!(
        offline
            .load_branch_plan(id, root.branch_id)
            .unwrap()
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn portable_session_bundle_validation_rejects_tampered_events() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    let events_path = bundle_dir.path().join(SESSION_BT_EVENTS);
    let mut events = fs::read_to_string(&events_path).expect("events jsonl");
    events.push('\n');
    fs::write(&events_path, events).expect("tamper events");

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    assert!(error.to_string().contains("checksum mismatch"));
}

#[test]
fn portable_session_bundle_validation_rejects_completion_local_row_id() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    insert_live_locality_field(
        bundle_dir.path(),
        "completion.chunk",
        "CompletionChunk",
        "raw_chunk_index",
    );

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    let message = error.to_string();
    assert!(message.contains("event records line"), "{message}");
    assert!(message.contains("raw_chunk_index"), "{message}");
}

#[test]
fn portable_session_bundle_validation_rejects_raw_persisted_local_row_id() {
    let (bundle_dir, _) = export_raw_chunk_persisted_bundle_fixture();
    insert_live_locality_field(
        bundle_dir.path(),
        "raw_chunk.persisted",
        "RawChunkPersisted",
        "chunk_index",
    );

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    let message = error.to_string();
    assert!(message.contains("event records line"), "{message}");
    assert!(message.contains("chunk_index"), "{message}");
}

#[test]
fn portable_session_bundle_validation_rejects_missing_raw_chunk_content() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    let raw_refs =
        fs::read_to_string(bundle_dir.path().join("raw_chunk_refs.jsonl")).expect("raw refs jsonl");
    let raw_ref: serde_json::Value =
        serde_json::from_str(raw_refs.lines().next().expect("raw ref")).expect("raw ref json");
    let raw_path = raw_ref["content"]["path"]
        .as_str()
        .expect("raw content path");
    fs::remove_file(bundle_dir.path().join(raw_path)).expect("remove raw chunk");

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    let message = error.to_string();
    assert!(
        message.contains("checksum path") && message.contains("does not exist in bundle"),
        "{message}"
    );
}

#[test]
fn portable_session_bundle_validation_requires_manifest_raw_chunk_inventory() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    let manifest_path = bundle_dir.path().join(SESSION_BT_MANIFEST);
    let mut manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    manifest.contents.clear();
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest bytes"),
    )
    .expect("write manifest");

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    let message = error.to_string();
    assert!(
        message.contains("checksum manifest contains unreferenced path")
            || message.contains("missing from manifest contents"),
        "{message}"
    );
}

#[test]
fn portable_session_bundle_validation_requires_event_raw_refs_to_resolve_to_raw_refs() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    let raw_refs_path = bundle_dir.path().join(SESSION_BT_RAW_CHUNK_REFS);
    fs::write(&raw_refs_path, "").expect("clear raw refs");

    let checksums_path = bundle_dir.path().join(SESSION_BT_CHECKSUMS);
    let mut checksums: crate::SessionBundleChecksums =
        serde_json::from_slice(&fs::read(&checksums_path).expect("checksums bytes"))
            .expect("checksums json");
    let raw_refs_entry = checksums
        .files
        .iter_mut()
        .find(|entry| entry.path == SESSION_BT_RAW_CHUNK_REFS)
        .expect("raw refs checksum entry");
    raw_refs_entry.hash = test_hash_bytes(b"");
    raw_refs_entry.size_bytes = 0;
    let checksums_bytes = serde_json::to_vec_pretty(&checksums).expect("checksums bytes");
    fs::write(&checksums_path, &checksums_bytes).expect("write checksums");

    let manifest_path = bundle_dir.path().join(SESSION_BT_MANIFEST);
    let mut manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    for content in &mut manifest.contents {
        content.path = None;
    }
    manifest.bundle_hash = test_hash_bytes(&checksums_bytes);
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest bytes"),
    )
    .expect("write manifest");

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    let message = error.to_string();
    assert!(
        message.contains("checksum manifest contains unreferenced path")
            || message.contains("missing from raw_chunk_refs"),
        "{message}"
    );
}

#[test]
fn portable_session_bundle_validation_rejects_dangling_raw_chunk_event_ref() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    let raw_refs_path = bundle_dir.path().join(SESSION_BT_RAW_CHUNK_REFS);
    let mut raw_refs = fs::read_to_string(&raw_refs_path)
        .expect("raw refs")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("raw ref json"))
        .collect::<Vec<_>>();
    raw_refs[0]["event_id"] = serde_json::Value::String(bt_core::EventId::new().to_string());
    let raw_refs_jsonl = raw_refs
        .into_iter()
        .map(|value| serde_json::to_string(&value).expect("raw ref line"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&raw_refs_path, format!("{raw_refs_jsonl}\n")).expect("write raw refs");
    refresh_bundle_checksum_for_path(bundle_dir.path(), SESSION_BT_RAW_CHUNK_REFS);

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    assert!(error.to_string().contains("references missing event"));
}

#[test]
fn portable_session_bundle_validation_rejects_branch_head_tuple_mismatch() {
    let (bundle_dir, _) = export_portable_bundle_fixture();
    let manifest_path = bundle_dir.path().join(SESSION_BT_MANIFEST);
    let mut manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    let head = manifest
        .branches
        .iter_mut()
        .find_map(|branch| branch.head.as_mut())
        .expect("branch head");
    head.bundle_event_ordinal += 1;
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest bytes"),
    )
    .expect("write manifest");

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    assert!(error.to_string().contains("head does not match"));
}

#[test]
fn portable_session_bundle_validation_requires_event_scoped_raw_chunk_refs() {
    let (bundle_dir, _) = export_duplicate_raw_content_portable_bundle_fixture();
    let raw_refs_path = bundle_dir.path().join(SESSION_BT_RAW_CHUNK_REFS);
    let mut raw_refs = fs::read_to_string(&raw_refs_path)
        .expect("raw refs")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("raw ref json"))
        .collect::<Vec<_>>();
    assert_eq!(raw_refs.len(), 2);
    raw_refs.remove(0);
    let raw_refs_jsonl = raw_refs
        .into_iter()
        .map(|value| serde_json::to_string(&value).expect("raw ref line"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&raw_refs_path, format!("{raw_refs_jsonl}\n")).expect("write raw refs");
    refresh_bundle_checksum_for_path(bundle_dir.path(), SESSION_BT_RAW_CHUNK_REFS);

    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    assert!(
        error
            .to_string()
            .contains("missing from raw_chunk_refs for that event")
    );
}

#[test]
fn portable_session_bundle_import_preserves_event_scoped_duplicate_raw_content_refs() {
    let (bundle_dir, session_id) = export_duplicate_raw_content_portable_bundle_fixture();

    let mut imported = SqliteSessionStore::open_in_memory().expect("import store");
    imported
        .import_session_bundle_directory(bundle_dir.path())
        .expect("import bundle");
    let raw_chunks = imported
        .load_all_raw_chunks(session_id)
        .expect("raw chunks");
    assert_eq!(raw_chunks.len(), 2);
    let chunk_ids = imported
        .load_all_events(session_id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.payload {
            EventPayload::CompletionChunk {
                raw_chunk_index: Some(chunk_id),
                ..
            } => Some(chunk_id),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(chunk_ids.len(), 2);
    assert_eq!(
        chunk_ids,
        raw_chunks
            .iter()
            .map(|chunk| chunk.chunk_id)
            .collect::<BTreeSet<_>>()
    );
}

#[test]
fn portable_session_bundle_import_preserves_one_raw_chunk_referenced_by_multiple_events() {
    let file = NamedTempFile::new().expect("tempfile");
    let mut store = SqliteSessionStore::open(file.path()).expect("open store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start portable raw-chunk turn");
    let (chunk_id, raw_event, _) = store
        .append_raw_chunk_with_event(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            Some(1),
            "openai-compatible",
            "completion",
            b"runtime-raw-bytes",
            |chunk_id| {
                Ok(EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::RawChunkPersisted {
                        provider: "openai-compatible".to_owned(),
                        chunk_index: chunk_id,
                        stream: "completion".to_owned(),
                        llm_call_ordinal: Some(1),
                    },
                )
                .with_turn_id(turn_id))
            },
        )
        .expect("append raw persisted event");
    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Llm,
                EventPayload::CompletionChunk {
                    llm_call_ordinal: Some(1),
                    deltas: Vec::new(),
                    raw_chunk_index: Some(chunk_id),
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append completion chunk event");
    store
        .append_event(&turn_finished_event(&session, &branch, turn_id))
        .expect("finish portable raw-chunk turn");
    drop(store);

    let reopened = SqliteSessionStore::open(file.path()).expect("reopen store");
    let bundle_dir = tempdir().expect("bundle dir");
    reopened
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export portable bundle");
    let validation = validate_session_bundle_directory(bundle_dir.path()).expect("validate bundle");
    assert_eq!(validation.raw_chunk_reference_count, 2);
    assert_eq!(validation.raw_chunk_content_count, 1);
    let diff = diff_session_bundle_directories(bundle_dir.path(), bundle_dir.path())
        .expect("diff bundle with itself");
    assert_eq!(diff.left.raw_chunk_reference_count, 2);
    assert_eq!(diff.left.raw_chunk_content_count, 1);
    assert_eq!(diff.right.raw_chunk_reference_count, 2);
    assert_eq!(diff.right.raw_chunk_content_count, 1);

    let raw_refs = fs::read_to_string(bundle_dir.path().join(SESSION_BT_RAW_CHUNK_REFS))
        .expect("raw refs")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("raw ref json"))
        .collect::<Vec<_>>();
    assert_eq!(raw_refs.len(), 2);
    assert!(
        raw_refs
            .iter()
            .all(|value| value.get("local_chunk_id").is_none())
    );
    let chunk_ordinal = raw_refs[0]["chunk_ordinal"]
        .as_u64()
        .expect("chunk ordinal");
    assert!(
        raw_refs
            .iter()
            .all(|value| value["chunk_ordinal"].as_u64() == Some(chunk_ordinal))
    );
    assert!(
        raw_refs
            .iter()
            .any(|value| value["event_id"] == raw_event.event_id.to_string())
    );

    let mut imported = SqliteSessionStore::open_in_memory().expect("import store");
    let import_report = imported
        .import_session_bundle_directory(bundle_dir.path())
        .expect("import bundle");
    assert_eq!(import_report.raw_chunk_reference_count, 2);
    assert_eq!(import_report.raw_chunk_content_count, 1);
    let raw_chunks = imported
        .load_all_raw_chunks(session.session_id)
        .expect("raw chunks");
    assert_eq!(raw_chunks.len(), 1);
    let imported_chunk_id = raw_chunks[0].chunk_id;
    let event_chunk_ids = imported
        .load_all_events(session.session_id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.payload {
            EventPayload::RawChunkPersisted { chunk_index, .. } => Some(chunk_index),
            EventPayload::CompletionChunk {
                raw_chunk_index: Some(chunk_index),
                ..
            } => Some(chunk_index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(event_chunk_ids, vec![imported_chunk_id, imported_chunk_id]);
}

#[test]
fn portable_session_bundle_splits_interleaved_branch_ranges() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, parent) = sample_session();
    store
        .create_session(&session, &parent)
        .expect("create session");

    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            parent.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "parent first"),
            },
        ))
        .expect("append parent first");
    let parent = store
        .load_branch(session.session_id, parent.branch_id)
        .expect("load parent")
        .expect("parent branch");
    let child = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: Some(parent.branch_id),
        parent_event_id: parent.head_event_id,
        head_event_id: None,
        summary: Some("child".to_owned()),
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store.create_branch(&child).expect("create child branch");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            child.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "child"),
            },
        ))
        .expect("append child");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            parent.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "parent second"),
            },
        ))
        .expect("append parent second");

    let bundle_dir = tempdir().expect("bundle dir");
    store
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export portable bundle");
    validate_session_bundle_directory(bundle_dir.path()).expect("validate bundle");

    let manifest_path = bundle_dir.path().join("manifest.json");
    let mut manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    assert_eq!(manifest.event_ranges.len(), 3);
    assert!(
        manifest
            .event_ranges
            .iter()
            .all(|range| range.ordinal_start == range.ordinal_end)
    );

    manifest.event_ranges[0].ordinal_end = 2;
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest bytes"),
    )
    .expect("write manifest");
    let error = validate_session_bundle_directory(bundle_dir.path()).expect_err("invalid bundle");
    assert!(error.to_string().contains("crosses branch boundary"));
}

#[test]
fn portable_session_bundle_exports_branch_fork_boundary() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let first = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "first"),
        },
    );
    let second = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::Assistant, "second"),
        },
    );
    store.append_event(&first).expect("append first");
    store.append_event(&second).expect("append second");

    let child = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: Some(branch.branch_id),
        parent_event_id: Some(first.event_id),
        head_event_id: None,
        summary: Some("rewind from first".to_owned()),
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store.create_branch(&child).expect("create child branch");
    let child_event = EventEnvelope::new(
        session.session_id,
        child.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "child"),
        },
    );
    store.append_event(&child_event).expect("append child");

    let bundle_dir = tempdir().expect("bundle dir");
    store
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export portable bundle");
    validate_session_bundle_directory(bundle_dir.path()).expect("validate bundle");

    let manifest_path = bundle_dir.path().join(SESSION_BT_MANIFEST);
    let manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    let child_manifest = manifest
        .branches
        .iter()
        .find(|candidate| candidate.branch_id == child.branch_id)
        .expect("child branch manifest");
    assert_eq!(child_manifest.parent_branch_id, Some(branch.branch_id));
    assert_eq!(child_manifest.parent_event_id, Some(first.event_id));
    assert_eq!(
        child_manifest.head.as_ref().map(|head| head.event_id),
        Some(child_event.event_id)
    );
    assert!(
        manifest
            .event_ranges
            .iter()
            .any(|range| range.branch_id == child.branch_id
                && range.ordinal_start == range.ordinal_end),
        "child branch events must be a distinct portable event range"
    );
}

fn test_hash_bytes(bytes: &[u8]) -> PortableHash {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").expect("write hash hex");
    }
    PortableHash::from_sha256_hex(hex)
}

fn refresh_bundle_checksum_for_path(bundle_dir: &std::path::Path, relative_path: &str) {
    let checksums_path = bundle_dir.join(SESSION_BT_CHECKSUMS);
    let mut checksums: crate::SessionBundleChecksums =
        serde_json::from_slice(&fs::read(&checksums_path).expect("checksums bytes"))
            .expect("checksums json");
    let bytes = fs::read(bundle_dir.join(relative_path)).expect("file bytes");
    let entry = checksums
        .files
        .iter_mut()
        .find(|entry| entry.path == relative_path)
        .expect("checksum entry");
    entry.hash = test_hash_bytes(&bytes);
    entry.size_bytes = bytes.len() as u64;
    let checksums_bytes = serde_json::to_vec_pretty(&checksums).expect("checksums bytes");
    fs::write(&checksums_path, &checksums_bytes).expect("write checksums");

    let manifest_path = bundle_dir.join(SESSION_BT_MANIFEST);
    let mut manifest: SessionBundleManifest =
        serde_json::from_slice(&fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest json");
    manifest.bundle_hash = test_hash_bytes(&checksums_bytes);
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest bytes"),
    )
    .expect("write manifest");
}

fn insert_live_locality_field(
    bundle_dir: &std::path::Path,
    event_kind: &str,
    variant: &str,
    field: &str,
) {
    let events_path = bundle_dir.join(SESSION_BT_EVENTS);
    let mut records = fs::read_to_string(&events_path)
        .expect("events jsonl")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("event record"))
        .collect::<Vec<_>>();
    let record = records
        .iter_mut()
        .find(|record| record["event_kind"] == event_kind)
        .expect("target event");
    record["event"]["payload"][variant]
        .as_object_mut()
        .expect("portable payload")
        .insert(field.to_owned(), serde_json::json!(123));
    let jsonl = records
        .iter()
        .map(|record| serde_json::to_string(record).expect("event record json"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&events_path, format!("{jsonl}\n")).expect("write events");
    refresh_bundle_checksum_for_path(bundle_dir, SESSION_BT_EVENTS);
}

fn bundle_event_hashes(bundle_dir: &std::path::Path) -> Vec<PortableHash> {
    fs::read_to_string(bundle_dir.join(SESSION_BT_EVENTS))
        .expect("events jsonl")
        .lines()
        .map(|line| {
            serde_json::from_str::<SessionBundleEventRecord>(line)
                .expect("event record")
                .event_hash
        })
        .collect()
}

fn export_portable_bundle_fixture() -> (tempfile::TempDir, bt_core::SessionId) {
    let file = NamedTempFile::new().expect("tempfile");
    let mut store = SqliteSessionStore::open(file.path()).expect("open store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "hello portable bundle"),
            },
        ))
        .expect("append message");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn_id))
        .expect("start portable fixture turn");
    store
        .append_raw_chunk_with_event(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            Some(1),
            "openai-compatible",
            "completion",
            b"raw-bytes",
            |chunk_id| {
                Ok(EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::CompletionChunk {
                        llm_call_ordinal: Some(1),
                        deltas: Vec::new(),
                        raw_chunk_index: Some(chunk_id),
                    },
                )
                .with_turn_id(turn_id))
            },
        )
        .expect("append raw chunk event");
    store
        .append_event(&turn_finished_event(&session, &branch, turn_id))
        .expect("finish portable fixture turn");

    drop(store);
    let reopened = SqliteSessionStore::open(file.path()).expect("reopen store");
    let bundle_dir = tempdir().expect("bundle dir");
    reopened
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export portable bundle");
    (bundle_dir, session.session_id)
}

fn export_raw_chunk_persisted_bundle_fixture() -> (tempfile::TempDir, bt_core::SessionId) {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    store
        .append_raw_chunk_with_event(
            session.session_id,
            branch.branch_id,
            None,
            Some(1),
            "openai-compatible",
            "completion",
            b"raw-persisted-bytes",
            |chunk_id| {
                Ok(EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::RawChunkPersisted {
                        provider: "openai-compatible".to_owned(),
                        chunk_index: chunk_id,
                        stream: "completion".to_owned(),
                        llm_call_ordinal: Some(1),
                    },
                ))
            },
        )
        .expect("append raw persisted event");

    let bundle_dir = tempdir().expect("bundle dir");
    store
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export portable bundle");
    (bundle_dir, session.session_id)
}

fn export_duplicate_raw_content_portable_bundle_fixture() -> (tempfile::TempDir, bt_core::SessionId)
{
    let file = NamedTempFile::new().expect("tempfile");
    let mut store = SqliteSessionStore::open(file.path()).expect("open store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    for ordinal in 1..=2 {
        let turn_id = TurnId::new();
        store
            .append_event(&turn_started_event(&session, &branch, turn_id))
            .expect("start duplicate raw-chunk turn");
        store
            .append_raw_chunk_with_event(
                session.session_id,
                branch.branch_id,
                Some(turn_id),
                Some(ordinal),
                "openai-compatible",
                "completion",
                b"same-raw-bytes",
                |chunk_id| {
                    Ok(EventEnvelope::new(
                        session.session_id,
                        branch.branch_id,
                        SpanKind::Llm,
                        EventPayload::CompletionChunk {
                            llm_call_ordinal: Some(ordinal),
                            deltas: Vec::new(),
                            raw_chunk_index: Some(chunk_id),
                        },
                    )
                    .with_turn_id(turn_id))
                },
            )
            .expect("append duplicate raw chunk event");
        store
            .append_event(&turn_finished_event(&session, &branch, turn_id))
            .expect("finish duplicate raw-chunk turn");
    }
    drop(store);

    let reopened = SqliteSessionStore::open(file.path()).expect("reopen store");
    let bundle_dir = tempdir().expect("bundle dir");
    reopened
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export portable bundle");
    (bundle_dir, session.session_id)
}

fn export_two_message_portable_bundle_fixture() -> (tempfile::TempDir, bt_core::SessionId) {
    let file = NamedTempFile::new().expect("tempfile");
    let mut store = SqliteSessionStore::open(file.path()).expect("open store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    for text in ["first", "second"] {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(Role::User, text),
                },
            ))
            .expect("append message");
    }

    drop(store);
    let reopened = SqliteSessionStore::open(file.path()).expect("reopen store");
    let bundle_dir = tempdir().expect("bundle dir");
    reopened
        .export_session_bundle_directory(session.session_id, bundle_dir.path())
        .expect("export portable bundle");
    (bundle_dir, session.session_id)
}

fn import_bundle_append_message_and_export(
    bundle_dir: &std::path::Path,
    session_id: bt_core::SessionId,
    message: Option<&str>,
) -> tempfile::TempDir {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    store
        .import_session_bundle_directory(bundle_dir)
        .expect("import bundle");
    if let Some(message) = message {
        let branch = store
            .load_branches(session_id)
            .expect("branches")
            .into_iter()
            .find(|branch| branch.is_default)
            .expect("default branch");
        store
            .append_event(&EventEnvelope::new(
                session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(Role::Assistant, message),
                },
            ))
            .expect("append message");
    }
    let output_dir = tempdir().expect("output dir");
    store
        .export_session_bundle_directory(session_id, output_dir.path())
        .expect("export bundle");
    output_dir
}

#[test]
fn branch_messages_include_parent_history_up_to_fork_point() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let first = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "first"),
        },
    );
    let second = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::Assistant, "second"),
        },
    );
    store.append_event(&first).expect("append first");
    store.append_event(&second).expect("append second");

    let parent = store
        .load_branch(session.session_id, branch.branch_id)
        .expect("load branch")
        .expect("branch exists");
    let child = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: Some(parent.branch_id),
        parent_event_id: Some(first.event_id),
        head_event_id: None,
        summary: Some("handoff".to_owned()),
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store.create_branch(&child).expect("create child branch");

    let child_event = EventEnvelope::new(
        session.session_id,
        child.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "child"),
        },
    );
    store.append_event(&child_event).expect("append child");

    let messages = store
        .load_messages(session.session_id, Some(child.branch_id))
        .expect("load branch messages");
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].role, Role::System);
    assert!(
        matches!(messages[1].parts.as_slice(), [bt_core::MessagePart::Text { text }] if text == "first")
    );
    assert!(
        matches!(messages[2].parts.as_slice(), [bt_core::MessagePart::Text { text }] if text == "child")
    );
    let context = store
        .load_context_messages_for_branch(session.session_id, child.branch_id)
        .expect("load branch context");
    assert_eq!(
        context
            .iter()
            .map(|record| record.visible_event_id)
            .collect::<Vec<_>>(),
        vec![None, Some(first.event_id), Some(child_event.event_id)]
    );

    // A manifest needs only IDs and commit positions, even for a shortened tool result.
    let mut selected = messages
        .iter()
        .map(|m| m.message_id)
        .collect::<std::collections::HashSet<_>>();
    if let EventPayload::MessageAppended { message } = &second.payload {
        selected.insert(message.message_id);
    }
    store
        .connection
        .execute(
            "UPDATE message_projection SET content_json='not a message'",
            [],
        )
        .unwrap();
    let (boundary, sources) = store
        .context_message_sources(session.session_id, child.branch_id, &selected)
        .unwrap();
    assert_eq!(boundary, context[2].visible_seq_id);
    assert_eq!(sources.len(), 2);
    for (source, original) in sources.iter().zip(&context[1..]) {
        assert_eq!(source.message_id, original.message.message_id);
        assert_eq!(Some(source.branch_id), original.source_branch_id);
        assert_eq!(Some(source.seq_id), original.source_seq_id);
    }
}

#[test]
fn branch_message_and_command_pages_load_latest_window_then_backfill_older_history() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    for text in ["first", "second", "third"] {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(Role::User, text),
                },
            ))
            .expect("append message");
    }
    for input in ["/one", "/two", "/three"] {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::OperatorCommandRecorded {
                    command_type: "slash_command".to_owned(),
                    raw_input: input.to_owned(),
                    output: format!("output {input}"),
                    success: true,
                },
            ))
            .expect("append operator command");
    }

    let parent = store
        .load_branch(session.session_id, branch.branch_id)
        .expect("load branch")
        .expect("branch exists");
    let child = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: Some(parent.branch_id),
        parent_event_id: parent.head_event_id,
        head_event_id: None,
        summary: Some("handoff".to_owned()),
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store.create_branch(&child).expect("create child branch");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            child.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "child"),
            },
        ))
        .expect("append child message");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            child.branch_id,
            SpanKind::Agent,
            EventPayload::OperatorCommandRecorded {
                command_type: "slash_command".to_owned(),
                raw_input: "/child".to_owned(),
                output: "output /child".to_owned(),
                success: true,
            },
        ))
        .expect("append child operator command");

    let latest_messages = store
        .load_branch_messages_page(session.session_id, child.branch_id, None, 2)
        .expect("latest message page");
    assert!(latest_messages.has_more_before);
    assert_eq!(latest_messages.items.len(), 2);
    assert!(matches!(
        latest_messages.items[0].message.parts.as_slice(),
        [bt_core::MessagePart::Text { text }] if text == "third"
    ));
    assert!(matches!(
        latest_messages.items[1].message.parts.as_slice(),
        [bt_core::MessagePart::Text { text }] if text == "child"
    ));

    let older_messages = store
        .load_branch_messages_page(
            session.session_id,
            child.branch_id,
            latest_messages.oldest_seq_id,
            10,
        )
        .expect("older message page");
    assert!(!older_messages.has_more_before);
    assert_eq!(older_messages.items[0].seq_id, 0);
    assert!(matches!(
        older_messages.items[0].message.parts.as_slice(),
        [bt_core::MessagePart::Text { text }] if text.contains("handoff")
    ));
    assert!(matches!(
        older_messages.items[1].message.parts.as_slice(),
        [bt_core::MessagePart::Text { text }] if text == "first"
    ));
    assert!(matches!(
        older_messages.items[2].message.parts.as_slice(),
        [bt_core::MessagePart::Text { text }] if text == "second"
    ));

    let latest_commands = store
        .load_branch_operator_commands_page(session.session_id, child.branch_id, None, 2)
        .expect("latest command page");
    assert!(latest_commands.has_more_before);
    assert_eq!(latest_commands.items.len(), 2);
    assert_eq!(latest_commands.items[0].raw_input, "/three");
    assert_eq!(latest_commands.items[1].raw_input, "/child");

    let older_commands = store
        .load_branch_operator_commands_page(
            session.session_id,
            child.branch_id,
            latest_commands.oldest_seq_id,
            10,
        )
        .expect("older command page");
    assert!(!older_commands.has_more_before);
    let older_inputs = older_commands
        .items
        .into_iter()
        .map(|command| command.raw_input)
        .collect::<Vec<_>>();
    assert_eq!(older_inputs, vec!["/one", "/two"]);

    // A sibling commit advances SSE for the whole session without entering
    // the selected lineage. History remains frozen at the original cursor.
    let append = |branch_id, text: &str| {
        EventEnvelope::new(
            session.session_id,
            branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, text),
            },
        )
    };
    for _ in 0..45 {
        store
            .append_event(&append(child.branch_id, "recent"))
            .unwrap();
    }
    let head = store
        .append_event(&append(parent.branch_id, "outside fork"))
        .unwrap();
    let page = store
        .chat_window(session.session_id, Some(child.branch_id), None)
        .unwrap();
    assert_eq!(head, page.cursor);
    assert_eq!(page.events.len(), 48);
    assert!(page.branch_summary.is_none());
    assert_eq!(
        page.events[0].payload["OperatorCommandRecorded"]["raw_input"],
        "/three"
    );
    assert_eq!(
        page.events[1].payload["MessageAppended"]["message"]["role"],
        "Assistant"
    );
    assert_eq!(
        page.events[2].payload["OperatorCommandRecorded"]["raw_input"],
        "/child"
    );
    store
        .append_event(&append(child.branch_id, "newer"))
        .unwrap();
    let older = store
        .chat_window(session.session_id, Some(child.branch_id), page.older)
        .unwrap();
    assert_eq!(older.events.len(), 5);
    assert_eq!(older.branch_summary.as_deref(), Some("handoff"));
    assert!(older.older.is_none());
    assert!(older.cursor < page.events[0].seq_id);
    assert_eq!(
        older.events[4].payload["OperatorCommandRecorded"]["raw_input"],
        "/two"
    );
}

#[test]
fn chat_search_pages_sparse_results_and_only_returns_visible_text() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    let (other, elsewhere) = sample_session();
    store.create_session(&session, &branch).unwrap();
    store.create_session(&other, &elsewhere).unwrap();
    let post = |store: &mut SqliteSessionStore, session_id, branch_id, message| {
        let event = EventEnvelope::new(
            session_id,
            branch_id,
            SpanKind::Session,
            EventPayload::MessageAppended { message },
        );
        store.append_event(&event).unwrap();
        event.event_id
    };
    let source = format!("{} quote: éclair {}", "İ".repeat(220), "x".repeat(200));
    let first = post(
        &mut store,
        session.session_id,
        branch.branch_id,
        Message::text(Role::User, source),
    );
    for _ in 0..205 {
        post(
            &mut store,
            session.session_id,
            branch.branch_id,
            Message::text(Role::User, "later"),
        );
    }
    post(
        &mut store,
        other.session_id,
        elsewhere.branch_id,
        Message::text(Role::User, "éclair elsewhere"),
    );
    post(
        &mut store,
        session.session_id,
        branch.branch_id,
        Message::text(Role::System, "system éclair"),
    );
    post(
        &mut store,
        session.session_id,
        branch.branch_id,
        Message::from_part(
            Role::Assistant,
            bt_core::MessagePart::Reasoning {
                text: Some("hidden éclair".into()),
                summary: false,
                redacted: true,
                opaque_replay: None,
            },
        ),
    );
    let (empty, older) = store
        .search_chat_page(session.session_id, "ÉCLAIR", None)
        .unwrap();
    assert!(empty.is_empty());
    assert!(older.is_some());
    let (matches, older) = store
        .search_chat_page(session.session_id, "ÉCLAIR", older)
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].event_id, first);
    assert!(matches[0].snippet.contains("quote: éclair"));
    assert_eq!(older, None);

    let mut hits = Vec::new();
    let mut cursor = None;
    loop {
        let (matches, next) = store
            .search_chat_page(session.session_id, "later", cursor)
            .unwrap();
        hits.extend(matches.into_iter().map(|hit| hit.seq_id));
        if next.is_none() {
            break;
        }
        assert!(cursor.is_none_or(|old| next.unwrap() < old));
        cursor = next;
    }
    assert_eq!(hits.len(), 205);
    assert!(hits.windows(2).all(|pair| pair[0] > pair[1]));
}

#[test]
fn session_history_search_returns_canonical_references() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    let turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-search-1");

    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "build a browser tic-tac-toe game"),
            },
        ))
        .expect("append message");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::OperatorCommandRecorded {
                command_type: "slash_command".to_owned(),
                raw_input: "/history".to_owned(),
                output: "history includes tic-tac-toe setup".to_owned(),
                success: true,
            },
        ))
        .expect("append command");
    let tool_request = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Tool,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "read".to_owned(),
            arguments: serde_json::json!({"path": "docs/architecture/overview.md"}),
        },
    )
    .with_turn_id(turn_id);
    store
        .append_event(&tool_request)
        .expect("append tool request");
    store
        .append_event(
            &EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Tool,
                EventPayload::ToolApprovalResolved {
                    call_id: call_id.clone(),
                    tool_name: "read".to_owned(),
                    request_fingerprint: Some("read:telemetry-approval".to_owned()),
                    resolution: None,
                    decision: ApprovalDecision::Approved {
                        decided_at: OffsetDateTime::now_utc(),
                        decided_by: "bt-tui".to_owned(),
                        scope: ApprovalScope::Session,
                        source: ApprovalDecisionSource::Human,
                    },
                },
            )
            .with_turn_id(turn_id),
        )
        .expect("append approval resolution");
    let tool_result = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Tool,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "read".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: call_id.clone(),
                tool_name: "read".to_owned(),
                is_error: false,
                output: serde_json::json!({"content": "architecture overview mentions telemetry"}),
                duration_ms: Some(7),
            },
        },
    )
    .with_turn_id(turn_id);
    store
        .append_event(&tool_result)
        .expect("append tool result");

    let matches = store
        .search_session_history(session.session_id, Some(branch.branch_id), "telemetry", 10)
        .expect("search");

    assert_eq!(matches.len(), 2);
    assert!(matches.iter().any(|entry| {
        entry.session_id == session.session_id
            && entry.branch_id == branch.branch_id
            && entry.turn_id == Some(turn_id)
            && entry.tool_call_id == Some(call_id.clone())
            && entry.matched_field == "result"
            && entry.snippet.contains("telemetry")
    }));

    let message_matches = store
        .search_session_history(
            session.session_id,
            Some(branch.branch_id),
            "tic-tac-toe",
            10,
        )
        .expect("message search");
    assert_eq!(message_matches.len(), 2);
    assert!(
        message_matches
            .iter()
            .any(|entry| entry.role == Some(Role::User))
    );
    assert!(
        message_matches
            .iter()
            .any(|entry| entry.command_type.as_deref() == Some("slash_command"))
    );
    let approval_matches = store
        .search_session_history(session.session_id, Some(branch.branch_id), "bt-tui", 10)
        .expect("approval search");
    assert_eq!(approval_matches.len(), 1);
    assert_eq!(approval_matches[0].tool_call_id, Some(call_id.clone()));
    assert_eq!(approval_matches[0].matched_field, "approval");

    for index in 0..32 {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Agent,
                EventPayload::MessageAppended {
                    message: Message::text(Role::Assistant, format!("irrelevant event {index}")),
                },
            ))
            .expect("append filler message");
    }
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::Assistant, "late durable-history marker"),
            },
        ))
        .expect("append late marker");

    let late_matches = store
        .search_session_history(
            session.session_id,
            Some(branch.branch_id),
            "durable-history",
            1,
        )
        .expect("late search");
    assert_eq!(late_matches.len(), 1);
    assert!(late_matches[0].snippet.contains("durable-history"));
}

#[test]
fn session_history_search_stops_reading_when_the_limit_is_filled() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let note = |text: &str| {
        EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, text),
            },
        )
    };
    store.append_event(&note("first match")).unwrap();
    let later = note("later");
    store.append_event(&later).unwrap();
    // A decode failure marks a row the limited query should never visit.
    store
        .connection
        .execute(
            "UPDATE events SET event_json = '{}' WHERE event_id = ?1",
            [later.event_id.to_string()],
        )
        .unwrap();
    let search = |phrase| {
        store.search_session_history(session.session_id, Some(branch.branch_id), phrase, 1)
    };
    assert_eq!(search("match").unwrap().len(), 1);
    assert!(search("absent").is_err());
}

#[test]
fn session_history_search_can_scope_to_branch_lineage_or_all_branches() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let parent_before = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "shared parent clue"),
        },
    );
    let parent_after = EventEnvelope::new(
        session.session_id,
        branch.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::Assistant, "discarded parent clue"),
        },
    );
    store
        .append_event(&parent_before)
        .expect("append parent before");
    store
        .append_event(&parent_after)
        .expect("append parent after");

    let child = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: Some(branch.branch_id),
        parent_event_id: Some(parent_before.event_id),
        head_event_id: None,
        summary: None,
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store.create_branch(&child).expect("create child branch");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            child.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "child only clue"),
            },
        ))
        .expect("append child");

    let child_lineage_matches = store
        .search_session_history(session.session_id, Some(child.branch_id), "clue", 10)
        .expect("child lineage search");
    assert!(
        child_lineage_matches
            .iter()
            .any(|entry| entry.snippet.contains("shared parent clue"))
    );
    assert!(
        child_lineage_matches
            .iter()
            .any(|entry| entry.snippet.contains("child only clue"))
    );
    assert!(
        !child_lineage_matches
            .iter()
            .any(|entry| entry.snippet.contains("discarded parent clue")),
        "child branch search must respect the fork boundary"
    );

    let root_branch_matches = store
        .search_session_history(session.session_id, Some(branch.branch_id), "child only", 10)
        .expect("root branch search");
    assert!(
        root_branch_matches.is_empty(),
        "branch-scoped search must not include sibling or child branches"
    );

    let all_branch_matches = store
        .search_session_history(session.session_id, None, "child only", 10)
        .expect("all branch search");
    assert_eq!(all_branch_matches.len(), 1);
    let lookup = |session_id, branch_id, message_id| {
        store
            .branch_message_by_id(session_id, branch_id, message_id)
            .unwrap()
    };
    let message_id = |event: &EventEnvelope| match &event.payload {
        EventPayload::MessageAppended { message } => message.message_id,
        _ => unreachable!(),
    };
    let inherited = child_lineage_matches
        .iter()
        .find(|hit| hit.event_id == parent_before.event_id)
        .unwrap();
    assert_eq!(inherited.message_id, Some(message_id(&parent_before)));
    assert!(
        lookup(
            session.session_id,
            child.branch_id,
            message_id(&parent_before)
        )
        .is_some()
    );
    assert!(
        lookup(
            session.session_id,
            child.branch_id,
            message_id(&parent_after)
        )
        .is_none()
    );
    let private_id = all_branch_matches[0].message_id.unwrap();
    assert!(lookup(session.session_id, branch.branch_id, private_id).is_none());

    let sibling = BranchRecord {
        branch_id: bt_core::BranchId::new(),
        ..child.clone()
    };
    store.create_branch(&sibling).unwrap();
    assert!(
        store
            .branch_message_by_id(session.session_id, sibling.branch_id, private_id)
            .unwrap()
            .is_none()
    );
    let (other, other_root) = sample_session();
    store.create_session(&other, &other_root).unwrap();
    assert!(
        store
            .branch_message_by_id(other.session_id, other_root.branch_id, private_id)
            .unwrap()
            .is_none()
    );
    assert_eq!(all_branch_matches[0].branch_id, child.branch_id);
}

struct TurnProjectionFixture {
    events: Vec<EventEnvelope>,
    first_turn: TurnId,
    second_turn: TurnId,
    unstarted_turn: TurnId,
    shell_call: ToolCallId,
    write_call: ToolCallId,
}

/// A realistic mixed sequence for the `turn_projection` read model: a failed
/// first turn with raw chunks, tool calls, approvals, a call-id reuse, a
/// session error, and a failed finish; a successful second turn whose
/// provenance event resolves its turn only through the payload; a turn
/// referenced only by envelope turn ids that never records boundary events;
/// and one event with no resolvable turn id at all.
fn turn_projection_fixture(
    session: &SessionRecord,
    branch: &BranchRecord,
) -> TurnProjectionFixture {
    let first_turn = TurnId::new();
    let second_turn = TurnId::new();
    let unstarted_turn = TurnId::new();
    let shell_call = ToolCallId::new("turn-proj-shell");
    let write_call = ToolCallId::new("turn-proj-write");

    let envelope = |span_kind: SpanKind, payload: EventPayload| {
        EventEnvelope::new(session.session_id, branch.branch_id, span_kind, payload)
    };

    let events = vec![
        // First turn: admitted user message precedes turn.started, which must
        // reset the projected event_seq_start.
        envelope(
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "run the build"),
            },
        )
        .with_turn_id(first_turn),
        turn_started_event(session, branch, first_turn),
        envelope(
            SpanKind::Llm,
            EventPayload::CompletionRequested {
                llm_call_ordinal: 1,
                provider: "openai-compatible".to_owned(),
                model: "o4-mini".to_owned(),
                message_count: 3,
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Llm,
            EventPayload::CompletionChunk {
                llm_call_ordinal: Some(1),
                deltas: Vec::new(),
                raw_chunk_index: Some(0),
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Llm,
            EventPayload::RawChunkPersisted {
                provider: "test".to_owned(),
                chunk_index: 0,
                stream: "response".to_owned(),
                llm_call_ordinal: Some(1),
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Llm,
            EventPayload::RawChunkPersisted {
                provider: "test".to_owned(),
                chunk_index: 1,
                stream: "response".to_owned(),
                llm_call_ordinal: Some(1),
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Tool,
            EventPayload::ToolCallRequested {
                call_id: shell_call.clone(),
                tool_name: "shell".to_owned(),
                arguments: serde_json::json!({"command": "pwd"}),
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Tool,
            EventPayload::ToolApprovalRequested {
                call_id: shell_call.clone(),
                tool_name: "shell".to_owned(),
                snapshot: None,
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Tool,
            EventPayload::ToolApprovalResolved {
                call_id: shell_call.clone(),
                tool_name: "shell".to_owned(),
                request_fingerprint: None,
                resolution: None,
                decision: ApprovalDecision::Approved {
                    decided_at: OffsetDateTime::now_utc(),
                    decided_by: "operator".to_owned(),
                    scope: ApprovalScope::Once,
                    source: ApprovalDecisionSource::Human,
                },
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Tool,
            EventPayload::ToolExecutionFinished {
                call_id: shell_call.clone(),
                tool_name: "shell".to_owned(),
                result: ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: shell_call.clone(),
                    tool_name: "shell".to_owned(),
                    is_error: false,
                    output: serde_json::json!({"stdout": "ok"}),
                    duration_ms: Some(3),
                },
            },
        )
        .with_turn_id(first_turn),
        // Provider reuses the call id for a new request: approval and
        // execution state must reset.
        envelope(
            SpanKind::Tool,
            EventPayload::ToolCallRequested {
                call_id: shell_call.clone(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({"path": "README.md"}),
            },
        )
        .with_turn_id(first_turn),
        // An approval that is never resolved keeps the turn's pending count.
        envelope(
            SpanKind::Tool,
            EventPayload::ToolApprovalRequested {
                call_id: write_call.clone(),
                tool_name: "write".to_owned(),
                snapshot: None,
            },
        )
        .with_turn_id(first_turn),
        envelope(
            SpanKind::Agent,
            EventPayload::SessionError {
                class: ErrorClass::Provider,
                code: "provider_unavailable".to_owned(),
                message: "stream disconnected".to_owned(),
                retryable: true,
            },
        )
        .with_turn_id(first_turn),
        // The failed finish carries no finish_reason and must overwrite the
        // session.error code with None, mirroring the historical fold.
        envelope(
            SpanKind::Agent,
            EventPayload::TurnFinished {
                turn_id: first_turn,
                provider: "test".to_owned(),
                model: "test-model".to_owned(),
                status: "failed".to_owned(),
                finish_reason: None,
                latency_ms: 1200,
            },
        )
        .with_turn_id(first_turn),
        // No resolvable turn id: must not touch the projection.
        envelope(
            SpanKind::Session,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "note outside any turn"),
            },
        ),
        // Second, successful turn.
        envelope(
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "try again"),
            },
        )
        .with_turn_id(second_turn),
        turn_started_event(session, branch, second_turn),
        // Provenance resolves its turn through the payload, not the envelope.
        envelope(
            SpanKind::Agent,
            EventPayload::TurnInstructionProvenanceRecorded {
                provenance: TurnInstructionProvenance {
                    turn_id: second_turn,
                    provider: "test".to_owned(),
                    model: "test-model".to_owned(),
                    settings_revision_id: default_settings_revision_id(),
                    core_prompt: InstructionDocument {
                        source: "data/prompts/00-core.md".to_owned(),
                        title: "00-core".to_owned(),
                        body: "Core harness prompt.".to_owned(),
                    },
                    provider_overlay: None,
                    instructions: Vec::new(),
                    rendered_system_prompt: "Core harness prompt.".to_owned(),
                },
            },
        ),
        envelope(
            SpanKind::Llm,
            EventPayload::CompletionRequested {
                llm_call_ordinal: 1,
                provider: "test".to_owned(),
                model: "test-model".to_owned(),
                message_count: 2,
            },
        )
        .with_turn_id(second_turn),
        envelope(
            SpanKind::Llm,
            EventPayload::CompletionFinished {
                serving_provider: None,
                llm_call_ordinal: 1,
                provider: "test".to_owned(),
                model: "test-model".to_owned(),
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 15,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: None,
                finish_reason: "stop".to_owned(),
                latency_ms: 40,
            },
        )
        .with_turn_id(second_turn),
        turn_finished_event(session, branch, second_turn),
        // A turn that never records boundary events: created by envelope turn
        // ids, provider/model filled by the completion.requested fallback,
        // finish reason retained from session.error.
        envelope(
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "one more"),
            },
        )
        .with_turn_id(unstarted_turn),
        envelope(
            SpanKind::Llm,
            EventPayload::CompletionRequested {
                llm_call_ordinal: 1,
                provider: "anthropic".to_owned(),
                model: "claude-sonnet".to_owned(),
                message_count: 2,
            },
        )
        .with_turn_id(unstarted_turn),
        envelope(
            SpanKind::Llm,
            EventPayload::SessionError {
                class: ErrorClass::Provider,
                code: "network_timeout".to_owned(),
                message: "request timed out".to_owned(),
                retryable: true,
            },
        )
        .with_turn_id(unstarted_turn),
    ];

    TurnProjectionFixture {
        events,
        first_turn,
        second_turn,
        unstarted_turn,
        shell_call,
        write_call,
    }
}

/// Reference implementation: a verbatim copy of the event-log fold that
/// `BelltowerRuntime::turn_history` performed before `turn_projection`
/// existed. The projection must reproduce this fold exactly.
fn reference_turn_history_fold(events: &[EventEnvelope]) -> Vec<TurnInspection> {
    fn payload_turn_id(payload: &EventPayload) -> Option<TurnId> {
        match payload {
            EventPayload::TurnStarted { turn_id, .. }
            | EventPayload::TurnFinished { turn_id, .. } => Some(*turn_id),
            EventPayload::TurnInstructionProvenanceRecorded { provenance } => {
                Some(provenance.turn_id)
            }
            _ => None,
        }
    }

    fn ensure_turn_summary<'a>(
        turns: &'a mut Vec<TurnInspection>,
        event: &EventEnvelope,
        turn_id: TurnId,
    ) -> &'a mut TurnInspection {
        if let Some(index) = turns.iter().position(|turn| turn.turn_id == turn_id) {
            return &mut turns[index];
        }

        turns.push(TurnInspection {
            turn_id,
            branch_id: event.branch_id,
            provider: String::new(),
            model: String::new(),
            message_count: 0,
            settings_revision_id: default_settings_revision_id(),
            started_at: event.occurred_at,
            finished_at: None,
            status: None,
            finish_reason: None,
            latency_ms: None,
            event_seq_start: event.seq_id,
            event_seq_end: event.seq_id,
            event_count: 0,
            pending_approval_count: 0,
            raw_chunk_count: 0,
            tool_calls: Vec::new(),
        });
        turns
            .last_mut()
            .expect("turn summary exists immediately after push")
    }

    fn ensure_turn_tool_call(
        turn: &mut TurnInspection,
        call_id: ToolCallId,
        tool_name: String,
    ) -> &mut TurnToolCallSummary {
        if let Some(index) = turn
            .tool_calls
            .iter()
            .position(|tool| tool.call_id == call_id)
        {
            return &mut turn.tool_calls[index];
        }

        turn.tool_calls.push(TurnToolCallSummary {
            call_id,
            tool_name,
            approval_status: None,
            execution_status: None,
        });
        turn.tool_calls
            .last_mut()
            .expect("tool call exists immediately after push")
    }

    fn reset_turn_tool_call(turn: &mut TurnInspection, call_id: ToolCallId, tool_name: String) {
        let tool = ensure_turn_tool_call(turn, call_id, tool_name.clone());
        tool.tool_name = tool_name;
        tool.approval_status = None;
        tool.execution_status = None;
    }

    let mut turns: Vec<TurnInspection> = Vec::new();

    for event in events {
        let Some(turn_id) = event.turn_id.or_else(|| payload_turn_id(&event.payload)) else {
            continue;
        };

        let turn = ensure_turn_summary(&mut turns, event, turn_id);
        turn.event_count += 1;
        if turn.event_seq_start.is_none() {
            turn.event_seq_start = event.seq_id;
        }
        turn.event_seq_end = event.seq_id.or(turn.event_seq_end);

        match &event.payload {
            EventPayload::TurnStarted {
                provider,
                model,
                message_count,
                settings_revision_id,
                ..
            } => {
                turn.provider = provider.clone();
                turn.model = model.clone();
                turn.message_count = *message_count;
                turn.settings_revision_id = *settings_revision_id;
                turn.started_at = event.occurred_at;
                turn.event_seq_start = event.seq_id;
            }
            EventPayload::CompletionRequested {
                llm_call_ordinal: _,
                provider,
                model,
                message_count,
            } => {
                if turn.provider.is_empty() {
                    turn.provider = provider.clone();
                }
                if turn.model.is_empty() {
                    turn.model = model.clone();
                }
                if turn.message_count == 0 {
                    turn.message_count = *message_count;
                }
            }
            EventPayload::SessionError { code, .. } => {
                if turn.finish_reason.is_none() {
                    turn.finish_reason = Some(code.clone());
                }
            }
            EventPayload::TurnFinished {
                provider,
                model,
                status,
                finish_reason,
                latency_ms,
                ..
            } => {
                turn.provider = provider.clone();
                turn.model = model.clone();
                turn.status = Some(status.clone());
                turn.finish_reason = finish_reason.clone();
                turn.latency_ms = Some(*latency_ms);
                turn.finished_at = Some(event.occurred_at);
            }
            EventPayload::RawChunkPersisted { .. } => {
                turn.raw_chunk_count += 1;
            }
            EventPayload::ToolCallRequested {
                call_id, tool_name, ..
            } => {
                reset_turn_tool_call(turn, call_id.clone(), tool_name.clone());
            }
            EventPayload::ToolApprovalRequested {
                call_id, tool_name, ..
            } => {
                let tool = ensure_turn_tool_call(turn, call_id.clone(), tool_name.clone());
                tool.approval_status = Some("pending".to_owned());
                turn.pending_approval_count += 1;
            }
            EventPayload::ToolApprovalResolved {
                call_id,
                tool_name,
                decision,
                ..
            } => {
                let tool = ensure_turn_tool_call(turn, call_id.clone(), tool_name.clone());
                tool.approval_status = Some(match decision {
                    ApprovalDecision::Approved { .. } => "approved".to_owned(),
                    ApprovalDecision::Denied { .. } => "denied".to_owned(),
                });
                if turn.pending_approval_count > 0 {
                    turn.pending_approval_count -= 1;
                }
            }
            EventPayload::ToolExecutionFinished {
                call_id,
                tool_name,
                result,
            } => {
                let tool = ensure_turn_tool_call(turn, call_id.clone(), tool_name.clone());
                tool.execution_status = Some(if result.is_error {
                    "error".to_owned()
                } else {
                    "completed".to_owned()
                });
            }
            _ => {}
        }
    }

    turns
}

#[test]
fn execution_window_reads_only_selected_turns_after_upgrade() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    let sid = session.session_id;
    store.create_session(&session, &branch).unwrap();
    let fixture = turn_projection_fixture(&session, &branch);
    store.append_events(&fixture.events).unwrap();
    // A repeated start is the latest event, but does not make this the newest turn.
    let mut late = turn_started_event(&session, &branch, fixture.first_turn);
    late.turn_id = None;
    store.append_event(&late).unwrap();
    let events = store.load_all_events(sid).unwrap();
    let selected: Vec<_> = events
        .iter()
        .filter(|e| crate::turn_projection::projected_turn_id(e) == Some(fixture.unstarted_turn))
        .cloned()
        .collect();
    let before = store.load_execution_window(sid, 1).unwrap();
    assert_eq!(before.events, selected);
    assert_eq!(before.total_events as usize, events.len());
    assert_eq!(
        before.event_counts.llm as usize,
        events
            .iter()
            .filter(|e| e.span_kind == SpanKind::Llm)
            .count()
    );

    // Reopen a pre-index database whose first selected event uses a historical UUID spelling.
    store
        .connection
        .execute_batch("DROP TABLE execution_event_index; DROP TABLE execution_span_counts;")
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE events SET event_json=json_set(event_json,'$.turn_id',?1) WHERE event_id=?2",
            rusqlite::params![
                fixture.unstarted_turn.to_string().to_uppercase(),
                selected[0].event_id.to_string()
            ],
        )
        .unwrap();
    crate::migration::migrate_claimed(&store.connection, store.node_claim.as_deref()).unwrap();
    let restored = store.load_execution_window(sid, 1).unwrap();
    assert_eq!(restored.events, selected);
    assert_eq!(restored.event_counts, before.event_counts);
    let two_turns = store.load_execution_window(sid, 2).unwrap();
    let expected: Vec<_> = [fixture.second_turn, fixture.unstarted_turn]
        .into_iter()
        .flat_map(|id| {
            events
                .iter()
                .filter(move |e| crate::turn_projection::projected_turn_id(e) == Some(id))
                .cloned()
        })
        .collect();
    assert_eq!(two_turns.events, expected);
    // An unreadable old request catches both a full event replay and a full cold billing scan.
    let old_request = events
        .iter()
        .find(|e| {
            e.turn_id == Some(fixture.first_turn)
                && matches!(e.payload, EventPayload::CompletionRequested { .. })
        })
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE events SET event_json='{}' WHERE event_id=?1",
            [old_request.event_id.to_string()],
        )
        .unwrap();
    assert_eq!(
        store.load_execution_window(sid, 1).unwrap().events,
        selected
    );
    assert!(store.load_execution_window(sid, 5).is_err());
    let empty = store.load_execution_window(sid, 0).unwrap();
    assert!(empty.events.is_empty());
    assert_eq!(empty.total_events, before.total_events);
}

#[test]
fn turn_projection_matches_replay_fold_reference() {
    let mut store = SqliteSessionStore::open_in_memory().expect("store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");

    let fixture = turn_projection_fixture(&session, &branch);
    store.append_events(&fixture.events).expect("append events");

    let stored_events = store
        .load_all_events(session.session_id)
        .expect("load events");
    let expected = reference_turn_history_fold(&stored_events);
    let actual = store
        .load_turn_projections(session.session_id)
        .expect("load projections");
    assert_eq!(actual, expected);

    // Pin the key semantics independently of the reference copy.
    assert_eq!(actual.len(), 3);

    let failed = &actual[0];
    assert_eq!(failed.turn_id, fixture.first_turn);
    assert_eq!(failed.branch_id, branch.branch_id);
    assert_eq!(failed.provider, "test");
    assert_eq!(failed.model, "test-model");
    assert_eq!(failed.message_count, 1);
    assert_eq!(failed.status.as_deref(), Some("failed"));
    assert_eq!(
        failed.finish_reason, None,
        "turn.finished must overwrite the session.error code, mirroring the replay fold"
    );
    assert_eq!(failed.latency_ms, Some(1200));
    assert!(failed.finished_at.is_some());
    assert_eq!(failed.raw_chunk_count, 2);
    assert_eq!(failed.pending_approval_count, 1);
    assert_eq!(failed.event_count, 14);
    let turn_started_seq = stored_events
        .iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted { turn_id, .. } if *turn_id == fixture.first_turn
            )
        })
        .and_then(|event| event.seq_id);
    assert!(turn_started_seq.is_some());
    assert_eq!(
        failed.event_seq_start, turn_started_seq,
        "turn.started resets event_seq_start past the admitted user message"
    );
    assert_eq!(failed.tool_calls.len(), 2);
    assert_eq!(failed.tool_calls[0].call_id, fixture.shell_call);
    assert_eq!(failed.tool_calls[0].tool_name, "read");
    assert_eq!(failed.tool_calls[0].approval_status, None);
    assert_eq!(failed.tool_calls[0].execution_status, None);
    assert_eq!(failed.tool_calls[1].call_id, fixture.write_call);
    assert_eq!(
        failed.tool_calls[1].approval_status.as_deref(),
        Some("pending")
    );
    assert_eq!(failed.tool_calls[1].execution_status, None);

    let completed = &actual[1];
    assert_eq!(completed.turn_id, fixture.second_turn);
    assert_eq!(completed.status.as_deref(), Some("completed"));
    assert_eq!(completed.finish_reason.as_deref(), Some("stop"));
    assert_eq!(completed.pending_approval_count, 0);
    assert!(completed.tool_calls.is_empty());

    let unstarted = &actual[2];
    assert_eq!(unstarted.turn_id, fixture.unstarted_turn);
    assert_eq!(unstarted.provider, "anthropic");
    assert_eq!(unstarted.model, "claude-sonnet");
    assert_eq!(unstarted.message_count, 2);
    assert_eq!(unstarted.status, None);
    assert_eq!(unstarted.finish_reason.as_deref(), Some("network_timeout"));
    assert_eq!(unstarted.latency_ms, None);
    assert!(unstarted.finished_at.is_none());
}

#[test]
fn reopening_without_rebuild_marker_recovers_turn_projection() {
    let file = NamedTempFile::new().expect("tempfile");
    let (session, branch) = sample_session();
    let fixture = turn_projection_fixture(&session, &branch);

    let baseline = {
        let mut store = SqliteSessionStore::open(file.path()).expect("store");
        store
            .create_session(&session, &branch)
            .expect("create session");
        store.append_events(&fixture.events).expect("append events");
        let baseline = store
            .load_turn_projections(session.session_id)
            .expect("baseline projection");
        assert_eq!(baseline.len(), 3);
        baseline
    };

    {
        let connection = rusqlite::Connection::open(file.path()).expect("raw connection");
        connection
            .execute("DELETE FROM turn_projection", [])
            .expect("clear projection");
        connection
            .execute(
                "DELETE FROM migration_metadata WHERE key = 'turn_projection_v2_rebuilt'",
                [],
            )
            .expect("clear marker");
    }

    let store = SqliteSessionStore::open(file.path()).expect("reopen store");
    let rebuilt = store
        .load_turn_projections(session.session_id)
        .expect("rebuilt projection");
    assert_eq!(rebuilt, baseline);
}

// ---------------------------------------------------------------------------
// Continuous export / hosted-registry invariants.
//
// A future hosted registry receives the SAME session exported and pushed
// repeatedly as it grows: events 1..N at t1, events 1..M (M > N) at t2, and
// so on, from many users, with pulls/imports/continuations on the other side.
// These tests pin the data-shape guarantees that scenario depends on:
// prefix-stable deterministic exports, append-only remote sync, content-
// derived identity, and compaction events behaving as ordinary appended
// evidence. Helpers and tests are prefixed continuous_export_.
// ---------------------------------------------------------------------------

fn continuous_export_append_turn(
    store: &mut SqliteSessionStore,
    session: &SessionRecord,
    branch: &BranchRecord,
    user_text: &str,
    llm_call_ordinal: u32,
    raw_bytes: &[u8],
) {
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, user_text),
            },
        ))
        .expect("append user message");
    let turn_id = TurnId::new();
    store
        .append_event(&turn_started_event(session, branch, turn_id))
        .expect("start turn");
    store
        .append_raw_chunk_with_event(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            Some(llm_call_ordinal),
            "openai-compatible",
            "completion",
            raw_bytes,
            |chunk_id| {
                Ok(EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::CompletionChunk {
                        llm_call_ordinal: Some(llm_call_ordinal),
                        deltas: Vec::new(),
                        raw_chunk_index: Some(chunk_id),
                    },
                )
                .with_turn_id(turn_id))
            },
        )
        .expect("append raw completion chunk");
    store
        .append_event(&turn_finished_event(session, branch, turn_id))
        .expect("finish turn");
}

/// A durable store containing one full turn (message, turn started,
/// completion chunk with raw provider bytes, turn finished): the state at t1.
fn continuous_export_growing_store() -> (NamedTempFile, SessionRecord, BranchRecord) {
    let file = NamedTempFile::new().expect("tempfile");
    let mut store = SqliteSessionStore::open(file.path()).expect("open store");
    let (session, branch) = sample_session();
    store
        .create_session(&session, &branch)
        .expect("create session");
    continuous_export_append_turn(
        &mut store,
        &session,
        &branch,
        "first question",
        1,
        b"raw-turn-1",
    );
    drop(store);
    (file, session, branch)
}

fn continuous_export_bundle(
    store_path: &std::path::Path,
    session_id: bt_core::SessionId,
) -> tempfile::TempDir {
    let store = SqliteSessionStore::open(store_path).expect("reopen store for export");
    let bundle_dir = tempdir().expect("bundle dir");
    store
        .export_session_bundle_directory(session_id, bundle_dir.path())
        .expect("export bundle");
    bundle_dir
}

/// Relative path -> bytes for every regular file under `root`.
fn continuous_export_dir_bytes(
    root: &std::path::Path,
) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        files: &mut std::collections::BTreeMap<String, Vec<u8>>,
    ) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("path under root")
                    .to_str()
                    .expect("utf-8 bundle path")
                    .replace(std::path::MAIN_SEPARATOR, "/");
                files.insert(relative, fs::read(&path).expect("file bytes"));
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    walk(root, root, &mut files);
    files
}

fn continuous_export_write_dir(
    root: &std::path::Path,
    files: &std::collections::BTreeMap<String, Vec<u8>>,
) {
    for (path, bytes) in files {
        let dest = root.join(path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(dest, bytes).expect("write file");
    }
}

fn continuous_export_bundle_records(bundle_dir: &std::path::Path) -> Vec<SessionBundleEventRecord> {
    fs::read_to_string(bundle_dir.join(SESSION_BT_EVENTS))
        .expect("events jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).expect("event record"))
        .collect()
}

fn continuous_export_manifest(bundle_dir: &std::path::Path) -> SessionBundleManifest {
    serde_json::from_slice(&fs::read(bundle_dir.join(SESSION_BT_MANIFEST)).expect("manifest bytes"))
        .expect("manifest json")
}

fn continuous_export_default_head_hash(bundle_dir: &std::path::Path) -> PortableHash {
    continuous_export_manifest(bundle_dir)
        .branches
        .iter()
        .find(|branch| branch.is_default)
        .and_then(|branch| branch.head.as_ref())
        .expect("default branch head")
        .event_hash
        .clone()
}

#[test]
fn continuous_export_prefix_stability_across_grown_exports() {
    let (file, session, branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);

    let mut store = SqliteSessionStore::open(file.path()).expect("reopen for growth");
    continuous_export_append_turn(
        &mut store,
        &session,
        &branch,
        "second question",
        2,
        b"raw-turn-2",
    );
    drop(store);
    let bundle_b = continuous_export_bundle(file.path(), session.session_id);

    // THE registry invariant: a later export of the same grown session must
    // extend the earlier export byte-for-byte (line-prefix property), so line
    // citations, incremental sync, and dedup stay valid across exports.
    let events_a = fs::read(bundle_a.path().join(SESSION_BT_EVENTS)).expect("events A");
    let events_b = fs::read(bundle_b.path().join(SESSION_BT_EVENTS)).expect("events B");
    assert!(
        events_b.starts_with(&events_a),
        "events.jsonl of the grown export must begin with the earlier export byte-for-byte"
    );
    assert!(events_b.len() > events_a.len());

    let raw_refs_a = fs::read(bundle_a.path().join(SESSION_BT_RAW_CHUNK_REFS)).expect("raw refs A");
    let raw_refs_b = fs::read(bundle_b.path().join(SESSION_BT_RAW_CHUNK_REFS)).expect("raw refs B");
    assert!(
        raw_refs_b.starts_with(&raw_refs_a),
        "raw_chunk_refs.jsonl must also be prefix-stable"
    );

    // Every event of A appears in B unchanged, at the same bundle-local
    // ordinal, with the same content-derived event_hash.
    let records_a = continuous_export_bundle_records(bundle_a.path());
    let records_b = continuous_export_bundle_records(bundle_b.path());
    assert_eq!(records_a.len(), 4);
    assert_eq!(records_b.len(), 8);
    for (index, record_a) in records_a.iter().enumerate() {
        let record_b = &records_b[index];
        assert_eq!(record_a.bundle_event_ordinal, index as u64);
        assert_eq!(record_b.bundle_event_ordinal, index as u64);
        assert_eq!(record_a.event_hash, record_b.event_hash);
        assert_eq!(record_a.event, record_b.event);
    }

    // Content-addressed blobs of A are a byte-identical subset of B.
    let files_a = continuous_export_dir_bytes(bundle_a.path());
    let files_b = continuous_export_dir_bytes(bundle_b.path());
    let content_files_a = files_a
        .iter()
        .filter(|(path, _)| path.starts_with("raw_chunks/") || path.starts_with("payloads/"))
        .collect::<Vec<_>>();
    assert!(!content_files_a.is_empty());
    for (path, bytes) in content_files_a {
        assert_eq!(
            files_b.get(path),
            Some(bytes),
            "content blob {path} must survive re-export unchanged"
        );
    }

    // The manifest range for the shared prefix keeps stable anchors. Note:
    // only ordinal_start/first_event_hash are stable; ordinal_end and
    // last_event_hash advance with growth, so EventRange is a boundary
    // descriptor, not a stable incremental-sync unit (see audit report).
    let manifest_a = continuous_export_manifest(bundle_a.path());
    let manifest_b = continuous_export_manifest(bundle_b.path());
    assert_eq!(manifest_a.event_ranges.len(), 1);
    assert_eq!(manifest_b.event_ranges.len(), 1);
    assert_eq!(
        manifest_a.event_ranges[0].ordinal_start,
        manifest_b.event_ranges[0].ordinal_start
    );
    assert_eq!(
        manifest_a.event_ranges[0].first_event_hash,
        manifest_b.event_ranges[0].first_event_hash
    );

    let diff = diff_session_bundle_directories(bundle_a.path(), bundle_b.path()).expect("diff");
    assert_eq!(
        diff.relationship,
        SessionBundleDiffRelationship::SameLineageUpdate
    );
    assert_eq!(diff.common_event_count, 4);
    assert_eq!(diff.left_only_event_count, 0);
    assert_eq!(diff.right_only_event_count, 4);
}

#[test]
fn continuous_export_incremental_push_advances_remote_and_pull_round_trips() {
    let (file, session, branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);
    let head_a = continuous_export_default_head_hash(bundle_a.path());
    let remote_dir = tempdir().expect("remote");

    let first_push =
        crate::push_session_bundle_directory(bundle_a.path(), remote_dir.path(), None, None)
            .expect("first push");
    assert!(first_push.copied_bundle);
    assert_eq!(first_push.previous_head, None);
    assert_eq!(first_push.new_head, head_a);

    let mut store = SqliteSessionStore::open(file.path()).expect("reopen for growth");
    continuous_export_append_turn(
        &mut store,
        &session,
        &branch,
        "second question",
        2,
        b"raw-turn-2",
    );
    drop(store);
    let bundle_b = continuous_export_bundle(file.path(), session.session_id);
    let head_b = continuous_export_default_head_hash(bundle_b.path());

    // Growing the session and pushing again with the current remote head as
    // the expected head must advance the remote coherently.
    let second_push = crate::push_session_bundle_directory(
        bundle_b.path(),
        remote_dir.path(),
        Some(branch.branch_id),
        Some(&head_a),
    )
    .expect("second push with matching expected head");
    assert!(second_push.copied_bundle);
    assert!(second_push.changed_remote_head);
    assert_eq!(second_push.previous_head, Some(head_a.clone()));
    assert_eq!(second_push.new_head, head_b);
    assert_ne!(second_push.bundle_hash, first_push.bundle_hash);

    // After the head advances both immutable snapshots still restore every original file.
    for (pushed, source) in [
        (&first_push, bundle_a.path()),
        (&second_push, bundle_b.path()),
    ] {
        let restored = tempdir().unwrap();
        crate::pull_session_bundle_snapshot(
            remote_dir.path(),
            session.session_id,
            restored.path(),
            None,
            Some(&pushed.bundle_hash),
        )
        .unwrap();
        assert_eq!(
            continuous_export_dir_bytes(restored.path()),
            continuous_export_dir_bytes(source)
        );
    }

    // Pull reproduces the grown head bundle; it validates and imports.
    let pulled_dir = tempdir().expect("pull dir");
    let pulled = crate::pull_session_bundle_directory(
        remote_dir.path(),
        session.session_id,
        pulled_dir.path(),
        None,
    )
    .expect("pull");
    assert_eq!(pulled.head_event_hash, head_b);
    assert_eq!(pulled.bundle_hash, second_push.bundle_hash);
    validate_session_bundle_directory(pulled_dir.path()).expect("pulled bundle validates");
    let mut imported = SqliteSessionStore::open_in_memory().expect("import store");
    imported
        .import_session_bundle_directory(pulled_dir.path())
        .expect("pulled bundle imports");
    assert_eq!(
        imported
            .load_all_events(session.session_id)
            .expect("imported events")
            .len(),
        8
    );
}

#[test]
fn continuous_export_idempotent_repush_of_same_bundle_is_a_noop() {
    // A periodic "push what I have" loop re-pushes unchanged sessions; that
    // must be a clean no-op, not an error and not a rewrite.
    let (file, session, _branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);
    let head_a = continuous_export_default_head_hash(bundle_a.path());
    let remote_dir = tempdir().expect("remote");

    let first =
        crate::push_session_bundle_directory(bundle_a.path(), remote_dir.path(), None, None)
            .expect("first push");
    let second =
        crate::push_session_bundle_directory(bundle_a.path(), remote_dir.path(), None, None)
            .expect("idempotent re-push");
    assert!(!second.copied_bundle);
    assert!(!second.changed_remote_head);
    assert_eq!(second.previous_head, Some(head_a.clone()));
    assert_eq!(second.new_head, head_a);
    assert_eq!(second.bundle_hash, first.bundle_hash);
}

#[test]
fn continuous_export_repush_of_grown_session_requires_expected_head() {
    // Every push after the first must present the current remote head; a
    // grown re-push without it is refused and the head does not move.
    let (file, session, branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);
    let head_a = continuous_export_default_head_hash(bundle_a.path());
    let remote_dir = tempdir().expect("remote");
    let first =
        crate::push_session_bundle_directory(bundle_a.path(), remote_dir.path(), None, None)
            .expect("first push");

    let mut store = SqliteSessionStore::open(file.path()).expect("reopen for growth");
    continuous_export_append_turn(
        &mut store,
        &session,
        &branch,
        "second question",
        2,
        b"raw-turn-2",
    );
    drop(store);
    let bundle_b = continuous_export_bundle(file.path(), session.session_id);

    let error =
        crate::push_session_bundle_directory(bundle_b.path(), remote_dir.path(), None, None)
            .expect_err("grown re-push without expected head must be refused");
    assert!(
        error.to_string().contains("pass --expected-head"),
        "unexpected error: {error}"
    );

    // The head did not move: pull still returns the first bundle.
    let pulled_dir = tempdir().expect("pull dir");
    let pulled = crate::pull_session_bundle_directory(
        remote_dir.path(),
        session.session_id,
        pulled_dir.path(),
        None,
    )
    .expect("pull after failed push");
    assert_eq!(pulled.bundle_hash, first.bundle_hash);
    assert_eq!(pulled.head_event_hash, head_a);

    let destination = tempdir().unwrap();
    assert!(
        crate::pull_session_bundle_snapshot(
            remote_dir.path(),
            session.session_id,
            destination.path(),
            None,
            Some(&continuous_export_manifest(bundle_b.path()).bundle_hash)
        )
        .is_err()
    );
    assert_eq!(fs::read_dir(destination.path()).unwrap().count(), 0);
}

#[test]
fn continuous_export_push_rejects_tampered_prefix_bundle() {
    // Simulated divergence-by-mutation: take an exported bundle, tamper one
    // mid-file event line's payload, and try to push the copy. The checksum
    // tree and per-event content hashes make this unpushable.
    let (file, session, _branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);
    let remote_dir = tempdir().expect("remote");
    let first =
        crate::push_session_bundle_directory(bundle_a.path(), remote_dir.path(), None, None)
            .expect("first push");

    let tampered_dir = tempdir().expect("tampered bundle dir");
    continuous_export_write_dir(
        tampered_dir.path(),
        &continuous_export_dir_bytes(bundle_a.path()),
    );
    let events_path = tampered_dir.path().join(SESSION_BT_EVENTS);
    let contents = fs::read_to_string(&events_path).expect("events jsonl");
    let mutated = contents.replace("first question", "poisoned question");
    assert_ne!(contents, mutated, "tamper target must exist");
    fs::write(&events_path, mutated).expect("write tampered events");

    let error =
        crate::push_session_bundle_directory(tampered_dir.path(), remote_dir.path(), None, None)
            .expect_err("tampered bundle must fail validation before any remote write");
    assert!(
        error.to_string().contains("mismatch"),
        "unexpected error: {error}"
    );

    // Validation failed before the remote was touched: head unchanged.
    let pulled_dir = tempdir().expect("pull dir");
    let pulled = crate::pull_session_bundle_directory(
        remote_dir.path(),
        session.session_id,
        pulled_dir.path(),
        None,
    )
    .expect("pull after rejected push");
    assert_eq!(pulled.bundle_hash, first.bundle_hash);
}

#[test]
fn continuous_export_push_rejects_divergent_history_rebinding_head() {
    // User 1 publishes session S.
    let (file, session, branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);
    let head_a = continuous_export_default_head_hash(bundle_a.path());
    let remote_dir = tempdir().expect("remote");
    crate::push_session_bundle_directory(bundle_a.path(), remote_dir.path(), None, None)
        .expect("first push");

    // A second store fabricates a DIFFERENT history under the same
    // session/branch ids. Its bundle is internally valid but shares no
    // event with the published prefix.
    let divergent_file = NamedTempFile::new().expect("tempfile");
    let mut divergent =
        SqliteSessionStore::open(divergent_file.path()).expect("open divergent store");
    divergent
        .create_session(&session, &branch)
        .expect("create divergent session");
    continuous_export_append_turn(
        &mut divergent,
        &session,
        &branch,
        "rewritten history",
        1,
        b"raw-divergent",
    );
    drop(divergent);
    let bundle_d = continuous_export_bundle(divergent_file.path(), session.session_id);
    assert_ne!(continuous_export_default_head_hash(bundle_d.path()), head_a);
    let diff = diff_session_bundle_directories(bundle_a.path(), bundle_d.path()).expect("diff");
    assert_eq!(
        diff.relationship,
        SessionBundleDiffRelationship::DifferentLineage
    );

    // Registry integrity guarantee: replacing an already-published history
    // must be rejected even when the pusher echoes the current head.
    let result = crate::push_session_bundle_directory(
        bundle_d.path(),
        remote_dir.path(),
        Some(branch.branch_id),
        Some(&head_a),
    );
    assert!(
        result.is_err(),
        "divergent re-push must be rejected, got {result:?}"
    );
}

#[test]
fn continuous_export_push_transports_only_new_content() {
    let (file, session, branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);
    let head_a = continuous_export_default_head_hash(bundle_a.path());
    let remote_dir = tempdir().expect("remote");
    crate::push_session_bundle_directory(bundle_a.path(), remote_dir.path(), None, None)
        .expect("first push");

    let mut store = SqliteSessionStore::open(file.path()).expect("reopen for growth");
    continuous_export_append_turn(
        &mut store,
        &session,
        &branch,
        "second question",
        2,
        b"raw-turn-2",
    );
    drop(store);
    let bundle_b = continuous_export_bundle(file.path(), session.session_id);
    crate::push_session_bundle_directory(
        bundle_b.path(),
        remote_dir.path(),
        Some(branch.branch_id),
        Some(&head_a),
    )
    .expect("second push");

    // Inspect physical stored payloads independently of the push receipt. One object
    // per distinct record/file, including every old and new byte of both ledgers.
    let db = rusqlite::Connection::open(remote_dir.path().join("content.sqlite")).unwrap();
    let actual: Vec<Vec<u8>> = db
        .prepare("SELECT bytes FROM objects")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    let mut expected = std::collections::BTreeSet::new();
    for dir in [bundle_a.path(), bundle_b.path()] {
        for (name, bytes) in continuous_export_dir_bytes(dir) {
            if name.ends_with(".jsonl") || name.ends_with(".json") {
                expected.extend(bytes.split_inclusive(|b| *b == b'\n').map(<[u8]>::to_vec));
            } else {
                expected.insert(bytes);
            }
        }
    }
    assert_eq!(actual.len(), expected.len(), "duplicate physical content");
    assert_eq!(
        actual
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        expected
    );
}

#[test]
fn continuous_export_import_rejects_cross_session_event_id_reuse_atomically() {
    // Two different users' sessions reuse the same event_id with different
    // content (event bytes always differ across sessions because the
    // envelope embeds session_id). The portable distinguisher is event_hash;
    // event_id is only guaranteed unique inside one store, where the
    // events.event_id UNIQUE constraint makes the second import fail
    // atomically instead of silently coexisting or overwriting.
    let shared_event_id = EventId::new();

    let file_one = NamedTempFile::new().expect("tempfile one");
    let mut store_one = SqliteSessionStore::open(file_one.path()).expect("store one");
    let (session_one, branch_one) = sample_session();
    store_one
        .create_session(&session_one, &branch_one)
        .expect("create session one");
    let mut event_one = EventEnvelope::new(
        session_one.session_id,
        branch_one.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "user one says hello"),
        },
    );
    event_one.event_id = shared_event_id;
    store_one
        .append_event(&event_one)
        .expect("append event one");
    drop(store_one);
    let bundle_one = continuous_export_bundle(file_one.path(), session_one.session_id);

    let file_two = NamedTempFile::new().expect("tempfile two");
    let mut store_two = SqliteSessionStore::open(file_two.path()).expect("store two");
    let (session_two, branch_two) = sample_session();
    store_two
        .create_session(&session_two, &branch_two)
        .expect("create session two");
    let mut event_two = EventEnvelope::new(
        session_two.session_id,
        branch_two.branch_id,
        SpanKind::Agent,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "user two says something else"),
        },
    );
    event_two.event_id = shared_event_id;
    store_two
        .append_event(&event_two)
        .expect("append event two");
    drop(store_two);
    let bundle_two = continuous_export_bundle(file_two.path(), session_two.session_id);

    // Same event_id, different bytes: the content-derived hashes differ.
    let hashes_one = bundle_event_hashes(bundle_one.path());
    let hashes_two = bundle_event_hashes(bundle_two.path());
    assert_eq!(hashes_one.len(), 1);
    assert_eq!(hashes_two.len(), 1);
    assert_ne!(
        hashes_one[0], hashes_two[0],
        "reused event_id must still be distinguishable by event_hash"
    );

    let mut destination = SqliteSessionStore::open_in_memory().expect("destination store");
    destination
        .import_session_bundle_directory(bundle_one.path())
        .expect("first import");
    destination
        .import_session_bundle_directory(bundle_two.path())
        .expect_err("second import reusing the event_id must be rejected");

    // Atomicity: the failed import leaves no partial session behind.
    assert!(
        destination
            .load_session(session_two.session_id)
            .expect("load session two")
            .is_none(),
        "failed import must not leave a partial session record"
    );
    assert!(
        destination
            .load_all_events(session_two.session_id)
            .expect("session two events")
            .is_empty(),
        "failed import must not leave partial events"
    );
    // Session one's evidence is untouched.
    assert_eq!(
        destination
            .load_all_events(session_one.session_id)
            .expect("session one events")
            .len(),
        1
    );
}

#[test]
fn context_compaction_checkpoint_compares_the_visible_predecessor_and_turn_owner() {
    use bt_core::{
        BranchId, CompactionId, ContextCompactionPhase, ContextCompactionStatus,
        ContextCompactionTrigger,
    };

    let file = NamedTempFile::new().expect("database file");
    let mut store = SqliteSessionStore::open(file.path()).expect("store");
    let (session, parent) = sample_session();
    store.create_session(&session, &parent).expect("session");
    let checkpoint = |branch: BranchId, id: CompactionId, previous: Option<CompactionId>| {
        EventEnvelope::new(
            session.session_id,
            branch,
            SpanKind::Chain,
            EventPayload::ContextCompacted {
                compaction_id: id,
                previous_compaction_id: previous,
                first_compaction_id: None,
                window_number: None,
                trigger: ContextCompactionTrigger::TokenBudget,
                phase: ContextCompactionPhase::PreTurn,
                status: ContextCompactionStatus::Completed,
                reason: None,
                provider: None,
                model: None,
                context_boundary_seq_id: None,
                summary_message_id: None,
                checkpoint: None,
                first_kept_message_id: None,
                first_kept_branch_id: None,
                first_kept_seq_id: None,
                latency_ms: None,
                summary: "checkpoint".into(),
                messages_before: 4,
                messages_after: 2,
                tokens_before: 900,
                tokens_after: 300,
                files_read: Vec::new(),
                files_modified: Vec::new(),
            },
        )
    };
    let inherited = CompactionId::new();
    let fork_point = checkpoint(parent.branch_id, inherited, None);
    let fork_event_id = fork_point.event_id;
    assert!(
        store
            .try_commit_context_compacted(fork_point)
            .unwrap()
            .is_some()
    );
    let child = BranchRecord {
        branch_id: BranchId::new(),
        session_id: session.session_id,
        parent_branch_id: Some(parent.branch_id),
        parent_event_id: Some(fork_event_id),
        head_event_id: None,
        summary: None,
        created_at: OffsetDateTime::now_utc(),
        is_default: false,
    };
    store.create_branch(&child).expect("fork");
    let later_parent = CompactionId::new();
    assert!(
        store
            .try_commit_context_compacted(checkpoint(
                parent.branch_id,
                later_parent,
                Some(inherited)
            ))
            .unwrap()
            .is_some()
    );
    let turn = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &child, turn))
        .unwrap();

    assert!(
        store
            .try_commit_context_compacted(
                checkpoint(child.branch_id, CompactionId::new(), Some(later_parent))
                    .with_turn_id(turn),
            )
            .unwrap()
            .is_none(),
        "the parent's checkpoint after the fork is invisible in the child"
    );
    let wrong_owner = store
        .try_commit_context_compacted(
            checkpoint(child.branch_id, CompactionId::new(), Some(inherited))
                .with_turn_id(TurnId::new()),
        )
        .expect_err("only the matching active turn can append");
    assert!(
        wrong_owner
            .to_string()
            .contains("does not own the active turn")
    );

    let mut second_store = SqliteSessionStore::open(file.path()).expect("second store");
    let candidates = [CompactionId::new(), CompactionId::new()]
        .map(|id| checkpoint(child.branch_id, id, Some(inherited)).with_turn_id(turn));
    let [first, second] = candidates;
    let start = std::sync::Barrier::new(2);
    let commits = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            start.wait();
            store
                .try_commit_context_compacted(first)
                .expect("first worker")
        });
        let second = scope.spawn(|| {
            start.wait();
            second_store
                .try_commit_context_compacted(second)
                .expect("second worker")
        });
        [first.join().unwrap(), second.join().unwrap()]
    });
    let commits = commits.into_iter().flatten().collect::<Vec<_>>();
    assert_eq!(commits.len(), 1);
    let [(published, published_seq)] = commits[0].events.as_slice() else {
        panic!("one checkpoint should be published");
    };
    assert_eq!(commits[0].seq_ids, [*published_seq]);

    let stored = store.load_all_events(session.session_id).unwrap();
    let mut checkpoints = stored
        .iter()
        .filter(|event| event.branch_id == child.branch_id && event.kind() == "context.compacted");
    let child_checkpoint = checkpoints.next().expect("one committed child checkpoint");
    assert_eq!(child_checkpoint.event_id, published.event_id);
    assert_eq!(child_checkpoint.seq_id, Some(*published_seq));
    assert!(checkpoints.next().is_none());
}

#[test]
fn continuous_export_prefix_stability_with_context_compacted_event() {
    use bt_core::ContextCompactionPhase::{PostTool, PreTurn};
    let kept = bt_core::MessageId::new();
    let checkpoint = bt_core::ContextCheckpoint {
        through_message_id: kept,
        through_event_id: None,
        message_ids: vec![kept],
        tool_previews: Vec::new(),
    };
    for (phase, checkpoint, version) in [
        (PreTurn, None, 1),
        (PostTool, None, 3),
        (PreTurn, Some(checkpoint.clone()), 3),
        (PostTool, Some(checkpoint), 3),
    ] {
        check_compaction_export(phase, checkpoint, version);
    }
}

fn check_compaction_export(
    phase: bt_core::ContextCompactionPhase,
    checkpoint: Option<bt_core::ContextCheckpoint>,
    expected_version: u32,
) {
    let (file, session, branch) = continuous_export_growing_store();
    let bundle_a = continuous_export_bundle(file.path(), session.session_id);

    let mut store = SqliteSessionStore::open(file.path()).expect("reopen for compaction");
    store
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Chain,
            EventPayload::ContextCompacted {
                compaction_id: bt_core::CompactionId::new(),
                window_number: None,
                previous_compaction_id: None,
                first_compaction_id: None,
                trigger: bt_core::ContextCompactionTrigger::TokenBudget,
                phase,
                status: bt_core::ContextCompactionStatus::Completed,
                reason: Some("token budget exceeded".to_owned()),
                provider: Some("test".to_owned()),
                model: Some("test-model".to_owned()),
                context_boundary_seq_id: Some(3),
                summary_message_id: None,
                checkpoint: checkpoint.clone(),
                first_kept_message_id: None,
                first_kept_branch_id: Some(branch.branch_id),
                first_kept_seq_id: Some(2),
                latency_ms: Some(5),
                summary: "compacted early turns".to_owned(),
                messages_before: 4,
                messages_after: 2,
                tokens_before: 900,
                tokens_after: 300,
                files_read: Vec::new(),
                files_modified: Vec::new(),
            },
        ))
        .expect("append compaction event");
    continuous_export_append_turn(
        &mut store,
        &session,
        &branch,
        "post-compaction question",
        2,
        b"raw-turn-2",
    );
    drop(store);
    let bundle_b = continuous_export_bundle(file.path(), session.session_id);

    assert_eq!(
        continuous_export_manifest(bundle_a.path()).schema_version,
        1
    );
    assert_eq!(
        continuous_export_manifest(bundle_b.path()).schema_version,
        expected_version
    );
    let events_a = fs::read(bundle_a.path().join(SESSION_BT_EVENTS)).expect("events A");
    let events_b = fs::read(bundle_b.path().join(SESSION_BT_EVENTS)).expect("events B");
    assert!(
        events_b.starts_with(&events_a),
        "a mid-stream context.compacted event must not disturb the exported prefix"
    );

    let records_b = continuous_export_bundle_records(bundle_b.path());
    assert_eq!(records_b.len(), 9);
    let compacted = &records_b[4];
    assert_eq!(compacted.event_kind, "context.compacted");
    let PortableEventPayload::ContextCompacted {
        summary,
        checkpoint: exported_checkpoint,
        ..
    } = &compacted.event.payload
    else {
        panic!("expected portable context compaction payload");
    };
    assert_eq!(exported_checkpoint, &checkpoint);
    assert_eq!(summary, "compacted early turns");
    let portable_payload =
        serde_json::to_value(&compacted.event.payload).expect("portable payload value");
    let portable_compaction = &portable_payload["ContextCompacted"];
    assert!(portable_compaction.get("context_boundary_seq_id").is_none());
    assert!(portable_compaction.get("first_kept_seq_id").is_none());

    validate_session_bundle_directory(bundle_b.path()).expect("compacted bundle validates");
    let mut imported = SqliteSessionStore::open_in_memory().expect("import store");
    imported
        .import_session_bundle_directory(bundle_b.path())
        .expect("compacted bundle imports");
    let reexport = tempdir().unwrap();
    imported
        .export_session_bundle_directory(session.session_id, reexport.path())
        .unwrap();
    assert_eq!(
        continuous_export_dir_bytes(bundle_b.path()),
        continuous_export_dir_bytes(reexport.path())
    );
    let imported_events = imported
        .load_all_events(session.session_id)
        .expect("imported events");
    let imported_compacted = imported_events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::ContextCompacted {
                context_boundary_seq_id,
                first_kept_seq_id,
                summary,
                ..
            } => Some((
                *context_boundary_seq_id,
                *first_kept_seq_id,
                summary.clone(),
            )),
            _ => None,
        })
        .expect("imported compaction event");
    // Store-local seq refs are transport-only and intentionally dropped on
    // export; after import they are None. Portable compaction boundaries
    // must therefore ride in message-id/branch-id fields, never seq ids.
    assert_eq!(imported_compacted.0, None);
    assert_eq!(imported_compacted.1, None);
    assert_eq!(imported_compacted.2, "compacted early turns");
}

#[test]
fn observed_capture_is_atomic_and_rejects_stale_heads() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let raw = super::RawChunkInsert {
        session_id: session.session_id,
        branch_id: branch.branch_id,
        turn_id: None,
        llm_call_ordinal: None,
        event_id: None,
        provider: "codex".into(),
        stream_name: "source".into(),
        content: b"original\xff\n".to_vec(),
    };
    let event = |index| {
        Ok(EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Session,
            EventPayload::RawChunkPersisted {
                provider: "codex".into(),
                chunk_index: index,
                stream: "source".into(),
                llm_call_ordinal: None,
            },
        ))
    };
    assert!(
        store
            .append_observed_chunk(&raw, 0, |_| Err(BelltowerError::InvalidState(
                "injected construction failure".into()
            )))
            .is_err()
    );
    assert!(
        store
            .load_all_raw_chunks(session.session_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .load_all_events(session.session_id)
            .unwrap()
            .is_empty()
    );
    let seq = store.append_observed_chunk(&raw, 0, event).unwrap();
    assert!(store.append_observed_chunk(&raw, 0, event).is_err());
    assert_eq!(store.load_all_events(session.session_id).unwrap().len(), 1);
    assert_eq!(
        store.load_all_raw_chunks(session.session_id).unwrap()[0].content,
        raw.content
    );
    assert!(
        store
            .append_observed_chunk(&raw, seq, |_| Ok(EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Session,
                EventPayload::SessionEnded {
                    reason: "not a capture".into()
                }
            )))
            .is_err()
    );
    assert_eq!(
        store.load_all_raw_chunks(session.session_id).unwrap().len(),
        1
    );
    assert_eq!(store.load_all_events(session.session_id).unwrap().len(), 1);
    assert!(store.load_unfinished_turns().unwrap().is_empty());
}

#[test]
fn durable_recorder_store_uses_full_sync() {
    let directory = tempdir().unwrap();
    let store = SqliteSessionStore::open_durable(directory.path().join("recorder.sqlite")).unwrap();
    let sync: i64 = store
        .connection
        .query_row("PRAGMA synchronous", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sync, 2);
}

#[test]
fn a_stale_queue_clear_cannot_overwrite_dispatch() {
    let (session, branch) = sample_session();
    let (sid, bid) = (session.session_id, branch.branch_id);
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    store.create_session(&session, &branch).unwrap();
    let turn = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn))
        .unwrap();
    let mut queued = queued_message_event(&session, &branch, "follow up");
    let EventPayload::SessionQueuedMessageEnqueued { message, .. } = &queued.payload else {
        unreachable!()
    };
    queued.event_id = EventId(message.message_id.0);
    store.append_event(&queued).unwrap();

    // Force the former read / dispatch / stale drop interleaving without sleeps.
    let stale = store.load_pending_queued_messages(sid).unwrap().remove(0);
    store
        .admit_active_followups(sid, bid, turn, session.settings_revision_id)
        .unwrap();
    let before = store.load_all_events(sid).unwrap();
    let drop = EventEnvelope::new(
        sid,
        bid,
        SpanKind::Agent,
        EventPayload::SessionQueuedMessageResolved {
            queue_event_id: stale.queue_event_id,
            outcome: bt_core::QueuedMessageResolutionOutcome::Dropped,
            reason: None,
        },
    );
    let result = store.append_event(&drop);
    assert_eq!(
        store
            .user_message_receipt(sid, bid, &stale.message)
            .unwrap(),
        Some(crate::UserMessageReceipt::Dispatched)
    );
    assert!(result.is_err());
    assert_eq!(store.load_all_events(sid).unwrap(), before);
}

#[test]
fn a_copied_workspace_cannot_retry_historical_queue_entries() {
    let (session, branch) = sample_session();
    let (sid, bid) = (session.session_id, branch.branch_id);
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    store.create_session(&session, &branch).unwrap();
    let mut queued = queued_message_event(&session, &branch, "historical message");
    let EventPayload::SessionQueuedMessageEnqueued { message, .. } = &queued.payload else {
        unreachable!()
    };
    queued.event_id = EventId(message.message_id.0);
    store.append_event(&queued).unwrap();
    let fork = EventEnvelope::new(
        sid,
        bt_core::BranchId::new(),
        SpanKind::Chain,
        EventPayload::BranchCreated {
            parent_branch_id: Some(bid),
            parent_event_id: Some(queued.event_id),
        },
    )
    .with_attribute(
        crate::SESSION_BT_FORK_WORKSPACE_ATTR,
        serde_json::json!({"project_root":"/tmp/copy","files":[]}),
    );
    let copied = BranchRecord {
        branch_id: fork.branch_id,
        parent_branch_id: Some(bid),
        parent_event_id: Some(queued.event_id),
        is_default: false,
        ..branch
    };
    store
        .fork_branch(&copied, fork, true, vec![], vec![])
        .unwrap();
    assert!(store.load_pending_queued_messages(sid).unwrap().is_empty());
    let error = store.user_message_receipt(sid, bid, message).unwrap_err();
    assert!(matches!(error, BelltowerError::Protocol(_)), "{error}");
}

#[test]
fn a_busy_turn_claims_compatible_followups_once_and_preserves_the_author() {
    let (session, branch) = sample_session();
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    store.create_session(&session, &branch).unwrap();
    let turn = TurnId::new();
    store
        .append_event(&turn_started_event(&session, &branch, turn))
        .unwrap();
    let mut first = queued_message_event(&session, &branch, "check the result");
    let second = queued_message_event(&session, &branch, "report your check");
    if let EventPayload::SessionQueuedMessageEnqueued { message, .. } = &mut first.payload {
        message.participant = Some("Mira".to_owned().try_into().unwrap());
    }
    let mut next_model = queued_message_event(&session, &branch, "ask another model");
    if let EventPayload::SessionQueuedMessageEnqueued {
        settings_revision_id,
        ..
    } = &mut next_model.payload
    {
        *settings_revision_id += 1;
    }
    store.append_events(&[first, second, next_model]).unwrap();
    assert!(
        store
            .admit_active_followups(session.session_id, branch.branch_id, TurnId::new(), 1)
            .is_err()
    );
    let claimed = store
        .admit_active_followups(
            session.session_id,
            branch.branch_id,
            turn,
            session.settings_revision_id,
        )
        .unwrap();
    assert_eq!(claimed.len(), 4);
    assert!(
        matches!(&claimed[1].0.payload,EventPayload::MessageAppended { message } if message.participant.as_ref().is_some_and(|name| name.to_string()=="Mira"))
    );
    assert!(
        store
            .admit_active_followups(
                session.session_id,
                branch.branch_id,
                turn,
                session.settings_revision_id
            )
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .load_pending_queued_messages(session.session_id)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn historic_image_snapshot_reexports_exactly_and_new_work_uses_v2() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let append = |store: &mut SqliteSessionStore, message| {
        store
            .append_event(&EventEnvelope::new(
                session.session_id,
                branch.branch_id,
                SpanKind::Session,
                EventPayload::MessageAppended { message },
            ))
            .unwrap();
    };
    let image =
        bt_core::ImageInput::from_bytes(include_bytes!("../../../../fixtures/images/pixel.gif"))
            .unwrap();
    append(
        &mut store,
        Message::from_part(Role::User, bt_core::MessagePart::Image { image }),
    );
    let historical = tempdir().unwrap();
    let mut manifest = store
        .export_session_bundle_directory(session.session_id, historical.path())
        .unwrap();
    assert_eq!(manifest.schema_version, 2);
    // Recreate the encoding used by development builds before image events were versioned.
    let checksums_path = historical.path().join(SESSION_BT_CHECKSUMS);
    let mut checksums: crate::SessionBundleChecksums =
        serde_json::from_slice(&fs::read(&checksums_path).unwrap()).unwrap();
    checksums.schema_version = 1;
    let bytes = serde_json::to_vec_pretty(&checksums).unwrap();
    manifest.schema_version = 1;
    manifest.bundle_hash = test_hash_bytes(&bytes);
    manifest.branches[0].head.as_mut().unwrap().bundle_hash = Some(manifest.bundle_hash.clone());
    fs::write(checksums_path, bytes).unwrap();
    fs::write(
        historical.path().join(SESSION_BT_MANIFEST),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let mut imported = SqliteSessionStore::open_in_memory().unwrap();
    imported
        .import_session_bundle_directory(historical.path())
        .unwrap();
    let copy = tempdir().unwrap();
    imported
        .export_session_bundle_directory(session.session_id, copy.path())
        .unwrap();
    assert_eq!(
        continuous_export_dir_bytes(historical.path()),
        continuous_export_dir_bytes(copy.path())
    );
    append(&mut imported, Message::text(Role::User, "Follow-up"));
    let continued = tempdir().unwrap();
    let next = imported
        .export_session_bundle_directory(session.session_id, continued.path())
        .unwrap();
    assert_eq!(next.schema_version, 2);
    assert!(
        bundle_event_hashes(continued.path()).starts_with(&bundle_event_hashes(historical.path()))
    );
    validate_session_bundle_directory(continued.path()).unwrap();
}

#[test]
fn portable_verification_checks_image_references_inside_recorded_requests() {
    let image =
        bt_core::ImageInput::from_bytes(include_bytes!("../../../../fixtures/images/pixel.gif"))
            .unwrap();
    let mut reference = image.clone();
    reference.data = None;
    let parts = [
        (
            serde_json::json!({"Image":{"image":reference}}),
            Some("missing captured session image"),
        ),
        (
            serde_json::json!({"ToolResult":{"result":{"images":[image]}}}),
            Some("inline data"),
        ),
        (
            serde_json::json!({"ToolResult":{"result":{"output":{"Image":{"image":image}}}}}),
            None,
        ),
    ];
    for (part, expected_error) in parts {
        let mut store = SqliteSessionStore::open_in_memory().unwrap();
        let (session, branch) = sample_session();
        store.create_session(&session, &branch).unwrap();
        let turn = TurnId::new();
        let manifest: ContextManifest = serde_json::from_value(serde_json::json!({
            "turn_id":turn, "branch_id":branch.branch_id, "llm_call_ordinal":1,
            "model":"vision", "provider":"local", "messages":[], "tools":[], "compacted":false,
            "system_prompt":{"present":false,"char_count":0},
            "request":{"messages":[{"message_id":bt_core::MessageId::new(),"parts":[part]}]}
        }))
        .unwrap();
        store
            .append_event(
                &EventEnvelope::new(
                    session.session_id,
                    branch.branch_id,
                    SpanKind::Llm,
                    EventPayload::TurnContextManifestRecorded { manifest },
                )
                .with_turn_id(turn),
            )
            .unwrap();
        let dir = tempdir().unwrap();
        let manifest = store
            .export_session_bundle_directory(session.session_id, dir.path())
            .unwrap();
        assert_eq!(
            manifest.schema_version,
            if expected_error.is_some() { 2 } else { 1 }
        );
        let verified = validate_session_bundle_directory(dir.path());
        match expected_error {
            Some(expected) => assert!(verified.unwrap_err().to_string().contains(expected)),
            None => {
                verified.unwrap();
            }
        }
    }
}
