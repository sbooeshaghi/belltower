use super::InspectionTool;
use bt_core::{
    BelltowerConfig, CompletionSummary, ConnectionId, FinishReason, Role, TokenUsage, ToolCallId,
    ToolContext, TurnId, traits::ToolExecutor,
};
use bt_runtime::BelltowerRuntime;
use serde_json::json;
use std::sync::Arc;
use tempfile::NamedTempFile;

fn fixture() -> (
    Arc<BelltowerRuntime>,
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
            bt_core::SessionToolMode::Extended,
            Some("inspection-demo".to_owned()),
            None,
        )
        .expect("session");
    (runtime, session, branch, file)
}

fn tool(
    runtime: Arc<BelltowerRuntime>,
    session: bt_core::SessionRecord,
    branch: bt_core::BranchRecord,
) -> InspectionTool {
    InspectionTool::new(runtime, session.session_id, branch.branch_id)
}

fn context() -> ToolContext {
    ToolContext::new("/tmp/project".into())
}

#[tokio::test]
async fn agent_trace_pages_cross_the_tree_without_raw_or_unrelated_data() {
    use bt_core::{Message, MessagePart};
    let (runtime, parent, pb, _file) = fixture();
    let (child, cb) = runtime
        .spawn_child_session(
            parent.session_id,
            pb.branch_id,
            None,
            "check data".into(),
            None,
            None,
            None,
        )
        .unwrap();
    let (outside, _) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            bt_core::SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    for (from, branch, to, other) in [(&parent, &pb, &child, &cb), (&child, &cb, &parent, &pb)] {
        runtime
            .append_raw_message(
                to,
                other,
                Message::text(Role::System, "never-release"),
                None,
            )
            .unwrap();
        let call_id = ToolCallId::new("check-list");
        runtime
            .record_tool_call_requested(
                to.session_id,
                other.branch_id,
                call_id.clone(),
                "list".into(),
                json!({"path":"."}),
                None,
            )
            .unwrap();
        runtime
            .record_tool_execution(
                to.session_id,
                other.branch_id,
                bt_core::ToolResultEnvelope {
                    call_id,
                    tool_name: "list".into(),
                    images: Vec::new(),
                    is_error: false,
                    output: json!({"entries":["assay.csv"]}),
                    duration_ms: Some(12),
                },
                None,
            )
            .unwrap();
        runtime
            .append_raw_message(to, other, Message::text(Role::User, "earlier"), None)
            .unwrap();
        runtime
            .append_raw_message(
                to,
                other,
                Message::new(
                    Role::Assistant,
                    vec![
                        MessagePart::Reasoning {
                            text: Some("disclosed evidence".into()),
                            summary: false,
                            redacted: false,
                            opaque_replay: Some(json!("never-release")),
                        },
                        MessagePart::Reasoning {
                            text: Some("never-release".into()),
                            summary: false,
                            redacted: true,
                            opaque_replay: None,
                        },
                        MessagePart::Reasoning {
                            text: Some("summary".into()),
                            summary: true,
                            redacted: false,
                            opaque_replay: None,
                        },
                        MessagePart::Text {
                            text: "answer".into(),
                        },
                    ],
                ),
                None,
            )
            .unwrap();
        let inspect = tool(runtime.clone(), from.clone(), branch.clone());
        let mut args =
            json!({"call_id":"check","target_session_id":to.session_id,"query":"trace","limit":1});
        let page = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        let event = &page["events"][0];
        assert_eq!(event["parts"][0]["text"], "disclosed evidence");
        assert_eq!(event["parts"][1]["type"], "reasoning_redacted");
        assert_eq!(event["parts"][1]["text"], "");
        assert_eq!(event["parts"][2]["type"], "reasoning_summary");
        assert_eq!(event["parts"][3]["text"], "answer");
        assert!(!page.to_string().contains("never-release"));
        assert!(page["next_before_seq_id"].is_i64());
        args["before_seq_id"] = page["next_before_seq_id"].clone();
        let earlier = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(earlier["events"][0]["parts"][0]["text"], "earlier");
        args["before_seq_id"] = earlier["next_before_seq_id"].clone();
        args["limit"] = json!(20);
        let history = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        assert!(history["events"].as_array().unwrap().iter().any(|e| {
            e["kind"] == "tool.execution.finished"
                && e["parts"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("assay.csv")
        }));
        assert!(!history.to_string().contains("never-release"));
        let mut registry = bt_tools::BuiltInToolRegistry::default();
        crate::session_search_tool::register_session_search_tool(
            &mut registry,
            runtime.clone(),
            from.session_id,
            branch.branch_id,
        );
        let search = registry.get("session_search").unwrap();
        let mut find =
            json!({"call_id":"search","target_session_id":to.session_id,"query":"disclosed"});
        let hits = search
            .execute(find.clone(), context())
            .await
            .unwrap()
            .output;
        assert_eq!(hits["results"][0]["event_id"], event["event_id"]);
        find["query"] = json!("never-release");
        assert_eq!(
            search
                .execute(find.clone(), context())
                .await
                .unwrap()
                .output["results"],
            json!([])
        );
        args["query"] = json!("event");
        args["event_id"] = event["event_id"].clone();
        assert_eq!(
            inspect
                .execute(args.clone(), context())
                .await
                .unwrap()
                .output["text"],
            "disclosed evidence"
        );
        args["branch_id"] = json!(branch.branch_id);
        assert!(inspect.execute(args.clone(), context()).await.is_err());
        args["query"] = json!("raw_turn");
        assert!(inspect.execute(args.clone(), context()).await.is_err());
        find["target_session_id"] = json!(outside.session_id);
        assert!(
            search
                .execute(find, context())
                .await
                .unwrap_err()
                .to_string()
                .contains("same lineage tree")
        );
        args["query"] = json!("trace");
        args["target_session_id"] = json!(outside.session_id);
        assert!(
            inspect
                .execute(args, context())
                .await
                .unwrap_err()
                .to_string()
                .contains("same lineage tree")
        );
    }
}

#[tokio::test]
async fn inspect_message_reads_exact_journal_parts_across_unicode_pages() {
    use bt_core::{Message, MessagePart};
    let (runtime, session, branch, _file) = fixture();
    let prefix = "".repeat(super::MESSAGE_PAGE_CHARS - 1);
    let body = format!("{prefix}🦉\t  marker\r\ne\u{301}  ");
    let mut message = Message::new(
        Role::User,
        vec![
            MessagePart::Text { text: body.clone() },
            MessagePart::Structured {
                schema_name: None,
                value: json!({"count": 3}),
            },
        ],
    );
    let id = message.message_id;
    message.participant = Some("Ada".to_owned().try_into().unwrap());
    runtime
        .append_raw_message(&session, &branch, message, None)
        .unwrap();
    let hits = runtime
        .search_session_history(session.session_id, Some(branch.branch_id), "marker", 8)
        .unwrap();
    assert_eq!(hits[0].message_id, Some(id));
    let inspect = tool(runtime, session, branch);
    let mut args = json!({"query":"message", "message_id":hits[0].message_id, "call_id":"recall"});
    let first = inspect
        .execute(args.clone(), context())
        .await
        .unwrap()
        .output;
    assert_eq!(first["role"], "User");
    assert_eq!(first["participant"], "Ada");
    assert_eq!(first["part_count"], 2);
    assert_eq!(first["part_type"], "text");
    assert_eq!(first["next_offset"], super::MESSAGE_PAGE_CHARS);
    args["offset"] = first["next_offset"].clone();
    let second = inspect
        .execute(args.clone(), context())
        .await
        .unwrap()
        .output;
    assert_eq!(second["text"], "\t  marker\r\ne\u{301}  ");
    assert!(second["next_offset"].is_null());
    assert_eq!(
        first["text"].as_str().unwrap().to_owned() + second["text"].as_str().unwrap(),
        body
    );
    args["offset"] = json!(body.chars().count());
    assert_eq!(
        inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output["text"],
        ""
    );
    args["offset"] = json!(body.chars().count() + 1);
    assert!(inspect.execute(args.clone(), context()).await.is_err());
    args["offset"] = json!(0);
    args["part_index"] = json!(1);
    assert_eq!(
        inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output["text"],
        r#"{"count":3}"#
    );
    args["part_index"] = json!(2);
    assert!(inspect.execute(args, context()).await.is_err());
}

#[tokio::test]
async fn search_hit_opens_the_matched_part_and_passage_on_its_branch() {
    use bt_core::{Message, MessagePart};
    let (runtime, session, root, _file) = fixture();
    let sid = session.session_id;
    runtime
        .append_message(&session, &root, Role::User, "shared fork point")
        .unwrap();
    let anchor = runtime
        .search_session_history(sid, Some(root.branch_id), "fork point", 1)
        .unwrap()
        .remove(0);
    let fork = runtime
        .create_branch(sid, root.branch_id, Some(anchor.event_id), false, None)
        .unwrap();
    let body = format!("{}\r\n  source  İSTANBUL\t🦉 ", "λ".repeat(5_000));
    let message = Message::new(
        Role::User,
        vec![
            MessagePart::Structured {
                schema_name: None,
                value: json!({"title":"introduction"}),
            },
            MessagePart::Text { text: body.clone() },
        ],
    );
    runtime
        .append_raw_message(&session, &root, message, None)
        .unwrap();

    let mut registry = bt_tools::BuiltInToolRegistry::default();
    crate::session_search_tool::register_session_search_tool(
        &mut registry,
        runtime.clone(),
        sid,
        fork.branch_id,
    );
    super::register_inspection_tools(&mut registry, runtime.clone(), sid, fork.branch_id);
    let search = registry.get("session_search").unwrap();
    let inspect = registry.get("inspect").unwrap();
    let mut search_args = json!({"call_id": "find", "query": "source  i"});
    let hits = search
        .execute(search_args.clone(), context())
        .await
        .unwrap()
        .output;
    assert_eq!(hits["results"], json!([]));
    search_args["include_all_branches"] = json!(true);
    let hits = search.execute(search_args, context()).await.unwrap().output;
    let hit = &hits["results"][0];
    assert_eq!(hit["part_index"], 1);
    assert_eq!(hit["branch_id"], json!(root.branch_id));
    let offset = hit["offset"].as_u64().unwrap() as usize;
    assert!(offset > super::MESSAGE_PAGE_CHARS);
    let mut args = json!({"call_id": "open", "query": "event", "event_id": hit["event_id"],
        "part_index": hit["part_index"], "offset": hit["offset"]});
    assert!(inspect.execute(args.clone(), context()).await.is_err());
    args["branch_id"] = hit["branch_id"].clone();
    let page = inspect
        .execute(args.clone(), context())
        .await
        .unwrap()
        .output;
    assert_eq!(page["text"], body.chars().skip(offset).collect::<String>());
    assert!(
        page["text"]
            .as_str()
            .unwrap()
            .contains("\r\n  source  İSTANBUL\t🦉 ")
    );
    assert_eq!(page["message_id"], hit["message_id"]);
    assert_eq!(page["event_id"], hit["event_id"]);
    assert_eq!(page["event_kind"], "message.appended");
    assert!(page["next_offset"].is_null());
    let inherited = inspect
        .execute(
            json!({"call_id":"inherited","query":"event","event_id":anchor.event_id}),
            context(),
        )
        .await
        .unwrap();
    assert_eq!(inherited.output["text"], "shared fork point");

    let (other, other_root) = runtime
        .create_session(
            "/tmp/project".into(),
            ConnectionId::new("local"),
            None,
            bt_core::SessionToolMode::Extended,
            None,
            None,
        )
        .unwrap();
    let other_inspect = tool(runtime, other, other_root);
    assert!(
        other_inspect
            .execute(args.clone(), context())
            .await
            .is_err()
    );
    args["query"] = json!("message");
    args["message_id"] = hit["message_id"].clone();
    assert!(other_inspect.execute(args, context()).await.is_err());
}

#[tokio::test]
async fn inspect_event_pages_the_historical_record_returned_by_search() {
    let (runtime, session, branch, _file) = fixture();
    let original = bt_core::PlanItem {
        id: "check".into(),
        content: format!("original step {}", "🦉".repeat(2_050)),
        status: bt_core::PlanStatus::Pending,
    };
    let updated = bt_core::PlanItem {
        content: "replacement step".into(),
        status: bt_core::PlanStatus::Completed,
        ..original.clone()
    };
    for item in [original.clone(), updated] {
        runtime
            .record_plan_updated(session.session_id, branch.branch_id, vec![item], None)
            .unwrap();
    }
    let hit = runtime
        .search_session_history(
            session.session_id,
            Some(branch.branch_id),
            "original step",
            1,
        )
        .unwrap()
        .remove(0);
    assert!(hit.part_index.is_none());
    let expected = serde_json::to_string(&bt_core::EventPayload::PlanUpdated {
        items: vec![original],
    })
    .unwrap();
    let inspect = tool(runtime, session, branch);
    let mut args = json!({"query":"event", "event_id":hit.event_id, "call_id":"reread"});
    let first = inspect
        .execute(args.clone(), context())
        .await
        .unwrap()
        .output;
    assert_eq!(first["event_kind"], "plan.updated");
    assert_eq!(first["part_type"], "event_payload");
    assert_eq!(first["next_offset"], super::MESSAGE_PAGE_CHARS);
    args["offset"] = first["next_offset"].clone();
    let last = inspect
        .execute(args.clone(), context())
        .await
        .unwrap()
        .output;
    assert_eq!(
        first["text"].as_str().unwrap().to_owned() + last["text"].as_str().unwrap(),
        expected
    );
    assert!(last["next_offset"].is_null());
    args["part_index"] = json!(1);
    assert!(inspect.execute(args, context()).await.is_err());
}

#[tokio::test]
async fn inspect_session_reports_current_counts() {
    let (runtime, session, branch, _file) = fixture();
    runtime
        .append_message(&session, &branch, Role::User, "hello")
        .expect("append message");
    let expected_session_id = session.session_id;

    let result = tool(runtime, session, branch)
        .execute(
            json!({ "call_id": "call-1", "query": "session" }),
            context(),
        )
        .await
        .expect("tool result");

    assert_eq!(result.tool_name, "inspect");
    assert_eq!(result.output["inspection"]["message_count"], 1);
    assert_eq!(
        result.output["inspection"]["session"]["session_id"],
        json!(expected_session_id)
    );
}

#[tokio::test]
async fn inspect_turns_returns_latest_first_with_limit() {
    let (runtime, session, branch, _file) = fixture();
    let first_turn = TurnId::new();
    let second_turn = TurnId::new();

    for turn_id in [first_turn, second_turn] {
        runtime
            .record_turn_started(
                session.session_id,
                branch.branch_id,
                turn_id,
                "openai-compatible".to_owned(),
                "o4-mini".to_owned(),
                1,
                session.settings_revision_id,
                bt_core::TurnStartSource::UserMessage,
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
                        completion_tokens: 5,
                        total_tokens: 15,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        reasoning_tokens: None,
                    },
                    cost: None,
                    latency_ms: 42,
                },
                1,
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
                Some("Stop".to_owned()),
                42,
            )
            .expect("turn finished");
    }

    let result = tool(runtime, session, branch)
        .execute(
            json!({ "call_id": "call-2", "query": "turns", "limit": 1 }),
            context(),
        )
        .await
        .expect("tool result");

    let turns = result.output["turns"].as_array().expect("turn array");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["turn_id"], json!(second_turn));
}

#[tokio::test]
async fn inspect_errors_returns_latest_canonical_errors_first() {
    let (runtime, session, branch, _file) = fixture();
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
            bt_core::TurnStartSource::UserMessage,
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
        .expect("first error");
    runtime
        .record_session_error(
            session.session_id,
            branch.branch_id,
            &bt_core::BelltowerError::Runtime("second runtime failure".to_owned()),
            Some(turn_id),
            bt_core::SpanKind::Agent,
        )
        .expect("second error");

    let result = tool(runtime, session, branch)
        .execute(
            json!({ "call_id": "call-errors", "query": "errors", "limit": 1 }),
            context(),
        )
        .await
        .expect("tool result");

    assert_eq!(result.tool_name, "inspect");
    let errors = result.output["errors"].as_array().expect("error array");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["code"], json!("runtime_error"));
    assert_eq!(errors[0]["turn_id"], json!(turn_id));
    assert_eq!(errors[0]["span_kind"], json!("Agent"));
}

#[tokio::test]
async fn inspect_tool_returns_projection_and_event_context() {
    let (runtime, session, branch, _file) = fixture();
    let turn_id = TurnId::new();
    let call_id = ToolCallId::new("call-list");
    runtime
        .record_turn_started(
            session.session_id,
            branch.branch_id,
            turn_id,
            "openai-compatible".to_owned(),
            "o4-mini".to_owned(),
            1,
            session.settings_revision_id,
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "list".to_owned(),
            json!({ "path": "." }),
            Some(turn_id),
        )
        .expect("tool call requested");
    runtime
        .record_tool_execution(
            session.session_id,
            branch.branch_id,
            bt_core::ToolResultEnvelope {
                images: Vec::new(),
                call_id: call_id.clone(),
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "crates"] }),
                duration_ms: Some(12),
            },
            Some(turn_id),
        )
        .expect("tool result");

    let result = tool(runtime, session, branch)
        .execute(
            json!({
                "call_id": "call-inspect-tool",
                "query": "tool",
                "target_call_id": call_id,
            }),
            context(),
        )
        .await
        .expect("tool result");

    assert_eq!(result.tool_name, "inspect");
    assert_eq!(result.output["inspection"]["tool_name"], json!("list"));
    assert_eq!(result.output["inspection"]["turn_id"], json!(turn_id));
    assert_eq!(result.output["inspection"]["requested_seq_id"], json!(4));
    assert_eq!(result.output["inspection"]["completed_seq_id"], json!(5));
    assert_eq!(
        result.output["inspection"]["execution_status"],
        json!("completed")
    );
    assert_eq!(result.output["inspection"]["arguments"]["path"], json!("."));
}

#[tokio::test]
async fn inspect_tool_accepts_model_facing_tool_call_id_alias() {
    let (runtime, session, branch, _file) = fixture();
    let call_id = ToolCallId::new("call-read");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            call_id.clone(),
            "read".to_owned(),
            json!({ "path": "README.md" }),
            None,
        )
        .expect("tool call requested");

    let result = tool(runtime, session, branch)
        .execute(
            json!({
                "call_id": "call-inspect-tool",
                "query": "tool",
                "tool_call_id": call_id,
            }),
            context(),
        )
        .await
        .expect("tool result");

    assert_eq!(result.output["inspection"]["tool_name"], json!("read"));
    assert_eq!(
        result.output["inspection"]["arguments"]["path"],
        json!("README.md")
    );
}

#[tokio::test]
async fn inspect_tool_missing_call_reports_recent_ids() {
    let (runtime, session, branch, _file) = fixture();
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
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    runtime
        .record_tool_call_requested(
            session.session_id,
            branch.branch_id,
            ToolCallId::new("call-read"),
            "read".to_owned(),
            json!({ "path": "README.md" }),
            Some(turn_id),
        )
        .expect("tool call requested");

    let error = tool(runtime, session, branch)
        .execute(
            json!({
                "call_id": "call-inspect-tool",
                "query": "tool",
                "tool_call_id": "call-missing",
            }),
            context(),
        )
        .await
        .expect_err("missing target call should report context");
    let message = error.to_string();

    assert!(message.contains("tool call `call-missing` not found"));
    assert!(message.contains("recent tool call ids: call-read"));
}

#[tokio::test]
async fn inspect_workflow_reports_child_sessions() {
    let (runtime, session, branch, _file) = fixture();
    runtime
        .append_message(&session, &branch, Role::User, "hello")
        .expect("append message");
    let _child = runtime
        .spawn_child_session(
            session.session_id,
            branch.branch_id,
            None,
            "inspect logs".to_owned(),
            Some("child".to_owned()),
            None,
            None,
        )
        .expect("spawn child");

    let result = tool(runtime, session, branch)
        .execute(
            json!({ "call_id": "call-workflow", "query": "workflow" }),
            context(),
        )
        .await
        .expect("tool result");

    assert_eq!(result.tool_name, "inspect");
    assert_eq!(result.output["inspection"]["node_count"], json!(2));
    assert_eq!(
        result.output["inspection"]["nodes"][0]["child_session_count"],
        json!(1)
    );
}

#[tokio::test]
async fn inspect_raw_turn_defaults_to_latest_turn_on_current_branch() {
    let (runtime, session, branch, _file) = fixture();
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
            bt_core::TurnStartSource::UserMessage,
            None,
        )
        .expect("turn started");
    runtime
        .append_raw_chunk(
            session.session_id,
            branch.branch_id,
            Some(turn_id),
            "openai-compatible",
            "response",
            Some(1),
            b"{\"delta\":\"hello\"}",
        )
        .expect("raw chunk");

    let result = tool(runtime, session, branch)
        .execute(
            json!({ "call_id": "call-3", "query": "raw_turn" }),
            context(),
        )
        .await
        .expect("tool result");

    assert_eq!(result.output["selected_turn"]["turn_id"], json!(turn_id));
    assert_eq!(result.output["chunks"][0]["llm_call_ordinal"], 1);
    assert_eq!(result.output["chunks"][0]["preview_kind"], "utf8");
}

#[tokio::test]
async fn inspect_pages_a_recorded_model_call_back_to_its_first_chunk() {
    let archive = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/recording/multiplayer-plate-reader.bttrace");
    let tmp = tempfile::tempdir().unwrap();
    let fork = bt_recorder::fork_archive(&archive, &tmp.path().join("assay"), None, false).unwrap();
    let runtime = Arc::new(
        BelltowerRuntime::open(BelltowerConfig::from_embedded().unwrap(), &fork.database).unwrap(),
    );
    let session_id = fork.continuation.session_id;
    let branch_id = fork.continuation.parent_branch_id;
    let turn_id: TurnId = "8dec066b-269e-44e0-ad82-1300455fe14a".parse().unwrap();
    let expected: Vec<_> = bt_session::SqliteSessionStore::open(&fork.database)
        .unwrap()
        .load_all_raw_chunks(session_id)
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.branch_id == Some(branch_id)
                && row.turn_id == Some(turn_id)
                && row.llm_call_ordinal == Some(3)
        })
        .map(|row| (row.chunk_id, super::render_raw_preview(&row.content).1))
        .collect();
    assert_eq!(expected.len(), 98);
    let inspect = InspectionTool::new(runtime, session_id, branch_id);
    let mut args =
        json!({"call_id":"read-page", "query":"raw_turn", "turn_id":turn_id, "llm_call_ordinal":3});
    let mut pages = Vec::new();
    loop {
        let page = inspect
            .execute(args.clone(), context())
            .await
            .unwrap()
            .output;
        let rows = page["chunks"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() <= super::DEFAULT_RAW_LIMIT);
        pages.push(
            rows.iter()
                .map(|row| {
                    (
                        row["chunk_id"].as_i64().unwrap(),
                        row["preview"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<Vec<_>>(),
        );
        if page["has_more_before"] == false {
            break;
        }
        let oldest = page["oldest_chunk_id"].as_i64().unwrap();
        assert!(
            args["before_chunk_id"]
                .as_i64()
                .is_none_or(|previous| oldest < previous)
        );
        args["before_chunk_id"] = json!(oldest);
    }
    assert_eq!(
        pages.into_iter().rev().flatten().collect::<Vec<_>>(),
        expected
    );
    for invalid in [json!(0), json!(-1), json!("last")] {
        args["before_chunk_id"] = invalid;
        assert!(inspect.execute(args.clone(), context()).await.is_err());
    }
}

#[tokio::test]
async fn inspect_mcp_returns_server_and_tool_inventory() {
    let (runtime, session, branch, _file) = fixture();

    let result = tool(runtime, session, branch)
        .execute(json!({ "call_id": "call-mcp", "query": "mcp" }), context())
        .await
        .expect("tool result");

    assert_eq!(result.tool_name, "inspect");
    assert!(result.output.get("servers").is_some());
    assert!(result.output.get("tools").is_some());
    assert!(result.output["servers"].is_array());
    assert!(result.output["tools"].is_array());
}
