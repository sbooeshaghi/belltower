use super::*;
use bt_core::{
    BelltowerConfig, ConnectionId, RelatedSessionMessageStatus, Role, SessionToolMode, ToolCallId,
};
use tempfile::NamedTempFile;

fn context() -> ToolContext {
    ToolContext::new("/tmp/project".into(), bt_core::ToolCallId::new("test-call"))
}

fn fixture() -> (
    AppState,
    bt_core::SessionRecord,
    bt_core::BranchRecord,
    NamedTempFile,
) {
    let config = BelltowerConfig::from_embedded().expect("config");
    let file = NamedTempFile::new().expect("tempfile");
    let runtime = Arc::new(BelltowerRuntime::open(config, file.path()).expect("runtime"));
    let (session, branch) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("coordinator".to_owned()),
            None,
        )
        .expect("session");
    (
        AppState {
            routes: Default::default(),
            runtime,
            token: Arc::new("test-token".to_owned()),
        },
        session,
        branch,
        file,
    )
}

fn registry(state: AppState, session_id: SessionId, branch_id: BranchId) -> BuiltInToolRegistry {
    let mut registry = BuiltInToolRegistry::default();
    register_agent_tools(&mut registry, state, session_id, branch_id);
    registry
}

#[tokio::test]
async fn agent_tool_contract_requires_approval_and_shared_workspace_consent() {
    let (state, session, branch, _file) = fixture();
    let registry = registry(state, session.session_id, branch.branch_id);
    let names = registry
        .descriptors()
        .into_iter()
        .map(|spec| spec.name)
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        vec![
            "list_agents",
            "send_agent_message",
            "spawn_agent",
            "wait_agent"
        ]
    );

    let spawn = registry.get("spawn_agent").expect("spawn tool");
    assert_eq!(
        spawn.spec().parameters_schema["properties"]["max_descendants"]["minimum"],
        0
    );
    assert_eq!(
        spawn.approval_requirement(&json!({})),
        ApprovalRequirement::Always
    );
    assert_eq!(spawn.spec().metadata.risk_class, ToolRiskClass::High);
    let error = spawn
        .execute(
            json!({
                "objective": "prove the theorem",
                "allow_shared_workspace": false
            }),
            context(),
        )
        .await
        .expect_err("shared workspace consent is required");
    assert!(error.to_string().contains("allow_shared_workspace=true"));

    let send = registry.get("send_agent_message").expect("send tool");
    assert_eq!(
        send.approval_requirement(&json!({})),
        ApprovalRequirement::Never
    );
    assert!(
        send.spec().parameters_schema["required"]
            .as_array()
            .is_some_and(|required| required.contains(&json!("target_branch_id")))
    );
}

#[tokio::test]
async fn spawn_agent_inherits_the_parent_connection_and_model() {
    let (state, parent, parent_branch, _file) = fixture();
    let admitted = state
        .runtime
        .admit_user_message(
            &parent,
            &parent_branch,
            bt_core::Message::text(Role::User, "delegate the independent review"),
        )
        .expect("admit parent turn");
    assert!(matches!(
        admitted,
        bt_runtime::UserMessageAdmission::Started(_)
    ));

    state
        .runtime
        .set_session_approval_auto(parent.session_id, true);
    let result = registry(state.clone(), parent.session_id, parent_branch.branch_id)
        .get("spawn_agent")
        .expect("spawn agent tool")
        .execute(
            json!({
                "objective": "review the proof",
                "display_name": "independent-reviewer",
                "max_descendants": 0,
                "budget": {"max_cost_usd": 2.5, "max_wall_clock_seconds": 60},
                "allow_shared_workspace": true
            }),
            context(),
        )
        .await
        .expect("spawn child");

    let child_session_id = parse_session_id(&result.output, "child_session_id")
        .expect("parse spawned child session id");
    let child = state
        .runtime
        .load_session(child_session_id)
        .expect("load child session")
        .expect("spawned child");
    let limits = state
        .runtime
        .session_budget(child_session_id)
        .unwrap()
        .unwrap()
        .budget;
    assert_eq!(limits.max_cost_usd, Some(2.5));
    assert_eq!(limits.max_wall_clock_seconds, Some(60));
    assert_eq!(child.connection_id, parent.connection_id);
    let connection = state.runtime.connection(&parent.connection_id).unwrap();
    assert_eq!(child.model_id.as_ref(), Some(&connection.default_model));
    assert_eq!(child.provider_endpoint, parent.provider_endpoint);
    assert_eq!(child.display_name.as_deref(), Some("independent-reviewer"));
    assert_eq!(
        result.output["display_name"],
        child.display_name.as_deref().unwrap()
    );
    assert_eq!(result.output["status"], "running");
    let child_branch_id = result.output["child_branch_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(state.runtime.child_inherits_auto_approval(child_session_id));
    let prompt = registry(state.clone(),parent.session_id,parent_branch.branch_id)
        .get("spawn_agent").unwrap()
        .execute(json!({"objective":"ask before acting","approval_mode":"prompt","allow_shared_workspace":true}),context())
        .await.unwrap();
    let prompt_id = parse_session_id(&prompt.output, "child_session_id").unwrap();
    assert!(!state.runtime.session_approval_is_auto(prompt_id));
    let child_tools = registry(state, child_session_id, child_branch_id);
    let listed = child_tools
        .get("list_agents")
        .unwrap()
        .execute(json!({}), context())
        .await
        .unwrap();
    assert_eq!(listed.output["remaining_descendants"], 0);
}

#[tokio::test]
async fn parent_and_child_exchange_durable_messages_through_model_tools() {
    let (state, parent, parent_branch, _file) = fixture();
    let (child, child_branch) = state
        .runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "seek a counterexample".to_owned(),
            Some("critic".to_owned()),
            Some(ConnectionId::new("local")),
            Some("qwen3.5:latest".to_owned()),
        )
        .expect("child session");
    let parent_tools = registry(state.clone(), parent.session_id, parent_branch.branch_id);
    let child_tools = registry(state.clone(), child.session_id, child_branch.branch_id);
    let parent_admission = state
        .runtime
        .admit_user_message(
            &parent,
            &parent_branch,
            bt_core::Message::text(Role::User, "coordinate the search"),
        )
        .expect("admit parent turn");
    assert!(matches!(
        parent_admission,
        bt_runtime::UserMessageAdmission::Started(_)
    ));
    let child_admission = state
        .runtime
        .admit_user_message(
            &child,
            &child_branch,
            bt_core::Message::text(Role::User, "investigate counterexamples"),
        )
        .expect("admit child turn");
    assert!(matches!(
        child_admission,
        bt_runtime::UserMessageAdmission::Started(_)
    ));

    let question = parent_tools
        .get("send_agent_message")
        .expect("parent send tool")
        .execute(
            json!({
                "target_session_id": child.session_id,
                "target_branch_id": child_branch.branch_id,
                "kind": "question",
                "delivery_mode": "notify",
                "text": "What is the smallest counterexample?"
            }),
            context(),
        )
        .await
        .expect("send question");
    let question_id = question.output["message_id"]
        .as_str()
        .expect("message id")
        .to_owned();

    child_tools
        .get("send_agent_message")
        .expect("child send tool")
        .execute(
            json!({
                "target_session_id": parent.session_id,
                "target_branch_id": parent_branch.branch_id,
                "kind": "answer",
                "delivery_mode": "notify",
                "in_reply_to": question_id,
                "text": "No counterexample exists below 100."
            }),
            context(),
        )
        .await
        .expect("send answer");

    let waited = parent_tools
        .get("wait_agent")
        .expect("wait tool")
        .execute(
            json!({
                "target_session_id": child.session_id,
                "after_seq_id": 0,
                "timeout_seconds": 1
            }),
            context(),
        )
        .await
        .expect("wait for answer");
    assert_eq!(waited.output["timed_out"], false);
    assert!(
        waited.output["messages"]
            .as_array()
            .is_some_and(|messages| {
                messages.iter().any(|message| {
                    message["message"]["text"] == "No counterexample exists below 100."
                })
            })
    );
}

#[tokio::test]
async fn wait_agent_claims_wake_into_the_active_turn_without_a_duplicate_turn() {
    let (state, parent, parent_branch, _file) = fixture();
    let (child, child_branch) = state
        .runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "return one result".to_owned(),
            Some("worker".to_owned()),
            None,
            None,
        )
        .expect("child session");
    let admitted = state
        .runtime
        .admit_user_message(
            &parent,
            &parent_branch,
            bt_core::Message::text(Role::User, "wait for the worker"),
        )
        .expect("admit parent turn");
    let bt_runtime::UserMessageAdmission::Started(admitted) = admitted else {
        panic!("parent turn should start");
    };
    let receipt = state
        .runtime
        .send_related_session_message(
            child.session_id,
            child_branch.branch_id,
            None,
            parent.session_id,
            parent_branch.branch_id,
            RelatedSessionMessageKind::Result,
            RelatedSessionDeliveryMode::Wake,
            None,
            "The delegated check passed.".to_owned(),
            Vec::new(),
        )
        .expect("send child result");

    let waited = registry(state.clone(), parent.session_id, parent_branch.branch_id)
        .get("wait_agent")
        .expect("wait tool")
        .execute(
            json!({
                "target_session_id": child.session_id,
                "after_seq_id": 0,
                "timeout_seconds": 1
            }),
            context(),
        )
        .await
        .expect("wait for wake result");
    assert_eq!(waited.output["timed_out"], false);

    let record = state
        .runtime
        .related_session_messages(parent.session_id)
        .expect("parent mailbox")
        .into_iter()
        .find(|record| record.message.message_id == receipt.message_id)
        .expect("claimed child result");
    assert_eq!(record.status, RelatedSessionMessageStatus::Claimed);
    assert_eq!(record.resulting_turn_id, Some(admitted.turn_id()));

    state
        .runtime
        .record_turn_failure_transition(
            parent.session_id,
            parent_branch.branch_id,
            "openai-compatible",
            "qwen3.5:latest",
            admitted.turn_id(),
            Vec::new(),
            &BelltowerError::Runtime("test terminalization".to_owned()),
            0,
        )
        .expect("finish active parent turn");
    assert!(
        state
            .runtime
            .claim_next_related_session_message(parent.session_id)
            .expect("no duplicate wake claim")
            .is_none()
    );
    assert_eq!(
        state
            .runtime
            .all_events(parent.session_id)
            .expect("parent events")
            .into_iter()
            .filter(|event| matches!(event.payload, EventPayload::TurnStarted { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn agent_message_is_bound_to_the_active_sender_turn() {
    let (state, parent, parent_branch, _file) = fixture();
    let (child, child_branch) = state
        .runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "inspect the proof".to_owned(),
            None,
            None,
            None,
        )
        .expect("child session");
    let admitted = state
        .runtime
        .admit_user_message(
            &parent,
            &parent_branch,
            bt_core::Message::text(Role::User, "coordinate the proof"),
        )
        .expect("admit parent turn");
    let bt_runtime::UserMessageAdmission::Started(admitted) = admitted else {
        panic!("parent turn should start");
    };
    let tools = registry(state.clone(), parent.session_id, parent_branch.branch_id);
    let result = tools
        .get("send_agent_message")
        .expect("send tool")
        .execute(
            json!({
                "target_session_id": child.session_id,
                "target_branch_id": child_branch.branch_id,
                "kind": "progress",
                "text": "check the induction step"
            }),
            context(),
        )
        .await
        .expect("send causal message");
    assert_eq!(result.output["dispatched"], false);
    assert!(
        state
            .runtime
            .turn_history(child.session_id)
            .unwrap()
            .is_empty()
    );
    let message_id =
        parse_related_message_id(result.output["message_id"].as_str().expect("message id"))
            .expect("parse message id");
    let sent_event = state
        .runtime
        .all_events(parent.session_id)
        .expect("parent events")
        .into_iter()
        .find(|event| {
            matches!(
                &event.payload,
                bt_core::EventPayload::RelatedSessionMessageRecorded { message, .. }
                    if message.message_id == message_id
            )
        })
        .expect("sent event");
    assert_eq!(sent_event.turn_id, Some(admitted.turn_id()));
}

#[tokio::test]
async fn agent_message_requires_an_active_sender_turn() {
    let (state, parent, parent_branch, _file) = fixture();
    let (child, child_branch) = state
        .runtime
        .spawn_child_session(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "inspect the proof".to_owned(),
            None,
            None,
            None,
        )
        .expect("child session");
    let tools = registry(state, parent.session_id, parent_branch.branch_id);
    let error = tools
        .get("send_agent_message")
        .expect("send tool")
        .execute(
            json!({
                "target_session_id": child.session_id,
                "target_branch_id": child_branch.branch_id,
                "kind": "progress",
                "text": "this must retain caller provenance"
            }),
            context(),
        )
        .await
        .expect_err("agent message without active caller turn must fail");
    assert!(error.to_string().contains("active caller turn"));
}

#[tokio::test]
async fn repeated_child_reports_have_one_delivery_and_one_settlement() {
    let (state, parent, branch, _file) = fixture();
    let (child, child_branch, objective) = state
        .runtime
        .spawn_child_session_with_initial_objective(
            parent.session_id,
            branch.branch_id,
            None,
            "Review the mentions".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let turn = state
        .runtime
        .claim_next_related_session_message(child.session_id)
        .unwrap()
        .unwrap();
    // Keep the parent busy so the terminal wake remains observable in its mailbox.
    state
        .runtime
        .admit_user_message(
            &parent,
            &branch,
            bt_core::Message::text(Role::User, "Coordinate the review"),
        )
        .unwrap();
    let tools = registry(state.clone(), child.session_id, child_branch.branch_id);
    let send = tools.get("send_agent_message").unwrap();
    let mut args = json!({"target_session_id":parent.session_id,
        "target_branch_id":branch.branch_id, "text":"Inspecting the transcript"});
    assert!(
        send.execute(args.clone(), context())
            .await
            .unwrap_err()
            .to_string()
            .contains("kind")
    );
    args["kind"] = json!("progress");
    let progress = send.execute(args.clone(), context()).await.unwrap();
    for id in ["two", "three"] {
        assert_eq!(
            send.execute(
                args.clone(),
                ToolContext::new("/tmp/project".into(), ToolCallId::new(id))
            )
            .await
            .unwrap()
            .output,
            progress.output
        );
    }
    args["text"] = json!("Verified the source");
    assert_ne!(
        send.execute(args.clone(), context()).await.unwrap().output["message_id"],
        progress.output["message_id"]
    );
    args["kind"] = json!("result");
    args["text"] = json!("A tagged B.");
    let result = send.execute(args.clone(), context()).await.unwrap();
    assert_eq!(
        send.execute(
            args.clone(),
            ToolContext::new("/tmp/project".into(), ToolCallId::new("terminal-retry"))
        )
        .await
        .unwrap()
        .output,
        result.output
    );
    args["in_reply_to"] = json!(objective.message_id);
    assert_eq!(
        send.execute(args, context()).await.unwrap().output["message_id"],
        result.output["message_id"]
    );
    assert_eq!(
        state
            .runtime
            .record_related_turn_outcome(
                child.session_id,
                child_branch.branch_id,
                turn.turn_id(),
                bt_runtime::TurnRunStopReason::Complete
            )
            .unwrap(),
        0
    );
    let settled = state
        .runtime
        .related_session_messages(child.session_id)
        .unwrap()
        .into_iter()
        .find(|r| r.message.message_id == objective.message_id)
        .unwrap()
        .settlement
        .unwrap();
    assert_eq!(json!(settled.reply_message_id), result.output["message_id"]);
    assert_eq!(settled.settling_turn_id, turn.turn_id());
    let inbox = state
        .runtime
        .related_session_messages(parent.session_id)
        .unwrap()
        .into_iter()
        .filter(|r| r.direction == bt_core::RelatedSessionMessageDirection::Received)
        .map(|r| (r.message.kind, r.message.text))
        .collect::<Vec<_>>();
    assert_eq!(
        inbox,
        vec![
            (
                RelatedSessionMessageKind::Progress,
                "Inspecting the transcript".into()
            ),
            (
                RelatedSessionMessageKind::Progress,
                "Verified the source".into()
            ),
            (RelatedSessionMessageKind::Result, "A tagged B.".into())
        ]
    );
}

#[tokio::test]
async fn terminal_report_requires_a_choice_between_two_claimed_assignments_on_one_route() {
    let (state, parent, branch, _file) = fixture();
    let runtime = &state.runtime;
    let (child, child_branch, first) = runtime
        .spawn_child_session_with_initial_objective(
            parent.session_id,
            branch.branch_id,
            None,
            "Review the sources".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let turn = runtime
        .claim_next_related_session_message(child.session_id)
        .unwrap()
        .unwrap();
    let second = runtime
        .send_related_session_message(
            parent.session_id,
            branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Question,
            RelatedSessionDeliveryMode::Wake,
            None,
            "Also check the title".into(),
            vec![],
        )
        .unwrap();
    assert!(
        runtime
            .claim_related_messages_for_active_turn(
                child.session_id,
                child_branch.branch_id,
                turn.turn_id(),
                &[second.message_id],
            )
            .unwrap()
    );
    runtime
        .admit_user_message(
            &parent,
            &branch,
            bt_core::Message::text(Role::User, "Await the review"),
        )
        .unwrap();
    let tools = registry(state.clone(), child.session_id, child_branch.branch_id);
    let send = tools.get("send_agent_message").unwrap();
    let mut args = json!({"target_session_id":parent.session_id,
        "target_branch_id":branch.branch_id, "kind":"error", "text":"The title is missing."});
    assert!(
        send.execute(args.clone(), context())
            .await
            .unwrap_err()
            .to_string()
            .contains("in_reply_to")
    );
    assert!(
        runtime
            .related_session_messages(parent.session_id)
            .unwrap()
            .iter()
            .all(|r| r.direction != bt_core::RelatedSessionMessageDirection::Received)
    );

    // Only the question accepts an answer, even when an instruction is also open.
    args["kind"] = json!("answer");
    let result = send.execute(args.clone(), context()).await.unwrap();
    args["in_reply_to"] = json!(second.message_id);
    assert_eq!(
        send.execute(args.clone(), context()).await.unwrap().output,
        result.output
    );
    let mailbox = runtime.related_session_messages(child.session_id).unwrap();
    let assignment = |id| mailbox.iter().find(|r| r.message.message_id == id).unwrap();
    assert!(assignment(first.message_id).settlement.is_none());
    assert_eq!(
        json!(
            assignment(second.message_id)
                .settlement
                .as_ref()
                .unwrap()
                .reply_message_id
        ),
        result.output["message_id"]
    );
    // A retry of the settled assignment could otherwise settle the other one by mistake.
    args.as_object_mut().unwrap().remove("in_reply_to");
    args["kind"] = json!("error");
    assert!(
        send.execute(args, context())
            .await
            .unwrap_err()
            .to_string()
            .contains("in_reply_to")
    );
    assert_eq!(
        runtime
            .record_related_turn_outcome(
                child.session_id,
                child_branch.branch_id,
                turn.turn_id(),
                bt_runtime::TurnRunStopReason::Complete
            )
            .unwrap(),
        1
    );
    let replies = runtime.related_session_messages(parent.session_id).unwrap();
    assert_eq!(
        replies
            .iter()
            .filter(|r| r.message.in_reply_to == Some(second.message_id))
            .count(),
        1
    );
}

#[tokio::test]
async fn forked_task_recovers_only_recipient_work_after_reopening_and_repacking() {
    use bt_recorder::{Recorder, fork_archive};
    use bt_session::{PortableSessionBundleExporter, SessionBundleEventRecord, SqliteSessionStore};

    let (sender, parent, branch, file) = fixture();
    let root = parent.session_id;
    let bt_runtime::UserMessageAdmission::Started(source_turn) = sender
        .runtime
        .admit_user_message(
            &parent,
            &branch,
            bt_core::Message::text(Role::User, "review the source data"),
        )
        .unwrap()
    else {
        panic!("source turn should start")
    };
    let (child, _, objective) = sender
        .runtime
        .spawn_child_session_with_initial_objective(
            root,
            branch.branch_id,
            Some(source_turn.turn_id()),
            "original assignment".into(),
            None,
            None,
            None,
        )
        .unwrap();
    sender
        .runtime
        .queue_message(
            root,
            branch.branch_id,
            bt_core::Message::text(Role::User, "original follow-up"),
        )
        .unwrap();
    let source_queue = sender
        .runtime
        .chat_window(root, None, None)
        .unwrap()
        .pending_queue_event_id
        .expect("the sender has a pending queue head");
    let request = bt_core::ApprovalRequest {
        registry_schema_hash: None,
        session_id: root,
        call_id: ToolCallId::new("source-approval"),
        tool_name: "spawn_agent".into(),
        arguments: json!({"objective": "review"}),
        requirement: ApprovalRequirement::Always,
        tool_metadata: registry(sender.clone(), root, branch.branch_id)
            .get("spawn_agent")
            .unwrap()
            .spec()
            .metadata
            .clone(),
        requested_at: time::OffsetDateTime::now_utc(),
    };
    sender
        .runtime
        .record_approval_for_request(
            root,
            branch.branch_id,
            &request,
            bt_core::ApprovalDecision::Approved {
                decided_at: time::OffsetDateTime::now_utc(),
                decided_by: "sender".into(),
                scope: bt_core::ApprovalScope::Always,
                source: bt_core::ApprovalDecisionSource::Human,
            },
            Some(source_turn.turn_id()),
        )
        .unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let bundle = tmp.path().join("root.bt");
    SqliteSessionStore::open(file.path())
        .unwrap()
        .export_session_bundle_directory(root, &bundle)
        .unwrap();
    let lines = std::fs::read_to_string(bundle.join("events.jsonl")).unwrap();
    let first: SessionBundleEventRecord =
        serde_json::from_str(lines.lines().next().unwrap()).unwrap();
    let archive = tmp.path().join("source.bttrace");
    Recorder::open(file.path())
        .unwrap()
        .pack(root, &archive)
        .unwrap();
    let fork = fork_archive(
        &archive,
        &tmp.path().join("copy"),
        Some(&first.event_hash),
        false,
    )
    .unwrap();
    let open = |db: &std::path::Path| AppState {
        routes: Default::default(),
        runtime: Arc::new(
            BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), db).unwrap(),
        ),
        token: Arc::new("test-token".into()),
    };
    let receiver = open(&fork.database);
    let window = receiver.runtime.chat_window(root, None, None).unwrap();
    assert!(window.pending_queue_event_id.is_none());
    assert!(
        receiver
            .runtime
            .all_events(root)
            .unwrap()
            .iter()
            .any(|e| e.event_id == source_queue)
    );
    assert_eq!(
        receiver.runtime.start_wake_pump(receiver.clone()).unwrap(),
        0
    );
    assert!(
        receiver
            .runtime
            .approval_evaluator()
            .evaluate(&request)
            .unwrap()
            .is_none()
    );
    assert!(receiver.runtime.active_turn_claim(root).unwrap().is_none());
    let received = receiver
        .runtime
        .related_session_messages(child.session_id)
        .unwrap();
    assert!(
        received
            .iter()
            .any(|r| r.message.message_id == objective.message_id
                && r.status == RelatedSessionMessageStatus::Pending)
    );
    assert!(receiver.runtime.all_events(root).unwrap().iter().all(|e|
        !matches!(&e.payload, EventPayload::TurnFinished { turn_id, .. } if *turn_id == source_turn.turn_id())));

    let local_branch = receiver.runtime.default_branch(root).unwrap().unwrap();
    assert!(matches!(
        receiver
            .runtime
            .admit_user_message(
                &parent,
                &local_branch,
                bt_core::Message::text(Role::User, "new local work")
            )
            .unwrap(),
        bt_runtime::UserMessageAdmission::Started(_)
    ));
    let child_branch = receiver
        .runtime
        .default_branch(child.session_id)
        .unwrap()
        .unwrap();
    let local = receiver
        .runtime
        .send_related_session_message(
            root,
            local_branch.branch_id,
            None,
            child.session_id,
            child_branch.branch_id,
            RelatedSessionMessageKind::Instruction,
            RelatedSessionDeliveryMode::Wake,
            None,
            "new local assignment".into(),
            vec![],
        )
        .unwrap();
    let copy = tmp.path().join("continued.bttrace");
    Recorder::open(&fork.database)
        .unwrap()
        .pack(root, &copy)
        .unwrap();
    drop(receiver);

    let restored = tmp.path().join("restored.sqlite");
    Recorder::open(&restored).unwrap().import(&copy).unwrap();
    let reopened = open(&restored);
    // A normal native restart recovers the new local turn and keeps its new wake claimable.
    let pending = reopened
        .runtime
        .all_pending_related_session_messages()
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message.message_id, local.message_id);
    assert!(
        reopened
            .runtime
            .claim_next_related_session_message(child.session_id)
            .unwrap()
            .is_some()
    );
    let terminals: Vec<_> = reopened
        .runtime
        .all_events(root)
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.payload, EventPayload::TurnFinished { .. }))
        .collect();
    assert_eq!(terminals.len(), 1);
    assert_ne!(terminals[0].turn_id, Some(source_turn.turn_id()));
}

#[tokio::test]
async fn startup_recovery_claims_a_pending_child_wake() {
    let (state, parent, parent_branch, _file) = fixture();
    let (child, _child_branch, receipt) = state
        .runtime
        .spawn_child_session_with_initial_objective(
            parent.session_id,
            parent_branch.branch_id,
            None,
            "resume the delegated proof".to_owned(),
            Some("recovery-check".to_owned()),
            None,
            None,
        )
        .expect("spawn child with pending objective");
    assert_eq!(
        state
            .runtime
            .all_pending_related_session_messages()
            .expect("pending messages")
            .len(),
        1
    );

    assert_eq!(
        state
            .runtime
            .start_wake_pump(state.clone())
            .expect("recover pending child"),
        1
    );
    let record = state
        .runtime
        .related_session_messages(child.session_id)
        .expect("child mailbox")
        .into_iter()
        .find(|record| record.message.message_id == receipt.message_id)
        .expect("initial objective record");
    assert_eq!(record.status, RelatedSessionMessageStatus::Claimed);
    assert!(record.resulting_turn_id.is_some());
}

#[tokio::test]
async fn mailbox_tools_accept_own_reads_and_reject_unrelated_sessions() {
    let (state, session, branch, _file) = fixture();
    let (unrelated, unrelated_branch) = state
        .runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            SessionToolMode::Extended,
            Some("unrelated".to_owned()),
            None,
        )
        .expect("unrelated session");
    let tools = registry(state, session.session_id, branch.branch_id);
    let list = tools.get("list_agents").unwrap();
    let implicit = list.execute(json!({}), context()).await.unwrap();
    let explicit = list
        .execute(json!({"target_session_id":session.session_id}), context())
        .await
        .unwrap();
    assert_eq!(implicit.output, explicit.output);
    let outside = list
        .execute(json!({"target_session_id":unrelated.session_id}), context())
        .await
        .unwrap_err();
    assert!(outside.to_string().contains("same lineage tree"));
    let error = tools
        .get("send_agent_message")
        .expect("send tool")
        .execute(
            json!({
                "target_session_id": unrelated.session_id,
                "target_branch_id": unrelated_branch.branch_id,
                "kind": "progress",
                "text": "cross the lineage boundary"
            }),
            context(),
        )
        .await
        .expect_err("unrelated session must be rejected");
    assert!(error.to_string().contains("same lineage tree"));
}
