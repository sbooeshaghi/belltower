use super::support::completion_cost_breakdown;
use super::{
    BelltowerRuntime, BudgetEnforcementOutcome, PostTurnControlAction, UserMessageAdmission,
};
use crate::{TurnAdapterFuture, TurnExecutionAdapters, TurnRunRequest};
use bt_core::traits::{BoxFuture, BoxStream, Provider};
use bt_core::{
    ApprovalDecision, ApprovalDecisionSource, ApprovalRequest, ApprovalRequirement, ApprovalScope,
    BelltowerConfig, BelltowerError, BudgetConfig, CompletionRequest, CompletionSummary,
    ConnectionDescriptor, ConnectionId, ConnectionStatus, ContextCompactionPhase,
    ContextCompactionStatus, ContextCompactionTrigger, ContextManifest, ContextMessageSourceRef,
    EventEnvelope, EventPayload, FinishReason, InstructionDocument, Message, MessagePart, PlanItem,
    PlanStatus, RelatedSessionDeliveryMode, RelatedSessionMessageDirection,
    RelatedSessionMessageKind, RelatedSessionMessageStatus, Role, SessionRuntimeState,
    SessionToolMode, SpanKind, TokenUsage, ToolCall, ToolCallId, ToolDisplayGroup,
    ToolExecutionMode, ToolInterruptBehavior, ToolMetadata, ToolOperationContext,
    ToolOperationInitiator, ToolResultEnvelope, ToolRiskClass, TurnId, TurnInstructionProvenance,
    TurnStartSource,
};
use bt_session::SqliteSessionStore;
use bt_tools::BuiltInToolRegistry;
use serde_json::json;
use std::{sync::Arc, thread, time::Duration};
use tempfile::NamedTempFile;
use time::OffsetDateTime;

impl BelltowerRuntime {
    fn resumable_approval_call(
        &self,
        session: bt_core::SessionId,
        call: ToolCallId,
        name: &str,
    ) -> bt_core::Result<Option<crate::runtime::ResumableToolCall>> {
        let Some(prompt) = self
            .pending_approvals(session)?
            .into_iter()
            .find(|p| p.call_id == call && p.tool_name == name)
        else {
            return Ok(None);
        };
        self.pending_tool_at(session, call, Some(name), prompt.request_seq)
    }

    fn resumable_input_call(
        &self,
        session: bt_core::SessionId,
        call: ToolCallId,
    ) -> bt_core::Result<Option<crate::runtime::ResumableToolCall>> {
        let Some(prompt) = self
            .pending_inputs(session)?
            .into_iter()
            .find(|p| p.call_id == call)
        else {
            return Ok(None);
        };
        self.pending_tool_at(session, call, None, prompt.request_seq)
    }
}

fn approval_request(
    session_id: bt_core::SessionId,
    call_id: &str,
    tool_name: &str,
    arguments: serde_json::Value,
) -> ApprovalRequest {
    ApprovalRequest {
        registry_schema_hash: None,
        session_id,
        call_id: ToolCallId::new(call_id),
        tool_name: tool_name.to_owned(),
        arguments,
        requirement: ApprovalRequirement::Always,
        tool_metadata: ToolMetadata {
            risk_class: ToolRiskClass::High,
            is_read_only: false,
            is_concurrency_safe: false,
            interrupt_behavior: ToolInterruptBehavior::TerminateProcess,
            execution_mode: ToolExecutionMode::Immediate,
            should_defer: false,
            catalogue_tags: Vec::new(),
            display_group: ToolDisplayGroup::Execution,
        },
        requested_at: OffsetDateTime::now_utc(),
    }
}

fn assert_cost_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-12,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn chat_image_survives_restart_and_bundle_import_and_stays_scoped_to_its_session() {
    use bt_session::{
        PortableSessionBundleExporter, PortableSessionBundleImporter, SqliteSessionStore,
    };
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.sqlite");
    let config = BelltowerConfig::from_embedded().unwrap();
    let runtime = BelltowerRuntime::open(config.clone(), &path).unwrap();
    let create = || {
        runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("openai"),
                None,
                SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap()
    };
    let (one, branch) = create();
    let (two, _) = create();
    let bytes = include_bytes!("../../../../fixtures/images/pixel.gif");
    let image = bt_core::ImageInput::from_bytes(bytes).unwrap();
    let id = bt_core::MessageId::new();
    let post = || {
        runtime.post_chat(
            one.session_id,
            branch.branch_id,
            id,
            "Ada".to_owned().try_into().unwrap(),
            String::new(),
            vec![image.clone()],
            Some([("Ada".into(), "Ada Lovelace".into())].into()),
        )
    };
    let mut events = runtime.subscribe();
    assert_eq!(post().unwrap(), post().unwrap());
    let committed: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let evidence = committed
        .iter()
        .position(|e| matches!(e.payload, EventPayload::RawChunkPersisted { .. }))
        .unwrap();
    assert!(
        matches!(&committed[evidence + 1].payload, EventPayload::MessageAppended { message } if message.images().all(|image| image.data.is_none()))
    );
    let mut other_pixels = bytes.to_vec();
    other_pixels[13] = 127; // Change the first palette entry in the valid one-pixel fixture.
    let other_image = bt_core::ImageInput::from_bytes(&other_pixels).unwrap();
    let attempt = |message_id, images| {
        runtime.post_chat(
            one.session_id,
            branch.branch_id,
            message_id,
            "Ada".to_owned().try_into().unwrap(),
            String::new(),
            images,
            Some([("Ada".into(), "Rejected".into())].into()),
        )
    };
    assert!(attempt(id, vec![other_image.clone()]).is_err());
    let mut invalid = image.clone();
    invalid.hash = other_image.hash.clone();
    assert!(
        attempt(
            bt_core::MessageId::new(),
            vec![other_image.clone(), invalid]
        )
        .is_err()
    );
    assert!(events.try_recv().is_err());
    runtime
        .configure_session_budget(
            one.session_id,
            branch.branch_id,
            BudgetConfig {
                max_turns: Some(0),
                ..Default::default()
            },
        )
        .unwrap();
    let rejected = Message::from_part(
        Role::User,
        MessagePart::Image {
            image: other_image.clone(),
        },
    );
    assert!(
        runtime
            .admit_user_message(&one, &branch, rejected)
            .unwrap_err()
            .to_string()
            .contains("budget")
    );
    assert!(
        runtime
            .image_bytes(one.session_id, &other_image.hash)
            .is_err()
    );
    let history = runtime
        .messages(one.session_id, Some(branch.branch_id))
        .unwrap();
    let recorded = history.iter().flat_map(Message::images).next().unwrap();
    assert_eq!(recorded.hash, image.hash);
    assert!(recorded.data.is_none());
    assert!(runtime.image_bytes(two.session_id, &recorded.hash).is_err());
    drop(runtime);
    let reopened = BelltowerRuntime::open(config, &path).unwrap();
    assert_eq!(
        reopened
            .image_bytes(one.session_id, &recorded.hash)
            .unwrap(),
        bytes
    );
    assert_eq!(
        reopened
            .participant_directory(one.session_id)
            .unwrap()
            .unwrap()["Ada"],
        "Ada Lovelace"
    );
    assert!(
        reopened
            .participant_directory(two.session_id)
            .unwrap()
            .is_none()
    );
    drop(reopened);
    let source = SqliteSessionStore::open(&path).unwrap();
    assert_eq!(source.load_all_raw_chunks(one.session_id).unwrap().len(), 1);
    let bundle = temp.path().join("bundle");
    source
        .export_session_bundle_directory(one.session_id, &bundle)
        .unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["schema_version"], 2);
    assert_eq!(
        std::fs::read_dir(bundle.join("raw_chunks"))
            .unwrap()
            .count(),
        1
    );
    let mut imported = SqliteSessionStore::open_in_memory().unwrap();
    imported.import_session_bundle_directory(&bundle).unwrap();
    assert_eq!(
        imported
            .load_image_bytes(one.session_id, &image.hash)
            .unwrap()
            .unwrap(),
        bytes
    );
}

#[test]
fn invalid_tool_media_closes_the_turn_and_keeps_a_queued_image() {
    let file = NamedTempFile::new().unwrap();
    let runtime =
        BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), file.path()).unwrap();
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("test".into()),
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let UserMessageAdmission::Started(turn) = runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "Read the figure"),
        )
        .unwrap()
    else {
        panic!("expected an active turn")
    };
    let pixels = include_bytes!("../../../../fixtures/images/pixel.gif");
    let image = bt_core::ImageInput::from_bytes(pixels).unwrap();
    let queued = Message::from_part(
        Role::User,
        MessagePart::Image {
            image: image.clone(),
        },
    );
    assert!(matches!(
        runtime
            .admit_user_message(&session, &branch, queued)
            .unwrap(),
        UserMessageAdmission::Queued { position: 1 }
    ));
    let mut invalid = image.clone();
    invalid.data = Some("invalid".into());
    let result = ToolResultEnvelope {
        images: vec![invalid],
        call_id: ToolCallId::new("read-figure"),
        tool_name: "read".into(),
        is_error: false,
        output: json!({"path":"figure.gif"}),
        duration_ms: None,
    };
    let error = runtime
        .record_tool_terminal_transition(
            session.session_id,
            branch.branch_id,
            turn.turn_id(),
            result.clone(),
            Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: result.clone(),
                },
            ),
        )
        .unwrap_err();
    runtime
        .record_turn_failure_transition(
            session.session_id,
            branch.branch_id,
            "openai",
            "test",
            turn.turn_id(),
            vec![result],
            &error,
            0,
        )
        .unwrap();
    let history = runtime.all_events(session.session_id).unwrap();
    let terminal: Vec<_> = history
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::ToolExecutionFinished { result, .. } => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(terminal.len(), 1);
    assert!(terminal[0].is_error && terminal[0].images.is_empty());
    assert_eq!(terminal[0].output["reported_output"]["path"], "figure.gif");
    assert!(history.iter().any(
        |e| matches!(&e.payload, EventPayload::TurnFinished { status, .. } if status == "failed")
    ));
    assert!(history.iter().any(
        |e| matches!(&e.payload, EventPayload::SessionQueuedMessageEnqueued { message, .. }
        if message.images().any(|i| i.hash == image.hash && i.data.is_none()))
    ));
    assert_eq!(
        runtime
            .image_bytes(session.session_id, &image.hash)
            .unwrap(),
        pixels
    );
}

#[test]
fn concurrent_runtime_commits_publish_in_canonical_sequence_order() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = Arc::new(BelltowerRuntime::open(config, file.path()).expect("runtime"));
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("event-order".to_owned()),
            None,
        )
        .expect("session creation");
    let turn = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn,
            "openai".into(),
            "o4-mini".into(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .unwrap();
    let cursor = runtime
        .all_events(session.session_id)
        .unwrap()
        .last()
        .unwrap()
        .seq_id;
    let connection = runtime.connection(&session.connection_id).unwrap();
    let mut receiver = runtime.subscribe();

    let writer_count = 32;
    let barrier = Arc::new(std::sync::Barrier::new(writer_count));
    let handles = (0..writer_count)
        .map(|index| {
            let runtime = Arc::clone(&runtime);
            let barrier = Arc::clone(&barrier);
            let session = session.clone();
            let branch = branch.clone();
            let connection = connection.clone();
            thread::spawn(move || {
                barrier.wait();
                let text = format!("concurrent-{index}");
                match index % 3 {
                    0 => {
                        runtime
                            .append_message(&session, &branch, Role::User, text)
                            .unwrap();
                    }
                    1 => {
                        runtime
                            .record_raw_chunk(
                                session.session_id,
                                branch.branch_id,
                                connection.provider,
                                "response".into(),
                                Some(1),
                                text.as_bytes(),
                                Some(turn),
                            )
                            .unwrap();
                    }
                    _ => {
                        runtime
                            .record_live_completion_chunk(
                                &session,
                                &branch,
                                &connection,
                                turn,
                                &bt_core::CompletionChunk {
                                    response_model: None,
                                    reported_cost_usd: None,
                                    serving_provider: None,
                                    llm_call_ordinal: Some(1),
                                    deltas: vec![bt_core::CompletionDelta::AppendText {
                                        text: text.clone(),
                                    }],
                                    usage: None,
                                    raw: Some(json!({"content": text})),
                                },
                            )
                            .unwrap();
                    }
                }
            })
        })
        .collect::<Vec<_>>();

    for handle in handles {
        handle.join().expect("writer thread");
    }
    let committed = runtime
        .replay_events_after(session.session_id, cursor, 100)
        .unwrap();
    assert_eq!(committed.len(), writer_count + writer_count / 3);
    let published: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
    assert_eq!(published, committed);
}

struct FailingProviderPreflightAdapters;

struct CancelThenErrorProvider {
    runtime: Arc<BelltowerRuntime>,
    session_id: bt_core::SessionId,
    branch_id: bt_core::BranchId,
}

impl Provider for CancelThenErrorProvider {
    fn provider_id(&self) -> &str {
        "cancel-then-error"
    }

    fn validate(&self) -> BoxFuture<'_, bt_core::Result<ConnectionStatus>> {
        Box::pin(async { Ok(ConnectionStatus::Healthy) })
    }

    fn stream_completion(
        &self,
        _request: CompletionRequest,
    ) -> BoxFuture<'_, bt_core::Result<BoxStream<bt_core::Result<bt_core::CompletionChunk>>>> {
        let runtime = Arc::clone(&self.runtime);
        let session_id = self.session_id;
        let branch_id = self.branch_id;
        Box::pin(async move {
            runtime.cancel_session(session_id, branch_id, "provider error race")?;
            Err(BelltowerError::Provider(
                "provider failed after canonical cancellation".to_owned(),
            ))
        })
    }
}

struct CancelThenErrorAdapters {
    provider: Arc<CancelThenErrorProvider>,
}

impl TurnExecutionAdapters for CancelThenErrorAdapters {
    fn build_tool_registry<'a>(
        &'a self,
        _session: &'a bt_core::SessionRecord,
        _branch_id: bt_core::BranchId,
    ) -> TurnAdapterFuture<'a, BuiltInToolRegistry> {
        Box::pin(async { Ok(BuiltInToolRegistry::default()) })
    }

    fn provider_for_connection<'a>(
        &'a self,
        _connection: &'a ConnectionDescriptor,
    ) -> TurnAdapterFuture<'a, Arc<dyn Provider>> {
        let provider: Arc<dyn Provider> = self.provider.clone();
        Box::pin(async move { Ok(provider) })
    }
}

impl TurnExecutionAdapters for FailingProviderPreflightAdapters {
    fn build_tool_registry<'a>(
        &'a self,
        _session: &'a bt_core::SessionRecord,
        _branch_id: bt_core::BranchId,
    ) -> TurnAdapterFuture<'a, BuiltInToolRegistry> {
        Box::pin(async { Ok(BuiltInToolRegistry::default()) })
    }

    fn provider_for_connection<'a>(
        &'a self,
        _connection: &'a ConnectionDescriptor,
    ) -> TurnAdapterFuture<'a, Arc<dyn bt_core::traits::Provider>> {
        Box::pin(async { Err(BelltowerError::Auth("provider preflight failed".to_owned())) })
    }
}

#[test]
fn completion_cost_breakdown_includes_token_class_rates() {
    let cost = completion_cost_breakdown(
        "openai-compatible",
        "gpt-5.4-mini",
        &TokenUsage {
            reported: Some(true),
            prompt_tokens: 1_000_000,
            completion_tokens: 1_000_000,
            total_tokens: 2_000_000,
            cache_read_tokens: Some(1_000_000),
            cache_write_tokens: None,
            reasoning_tokens: Some(1_000_000),
        },
    )
    .expect("cost calculation")
    .expect("priced cost");

    assert_cost_close(cost.prompt_usd, 0.0);
    assert_cost_close(cost.completion_usd, 0.0);
    assert_cost_close(cost.cache_read_usd.expect("cache read cost"), 0.075);
    assert_eq!(cost.cache_write_usd, None);
    assert_cost_close(cost.reasoning_usd.expect("reasoning cost"), 4.50);
    assert_cost_close(cost.total_usd, 4.575);
}

#[test]
fn completion_cost_breakdown_keeps_unpriced_token_classes_explicit() {
    let cost = completion_cost_breakdown(
        "openai-compatible",
        "o4-mini",
        &TokenUsage {
            reported: Some(true),
            prompt_tokens: 1_000_000,
            completion_tokens: 1_000_000,
            total_tokens: 2_000_000,
            cache_read_tokens: Some(1),
            cache_write_tokens: None,
            reasoning_tokens: None,
        },
    )
    .expect("cost calculation");

    assert_eq!(cost, None);
}

#[test]
fn runtime_creates_session_and_records_controls() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    assert!(
        runtime
            .list_sessions()
            .expect("listed sessions before activity")
            .is_empty()
    );

    runtime
        .append_message(&session, &branch, Role::User, "hello")
        .expect("message append");
    runtime
        .steer_session(
            session.session_id,
            branch.branch_id,
            "keep going".to_owned(),
            None,
        )
        .expect("steer");
    runtime
        .cancel_session(session.session_id, branch.branch_id, "user request")
        .expect("cancel");

    assert!(
        runtime
            .is_cancelled(session.session_id)
            .expect("cancel state")
    );
    assert!(
        runtime
            .clear_cancel_request(
                session.session_id,
                branch.branch_id,
                "cleared for follow-up work",
            )
            .expect("clear cancel state")
    );
    assert!(
        !runtime
            .is_cancelled(session.session_id)
            .expect("cancel state cleared")
    );
    let dispatch = runtime
        .apply_pending_steers(&session, &branch)
        .expect("apply steer")
        .expect("steer dispatch");
    assert_eq!(dispatch.branch_id, branch.branch_id);
    assert_eq!(dispatch.settings_revision_id, session.settings_revision_id);
    assert_eq!(
        runtime
            .messages(session.session_id, Some(branch.branch_id))
            .expect("messages")
            .len(),
        2
    );
    let listed_sessions = runtime
        .list_sessions()
        .expect("listed sessions after activity");
    assert_eq!(listed_sessions.len(), 1);
    assert_eq!(listed_sessions[0].session_id, session.session_id);
}

#[test]
fn active_turn_controls_reject_cross_branch_attribution_before_append() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, root) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("branch-owned-controls".to_owned()),
            None,
        )
        .expect("session creation");
    let child = runtime
        .create_branch(session.session_id, root.branch_id, None, false, None)
        .expect("child branch");
    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            root.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("root turn started");
    let event_count = runtime
        .all_events(session.session_id)
        .expect("events before rejected controls")
        .len();

    let steer_error = runtime
        .steer_session(
            session.session_id,
            child.branch_id,
            "misattributed steer".to_owned(),
            None,
        )
        .expect_err("child cannot steer root-owned active turn");
    assert!(matches!(steer_error, BelltowerError::Protocol(_)));
    let cancel_error = runtime
        .cancel_session(
            session.session_id,
            child.branch_id,
            "misattributed cancellation",
        )
        .expect_err("child cannot cancel root-owned active turn");
    assert!(matches!(cancel_error, BelltowerError::Protocol(_)));
    assert_eq!(
        runtime
            .all_events(session.session_id)
            .expect("events after rejected controls")
            .len(),
        event_count,
        "rejected controls must not enter the source-of-truth log"
    );
    assert_eq!(
        runtime
            .active_turn_claim(session.session_id)
            .expect("active claim"),
        Some((root.branch_id, turn_id))
    );

    runtime
        .steer_session(
            session.session_id,
            root.branch_id,
            "correctly attributed steer".to_owned(),
            None,
        )
        .expect("owner steer");
    runtime
        .cancel_session(session.session_id, root.branch_id, "owner cancellation")
        .expect("owner cancellation");
    let events = runtime
        .all_events(session.session_id)
        .expect("events after accepted controls");
    assert!(events.iter().any(|event| {
        event.branch_id == root.branch_id
            && matches!(event.payload, EventPayload::SessionSteered { .. })
    }));
    assert!(events.iter().any(|event| {
        event.branch_id == root.branch_id
            && matches!(event.payload, EventPayload::SessionCancelled { .. })
    }));
}

#[test]
fn cancellation_race_never_appends_assistant_output_after_cancel_and_wins_terminal_status() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = Arc::new(BelltowerRuntime::open(config, file.path()).expect("runtime"));
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("cancel-race".to_owned()),
            None,
        )
        .expect("session creation");
    let admitted = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "race cancellation"),
        )
        .expect("turn admission")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session must start"),
    };
    let cancellation = runtime
        .begin_active_turn_cancellation(session.session_id, branch.branch_id, admitted.turn_id())
        .expect("register exact cancellation");
    let barrier = Arc::new(std::sync::Barrier::new(2));

    let cancel_runtime = Arc::clone(&runtime);
    let cancel_barrier = Arc::clone(&barrier);
    let cancel_session = session.clone();
    let cancel_branch = branch.clone();
    let cancel_thread = thread::spawn(move || {
        cancel_barrier.wait();
        cancel_runtime
            .cancel_session(
                cancel_session.session_id,
                cancel_branch.branch_id,
                "race winner",
            )
            .expect("canonical cancel")
    });
    let append_runtime = Arc::clone(&runtime);
    let append_barrier = Arc::clone(&barrier);
    let append_session_id = session.session_id;
    let append_branch_id = branch.branch_id;
    let turn_id = admitted.turn_id();
    let append_thread = thread::spawn(move || {
        append_barrier.wait();
        append_runtime
            .append_turn_result_messages_unless_cancelled(
                append_session_id,
                append_branch_id,
                turn_id,
                vec![Message::text(Role::Assistant, "must not follow cancel")],
            )
            .expect("serialized result append")
    });

    let cancel_seq = cancel_thread.join().expect("cancel thread");
    let cancellation_won_append = append_thread.join().expect("append thread");
    assert!(cancellation.signal().is_cancelled());
    let finish = runtime
        .record_active_turn_finished_with_cancel_precedence(
            session.session_id,
            branch.branch_id,
            admitted.turn_id(),
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("Stop".to_owned()),
            1,
        )
        .expect("terminal commit");
    assert!(finish.cancelled);

    let events = runtime
        .all_events(session.session_id)
        .expect("canonical events");
    let late_assistant = events.iter().any(|event| {
        event.seq_id.is_some_and(|seq| seq > cancel_seq)
            && matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if message.role == Role::Assistant
            )
    });
    assert!(
        !late_assistant,
        "assistant output cannot follow winning cancel"
    );
    if cancellation_won_append {
        assert!(!events.iter().any(|event| matches!(
            &event.payload,
            EventPayload::MessageAppended { message }
                if message.role == Role::Assistant
                    && matches!(
                        message.parts.as_slice(),
                        [MessagePart::Text { text }] if text == "must not follow cancel"
                    )
        )));
    }
    let terminal = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::TurnFinished { status, .. } => Some(status.as_str()),
            _ => None,
        })
        .expect("terminal turn event");
    assert_eq!(terminal, "cancelled");
}

#[test]
fn stop_between_request_and_approval_does_not_leave_a_prompt() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("cancel-tool-request-race".to_owned()),
            None,
        )
        .expect("session creation");
    let admitted = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "do not run the tool after cancellation"),
        )
        .expect("turn admission")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session must start"),
    };
    let _cancellation = runtime
        .begin_active_turn_cancellation(session.session_id, branch.branch_id, admitted.turn_id())
        .expect("register cancellation");
    let request = approval_request(
        session.session_id,
        "late-approval",
        "shell",
        json!({"command":"echo test"}),
    );
    let event_id = runtime
        .record_tool_batch_transition(
            session.session_id,
            branch.branch_id,
            admitted.turn_id(),
            request.call_id.clone(),
            request.tool_name.clone(),
            request.arguments.clone(),
            ToolOperationContext::default(),
            None,
            &[],
        )
        .expect("request")
        .expect("admitted");
    runtime
        .cancel_session(session.session_id, branch.branch_id, "stop before prompt")
        .expect("stop");
    assert!(
        !runtime
            .record_approval_requested_for_request(
                session.session_id,
                branch.branch_id,
                &request,
                Some(admitted.turn_id()),
                Some(event_id)
            )
            .expect("prompt disposition")
    );
    assert!(
        runtime
            .pending_approvals(session.session_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        !runtime
            .all_events(session.session_id)
            .unwrap()
            .iter()
            .any(|e| matches!(e.payload, EventPayload::ToolApprovalRequested { .. }))
    );
}

#[test]
fn canonical_cancel_wins_before_tool_request_and_prevents_execution_admission() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("cancel-tool-request-race".to_owned()),
            None,
        )
        .expect("session creation");
    let admitted = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "do not run the tool after cancellation"),
        )
        .expect("turn admission")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session must start"),
    };
    let _cancellation = runtime
        .begin_active_turn_cancellation(session.session_id, branch.branch_id, admitted.turn_id())
        .expect("register cancellation");
    runtime
        .cancel_session(
            session.session_id,
            branch.branch_id,
            "cancel before tool request",
        )
        .expect("canonical cancel");
    let call_id = ToolCallId::new("call-cancel-request-race");
    let recorded = runtime
        .record_tool_request_transition(
            session.session_id,
            branch.branch_id,
            admitted.turn_id(),
            call_id.clone(),
            "read".to_owned(),
            json!({"path": "README.md"}),
            ToolOperationContext::default(),
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: ToolCall {
                        tool_name: "read".to_owned(),
                        call_id: call_id.to_string(),
                        arguments: json!({"path": "README.md"}),
                    },
                },
            ),
        )
        .expect("serialized request boundary");
    assert!(!recorded, "cancelled work must not become a tool request");
    let finish = runtime
        .record_active_turn_finished_with_cancel_precedence(
            session.session_id,
            branch.branch_id,
            admitted.turn_id(),
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("ToolUse".to_owned()),
            0,
        )
        .expect("cancelled terminal");
    assert!(finish.cancelled);
    runtime
        .consume_post_turn_controls(&session, &branch)
        .expect("consume cancellation");

    let events = runtime
        .all_events(session.session_id)
        .expect("canonical events");
    assert!(!events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::ToolCallRequested { call_id: recorded, .. } if *recorded == call_id
    )));
    assert!(!events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::ToolExecutionFinished { call_id: recorded, .. } if *recorded == call_id
    )));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                &event.payload,
                EventPayload::TurnFinished { status, .. } if status == "cancelled"
            ))
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::SessionCancelCleared { .. }))
    );
}

#[tokio::test]
async fn canonical_cancel_wins_a_provider_error_race_and_clears_control_state() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = Arc::new(BelltowerRuntime::open(config, file.path()).expect("runtime"));
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("cancel-provider-error-race".to_owned()),
            None,
        )
        .expect("session creation");
    let admitted = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "cancel as the provider errors"),
        )
        .expect("turn admission")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session must start"),
    };
    let adapters = CancelThenErrorAdapters {
        provider: Arc::new(CancelThenErrorProvider {
            runtime: Arc::clone(&runtime),
            session_id: session.session_id,
            branch_id: branch.branch_id,
        }),
    };

    let outcome = runtime
        .turn_orchestrator()
        .run_session_turns(
            &adapters,
            TurnRunRequest::new(session.clone(), branch.clone(), admitted).expect("turn request"),
        )
        .await
        .expect("canonical cancellation wins provider error");
    assert_eq!(outcome.stop_reason, crate::TurnRunStopReason::Cancelled);

    let events = runtime
        .all_events(session.session_id)
        .expect("canonical events");
    let cancel_seq = events
        .iter()
        .find(|event| matches!(event.payload, EventPayload::SessionCancelled { .. }))
        .and_then(|event| event.seq_id)
        .expect("session cancellation");
    let terminals = events
        .iter()
        .filter(|event| matches!(event.payload, EventPayload::TurnFinished { .. }))
        .collect::<Vec<_>>();
    assert_eq!(terminals.len(), 1);
    assert!(terminals[0].seq_id.is_some_and(|seq| seq > cancel_seq));
    assert!(matches!(
        &terminals[0].payload,
        EventPayload::TurnFinished { status, .. } if status == "cancelled"
    ));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::SessionError { .. }))
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::SessionCancelCleared { .. }))
    );
    assert!(
        !runtime
            .inspect_queue(session.session_id)
            .expect("queue inspection")
            .expect("session queue")
            .cancel_requested
    );
}

#[test]
fn runtime_rejects_unconfigured_connection_before_session_creation() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let error = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("missing"),
            None,
            SessionToolMode::Extended,
            Some("bad connection".to_owned()),
            None,
        )
        .expect_err("unconfigured connection should fail");

    assert!(matches!(
        error,
        BelltowerError::Config(message)
            if message.starts_with("connection `missing` is not configured")
    ));
    assert!(
        runtime
            .store
            .lock()
            .expect("store lock")
            .list_sessions()
            .expect("stored sessions")
            .is_empty()
    );
}

#[test]
fn human_chat_approval_survives_restart_and_revocation() {
    let config = BelltowerConfig::from_embedded().unwrap();
    let file = NamedTempFile::new().unwrap();
    let open = || BelltowerRuntime::open(config.clone(), file.path()).unwrap();
    let runtime = open();
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let user = bt_core::ParticipantName::try_from("Mira".to_owned()).unwrap();
    runtime
        .set_chat_approval_auto(session.session_id, branch.branch_id, &user, true)
        .unwrap();
    drop(runtime);
    let runtime = open();
    assert!(runtime.session_approval_is_auto(session.session_id));
    assert!(!runtime.child_inherits_auto_approval(session.session_id));
    runtime
        .set_chat_approval_auto(session.session_id, branch.branch_id, &user, false)
        .unwrap();
    drop(runtime);
    assert!(!open().session_approval_is_auto(session.session_id));
}

#[test]
fn reopened_runtime_reuses_session_scoped_approval() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("approval-session".to_owned()),
            None,
        )
        .expect("session creation");

    let first = approval_request(
        session.session_id,
        "call-1",
        "shell",
        json!({"command":"pwd"}),
    );
    let decision = ApprovalDecision::Approved {
        decided_at: OffsetDateTime::now_utc(),
        decided_by: "user".to_owned(),
        scope: ApprovalScope::Session,
        source: ApprovalDecisionSource::Human,
    };
    runtime
        .record_approval_for_request(
            session.session_id,
            branch.branch_id,
            &first,
            decision.clone(),
            Some(TurnId::new()),
        )
        .expect_err("no active turn owns this write");
    assert!(
        runtime
            .approval_evaluator()
            .evaluate(&first)
            .unwrap()
            .is_none()
    );
    runtime
        .record_approval_for_request(
            session.session_id,
            branch.branch_id,
            &first,
            decision.clone(),
            None,
        )
        .expect("record approval");
    assert_eq!(
        runtime.approval_evaluator().evaluate(&first).unwrap(),
        Some(decision)
    );
    drop(runtime);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopen");
    let evaluator = reopened.approval_evaluator();
    let same_session = approval_request(
        session.session_id,
        "call-2",
        "shell",
        json!({"command":"pwd"}),
    );
    let other_session = approval_request(
        bt_core::SessionId::new(),
        "call-3",
        "shell",
        json!({"command":"pwd"}),
    );

    assert!(matches!(
        evaluator
            .evaluate(&same_session)
            .expect("same-session evaluate"),
        Some(ApprovalDecision::Approved {
            scope: ApprovalScope::Session,
            ..
        })
    ));
    assert!(
        evaluator
            .evaluate(&other_session)
            .expect("other-session evaluate")
            .is_none()
    );
}

#[test]
fn reopened_runtime_replays_latest_reusable_approval_from_canonical_events() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("approval-event-replay".to_owned()),
            None,
        )
        .expect("session creation");

    let approved = approval_request(
        session.session_id,
        "call-reused",
        "shell",
        json!({"command":"pwd"}),
    );
    runtime
        .record_approval_for_request(
            session.session_id,
            branch.branch_id,
            &approved,
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "user".to_owned(),
                scope: ApprovalScope::Session,
                source: ApprovalDecisionSource::Human,
            },
            None,
        )
        .expect("record approved scope");
    runtime
        .record_approval_for_request(
            session.session_id,
            branch.branch_id,
            &approved,
            ApprovalDecision::Denied {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "user".to_owned(),
                reason: Some("later denial".to_owned()),
                scope: ApprovalScope::Session,
                source: ApprovalDecisionSource::Human,
            },
            None,
        )
        .expect("record later denied scope");

    // Reusing a call ID resets its latest-request projection. Rehydration must still replay the
    // canonical approval history rather than resurrecting an older projected decision.
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            approved.call_id.clone(),
            approved.tool_name.clone(),
            approved.arguments.clone(),
            None,
        )
        .expect("reuse call id");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopen");
    let next = approval_request(
        session.session_id,
        "call-next",
        "shell",
        json!({"command":"pwd"}),
    );
    assert!(matches!(
        reopened
            .approval_evaluator()
            .evaluate(&next)
            .expect("evaluate replayed scope"),
        Some(ApprovalDecision::Denied {
            scope: ApprovalScope::Session,
            reason: Some(ref reason),
            ..
        }) if reason == "later denial"
    ));
}

#[test]
fn reopened_runtime_reuses_global_approval_across_sessions() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("approval-global".to_owned()),
            None,
        )
        .expect("session creation");

    let first = approval_request(
        session.session_id,
        "call-1",
        "shell",
        json!({"command":"pwd"}),
    );
    runtime
        .record_approval_for_request(
            session.session_id,
            branch.branch_id,
            &first,
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "user".to_owned(),
                scope: ApprovalScope::Always,
                source: ApprovalDecisionSource::Human,
            },
            None,
        )
        .expect("record approval");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopen");
    let evaluator = reopened.approval_evaluator();
    let other_session = approval_request(
        bt_core::SessionId::new(),
        "call-2",
        "shell",
        json!({"command":"pwd"}),
    );

    assert!(matches!(
        evaluator.evaluate(&other_session).expect("evaluate"),
        Some(ApprovalDecision::Approved {
            scope: ApprovalScope::Always,
            ..
        })
    ));
}

#[test]
fn reopened_runtime_does_not_reuse_once_scoped_approval() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("approval-once".to_owned()),
            None,
        )
        .expect("session creation");

    let first = approval_request(
        session.session_id,
        "call-1",
        "shell",
        json!({"command":"pwd"}),
    );
    runtime
        .record_approval_for_request(
            session.session_id,
            branch.branch_id,
            &first,
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "user".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
            None,
        )
        .expect("record approval");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopen");
    let evaluator = reopened.approval_evaluator();
    let same_session = approval_request(
        session.session_id,
        "call-2",
        "shell",
        json!({"command":"pwd"}),
    );

    assert!(
        evaluator
            .evaluate(&same_session)
            .expect("evaluate")
            .is_none()
    );
}

#[test]
fn first_recorded_activity_emits_session_started_and_makes_session_visible() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .record_operator_command(
            session.session_id,
            branch.branch_id,
            "help".to_owned(),
            "/help".to_owned(),
            "ok".to_owned(),
            true,
        )
        .expect("record operator command");

    let events = runtime
        .all_events(session.session_id)
        .expect("events after first activity");
    assert_eq!(events.len(), 2);
    assert!(matches!(
        events[0].payload,
        EventPayload::SessionStarted { .. }
    ));
    assert!(matches!(
        events[1].payload,
        EventPayload::OperatorCommandRecorded { .. }
    ));
    assert_eq!(
        runtime
            .list_sessions()
            .expect("visible sessions")
            .into_iter()
            .map(|session| session.session_id)
            .collect::<Vec<_>>(),
        vec![session.session_id]
    );
}

#[test]
fn operator_tool_terminal_recovery_closes_requested_operation() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("operator-terminal-recovery".to_owned()),
            None,
        )
        .expect("session creation");
    let call_id = ToolCallId::new("operator-shell-recovery");
    runtime
        .record_tool_operation_request_transition(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            json!({ "command": "printf ok" }),
            ToolOperationContext {
                initiator: ToolOperationInitiator::Human,
                ..ToolOperationContext::default()
            },
            None,
        )
        .expect("operator request");
    let result = ToolResultEnvelope {
        images: Vec::new(),
        call_id: call_id.clone(),
        tool_name: "shell".to_owned(),
        is_error: false,
        output: json!({ "stdout": "ok" }),
        duration_ms: Some(1),
    };
    runtime.inject_next_store_append_error_for_test("operator terminal write failed");
    let persistence_error = runtime
        .record_operator_tool_terminal_transition(
            session.session_id,
            branch.branch_id,
            result.clone(),
            "shell_command".to_owned(),
            "!printf ok".to_owned(),
            "ok".to_owned(),
            true,
        )
        .expect_err("terminal persistence should fail once");
    runtime
        .recover_operator_tool_terminal_transition(
            session.session_id,
            branch.branch_id,
            result,
            "shell_command".to_owned(),
            "!printf ok".to_owned(),
            "ok".to_owned(),
            true,
            &persistence_error,
        )
        .expect("recovered terminal batch");

    let events = runtime.all_events(session.session_id).expect("events");
    let terminal_index = events
        .iter()
        .position(|event| matches!(event.payload, EventPayload::ToolExecutionFinished { .. }))
        .expect("terminal event");
    assert!(matches!(
        events[terminal_index + 1].payload,
        EventPayload::OperatorCommandRecorded { success: true, .. }
    ));
    assert!(matches!(
        events[terminal_index + 2].payload,
        EventPayload::SessionError { ref code, .. } if code == "storage_error"
    ));
    let inspection = runtime
        .inspect_tool_call(session.session_id, call_id)
        .expect("inspection")
        .expect("tool call");
    assert_eq!(inspection.execution_status.as_deref(), Some("completed"));
}

#[test]
fn reopened_runtime_terminalizes_unbound_human_tool_without_retrying_it() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("operator-restart-recovery".to_owned()),
            None,
        )
        .expect("session creation");
    let call_id = ToolCallId::new("operator-shell-interrupted");
    runtime
        .record_tool_operation_request_transition(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            json!({ "command": "touch may-have-run" }),
            ToolOperationContext {
                initiator: ToolOperationInitiator::Human,
                ..ToolOperationContext::default()
            },
            None,
        )
        .expect("operator request");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopen");
    let events = reopened.all_events(session.session_id).expect("events");
    let recovered = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::ToolExecutionFinished {
                call_id: event_call_id,
                result,
                ..
            } if *event_call_id == call_id => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(recovered.len(), 1);
    assert!(recovered[0].is_error);
    assert_eq!(
        recovered[0].output["error"]["code"],
        "tool_outcome_unknown_after_restart"
    );
    assert_eq!(recovered[0].output["error"]["retryable"], false);
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionError {
            code,
            retryable: false,
            ..
        } if code == "tool_outcome_unknown_after_restart"
    )));
    let inspection = reopened
        .inspect_tool_call(session.session_id, call_id.clone())
        .expect("tool inspection")
        .expect("recovered tool");
    assert_eq!(inspection.execution_status.as_deref(), Some("completed"));
    assert_eq!(
        inspection.result.as_ref().expect("result")["output"]["error"]["code"],
        "tool_outcome_unknown_after_restart"
    );
    drop(reopened);

    let reopened_again = BelltowerRuntime::open(config, file.path()).expect("second reopen");
    let terminal_count = reopened_again
        .all_events(session.session_id)
        .expect("events")
        .into_iter()
        .filter(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished {
                    call_id: event_call_id,
                    ..
                } if *event_call_id == call_id
            )
        })
        .count();
    assert_eq!(terminal_count, 1, "recovery must be idempotent");
}

#[test]
fn runtime_round_trips_raw_chunks() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    let chunk_id = runtime
        .append_raw_chunk(
            session.session_id,
            branch.branch_id,
            None,
            "openai-compatible",
            "completion",
            None,
            b"{\"delta\":\"hello\"}",
        )
        .expect("append raw chunk");
    assert_eq!(chunk_id, 1);

    let chunks = runtime
        .raw_chunks(session.session_id, 10)
        .expect("raw chunks");
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].branch_id, Some(branch.branch_id));
    assert_eq!(chunks[0].provider, "openai-compatible");
    assert_eq!(chunks[0].stream_name, "completion");
    assert_eq!(chunks[0].content, b"{\"delta\":\"hello\"}");
}

#[test]
fn a_new_child_uses_the_updated_parent_model_and_route() {
    let temp = NamedTempFile::new().unwrap();
    let runtime =
        BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), temp.path()).unwrap();
    let (root, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let parent = runtime
        .update_session_settings(
            root.session_id,
            branch.branch_id,
            Some(ConnectionId::new("openrouter")),
            Some(Some("lab/reviewer".into())),
            None,
            Some("example/fast".into()),
        )
        .unwrap();
    let (child, _) = runtime
        .spawn_child_session(
            root.session_id,
            branch.branch_id,
            None,
            "Review the measurement".into(),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(child.connection_id, parent.connection_id);
    assert_eq!(child.model_id, parent.model_id);
    assert_eq!(child.provider_endpoint.as_deref(), Some("example/fast"));

    let UserMessageAdmission::Started(turn) = runtime
        .admit_user_message(&parent, &branch, Message::text(Role::User, "review"))
        .unwrap()
    else {
        panic!("parent turn")
    };
    runtime
        .update_session_settings(
            root.session_id,
            branch.branch_id,
            None,
            Some(Some("lab/other".into())),
            None,
            Some("example/slow".into()),
        )
        .unwrap();
    let (agent_child, _, _) = runtime
        .spawn_child_session_with_initial_objective(
            root.session_id,
            branch.branch_id,
            Some(turn.turn_id()),
            "Review on the admitted route".into(),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(agent_child.model_id, parent.model_id);
    assert_eq!(agent_child.provider_endpoint, parent.provider_endpoint);
}

#[test]
fn session_inspection_reports_cost_summary() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");
    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "gpt-5.4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("start completion turn");
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "gpt-5.4-mini".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 1_000_000,
                    completion_tokens: 1_000_000,
                    total_tokens: 2_000_000,
                    cache_read_tokens: Some(1_000_000),
                    cache_write_tokens: None,
                    reasoning_tokens: Some(1_000_000),
                },
                cost: None,
                latency_ms: 42,
            },
            1,
            turn_id,
        )
        .expect("record completion");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "gpt-5.4-mini".to_owned(),
            "completed".to_owned(),
            Some("stop".to_owned()),
            42,
        )
        .expect("finish completion turn");

    let inspection = runtime
        .inspect_session(session.session_id)
        .expect("inspect session")
        .expect("session inspection");
    let usage = runtime
        .session_usage(session.session_id)
        .expect("session usage");
    assert_eq!(usage.calls, 1);
    assert_eq!(usage.reported_cost_calls, 0);
    assert_eq!(usage.tokens, 2_000_000);
    assert_eq!(usage.calls_without_usage, 0);
    assert_eq!(usage.unpriced_calls, 0);
    assert_cost_close(usage.cost_usd, 4.575);
    assert_eq!((usage.call_duration_ms, usage.turn_duration_ms), (42, 42));
    assert_eq!(
        usage.models.into_iter().collect::<Vec<_>>(),
        ["gpt-5.4-mini"]
    );
    let cost = inspection.cost_summary.expect("cost summary");
    assert_eq!(cost.prompt_tokens, 1_000_000);
    assert_eq!(cost.completion_tokens, 1_000_000);
    assert_eq!(cost.total_tokens, 2_000_000);
    assert_cost_close(cost.total_cost_usd, 4.575);
    assert_eq!(cost.unpriced_completion_count, 0);
}

#[test]
fn provider_bills_survive_restart_repricing_and_portable_import() {
    use bt_session::{PortableSessionBundleExporter, PortableSessionBundleImporter};

    let config = BelltowerConfig::from_embedded().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.sqlite");
    let runtime = BelltowerRuntime::open(config.clone(), &path).unwrap();
    let (session, branch) = runtime
        .create_session(
            temp.path().to_str().unwrap().into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let sid = session.session_id;
    let turn = TurnId::new();
    runtime
        .record_turn_started(
            sid,
            branch.branch_id,
            turn,
            "openrouter".into(),
            "example/model".into(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .unwrap();
    for (ordinal, amount) in [Some(0.035), Some(0.0), None].into_iter().enumerate() {
        runtime
            .record_completion_finished(
                sid,
                branch.branch_id,
                CompletionSummary {
                    provider: "openrouter".into(),
                    model: "example/model".into(),
                    response_model: None,
                    serving_provider: None,
                    usage: TokenUsage::unavailable(),
                    cost: None,
                    reported_cost_usd: amount,
                    latency_ms: 10,
                    finish_reason: FinishReason::Stop,
                },
                ordinal as u32 + 1,
                turn,
            )
            .unwrap();
    }
    drop(runtime);
    let reopened = BelltowerRuntime::open(config, &path).unwrap();
    let usage = reopened.session_usage(sid).unwrap();
    assert_eq!(
        (
            usage.calls,
            usage.reported_cost_calls,
            usage.unpriced_calls,
            usage.calls_without_usage
        ),
        (3, 2, 1, 3)
    );
    assert_eq!(usage.cost_usd, 0.035);
    assert_eq!(
        reopened.session_execution(sid).unwrap().unwrap().turns[0].known_cost_usd(),
        Some(0.035)
    );
    drop(reopened);
    let original = SqliteSessionStore::open(&path).unwrap();
    let package = temp.path().join("trace");
    original
        .export_session_bundle_directory(sid, &package)
        .unwrap();
    let mut restored = SqliteSessionStore::open_in_memory().unwrap();
    restored.import_session_bundle_directory(&package).unwrap();
    let events = restored
        .load_events_of_kind(sid, "completion.finished", None)
        .unwrap();
    assert_eq!(
        events,
        original
            .load_events_of_kind(sid, "completion.finished", None)
            .unwrap()
    );
    assert_eq!(
        events[1].completion_charge(),
        Some(bt_core::CompletionCharge::Reported(0.0))
    );
    assert_eq!(events[2].completion_charge(), None);
    let repriced = restored
        .reproject_completion_costs(
            sid,
            |_: &str, _: &str, _: &TokenUsage, _: Option<&bt_core::CostBreakdown>| {
                Ok(Some(bt_core::CostBreakdown {
                    total_usd: 0.1,
                    prompt_usd: 0.09,
                    completion_usd: 0.01,
                    cache_read_usd: None,
                    cache_write_usd: None,
                    reasoning_usd: None,
                }))
            },
        )
        .unwrap();
    assert_eq!(repriced.completion_costs_changed, 1);
    assert_cost_close(
        restored
            .load_cost_summary(sid)
            .unwrap()
            .unwrap()
            .total_cost_usd,
        0.135,
    );
}

#[test]
fn session_and_turn_inspection_refresh_when_raw_receipts_arrive() {
    let file = NamedTempFile::new().unwrap();
    let config = BelltowerConfig::from_embedded().unwrap();
    let runtime = BelltowerRuntime::open(config, file.path()).unwrap();
    let provider = "openrouter";
    let model = "example/model";
    for completed_call in [true, false] {
        let (session, branch) = runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new(provider),
                None,
                SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap();
        let (sid, bid, turn) = (session.session_id, branch.branch_id, TurnId::new());
        runtime
            .record_turn_started(
                sid,
                bid,
                turn,
                provider.to_owned(),
                model.to_owned(),
                1,
                session.settings_revision_id,
                TurnStartSource::UserMessage,
                None,
            )
            .unwrap();
        let request = CompletionRequest {
            connection_id: session.connection_id.clone(),
            model: model.into(),
            provider_endpoint: None,
            system_prompt: None,
            messages: vec![],
            tools: vec![],
            structured_output: None,
            max_tokens: None,
            seed: None,
            temperature: None,
            thinking: None,
        };
        runtime
            .record_context_manifest(
                sid,
                bid,
                ContextManifest::from_completion_request(
                    turn,
                    bid,
                    1,
                    provider,
                    model,
                    session.settings_revision_id,
                    None,
                    &request,
                    false,
                    &[],
                ),
            )
            .unwrap();
        runtime
            .record_completion_requested(
                sid,
                bid,
                1,
                provider.to_owned(),
                model.to_owned(),
                1,
                turn,
            )
            .unwrap();
        let url = "https://openrouter.ai/api/v1/chat/completions";
        for raw in [
            json!({"kind":"http_request","version":1,"method":"POST","url":url,"attempt":1}),
            json!({"kind":"http_response","version":1,"generation_id":"gen-recovered","status":200,"attempt":1}),
        ] {
            runtime
                .record_raw_chunk(
                    sid,
                    bid,
                    provider.into(),
                    "completion".into(),
                    Some(1),
                    &serde_json::to_vec(&raw).unwrap(),
                    Some(turn),
                )
                .unwrap();
        }
        if completed_call {
            runtime
                .record_completion_finished(
                    sid,
                    bid,
                    CompletionSummary {
                        response_model: None,
                        reported_cost_usd: None,
                        serving_provider: None,
                        provider: provider.to_owned(),
                        model: model.to_owned(),
                        finish_reason: FinishReason::Stop,
                        usage: TokenUsage::unavailable(),
                        cost: Some(bt_core::CostBreakdown {
                            total_usd: 0.6,
                            prompt_usd: 0.1,
                            completion_usd: 0.5,
                            cache_read_usd: None,
                            cache_write_usd: None,
                            reasoning_usd: None,
                        }),
                        latency_ms: 10,
                    },
                    1,
                    turn,
                )
                .unwrap();
        }
        runtime
            .record_turn_finished(
                sid,
                bid,
                turn,
                provider.to_owned(),
                model.to_owned(),
                if completed_call {
                    "completed"
                } else {
                    "failed"
                }
                .into(),
                None,
                10,
            )
            .unwrap();
        let before = runtime
            .inspect_session(sid)
            .unwrap()
            .unwrap()
            .cost_summary
            .unwrap();
        assert_eq!(
            before.total_cost_usd,
            if completed_call { 0.6 } else { 0.0 }
        );
        assert_eq!(before.unpriced_completion_count, u64::from(!completed_call));

        let charge = if completed_call { 0.0 } else { 0.125 };
        let job = runtime
            .pending_billing_receipts()
            .unwrap()
            .into_iter()
            .find(|p| p.turn_id == turn)
            .unwrap();
        let receipt = json!({"kind":"openrouter_generation_receipt","version":1,"attempt":1,"generation_id":"gen-recovered",
            "request_url":url,"total_cost":charge.to_string(),
            "body":format!(r#"{{"data":{{"id":"gen-recovered","total_cost":{charge}}}}}"#)});
        runtime.record_billing_receipt(&job, receipt).unwrap();

        let after = runtime
            .inspect_session(sid)
            .unwrap()
            .unwrap()
            .cost_summary
            .unwrap();
        assert_eq!(after.total_cost_usd, charge);
        assert_eq!(after.unpriced_completion_count, 0);
        let execution = runtime.session_execution(sid).unwrap().unwrap();
        assert_eq!(execution.turns[0].reported_cost_usd, Some(charge));
        assert_eq!(
            runtime.recent_session_execution(sid, 1).unwrap().unwrap(),
            execution
        );
        assert_eq!(execution.turns[0].known_cost_usd(), Some(charge));
        assert!(execution.turns[0].cost.is_none());
    }
}

#[test]
fn configured_connection_charges_survive_restart_and_catalog_reprojection() {
    use bt_core::{BILLING_RATE_ATTRIBUTE, BillingRate, CompletionCharge, CostBreakdown, Decimal};

    let mut config = BelltowerConfig::from_embedded().unwrap();
    let model = "gpt-5.4-mini";
    let provider = "openai-compatible";
    let rate = BillingRate {
        connection: ConnectionId::new("local"),
        model: model.to_owned(),
        input: Decimal::new(123_456_789, 9),
        output: Decimal::new(3, 1),
        cache_read: Some(Decimal::new(2, 2)),
        cache_write: None,
        reasoning: None,
    };
    config.billing_rates.push(rate.clone());

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.sqlite");
    let runtime = BelltowerRuntime::open(config, &path).unwrap();
    let (session, branch) = runtime
        .create_session(
            temp.path().to_str().unwrap().into(),
            rate.connection.clone(),
            Some(model.to_owned()),
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let sid = session.session_id;
    let bid = branch.branch_id;
    let turn = TurnId::new();
    runtime
        .record_turn_started(
            sid,
            bid,
            turn,
            provider.to_owned(),
            model.to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .unwrap();
    let estimate = CostBreakdown {
        total_usd: 0.19,
        prompt_usd: 0.09,
        completion_usd: 0.10,
        cache_read_usd: None,
        cache_write_usd: None,
        reasoning_usd: None,
    };
    for (ordinal, connection, reported) in [
        (1, "local", None),
        (2, "local", Some(0.0)),
        (3, "openai", None),
    ] {
        let request = CompletionRequest {
            provider_endpoint: None,
            connection_id: ConnectionId::new(connection),
            model: model.to_owned(),
            system_prompt: None,
            messages: vec![Message::text(Role::User, "Check configured billing")],
            tools: Vec::new(),
            structured_output: None,
            max_tokens: None,
            seed: None,
            temperature: None,
            thinking: None,
        };
        runtime
            .record_completion_requested(
                sid,
                bid,
                ordinal,
                provider.to_owned(),
                model.to_owned(),
                1,
                turn,
            )
            .unwrap();
        runtime
            .record_context_manifest(
                sid,
                bid,
                ContextManifest::from_completion_request(
                    turn,
                    bid,
                    ordinal,
                    provider,
                    model,
                    session.settings_revision_id,
                    None,
                    &request,
                    false,
                    &[],
                ),
            )
            .unwrap();
        if ordinal == 2 {
            let execution = runtime.session_execution(sid).unwrap().unwrap();
            let usage = execution.turns[0].usage.as_ref().unwrap();
            assert_eq!(usage.total_tokens, 3_000_000);
            assert_eq!(usage.reported, Some(false));
            let task = runtime.task_usage(sid).unwrap();
            assert_eq!(task.total.tokens, usage.total_tokens);
            assert_eq!(task.total.calls_without_usage, 1);
        }
        runtime
            .record_completion_finished(
                sid,
                bid,
                CompletionSummary {
                    response_model: None,
                    reported_cost_usd: reported,
                    serving_provider: None,
                    provider: provider.to_owned(),
                    model: model.to_owned(),
                    finish_reason: FinishReason::Stop,
                    usage: TokenUsage {
                        reported: Some(true),
                        prompt_tokens: 2_000_000,
                        completion_tokens: 1_000_000,
                        total_tokens: 3_000_000,
                        cache_read_tokens: Some(1_000_000),
                        cache_write_tokens: None,
                        reasoning_tokens: None,
                    },
                    cost: Some(estimate.clone()),
                    latency_ms: 5,
                },
                ordinal,
                turn,
            )
            .unwrap();
    }
    runtime
        .record_turn_finished(
            sid,
            bid,
            turn,
            provider.to_owned(),
            model.to_owned(),
            "completed".into(),
            None,
            15,
        )
        .unwrap();
    drop(runtime);

    let runtime = BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), &path).unwrap();
    let events = runtime
        .events_of_kind(sid, "turn.context_manifest.recorded", None)
        .unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].attributes[BILLING_RATE_ATTRIBUTE], json!(rate));
    assert!(!events[2].attributes.contains_key(BILLING_RATE_ATTRIBUTE));

    let configured = Decimal::new(443_456_789, 9);
    let charges: Vec<_> = runtime
        .events_of_kind(sid, "completion.finished", None)
        .unwrap()
        .iter()
        .map(EventEnvelope::completion_charge)
        .collect();
    assert_eq!(
        charges,
        [
            Some(CompletionCharge::Configured(configured)),
            Some(CompletionCharge::Reported(0.0)),
            Some(CompletionCharge::Estimated(estimate.total_usd)),
        ]
    );
    let execution = runtime.session_execution(sid).unwrap().unwrap();
    let turn = &execution.turns[0];
    let tokens = turn.usage.as_ref().unwrap();
    assert_eq!(tokens.total_tokens, 9_000_000);
    assert_eq!(tokens.reported, Some(true));
    assert_eq!(turn.reported_cost_usd, Some(0.0));
    assert_cost_close(turn.configured_cost_usd.unwrap(), 0.443_456_789);
    assert_cost_close(turn.known_cost_usd().unwrap(), 0.633_456_789);
    drop(runtime);

    let mut store = SqliteSessionStore::open(&path).unwrap();
    let usage = store.exact_session_usage(sid).unwrap();
    assert_eq!(usage.calls, 3);
    assert_eq!(usage.cost.usd, configured);
    assert_eq!(usage.cost.estimated_usd, Decimal::new(19, 2));
    assert_eq!(
        (
            usage.cost.settled_calls,
            usage.cost.estimated_calls,
            usage.cost.pending_calls
        ),
        (2, 1, 0)
    );

    let report = store
        .reproject_completion_costs(
            sid,
            |_: &str, _: &str, _: &TokenUsage, _: Option<&CostBreakdown>| Ok(None),
        )
        .unwrap();
    assert_eq!(report.completion_costs_changed, 1);
    assert_cost_close(
        store
            .load_cost_summary(sid)
            .unwrap()
            .unwrap()
            .total_cost_usd,
        0.443_456_789,
    );
    assert_eq!(store.exact_session_usage(sid).unwrap().cost, usage.cost);
}

#[test]
fn checkpoint_session_budget_is_restart_safe_and_does_not_double_count_resumed_turns() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("budget-checkpoint".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .configure_session_budget(
            session.session_id,
            branch.branch_id,
            BudgetConfig {
                max_wall_clock_seconds: Some(60),
                max_tokens: Some(100),
                max_turns: Some(3),
                max_cost_usd: Some(5.0),
            },
        )
        .expect("configure budget");

    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "gpt-5.4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    thread::sleep(Duration::from_millis(1100));
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "gpt-5.4-mini".to_owned(),
                finish_reason: FinishReason::ToolUse,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 8,
                    completion_tokens: 4,
                    total_tokens: 12,
                    cache_read_tokens: Some(0),
                    cache_write_tokens: Some(0),
                    reasoning_tokens: Some(0),
                },
                cost: Some(bt_core::CostBreakdown {
                    prompt_usd: 0.01,
                    completion_usd: 0.02,
                    total_usd: 0.03,
                    cache_read_usd: Some(0.0),
                    cache_write_usd: Some(0.0),
                    reasoning_usd: Some(0.0),
                }),
                latency_ms: 1_100,
            },
            1,
            turn_id,
        )
        .expect("first completion");
    // The configuration is already projected. Its journal payload is unrelated to this
    // turn's accounting window. Keep it unreadable until the first checkpoint commits.
    let audit = rusqlite::Connection::open(file.path()).unwrap();
    let (config_seq, config_json): (i64, String) = audit.query_row(
        "SELECT seq_id, event_json FROM events WHERE session_id=?1 AND event_kind='budget.configured'",
        [session.session_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    audit
        .execute(
            "UPDATE events SET event_json='{}' WHERE seq_id=?1",
            [config_seq],
        )
        .unwrap();
    assert_eq!(
        runtime
            .checkpoint_session_budget(session.session_id, branch.branch_id, turn_id)
            .expect("first checkpoint"),
        BudgetEnforcementOutcome::WithinBudget
    );

    audit
        .execute(
            "UPDATE events SET event_json=?1 WHERE seq_id=?2",
            rusqlite::params![config_json, config_seq],
        )
        .unwrap();

    let first_budget = runtime
        .session_budget(session.session_id)
        .expect("budget lookup")
        .expect("budget projection");
    assert_eq!(first_budget.tokens_used, 12);
    assert_eq!(first_budget.turns_used, 1);
    assert_eq!(first_budget.cost_used_usd, Some(0.03));
    assert!(first_budget.elapsed_seconds >= 1);

    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "gpt-5.4-mini".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 3,
                    completion_tokens: 2,
                    total_tokens: 5,
                    cache_read_tokens: Some(0),
                    cache_write_tokens: Some(0),
                    reasoning_tokens: Some(0),
                },
                cost: Some(bt_core::CostBreakdown {
                    prompt_usd: 0.02,
                    completion_usd: 0.01,
                    total_usd: 0.03,
                    cache_read_usd: Some(0.0),
                    cache_write_usd: Some(0.0),
                    reasoning_usd: Some(0.0),
                }),
                latency_ms: 50,
            },
            2,
            turn_id,
        )
        .expect("resumed completion");
    assert_eq!(
        runtime
            .checkpoint_session_budget(session.session_id, branch.branch_id, turn_id)
            .expect("second checkpoint"),
        BudgetEnforcementOutcome::WithinBudget
    );
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "gpt-5.4-mini".to_owned(),
            "completed".to_owned(),
            Some("Stop".to_owned()),
            1_150,
        )
        .expect("final turn finish");
    drop(runtime);
    let runtime = BelltowerRuntime::open(config, file.path()).expect("reopened runtime");

    let final_budget = runtime
        .session_budget(session.session_id)
        .expect("budget lookup")
        .expect("budget projection");
    assert_eq!(final_budget.tokens_used, 17);
    assert_eq!(final_budget.turns_used, 1);
    assert_eq!(final_budget.cost_used_usd, Some(0.06));
    assert!(final_budget.elapsed_seconds >= first_budget.elapsed_seconds);
}

#[test]
fn cost_budget_keeps_work_eligible_when_completion_cost_is_unknown() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            Some("qwen3.5:latest".to_owned()),
            SessionToolMode::Extended,
            Some("cost-budget".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .configure_session_budget(
            session.session_id,
            branch.branch_id,
            BudgetConfig {
                max_cost_usd: Some(5.0),
                ..BudgetConfig::default()
            },
        )
        .expect("configure budget");
    let admitted = match runtime
        .admit_user_message(&session, &branch, Message::text(Role::User, "run"))
        .expect("admit work")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("fresh cost budget must admit work"),
    };
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "qwen3.5:latest".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 3,
                    completion_tokens: 2,
                    total_tokens: 5,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: None,
                latency_ms: 1,
            },
            1,
            admitted.turn_id(),
        )
        .expect("unpriced completion");

    assert_eq!(
        runtime
            .record_active_turn_finished(
                session.session_id,
                branch.branch_id,
                admitted.turn_id(),
                "openai-compatible".to_owned(),
                "qwen3.5:latest".to_owned(),
                "completed".to_owned(),
                Some("Stop".to_owned()),
                1,
            )
            .expect("finish turn"),
        BudgetEnforcementOutcome::WithinBudget
    );
    let budget = runtime
        .session_budget(session.session_id)
        .expect("budget lookup")
        .expect("budget projection");
    assert_eq!(budget.cost_used_usd, None);
    assert!(
        !runtime
            .inspect_session(session.session_id)
            .expect("inspection")
            .expect("session")
            .cancel_requested
    );
}

#[test]
fn pinned_route_is_part_of_the_admitted_settings_revision() {
    let file = NamedTempFile::new().unwrap();
    let config = BelltowerConfig::from_embedded().unwrap();
    let runtime = BelltowerRuntime::open(config, file.path()).unwrap();
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openrouter"),
            Some("amazon/ergo-1.0".into()),
            SessionToolMode::Standard,
            None,
            None,
        )
        .unwrap();
    let settings = |model: Option<&str>, route: Option<&str>, tools| {
        runtime.update_session_settings(
            session.session_id,
            branch.branch_id,
            None,
            model.map(|m| Some(m.into())),
            tools,
            route.map(str::to_owned),
        )
    };
    assert_eq!(session.provider_endpoint, None);
    let morph = settings(Some("amazon/ergo-1.0"), Some("morph/fp4"), None).unwrap();
    assert_eq!(
        settings(None, None, Some(SessionToolMode::Extended))
            .unwrap()
            .provider_endpoint,
        morph.provider_endpoint
    );
    let bedrock = settings(Some("amazon/ergo-1.0"), Some("amazon-bedrock/global"), None).unwrap();
    let auto = settings(Some("amazon/ergo-1.0"), None, None).unwrap();
    for selection in [morph, bedrock, auto] {
        let prepared = runtime
            .prepare_turn_context(
                &session,
                &branch,
                None,
                vec![],
                None,
                None,
                selection.settings_revision_id,
            )
            .unwrap();
        assert_eq!(
            prepared.request.provider_endpoint,
            selection.provider_endpoint
        );
    }
    assert!(settings(None, Some("morph/fp4"), None).is_err());
    assert!(
        runtime
            .update_session_settings(
                session.session_id,
                branch.branch_id,
                Some(ConnectionId::new("local")),
                Some(Some("local-model".into())),
                None,
                Some("morph/fp4".into())
            )
            .is_err()
    );
}

#[test]
fn runtime_updates_session_connection_and_model() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    let updated = runtime
        .update_session_settings(
            session.session_id,
            branch.branch_id,
            Some(ConnectionId::new("openai")),
            Some(Some("o4-mini".to_owned())),
            None,
            None,
        )
        .expect("update session");
    assert_eq!(updated.connection_id, ConnectionId::new("openai"));
    assert_eq!(updated.model_id.as_deref(), Some("o4-mini"));

    let reset = runtime
        .update_session_settings(
            session.session_id,
            branch.branch_id,
            None,
            Some(None),
            None,
            None,
        )
        .expect("reset model");
    assert_eq!(reset.connection_id, ConnectionId::new("openai"));
    assert_eq!(reset.model_id, None);
}

#[test]
fn runtime_rejects_unconfigured_connection_before_settings_update() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    let error = runtime
        .update_session_settings(
            session.session_id,
            branch.branch_id,
            Some(ConnectionId::new("missing")),
            Some(Some("ghost-model".to_owned())),
            None,
            None,
        )
        .expect_err("unconfigured connection should fail");

    assert!(matches!(
        error,
        BelltowerError::Config(message)
            if message.starts_with("connection `missing` is not configured")
    ));
    let unchanged = runtime
        .load_session(session.session_id)
        .expect("load session")
        .expect("session remains");
    assert_eq!(unchanged.connection_id, ConnectionId::new("local"));
    assert_eq!(unchanged.model_id, None);
    assert_eq!(unchanged.settings_revision_id, session.settings_revision_id);
}

#[tokio::test]
async fn compact_branch_context_is_runtime_owned_and_records_event() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");
    let first_context = "first task context ".repeat(1_000);
    runtime
        .append_message(&session, &branch, Role::User, &first_context)
        .expect("first message");
    runtime
        .append_message(&session, &branch, Role::Assistant, "acknowledged")
        .expect("assistant message");
    runtime
        .append_message(&session, &branch, Role::User, "latest request")
        .expect("latest message");

    let prepared = runtime
        .compact_branch_context(&session, &branch, &Default::default(), &[])
        .await
        .expect("compact branch context");
    let compaction = prepared.compaction.expect("forced compaction");

    assert_eq!(prepared.connection.id, ConnectionId::new("openai"));
    assert_eq!(prepared.model_id, "o4-mini");
    assert!(
        compaction
            .summary
            .contains("Earlier conversation compacted")
    );
    assert_eq!(compaction.trigger, ContextCompactionTrigger::Forced);
    assert_eq!(compaction.phase, ContextCompactionPhase::Manual);
    assert_eq!(compaction.status, ContextCompactionStatus::Completed);
    assert_eq!(compaction.provider.as_deref(), Some("openai-compatible"));
    assert_eq!(compaction.model.as_deref(), Some("o4-mini"));
    assert!(compaction.context_boundary_seq_id.is_some());
    assert!(compaction.source_event_id.is_some());
    assert!(compaction.summary_message_id.is_some());
    assert!(compaction.first_kept_message_id.is_some());
    assert_eq!(compaction.first_kept_branch_id, Some(branch.branch_id));
    assert!(compaction.first_kept_seq_id.is_some());

    let events = runtime
        .all_events(session.session_id)
        .expect("events after compaction");
    let event = events
        .iter()
        .find(|event| matches!(event.payload, EventPayload::ContextCompacted { .. }))
        .expect("context compacted event");
    assert_eq!(compaction.source_event_id, Some(event.event_id));
    match &event.payload {
        EventPayload::ContextCompacted {
            compaction_id,
            trigger,
            phase,
            status,
            reason,
            provider,
            model,
            context_boundary_seq_id,
            summary_message_id,
            first_kept_message_id,
            first_kept_branch_id,
            first_kept_seq_id,
            latency_ms,
            summary,
            ..
        } => {
            assert_eq!(*compaction_id, compaction.compaction_id);
            assert_eq!(*trigger, ContextCompactionTrigger::Forced);
            assert_eq!(*phase, ContextCompactionPhase::Manual);
            assert_eq!(*status, ContextCompactionStatus::Completed);
            assert_eq!(reason.as_deref(), Some("forced"));
            assert_eq!(provider.as_deref(), Some("openai-compatible"));
            assert_eq!(model.as_deref(), Some("o4-mini"));
            assert_eq!(*context_boundary_seq_id, compaction.context_boundary_seq_id);
            assert_eq!(*summary_message_id, compaction.summary_message_id);
            assert_eq!(*first_kept_message_id, compaction.first_kept_message_id);
            assert_eq!(*first_kept_branch_id, Some(branch.branch_id));
            assert_eq!(*first_kept_seq_id, compaction.first_kept_seq_id);
            assert!(latency_ms.is_some());
            assert!(summary.contains("Earlier conversation compacted"));
        }
        _ => unreachable!("matched context compacted event"),
    }
}

#[tokio::test]
async fn compact_branch_context_does_not_record_an_ineffective_compaction() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("compact-noop".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .append_message(&session, &branch, Role::User, "first task context")
        .expect("first message");
    runtime
        .append_message(&session, &branch, Role::Assistant, "acknowledged")
        .expect("assistant message");
    runtime
        .append_message(&session, &branch, Role::User, "latest request")
        .expect("latest message");

    let prepared = runtime
        .compact_branch_context(&session, &branch, &Default::default(), &[])
        .await
        .expect("compact branch context");

    assert!(prepared.compaction.is_none());
    let events = runtime
        .all_events(session.session_id)
        .expect("events after no-op");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::ContextCompacted { .. }))
    );
}

#[tokio::test]
async fn turn_preflight_builds_provider_before_recording_context_compaction() {
    let mut config = BelltowerConfig::from_embedded().expect("config");
    config.context.reserve_tokens = 250_000;
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("provider-preflight".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .append_message(&session, &branch, Role::User, "first task context")
        .expect("first message");
    runtime
        .append_message(&session, &branch, Role::Assistant, "acknowledged")
        .expect("assistant message");
    runtime
        .configure_session_budget(
            session.session_id,
            branch.branch_id,
            BudgetConfig {
                max_turns: Some(1),
                ..BudgetConfig::default()
            },
        )
        .expect("configure single-turn budget");
    let admitted_turn = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "latest request"),
        )
        .expect("admit latest request")
    {
        UserMessageAdmission::Started(admitted_turn) => admitted_turn,
        _ => panic!("idle session should admit the turn"),
    };

    let result = runtime
        .turn_orchestrator()
        .run_session_turns(
            &FailingProviderPreflightAdapters,
            TurnRunRequest::new(session.clone(), branch.clone(), admitted_turn)
                .expect("admitted turn request"),
        )
        .await;

    let error = result.expect_err("provider preflight should fail");
    assert!(matches!(error, BelltowerError::Auth(_)));

    let events = runtime.all_events(session.session_id).expect("events");
    assert!(
        events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::SessionError { .. })),
        "preflight failure should be durable"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::ContextCompacted { .. })),
        "context compaction must not be recorded before executable provider preflight"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event.payload,
            EventPayload::TurnContextManifestRecorded { .. }
        )),
        "context manifests describe executable LLM calls, not failed provider preflight"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::CompletionRequested { .. })),
        "completion request should not be recorded before provider preflight succeeds"
    );
    let seq_for = |predicate: fn(&EventPayload) -> bool| {
        events
            .iter()
            .find(|event| predicate(&event.payload))
            .and_then(|event| event.seq_id)
            .expect("expected durable event")
    };
    let checkpoint_seq =
        seq_for(|payload| matches!(payload, EventPayload::BudgetCheckpoint { .. }));
    let cancellation_seq =
        seq_for(|payload| matches!(payload, EventPayload::SessionCancelled { .. }));
    let finish_seq = seq_for(|payload| matches!(payload, EventPayload::TurnFinished { .. }));
    assert!(checkpoint_seq < cancellation_seq);
    assert!(cancellation_seq < finish_seq);
    assert_eq!(
        runtime
            .inspect_session(session.session_id)
            .expect("inspect session")
            .expect("session exists")
            .runtime_state,
        SessionRuntimeState::Idle
    );
}

#[test]
fn admitted_turn_cannot_be_rebound_to_another_session_or_branch() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session_a, branch_a) = runtime
        .create_session(
            "/tmp/project-a".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("capability-a".to_owned()),
            None,
        )
        .expect("session a");
    let (session_b, branch_b) = runtime
        .create_session(
            "/tmp/project-b".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("capability-b".to_owned()),
            None,
        )
        .expect("session b");
    let admitted_a = match runtime
        .admit_user_message(&session_a, &branch_a, Message::text(Role::User, "task a"))
        .expect("admit a")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session should admit task a"),
    };
    let admitted_b = match runtime
        .admit_user_message(&session_b, &branch_b, Message::text(Role::User, "task b"))
        .expect("admit b")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session should admit task b"),
    };

    let mut wrong_branch = branch_a.clone();
    wrong_branch.branch_id = bt_core::BranchId::new();
    assert!(matches!(
        TurnRunRequest::new(session_a.clone(), wrong_branch, admitted_a),
        Err(BelltowerError::InvalidState(_))
    ));
    assert!(matches!(
        TurnRunRequest::new(session_a, branch_a, admitted_b),
        Err(BelltowerError::InvalidState(_))
    ));
}

#[test]
fn session_queue_inspection_reports_canonical_pending_controls() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");
    let paused_turn_id = TurnId::new();

    runtime
        .queue_message(
            session.session_id,
            branch.branch_id,
            Message::text(Role::User, "queued follow-up"),
        )
        .expect("queue message");
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            json!({"command": "pwd"}),
            Some(paused_turn_id),
        )
        .expect("shell tool call requested");
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            Some(paused_turn_id),
        )
        .expect("approval requested");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            json!({"question": "Continue?", "choices": ["yes", "no"]}),
            Some(paused_turn_id),
        )
        .expect("ask tool call requested");

    let inspection = runtime
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");

    assert_eq!(inspection.queued_messages.len(), 1);
    assert_eq!(inspection.pending_approvals.len(), 1);
    assert_eq!(inspection.pending_inputs.len(), 1);
    assert_eq!(inspection.pending_approvals[0].tool_name, "shell");
    assert_eq!(inspection.pending_approvals[0].branch_id, branch.branch_id);
    assert_eq!(inspection.pending_approvals[0].turn_id, paused_turn_id);
    assert_eq!(
        inspection.pending_approvals[0].settings_revision_id,
        session.settings_revision_id
    );
    assert_eq!(inspection.pending_inputs[0].branch_id, branch.branch_id);
    assert_eq!(inspection.pending_inputs[0].turn_id, paused_turn_id);
    assert_eq!(
        inspection.pending_inputs[0].settings_revision_id,
        session.settings_revision_id
    );
    assert!(matches!(
        inspection.queued_messages[0].message.parts.as_slice(),
        [bt_core::MessagePart::Text { text }] if text == "queued follow-up"
    ));
}

fn assert_recovered_prompt(
    runtime: &BelltowerRuntime,
    id: bt_core::SessionId,
    turn: TurnId,
    expected: &str,
) {
    let window = runtime.chat_window(id, None, None).unwrap();
    let events: Vec<_> = window
        .events
        .iter()
        .filter(|e| e.turn_id == Some(turn))
        .collect();
    assert!(
        events
            .iter()
            .any(|e| e.payload["TurnFinished"]["status"] == expected)
    );
    assert!(events.iter().any(|e| match expected {
        "awaiting_approval" => e.payload.get("ToolApprovalRequested").is_some(),
        "awaiting_input" => e.payload["ToolCallRequested"]["tool_name"] == "ask",
        _ => false,
    }));
    assert!(
        !events
            .iter()
            .any(|e| e.payload.get("ToolExecutionFinished").is_some())
    );
}

#[test]
fn resumable_approval_call_uses_original_branch() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");
    let child_branch = runtime
        .create_branch(session.session_id, branch.branch_id, None, false, None)
        .expect("child branch");
    let paused_turn_id = TurnId::new();

    runtime
        .record_turn_started(
            session.session_id,
            child_branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn");
    runtime
        .record_tool_call_requested(
            session.session_id,
            child_branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            json!({"command": "pwd"}),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    runtime
        .record_approval_requested(
            session.session_id,
            child_branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            Some(paused_turn_id),
        )
        .expect("approval requested");

    // Crash after the prompt was committed but before the pause reached the journal.
    drop(runtime);
    let runtime =
        BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), file.path()).unwrap();
    assert_recovered_prompt(
        &runtime,
        session.session_id,
        paused_turn_id,
        "awaiting_approval",
    );

    let resumable = runtime
        .resumable_approval_call(session.session_id, ToolCallId::new("call-shell"), "shell")
        .expect("approval lookup")
        .expect("resumable approval");

    assert_eq!(resumable.session.session_id, session.session_id);
    assert_eq!(resumable.branch.branch_id, child_branch.branch_id);
    assert_eq!(resumable.turn_id, paused_turn_id);
    assert_eq!(resumable.settings_revision_id, session.settings_revision_id);
    assert_eq!(resumable.tool_call.call_id, "call-shell");
    assert_eq!(resumable.tool_call.arguments["command"], json!("pwd"));
}

#[test]
fn resumable_input_call_uses_original_branch() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");
    let child_branch = runtime
        .create_branch(session.session_id, branch.branch_id, None, false, None)
        .expect("child branch");
    let paused_turn_id = TurnId::new();

    runtime
        .record_turn_started(
            session.session_id,
            child_branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn");
    runtime
        .record_tool_call_requested(
            session.session_id,
            child_branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            json!({"question": "Continue?", "choices": ["yes", "no"]}),
            Some(paused_turn_id),
        )
        .expect("tool call requested");

    runtime
        .recover_abandoned_turn(
            session.session_id,
            child_branch.branch_id,
            paused_turn_id,
            "worker stopped",
        )
        .unwrap();
    assert_recovered_prompt(
        &runtime,
        session.session_id,
        paused_turn_id,
        "awaiting_input",
    );

    let resumable = runtime
        .resumable_input_call(session.session_id, ToolCallId::new("call-ask"))
        .expect("input lookup")
        .expect("resumable input");

    assert_eq!(resumable.session.session_id, session.session_id);
    assert_eq!(resumable.branch.branch_id, child_branch.branch_id);
    assert_eq!(resumable.turn_id, paused_turn_id);
    assert_eq!(resumable.settings_revision_id, session.settings_revision_id);
    assert_eq!(resumable.tool_call.call_id, "call-ask");
    assert_eq!(
        resumable.tool_call.arguments["question"],
        json!("Continue?")
    );
}

#[test]
fn resumable_input_call_requires_turn_provenance() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            json!({"question": "Continue?"}),
            None,
        )
        .expect("tool call requested");

    let error = runtime
        .resumable_input_call(session.session_id, ToolCallId::new("call-ask"))
        .expect_err("missing turn provenance should fail");
    assert!(
        error
            .to_string()
            .contains("missing canonical turn metadata")
    );
}

#[test]
fn completed_tool_calls_are_not_resumable() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");
    let paused_turn_id = TurnId::new();

    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            json!({"question": "Continue?"}),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    runtime
        .record_tool_execution(
            session.session_id,
            branch.branch_id,
            ToolResultEnvelope {
                images: Vec::new(),
                call_id: ToolCallId::new("call-ask"),
                tool_name: "ask".to_owned(),
                is_error: false,
                output: json!({"response": "yes"}),
                duration_ms: None,
            },
            Some(paused_turn_id),
        )
        .expect("tool execution");

    assert!(
        runtime
            .resumable_input_call(session.session_id, ToolCallId::new("call-ask"))
            .expect("input lookup after completion")
            .is_none()
    );
}

#[test]
fn clear_queued_messages_drains_session_control_queue() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .queue_message(
            session.session_id,
            branch.branch_id,
            Message::text(Role::User, "queued follow-up"),
        )
        .expect("queue first");
    runtime
        .queue_message(
            session.session_id,
            branch.branch_id,
            Message::text(Role::User, "queued second"),
        )
        .expect("queue second");

    let cleared = runtime
        .clear_queued_messages(
            session.session_id,
            "Dropped by explicit queue clear.",
            "Dropped by explicit queue clear.",
            true,
        )
        .expect("clear queue");
    assert_eq!(cleared.len(), 2);

    let inspection = runtime
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert!(inspection.queued_messages.is_empty());
}

#[tokio::test]
async fn queued_follow_up_keeps_enqueued_settings_revision_and_image_after_restart() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let project = tempfile::tempdir().unwrap();
    let db = project.path().join("session.sqlite");
    std::fs::write(project.path().join("fixture.txt"), "small read").unwrap();
    let runtime = BelltowerRuntime::open(config.clone(), &db).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            project.path().to_str().unwrap().into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("revision-queue".to_owned()),
            None,
        )
        .expect("session creation");

    let UserMessageAdmission::Started(active) = runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "Review the assay"),
        )
        .unwrap()
    else {
        panic!("expected an active turn");
    };
    let bytes = include_bytes!("../../../../fixtures/images/pixel.gif");
    let mut follow_up = Message::text(Role::User, "Check this image");
    follow_up.push_part(MessagePart::Image {
        image: bt_core::ImageInput::from_bytes(bytes).unwrap(),
    });
    let message_id = follow_up.message_id;
    assert_eq!(
        runtime
            .admit_user_message_with_participants(
                &session,
                &branch,
                follow_up,
                None,
                Some(session.settings_revision_id),
            )
            .unwrap(),
        UserMessageAdmission::Queued { position: 1 }
    );
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            active.turn_id(),
            "openai-compatible".into(),
            "o4-mini".into(),
            "completed".into(),
            Some("stop".into()),
            1,
        )
        .unwrap();
    runtime
        .update_session_settings(
            session.session_id,
            branch.branch_id,
            Some(ConnectionId::new("local")),
            Some(Some("local-model".into())),
            None,
            None,
        )
        .expect("update session");
    drop(runtime);

    let runtime = BelltowerRuntime::open(config, &db).expect("reopen runtime");
    let updated = runtime.load_session(session.session_id).unwrap().unwrap();
    assert_eq!(
        updated.settings_revision_id,
        session.settings_revision_id + 1
    );
    assert_eq!(updated.connection_id, ConnectionId::new("local"));
    assert_eq!(updated.model_id.as_deref(), Some("local-model"));
    // The caller's snapshot still matches its expectation, but the store
    // changed before commit. Admission must not retry with the new provider.
    assert!(matches!(
        runtime.admit_user_message_with_participants(
            &session,
            &branch,
            Message::text(Role::User, "Do not reroute"),
            None,
            Some(session.settings_revision_id),
        ),
        Err(bt_core::BelltowerError::SettingsChanged)
    ));
    let queued = runtime
        .events_of_kind(
            session.session_id,
            "session.queued_message.enqueued",
            Some(branch.branch_id),
        )
        .unwrap();
    let [head] = queued.as_slice() else {
        panic!("expected one enqueued message");
    };
    let dispatch = runtime
        .resume_queued_message(&updated, head.event_id)
        .expect("dispatch queued")
        .expect("queued dispatch");
    assert_eq!(
        dispatch.settings_revision_id(),
        session.settings_revision_id
    );

    let turn_id = dispatch.turn_id();
    // Check the provider request after the runtime hydrates images from the journal.
    let adapters = ReportCaptureAdapters(Arc::default());
    runtime
        .turn_orchestrator()
        .run_session_turns(
            &adapters,
            TurnRunRequest::new(updated, branch, dispatch).unwrap(),
        )
        .await
        .expect("run queued turn");
    let instructions = runtime
        .events_of_kind(session.session_id, "turn.instructions.recorded", None)
        .unwrap();
    let revisions: Vec<_> = instructions
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::TurnInstructionProvenanceRecorded { provenance }
                if provenance.turn_id == turn_id =>
            {
                Some(provenance.settings_revision_id)
            }
            _ => None,
        })
        .collect();
    assert!(!revisions.is_empty());
    assert!(
        revisions
            .iter()
            .all(|id| *id == session.settings_revision_id)
    );
    let requests = adapters.0.requests.lock().unwrap();
    let request = requests.first().expect("queued provider request");
    assert_eq!(request.connection_id, ConnectionId::new("openai"));
    assert_eq!(request.model, "o4-mini");
    let sent = request
        .messages
        .iter()
        .find(|m| m.message_id == message_id)
        .expect("queued follow-up");
    let mut images = sent.images();
    assert_eq!(images.next().expect("attachment").decode().unwrap(), bytes);
    assert!(images.next().is_none());
}

#[test]
fn reopened_runtime_preserves_pending_control_state() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .queue_message(
            session.session_id,
            branch.branch_id,
            Message::text(Role::User, "queued follow-up"),
        )
        .expect("queue message");
    runtime
        .steer_session(
            session.session_id,
            branch.branch_id,
            "keep going".to_owned(),
            None,
        )
        .expect("steer session");
    runtime
        .cancel_session(session.session_id, branch.branch_id, "user request")
        .expect("cancel session");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopened runtime");
    let inspection = reopened
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert!(inspection.cancel_requested);
    assert_eq!(inspection.pending_steer_count, 1);
    assert_eq!(inspection.queued_messages.len(), 1);
}

#[test]
fn reopened_runtime_dispatches_queued_message_once() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .queue_message(
            session.session_id,
            branch.branch_id,
            Message::text(Role::User, "queued follow-up"),
        )
        .expect("queue message");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopened");
    let head = reopened
        .events_of_kind(session.session_id, "session.queued_message.enqueued", None)
        .unwrap()[0]
        .event_id;
    assert!(
        reopened
            .resume_queued_message(&session, bt_core::EventId::new())
            .unwrap()
            .is_none()
    );
    let dispatched = reopened
        .resume_queued_message(&session, head)
        .expect("dispatch queued")
        .expect("queued branch");
    assert_eq!(dispatched.branch_id(), branch.branch_id);
    assert!(
        reopened
            .resume_queued_message(&session, head)
            .unwrap()
            .is_none()
    );
    drop(reopened);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopened again");
    assert!(
        reopened
            .dispatch_next_queued_message(&session)
            .expect("dispatch after replay")
            .is_none()
    );
    let queue = reopened
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert!(queue.queued_messages.is_empty());
    let messages = reopened
        .messages(session.session_id, Some(branch.branch_id))
        .expect("messages");
    assert_eq!(messages.len(), 1);
}

fn pending_shell(
    runtime: &BelltowerRuntime,
    root: &std::path::Path,
) -> (crate::ResumableToolCall, ApprovalRequest) {
    let (session, branch) = runtime
        .create_session(
            root.to_str().unwrap().into(),
            ConnectionId::new("openai"),
            Some("o4-mini".into()),
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let id = session.session_id;
    let bid = branch.branch_id;
    let UserMessageAdmission::Started(turn) = runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "propose a change"),
        )
        .unwrap()
    else {
        panic!("missing turn")
    };
    let request = approval_request(
        id,
        "proposal",
        "shell",
        json!({"command":"echo dispatched > marker"}),
    );
    runtime
        .record_tool_call_requested(
            id,
            bid,
            request.call_id.clone(),
            "shell".into(),
            request.arguments.clone(),
            Some(turn.turn_id()),
        )
        .unwrap();
    runtime
        .record_approval_requested_for_request(id, bid, &request, Some(turn.turn_id()), None)
        .unwrap();
    runtime
        .record_active_turn_finished(
            id,
            bid,
            turn.turn_id(),
            "openai-compatible".into(),
            "o4-mini".into(),
            "awaiting_approval".into(),
            Some("ToolCalls".into()),
            1,
        )
        .unwrap();
    let pending = runtime
        .resumable_approval_call(id, request.call_id.clone(), "shell")
        .unwrap()
        .unwrap();
    (pending, request)
}

#[tokio::test]
async fn denied_call_is_journalled_even_when_the_connection_was_removed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("session.sqlite");
    let mut config = BelltowerConfig::from_embedded().unwrap();
    let runtime = BelltowerRuntime::open(config.clone(), &db).unwrap();
    let (pending, request) = pending_shell(&runtime, dir.path());
    drop(runtime);
    config
        .connections
        .retain(|c| c.id != pending.session.connection_id);
    let runtime = BelltowerRuntime::open(config, &db).unwrap();
    let turn = runtime
        .resume_approval(
            &pending,
            &request,
            ApprovalDecision::Denied {
                decided_by: "tester".into(),
                decided_at: OffsetDateTime::now_utc(),
                reason: Some("keep original".into()),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
            false,
        )
        .unwrap();
    let id = pending.session.session_id;
    runtime
        .turn_orchestrator()
        .run_session_turns(
            &FailingProviderPreflightAdapters,
            TurnRunRequest::new(pending.session, pending.branch, turn).unwrap(),
        )
        .await
        .expect_err("model continuation should fail");
    assert!(!dir.path().join("marker").exists());
    let events = runtime.all_events(id).unwrap();
    let results: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::ToolExecutionFinished { result, .. } => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].output["reason"], "keep original");
    assert!(runtime.pending_approvals(id).unwrap().is_empty());
    assert_eq!(runtime.active_turn_claim(id).unwrap(), None);
}

#[tokio::test]
async fn approval_rechecks_authority_after_discovery_before_dispatch() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Revoked(AtomicBool);

    impl TurnExecutionAdapters for Revoked {
        fn check_dispatch(&self) -> bt_core::Result<()> {
            if self.0.load(Ordering::SeqCst) {
                Err(BelltowerError::AccountUnavailable)
            } else {
                Ok(())
            }
        }

        fn build_tool_registry<'a>(
            &'a self,
            _: &'a bt_core::SessionRecord,
            _: bt_core::BranchId,
        ) -> TurnAdapterFuture<'a, BuiltInToolRegistry> {
            Box::pin(async {
                self.check_dispatch()?;
                tokio::task::yield_now().await;
                self.0.store(true, Ordering::SeqCst);
                Ok(BuiltInToolRegistry::new())
            })
        }

        fn provider_for_connection<'a>(
            &'a self,
            _: &'a ConnectionDescriptor,
        ) -> TurnAdapterFuture<'a, Arc<dyn Provider>> {
            panic!("a failed dispatch must stop before any model call")
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let runtime = BelltowerRuntime::open(
        BelltowerConfig::from_embedded().unwrap(),
        dir.path().join("session.sqlite"),
    )
    .unwrap();
    let (pending, request) = pending_shell(&runtime, dir.path());
    let id = pending.session.session_id;
    let turn = runtime
        .resume_approval(
            &pending,
            &request,
            ApprovalDecision::Approved {
                decided_by: "tester".into(),
                decided_at: OffsetDateTime::now_utc(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
            false,
        )
        .unwrap();
    let error = runtime
        .turn_orchestrator()
        .run_session_turns(
            &Revoked(AtomicBool::new(false)),
            TurnRunRequest::new(pending.session, pending.branch, turn).unwrap(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, BelltowerError::AccountUnavailable));
    assert!(!dir.path().join("marker").exists());
    let events = runtime.all_events(id).unwrap();
    assert_eq!(events.iter().filter(|e| matches!(&e.payload,
        EventPayload::ToolExecutionFinished{result,..} if result.output["error"]["code"]=="account_unavailable"
    )).count(),1);
    assert_eq!(runtime.active_turn_claim(id).unwrap(), None);
}

#[test]
fn resumed_approval_turn_keeps_paused_settings_revision_after_later_change() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("revision-approval".to_owned()),
            None,
        )
        .expect("session creation");
    let paused_turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            json!({ "command": "printf approved" }),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            Some(paused_turn_id),
        )
        .expect("approval requested");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "awaiting_approval".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("paused turn finished");

    let updated = runtime
        .update_session_settings(
            session.session_id,
            branch.branch_id,
            Some(ConnectionId::new("local")),
            None,
            None,
            None,
        )
        .expect("update session");
    assert_eq!(
        updated.settings_revision_id,
        session.settings_revision_id + 1
    );

    let resumable = runtime
        .resumable_approval_call(session.session_id, ToolCallId::new("call-shell"), "shell")
        .expect("resumable approval lookup")
        .expect("resumable approval");
    let request = approval_request(
        session.session_id,
        "call-shell",
        "shell",
        json!({"command":"printf approved"}),
    );
    let decision = ApprovalDecision::Approved {
        decided_at: time::OffsetDateTime::now_utc(),
        decided_by: "test".to_owned(),
        scope: ApprovalScope::Once,
        source: ApprovalDecisionSource::Human,
    };
    let mut stale = resumable.clone();
    let mut snapshot = request.snapshot(ToolOperationInitiator::Agent, "agent_turn", None);
    snapshot.request_fingerprint = "shell:fnv1a64:old".into();
    stale.approval_request_snapshot = Some(snapshot);
    let error = runtime
        .resume_approval(&stale, &request, decision.clone(), true)
        .expect_err("a stale snapshot cannot grant execution or change chat policy");
    assert!(error.to_string().contains("Deny it"));
    assert!(!runtime.session_approval_is_auto(session.session_id));
    let resumed = runtime
        .bootstrap_resumed_approval_turn(&resumable, &request, decision)
        .expect("bootstrap resumed approval");
    assert_eq!(resumed.settings_revision_id, session.settings_revision_id);
    assert!(
        runtime
            .pending_approvals(session.session_id)
            .expect("pending approvals after bootstrap")
            .is_empty()
    );

    let events = runtime.all_events(session.session_id).expect("events");
    assert!(!events.iter().any(|event| {
        matches!(
            &event.payload,
            EventPayload::ToolExecutionFinished { call_id, .. }
                if *call_id == ToolCallId::new("call-shell")
        )
    }));
    let resumed_start = events
        .into_iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::TurnStarted {
                    turn_id,
                    source: TurnStartSource::ApprovalResume,
                    settings_revision_id,
                    ..
                } if *turn_id == resumed.turn_id
                    && *settings_revision_id == session.settings_revision_id
            )
        })
        .expect("resumed turn started");

    match resumed_start.payload {
        EventPayload::TurnStarted {
            provider,
            model,
            settings_revision_id,
            ..
        } => {
            assert_eq!(provider, "openai-compatible");
            assert_eq!(model, "o4-mini");
            assert_eq!(settings_revision_id, session.settings_revision_id);
        }
        other => panic!("unexpected payload: {other:?}"),
    }
}

#[test]
fn exhausted_budget_blocks_resumed_approval_without_resolving_pending_work() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("budgeted-approval-resume".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .configure_session_budget(
            session.session_id,
            branch.branch_id,
            BudgetConfig {
                max_turns: Some(1),
                ..BudgetConfig::default()
            },
        )
        .expect("configure budget");

    let paused_turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-budgeted-shell");
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            json!({ "command": "printf approved" }),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            Some(paused_turn_id),
        )
        .expect("approval requested");
    assert_eq!(
        runtime
            .record_active_turn_finished(
                session.session_id,
                branch.branch_id,
                paused_turn_id,
                "openai-compatible".to_owned(),
                "o4-mini".to_owned(),
                "awaiting_approval".to_owned(),
                Some("ToolCalls".to_owned()),
                1,
            )
            .expect("paused turn finished"),
        BudgetEnforcementOutcome::Exhausted
    );

    let resumable = runtime
        .resumable_approval_call(session.session_id, call_id.clone(), "shell")
        .expect("resumable approval lookup")
        .expect("resumable approval");
    let event_count = runtime
        .all_events(session.session_id)
        .expect("events before rejected resume")
        .len();
    let error = runtime
        .bootstrap_resumed_approval_turn(
            &resumable,
            &approval_request(
                session.session_id,
                "call-budgeted-shell",
                "shell",
                json!({ "command": "printf approved" }),
            ),
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        )
        .expect_err("exhausted budget must reject approval resume");
    assert!(error.to_string().contains("session budget exhausted"));

    let queue = runtime
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert_eq!(queue.pending_approvals.len(), 1);
    assert!(queue.cancel_requested);
    assert_eq!(
        runtime
            .all_events(session.session_id)
            .expect("events after rejected resume")
            .len(),
        event_count
    );
    runtime
        .configure_session_budget(
            session.session_id,
            branch.branch_id,
            BudgetConfig {
                max_turns: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        !runtime
            .inspect_queue(session.session_id)
            .unwrap()
            .unwrap()
            .cancel_requested
    );
    runtime
        .bootstrap_resumed_approval_turn(
            &resumable,
            &approval_request(
                session.session_id,
                "call-budgeted-shell",
                "shell",
                json!({"command":"printf approved"}),
            ),
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        )
        .expect("renewed allowance releases the original pending approval");
}

#[test]
fn renewing_root_releases_only_eligible_child_work_after_restart() {
    let file = NamedTempFile::new().unwrap();
    let open =
        || BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), file.path()).unwrap();
    let runtime = open();
    let (root, rb) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let spawn = |name: &str| {
        runtime
            .spawn_child_session(
                root.session_id,
                rb.branch_id,
                None,
                name.into(),
                None,
                None,
                None,
            )
            .unwrap()
    };
    let (pending, pb) = spawn("pending");
    let (queued, qb) = spawn("queue");
    let (stopped, sb) = spawn("operator");
    let (limited, lb) = spawn("limited");
    let (wake, wb) = spawn("wake");
    let id = pending.session_id;
    let call = ToolCallId::new("check");
    let args = json!({"command":"printf approved"});
    let UserMessageAdmission::Started(turn) = runtime
        .admit_user_message(&pending, &pb, Message::text(Role::User, "run"))
        .unwrap()
    else {
        panic!("expected a turn")
    };
    runtime
        .record_tool_call_requested(
            id,
            pb.branch_id,
            call.clone(),
            "shell".into(),
            args.clone(),
            Some(turn.turn_id()),
        )
        .unwrap();
    runtime
        .record_approval_requested(
            id,
            pb.branch_id,
            call.clone(),
            "shell".into(),
            Some(turn.turn_id()),
        )
        .unwrap();
    runtime
        .queue_message(
            queued.session_id,
            qb.branch_id,
            Message::text(Role::User, "again"),
        )
        .unwrap();
    runtime
        .send_related_session_message(
            root.session_id,
            rb.branch_id,
            None,
            wake.session_id,
            wb.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "start".into(),
            vec![],
        )
        .unwrap();
    runtime
        // Even a free-form human reason matching a budget marker must stay binding.
        .cancel_session(stopped.session_id, sb.branch_id, "budget_exhausted")
        .unwrap();
    runtime
        .configure_session_budget(
            root.session_id,
            rb.branch_id,
            BudgetConfig {
                max_cost_usd: Some(0.0),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        runtime
            .record_active_turn_finished(
                id,
                pb.branch_id,
                turn.turn_id(),
                "local".into(),
                "fixture".into(),
                "awaiting_approval".into(),
                Some("ToolCalls".into()),
                1
            )
            .unwrap(),
        BudgetEnforcementOutcome::Exhausted
    );
    for (child, branch) in [
        (&queued, &qb),
        (&stopped, &sb),
        (&limited, &lb),
        (&wake, &wb),
    ] {
        runtime
            .configure_session_budget(
                child.session_id,
                branch.branch_id,
                BudgetConfig {
                    max_turns: (child == &limited).then_some(0),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(runtime.is_cancelled(child.session_id).unwrap());
    }
    assert!(runtime.is_cancelled(id).unwrap());
    drop(runtime);
    let runtime = open();
    runtime
        .configure_session_budget(root.session_id, rb.branch_id, BudgetConfig::default())
        .unwrap();
    drop(runtime);
    let runtime = open();
    assert!(runtime.is_cancelled(stopped.session_id).unwrap());
    assert!(runtime.is_cancelled(limited.session_id).unwrap());
    for child in [id, queued.session_id, wake.session_id] {
        assert!(!runtime.is_cancelled(child).unwrap());
        assert_eq!(
            runtime
                .events_of_kind(child, "session.cancel.cleared", None)
                .unwrap()
                .len(),
            1
        );
    }
    for first in [true, false] {
        assert_eq!(
            runtime
                .dispatch_next_queued_message(&queued)
                .unwrap()
                .is_some(),
            first
        );
        assert_eq!(
            runtime
                .claim_next_related_session_message(wake.session_id)
                .unwrap()
                .is_some(),
            first
        );
    }
    let request = approval_request(id, "check", "shell", args);
    let paused = runtime
        .resumable_approval_call(id, call, "shell")
        .unwrap()
        .unwrap();
    let approve = || {
        runtime.bootstrap_resumed_approval_turn(
            &paused,
            &request,
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "Mira".into(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        )
    };
    approve().unwrap();
    assert!(approve().is_err());
    assert!(runtime.pending_approvals(id).unwrap().is_empty());
}

#[test]
fn exact_input_resume_recovers_a_stop_committed_before_restart() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("cancelled-input-resume".to_owned()),
            None,
        )
        .expect("session creation");

    let paused_turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-cancelled-ask");
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "ask".to_owned(),
            json!({ "question": "Continue?" }),
            Some(paused_turn_id),
        )
        .expect("ask requested");
    assert_eq!(
        runtime
            .record_active_turn_finished(
                session.session_id,
                branch.branch_id,
                paused_turn_id,
                "openai-compatible".to_owned(),
                "o4-mini".to_owned(),
                "awaiting_input".to_owned(),
                Some("ToolCalls".to_owned()),
                1,
            )
            .expect("paused turn finished"),
        BudgetEnforcementOutcome::NotConfigured
    );
    // Reproduce a database with an old pending stop and an unanswered ask.
    drop(runtime);
    SqliteSessionStore::open(file.path())
        .unwrap()
        .append_event(&EventEnvelope::new(
            session.session_id,
            branch.branch_id,
            SpanKind::Agent,
            EventPayload::SessionCancelled {
                reason: "late operator stop".into(),
            },
        ))
        .unwrap();
    let runtime =
        BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), file.path()).unwrap();
    assert!(
        runtime
            .inspect_queue(session.session_id)
            .unwrap()
            .unwrap()
            .cancel_requested
    );
    let resumable = runtime
        .resumable_input_call(session.session_id, call_id.clone())
        .expect("resumable input lookup")
        .expect("resumable input");
    let mut stale = resumable.clone();
    stale.requested_seq_id -= 1;
    let answer = ToolResultEnvelope {
        images: Vec::new(),
        call_id,
        tool_name: "ask".to_owned(),
        is_error: false,
        output: json!({ "response": "yes" }),
        duration_ms: Some(1),
    };
    assert!(
        runtime
            .bootstrap_resumed_input_turn(&stale, answer.clone())
            .is_err()
    );
    assert!(
        runtime
            .inspect_queue(session.session_id)
            .unwrap()
            .unwrap()
            .cancel_requested
    );
    runtime
        .bootstrap_resumed_input_turn(&resumable, answer)
        .expect("explicit resume");
    let queue = runtime.inspect_queue(session.session_id).unwrap().unwrap();
    assert!(queue.pending_inputs.is_empty());
    assert!(!queue.cancel_requested);
    let events = runtime.all_events(session.session_id).unwrap();
    assert!(events.windows(2).any(|pair| matches!(
        pair[0].payload,
        EventPayload::SessionCancelCleared { .. }
    ) && matches!(
        pair[1].payload,
        EventPayload::TurnStarted {
            source: TurnStartSource::InputResume,
            ..
        }
    )));
}

#[test]
fn reopened_runtime_closes_interrupted_resumed_approval_turns() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("resume-recovery-approval".to_owned()),
            None,
        )
        .expect("session creation");
    let paused_turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            json!({ "command": "printf approved" }),
            Some(paused_turn_id),
        )
        .expect("tool call requested");
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            Some(paused_turn_id),
        )
        .expect("approval requested");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "awaiting_approval".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("paused turn finished");
    let resumable = runtime
        .resumable_approval_call(session.session_id, ToolCallId::new("call-shell"), "shell")
        .expect("resumable approval lookup")
        .expect("resumable approval");
    runtime
        .bootstrap_resumed_approval_turn(
            &resumable,
            &approval_request(
                session.session_id,
                "call-shell",
                "shell",
                json!({ "command": "printf approved" }),
            ),
            ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
        )
        .expect("bootstrap resumed approval");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopened runtime");
    let queue = reopened
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert_eq!(queue.runtime_state, SessionRuntimeState::Idle);
    assert!(queue.pending_approvals.is_empty());

    let execution = reopened
        .session_execution(session.session_id)
        .expect("execution inspection")
        .expect("execution exists");
    let resumed = execution
        .turns
        .into_iter()
        .find(|turn| matches!(turn.source, Some(TurnStartSource::ApprovalResume)))
        .expect("resumed approval turn");
    assert_eq!(resumed.status.as_deref(), Some("failed"));
    assert_eq!(
        resumed.finish_reason.as_deref(),
        Some("interrupted_after_resume")
    );
    assert!(resumed.finished_at.is_some());

    let events = reopened.all_events(session.session_id).expect("events");
    let original = events
        .iter()
        .find(|e| matches!(e.payload, EventPayload::ToolCallRequested { .. }))
        .unwrap()
        .event_id;
    for kind in [
        "tool.operation.recorded",
        "tool.approval.requested",
        "tool.approval.resolved",
        "tool.execution.finished",
        "turn.started",
    ] {
        let event = events.iter().rev().find(|e| e.kind() == kind).unwrap();
        assert_eq!(
            event.attributes[bt_core::TOOL_REQUEST_EVENT_ATTRIBUTE],
            json!(original),
            "{kind}"
        );
    }
    let recovered_results = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::ToolExecutionFinished {
                call_id, result, ..
            } if *call_id == ToolCallId::new("call-shell") => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(recovered_results.len(), 1);
    assert!(recovered_results[0].is_error);
    assert_eq!(
        recovered_results[0].output["error"]["code"],
        "tool_outcome_unknown_after_restart"
    );
    drop(reopened);

    let reopened_again = BelltowerRuntime::open(config, file.path()).expect("second reopen");
    let terminal_count = reopened_again
        .all_events(session.session_id)
        .expect("events")
        .into_iter()
        .filter(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished { call_id, .. }
                    if *call_id == ToolCallId::new("call-shell")
            )
        })
        .count();
    assert_eq!(terminal_count, 1);
}

#[test]
fn reopened_runtime_closes_interrupted_resumed_input_turns() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("resume-recovery-input".to_owned()),
            None,
        )
        .expect("session creation");
    let paused_turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("paused turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-ask"),
            "ask".to_owned(),
            json!({ "question": "Continue?" }),
            Some(paused_turn_id),
        )
        .expect("ask requested");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            paused_turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "awaiting_input".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("paused turn finished");
    let resumable = runtime
        .resumable_input_call(session.session_id, ToolCallId::new("call-ask"))
        .expect("resumable input lookup")
        .expect("resumable input");
    runtime
        .bootstrap_resumed_input_turn(
            &resumable,
            ToolResultEnvelope {
                images: Vec::new(),
                call_id: ToolCallId::new("call-ask"),
                tool_name: "ask".to_owned(),
                is_error: false,
                output: json!({ "response": "yes" }),
                duration_ms: Some(1),
            },
        )
        .expect("bootstrap resumed input");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopened runtime");
    let queue = reopened
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert_eq!(queue.runtime_state, SessionRuntimeState::Idle);
    assert!(queue.pending_inputs.is_empty());

    let execution = reopened
        .session_execution(session.session_id)
        .expect("execution inspection")
        .expect("execution exists");
    let resumed = execution
        .turns
        .into_iter()
        .find(|turn| matches!(turn.source, Some(TurnStartSource::InputResume)))
        .expect("resumed input turn");
    assert_eq!(resumed.status.as_deref(), Some("failed"));
    assert_eq!(
        resumed.finish_reason.as_deref(),
        Some("interrupted_after_resume")
    );
    assert!(resumed.finished_at.is_some());
    drop(reopened);

    let reopened_again = BelltowerRuntime::open(config, file.path()).expect("second reopen");
    let terminal_count = reopened_again
        .all_events(session.session_id)
        .expect("events")
        .into_iter()
        .filter(|event| {
            matches!(
                &event.payload,
                EventPayload::ToolExecutionFinished { call_id, .. }
                    if *call_id == ToolCallId::new("call-ask")
            )
        })
        .count();
    assert_eq!(terminal_count, 1);
}

#[test]
fn reopened_runtime_closes_interrupted_user_message_turns() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("journal.sqlite");
    let runtime = BelltowerRuntime::open(config.clone(), &db).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("active-turn-recovery".to_owned()),
            None,
        )
        .expect("session creation");
    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    let proposals = ["call-list", "not-started"].map(|id| {
        Message::from_part(
            Role::Assistant,
            MessagePart::ToolCall {
                call: ToolCall {
                    call_id: id.into(),
                    tool_name: "list".into(),
                    arguments: json!({"path":"."}),
                },
            },
        )
    });
    runtime
        .record_tool_batch_transition(
            session.session_id,
            branch.branch_id,
            turn_id,
            ToolCallId::new("call-list"),
            "list".into(),
            json!({"path":"."}),
            ToolOperationContext::default(),
            Some(bt_core::SpanId::new()),
            &proposals,
        )
        .unwrap();
    let before = runtime.all_events(session.session_id).unwrap();
    let error = BelltowerRuntime::open(config.clone(), &db)
        .err()
        .expect("journal already in use");
    assert!(matches!(error, BelltowerError::JournalInUse(_)));
    #[cfg(unix)]
    {
        let alias = dir.path().join("alias.sqlite");
        std::os::unix::fs::symlink(&db, &alias).unwrap();
        assert!(BelltowerRuntime::open(config.clone(), alias).is_err());
    }
    let _other = BelltowerRuntime::open(config.clone(), dir.path().join("other.sqlite")).unwrap();
    let reader = SqliteSessionStore::open(&db).unwrap();
    let export = dir.path().join("export");
    std::fs::create_dir(&export).unwrap();
    reader
        .freeze_task_evidence(session.session_id, &export)
        .unwrap();
    assert_eq!(reader.load_all_events(session.session_id).unwrap(), before);
    drop(runtime);

    let reopened = BelltowerRuntime::open(config, &db).expect("reopened runtime");
    let execution = reopened
        .session_execution(session.session_id)
        .expect("execution inspection")
        .expect("execution exists");
    let recovered = execution
        .turns
        .into_iter()
        .find(|turn| turn.turn_id == turn_id)
        .expect("recovered turn");
    assert_eq!(recovered.status.as_deref(), Some("failed"));
    assert_eq!(
        recovered.finish_reason.as_deref(),
        Some("interrupted_after_restart")
    );
    assert!(recovered.finished_at.is_some());
    let result = reopened
        .all_events(session.session_id)
        .expect("events")
        .into_iter()
        .find_map(|event| match event.payload {
            EventPayload::ToolExecutionFinished {
                call_id, result, ..
            } if call_id == ToolCallId::new("call-list") => Some(result),
            _ => None,
        })
        .expect("recovered tool result");
    assert_eq!(
        result.output["error"]["code"],
        "tool_outcome_unknown_after_restart"
    );
    let unstarted: Vec<_> = reopened
        .all_events(session.session_id)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.payload {
            EventPayload::ToolExecutionFinished {
                call_id, result, ..
            } if call_id.0 == "not-started" => Some(result),
            _ => None,
        })
        .collect();
    let skipped = reopened
        .inspect_tool_call(session.session_id, ToolCallId::new("not-started"))
        .unwrap()
        .unwrap();
    assert!(skipped.requested_at.is_none() && skipped.requested_seq_id.is_none());
    assert_eq!(skipped.turn_id, Some(turn_id));
    assert_eq!(skipped.branch_id, Some(branch.branch_id));
    assert!(skipped.completed_at.is_some());
    assert_eq!(unstarted.len(), 1);
    assert_eq!(unstarted[0].output["error"]["code"], "tool_not_started");
}

#[test]
fn recovered_runtime_rejects_tool_writes_for_an_interrupted_turn() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("stale-tool-writer".to_owned()),
            None,
        )
        .expect("session creation");
    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");

    drop(runtime);
    let runtime = BelltowerRuntime::open(config, file.path()).expect("recovered runtime");
    let event_count = runtime
        .all_events(session.session_id)
        .expect("events after recovery")
        .len();
    let raw_chunk_count = runtime
        .raw_chunks(session.session_id, 100)
        .expect("raw chunks after recovery")
        .len();
    let call_id = ToolCallId::new("call-after-recovery");
    let arguments = json!({ "path": "README.md" });
    let request_error = runtime
        .record_tool_request_transition(
            session.session_id,
            branch.branch_id,
            turn_id,
            call_id.clone(),
            "read".to_owned(),
            arguments.clone(),
            ToolOperationContext::default(),
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: ToolCall {
                        tool_name: "read".to_owned(),
                        call_id: call_id.to_string(),
                        arguments,
                    },
                },
            ),
        )
        .expect_err("recovered turn rejects a stale tool request");
    assert!(
        request_error
            .to_string()
            .contains("does not own the active turn")
    );

    let result = ToolResultEnvelope {
        images: Vec::new(),
        call_id,
        tool_name: "read".to_owned(),
        is_error: false,
        output: json!({ "content": "stale" }),
        duration_ms: Some(1),
    };
    let terminal_error = runtime
        .record_tool_terminal_transition(
            session.session_id,
            branch.branch_id,
            turn_id,
            result.clone(),
            Message::from_part(Role::Tool, MessagePart::ToolResult { result }),
        )
        .expect_err("recovered turn rejects a stale tool result");
    assert!(
        terminal_error
            .to_string()
            .contains("does not own the active turn")
    );

    let approval_error = runtime
        .record_approval(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("approval-after-recovery"),
            "shell".to_owned(),
            ApprovalDecision::Denied {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "stale-runtime".to_owned(),
                reason: Some("stale".to_owned()),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Runtime,
            },
            Some(turn_id),
        )
        .expect_err("recovered turn rejects a legacy approval write");
    assert!(
        approval_error
            .to_string()
            .contains("does not own the active turn")
    );

    let legacy_request_error = runtime
        .record_tool_call_requested_with_context(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("legacy-request-after-recovery"),
            "read".to_owned(),
            json!({ "path": "README.md" }),
            ToolOperationContext::default(),
            Some(turn_id),
        )
        .expect_err("recovered turn rejects a legacy tool request write");
    assert!(
        legacy_request_error
            .to_string()
            .contains("does not own the active turn")
    );

    let legacy_execution_error = runtime
        .record_tool_execution(
            session.session_id,
            branch.branch_id,
            ToolResultEnvelope {
                images: Vec::new(),
                call_id: ToolCallId::new("legacy-result-after-recovery"),
                tool_name: "read".to_owned(),
                is_error: false,
                output: json!({ "content": "stale" }),
                duration_ms: Some(1),
            },
            Some(turn_id),
        )
        .expect_err("recovered turn rejects a legacy tool result write");
    assert!(
        legacy_execution_error
            .to_string()
            .contains("does not own the active turn")
    );

    let completion_request_error = runtime
        .record_completion_requested(
            session.session_id,
            branch.branch_id,
            1,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            turn_id,
        )
        .expect_err("recovered turn rejects a completion request write");
    assert!(
        completion_request_error
            .to_string()
            .contains("does not own the active turn")
    );

    let completion_chunk_error = runtime
        .record_completion_chunk(
            session.session_id,
            branch.branch_id,
            Some(1),
            Vec::new(),
            None,
            Some(turn_id),
        )
        .expect_err("recovered turn rejects a completion chunk write");
    assert!(
        completion_chunk_error
            .to_string()
            .contains("does not own the active turn")
    );

    let raw_chunk_error = runtime
        .record_raw_chunk(
            session.session_id,
            branch.branch_id,
            "openai-compatible".to_owned(),
            "completion".to_owned(),
            Some(1),
            b"stale raw bytes",
            Some(turn_id),
        )
        .expect_err("recovered turn rejects a raw chunk write");
    assert!(
        raw_chunk_error
            .to_string()
            .contains("does not own the active turn")
    );

    let unpaired_raw_chunk_error = runtime
        .append_raw_chunk(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            "openai-compatible",
            "completion",
            Some(1),
            b"stale unpaired raw bytes",
        )
        .expect_err("recovered turn rejects an unpaired raw chunk write");
    assert!(
        unpaired_raw_chunk_error
            .to_string()
            .contains("does not own the active turn")
    );

    let provenance_error = runtime
        .record_turn_instruction_provenance(
            session.session_id,
            branch.branch_id,
            TurnInstructionProvenance {
                turn_id,
                provider: "openai-compatible".to_owned(),
                model: "o4-mini".to_owned(),
                settings_revision_id: session.settings_revision_id,
                core_prompt: InstructionDocument {
                    source: "embedded".to_owned(),
                    title: "core".to_owned(),
                    body: "stale instructions".to_owned(),
                },
                provider_overlay: None,
                instructions: Vec::new(),
                rendered_system_prompt: "stale instructions".to_owned(),
            },
            None,
        )
        .expect_err("recovered turn rejects stale instruction provenance");
    assert!(
        provenance_error
            .to_string()
            .contains("does not own the active turn")
    );
    assert_eq!(
        runtime
            .all_events(session.session_id)
            .expect("events after stale writes")
            .len(),
        event_count
    );
    assert_eq!(
        runtime
            .raw_chunks(session.session_id, 100)
            .expect("raw chunks after stale writes")
            .len(),
        raw_chunk_count
    );
}

#[test]
fn reopened_runtime_recovers_denied_tool_with_deterministic_result() {
    for immediate in [false, true] {
        let config = BelltowerConfig::from_embedded().expect("config");
        let file = NamedTempFile::new().expect("tempfile");
        let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
        let (session, branch) = runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("openai"),
                Some("o4-mini".to_owned()),
                SessionToolMode::Extended,
                Some("denied-tool-recovery".to_owned()),
                None,
            )
            .expect("session creation");
        let turn_id = TurnId::new();
        let call_id = ToolCallId::new("call-denied");
        runtime
            .record_turn_started(
                session.session_id,
                branch.branch_id,
                turn_id,
                "openai-compatible".to_owned(),
                "o4-mini".to_owned(),
                1,
                session.settings_revision_id,
                TurnStartSource::UserMessage,
                None,
            )
            .expect("turn started");
        runtime
            .record_tool_call_requested(
                session.session_id,
                branch.branch_id,
                call_id.clone(),
                "shell".to_owned(),
                json!({ "command": "false" }),
                Some(turn_id),
            )
            .expect("tool request");
        if immediate {
            rusqlite::Connection::open(file.path())
                .unwrap()
                .execute(
                    "INSERT INTO workspace_fork_boundary VALUES (?1, 1)",
                    [session.session_id.to_string()],
                )
                .unwrap();
        } else {
            runtime
                .record_approval_requested(
                    session.session_id,
                    branch.branch_id,
                    call_id.clone(),
                    "shell".to_owned(),
                    Some(turn_id),
                )
                .expect("approval request");
        }
        runtime
            .record_approval(
                session.session_id,
                branch.branch_id,
                call_id.clone(),
                "shell".to_owned(),
                ApprovalDecision::Denied {
                    decided_at: OffsetDateTime::now_utc(),
                    decided_by: "test".to_owned(),
                    reason: Some("not permitted".to_owned()),
                    scope: ApprovalScope::Once,
                    source: if immediate {
                        ApprovalDecisionSource::Policy {
                            rule: "deny".into(),
                        }
                    } else {
                        ApprovalDecisionSource::Human
                    },
                },
                Some(turn_id),
            )
            .expect("approval denied");
        drop(runtime);

        let reopened = BelltowerRuntime::open(config, file.path()).expect("reopened runtime");
        let result = reopened
            .all_events(session.session_id)
            .expect("events")
            .into_iter()
            .find_map(|event| match event.payload {
                EventPayload::ToolExecutionFinished {
                    call_id: event_call_id,
                    result,
                    ..
                } if event_call_id == call_id => Some(result),
                _ => None,
            })
            .expect("recovered denied result");
        assert!(result.is_error);
        assert_eq!(result.output["error"], "tool `shell` was denied");
        assert!(result.output["error"]["code"].is_null());
        assert_eq!(result.output["reason"], "not permitted");
    }
}

#[test]
fn reused_call_id_inspection_and_resume_target_latest_pending_request() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("latest-request-inspection".to_owned()),
            None,
        )
        .expect("session creation");
    let call_id = ToolCallId::new("call-reused");

    let first_turn = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            first_turn,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("first turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            json!({"command":"pwd"}),
            Some(first_turn),
        )
        .expect("first request");
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            Some(first_turn),
        )
        .expect("first approval request");
    runtime
        .record_approval(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
            Some(first_turn),
        )
        .expect("first approval resolution");
    let first_result = ToolResultEnvelope {
        images: Vec::new(),
        call_id: call_id.clone(),
        tool_name: "shell".to_owned(),
        is_error: false,
        output: json!({"stdout":"first"}),
        duration_ms: Some(1),
    };
    runtime
        .record_tool_terminal_transition(
            session.session_id,
            branch.branch_id,
            first_turn,
            first_result.clone(),
            Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: first_result,
                },
            ),
        )
        .expect("first terminal");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            first_turn,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("ToolCalls".to_owned()),
            1,
        )
        .expect("first turn finished");

    let second_turn = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            second_turn,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            2,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("second turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            json!({"command":"ls"}),
            Some(second_turn),
        )
        .expect("second request");
    let pre_approval = runtime
        .inspect_tool_call(session.session_id, call_id.clone())
        .expect("inspect new request")
        .expect("new request inspection");
    assert!(pre_approval.approval_status.is_none());
    assert!(pre_approval.approval_request_snapshot.is_none());
    assert!(pre_approval.approval_resolution.is_none());
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            Some(second_turn),
        )
        .expect("second approval request");

    let inspection = runtime
        .inspect_tool_call(session.session_id, call_id.clone())
        .expect("inspect call")
        .expect("call inspection");
    assert_eq!(inspection.turn_id, Some(second_turn));
    assert_eq!(inspection.execution_status.as_deref(), Some("requested"));
    assert_eq!(inspection.approval_status.as_deref(), Some("pending"));
    assert_eq!(inspection.arguments, Some(json!({"command":"ls"})));
    assert!(inspection.completed_seq_id.is_none());
    assert!(inspection.completed_at.is_none());
    assert!(inspection.result.is_none());
    assert!(
        runtime
            .resumable_approval_call(session.session_id, call_id, "shell")
            .expect("resumable call")
            .is_some()
    );
}

#[test]
fn same_turn_reused_call_id_resets_turn_and_trace_summaries() {
    check_reused_call_summary(false);
    check_reused_call_summary(true);
}

fn check_reused_call_summary(skipped: bool) {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("same-turn-call-reuse".to_owned()),
            None,
        )
        .expect("session creation");
    let turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-reused-in-turn");
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            json!({"command":"pwd"}),
            Some(turn_id),
        )
        .expect("first request");
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            Some(turn_id),
        )
        .expect("first approval request");
    runtime
        .record_approval(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::now_utc(),
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: ApprovalDecisionSource::Human,
            },
            Some(turn_id),
        )
        .expect("first approval");
    runtime
        .record_tool_execution(
            session.session_id,
            branch.branch_id,
            ToolResultEnvelope {
                images: Vec::new(),
                call_id: call_id.clone(),
                tool_name: "shell".to_owned(),
                is_error: false,
                output: json!({"stdout":"old"}),
                duration_ms: Some(1),
            },
            Some(turn_id),
        )
        .expect("first result");

    let runtime = if skipped {
        let proposals = [("first", "list"), (call_id.0.as_str(), "read")].map(|(id, name)| {
            Message::from_part(
                Role::Assistant,
                MessagePart::ToolCall {
                    call: ToolCall {
                        call_id: id.into(),
                        tool_name: name.into(),
                        arguments: json!({"path":"."}),
                    },
                },
            )
        });
        runtime
            .record_tool_batch_transition(
                session.session_id,
                branch.branch_id,
                turn_id,
                ToolCallId::new("first"),
                "list".into(),
                json!({"path":"."}),
                ToolOperationContext::default(),
                Some(bt_core::SpanId::new()),
                &proposals,
            )
            .expect("start batch");
        drop(runtime);
        BelltowerRuntime::open(config, file.path()).expect("recover interrupted batch")
    } else {
        runtime
            .record_tool_call_requested(
                session.session_id,
                branch.branch_id,
                call_id.clone(),
                "read".to_owned(),
                json!({"path":"README.md"}),
                Some(turn_id),
            )
            .expect("second request");

        runtime
    };

    let turn = runtime
        .turn_history(session.session_id)
        .expect("turn history")
        .into_iter()
        .find(|turn| turn.turn_id == turn_id)
        .expect("turn summary");
    let trace_turn = runtime
        .session_execution(session.session_id)
        .expect("session execution")
        .expect("execution exists")
        .turns
        .into_iter()
        .find(|turn| turn.turn_id == turn_id)
        .expect("trace turn");
    assert_eq!(turn.tool_calls, trace_turn.tool_calls);
    assert_eq!(turn.tool_calls.len(), if skipped { 2 } else { 1 });
    let read = turn
        .tool_calls
        .iter()
        .find(|tool| tool.call_id == call_id)
        .unwrap();
    assert_eq!(read.tool_name, "read");
    assert!(read.approval_status.is_none());
    assert_eq!(read.execution_status.as_deref(), skipped.then_some("error"));
}

#[test]
fn reopened_runtime_scopes_recovery_to_reused_call_request() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("reused-call-id-recovery".to_owned()),
            None,
        )
        .expect("session creation");
    let completed_turn = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            completed_turn,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("completed turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-reused"),
            "list".to_owned(),
            json!({ "path": "." }),
            Some(completed_turn),
        )
        .expect("historical tool request");
    let historical_result = ToolResultEnvelope {
        images: Vec::new(),
        call_id: ToolCallId::new("call-reused"),
        tool_name: "list".to_owned(),
        is_error: false,
        output: json!({ "entries": [] }),
        duration_ms: Some(1),
    };
    runtime
        .record_tool_terminal_transition(
            session.session_id,
            branch.branch_id,
            completed_turn,
            historical_result.clone(),
            Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: historical_result,
                },
            ),
        )
        .expect("historical terminal transition");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            completed_turn,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("stop".to_owned()),
            1,
        )
        .expect("historical turn finished");

    let interrupted_turn = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            interrupted_turn,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            2,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("interrupted turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-reused"),
            "list".to_owned(),
            json!({ "path": "src" }),
            Some(interrupted_turn),
        )
        .expect("reused tool request");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopened runtime");
    let terminals = reopened
        .all_events(session.session_id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.payload {
            EventPayload::ToolExecutionFinished {
                call_id, result, ..
            } if call_id == ToolCallId::new("call-reused") => Some((event.turn_id, result)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(terminals.len(), 2);
    let recovered = terminals
        .iter()
        .find(|(turn_id, _)| *turn_id == Some(interrupted_turn))
        .expect("recovered terminal for interrupted request");
    assert_eq!(
        recovered.1.output["error"]["code"],
        "tool_outcome_unknown_after_restart"
    );
}

#[test]
fn idle_cancelled_session_stays_idle_for_queue_inspection() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("idle-cancel".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .cancel_session(session.session_id, branch.branch_id, "cancel idle session")
        .expect("cancel session");

    let inspection = runtime
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert_eq!(inspection.runtime_state, SessionRuntimeState::Idle);
    assert!(inspection.cancel_requested);
}

#[test]
fn reopened_runtime_applies_steer_once() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .steer_session(
            session.session_id,
            branch.branch_id,
            "keep going".to_owned(),
            Some("0000-0000-0000-0001".to_owned().try_into().unwrap()),
        )
        .expect("steer session");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopened");
    assert!(
        reopened
            .apply_pending_steers(&session, &branch)
            .expect("apply steers")
            .is_some()
    );
    drop(reopened);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopened again");
    assert!(
        reopened
            .apply_pending_steers(&session, &branch)
            .expect("apply steers again")
            .is_none()
    );
    let messages = reopened
        .messages(session.session_id, Some(branch.branch_id))
        .expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].participant.as_ref().unwrap().to_string(),
        "0000-0000-0000-0001"
    );
}

#[test]
fn pending_steers_apply_only_to_their_recorded_branch() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("branch-steer".to_owned()),
            None,
        )
        .expect("session creation");
    let child = runtime
        .create_branch(session.session_id, branch.branch_id, None, false, None)
        .expect("create branch");

    runtime
        .steer_session(
            session.session_id,
            branch.branch_id,
            "stay on root".to_owned(),
            Some("first".to_owned().try_into().unwrap()),
        )
        .expect("first steer");
    runtime
        .steer_session(
            session.session_id,
            branch.branch_id,
            "another instruction".to_owned(),
            Some("second".to_owned().try_into().unwrap()),
        )
        .expect("steer root branch");

    assert!(
        runtime
            .apply_pending_steers(&session, &child)
            .expect("apply child steers")
            .is_none()
    );
    let child_messages = runtime
        .messages(session.session_id, Some(child.branch_id))
        .expect("child messages");
    assert!(child_messages.is_empty());

    let dispatch = runtime
        .apply_pending_steers(&session, &branch)
        .expect("apply root steers")
        .expect("root steer dispatch");
    assert_eq!(dispatch.branch_id, branch.branch_id);
    assert_eq!(dispatch.settings_revision_id, session.settings_revision_id);
    let root_messages = runtime
        .messages(session.session_id, Some(branch.branch_id))
        .expect("root messages");
    assert_eq!(root_messages.len(), 1);
    assert_eq!(root_messages[0].participant, None, "multiple authors");
}

#[test]
fn branch_from_event_replays_only_history_before_fork_boundary() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("branch-from-event".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .append_message(&session, &branch, Role::User, "first")
        .expect("append first");
    runtime
        .append_message(&session, &branch, Role::Assistant, "second")
        .expect("append second");

    let fork_event_id = runtime
        .all_events(session.session_id)
        .expect("events")
        .into_iter()
        .find(|event| {
            matches!(
                &event.payload,
                EventPayload::MessageAppended { message }
                    if message.parts.iter().any(|part| {
                        matches!(part, MessagePart::Text { text } if text == "first")
                    })
            )
        })
        .expect("first message event")
        .event_id;
    let child = runtime
        .create_branch(
            session.session_id,
            branch.branch_id,
            Some(fork_event_id),
            false,
            None,
        )
        .expect("create branch from event");
    runtime
        .append_message(&session, &child, Role::User, "child")
        .expect("append child");

    let child_messages = runtime
        .messages(session.session_id, Some(child.branch_id))
        .expect("child messages");
    let child_texts = child_messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(child_texts.contains(&"first"));
    assert!(child_texts.contains(&"child"));
    assert!(!child_texts.contains(&"second"));
}

#[test]
fn cancel_consumption_drops_pending_controls_across_restart() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    runtime
        .queue_message(
            session.session_id,
            branch.branch_id,
            Message::text(Role::User, "queued follow-up"),
        )
        .expect("queue message");
    runtime
        .steer_session(
            session.session_id,
            branch.branch_id,
            "keep going".to_owned(),
            None,
        )
        .expect("steer session");
    runtime
        .cancel_session(session.session_id, branch.branch_id, "user request")
        .expect("cancel session");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopened");
    assert_eq!(
        reopened
            .consume_post_turn_controls(&session, &branch)
            .expect("consume post turn controls"),
        PostTurnControlAction::Stop
    );
    drop(reopened);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopened again");
    let queue = reopened
        .inspect_queue(session.session_id)
        .expect("queue inspection")
        .expect("queue exists");
    assert!(!queue.cancel_requested);
    assert_eq!(queue.pending_steer_count, 0);
    assert!(queue.queued_messages.is_empty());
}

#[test]
fn current_plan_round_trips_and_new_branch_inherits_it() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    let items = vec![
        PlanItem {
            id: "1".to_owned(),
            content: "Inspect the parser".to_owned(),
            status: PlanStatus::InProgress,
        },
        PlanItem {
            id: "2".to_owned(),
            content: "Add tests".to_owned(),
            status: PlanStatus::Pending,
        },
    ];
    runtime
        .record_plan_updated(session.session_id, branch.branch_id, items.clone(), None)
        .expect("record plan");

    let current = runtime
        .current_plan(session.session_id, branch.branch_id)
        .expect("current plan")
        .expect("plan exists");
    assert_eq!(current.items, items);

    let child_branch = runtime
        .create_branch(session.session_id, branch.branch_id, None, false, None)
        .expect("create child branch");
    let inherited = runtime
        .current_plan(session.session_id, child_branch.branch_id)
        .expect("child branch plan")
        .expect("inherited plan exists");
    assert_eq!(inherited.items, current.items);
}

#[test]
fn historical_forks_inherit_only_the_plan_visible_at_the_selected_event() {
    let config = BelltowerConfig::from_embedded().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let runtime = BelltowerRuntime::open(config, dir.path().join("journal.sqlite")).unwrap();
    let (session, root) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let id = session.session_id;
    let head = |branch| {
        runtime
            .load_branch(id, branch)
            .unwrap()
            .unwrap()
            .head_event_id
            .unwrap()
    };
    let fork = |branch, at| {
        runtime
            .create_branch(id, branch, Some(at), false, None)
            .unwrap()
    };
    let plan = |branch| runtime.current_plan(id, branch).unwrap().map(|p| p.items);
    let first = vec![PlanItem {
        id: "1".into(),
        content: "Original plan".into(),
        status: PlanStatus::Pending,
    }];
    let later = vec![PlanItem {
        id: "2".into(),
        content: "Revised plan".into(),
        status: PlanStatus::Pending,
    }];

    let empty = runtime
        .create_branch(id, root.branch_id, None, false, None)
        .unwrap();
    assert!(empty.parent_event_id.is_none());
    runtime
        .append_message(&session, &root, Role::User, "start")
        .unwrap();
    let before = head(root.branch_id);
    runtime
        .record_plan_updated(id, root.branch_id, first.clone(), None)
        .unwrap();
    let at_first = head(root.branch_id);
    runtime
        .append_message(&session, &root, Role::User, "continue")
        .unwrap();
    let after_first = head(root.branch_id);
    runtime
        .record_plan_updated(id, root.branch_id, vec![], None)
        .unwrap();
    let cleared = head(root.branch_id);
    runtime
        .record_plan_updated(id, root.branch_id, later.clone(), None)
        .unwrap();

    assert!(
        runtime
            .messages(id, Some(empty.branch_id))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        plan(fork(empty.branch_id, head(empty.branch_id)).branch_id),
        None
    );
    assert_eq!(plan(fork(root.branch_id, before).branch_id), None);
    assert_eq!(plan(fork(root.branch_id, cleared).branch_id), Some(vec![]));
    assert_eq!(
        plan(fork(root.branch_id, at_first).branch_id),
        Some(first.clone())
    );
    let child = fork(root.branch_id, after_first);
    let child_start = head(child.branch_id);
    runtime
        .record_plan_updated(id, child.branch_id, later, None)
        .unwrap();
    assert_eq!(
        plan(fork(child.branch_id, child_start).branch_id),
        Some(first)
    );
}

#[test]
fn session_errors_returns_canonical_errors_latest_last() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            Some("qwen3.5:latest".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "qwen3.5:latest".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    runtime
        .record_session_error(
            session.session_id,
            branch.branch_id,
            &bt_core::BelltowerError::Provider("first provider failure".to_owned()),
            Some(turn_id),
            bt_core::SpanKind::Llm,
        )
        .expect("first session error");
    runtime
        .record_session_error(
            session.session_id,
            branch.branch_id,
            &bt_core::BelltowerError::Runtime("second runtime failure".to_owned()),
            Some(turn_id),
            bt_core::SpanKind::Agent,
        )
        .expect("second session error");

    let errors = runtime
        .session_errors(session.session_id)
        .expect("session errors")
        .expect("errors exist");

    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].code, "provider_error");
    assert_eq!(errors[0].turn_id, Some(turn_id));
    assert_eq!(errors[0].span_kind, bt_core::SpanKind::Llm);
    assert!(errors[0].retryable);
    assert_eq!(errors[1].code, "runtime_error");
    assert_eq!(errors[1].span_kind, bt_core::SpanKind::Agent);
}

#[test]
fn session_lineage_walks_root_and_child_sessions() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (parent_session, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("parent".to_owned()),
            None,
        )
        .expect("parent session");
    let (child_session, _) = runtime
        .spawn_child_session(
            parent_session.session_id,
            parent_branch.branch_id,
            None,
            "Review the parent task".into(),
            Some("child".into()),
            Some(ConnectionId::new("local")),
            Some("qwen3.5:latest".into()),
        )
        .expect("spawn child");

    let inspection = runtime
        .session_lineage(child_session.session_id)
        .expect("lineage inspection")
        .expect("lineage exists");

    assert_eq!(inspection.root_session_id, parent_session.session_id);
    assert_eq!(inspection.nodes.len(), 2);
    assert_eq!(
        inspection.nodes[0].session.session_id,
        parent_session.session_id
    );
    assert_eq!(inspection.nodes[0].depth, 0);
    assert_eq!(
        inspection.nodes[1].session.session_id,
        child_session.session_id
    );
    assert_eq!(inspection.nodes[1].depth, 1);
    assert!(inspection.nodes[1].is_focus);
}

#[test]
fn session_workflow_reports_runtime_and_status_counts() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (root_session, root_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("root".to_owned()),
            None,
        )
        .expect("root session");
    runtime
        .append_message(&root_session, &root_branch, Role::User, "hello")
        .expect("append root message");
    runtime
        .record_turn_started(
            root_session.session_id,
            root_branch.branch_id,
            TurnId::new(),
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            root_session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("root turn started");

    let (working_child, _) = runtime
        .spawn_child_session(
            root_session.session_id,
            root_branch.branch_id,
            None,
            "inspect logs".to_owned(),
            Some("worker".to_owned()),
            None,
            None,
        )
        .expect("spawn child");
    runtime
        .append_message(
            &working_child,
            &runtime
                .default_branch(working_child.session_id)
                .expect("default branch lookup")
                .expect("default branch"),
            Role::User,
            "check recent failures",
        )
        .expect("append child message");
    runtime
        .record_approval_requested(
            working_child.session_id,
            runtime
                .default_branch(working_child.session_id)
                .expect("default branch lookup")
                .expect("default branch")
                .branch_id,
            ToolCallId::new("call-shell"),
            "shell".to_owned(),
            None,
        )
        .expect("approval requested");

    // A workflow read needs readiness and counts. It must not replay accounting
    // for this tree or populate the persistent usage cache.
    let audit = rusqlite::Connection::open(file.path()).unwrap();
    audit
        .execute("DELETE FROM session_usage_cache", [])
        .unwrap();
    runtime
        .record_tool_call_requested(
            root_session.session_id,
            root_branch.branch_id,
            ToolCallId::new("empty-ask"),
            "ask".into(),
            serde_json::json!({"question":"\u{2003}"}),
            None,
        )
        .unwrap();
    let workflow = runtime
        .session_workflow(working_child.session_id)
        .expect("workflow inspection")
        .expect("workflow exists");

    assert_eq!(workflow.root_session_id, root_session.session_id);
    assert_eq!(workflow.node_count, 2);
    assert_eq!(workflow.runtime_counts.working, 1);
    assert_eq!(workflow.runtime_counts.waiting_on_approval, 1);
    assert_eq!(workflow.status_counts.active, 2);
    assert_eq!(workflow.status_counts.completed, 0);
    assert_eq!(workflow.nodes[0].child_session_count, 1);
    assert!(workflow.nodes[1].is_focus);
    let cached: u32 = audit
        .query_row("SELECT count(*) FROM session_usage_cache", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cached, 0);
    runtime
        .record_tool_call_requested(
            root_session.session_id,
            root_branch.branch_id,
            ToolCallId::new("valid-ask"),
            "ask".into(),
            serde_json::json!({"question":"Which reference?"}),
            None,
        )
        .unwrap();
    let workflow = runtime
        .session_workflow(root_session.session_id)
        .unwrap()
        .unwrap();
    let inspect = runtime
        .inspect_session(root_session.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(inspect.pending_input_count, 1);
    assert_eq!(
        workflow.nodes[0].runtime_state,
        SessionRuntimeState::WaitingOnInput
    );
    assert_eq!(workflow.nodes[0].runtime_state, inspect.runtime_state);
}

#[test]
fn spawn_child_session_records_delegation_events_and_derived_origin_turn() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (parent_session, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("parent".to_owned()),
            Some("investigate repo layout".to_owned()),
        )
        .expect("parent session");

    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            parent_session.session_id,
            parent_branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            parent_session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    runtime
        .record_turn_finished(
            parent_session.session_id,
            parent_branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("Stop".to_owned()),
            42,
        )
        .expect("turn finished");

    let (child_session, child_branch) = runtime
        .spawn_child_session(
            parent_session.session_id,
            parent_branch.branch_id,
            None,
            "inspect the tests and summarize risks".to_owned(),
            Some("child".to_owned()),
            None,
            None,
        )
        .expect("spawn child session");

    assert_eq!(
        child_session.parent_session_id,
        Some(parent_session.session_id)
    );
    assert_eq!(
        child_session.parent_branch_id,
        Some(parent_branch.branch_id)
    );
    assert_eq!(child_session.parent_turn_id, Some(turn_id));
    assert_eq!(child_session.connection_id, parent_session.connection_id);
    assert_eq!(child_session.model_id, parent_session.model_id);
    assert_eq!(child_branch.session_id, child_session.session_id);

    let parent_events = runtime
        .all_events(parent_session.session_id)
        .expect("parent events");
    assert!(parent_events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionSpawnRequested {
            child_session_id,
            objective,
            connection_id,
            model_id,
        } if *child_session_id == child_session.session_id
            && objective == "inspect the tests and summarize risks"
            && connection_id == "openai"
            && model_id.as_deref() == Some("o4-mini")
            && event.turn_id == Some(turn_id)
    )));
    assert!(parent_events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionSpawned {
            child_session_id,
            child_branch_id,
            objective,
        } if *child_session_id == child_session.session_id
            && *child_branch_id == child_branch.branch_id
            && objective == "inspect the tests and summarize risks"
            && event.turn_id == Some(turn_id)
    )));

    let child_events = runtime
        .all_events(child_session.session_id)
        .expect("child events");
    assert!(matches!(
        child_events.first().map(|event| &event.payload),
        Some(EventPayload::SessionStarted { .. })
    ));
    assert!(child_events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionHandoffRecorded {
            parent_session_id,
            parent_branch_id,
            parent_turn_id,
            objective,
            summary,
        } if *parent_session_id == parent_session.session_id
            && *parent_branch_id == parent_branch.branch_id
            && *parent_turn_id == Some(turn_id)
            && objective == "inspect the tests and summarize risks"
            && summary == "inspect the tests and summarize risks"
    )));

    let listed = runtime.list_sessions().expect("list sessions");
    assert!(
        listed
            .iter()
            .any(|session| session.session_id == child_session.session_id)
    );
}

#[test]
fn spawn_child_session_accepts_explicit_connection_and_model() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (parent_session, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("parent".to_owned()),
            Some("coordinate proof review".to_owned()),
        )
        .expect("parent session");

    let (child_session, _child_branch) = runtime
        .spawn_child_session(
            parent_session.session_id,
            parent_branch.branch_id,
            None,
            "try an independent proof search".to_owned(),
            None,
            Some(ConnectionId::new("openai")),
            Some("gpt-5.4-mini".to_owned()),
        )
        .expect("spawn child session");

    assert_eq!(child_session.connection_id, ConnectionId::new("openai"));
    assert_eq!(child_session.model_id.as_deref(), Some("gpt-5.4-mini"));

    let parent_events = runtime
        .all_events(parent_session.session_id)
        .expect("parent events");
    assert!(parent_events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionSpawnRequested {
            child_session_id,
            objective,
            connection_id,
            model_id,
        } if *child_session_id == child_session.session_id
            && objective == "try an independent proof search"
            && connection_id == "openai"
            && model_id.as_deref() == Some("gpt-5.4-mini")
    )));
}

#[test]
fn related_session_wake_uses_child_settings_and_enters_model_context() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (parent, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("parent session");
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "seek a counterexample".to_owned(),
            Some("critic".to_owned()),
            Some(ConnectionId::new("openai")),
            Some("gpt-5.4-mini".to_owned()),
        )
        .expect("child session");

    let receipt = runtime
        .send_related_session_message(
            parent.session_id,
            parent_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Try to disprove the theorem and report the smallest counterexample.".to_owned(),
            Vec::new(),
        )
        .expect("send wake message");
    assert_eq!(receipt.status, RelatedSessionMessageStatus::Pending);
    runtime
        .append_message(
            &child,
            &child_branch,
            Role::Assistant,
            "Finished the preceding task.",
        )
        .unwrap();

    let admitted = runtime
        .claim_next_related_session_message(child.session_id)
        .expect("claim wake")
        .expect("admitted child turn");
    assert_eq!(admitted.settings_revision_id(), child.settings_revision_id);
    assert!(
        runtime
            .pending_related_session_messages(child.session_id)
            .expect("pending messages")
            .is_empty()
    );
    let messages = runtime
        .related_session_messages(child.session_id)
        .expect("child messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].direction,
        RelatedSessionMessageDirection::Received
    );
    assert_eq!(messages[0].status, RelatedSessionMessageStatus::Claimed);
    assert_eq!(messages[0].resulting_turn_id, Some(admitted.turn_id()));

    let prepared = runtime
        .prepare_turn_context(
            &child,
            &child_branch,
            None,
            Vec::new(),
            None,
            Some(admitted.turn_id()),
            admitted.settings_revision_id(),
        )
        .expect("prepare child context");
    assert_eq!(prepared.model_id, "gpt-5.4-mini");
    assert_eq!(
        prepared.request.messages.last().unwrap().message_id,
        messages[0].message.context_message_id
    );
    assert_eq!(
        prepared.message_sources.last().unwrap().seq_id,
        messages[0].seq_id
    );
    assert!(prepared.request.messages.iter().any(|message| {
        message.text_parts().any(|text| {
            text.contains("Try to disprove the theorem and report the smallest counterexample.")
        })
    }));

    // A later instruction in the same turn must stay after the claimed wake.
    let steer = Message::text(Role::User, "Check the boundary case first.");
    runtime
        .append_raw_message(
            &child,
            &child_branch,
            steer.clone(),
            Some(admitted.turn_id()),
        )
        .unwrap();
    let rebuilt = runtime
        .prepare_turn_context(
            &child,
            &child_branch,
            None,
            vec![],
            None,
            Some(admitted.turn_id()),
            admitted.settings_revision_id(),
        )
        .unwrap();
    let mut expected = prepared.request.messages;
    expected.push(steer);
    assert_eq!(rebuilt.request.messages, expected);

    let alternate_parent_branch = runtime
        .create_branch(
            parent.session_id,
            parent_branch.branch_id,
            None,
            true,
            Some(bt_context::BranchSummary {
                summary: "later parent default".to_owned(),
                files_read: vec![],
                files_modified: vec![],
            }),
        )
        .expect("activate a later parent default");
    let parent_event_count = runtime
        .all_events(parent.session_id)
        .expect("parent events before conflicting reply")
        .len();
    let child_event_count = runtime
        .all_events(child.session_id)
        .expect("child events before conflicting reply")
        .len();
    let error = runtime
        .send_related_session_message(
            child.session_id,
            child_branch.branch_id,
            Some(admitted.turn_id()),
            parent.session_id,
            alternate_parent_branch.branch_id,
            RelatedSessionMessageKind::Progress,
            RelatedSessionDeliveryMode::Notify,
            Some(receipt.message_id),
            "Do not redirect this reply to the later default.".to_owned(),
            Vec::new(),
        )
        .expect_err("reply target must retain the original branch edge");
    assert!(matches!(error, BelltowerError::Protocol(_)));
    assert!(error.to_string().contains("target_branch_id conflicts"));
    assert_eq!(
        runtime
            .all_events(parent.session_id)
            .expect("parent events after conflicting reply")
            .len(),
        parent_event_count
    );
    assert_eq!(
        runtime
            .all_events(child.session_id)
            .expect("child events after conflicting reply")
            .len(),
        child_event_count
    );

    runtime
        .send_related_session_message(
            child.session_id,
            child_branch.branch_id,
            Some(admitted.turn_id()),
            parent.session_id,
            parent_branch.branch_id,
            RelatedSessionMessageKind::Progress,
            RelatedSessionDeliveryMode::Notify,
            Some(receipt.message_id),
            "No counterexample below 100.".to_owned(),
            Vec::new(),
        )
        .expect("send progress to parent");
    let parent_messages = runtime
        .related_session_messages(parent.session_id)
        .expect("parent messages");
    assert_eq!(parent_messages.len(), 2);
    assert_eq!(
        parent_messages
            .last()
            .expect("progress message")
            .message
            .text,
        "No counterexample below 100."
    );
}

#[test]
fn related_session_reply_settlement_tracks_progress_and_terminal_outcome_once() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (parent, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("parent session");
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "produce one durable answer".to_owned(),
            Some("worker".to_owned()),
            None,
            None,
        )
        .expect("child session");
    let other_branch = runtime
        .create_branch(child.session_id, child_branch.branch_id, None, false, None)
        .expect("unrelated child branch");
    let objective = runtime
        .send_related_session_message(
            parent.session_id,
            parent_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Return the exact result.".to_owned(),
            Vec::new(),
        )
        .expect("send objective");
    let admitted = runtime
        .claim_next_related_session_message(child.session_id)
        .expect("claim objective")
        .expect("child turn");

    assert_eq!(
        runtime
            .record_related_turn_outcome(
                child.session_id,
                child_branch.branch_id,
                admitted.turn_id(),
                crate::TurnRunStopReason::AwaitingInput,
            )
            .expect("record progress"),
        1
    );
    assert!(
        runtime
            .related_session_messages(child.session_id)
            .expect("child mailbox")
            .into_iter()
            .find(|record| {
                record.direction == RelatedSessionMessageDirection::Received
                    && record.message.message_id == objective.message_id
            })
            .expect("claimed objective")
            .settlement
            .is_none()
    );
    assert_eq!(
        runtime
            .record_related_turn_outcome(
                child.session_id,
                other_branch.branch_id,
                admitted.turn_id(),
                crate::TurnRunStopReason::Complete,
            )
            .expect("ignore unrelated branch"),
        0
    );
    runtime
        .append_raw_message(
            &child,
            &child_branch,
            Message::text(Role::Assistant, "The exact result is 42."),
            Some(admitted.turn_id()),
        )
        .expect("record assistant answer");
    assert_eq!(
        runtime
            .record_related_turn_outcome(
                child.session_id,
                child_branch.branch_id,
                admitted.turn_id(),
                crate::TurnRunStopReason::Complete,
            )
            .expect("record terminal result"),
        1
    );
    assert_eq!(
        runtime
            .record_related_turn_outcome(
                child.session_id,
                child_branch.branch_id,
                admitted.turn_id(),
                crate::TurnRunStopReason::Complete,
            )
            .expect("retry terminal result"),
        0
    );

    let settlement = runtime
        .related_session_messages(child.session_id)
        .expect("child mailbox")
        .into_iter()
        .find(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.message_id == objective.message_id
        })
        .expect("claimed objective")
        .settlement
        .expect("terminal settlement");
    assert_eq!(settlement.settling_turn_id, admitted.turn_id());
    assert_eq!(settlement.reply_kind, RelatedSessionMessageKind::Result);
    let parent_results = runtime
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.in_reply_to == Some(objective.message_id)
                && record.message.kind == RelatedSessionMessageKind::Result
        })
        .collect::<Vec<_>>();
    assert_eq!(parent_results.len(), 1);
    assert_eq!(parent_results[0].message.text, "The exact result is 42.");
}

#[test]
fn related_session_reply_settlement_supports_sibling_sessions() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (root, root_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("root session");
    let (sender, sender_branch) = runtime
        .spawn_child_session(
            root.session_id,
            root_branch.branch_id,
            None,
            "send a peer question".to_owned(),
            Some("sender".to_owned()),
            None,
            None,
        )
        .expect("sender session");
    let (recipient, recipient_branch) = runtime
        .spawn_child_session(
            root.session_id,
            root_branch.branch_id,
            None,
            "answer a peer question".to_owned(),
            Some("recipient".to_owned()),
            None,
            None,
        )
        .expect("recipient session");
    runtime
        .append_message(
            &recipient,
            &recipient_branch,
            Role::Assistant,
            "Stale answer from an earlier turn.",
        )
        .expect("record prior assistant history");
    let question = runtime
        .send_related_session_message(
            sender.session_id,
            sender_branch.branch_id,
            None,
            recipient.session_id,
            recipient_branch.branch_id,
            RelatedSessionMessageKind::Question,
            RelatedSessionDeliveryMode::Wake,
            None,
            "What did you observe?".to_owned(),
            Vec::new(),
        )
        .expect("send sibling question");
    let admitted = runtime
        .claim_next_related_session_message(recipient.session_id)
        .expect("claim sibling question")
        .expect("recipient turn");
    assert_eq!(
        runtime
            .record_related_turn_outcome(
                recipient.session_id,
                recipient_branch.branch_id,
                admitted.turn_id(),
                crate::TurnRunStopReason::Complete,
            )
            .expect("settle sibling question"),
        1
    );
    assert!(
        runtime
            .related_session_messages(sender.session_id)
            .expect("sender mailbox")
            .into_iter()
            .any(|record| {
                record.direction == RelatedSessionMessageDirection::Received
                    && record.message.in_reply_to == Some(question.message_id)
                    && record.message.kind == RelatedSessionMessageKind::Result
                    && record.message.text == "Related-session turn completed."
            })
    );
}

#[test]
fn cancelled_child_reports_cancellation_and_drops_queued_work_when_its_worker_fails() {
    for abandoned in [true, false] {
        let config = BelltowerConfig::from_embedded().unwrap();
        let file = NamedTempFile::new().unwrap();
        let runtime = BelltowerRuntime::open(config, file.path()).unwrap();
        let (parent, branch) = runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("openai"),
                Some("o4-mini".into()),
                SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap();
        let (child, child_branch, objective) = runtime
            .spawn_child_session_with_initial_objective(
                parent.session_id,
                branch.branch_id,
                None,
                "Count the rows".into(),
                None,
                None,
                None,
            )
            .unwrap();
        let id = child.session_id;
        let branch = child_branch.branch_id;
        let admitted = runtime
            .claim_next_related_session_message(id)
            .unwrap()
            .unwrap();
        let turn = admitted.turn_id();
        runtime
            .queue_message(id, branch, Message::text(Role::User, "Plot the counts"))
            .unwrap();
        runtime.cancel_session(id, branch, "stop").unwrap();

        if abandoned {
            runtime
                .recover_abandoned_turn(id, branch, turn, "worker panicked")
                .unwrap();
        } else {
            runtime
                .fail_admitted_related_turn(
                    &admitted,
                    &BelltowerError::Runtime("dispatch failed".into()),
                )
                .unwrap();
        }

        let history = runtime.turn_history(id).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].turn_id, turn);
        assert_eq!(history[0].status.as_deref(), Some("cancelled"));
        let queue = runtime.inspect_queue(id).unwrap().unwrap();
        assert!(!queue.cancel_requested);
        assert!(queue.queued_messages.is_empty());
        let replies = runtime
            .related_session_messages(parent.session_id)
            .unwrap()
            .into_iter()
            .filter(|record| record.message.in_reply_to == Some(objective.message_id))
            .collect::<Vec<_>>();
        assert_eq!(replies.len(), 1);
        assert_eq!(
            replies[0].message.text,
            "Related-session turn was cancelled."
        );
    }
}

#[test]
fn related_session_dispatch_failure_does_not_settle_before_terminal_commit() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (parent, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("parent session");
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "fail before durable terminal state".to_owned(),
            Some("worker".to_owned()),
            None,
            None,
        )
        .expect("child session");
    let objective = runtime
        .send_related_session_message(
            parent.session_id,
            parent_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Report the dispatch failure.".to_owned(),
            Vec::new(),
        )
        .expect("send objective");
    let admitted = runtime
        .claim_next_related_session_message(child.session_id)
        .expect("claim objective")
        .expect("child turn");

    runtime.inject_next_store_append_error_for_test("terminal write failed");
    runtime
        .fail_admitted_related_turn(
            &admitted,
            &bt_core::BelltowerError::Runtime("dispatch failed".to_owned()),
        )
        .expect_err("terminal failure must remain visible");

    assert!(
        !runtime
            .all_events(child.session_id)
            .expect("child events")
            .iter()
            .any(|event| matches!(
                event.payload,
                EventPayload::TurnFinished { turn_id, .. } if turn_id == admitted.turn_id()
            ))
    );
    assert!(
        runtime
            .related_session_messages(child.session_id)
            .expect("child mailbox")
            .into_iter()
            .find(|record| {
                record.direction == RelatedSessionMessageDirection::Received
                    && record.message.message_id == objective.message_id
            })
            .expect("claimed objective")
            .settlement
            .is_none()
    );
    assert!(
        !runtime
            .related_session_messages(parent.session_id)
            .expect("parent mailbox")
            .into_iter()
            .any(|record| record.message.in_reply_to == Some(objective.message_id))
    );
}

#[test]
fn related_session_dispatch_failure_reconciles_transient_settlement_error() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (parent, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("parent session");
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "reconcile a transient settlement failure".to_owned(),
            Some("worker".to_owned()),
            None,
            None,
        )
        .expect("child session");
    let objective = runtime
        .send_related_session_message(
            parent.session_id,
            parent_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Report the dispatch failure.".to_owned(),
            Vec::new(),
        )
        .expect("send objective");
    let admitted = runtime
        .claim_next_related_session_message(child.session_id)
        .expect("claim objective")
        .expect("child turn");

    runtime.inject_store_append_error_after_successes_for_test(1, "settlement write failed");
    runtime
        .fail_admitted_related_turn(
            &admitted,
            &bt_core::BelltowerError::Runtime("dispatch failed".to_owned()),
        )
        .expect("transient settlement failure is reconciled");

    assert!(
        runtime
            .all_events(child.session_id)
            .expect("child events")
            .iter()
            .any(|event| matches!(
                &event.payload,
                EventPayload::TurnFinished {
                    turn_id,
                    status,
                    ..
                } if *turn_id == admitted.turn_id() && status == "failed"
            ))
    );
    let settlement = runtime
        .related_session_messages(child.session_id)
        .expect("child mailbox")
        .into_iter()
        .find(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.message_id == objective.message_id
        })
        .expect("claimed objective")
        .settlement
        .expect("reconciled settlement");
    assert_eq!(settlement.reply_kind, RelatedSessionMessageKind::Error);
    assert_eq!(settlement.settling_turn_id, admitted.turn_id());
    let replies = runtime
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.in_reply_to == Some(objective.message_id)
                && record.message.kind == RelatedSessionMessageKind::Error
        })
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1);
}

#[test]
fn reopened_runtime_reports_interrupted_subagent_without_retrying_it() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (parent, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("parent session");
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "run a side-effecting experiment".to_owned(),
            Some("experimenter".to_owned()),
            Some(ConnectionId::new("openai")),
            Some("gpt-5.4-mini".to_owned()),
        )
        .expect("child session");
    let objective = runtime
        .send_related_session_message(
            parent.session_id,
            parent_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Run the experiment once and report the result.".to_owned(),
            Vec::new(),
        )
        .expect("send objective");
    let admitted = runtime
        .claim_next_related_session_message(child.session_id)
        .expect("claim objective")
        .expect("child turn");
    drop(runtime);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopen runtime");
    assert!(
        reopened
            .all_events(child.session_id)
            .expect("child events")
            .iter()
            .any(|event| matches!(
                &event.payload,
                EventPayload::TurnFinished {
                    turn_id,
                    finish_reason: Some(reason),
                    ..
                } if *turn_id == admitted.turn_id() && reason == "interrupted_after_restart"
            ))
    );
    let interruption = reopened
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .find(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.in_reply_to == Some(objective.message_id)
                && record.message.kind == RelatedSessionMessageKind::Error
        })
        .expect("interruption notification");
    assert!(
        interruption
            .message
            .text
            .contains("not retried because side effects may have occurred")
    );
    let settlement = reopened
        .related_session_messages(child.session_id)
        .expect("child mailbox")
        .into_iter()
        .find(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.message_id == objective.message_id
        })
        .expect("claimed objective")
        .settlement
        .expect("interrupted objective settlement");
    assert_eq!(settlement.reply_kind, RelatedSessionMessageKind::Error);
    assert_eq!(settlement.settling_turn_id, admitted.turn_id());
    drop(reopened);

    let reopened_again = BelltowerRuntime::open(config, file.path()).expect("second reopen");
    let interruption_count = reopened_again
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.in_reply_to == Some(objective.message_id)
                && record.message.kind == RelatedSessionMessageKind::Error
        })
        .count();
    assert_eq!(interruption_count, 1);
}

#[test]
fn reopened_runtime_repairs_interrupted_subagent_notification_after_terminal_commit() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (parent, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("parent session");
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "run a side-effecting experiment".to_owned(),
            Some("experimenter".to_owned()),
            None,
            None,
        )
        .expect("child session");
    let objective = runtime
        .send_related_session_message(
            parent.session_id,
            parent_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Run the experiment once and report the result.".to_owned(),
            Vec::new(),
        )
        .expect("send objective");
    let admitted = runtime
        .claim_next_related_session_message(child.session_id)
        .expect("claim objective")
        .expect("child turn");
    drop(runtime);

    let mut store = SqliteSessionStore::open(file.path()).expect("store");
    let terminal = EventEnvelope::new(
        child.session_id,
        child_branch.branch_id,
        SpanKind::Agent,
        EventPayload::TurnFinished {
            turn_id: admitted.turn_id(),
            provider: "openai-compatible".to_owned(),
            model: "o4-mini".to_owned(),
            status: "failed".to_owned(),
            finish_reason: Some("interrupted_after_restart".to_owned()),
            latency_ms: 0,
        },
    )
    .with_turn_id(admitted.turn_id());
    store
        .commit_turn_terminal_transition(
            child.session_id,
            child_branch.branch_id,
            admitted.turn_id(),
            &[terminal],
        )
        .expect("terminalize child before notification");
    drop(store);

    let reopened = BelltowerRuntime::open(config, file.path()).expect("reopen runtime");
    let notifications = reopened
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.in_reply_to == Some(objective.message_id)
                && record.message.kind == RelatedSessionMessageKind::Error
        })
        .collect::<Vec<_>>();
    assert_eq!(notifications.len(), 1);
    assert!(
        notifications[0]
            .message
            .text
            .contains("not retried because side effects may have occurred")
    );
    assert!(
        reopened
            .related_session_messages(child.session_id)
            .expect("child mailbox")
            .into_iter()
            .find(|record| {
                record.direction == RelatedSessionMessageDirection::Received
                    && record.message.message_id == objective.message_id
            })
            .expect("claimed objective")
            .settlement
            .is_some()
    );
}

#[test]
fn reopened_runtime_repairs_completed_related_turn_settlement_once() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (parent, parent_branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("parent session");
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "complete before the reply is delivered".to_owned(),
            Some("worker".to_owned()),
            None,
            None,
        )
        .expect("child session");
    let objective = runtime
        .send_related_session_message(
            parent.session_id,
            parent_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Return the recovered result.".to_owned(),
            Vec::new(),
        )
        .expect("send objective");
    let admitted = runtime
        .claim_next_related_session_message(child.session_id)
        .expect("claim objective")
        .expect("child turn");
    runtime
        .append_raw_message(
            &child,
            &child_branch,
            Message::text(Role::Assistant, "Recovered result."),
            Some(admitted.turn_id()),
        )
        .expect("record assistant result");
    drop(runtime);

    let mut store = SqliteSessionStore::open(file.path()).expect("store");
    let terminal = EventEnvelope::new(
        child.session_id,
        child_branch.branch_id,
        SpanKind::Agent,
        EventPayload::TurnFinished {
            turn_id: admitted.turn_id(),
            provider: "openai-compatible".to_owned(),
            model: "o4-mini".to_owned(),
            status: "completed".to_owned(),
            finish_reason: Some("stop".to_owned()),
            latency_ms: 1,
        },
    )
    .with_turn_id(admitted.turn_id());
    store
        .commit_turn_terminal_transition(
            child.session_id,
            child_branch.branch_id,
            admitted.turn_id(),
            &[terminal],
        )
        .expect("commit terminal turn without reply settlement");
    drop(store);

    let reopened = BelltowerRuntime::open(config.clone(), file.path()).expect("reopen runtime");
    let results = reopened
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.in_reply_to == Some(objective.message_id)
                && record.message.kind == RelatedSessionMessageKind::Result
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].message.text, "Recovered result.");
    assert!(
        reopened
            .related_session_messages(child.session_id)
            .expect("child mailbox")
            .into_iter()
            .find(|record| {
                record.direction == RelatedSessionMessageDirection::Received
                    && record.message.message_id == objective.message_id
            })
            .expect("claimed objective")
            .settlement
            .is_some()
    );
    drop(reopened);

    let reopened_again = BelltowerRuntime::open(config, file.path()).expect("second reopen");
    let result_count = reopened_again
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.in_reply_to == Some(objective.message_id)
                && record.message.kind == RelatedSessionMessageKind::Result
        })
        .count();
    assert_eq!(result_count, 1);
}

#[test]
fn session_execution_summarizes_tool_approval_flow() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("demo".to_owned()),
            None,
        )
        .expect("session creation");

    let turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-shell");

    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    runtime
        .record_completion_requested(
            session.session_id,
            branch.branch_id,
            1,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            turn_id,
        )
        .expect("completion requested");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            json!({"command":"pwd"}),
            Some(turn_id),
        )
        .expect("tool call");
    runtime
        .record_approval_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            Some(turn_id),
        )
        .expect("approval requested");
    runtime
        .record_approval(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "shell".to_owned(),
            ApprovalDecision::Approved {
                decided_at: OffsetDateTime::UNIX_EPOCH,
                decided_by: "test".to_owned(),
                scope: ApprovalScope::Once,
                source: bt_core::ApprovalDecisionSource::Runtime,
            },
            Some(turn_id),
        )
        .expect("approval resolved");
    runtime
        .record_tool_execution(
            session.session_id,
            branch.branch_id,
            ToolResultEnvelope {
                images: Vec::new(),
                call_id: call_id.clone(),
                tool_name: "shell".to_owned(),
                is_error: false,
                output: json!({"stdout":"ok"}),
                duration_ms: Some(10),
            },
            Some(turn_id),
        )
        .expect("tool execution");
    runtime
        .record_completion_requested(
            session.session_id,
            branch.branch_id,
            2,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            2,
            turn_id,
        )
        .expect("follow-up completion requested");
    runtime
        .record_raw_chunk_persisted(
            session.session_id,
            branch.branch_id,
            "openai-compatible".to_owned(),
            1,
            "completion".to_owned(),
            Some(2),
            Some(turn_id),
        )
        .expect("raw chunk");
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "o4-mini".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 10,
                    completion_tokens: 12,
                    total_tokens: 22,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: None,
                latency_ms: 123,
            },
            2,
            turn_id,
        )
        .expect("completion finished");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("stop".to_owned()),
            123,
        )
        .expect("turn finished");

    let execution = runtime
        .session_execution(session.session_id)
        .expect("execution inspection")
        .expect("execution exists");

    assert_eq!(execution.session_id, session.session_id);
    assert_eq!(execution.turns.len(), 1);
    assert!(execution.event_counts.session >= 1);
    let turn = &execution.turns[0];
    assert_eq!(turn.source, Some(TurnStartSource::UserMessage));
    assert_eq!(turn.resumed_from_call_id, None);
    assert_eq!(turn.llm_call_count, 2);
    assert_eq!(turn.approval_pause_count, 1);
    assert!(!turn.resumed_after_approval);
    assert_eq!(turn.raw_chunk_count, 1);
    assert_eq!(turn.event_counts.tool, 5);
    assert_eq!(
        turn.usage.as_ref().map(|usage| usage.total_tokens),
        Some(22)
    );
    assert!(turn.cost.as_ref().is_some_and(|cost| cost.total_usd > 0.0));
    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(
        turn.tool_calls[0].approval_status.as_deref(),
        Some("approved")
    );
    assert_eq!(
        turn.tool_calls[0].execution_status.as_deref(),
        Some("completed")
    );
}

#[test]
fn session_execution_reports_turn_start_provenance() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("execution-provenance".to_owned()),
            None,
        )
        .expect("session creation");

    let turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-resume");
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            2,
            session.settings_revision_id,
            TurnStartSource::ApprovalResume,
            Some(call_id.clone()),
        )
        .expect("turn started");
    runtime
        .record_turn_finished(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            "completed".to_owned(),
            Some("tool_result".to_owned()),
            12,
        )
        .expect("turn finished");

    let execution = runtime
        .session_execution(session.session_id)
        .expect("execution inspection")
        .expect("execution exists");
    let turn = &execution.turns[0];
    assert_eq!(turn.source, Some(TurnStartSource::ApprovalResume));
    assert_eq!(turn.resumed_from_call_id, Some(call_id));
    assert!(turn.resumed_after_approval);
}

#[tokio::test]
async fn pending_write_uses_the_observation_before_its_model_request() {
    let db = NamedTempFile::new().unwrap();
    let runtime =
        BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), db.path()).unwrap();
    let (session, branch) = runtime
        .create_session(
            "/workspace".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".into()),
            SessionToolMode::Standard,
            None,
            None,
        )
        .unwrap();
    let (sid, bid, tid) = (session.session_id, branch.branch_id, TurnId::new());
    let args = json!({"path": "settings", "content": "replacement"});
    let observe = |id: &str, hash: &bt_core::PortableHash| {
        let call = ToolCall {
            call_id: id.into(),
            tool_name: "read".into(),
            arguments: json!({"path": "settings"}),
        };
        runtime
            .append_raw_message(
                &session,
                &branch,
                Message::from_part(Role::Assistant, MessagePart::ToolCall { call }),
                None,
            )
            .unwrap();
        let result = ToolResultEnvelope {
            images: Vec::new(),
            call_id: ToolCallId::new(id),
            tool_name: "read".into(),
            is_error: false,
            output: json!({"path": "/workspace/settings", "content_hash": hash, "content": "calibration sample\n".repeat(800)}),
            duration_ms: None,
        };
        runtime
            .append_raw_message(
                &session,
                &branch,
                Message::from_part(Role::Tool, MessagePart::ToolResult { result }),
                None,
            )
            .unwrap();
    };
    let first = bt_core::PortableHash::from_sha256_hex("a".repeat(64));
    observe("before", &first);
    runtime
        .append_message(
            &session,
            &branch,
            Role::User,
            "earlier conversation ".repeat(1000),
        )
        .unwrap();
    runtime
        .append_message(&session, &branch, Role::Assistant, "Acknowledged.")
        .unwrap();
    runtime
        .append_message(&session, &branch, Role::User, "Update the settings.")
        .unwrap();
    let prepared = runtime
        .compact_branch_context(&session, &branch, &Default::default(), &[])
        .await
        .unwrap();
    assert!(prepared.compaction.is_some());
    assert!(
        !prepared
            .request
            .messages
            .iter()
            .any(|m| m.tool_result().is_some())
    );
    assert_eq!(
        prepared
            .file_versions
            .for_write(&session.project_root, &args),
        Some(first.clone())
    );
    runtime
        .record_turn_started(
            sid,
            bid,
            tid,
            "openai-compatible".into(),
            "test".into(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .unwrap();
    runtime
        .record_context_manifest(
            sid,
            bid,
            ContextManifest::from_completion_request(
                tid,
                bid,
                1,
                "openai-compatible",
                "test",
                session.settings_revision_id,
                prepared.context_boundary_seq_id,
                &prepared.request,
                false,
                &prepared.message_sources,
            ),
        )
        .unwrap();
    // A sibling tool can finish before the pending write is even dispatched.
    observe(
        "sibling",
        &bt_core::PortableHash::from_sha256_hex("b".repeat(64)),
    );
    let call = ToolCallId::new("pending-write");
    runtime
        .record_tool_call_requested(sid, bid, call.clone(), "write".into(), args, Some(tid))
        .unwrap();
    runtime
        .record_approval_requested(sid, bid, call.clone(), "write".into(), Some(tid))
        .unwrap();
    observe(
        "after",
        &bt_core::PortableHash::from_sha256_hex("c".repeat(64)),
    );
    let pending = runtime
        .resumable_approval_call(sid, call, "write")
        .unwrap()
        .unwrap();
    assert_eq!(pending.expected_file_hash, Some(first));
}

#[test]
fn session_execution_includes_projected_context_manifests() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");

    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("openai"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("execution-context-manifest".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .append_message(&session, &branch, Role::User, "hello")
        .expect("message");
    let message_event = runtime
        .all_events(session.session_id)
        .expect("events")
        .into_iter()
        .find(|event| matches!(event.payload, EventPayload::MessageAppended { .. }))
        .expect("message event");
    let message_seq_id = message_event.seq_id.expect("message seq id");
    let EventPayload::MessageAppended { message } = message_event.payload else {
        unreachable!("filtered for message event");
    };

    let turn_id = TurnId::new();
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    let request = CompletionRequest {
        provider_endpoint: None,
        connection_id: session.connection_id.clone(),
        model: "o4-mini".to_owned(),
        system_prompt: Some("system".to_owned()),
        messages: vec![message],
        tools: Vec::new(),
        structured_output: None,
        max_tokens: None,
        seed: None,
        temperature: None,
        thinking: None,
    };
    runtime
        .record_context_manifest(
            session.session_id,
            branch.branch_id,
            ContextManifest::from_completion_request(
                turn_id,
                branch.branch_id,
                1,
                "openai-compatible",
                "o4-mini",
                session.settings_revision_id,
                Some(message_seq_id),
                &request,
                false,
                &[ContextMessageSourceRef {
                    message_id: request.messages[0].message_id,
                    branch_id: branch.branch_id,
                    seq_id: message_seq_id,
                }],
            ),
        )
        .expect("context manifest");

    let execution = runtime
        .session_execution(session.session_id)
        .expect("execution inspection")
        .expect("execution exists");
    let turn = &execution.turns[0];
    assert_eq!(turn.context_manifests.len(), 1);
    let manifest = &turn.context_manifests[0];
    assert_eq!(manifest.turn_id, turn_id);
    assert_eq!(manifest.branch_id, branch.branch_id);
    assert_eq!(manifest.context_boundary_seq_id, Some(message_seq_id));
    assert_eq!(
        manifest.messages[0].source_branch_id,
        Some(branch.branch_id)
    );
    assert_eq!(manifest.messages[0].source_seq_id, Some(message_seq_id));
}

#[test]
fn observed_provider_usage_triggers_proactive_compaction_with_window_chain() {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            Some("qwen3:latest".to_owned()),
            SessionToolMode::Extended,
            Some("proactive-compaction".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .append_message(&session, &branch, Role::User, "seed question")
        .expect("seed question");
    runtime
        .append_message(
            &session,
            &branch,
            Role::Assistant,
            "seed answer ".repeat(300),
        )
        .expect("seed answer");
    let admitted = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "latest request"),
        )
        .expect("admit latest request")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session should start the turn"),
    };
    // Provider-observed usage from the last real completion: well over the
    // 0.9 * 32768 threshold for qwen3, while the local estimate is tiny.
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "qwen3:latest".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 30_500,
                    completion_tokens: 500,
                    total_tokens: 31_000,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: None,
                latency_ms: 5,
            },
            1,
            admitted.turn_id(),
        )
        .expect("record observed usage");

    // A stop during the next request leaves its usage unknown. Reopening
    // must still respect the measured pressure from the completed request.
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".into(),
                model: "qwen3:latest".into(),
                finish_reason: FinishReason::Cancelled,
                usage: TokenUsage::unavailable(),
                cost: None,
                latency_ms: 1,
            },
            2,
            admitted.turn_id(),
        )
        .unwrap();

    let prepared = runtime
        .prepare_turn_context(
            &session,
            &branch,
            None,
            Vec::new(),
            None,
            Some(admitted.turn_id()),
            admitted.settings_revision_id(),
        )
        .expect("prepare turn context");
    let compaction = prepared
        .compaction
        .expect("observed usage beats the small estimate and triggers compaction");
    assert!(compaction.tokens_after < compaction.tokens_before);
    assert_eq!(compaction.trigger, ContextCompactionTrigger::TokenBudget);
    assert_eq!(compaction.window_number, Some(1));
    assert_eq!(compaction.previous_compaction_id, None);
    assert_eq!(
        compaction.first_compaction_id,
        Some(compaction.compaction_id)
    );
    assert!(compaction.summary_message_id.is_some());
    assert!(compaction.first_kept_message_id.is_some());
    assert_eq!(compaction.first_kept_branch_id, Some(branch.branch_id));

    // Reopening uses the installed window. An observation from before it
    // cannot pay for another summary of the same material.
    let original_messages = prepared.request.messages;
    drop(runtime);
    let runtime = BelltowerRuntime::open(config, file.path()).expect("reopen");
    let restored = runtime
        .prepare_turn_context(
            &session,
            &branch,
            None,
            Vec::new(),
            None,
            None,
            admitted.settings_revision_id(),
        )
        .expect("restore recorded window");
    assert!(restored.compaction.is_none());
    assert!(restored.compaction_attachment.is_some());
    assert_eq!(restored.request.messages, original_messages);

    // Only fresh context pressure starts another window.
    runtime
        .append_message(
            &session,
            &branch,
            Role::Assistant,
            "new evidence ".repeat(14_000),
        )
        .unwrap();
    let UserMessageAdmission::Started(next) = runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "follow up on the new evidence"),
        )
        .unwrap()
    else {
        panic!("expected a new turn after reopening");
    };
    let second = runtime
        .prepare_turn_context(
            &session,
            &branch,
            None,
            Vec::new(),
            None,
            Some(next.turn_id()),
            next.settings_revision_id(),
        )
        .expect("prepare again")
        .compaction
        .expect("new messages exceed the budget");
    assert_eq!(second.window_number, Some(2));
    assert_eq!(
        second.previous_compaction_id,
        Some(compaction.compaction_id)
    );
    assert_eq!(second.first_compaction_id, Some(compaction.compaction_id));

    let events = runtime.all_events(session.session_id).expect("events");
    let compacted_events = events
        .iter()
        .filter(|event| matches!(event.payload, EventPayload::ContextCompacted { .. }))
        .count();
    assert_eq!(compacted_events, 2);
    let child = runtime
        .create_branch(
            session.session_id,
            branch.branch_id,
            compaction.source_event_id,
            false,
            None,
        )
        .unwrap();
    let forked = runtime
        .prepare_turn_context(
            &session,
            &child,
            None,
            Vec::new(),
            None,
            None,
            admitted.settings_revision_id(),
        )
        .unwrap();
    assert!(forked.compaction.is_none());
    assert_eq!(forked.request.messages, original_messages);
}

#[test]
fn oversized_parallel_results_restore_the_same_working_view_and_keep_the_originals() {
    let mut config = BelltowerConfig::from_embedded().unwrap();
    config.context.reserve_tokens = 30_000;
    config.context.max_tool_result_bytes = 50_000;
    let file = NamedTempFile::new().unwrap();
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).unwrap();
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            Some("qwen3:latest".into()),
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let instruction = Message::text(Role::User, "Read both files, then check the original note.");
    let calls: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|id| MessagePart::ToolCall {
            call: ToolCall {
                call_id: id.into(),
                tool_name: "read".into(),
                arguments: json!({"path": id}),
            },
        })
        .collect();
    let mut original = vec![instruction.clone(), Message::new(Role::Assistant, calls)];
    for id in ["first", "second"] {
        original.push(Message::from_part(
            Role::Tool,
            MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    call_id: ToolCallId::new(id),
                    tool_name: "read".into(),
                    is_error: false,
                    output: json!({"content": id.repeat(5_000)}),
                    duration_ms: None,
                    images: Vec::new(),
                },
            },
        ));
    }
    for message in &original {
        runtime
            .append_raw_message(&session, &branch, message.clone(), None)
            .unwrap();
    }
    let prepare = |runtime: &BelltowerRuntime| {
        runtime
            .prepare_turn_context(
                &session,
                &branch,
                None,
                Vec::new(),
                None,
                None,
                session.settings_revision_id,
            )
            .unwrap()
    };
    let compacted = prepare(&runtime);
    let checkpoint = compacted.compaction.unwrap().checkpoint.unwrap();
    assert!(!checkpoint.tool_previews.is_empty());
    assert!(compacted.request.messages.contains(&instruction));
    assert_eq!(
        compacted
            .request
            .messages
            .iter()
            .filter(|m| m.tool_result().is_some())
            .count(),
        2
    );
    assert_eq!(
        runtime
            .messages(session.session_id, Some(branch.branch_id))
            .unwrap(),
        original
    );
    let followup = Message::text(Role::User, "Continue after the checkpoint.");
    runtime
        .append_raw_message(&session, &branch, followup.clone(), None)
        .unwrap();
    drop(runtime);
    let reopened = BelltowerRuntime::open(config, file.path()).unwrap();
    let restored = prepare(&reopened);
    assert!(restored.compaction.is_none());
    let mut expected = compacted.request.messages;
    expected.push(followup);
    assert_eq!(restored.request.messages, expected);
}

#[test]
fn compaction_trigger_fraction_accounts_for_changed_schemas_on_reopen() {
    let mut config = BelltowerConfig::from_embedded().expect("config");
    config.context.compaction_trigger_fraction = 1.0;
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            Some("qwen3:latest".to_owned()),
            SessionToolMode::Extended,
            Some("fraction-gate".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .append_message(&session, &branch, Role::User, "seed question ".repeat(300))
        .expect("seed question");
    let admitted = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "latest request"),
        )
        .expect("admit latest request")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session should start the turn"),
    };
    let mut tool = BuiltInToolRegistry::new().specs().remove(0);
    tool.parameters_schema = json!({"type":"object","description":"x".repeat(9_000)});
    let request = runtime
        .prepare_turn_context(
            &session,
            &branch,
            None,
            vec![tool.clone()],
            None,
            Some(admitted.turn_id()),
            admitted.settings_revision_id(),
        )
        .unwrap()
        .request;
    runtime
        .record_context_manifest(
            session.session_id,
            branch.branch_id,
            ContextManifest::from_completion_request(
                admitted.turn_id(),
                branch.branch_id,
                1,
                "openai-compatible",
                "qwen3:latest",
                admitted.settings_revision_id(),
                None,
                &request,
                false,
                &[],
            ),
        )
        .unwrap();
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "qwen3:latest".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 30_500,
                    completion_tokens: 500,
                    total_tokens: 31_000,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: None,
                latency_ms: 5,
            },
            1,
            admitted.turn_id(),
        )
        .expect("record observed usage");

    drop(runtime);
    let runtime = BelltowerRuntime::open(config, file.path()).unwrap();
    let prepare = |tools| {
        runtime
            .prepare_turn_context(
                &session,
                &branch,
                None,
                tools,
                None,
                None,
                admitted.settings_revision_id(),
            )
            .unwrap()
    };
    // The measured 31k already includes the original tool's ~2.3k tokens.
    assert!(prepare(vec![tool.clone()]).compaction.is_none());
    assert!(prepare(vec![]).compaction.is_none());
    tool.parameters_schema["description"] = "x".repeat(18_000).into();
    // Only the ~2.3k growth crosses the 32,768 threshold. The local prompt
    // estimate alone fits easily, and even the tool name is unchanged.
    assert!(prepare(vec![tool]).compaction.is_some());
}

#[test]
fn model_downshift_triggers_pre_turn_compaction_under_new_window() {
    // Downshift handling is pre-turn detection: the provider-observed usage
    // accumulated under the old model is compared against the *new* model's
    // window at the next preflight, so switching to a smaller window forces
    // a compaction before the next completion is built.
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = BelltowerRuntime::open(config, file.path()).expect("runtime");
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            Some("o4-mini".to_owned()),
            SessionToolMode::Extended,
            Some("downshift".to_owned()),
            None,
        )
        .expect("session creation");
    runtime
        .append_message(&session, &branch, Role::User, "seed question ".repeat(300))
        .expect("seed question");
    let admitted = match runtime
        .admit_user_message(
            &session,
            &branch,
            Message::text(Role::User, "latest request"),
        )
        .expect("admit latest request")
    {
        UserMessageAdmission::Started(admitted) => admitted,
        _ => panic!("idle session should start the turn"),
    };
    // 100k observed tokens: comfortable inside o4-mini's 200k window.
    runtime
        .record_completion_finished(
            session.session_id,
            branch.branch_id,
            CompletionSummary {
                response_model: None,
                reported_cost_usd: None,
                serving_provider: None,
                provider: "openai-compatible".to_owned(),
                model: "o4-mini".to_owned(),
                finish_reason: FinishReason::Stop,
                usage: TokenUsage {
                    reported: Some(true),
                    prompt_tokens: 99_000,
                    completion_tokens: 1_000,
                    total_tokens: 100_000,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                },
                cost: None,
                latency_ms: 5,
            },
            1,
            admitted.turn_id(),
        )
        .expect("record observed usage");

    let before_downshift = runtime
        .prepare_turn_context(
            &session,
            &branch,
            None,
            Vec::new(),
            None,
            Some(admitted.turn_id()),
            admitted.settings_revision_id(),
        )
        .expect("prepare under the old model");
    assert!(
        before_downshift.compaction.is_none(),
        "100k observed tokens fit the 200k window"
    );

    let updated = runtime
        .update_session_settings(
            session.session_id,
            branch.branch_id,
            None,
            Some(Some("qwen3:latest".to_owned())),
            None,
            None,
        )
        .expect("downshift to a smaller-window model");

    let after_downshift = runtime
        .prepare_turn_context(
            &session,
            &branch,
            None,
            Vec::new(),
            None,
            Some(admitted.turn_id()),
            updated.settings_revision_id,
        )
        .expect("prepare under the new model");
    let compaction = after_downshift
        .compaction
        .expect("window shrank below the observed usage: compaction must fire");
    assert_eq!(compaction.trigger, ContextCompactionTrigger::TokenBudget);
    assert_eq!(compaction.model.as_deref(), Some("qwen3:latest"));
}

#[test]
fn an_incompatible_model_switch_preserves_the_previous_settings_and_effort() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = BelltowerRuntime::open(
        BelltowerConfig::from_embedded().unwrap(),
        temp.path().join("sessions.sqlite"),
    )
    .unwrap();
    let execution = bt_core::SessionExecutionConfig {
        reasoning_effort: Some(bt_core::ThinkingEffort::Medium),
        ..Default::default()
    };
    let (session, branch) = runtime
        .create_session_with_execution(
            temp.path().to_str().unwrap().into(),
            ConnectionId::new("openai"),
            Some("gpt-6-astra".into()),
            SessionToolMode::Standard,
            None,
            None,
            Some(execution.clone()),
        )
        .unwrap();
    assert!(
        runtime
            .update_session_settings(
                session.session_id,
                branch.branch_id,
                None,
                Some(Some("gpt-4o".into())),
                None,
                None
            )
            .is_err()
    );
    assert_eq!(
        runtime
            .load_session(session.session_id)
            .unwrap()
            .unwrap()
            .model_id,
        session.model_id
    );
    let prepared = runtime
        .prepare_turn_context(
            &session,
            &branch,
            None,
            vec![],
            None,
            None,
            session.settings_revision_id,
        )
        .unwrap();
    assert_eq!(prepared.request.thinking, execution.thinking());
}

#[test]
fn execution_policy_survives_restart_and_configured_child_spawn() {
    let config = BelltowerConfig::from_embedded().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("execution.sqlite");
    let runtime = BelltowerRuntime::open(config.clone(), &database).unwrap();
    let options = bt_core::SessionExecutionConfig {
        seed: Some(42),
        reasoning_effort: None,
        tools_enabled: false,
        load_instructions: false,
    };
    let (session, branch) = runtime
        .create_session_with_execution(
            temp.path().to_str().unwrap().into(),
            ConnectionId::new("ollama"),
            Some("fixture".into()),
            SessionToolMode::Standard,
            None,
            None,
            Some(options.clone()),
        )
        .unwrap();
    assert_eq!(
        runtime
            .session_execution_config(session.session_id)
            .unwrap(),
        options
    );
    drop(runtime);
    let runtime = BelltowerRuntime::open(config, &database).unwrap();
    assert_eq!(
        runtime
            .session_execution_config(session.session_id)
            .unwrap(),
        options
    );
    let grader_options = bt_core::SessionExecutionConfig {
        seed: None,
        ..options.clone()
    };
    let (child, _, receipt) = runtime
        .spawn_child_session_configured(
            session.session_id,
            branch.branch_id,
            None,
            "Grade a frozen trial".into(),
            crate::ChildSessionOptions {
                execution: Some(grader_options.clone()),
                ..Default::default()
            },
            crate::SpawnActor::Runtime,
        )
        .unwrap();
    assert!(receipt.is_none());
    assert_eq!(child.parent_session_id, Some(session.session_id));
    assert_eq!(
        runtime.session_execution_config(child.session_id).unwrap(),
        grader_options
    );
    let count = runtime.list_sessions().unwrap().len();
    assert!(
        runtime
            .create_session_with_execution(
                temp.path().to_str().unwrap().into(),
                ConnectionId::new("kimi"),
                Some("kimi-k3".into()),
                SessionToolMode::Standard,
                None,
                None,
                Some(options)
            )
            .is_err()
    );
    assert_eq!(
        runtime.list_sessions().unwrap().len(),
        count,
        "unsupported options cannot leave a partially created session"
    );
}

#[tokio::test]
async fn shared_cost_limit_serializes_calls_and_blocks_the_next_request_after_crossing() {
    let file = NamedTempFile::new().unwrap();
    let runtime =
        BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), file.path()).unwrap();
    let (root, rb) = runtime
        .create_session_configured(
            bt_core::SessionId::new(),
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Standard,
            None,
            None,
            None,
            Some(BudgetConfig {
                max_cost_usd: Some(1.0),
                ..Default::default()
            }),
        )
        .unwrap();
    let (child, cb, _) = runtime
        .spawn_child_session_configured(
            root.session_id,
            rb.branch_id,
            None,
            "child".into(),
            crate::ChildSessionOptions {
                budget: Some(BudgetConfig {
                    max_cost_usd: Some(0.5),
                    ..Default::default()
                }),
                ..Default::default()
            },
            crate::SpawnActor::Runtime,
        )
        .unwrap();
    let (sibling, sb) = runtime
        .spawn_child_session(
            root.session_id,
            rb.branch_id,
            None,
            "sibling".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let start = |session: &bt_core::SessionRecord, branch: &bt_core::BranchRecord| {
        let UserMessageAdmission::Started(turn) = runtime
            .admit_user_message(session, branch, Message::text(Role::User, "go"))
            .unwrap()
        else {
            panic!("expected immediate admission")
        };
        turn.turn_id()
    };
    let a = start(&child, &cb);
    let b = start(&sibling, &sb);
    let request = |id, branch, turn, ordinal| {
        runtime.admit_provider_request(
            id,
            branch,
            turn,
            ordinal,
            "openai-compatible".into(),
            "qwen".into(),
            1,
        )
    };
    let finish = |id, branch, turn, ordinal, usd| {
        runtime
            .record_completion_finished(
                id,
                branch,
                CompletionSummary {
                    response_model: None,
                    reported_cost_usd: usd,
                    serving_provider: None,
                    provider: "openai-compatible".into(),
                    model: "qwen".into(),
                    finish_reason: FinishReason::Stop,
                    usage: super::support::zero_usage(),
                    cost: None,
                    latency_ms: 1,
                },
                ordinal,
                turn,
            )
            .unwrap();
    };
    let maintenance = bt_core::CONTEXT_MAINTENANCE_LLM_CALL_ORDINAL;
    assert!(
        request(child.session_id, cb.branch_id, a, maintenance)
            .await
            .unwrap()
    );
    let waiting = request(sibling.session_id, sb.branch_id, b, 1);
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(25), &mut waiting)
            .await
            .is_err()
    );
    finish(child.session_id, cb.branch_id, a, maintenance, None);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .unwrap()
            .unwrap()
    );
    finish(sibling.session_id, sb.branch_id, b, 1, Some(0.02));
    assert!(request(child.session_id, cb.branch_id, a, 1).await.unwrap());
    finish(child.session_id, cb.branch_id, a, 1, Some(0.53));
    // The child crossed its local limit, but its sibling still has root headroom.
    assert!(!request(child.session_id, cb.branch_id, a, 2).await.unwrap());
    assert!(
        request(sibling.session_id, sb.branch_id, b, 2)
            .await
            .unwrap()
    );
    finish(sibling.session_id, sb.branch_id, b, 2, Some(0.48));
    assert!(
        !request(sibling.session_id, sb.branch_id, b, 3)
            .await
            .unwrap()
    );
    let scope = runtime
        .inspect_session(child.session_id)
        .unwrap()
        .unwrap()
        .budget_scopes
        .into_iter()
        .find(|scope| scope.session_id == root.session_id)
        .unwrap();
    assert_eq!(scope.settled_usd, "1.03".parse().unwrap());
    assert_eq!(scope.pending_calls, 1);
    assert_eq!(
        runtime
            .record_active_turn_finished(
                sibling.session_id,
                sb.branch_id,
                b,
                "fixture".into(),
                "qwen".into(),
                "completed".into(),
                Some("Stop".into()),
                0
            )
            .unwrap(),
        BudgetEnforcementOutcome::Exhausted
    );
    assert!(
        runtime
            .events_of_kind(sibling.session_id, "session.cancelled", None)
            .unwrap()
            .iter()
            .any(|event| event.attributes.get("belltower.budget.scope")
                == Some(&serde_json::json!(root.session_id)))
    );
}

#[test]
fn new_ancestor_deadline_interrupts_active_child_and_survives_restart() {
    let config = BelltowerConfig::from_embedded().unwrap();
    let file = NamedTempFile::new().unwrap();
    let runtime = BelltowerRuntime::open(config.clone(), file.path()).unwrap();
    let (root, rb) = runtime
        .create_session(
            "/tmp".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Standard,
            None,
            None,
        )
        .unwrap();
    let (child, cb) = runtime
        .spawn_child_session(
            root.session_id,
            rb.branch_id,
            None,
            "child".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let UserMessageAdmission::Started(turn) = runtime
        .admit_user_message(&child, &cb, Message::text(Role::User, "go"))
        .unwrap()
    else {
        panic!("expected active child")
    };
    let active = runtime
        .begin_active_turn_cancellation(child.session_id, cb.branch_id, turn.turn_id())
        .unwrap();
    assert!(!active.signal().is_cancelled());
    runtime
        .configure_session_budget(
            root.session_id,
            rb.branch_id,
            BudgetConfig {
                max_wall_clock_seconds: Some(0),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(active.signal().is_cancelled());
    let before = runtime
        .inspect_session(child.session_id)
        .unwrap()
        .unwrap()
        .budget_scopes;
    drop(active);
    drop(runtime);
    let reopened = BelltowerRuntime::open(config, file.path()).unwrap();
    let inspection = reopened.inspect_session(child.session_id).unwrap().unwrap();
    assert_eq!(inspection.budget_scopes, before);
    assert!(inspection.budget.is_none());
    assert!(
        reopened
            .admit_user_message(&child, &cb, Message::text(Role::User, "again"))
            .is_err()
    );
}

#[derive(Default)]
struct ReportCaptureProvider {
    catalog_lookups: std::sync::atomic::AtomicUsize,
    requests: std::sync::Mutex<Vec<CompletionRequest>>,
    extra_reads: usize,
    measured_prompt: Option<(usize, u64)>,
}

impl Provider for ReportCaptureProvider {
    fn provider_id(&self) -> &str {
        "report-fixture"
    }

    fn validate(&self) -> BoxFuture<'_, bt_core::Result<ConnectionStatus>> {
        Box::pin(async { Ok(ConnectionStatus::Healthy) })
    }

    fn model_endpoints<'a>(
        &'a self,
        _model: &'a str,
    ) -> BoxFuture<'a, bt_core::Result<Vec<bt_core::ModelEndpoint>>> {
        self.catalog_lookups
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async {
            Ok([("service/small", Some(16_000), Some(512)), ("service/large", Some(64_000), None), ("service/missing", None, Some(256))]
                .into_iter().map(|(tag, tokens, output)| serde_json::from_value(json!({
                    "provider":"Service", "tag":tag, "context_tokens":tokens, "max_output_tokens":output, "supported_parameters":[]
                })).unwrap()).collect())
        })
    }

    fn stream_completion(
        &self,
        request: CompletionRequest,
    ) -> BoxFuture<'_, bt_core::Result<BoxStream<bt_core::Result<bt_core::CompletionChunk>>>> {
        use bt_core::CompletionDelta;
        let mut requests = self.requests.lock().unwrap();
        let read = request.system_prompt.as_deref() != Some(bt_core::COMPACTION_SUMMARY_PROMPT)
            && requests.len() <= self.extra_reads;
        let id = format!("read-fixture-{}", requests.len());
        requests.push(request);
        let usage = self
            .measured_prompt
            .filter(|(call, _)| *call == requests.len())
            .map(|(_, prompt_tokens)| TokenUsage {
                reported: Some(true),
                prompt_tokens,
                completion_tokens: 10,
                total_tokens: prompt_tokens + 10,
                ..TokenUsage::unavailable()
            });
        let (mut deltas, reason) = if read {
            (
                vec![
                    CompletionDelta::OpenToolCall {
                        call_id: id.clone(),
                        tool_name: "read".into(),
                        arguments: Some(json!({"path":"fixture.txt","call_id":id})),
                    },
                    CompletionDelta::CloseToolCall { call_id: id },
                ],
                FinishReason::ToolUse,
            )
        } else {
            (
                vec![CompletionDelta::AppendText {
                    text: "Reviewed the evidence.".into(),
                }],
                FinishReason::Stop,
            )
        };
        deltas.push(CompletionDelta::Finished {
            reason,
            provider_reason: "fixture".into(),
        });
        Box::pin(async move {
            Ok(
                Box::pin(futures_util::stream::iter([Ok(bt_core::CompletionChunk {
                    deltas,
                    response_model: None,
                    reported_cost_usd: None,
                    serving_provider: None,
                    llm_call_ordinal: None,
                    usage,
                    raw: None,
                })])) as BoxStream<_>,
            )
        })
    }
}

struct ReportCaptureAdapters(Arc<ReportCaptureProvider>);

impl TurnExecutionAdapters for ReportCaptureAdapters {
    fn build_tool_registry<'a>(
        &'a self,
        _session: &'a bt_core::SessionRecord,
        _branch_id: bt_core::BranchId,
    ) -> TurnAdapterFuture<'a, BuiltInToolRegistry> {
        Box::pin(async {
            let mut tools = BuiltInToolRegistry::default();
            tools.register(bt_tools::ReadTool);
            Ok(tools)
        })
    }

    fn provider_for_connection<'a>(
        &'a self,
        _connection: &'a ConnectionDescriptor,
    ) -> TurnAdapterFuture<'a, Arc<dyn Provider>> {
        let provider: Arc<dyn Provider> = self.0.clone();
        Box::pin(async move { Ok(provider) })
    }
}

#[tokio::test]
async fn summary_tokens_can_exhaust_the_allowance_before_the_first_agent_call() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("session.sqlite");
    let config = BelltowerConfig::from_embedded().unwrap();
    let runtime = BelltowerRuntime::open(config.clone(), &db).unwrap();
    let (session, branch) = runtime
        .create_session(
            directory.path().to_str().unwrap().into(),
            ConnectionId::new("openai"),
            Some("o4-mini".into()),
            SessionToolMode::Standard,
            None,
            None,
        )
        .unwrap();
    let id = session.session_id;
    for _ in 0..8 {
        runtime
            .append_message(
                &session,
                &branch,
                Role::Assistant,
                "Prior analysis. ".repeat(8000),
            )
            .unwrap();
    }
    runtime
        .configure_session_budget(
            id,
            branch.branch_id,
            BudgetConfig {
                max_tokens: Some(100),
                ..Default::default()
            },
        )
        .unwrap();
    let UserMessageAdmission::Started(turn) = runtime
        .admit_user_message(&session, &branch, Message::text(Role::User, "Continue."))
        .unwrap()
    else {
        panic!("turn must be idle")
    };
    let adapter = ReportCaptureAdapters(Arc::new(ReportCaptureProvider {
        measured_prompt: Some((1, 100)),
        ..Default::default()
    }));
    let outcome = runtime
        .turn_orchestrator()
        .run_session_turns(
            &adapter,
            TurnRunRequest::new(session, branch, turn).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        outcome.stop_reason,
        crate::TurnRunStopReason::BudgetExhausted
    );
    let requests = adapter.0.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].system_prompt.as_deref(),
        Some(bt_core::COMPACTION_SUMMARY_PROMPT)
    );
    drop(runtime);
    let runtime = BelltowerRuntime::open(config, &db).unwrap();
    let budget = runtime.session_budget(id).unwrap().unwrap();
    assert_eq!((budget.tokens_used, budget.turns_used), (110, 1));
    assert_eq!(
        runtime
            .events_of_kind(id, "completion.requested", None)
            .unwrap()
            .len(),
        1
    );
    let manifests = runtime
        .events_of_kind(id, "turn.context_manifest.recorded", None)
        .unwrap();
    assert!(matches!(&manifests[..], [event] if matches!(&event.payload,
        EventPayload::TurnContextManifestRecorded {manifest} if bt_core::is_context_maintenance(manifest.llm_call_ordinal))));
    let task = runtime.task_usage(id).unwrap();
    assert_eq!(task.sessions[0].last_prompt_tokens, None);
    assert_eq!(
        task.sessions[0].reached_limits,
        [bt_core::BudgetLimit::Tokens]
    );
}

#[tokio::test]
async fn repeated_reads_can_finish_and_measured_tokens_stop_only_the_next_request() {
    // The fixture asks for four independent reads of the same file, then answers.
    for (cap, reported_call, expected_calls, stop) in [
        (None, 1, 5, crate::TurnRunStopReason::Complete),
        (Some(100), 1, 1, crate::TurnRunStopReason::BudgetExhausted),
        (Some(110), 3, 3, crate::TurnRunStopReason::BudgetExhausted),
        (Some(110), 5, 5, crate::TurnRunStopReason::Complete),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("session.sqlite");
        std::fs::write(directory.path().join("fixture.txt"), "unchanged").unwrap();
        let config = BelltowerConfig::from_embedded().unwrap();
        let runtime = BelltowerRuntime::open(config.clone(), &db).unwrap();
        let (session, branch) = runtime
            .create_session(
                directory.path().to_str().unwrap().into(),
                ConnectionId::new("openai"),
                Some("o4-mini".into()),
                SessionToolMode::Standard,
                None,
                None,
            )
            .unwrap();
        let adapter = ReportCaptureAdapters(Arc::new(ReportCaptureProvider {
            extra_reads: 3,
            measured_prompt: Some((reported_call, 100)),
            ..Default::default()
        }));
        let start = |rt: &BelltowerRuntime| {
            let UserMessageAdmission::Started(turn) = rt
                .admit_user_message(
                    &session,
                    &branch,
                    Message::text(Role::User, "Check the file."),
                )
                .unwrap()
            else {
                panic!("turn must be idle")
            };
            TurnRunRequest::new(session.clone(), branch.clone(), turn).unwrap()
        };
        if let Some(max) = cap {
            runtime
                .configure_session_budget(
                    session.session_id,
                    branch.branch_id,
                    BudgetConfig {
                        max_tokens: Some(max),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let outcome = runtime
            .turn_orchestrator()
            .run_session_turns(&adapter, start(&runtime))
            .await
            .unwrap();
        assert_eq!(outcome.stop_reason, stop);
        assert_eq!(adapter.0.requests.lock().unwrap().len(), expected_calls);
        drop(runtime);
        let runtime = BelltowerRuntime::open(config, &db).unwrap();
        if cap.is_some() {
            let budget = runtime.session_budget(session.session_id).unwrap().unwrap();
            assert_eq!((budget.tokens_used, budget.turns_used), (110, 1));
        }
        for kind in [
            "completion.requested",
            "completion.finished",
            "tool.call.requested",
            "tool.execution.finished",
        ] {
            let count = runtime
                .events_of_kind(session.session_id, kind, None)
                .unwrap()
                .len();
            assert_eq!(
                count,
                if kind.starts_with("tool.") {
                    expected_calls.min(4)
                } else {
                    expected_calls
                },
                "{kind}"
            );
        }
        let terminal = runtime
            .events_of_kind(session.session_id, "turn.finished", None)
            .unwrap();
        let EventPayload::TurnFinished {
            status,
            finish_reason,
            ..
        } = &terminal[0].payload
        else {
            panic!()
        };
        let task = runtime.task_usage(session.session_id).unwrap();
        assert_eq!(
            task.sessions[0].last_prompt_tokens,
            (reported_call == expected_calls).then_some(100)
        );
        if stop == crate::TurnRunStopReason::BudgetExhausted {
            assert_eq!(status, "cancelled");
            assert_eq!(finish_reason.as_deref(), Some("BudgetExhausted"));
            runtime
                .configure_session_budget(
                    session.session_id,
                    branch.branch_id,
                    BudgetConfig {
                        max_tokens: Some(500),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(
                runtime
                    .turn_orchestrator()
                    .run_session_turns(&adapter, start(&runtime))
                    .await
                    .unwrap()
                    .stop_reason,
                crate::TurnRunStopReason::Complete
            );
            assert_eq!(adapter.0.requests.lock().unwrap().len(), 5);
        } else {
            assert_eq!(status, "completed");
        }
    }
}

#[tokio::test]
async fn each_turn_records_its_exact_route_window_and_automatic_skips_discovery() {
    use std::sync::atomic::Ordering;
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("session.sqlite");
    std::fs::write(directory.path().join("fixture.txt"), "small read").unwrap();
    let config = BelltowerConfig::from_embedded().unwrap();
    let reserve = config.context.reserve_tokens;
    let mut runtime = BelltowerRuntime::open(config.clone(), &db).unwrap();
    let (mut session, branch) = runtime
        .create_session(
            directory.path().to_str().unwrap().into(),
            ConnectionId::new("openrouter"),
            Some("fixture/model".into()),
            SessionToolMode::Standard,
            None,
            None,
        )
        .unwrap();
    let adapters = ReportCaptureAdapters(Arc::default());
    for (tag, tokens, source, output, lookups) in [
        (None, 32768, "default", reserve, 0),
        (Some("service/small"), 16000, "endpoint_catalog", 512, 1),
        (Some("service/large"), 64000, "endpoint_catalog", reserve, 2),
        (Some("service/missing"), 32768, "default", 256, 2),
        (Some("service/unknown"), 32768, "default", reserve, 2),
        (None, 32768, "default", reserve, 2),
    ] {
        session = runtime
            .update_session_settings(
                session.session_id,
                branch.branch_id,
                Some(session.connection_id.clone()),
                Some(session.model_id.clone()),
                None,
                tag.map(str::to_owned),
            )
            .unwrap();
        if tag == Some("service/large") {
            // The persisted pin is admitted by a fresh process with a cold catalog.
            drop(runtime);
            runtime = BelltowerRuntime::open(config.clone(), &db).unwrap();
        }
        let UserMessageAdmission::Started(turn) = runtime
            .admit_user_message(&session, &branch, Message::text(Role::User, "Continue."))
            .unwrap()
        else {
            panic!("expected new turn");
        };
        let turn_id = turn.turn_id();
        let outcome = runtime
            .turn_orchestrator()
            .run_session_turns(
                &adapters,
                TurnRunRequest::new(session.clone(), branch.clone(), turn).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(outcome.stop_reason, crate::TurnRunStopReason::Complete);
        assert_eq!(adapters.0.catalog_lookups.load(Ordering::SeqCst), lookups);
        let manifests: Vec<_> = runtime
            .events_of_kind(
                session.session_id,
                "turn.context_manifest.recorded",
                Some(branch.branch_id),
            )
            .unwrap()
            .into_iter()
            .filter(|event| event.turn_id == Some(turn_id))
            .collect();
        assert!(!manifests.is_empty());
        for event in manifests {
            assert_eq!(
                event.attributes.get("context.window_tokens"),
                Some(&json!(tokens))
            );
            assert_eq!(
                event.attributes.get("context.window_source"),
                Some(&json!(source))
            );
            let EventPayload::TurnContextManifestRecorded { manifest } = event.payload else {
                unreachable!()
            };
            let request = manifest.request.unwrap();
            assert_eq!(request["provider_endpoint"].as_str(), tag);
            assert_eq!(request["max_tokens"].as_u64(), Some(output));
        }
    }
}

#[tokio::test]
async fn provider_sees_one_child_final_across_wake_active_delivery_and_reopen() {
    let config = BelltowerConfig::from_embedded().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("session.sqlite");
    std::fs::write(
        directory.path().join("fixture.txt"),
        "Separate tool output.",
    )
    .unwrap();
    let runtime = BelltowerRuntime::open(config.clone(), &file).unwrap();
    let (parent, parent_branch) = runtime
        .create_session(
            directory.path().to_str().unwrap().into(),
            ConnectionId::new("openai"),
            Some("o4-mini".into()),
            SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    runtime
        .append_message(
            &parent,
            &parent_branch,
            Role::Assistant,
            "Prior analysis. ".repeat(4000),
        )
        .unwrap();
    let (child, child_branch) = runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "Review the same finding under both assignments.".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let assignments = ["Review the parser.", "Review the serializer."].map(|text| {
        runtime
            .send_related_session_message(
                parent.session_id,
                parent_branch.branch_id,
                None,
                child.session_id,
                child_branch.branch_id,
                RelatedSessionMessageKind::Instruction,
                RelatedSessionDeliveryMode::Wake,
                None,
                text.into(),
                Vec::new(),
            )
            .unwrap()
    });
    let child_turn = runtime
        .claim_next_related_session_message(child.session_id)
        .unwrap()
        .unwrap();
    assert!(
        runtime
            .claim_related_messages_for_active_turn(
                child.session_id,
                child_branch.branch_id,
                child_turn.turn_id(),
                &[assignments[1].message_id],
            )
            .unwrap()
    );
    let report =
        "One exact finding about the parser and serializer.\n".repeat(48) + "Conclusion: λ🦉";
    let child_final = Message::text(Role::Assistant, &report);
    runtime
        .append_raw_message(
            &child,
            &child_branch,
            child_final.clone(),
            Some(child_turn.turn_id()),
        )
        .unwrap();
    runtime
        .record_turn_finished(
            child.session_id,
            child_branch.branch_id,
            child_turn.turn_id(),
            "openai-compatible".into(),
            "o4-mini".into(),
            "completed".into(),
            Some("stop".into()),
            1,
        )
        .unwrap();
    assert_eq!(
        runtime
            .record_related_turn_outcome(
                child.session_id,
                child_branch.branch_id,
                child_turn.turn_id(),
                crate::TurnRunStopReason::Complete,
            )
            .unwrap(),
        2
    );
    let parent_turn = runtime
        .claim_next_related_session_message(parent.session_id)
        .unwrap()
        .unwrap();
    // The second report is claimed after read 1. Pressure during read 2
    // forces a post-tool rebuild before the model can respond.
    let adapter = ReportCaptureAdapters(Arc::new(ReportCaptureProvider {
        extra_reads: 1,
        measured_prompt: Some((2, 190_000)),
        ..Default::default()
    }));
    let outcome = runtime
        .turn_orchestrator()
        .run_session_turns(
            &adapter,
            TurnRunRequest::new(parent.clone(), parent_branch.clone(), parent_turn).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, crate::TurnRunStopReason::Complete);
    let body = |request: &CompletionRequest| {
        request
            .messages
            .iter()
            .flat_map(Message::text_parts)
            .filter(|part| part.contains(&report))
            .count()
    };
    assert_eq!(
        runtime
            .events_of_kind(parent.session_id, "context.compacted", None)
            .unwrap()
            .len(),
        1
    );
    {
        let requests = adapter.0.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(body(&requests[0]), 1);
        assert_eq!(body(&requests[1]), 1);
        assert_eq!(
            requests[2].system_prompt.as_deref(),
            Some(bt_core::COMPACTION_SUMMARY_PROMPT)
        );
        assert_eq!(body(&requests[3]), 1);
        let last = requests[3].messages.last().unwrap();
        assert_eq!(
            last.tool_result().unwrap().call_id,
            ToolCallId::new("read-fixture-1")
        );
        let report_context = requests[1]
            .messages
            .iter()
            .flat_map(Message::text_parts)
            .collect::<Vec<_>>()
            .join("\n");
        for assignment in &assignments {
            assert!(report_context.contains(&assignment.message_id.to_string()));
            assert!(report_context.contains(&assignment.sent_event_id.to_string()));
        }
        assert!(report_context.contains(&child_final.message_id.to_string()));
    }
    let replies = runtime
        .related_session_messages(parent.session_id)
        .unwrap()
        .into_iter()
        .filter(|record| {
            record.direction == RelatedSessionMessageDirection::Received
                && record.message.kind == RelatedSessionMessageKind::Result
        })
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 2);
    for reply in &replies {
        assert_eq!(reply.status, RelatedSessionMessageStatus::Claimed);
        assert_eq!(&reply.message.text, &report);
    }

    drop(runtime);
    // Older archives have both settlements and the child's assistant message, but
    // lack the explicit report reference. Exercise their native read path on reopen.
    let journal = rusqlite::Connection::open(&file).unwrap();
    assert_eq!(journal.execute(
        r#"UPDATE events SET event_json=json_remove(event_json, '$.attributes."belltower.report"')
           WHERE event_kind='session.related_message.recorded'
             AND json_type(event_json, '$.attributes."belltower.report"')='object'"#,
        [],
    ).unwrap(), 4);
    drop(journal);
    let reopened = BelltowerRuntime::open(config, &file).unwrap();
    let UserMessageAdmission::Started(later_turn) = reopened
        .admit_user_message(
            &parent,
            &parent_branch,
            Message::text(Role::User, "Follow up."),
        )
        .unwrap()
    else {
        panic!("reopened parent is idle");
    };
    reopened
        .turn_orchestrator()
        .run_session_turns(
            &adapter,
            TurnRunRequest::new(parent.clone(), parent_branch.clone(), later_turn).unwrap(),
        )
        .await
        .unwrap();
    let requests = adapter.0.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert_eq!(body(&requests[4]), 1);
    assert_eq!(
        requests[4].messages.last().unwrap().text_parts().next(),
        Some("Follow up.")
    );
    let (hits, _) = reopened
        .search_chat_page(parent.session_id, "exact finding", None)
        .unwrap();
    let receipt_hits: Vec<_> = hits
        .iter()
        .filter(|hit| replies.iter().any(|r| r.event_id == hit.event_id))
        .collect();
    assert_eq!(receipt_hits.len(), 1);
    assert_eq!(
        receipt_hits[0].event_id,
        replies.iter().max_by_key(|r| r.seq_id).unwrap().event_id
    );
    for reply in &replies {
        let exact = reopened
            .branch_message_by_id(
                parent.session_id,
                parent_branch.branch_id,
                reply.message.context_message_id,
            )
            .unwrap()
            .unwrap();
        assert_eq!(exact.text_parts().next(), Some(report.as_str()));
    }
}

#[test]
fn provider_limits_recover_wait_and_settle_once_without_a_same_scope_wake() {
    use bt_core::ProviderLimit::{Authentication, Billing, Busy, CreditWait};
    for (limit, different_model, restart) in [
        (Busy, false, false),
        (Busy, false, true),
        (Busy, true, false),
        (CreditWait, true, true),
        (CreditWait, false, false),
        (Billing, true, false),
        (Billing, true, true),
        (Authentication, true, false),
        (Authentication, true, true),
    ] {
        let wait = if limit == Busy { Busy } else { CreditWait };
        let config = BelltowerConfig::from_embedded().unwrap();
        let file = NamedTempFile::new().unwrap();
        let runtime = BelltowerRuntime::open(config.clone(), file.path()).unwrap();
        let (parent, branch) = runtime
            .create_session(
                "/tmp/project".into(),
                ConnectionId::new("openai"),
                Some("o4-mini".into()),
                SessionToolMode::Extended,
                None,
                None,
            )
            .unwrap();
        runtime
            .configure_session_budget(
                parent.session_id,
                branch.branch_id,
                BudgetConfig {
                    max_wall_clock_seconds: Some(120),
                    ..Default::default()
                },
            )
            .unwrap();
        let (child, child_branch, objective) = runtime
            .spawn_child_session_with_initial_objective(
                parent.session_id,
                branch.branch_id,
                None,
                "Count the rows".into(),
                None,
                None,
                different_model.then(|| "gpt-5.4".into()),
            )
            .unwrap();
        let admitted = runtime
            .claim_next_related_session_message(child.session_id)
            .unwrap()
            .unwrap();
        let turn = admitted.turn_id();
        let connection = runtime.connection(&child.connection_id).unwrap();
        let model = child.model_id.clone().unwrap();
        runtime
            .record_completion_requested(
                child.session_id,
                child_branch.branch_id,
                1,
                connection.provider.clone(),
                model.clone(),
                1,
                turn,
            )
            .unwrap();
        let chunk = |raw| {
            runtime.record_live_completion_chunk(
                &child,
                &child_branch,
                &connection,
                turn,
                &bt_core::CompletionChunk {
                    llm_call_ordinal: Some(1),
                    raw: Some(raw),
                    deltas: vec![],
                    usage: None,
                    response_model: None,
                    reported_cost_usd: None,
                    serving_provider: None,
                },
            )
        };
        let now = (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
        chunk(
            json!({"kind":"http_retry","attempt":2,"reason":wait.code(),"retry_at_ms":now+32000}),
        )
        .unwrap();
        let waiting = || {
            runtime
                .chat_window(child.session_id, None, None)
                .unwrap()
                .context
                .into_iter()
                .any(|event| {
                    event
                        .attributes
                        .get(bt_core::PROVIDER_RETRY_REASON_ATTRIBUTE)
                        .and_then(|v| v.as_str())
                        == Some(wait.code())
                })
        };
        assert!(waiting());
        chunk(json!({"kind":"http_request","attempt":2})).unwrap();
        assert!(!waiting());
        let error = chunk(
            json!({"kind":"http_retry","attempt":3,"reason":wait.code(),"retry_at_ms":now+160000}),
        )
        .unwrap_err();
        assert_eq!(error.code(), wait.code());
        let error = match limit {
            Authentication => Authentication.error("Check the provider credentials."),
            Billing => Billing.error("Check provider credits."),
            _ => error,
        };
        let wakes = different_model && limit == Busy;
        if restart {
            // Simulate a crash after the terminal commit but before reply settlement.
            runtime
                .record_turn_failure_transition(
                    child.session_id,
                    child_branch.branch_id,
                    &connection.provider,
                    &model,
                    turn,
                    vec![],
                    &error,
                    0,
                )
                .unwrap();
        } else {
            runtime
                .fail_admitted_related_turn(&admitted, &error)
                .unwrap();
        }
        drop(runtime);
        let runtime = BelltowerRuntime::open(config, file.path()).unwrap();
        assert_eq!(
            runtime
                .record_related_turn_failure(child.session_id, child_branch.branch_id, turn, &error)
                .unwrap(),
            0
        );
        let replies = runtime
            .related_session_messages(parent.session_id)
            .unwrap()
            .into_iter()
            .filter(|r| r.message.in_reply_to == Some(objective.message_id))
            .collect::<Vec<_>>();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].message.kind, RelatedSessionMessageKind::Error);
        assert_eq!(
            replies[0].message.delivery_mode,
            if wakes {
                RelatedSessionDeliveryMode::Wake
            } else {
                RelatedSessionDeliveryMode::Notify
            }
        );
        assert!(
            runtime
                .chat_window(parent.session_id, None, None)
                .unwrap()
                .events
                .iter()
                .any(|e| e.payload["RelatedSessionMessageRecorded"]["message"]["kind"] == "error")
        );
        assert_eq!(
            runtime
                .claim_next_related_session_message(parent.session_id)
                .unwrap()
                .is_some(),
            wakes
        );
        if limit != Busy {
            // A late wake cannot bypass the pause on the failed branch.
            let late = runtime
                .send_related_session_message(
                    parent.session_id,
                    branch.branch_id,
                    None,
                    child.session_id,
                    child_branch.branch_id,
                    RelatedSessionMessageKind::Instruction,
                    RelatedSessionDeliveryMode::Wake,
                    None,
                    "Check the count".into(),
                    vec![],
                )
                .unwrap();
            assert!(
                runtime
                    .claim_next_related_session_message(child.session_id)
                    .unwrap()
                    .is_none()
            );
            let resume = TurnId::new();
            runtime
                .record_turn_started(
                    child.session_id,
                    child_branch.branch_id,
                    resume,
                    connection.provider.clone(),
                    model,
                    1,
                    child.settings_revision_id,
                    TurnStartSource::UserMessage,
                    None,
                )
                .unwrap();
            assert!(
                runtime
                    .claim_related_messages_for_active_turn(
                        child.session_id,
                        child_branch.branch_id,
                        resume,
                        &[late.message_id]
                    )
                    .unwrap()
            );
        }
    }
}
