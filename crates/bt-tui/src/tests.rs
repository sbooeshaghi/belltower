use super::{
    COMPOSER_BACKGROUND, ChatAction, ChatApp, CommandOutcome, ConnectionId, ESCAPE_PREFIX_TIMEOUT,
    EventEnvelope, EventPayload, LoadedTranscript, Message, MessagePart, PendingCommand,
    PendingSendCompletion, QUEUE_REFRESH_INTERVAL, Role, ScrollbackSeparator, SessionId,
    SessionToolMode, ToolCallId, ToolResultEnvelope, TranscriptDensity, TranscriptEntryKind,
    command_help_output, completion_for_input, composer_body_height, composer_text_area_rect,
    composer_wrap_width, desired_inline_viewport_height, render_bottom_panel,
    render_compaction_output, render_doctor_output, render_execution_output, render_footer_lines,
    render_message_with_options, render_models_output, render_raw_diff_output,
    render_session_output, render_status_output, render_tool_block_entry,
    render_tool_call_inspection_output, resolve_command, shell_aux_lines, shell_top_gap_height,
};
use bt_client::BelltowerClient;
use bt_core::{
    BranchId, CompletionDelta, ConnectionAuthState, ConnectionDescriptor, ConnectionModelInventory,
    ConnectionModelOption, ConnectionModelSource, ConnectionReadinessInspection,
    ConnectionReadinessState, ConnectionSupportState, ContextManifest, ContextMessageRef,
    ContextSystemPromptRef, ContextToolRef, CredentialKind, ErrorClass, HardwareProfile,
    McpServerDescriptor, McpServerStatus, McpToolDescriptor, MessageId, ModelBackendDescriptor,
    ModelBackendKind, ModelBackendStatus, ModelRecommendation, PendingApprovalInspection,
    PendingInputInspection, SessionExecutionInspection, SessionQueueInspection, SessionRecord,
    SessionRuntimeState, SessionStatus, SessionToolCallInspection, SpanId, SpanKind,
    StatusInspection, TokenUsage, ToolCall, ToolExecutionMode, ToolRiskClass, TraceEventCounts,
    TraceTurnInspection, TurnStartSource, default_settings_revision_id,
};
use bt_protocol::{
    HealthResponse, SendMessageOutcome, SendMessageResponse, SessionExecutionResponse,
    SessionInspectionResponse,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use ratatui::style::Modifier;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use time::OffsetDateTime;

use crate::bottom_pane::BottomSurfaceKind;
use crate::bottom_pane::render_input_text;
use crate::command_actions::parse_spawn_command_args;
use crate::command_render::render_turn_start_source;

#[test]
fn resume_matches_host_folder_spelling() {
    use crate::session_loader::same_project_folder;
    assert!(same_project_folder("/workspace", "/workspace/"));
    assert!(same_project_folder(r"\\?\C:\Lab", r"C:\Lab"));
    assert!(same_project_folder(r"\\?\UNC\files\Lab", r"\\files\Lab"));
    assert!(!same_project_folder(r"\\?\UNC\other\Lab", r"\\files\Lab"));
}

fn test_client() -> BelltowerClient {
    BelltowerClient::try_from("http://127.0.0.1:7400/").expect("client")
}

// Test stream frames and the terminal must refer to the same branch.
fn test_branch() -> BranchId {
    BranchId(Default::default())
}

pub(super) fn test_app() -> ChatApp {
    let mut app = ChatApp::new(
        test_client(),
        SessionId::new(),
        test_branch(),
        "/tmp/belltower".to_owned(),
        ConnectionId::new("local"),
    );
    app.set_transcript_output_width(80);
    app.set_input_view_width(composer_wrap_width(80));
    app.set_bottom_panel_view_width(80);
    app.tool_mode = SessionToolMode::Extended;
    app
}

#[test]
fn replay_reconciles_only_the_submitted_message() {
    let mut ada = Message::text(Role::User, "Run the analysis.");
    ada.participant = Some("Ada".to_owned().try_into().unwrap());
    let mut lin = Message::text(Role::User, "Run the analysis.");
    lin.participant = Some("Lin".to_owned().try_into().unwrap());

    let mut app = test_app();
    app.active_turn.pending_user_message_id = Some(ada.message_id);
    app.apply_stream_event(event(
        1,
        EventPayload::MessageAppended {
            message: lin.clone(),
        },
    ));
    assert_eq!(
        app.active_turn.pending_user_message_id,
        Some(ada.message_id)
    );
    app.apply_stream_event(event(
        2,
        EventPayload::MessageAppended {
            message: ada.clone(),
        },
    ));
    assert!(app.active_turn.pending_user_message_id.is_none());
    let messages = app.messages;
    assert_eq!(messages, vec![lin, ada]);
}

#[test]
fn apply_session_metadata_updates_selection_without_readiness_inventory() {
    let mut app = test_app();
    let session_id = app.session_id;
    let chatgpt = ConnectionId::new("chatgpt");
    app.connections = vec![ConnectionDescriptor {
        id: chatgpt.clone(),
        provider: "openai-chatgpt".to_owned(),
        base_url: "https://chatgpt.example.test/".parse().expect("url"),
        default_model: "gpt-5.4-mini".to_owned(),
        auth_methods: Vec::new(),
        auth_sources: Vec::new(),
        model_fallbacks: Vec::new(),
        discoverable_model_selectors: Vec::new(),
    }];
    app.connection_models = vec![ConnectionModelInventory {
        connection_id: chatgpt.clone(),
        provider: "openai-chatgpt".to_owned(),
        default_model: "gpt-5.4".to_owned(),
        auth_methods: Vec::new(),
        auth_state: ConnectionAuthState::Configured,
        auth_source: Some("oauth".to_owned()),
        support_state: ConnectionSupportState::RuntimeSupported,
        readiness_state: ConnectionReadinessState::Ready,
        probe_ready: true,
        probe_status: "healthy".to_owned(),
        discovered_source: Some("openai-chatgpt".to_owned()),
        models: vec![ConnectionModelOption {
            model_id: "gpt-5.4".to_owned(),
            source: ConnectionModelSource::Discovered,
            details: None,
        }],
    }];

    let now = OffsetDateTime::now_utc();
    let session = SessionRecord {
        provider_endpoint: None,
        session_id,
        project_root: "/tmp/belltower".into(),
        connection_id: chatgpt.clone(),
        model_id: Some("gpt-5.4-mini".to_owned()),
        tool_mode: SessionToolMode::Extended,
        settings_revision_id: 2,
        created_at: now,
        updated_at: now,
        status: SessionStatus::Active,
        display_name: None,
        objective: None,
        parent_session_id: None,
        parent_branch_id: None,
        parent_turn_id: None,
    };

    app.apply_session_metadata(session.clone());

    assert_eq!(app.connection_id, chatgpt);
    assert_eq!(app.effective_model(), "gpt-5.4-mini");
    assert_eq!(app.sessions, vec![session]);
}

fn event(seq_id: i64, payload: EventPayload) -> EventEnvelope {
    EventEnvelope {
        seq_id: Some(seq_id),
        event_id: bt_core::EventId::new(),
        session_id: SessionId::new(),
        branch_id: test_branch(),
        turn_id: None,
        span_id: SpanId::new(),
        parent_span_id: None,
        span_kind: SpanKind::Agent,
        occurred_at: OffsetDateTime::now_utc(),
        payload,
        attributes: Default::default(),
    }
}

fn assistant_message(text: &str) -> Message {
    Message {
        participant: None,
        message_id: MessageId::new(),
        role: Role::Assistant,
        parts: vec![MessagePart::Text {
            text: text.to_owned(),
        }],
        created_at: OffsetDateTime::now_utc(),
    }
}

fn assistant_tool_call_message(
    tool_name: &str,
    call_id: &str,
    arguments: serde_json::Value,
) -> Message {
    Message {
        participant: None,
        message_id: MessageId::new(),
        role: Role::Assistant,
        parts: vec![MessagePart::ToolCall {
            call: ToolCall {
                tool_name: tool_name.to_owned(),
                call_id: call_id.to_owned(),
                arguments,
            },
        }],
        created_at: OffsetDateTime::now_utc(),
    }
}

fn assistant_tool_result_message(
    tool_name: &str,
    call_id: &str,
    output: serde_json::Value,
) -> Message {
    Message {
        participant: None,
        message_id: MessageId::new(),
        role: Role::Assistant,
        parts: vec![MessagePart::ToolResult {
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: ToolCallId::new(call_id),
                tool_name: tool_name.to_owned(),
                is_error: false,
                output,
                duration_ms: Some(5),
            },
        }],
        created_at: OffsetDateTime::now_utc(),
    }
}

fn tool_result_message(tool_name: &str, call_id: &str, output: serde_json::Value) -> Message {
    Message {
        participant: None,
        message_id: MessageId::new(),
        role: Role::Tool,
        parts: vec![MessagePart::ToolResult {
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: ToolCallId::new(call_id),
                tool_name: tool_name.to_owned(),
                is_error: false,
                output,
                duration_ms: Some(5),
            },
        }],
        created_at: OffsetDateTime::now_utc(),
    }
}

fn lines_to_text(lines: &[ratatui::text::Line<'static>]) -> String {
    lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/operator")
}

fn assert_operator_fixture(name: &str, actual: &str) {
    let path = fixture_dir().join(name);
    if std::env::var_os("BLESS_TUI_FIXTURES").is_some() {
        fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture dir");
        fs::write(&path, actual).expect("write fixture");
        return;
    }

    let expected = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read fixture {}: {error}", path.display()));
    assert_eq!(actual, expected, "fixture mismatch: {}", path.display());
}

fn inspection_fixture_root() -> Value {
    serde_json::from_str(include_str!(
        "../../bt-protocol/tests/fixtures/inspection.json"
    ))
    .expect("inspection fixture json")
}

fn sample_health() -> HealthResponse {
    HealthResponse {
        status: "ok".to_owned(),
        protocol_version: "belltower.v1".to_owned(),
    }
}

fn sample_operator_surface_matrix() -> (
    StatusInspection,
    Vec<ConnectionModelInventory>,
    Vec<ModelBackendDescriptor>,
    bt_core::ModelRecommendationsReport,
    Vec<McpServerDescriptor>,
    Vec<McpToolDescriptor>,
) {
    let inspection = StatusInspection {
        auth_storage: "auto".to_owned(),
        default_connection: ConnectionId::new("openai"),
        connections: vec![
            ConnectionReadinessInspection {
                connection_id: ConnectionId::new("openai"),
                provider: "openai".to_owned(),
                default_model: "gpt-5.4-mini".to_owned(),
                auth_methods: Vec::new(),
                auth_state: ConnectionAuthState::Configured,
                auth_kind: Some(CredentialKind::ApiKey),
                auth_source: Some("keychain".to_owned()),
                auth_tried_sources: Vec::new(),
                support_state: ConnectionSupportState::RuntimeSupported,
                readiness_state: ConnectionReadinessState::Ready,
                probe_ready: true,
                probe_status: "ok".to_owned(),
            },
            ConnectionReadinessInspection {
                connection_id: ConnectionId::new("anthropic"),
                provider: "anthropic".to_owned(),
                default_model: "sonnet-4.6".to_owned(),
                auth_methods: Vec::new(),
                auth_state: ConnectionAuthState::Missing,
                auth_kind: None,
                auth_source: None,
                auth_tried_sources: vec!["env".to_owned(), "file".to_owned()],
                support_state: ConnectionSupportState::RuntimeSupported,
                readiness_state: ConnectionReadinessState::MissingAuth,
                probe_ready: false,
                probe_status: "login required".to_owned(),
            },
            ConnectionReadinessInspection {
                connection_id: ConnectionId::new("vertex"),
                provider: "vertex".to_owned(),
                default_model: "gemini-2.5-pro".to_owned(),
                auth_methods: Vec::new(),
                auth_state: ConnectionAuthState::Configured,
                auth_kind: Some(CredentialKind::JsonDocument),
                auth_source: Some("adc".to_owned()),
                auth_tried_sources: Vec::new(),
                support_state: ConnectionSupportState::Planned,
                readiness_state: ConnectionReadinessState::RuntimeUnsupported,
                probe_ready: false,
                probe_status: "provider planned".to_owned(),
            },
            ConnectionReadinessInspection {
                connection_id: ConnectionId::new("chatgpt"),
                provider: "openai-chatgpt".to_owned(),
                default_model: "gpt-5.4".to_owned(),
                auth_methods: Vec::new(),
                auth_state: ConnectionAuthState::Configured,
                auth_kind: Some(CredentialKind::OAuthToken),
                auth_source: Some("oauth".to_owned()),
                auth_tried_sources: vec!["keychain".to_owned()],
                support_state: ConnectionSupportState::RuntimeSupported,
                readiness_state: ConnectionReadinessState::ConfiguredModelUnavailable,
                probe_ready: false,
                probe_status: "use gpt-5.4-mini".to_owned(),
            },
        ],
    };

    let connections = vec![
        ConnectionModelInventory {
            connection_id: ConnectionId::new("openai"),
            provider: "openai".to_owned(),
            default_model: "gpt-5.4-mini".to_owned(),
            auth_methods: Vec::new(),
            auth_state: ConnectionAuthState::Configured,
            auth_source: Some("keychain".to_owned()),
            support_state: ConnectionSupportState::RuntimeSupported,
            readiness_state: ConnectionReadinessState::Ready,
            probe_ready: true,
            probe_status: "ok".to_owned(),
            discovered_source: Some("api".to_owned()),
            models: vec![
                ConnectionModelOption {
                    model_id: "gpt-5.4-mini".to_owned(),
                    source: ConnectionModelSource::Default,
                    details: None,
                },
                ConnectionModelOption {
                    model_id: "gpt-5.4".to_owned(),
                    source: ConnectionModelSource::Discovered,
                    details: None,
                },
            ],
        },
        ConnectionModelInventory {
            connection_id: ConnectionId::new("anthropic"),
            provider: "anthropic".to_owned(),
            default_model: "sonnet-4.6".to_owned(),
            auth_methods: Vec::new(),
            auth_state: ConnectionAuthState::Missing,
            auth_source: None,
            support_state: ConnectionSupportState::RuntimeSupported,
            readiness_state: ConnectionReadinessState::MissingAuth,
            probe_ready: false,
            probe_status: "login required".to_owned(),
            discovered_source: None,
            models: Vec::new(),
        },
        ConnectionModelInventory {
            connection_id: ConnectionId::new("vertex"),
            provider: "vertex".to_owned(),
            default_model: "gemini-2.5-pro".to_owned(),
            auth_methods: Vec::new(),
            auth_state: ConnectionAuthState::Configured,
            auth_source: Some("adc".to_owned()),
            support_state: ConnectionSupportState::Planned,
            readiness_state: ConnectionReadinessState::RuntimeUnsupported,
            probe_ready: false,
            probe_status: "provider planned".to_owned(),
            discovered_source: None,
            models: Vec::new(),
        },
        ConnectionModelInventory {
            connection_id: ConnectionId::new("chatgpt"),
            provider: "openai-chatgpt".to_owned(),
            default_model: "gpt-5.4".to_owned(),
            auth_methods: Vec::new(),
            auth_state: ConnectionAuthState::Configured,
            auth_source: Some("oauth".to_owned()),
            support_state: ConnectionSupportState::RuntimeSupported,
            readiness_state: ConnectionReadinessState::ConfiguredModelUnavailable,
            probe_ready: false,
            probe_status: "use gpt-5.4-mini".to_owned(),
            discovered_source: Some("api".to_owned()),
            models: vec![ConnectionModelOption {
                model_id: "gpt-5.4-mini".to_owned(),
                source: ConnectionModelSource::Discovered,
                details: None,
            }],
        },
    ];

    let backends = vec![ModelBackendDescriptor {
        kind: ModelBackendKind::Ollama,
        label: "Ollama".to_owned(),
        base_url: "http://127.0.0.1:11434/".parse().expect("ollama url"),
        status: ModelBackendStatus::Ready,
        available_models: vec!["qwen3.5:latest".to_owned(), "gpt-oss:20b".to_owned()],
    }];

    let report = bt_core::ModelRecommendationsReport {
        hardware: HardwareProfile {
            total_memory_gb: Some(64),
        },
        recommendations: vec![ModelRecommendation {
            label: "Laptop".to_owned(),
            max_memory_gb: 64,
            models: vec!["qwen3.5:latest".to_owned(), "gpt-oss:20b".to_owned()],
            fits_hardware: true,
        }],
    };

    let servers = vec![McpServerDescriptor {
        name: "docs".to_owned(),
        transport: bt_core::McpTransportKind::StreamableHttp,
        enabled: true,
        status: McpServerStatus::Degraded {
            reason: "retrying".to_owned(),
        },
    }];
    let tools = vec![McpToolDescriptor {
        server_name: "docs".to_owned(),
        tool_name: "search".to_owned(),
        qualified_name: "docs.search".to_owned(),
        description: "Search docs".to_owned(),
        parameters_schema: json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"]
        }),
    }];

    (inspection, connections, backends, report, servers, tools)
}

#[test]
fn session_error_event_prints_into_history_and_clears_task_spinner() {
    let mut app = test_app();
    app.set_task_status("Working", None);
    app.apply_stream_event(event(
        1,
        EventPayload::SessionError {
            class: bt_core::ErrorClass::Provider,
            code: "provider_error".to_owned(),
            message: "HTTP 400: unsupported reasoning_effort".to_owned(),
            retryable: false,
        },
    ));

    assert!(
        app.task_status.is_none(),
        "task spinner must clear when the session errors"
    );

    let mut committed = String::new();
    for _ in 0..4 {
        app.run_stream_commit_tick();
        if let Some(lines) = app.take_new_history_lines() {
            committed.push_str(&lines_to_text(&lines));
            committed.push('\n');
        }
    }
    assert!(
        committed.contains("unsupported reasoning_effort"),
        "session error text must land in visible history, got: {committed:?}"
    );
}

#[test]
fn streamed_assistant_text_commits_completed_lines_and_keeps_partial_tail_live() {
    let mut app = test_app();
    app.apply_stream_event(event(
        1,
        EventPayload::CompletionRequested {
            llm_call_ordinal: 1,
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            message_count: 1,
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Hello\npartial tail".to_owned(),
            }],
        },
    ));

    app.run_stream_commit_tick();
    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("completed line should commit to history"),
    );
    assert!(committed.contains("Hello"));

    let live = lines_to_text(&app.active_view_lines(80));
    assert!(live.contains("partial tail"));
}

#[test]
fn context_maintenance_displays_activity_without_streaming_its_private_text() {
    let mut app = test_app();
    app.set_task_status("Working", Some("primary model".to_owned()));
    let ready_status = app.status.clone();

    for (index, ordinal) in [0, bt_core::post_tool_maintenance_ordinal(2)]
        .into_iter()
        .enumerate()
    {
        let seq = 1 + index as i64 * 3;
        app.apply_stream_event(event(
            seq,
            EventPayload::CompletionRequested {
                llm_call_ordinal: ordinal,
                provider: "summary-provider".to_owned(),
                model: "summarizer".to_owned(),
                message_count: 1,
            },
        ));
        app.apply_stream_event(event(
            seq + 1,
            EventPayload::CompletionChunk {
                llm_call_ordinal: Some(ordinal),
                raw_chunk_index: None,
                deltas: vec![CompletionDelta::AppendText {
                    text: "Internal summary draft.\n".to_owned(),
                }],
            },
        ));
        app.apply_stream_event(event(
            seq + 2,
            EventPayload::CompletionFinished {
                serving_provider: None,
                llm_call_ordinal: ordinal,
                provider: "summary-provider".to_owned(),
                model: "summarizer".to_owned(),
                usage: TokenUsage::unavailable(),
                cost: None,
                finish_reason: "Stop".to_owned(),
                latency_ms: 1,
            },
        ));
    }

    app.run_stream_commit_tick();
    assert!(app.take_new_history_lines().is_none());
    assert!(!lines_to_text(&app.active_view_lines(80)).contains("Internal summary draft"));
    assert_eq!(app.status, ready_status);
    assert_eq!(
        app.task_status.as_ref().unwrap().header,
        "Compacting context"
    );
    let checkpoint = serde_json::from_value(serde_json::json!({"ContextCompacted":{
        "messages_before":80, "messages_after":16, "tokens_before":17_866,"tokens_after":8_937,
        "files_read":[], "files_modified":[]
    }}))
    .unwrap();
    app.apply_stream_event(event(7, checkpoint));
    assert!(app.task_status.is_none());
}

#[test]
fn streamed_assistant_markdown_collapses_repeated_blank_lines() {
    let mut app = test_app();
    app.apply_stream_event(event(
        1,
        EventPayload::CompletionRequested {
            llm_call_ordinal: 1,
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            message_count: 1,
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "first\n\n\n\nsecond\n".to_owned(),
            }],
        },
    ));

    let mut committed_chunks = Vec::new();
    for _ in 0..4 {
        app.run_stream_commit_tick();
        if let Some(lines) = app.take_new_history_lines() {
            committed_chunks.push(lines_to_text(&lines));
        }
    }
    assert_eq!(committed_chunks.join("\n"), "first\n\nsecond");
}

#[test]
fn canonical_assistant_history_reflows_from_markdown_source() {
    let mut app = test_app();
    app.set_transcript_output_width(80);
    app.queue_scrollback_message(&assistant_message("alpha beta gamma delta"), Some(1));
    app.take_new_history_lines().expect("assistant history");

    app.set_transcript_output_width(12);
    let reset = lines_to_text(&app.compose_scrollback_reset_lines());

    assert!(reset.contains("alpha beta\ngamma delta"));
    assert!(!reset.contains("alpha beta gamma delta"));
}

#[test]
fn finalized_stream_history_consolidates_to_markdown_source_for_reset() {
    let mut app = test_app();
    app.set_transcript_output_width(80);
    app.apply_stream_event(event(
        1,
        EventPayload::CompletionRequested {
            llm_call_ordinal: 1,
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            message_count: 1,
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "alpha beta gamma delta\n".to_owned(),
            }],
        },
    ));

    app.run_stream_commit_tick();
    app.take_new_history_lines()
        .expect("streamed history should be inserted before finalization");
    app.apply_stream_event(event(
        3,
        EventPayload::CompletionFinished {
            serving_provider: None,
            llm_call_ordinal: 1,
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            usage: TokenUsage {
                reported: Some(true),
                prompt_tokens: 1,
                completion_tokens: 1,
                total_tokens: 2,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
            },
            cost: None,
            finish_reason: "stop".to_owned(),
            latency_ms: 10,
        },
    ));

    app.set_transcript_output_width(12);
    let reset = lines_to_text(&app.compose_scrollback_reset_lines());

    assert!(reset.contains("alpha beta\ngamma delta"));
    assert!(!reset.contains("alpha beta gamma delta"));
}

#[test]
fn exploration_tool_stays_live_until_assistant_text_starts() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");
    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));

    let live_before = lines_to_text(&app.active_view_lines(80));
    assert!(live_before.contains("Exploring"));
    assert!(live_before.contains("List ."));

    app.apply_stream_event(event(
        2,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(12),
            },
        },
    ));

    assert!(
        app.take_new_history_lines().is_none(),
        "completed exploration should stay in the live cell until answer text starts"
    );
    let live_after = lines_to_text(&app.active_view_lines(80));
    assert!(live_after.contains("Explored"));
    assert!(!live_after.contains("Exploring"));

    app.apply_stream_event(event(
        3,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Done.\n".to_owned(),
            }],
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("completed exploration should commit before assistant text"),
    );
    assert_eq!(committed.matches("Explored").count(), 1);
    assert!(committed.contains("List ."));
    assert!(committed.contains("─"));

    app.run_stream_commit_tick();
    let assistant = lines_to_text(
        &app.take_new_history_lines()
            .expect("assistant text should commit after the work separator"),
    );
    assert!(assistant.contains("Done."));
}

#[test]
fn canonical_tool_call_message_reconciles_live_tool_without_duplicate_history() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");
    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));

    app.apply_stream_event(event(
        2,
        EventPayload::MessageAppended {
            message: assistant_tool_call_message(
                "list",
                &call_id.to_string(),
                json!({ "path": "." }),
            ),
        },
    ));

    assert!(
        app.take_new_history_lines().is_none(),
        "canonical tool call should reconcile the live tool state instead of printing history"
    );
    let live = lines_to_text(&app.active_view_lines(80));
    assert_eq!(live.matches("Exploring").count(), 1);
    assert_eq!(live.matches("List .").count(), 1);

    app.apply_stream_event(event(
        3,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(12),
            },
        },
    ));

    assert!(
        app.take_new_history_lines().is_none(),
        "completed exploration should remain live until assistant text starts"
    );
    let live_after = lines_to_text(&app.active_view_lines(80));
    assert_eq!(live_after.matches("Explored").count(), 1);
    assert_eq!(live_after.matches("List .").count(), 1);
}

#[test]
fn canonical_tool_messages_do_not_duplicate_completed_live_tool() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");
    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: call_id.clone(),
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(12),
            },
        },
    ));

    assert!(
        app.take_new_history_lines().is_none(),
        "completed exploration should still be live"
    );

    app.apply_stream_event(event(
        3,
        EventPayload::MessageAppended {
            message: assistant_tool_call_message(
                "list",
                &call_id.to_string(),
                json!({ "path": "." }),
            ),
        },
    ));

    app.apply_stream_event(event(
        4,
        EventPayload::MessageAppended {
            message: assistant_tool_result_message(
                "list",
                &call_id.to_string(),
                json!({ "entries": ["Cargo.toml", "src"] }),
            ),
        },
    ));

    assert!(
        app.take_new_history_lines().is_none(),
        "canonical tool result should reconcile with the completed live cell"
    );
    let live = lines_to_text(&app.active_view_lines(80));
    assert_eq!(live.matches("Explored").count(), 1);
    assert_eq!(live.matches("List .").count(), 1);

    app.apply_stream_event(event(
        5,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Done.\n".to_owned(),
            }],
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("completed live tool should commit once when answer starts"),
    );
    assert_eq!(committed.matches("Explored").count(), 1);
    assert_eq!(committed.matches("List .").count(), 1);
}

#[test]
fn replayed_tool_messages_reconcile_with_live_exploration() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");
    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    let _ = app.take_new_history_lines();

    for (seq_id, message) in (2..).zip([
        assistant_tool_call_message("list", &call_id.to_string(), json!({ "path": "." })),
        assistant_tool_result_message(
            "list",
            &call_id.to_string(),
            json!({ "entries": ["Cargo.toml", "src"] }),
        ),
    ]) {
        app.apply_stream_event(event(seq_id, EventPayload::MessageAppended { message }));
    }

    assert!(
        app.take_new_history_lines().is_none(),
        "replay must not print canonical tool messages while the live cell owns them"
    );
    let live = lines_to_text(&app.active_view_lines(80));
    assert_eq!(live.matches("Explored").count(), 1);
    assert_eq!(live.matches("List .").count(), 1);

    app.apply_stream_event(event(
        4,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Done.\n".to_owned(),
            }],
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("completed live cell should commit once when assistant text starts"),
    );
    assert_eq!(committed.matches("Explored").count(), 1);
    assert_eq!(committed.matches("List .").count(), 1);
}

#[test]
fn replay_flushes_live_tool_before_assistant_text() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");
    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    let _ = app.take_new_history_lines();

    for (seq_id, message) in (2..).zip([
        assistant_tool_call_message("list", &call_id.to_string(), json!({ "path": "." })),
        assistant_tool_result_message(
            "list",
            &call_id.to_string(),
            json!({ "entries": ["Cargo.toml", "src"] }),
        ),
        assistant_message("Done."),
    ]) {
        app.apply_stream_event(event(seq_id, EventPayload::MessageAppended { message }));
    }

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("replay should flush live work before assistant text"),
    );
    let explored = committed.find("Explored").expect("exploration block");
    let separator = committed.find("─").expect("work separator");
    let assistant = committed.find("Done.").expect("assistant text");
    assert!(explored < separator);
    assert!(separator < assistant);
    assert_eq!(committed.matches("Explored").count(), 1);
    assert_eq!(committed.matches("Done.").count(), 1);
}

#[test]
fn late_canonical_tool_messages_do_not_reprint_flushed_live_history() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");

    app.apply_stream_event(event(
        1,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "summarize this project"),
        },
    ));
    let _ = app.take_new_history_lines();

    app.apply_stream_event(event(
        2,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    app.apply_stream_event(event(
        3,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: call_id.clone(),
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(12),
            },
        },
    ));
    app.apply_stream_event(event(
        4,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Done.\n".to_owned(),
            }],
        },
    ));

    let live_commit = lines_to_text(
        &app.take_new_history_lines()
            .expect("live tool history should flush before assistant text"),
    );
    assert_eq!(live_commit.matches("Explored").count(), 1);
    assert_eq!(live_commit.matches("List .").count(), 1);
    app.run_stream_commit_tick();
    let _ = app.take_new_history_lines();

    for (seq_id, message) in (5..).zip([
        assistant_tool_call_message("list", &call_id.to_string(), json!({ "path": "." })),
        assistant_tool_result_message(
            "list",
            &call_id.to_string(),
            json!({ "entries": ["Cargo.toml", "src"] }),
        ),
    ]) {
        app.apply_stream_event(event(seq_id, EventPayload::MessageAppended { message }));
    }

    assert!(
        app.take_new_history_lines().is_none(),
        "late canonical transcript entries for a flushed active tool must not duplicate history"
    );
    assert!(
        !lines_to_text(&app.active_view_lines(80)).contains("Explored"),
        "late canonical tool messages must not recreate a live tool cell"
    );
}

#[test]
fn final_work_separator_waits_until_active_cells_flush() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::ToolExecutionFinished {
            call_id,
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: ToolCallId::new("call_list"),
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(12),
            },
        },
    ));

    assert!(
        !app.emit_final_work_separator_if_needed(),
        "separator should not commit while the completed exploration cell is still live"
    );
    assert!(app.take_new_history_lines().is_none());
    assert!(lines_to_text(&app.active_view_lines(80)).contains("Explored"));
}

#[test]
fn provider_completion_keeps_pending_tool_live_until_execution_result() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_shell");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            arguments: json!({ "command": "printf tui-approval" }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::CompletionFinished {
            serving_provider: None,
            llm_call_ordinal: 1,
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            usage: TokenUsage {
                reported: Some(true),
                prompt_tokens: 1,
                completion_tokens: 1,
                total_tokens: 2,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
            },
            cost: None,
            finish_reason: "tool_calls".to_owned(),
            latency_ms: 10,
        },
    ));

    assert!(
        app.take_new_history_lines().is_none(),
        "provider completion must not commit an incomplete tool row"
    );
    assert!(
        lines_to_text(&app.active_view_lines(80)).contains("Calling shell"),
        "unresolved generic tools should remain visible in the live tool surface"
    );

    app.apply_stream_event(event(
        3,
        EventPayload::TurnFinished {
            turn_id: bt_core::TurnId::new(),
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            status: "waiting_on_approval".to_owned(),
            finish_reason: Some("tool_calls".to_owned()),
            latency_ms: 10,
        },
    ));
    assert!(
        app.take_new_history_lines().is_none(),
        "turn completion must not commit an unresolved generic tool row"
    );

    app.apply_stream_event(event(
        4,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "shell".to_owned(),
                is_error: false,
                output: json!({ "status": 0 }),
                duration_ms: Some(12),
            },
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("resolved non-exploration tool should commit once"),
    );
    assert_eq!(committed.matches("Calling shell").count(), 0);
    assert_eq!(committed.matches("Called shell").count(), 1);
}

#[test]
fn write_tool_calls_render_live_and_commit_sequentially() {
    let mut app = test_app();
    let first = ToolCallId::new("call_write_a");
    let second = ToolCallId::new("call_write_b");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: first.clone(),
            tool_name: "write".to_owned(),
            arguments: json!({ "path": "a.txt" }),
        },
    ));

    assert!(app.take_new_history_lines().is_none());
    let live_one = lines_to_text(&app.active_view_lines(80));
    assert!(live_one.contains("Calling write a.txt"));

    app.apply_stream_event(event(
        2,
        EventPayload::ToolCallRequested {
            call_id: second.clone(),
            tool_name: "write".to_owned(),
            arguments: json!({ "path": "b.txt" }),
        },
    ));

    let live_two = lines_to_text(&app.active_view_lines(80));
    assert_eq!(live_two.matches("Calling write").count(), 2);
    assert!(live_two.contains("a.txt"));
    assert!(live_two.contains("b.txt"));

    app.apply_stream_event(event(
        3,
        EventPayload::ToolExecutionFinished {
            call_id: first.clone(),
            tool_name: "write".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: first,
                tool_name: "write".to_owned(),
                is_error: false,
                output: json!({ "path": "a.txt" }),
                duration_ms: Some(5),
            },
        },
    ));

    let committed_first = lines_to_text(
        &app.take_new_history_lines()
            .expect("first completed write should commit"),
    );
    assert!(committed_first.contains("Called write a.txt"));
    assert!(!committed_first.contains("b.txt"));
    let live_after_first = lines_to_text(&app.active_view_lines(80));
    assert!(live_after_first.contains("Calling write b.txt"));
    assert!(!live_after_first.contains("a.txt"));

    app.apply_stream_event(event(
        4,
        EventPayload::ToolExecutionFinished {
            call_id: second.clone(),
            tool_name: "write".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: second,
                tool_name: "write".to_owned(),
                is_error: false,
                output: json!({ "path": "b.txt" }),
                duration_ms: Some(6),
            },
        },
    ));

    let committed_second = lines_to_text(
        &app.take_new_history_lines()
            .expect("second completed write should commit"),
    );
    assert!(committed_second.contains("Called write b.txt"));
    assert!(!committed_second.contains("a.txt"));
}

async fn stalled_host(app: &mut ChatApp) -> tokio::net::TcpListener {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    app.client = BelltowerClient::new_with_auth_token(
        format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
        "fixture-token",
    )
    .unwrap();
    app.stream_retry_at = Some(Instant::now() + Duration::from_secs(30));
    listener
}

async fn accept_read(listener: &tokio::net::TcpListener) -> (String, tokio::net::TcpStream) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut lines = BufReader::new(&mut socket).lines();
    let request = lines.next_line().await.unwrap().unwrap();
    assert!(request.starts_with("GET "), "{request}");
    while !lines.next_line().await.unwrap().unwrap().is_empty() {}
    (
        request.split_whitespace().nth(1).unwrap().to_owned(),
        socket,
    )
}

#[tokio::test]
async fn editing_during_initial_load_cannot_answer_an_unseen_question() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut app = test_app();
        let host = stalled_host(&mut app).await;
        let sid = app.session_id;
        app.load_initial_transcript();
        // Hold the chat window open until after editing.
        let mut window = None;
        for _ in 0..4 {
            let (path, mut socket) = accept_read(&host).await;
            if path.ends_with("/chat/window") {
                assert!(window.replace(socket).is_none());
            } else {
                respond_json(
                    &mut socket,
                    &json!({"sessions":[],"session_id":sid,
                    "branches":[],"connections":[],"default_connection":"local"}),
                )
                .await;
            }
        }
        app.poll_background().await.unwrap();
        app.handle_paste("keep");
        app.send_input().await.unwrap();
        app.handle_paste(" my draft");
        app.poll_background().await.unwrap();
        assert_eq!(app.composer.input, "keep my draft");
        assert!(app.event_stream.is_none());
        respond_json(
            &mut window.expect("single window"),
            &json!({"events":[],"context":[],"partial":null,"cursor":12,"older":null}),
        )
        .await;
        let (path, mut socket) = accept_read(&host).await;
        assert!(path.ends_with("/queue"));
        app.send_input().await.unwrap();
        respond_json(&mut socket, &json!({"inspection":question_queue(&app)})).await;
        while app.opening_chat() {
            app.poll_background().await.unwrap();
            tokio::task::yield_now().await;
        }
        assert_eq!(app.last_event_id, Some(12));
        assert!(app.question_panel_is_active());
        assert_eq!(app.selected_question_choice(), None);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.selected_question_choice().as_deref(), Some("a"));
        assert_eq!(
            app.handle_key(KeyEvent {
                kind: KeyEventKind::Repeat,
                ..enter
            }),
            None
        );
        assert_eq!(app.handle_key(enter), Some(ChatAction::Send));
        assert!(app.pending_send.is_none());
        assert_eq!(
            app.bottom_shell.chat_before_question.unwrap().input,
            "keep my draft"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stalled_refreshes_and_model_check_leave_the_draft_editable() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut app = test_app();
        let host = stalled_host(&mut app).await;
        app.setup.active = true;
        app.setup.local = true;
        app.last_refresh = Instant::now() - super::FALLBACK_REFRESH_INTERVAL;
        app.start_idle_refresh();
        app.poll_background().await.unwrap();
        app.handle_paste("first");
        app.send_input().await.unwrap();
        let mut held = std::collections::BTreeMap::new();
        for _ in 0..6 {
            let (path, socket) = accept_read(&host).await;
            assert!(held.insert(path, socket).is_none());
        }
        let sid = app.session_id;
        for path in [
            "sessions".to_string(),
            "connections".into(),
            format!("sessions/{sid}/branches"),
            format!("sessions/{sid}/events"),
            format!("sessions/{sid}/queue"),
            "models/connections/local".into(),
        ] {
            assert!(held.contains_key(&format!("/{path}")), "{path}");
        }
        app.start_idle_refresh();
        app.poll_background().await.unwrap();
        // A completed but unconsumed response would open setup for the original draft.
        respond_json(
            held.get_mut("/models/connections/local").unwrap(),
            &json!({"connections":[]}),
        )
        .await;
        app.handle_key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE));
        assert_eq!(app.composer.input, "first!");
        // Even undoing the edit must not revive the original Enter.
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.composer.input, "first");
        app.poll_background().await.unwrap();
        assert!(app.pending_send.is_none() && app.setup.requested.is_none());

        // A collaborator answers while a stale GET could still show the old question.
        let mut queue = question_queue(&app);
        app.apply_queue_inspection(queue.clone());
        app.handle_paste("my answer");
        let call_id = queue.pending_inputs[0].call_id.clone();
        respond_json(
            held.get_mut(&format!("/sessions/{sid}/queue")).unwrap(),
            &json!({"inspection":queue}),
        )
        .await;
        app.apply_stream_event(event(
            11,
            EventPayload::ToolExecutionFinished {
                call_id: call_id.clone(),
                tool_name: "ask".into(),
                result: ToolResultEnvelope {
                    images: vec![],
                    call_id,
                    tool_name: "ask".into(),
                    is_error: false,
                    output: json!({}),
                    duration_ms: None,
                },
            },
        ));
        app.poll_background().await.unwrap();
        let (path, mut socket) = accept_read(&host).await;
        assert_eq!(path, format!("/sessions/{sid}/queue"));
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            None
        );
        app.send_input().await.unwrap();
        assert_eq!(app.composer.input, "my answer");
        assert!(app.pending_send.is_none());
        queue.pending_inputs.clear();
        queue.runtime_state = SessionRuntimeState::Working;
        respond_json(&mut socket, &json!({"inspection":queue})).await;
        while app.question_panel_is_active() {
            app.poll_background().await.unwrap();
            tokio::task::yield_now().await;
        }
        assert_eq!(app.composer.input, "first");
        assert_eq!(app.composer.kill_buffer, "my answer");
        // Switch while metadata and fallback snapshots are still outstanding.
        app.switch_session(SessionId::new());
        app.handle_paste("other chat");
        drop(held);
        app.poll_refreshes().await;
        assert_eq!(app.composer.input, "other chat");
        assert!(app.queue_inspection.is_none() && app.pending_send.is_none());
        app.switch_session(sid);
        assert_eq!(app.composer.input, "first");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn endpoint_change_invalidates_readiness_even_with_the_same_model() {
    let mut app = test_app();
    app.setup.active = true;
    app.apply_selection(
        2,
        ConnectionId::new("local"),
        Some("model".into()),
        SessionToolMode::Extended,
    );
    app.handle_paste("keep this draft");
    let host = stalled_host(&mut app).await;
    assert!(!app.model_ready_to_send());
    let (_path, _socket) = tokio::time::timeout(Duration::from_secs(5), accept_read(&host))
        .await
        .unwrap();
    app.apply_stream_event(event(
        3,
        EventPayload::SessionSettingsUpdated {
            settings_revision_id: 3,
            connection_id: "local".into(),
            model_id: Some("model".into()),
            provider_endpoint: Some("different-provider".into()),
            tool_mode: "extended".into(),
        },
    ));
    // Late metadata from the previous selection cannot restore it.
    app.apply_selection(
        2,
        ConnectionId::new("stale"),
        None,
        SessionToolMode::Extended,
    );
    assert_eq!(app.connection_id, ConnectionId::new("local"));
    assert_eq!(app.composer.input, "keep this draft");
    assert!(app.pending_send.is_none());
    assert!(app.active_notice().unwrap().contains("settings changed"));
    // A deliberate retry must start a fresh check even while the first
    // socket remains open.
    assert!(!app.model_ready_to_send());
    let (path, _) = tokio::time::timeout(Duration::from_secs(5), accept_read(&host))
        .await
        .unwrap();
    assert_eq!(path, "/models/connections/local");
}

#[tokio::test]
async fn first_send_checks_the_selected_model_against_the_host_inventory() {
    use ConnectionModelSource::{Discovered, Fallback};
    use ConnectionReadinessState::*;

    let (_, inventories, ..) = sample_operator_surface_matrix();
    let inventory = inventories
        .into_iter()
        .find(|entry| entry.connection_id == ConnectionId::new("chatgpt"))
        .unwrap();
    let alternative = "gpt-5.4-mini";
    for (state, selected, source, ready) in [
        (ConfiguredModelUnavailable, alternative, Discovered, true),
        (ConfiguredModelUnavailable, "gpt-5.4", Discovered, false),
        (ConfiguredModelUnavailable, alternative, Fallback, false),
        (MissingAuth, alternative, Discovered, false),
        (Unreachable, alternative, Discovered, false),
        // The host can validate a default alias against a concrete model family.
        (Ready, "gpt-5.4", Discovered, true),
        (Ready, alternative, Discovered, true),
        (Ready, "missing", Discovered, false),
        (Ready, "lab-model", Discovered, true),
        (ConfiguredModelUnavailable, "lab-model", Discovered, true),
        (Ready, "lab-mod", Discovered, false),
        (Ready, "lab-model", Fallback, false),
        (MissingAuth, "lab-model", Discovered, false),
        (CatalogUnavailable, "private-model", Fallback, true),
    ] {
        let mut inventory = inventory.clone();
        inventory.readiness_state = state;
        inventory.probe_ready = state.is_ready();
        inventory.models[0].source = source.clone();
        inventory.models.push(ConnectionModelOption {
            model_id: "lab-model-20260410".into(),
            source,
            details: None,
        });
        if state == MissingAuth {
            inventory.auth_state = ConnectionAuthState::Missing;
        }
        let mut app = test_app();
        app.connection_id = inventory.connection_id.clone();
        app.connections.push(ConnectionDescriptor {
            id: inventory.connection_id.clone(),
            provider: inventory.provider.clone(),
            base_url: "https://lab.example.test/".parse().unwrap(),
            default_model: inventory.default_model.clone(),
            auth_methods: vec![],
            auth_sources: vec![],
            model_fallbacks: vec![],
            discoverable_model_selectors: vec![bt_core::ConnectionModelSelector::Prefix {
                value: "lab-model".into(),
            }],
        });
        app.connection_model = Some(selected.into());
        app.settings_revision_id = 2;
        app.setup.local = true;
        app.setup.active = true;
        app.queue_refresh_requested = false;
        let host = stalled_host(&mut app).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            app.handle_paste("first draft");
            app.send_input().await.unwrap();
            assert_eq!(app.composer.input, "first draft");
            let (path, mut socket) = accept_read(&host).await;
            assert_eq!(path, "/models/connections/chatgpt");
            // The setup response has selected the model. Its journal event can
            // arrive after the user presses Enter on the restored draft.
            app.apply_stream_event(event(
                2,
                EventPayload::SessionSettingsUpdated {
                    settings_revision_id: 2,
                    connection_id: "chatgpt".into(),
                    model_id: Some(selected.into()),
                    provider_endpoint: None,
                    tool_mode: "extended".into(),
                },
            ));
            respond_json(
                &mut socket,
                &bt_protocol::ConnectionModelsResponse {
                    connections: vec![inventory],
                },
            )
            .await;
            while app.pending_send.is_none() && app.setup.requested.is_none() {
                app.poll_background().await.unwrap();
                tokio::task::yield_now().await;
            }
            assert_eq!(app.pending_send.is_some(), ready, "{state:?} {selected}");
            if ready {
                let (mut socket, _) = host.accept().await.unwrap();
                let body: bt_protocol::SendMessageRequest = capture_request_body(&mut socket).await;
                assert!(body.message.text_parts().eq(["first draft"]));
                respond_json(
                    &mut socket,
                    &SendMessageResponse {
                        session_id: app.session_id,
                        branch_id: app.branch_id,
                        outcome: SendMessageOutcome::Dispatched,
                    },
                )
                .await;
                while app.pending_send.is_some() {
                    app.poll_send_completion().await.unwrap();
                    tokio::task::yield_now().await;
                }
                assert!(app.composer.input.is_empty());
            } else {
                assert_eq!(app.composer.input, "first draft");
            }
        })
        .await
        .unwrap();
        assert_eq!(app.setup.requested, (!ready).then_some("model"));
    }
}

#[test]
fn persisted_default_model_must_be_discoverable() {
    let mut app = test_app();
    let connection_id = ConnectionId::new("chatgpt");
    app.connection_models = vec![ConnectionModelInventory {
        connection_id: connection_id.clone(),
        provider: "openai-chatgpt".to_owned(),
        default_model: "gpt-5.4".to_owned(),
        auth_methods: Vec::new(),
        auth_state: ConnectionAuthState::Configured,
        auth_source: Some("auth store (/tmp/auth.json, literal)".to_owned()),
        support_state: ConnectionSupportState::RuntimeSupported,
        readiness_state: ConnectionReadinessState::ConfiguredModelUnavailable,
        probe_ready: false,
        probe_status: "configured model unavailable".to_owned(),
        discovered_source: Some("openai-chatgpt".to_owned()),
        models: vec![ConnectionModelOption {
            model_id: "gpt-5.4-mini".to_owned(),
            source: ConnectionModelSource::Discovered,
            details: None,
        }],
    }];

    assert!(
        app.validate_persisted_default_model(&connection_id, "gpt-5.4-mini")
            .is_ok()
    );
    assert_eq!(
        app.validate_persisted_default_model(&connection_id, "gpt-5.4")
            .expect_err("non-discoverable default should be rejected"),
        "Default model `gpt-5.4` is not discoverable for `chatgpt`; choose one of: gpt-5.4-mini"
    );
}

#[test]
fn tool_block_commits_before_later_summary_text_streams() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_readme");
    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "read".to_owned(),
            arguments: json!({ "path": "README.md" }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "read".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "read".to_owned(),
                is_error: false,
                output: json!({ "path": "README.md" }),
                duration_ms: Some(15),
            },
        },
    ));
    assert!(
        app.take_new_history_lines().is_none(),
        "completed exploration should stay live until assistant text starts"
    );

    app.apply_stream_event(event(
        3,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Here is the summary.\n".to_owned(),
            }],
        },
    ));

    let tool_lines = lines_to_text(
        &app.take_new_history_lines()
            .expect("tool block should commit before assistant text"),
    );
    assert!(tool_lines.contains("Explored"));
    assert!(tool_lines.contains("Read README.md"));
    assert!(tool_lines.contains("─"));

    app.run_stream_commit_tick();
    let summary = lines_to_text(
        &app.take_new_history_lines()
            .expect("summary text should commit after the tool block"),
    );
    assert!(summary.contains("Here is the summary."));
}

#[test]
fn canonical_assistant_message_does_not_reprint_already_streamed_text() {
    let mut app = test_app();
    app.apply_stream_event(event(
        1,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "One line.\n".to_owned(),
            }],
        },
    ));
    app.run_stream_commit_tick();
    let first = lines_to_text(
        &app.take_new_history_lines()
            .expect("streamed line should commit once"),
    );
    assert!(first.contains("One line."));

    app.apply_stream_event(event(
        2,
        EventPayload::MessageAppended {
            message: assistant_message("One line."),
        },
    ));
    assert!(app.take_new_history_lines().is_none());
}

#[test]
fn reused_tool_ids_print_once_per_completion_live_and_after_reopen() {
    for tool in ["write", "list"] {
        let mut app = test_app();
        let mut seq = 0;
        let mut emit = |payload| {
            seq += 1;
            app.apply_stream_event(event(seq, payload));
        };
        let requested = |ordinal| EventPayload::CompletionRequested {
            llm_call_ordinal: ordinal,
            provider: "test".into(),
            model: "test".into(),
            message_count: ordinal,
        };
        for (ordinal, path) in [(1, "first"), (2, "second"), (3, "replayed")] {
            emit(requested(ordinal));
            let arguments = json!({"path": path});
            let output = if tool == "write" {
                arguments.clone()
            } else {
                json!({"entries": []})
            };
            let result = tool_result_message(tool, "reused", output);
            emit(EventPayload::MessageAppended {
                message: assistant_tool_call_message(tool, "reused", arguments.clone()),
            });
            if ordinal != 3 {
                emit(EventPayload::ToolCallRequested {
                    call_id: ToolCallId::new("reused"),
                    tool_name: tool.into(),
                    arguments,
                });
                emit(EventPayload::ToolExecutionFinished {
                    call_id: ToolCallId::new("reused"),
                    tool_name: tool.into(),
                    result: result.tool_result().unwrap().clone(),
                });
                // Maintenance must not reset dedup before the canonical result.
                emit(requested(bt_core::CONTEXT_MAINTENANCE_LLM_CALL_ORDINAL));
            }
            emit(EventPayload::MessageAppended { message: result });
        }
        emit(requested(4));
        let live = lines_to_text(&app.take_new_history_lines().unwrap());
        let mut reopened = test_app();
        reopened.apply_loaded_transcript(LoadedTranscript {
            messages: app.messages,
            message_seq_ids: app.message_seq_ids,
            ..Default::default()
        });
        let snapshot = lines_to_text(&reopened.compose_scrollback_reset_lines());
        for history in [&live, &snapshot] {
            for path in ["first", "second", "replayed"] {
                if tool == "write" {
                    for prefix in ["Called write ", "write: "] {
                        assert_eq!(
                            history.matches(&format!("{prefix}{path}")).count(),
                            1,
                            "{history}"
                        );
                    }
                } else {
                    assert_eq!(history.matches(path).count(), 1, "{history}");
                }
            }
        }
    }
}

#[test]
fn tool_turn_prints_each_provider_reply_once_live_and_after_redraw() {
    let mut app = test_app();
    app.show_reasoning = true;
    let mut seq = 0;
    let mut visible = String::new();
    let mut emit = |payload| {
        seq += 1;
        app.apply_stream_event(event(seq, payload));
        app.run_stream_commit_tick();
        if let Some(lines) = app.take_new_history_lines() {
            visible.push_str(&lines_to_text(&lines));
            visible.push('\n');
        }
    };
    let intro = "I will check this folder.";
    let summary = "I found two files.\nBoth are plain text.";
    for (ordinal, text) in [(1, intro), (2, summary)] {
        emit(EventPayload::CompletionRequested {
            llm_call_ordinal: ordinal,
            provider: "test".into(),
            model: "test".into(),
            message_count: ordinal,
        });
        emit(EventPayload::CompletionChunk {
            llm_call_ordinal: Some(ordinal),
            raw_chunk_index: None,
            deltas: vec![
                CompletionDelta::AppendReasoning {
                    text: Some("Fixture progress.\n".into()),
                    summary: true,
                    redacted: false,
                    opaque_replay: None,
                },
                CompletionDelta::AppendText { text: text.into() },
            ],
        });
        emit(EventPayload::CompletionFinished {
            llm_call_ordinal: ordinal,
            provider: "test".into(),
            model: "test".into(),
            serving_provider: None,
            usage: TokenUsage::unavailable(),
            cost: None,
            finish_reason: if ordinal == 1 { "tool_calls" } else { "stop" }.into(),
            latency_ms: 1,
        });
        emit(EventPayload::MessageAppended {
            message: assistant_message(text),
        });
        if ordinal == 1 {
            let call_id = ToolCallId::new("list-files");
            emit(EventPayload::ToolCallRequested {
                call_id: call_id.clone(),
                tool_name: "list".into(),
                arguments: json!({}),
            });
            emit(EventPayload::ToolExecutionFinished {
                call_id: call_id.clone(),
                tool_name: "list".into(),
                result: ToolResultEnvelope {
                    call_id,
                    tool_name: "list".into(),
                    is_error: false,
                    images: vec![],
                    output: json!({"entries":["a.txt","b.txt"]}),
                    duration_ms: Some(1),
                },
            });
        }
    }
    emit(EventPayload::TurnFinished {
        turn_id: bt_core::TurnId::new(),
        provider: "test".into(),
        model: "test".into(),
        status: "completed".into(),
        finish_reason: Some("stop".into()),
        latency_ms: 1,
    });
    let redraw = lines_to_text(&app.compose_scrollback_reset_lines());
    for history in [&visible, &redraw] {
        for line in [
            intro,
            "List .",
            "I found two files.",
            "Both are plain text.",
        ] {
            assert_eq!(history.matches(line).count(), 1, "{line}: {history}");
        }
        assert!(history.find(intro) < history.find("List ."));
        assert!(history.find("List .") < history.find("I found two files."));
    }
}

#[test]
fn canonical_assistant_message_mismatch_commits_final_text() {
    let mut app = test_app();
    app.apply_stream_event(event(
        1,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "draft text".to_owned(),
            }],
        },
    ));
    app.run_stream_commit_tick();
    let _ = app.take_new_history_lines();

    app.apply_stream_event(event(
        2,
        EventPayload::MessageAppended {
            message: assistant_message("final canonical text"),
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("mismatched final assistant text should not be dropped"),
    );
    assert!(committed.contains("final canonical text"));
}

#[test]
fn pure_conversational_turn_does_not_emit_final_work_separator() {
    let mut app = test_app();
    app.apply_stream_event(event(
        1,
        EventPayload::CompletionRequested {
            llm_call_ordinal: 1,
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            message_count: 1,
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Hello there.\n".to_owned(),
            }],
        },
    ));
    app.run_stream_commit_tick();
    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("assistant line should commit to history"),
    );
    assert!(committed.contains("Hello there."));
    assert!(!committed.contains("─"));

    app.apply_stream_event(event(
        3,
        EventPayload::TurnFinished {
            turn_id: bt_core::TurnId::new(),
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            status: "completed".to_owned(),
            finish_reason: Some("stop".to_owned()),
            latency_ms: 10,
        },
    ));

    let trailing = app
        .take_new_history_lines()
        .map(|lines| lines_to_text(&lines));
    assert!(trailing.as_deref().is_none_or(|text| !text.contains("─")));
}

#[test]
fn tool_only_turn_emits_final_work_separator_on_completion() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(12),
            },
        },
    ));
    assert!(
        app.take_new_history_lines().is_none(),
        "completed exploration should stay live until the turn ends or answer text starts"
    );

    app.apply_stream_event(event(
        3,
        EventPayload::TurnFinished {
            turn_id: bt_core::TurnId::new(),
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            status: "completed".to_owned(),
            finish_reason: Some("tool_done".to_owned()),
            latency_ms: 12,
        },
    ));

    let trailing_lines = app
        .take_new_history_lines()
        .expect("turn completion should flush live exploration and emit separator");
    assert!(
        !trailing_lines
            .first()
            .is_some_and(|line| line.to_string().trim().is_empty()),
        "work separator should not add an empty paragraph gap before itself"
    );
    let trailing = lines_to_text(&trailing_lines);
    assert!(trailing.contains("Explored"));
    assert!(trailing.contains("List ."));
    assert!(trailing.contains("─"));
}

#[test]
fn canonical_assistant_summary_waits_for_tool_and_only_emits_unseen_suffix() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");

    app.apply_stream_event(event(
        1,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Intro line.\n".to_owned(),
            }],
        },
    ));
    app.run_stream_commit_tick();
    let intro = lines_to_text(
        &app.take_new_history_lines()
            .expect("intro line should commit once"),
    );
    assert!(intro.contains("Intro line."));

    app.apply_stream_event(event(
        2,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));

    app.apply_stream_event(event(
        3,
        EventPayload::MessageAppended {
            message: assistant_message("Intro line.\nSummary after tool."),
        },
    ));
    assert!(app.take_new_history_lines().is_none());

    app.apply_stream_event(event(
        4,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(7),
            },
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("tool block and suffix should commit after tool completion"),
    );
    assert!(committed.contains("Explored"));
    assert!(committed.contains("List ."));
    assert!(committed.contains("Summary after tool."));
    assert_eq!(committed.matches("Intro line.").count(), 0);
    assert!(committed.find("Explored").unwrap() < committed.find("Summary after tool.").unwrap());
}

#[test]
fn streamed_assistant_lines_do_not_commit_ahead_of_live_tool_cells() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_list");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));

    app.apply_stream_event(event(
        2,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Summary after tool.\n".to_owned(),
            }],
        },
    ));

    app.run_stream_commit_tick();
    assert!(
        app.take_new_history_lines().is_none(),
        "assistant text should stay live while the tool cell is unresolved"
    );
    let live = lines_to_text(&app.active_view_lines(80));
    assert!(live.contains("Exploring"));
    assert!(live.contains("List ."));
    assert!(!live.contains("Summary after tool."));

    app.apply_stream_event(event(
        3,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "src"] }),
                duration_ms: Some(7),
            },
        },
    ));

    let committed_tool = lines_to_text(
        &app.take_new_history_lines()
            .expect("completed tool block should commit first"),
    );
    assert!(committed_tool.contains("Explored"));
    assert!(committed_tool.contains("List ."));
    assert!(!committed_tool.contains("Summary after tool."));

    app.run_stream_commit_tick();
    let committed_summary = lines_to_text(
        &app.take_new_history_lines()
            .expect("assistant text should commit after the tool batch"),
    );
    assert!(committed_summary.contains("Summary after tool."));
}

#[test]
fn grouped_exploration_commits_after_all_grouped_tools_finish() {
    let mut app = test_app();
    let first = ToolCallId::new("call_list");
    let second = ToolCallId::new("call_read");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: first.clone(),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::ToolCallRequested {
            call_id: second.clone(),
            tool_name: "read".to_owned(),
            arguments: json!({ "path": "README.md" }),
        },
    ));

    app.apply_stream_event(event(
        3,
        EventPayload::ToolExecutionFinished {
            call_id: first.clone(),
            tool_name: "list".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: first,
                tool_name: "list".to_owned(),
                is_error: false,
                output: json!({ "entries": ["Cargo.toml", "README.md"] }),
                duration_ms: Some(7),
            },
        },
    ));

    assert!(
        app.take_new_history_lines().is_none(),
        "Codex-style exploration groups stay live until all grouped calls finish"
    );
    let live = lines_to_text(&app.active_view_lines(80));
    assert!(live.contains("Exploring"));
    assert!(live.contains("List ."));
    assert!(live.contains("Read README.md"));

    app.apply_stream_event(event(
        4,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Summary after tools.\n".to_owned(),
            }],
        },
    ));
    app.run_stream_commit_tick();
    assert!(
        app.take_new_history_lines().is_none(),
        "assistant text should still wait behind the unresolved later tool"
    );

    app.apply_stream_event(event(
        5,
        EventPayload::ToolExecutionFinished {
            call_id: second.clone(),
            tool_name: "read".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id: second,
                tool_name: "read".to_owned(),
                is_error: false,
                output: json!({ "path": "README.md" }),
                duration_ms: Some(9),
            },
        },
    ));

    let committed_group = lines_to_text(
        &app.take_new_history_lines()
            .expect("completed exploration group should commit before assistant text"),
    );
    assert!(committed_group.contains("Explored"));
    assert!(committed_group.contains("List ."));
    assert!(committed_group.contains("Read README.md"));

    app.run_stream_commit_tick();
    let committed_summary = lines_to_text(
        &app.take_new_history_lines()
            .expect("assistant text should commit after all live tools flush"),
    );
    assert!(committed_summary.contains("Summary after tools."));
}

#[test]
fn compose_scrollback_reset_lines_includes_banner_and_committed_history() {
    let mut app = test_app();
    app.apply_stream_event(event(
        1,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "hello"),
        },
    ));
    let reset = lines_to_text(&app.compose_scrollback_reset_lines());
    assert!(reset.contains("Belltower  v"));
    assert!(reset.contains("hello"));
}

#[test]
fn session_resume_reset_repaints_loaded_transcript_without_duplicate_append() {
    let mut app = test_app();
    app.apply_loaded_transcript(LoadedTranscript {
        messages: vec![
            Message::text(Role::User, "summarize this project"),
            assistant_message("Belltower is an agent harness."),
        ],
        message_seq_ids: vec![Some(10), Some(11)],
        last_event_id: Some(11),
        ..Default::default()
    });

    let reset = lines_to_text(&app.compose_scrollback_reset_lines());
    assert!(reset.contains("summarize this project"));
    assert!(reset.contains("Belltower is an agent harness."));
    assert_eq!(reset.matches("summarize this project").count(), 1);
    assert!(
        app.take_new_history_lines().is_none(),
        "resume reset paints committed history directly; it must not also append it"
    );
}

#[test]
fn resize_during_stream_keeps_flushed_and_pending_lines_once() {
    let mut app = test_app();
    let chunk = |seq, text: &str| {
        event(
            seq,
            EventPayload::CompletionChunk {
                llm_call_ordinal: Some(1),
                raw_chunk_index: None,
                deltas: vec![CompletionDelta::AppendText { text: text.into() }],
            },
        )
    };
    app.apply_stream_event(chunk(1, "First α\n"));
    app.run_stream_commit_tick();
    assert!(lines_to_text(&app.take_new_history_lines().unwrap()).contains("First α"));
    app.apply_stream_event(chunk(2, "Next β\n"));
    app.run_stream_commit_tick();

    for width in [35, 100] {
        app.set_terminal_width(width);
        assert!(app.pending_scrollback_reset_lines.is_none());
    }
    let pending = lines_to_text(&app.take_new_history_lines().unwrap());
    assert_eq!(pending.trim(), "Next β");
    assert!(app.take_new_history_lines().is_none());

    app.apply_stream_event(chunk(3, "Last γ\n"));
    app.run_stream_commit_tick();
    app.apply_stream_event(event(
        4,
        EventPayload::MessageAppended {
            message: assistant_message("First α\nNext β\nLast γ\n"),
        },
    ));
    let tail = lines_to_text(&app.take_new_history_lines().unwrap());
    assert_eq!(tail.trim(), "Last γ");
}

#[test]
fn terminal_resize_updates_geometry_without_replaying_committed_text() {
    let mut app = test_app();
    app.apply_stream_event(event(
        1,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "hello"),
        },
    ));
    assert!(
        app.take_new_history_lines().is_some(),
        "the original append should be pending before resize"
    );

    app.set_terminal_width(40);

    assert!(!app.pending_hard_clear);
    assert!(!app.pending_visible_clear);
    assert_eq!(app.transcript_output_width, 40);
    assert_eq!(
        app.input_view_width(),
        composer_wrap_width(40).saturating_sub(2)
    );
    assert_eq!(app.bottom_panel_view_width(), 40);
    assert!(app.pending_scrollback_reset_lines.is_none());
    assert!(app.take_new_history_lines().is_none());
}

#[test]
fn compose_scrollback_reset_lines_does_not_inject_banner_to_history_gap() {
    let mut app = test_app();
    app.queue_plain_history_text(
        "! /use chatgpt gpt-5.4 [ok]\n  Using chatgpt (gpt-5.4)",
        TranscriptEntryKind::Operator,
        None,
    );

    let lines = app
        .compose_scrollback_reset_lines()
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
    let banner_end = lines
        .iter()
        .position(|line| line.starts_with("/ menu"))
        .expect("banner help line");
    let command_start = lines
        .iter()
        .position(|line| line.starts_with("! /use chatgpt"))
        .expect("operator command line");

    assert_eq!(
        command_start,
        banner_end + 1,
        "startup reset should not add synthetic blank rows before first history entry"
    );
}

#[test]
fn inline_viewport_height_grows_when_active_cell_is_present() {
    let mut app = test_app();
    let idle_height = desired_inline_viewport_height(&mut app, 80, 30);
    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: ToolCallId::new("call_list"),
            tool_name: "list".to_owned(),
            arguments: json!({ "path": "." }),
        },
    ));
    let live_height = desired_inline_viewport_height(&mut app, 80, 30);
    assert!(live_height > idle_height);
}

#[test]
fn footer_identifies_model_connection_and_folder() {
    let mut app = test_app();
    app.connection_model = Some("science-model".into());
    let footer = lines_to_text(&render_footer_lines(&app));
    assert!(footer.contains("local · science-model · /tmp/belltower"));
    assert!(!footer.contains(&app.session_id.to_string()[..8]));
}

#[test]
fn bottom_surface_defaults_to_footer_when_no_transient_panel_is_active() {
    let app = test_app();
    let surface = render_bottom_panel(&app);
    let text = lines_to_text(&surface.lines);

    assert_eq!(surface.title, "Footer");
    assert_eq!(surface.kind, BottomSurfaceKind::Footer);
    assert!(text.contains("local"));
    assert!(text.contains("/tmp/belltower"));
}

#[test]
fn footer_keeps_provider_and_feedback_visible_while_editing() {
    let mut app = test_app();
    app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));

    app.show_notice("Draft kept.");
    let surface = render_bottom_panel(&app);
    assert_eq!(surface.kind, BottomSurfaceKind::Footer);
    let text = lines_to_text(&surface.lines);
    assert!(text.contains("local"));
    assert!(text.contains("Draft kept."));
}

#[test]
fn composer_body_height_tracks_input_without_extra_headroom() {
    let mut app = test_app();

    assert_eq!(composer_body_height(&app), 3);

    app.handle_paste("first\nsecond");
    assert_eq!(composer_body_height(&app), 4);

    app.handle_paste("\nthird");
    assert_eq!(composer_body_height(&app), 5);
}

#[test]
fn composer_wrap_width_reserves_prompt_gutter_and_right_padding() {
    assert_eq!(composer_wrap_width(10), 7);
    assert_eq!(composer_wrap_width(3), 1);
}

#[test]
fn composer_text_area_rect_leaves_top_and_bottom_padding() {
    let rect = composer_text_area_rect(ratatui::layout::Rect::new(4, 7, 20, 5));
    assert_eq!(rect.x, 4);
    assert_eq!(rect.y, 8);
    assert_eq!(rect.width, 19);
    assert_eq!(rect.height, 3);
}

#[test]
fn shell_uses_composer_padding_instead_of_an_extra_external_gap() {
    assert_eq!(shell_top_gap_height(), 0);
}

#[test]
fn committed_history_line_separator_does_not_insert_blank_row() {
    let mut app = test_app();

    app.queue_plain_history_text(
        "first",
        TranscriptEntryKind::Operator,
        Some(ScrollbackSeparator::None),
    );
    app.queue_plain_history_text(
        "second",
        TranscriptEntryKind::ToolCall,
        Some(ScrollbackSeparator::Line),
    );

    let text = lines_to_text(&app.take_new_history_lines().expect("history lines"));
    assert_eq!(text, "first\nsecond");
}

#[test]
fn committed_history_paragraph_separator_inserts_single_blank_row() {
    let mut app = test_app();

    app.queue_plain_history_text(
        "first",
        TranscriptEntryKind::Operator,
        Some(ScrollbackSeparator::None),
    );
    app.queue_plain_history_text(
        "second",
        TranscriptEntryKind::Assistant,
        Some(ScrollbackSeparator::Paragraph),
    );

    let text = lines_to_text(&app.take_new_history_lines().expect("history lines"));
    assert_eq!(text, "first\n\nsecond");
}

#[test]
fn committed_user_history_uses_composer_background() {
    let mut app = test_app();

    app.queue_scrollback_message(
        &Message::text(Role::User, "summarize this project"),
        Some(1),
    );

    let lines = app.take_new_history_lines().expect("history lines");
    assert_eq!(lines.len(), 3);
    assert!(lines[0].to_string().trim().is_empty());
    assert_eq!(lines[0].spans[0].style.bg, Some(COMPOSER_BACKGROUND));
    assert!(lines[1].to_string().starts_with("› summarize this project"));
    assert_eq!(lines[1].spans[0].style.bg, Some(COMPOSER_BACKGROUND));
    assert!(
        lines[1].spans[0]
            .style
            .add_modifier
            .contains(Modifier::BOLD)
    );
    assert!(lines[1].spans[0].style.add_modifier.contains(Modifier::DIM));
    assert!(lines[2].to_string().trim().is_empty());
    assert_eq!(lines[2].spans[0].style.bg, Some(COMPOSER_BACKGROUND));
}

#[test]
fn committed_user_history_uses_cell_padding_without_extra_paragraph_gap() {
    let mut app = test_app();
    app.queue_plain_history_text(
        "Hello! How can I help?",
        TranscriptEntryKind::Assistant,
        Some(ScrollbackSeparator::None),
    );
    app.queue_plain_history_text("summarize this project", TranscriptEntryKind::User, None);

    let lines = app.take_new_history_lines().expect("history lines");
    let text = lines_to_text(&lines);
    assert!(
        !text.contains("Hello! How can I help?\n\n"),
        "the user cell top padding should own the visual gap after assistant text"
    );
    let prompt_index = lines
        .iter()
        .position(|line| line.to_string().contains("summarize this project"))
        .expect("prompt row");
    assert!(prompt_index > 0);
    assert!(
        lines[prompt_index - 1]
            .spans
            .iter()
            .all(|span| span.style.bg == Some(COMPOSER_BACKGROUND))
    );
}

#[test]
fn committed_multiline_user_history_matches_composer_height() {
    let mut app = test_app();

    app.queue_scrollback_message(
        &Message::text(Role::User, "first line\nsecond line"),
        Some(1),
    );

    let lines = app.take_new_history_lines().expect("history lines");
    assert_eq!(lines.len(), 4);
    assert!(lines[0].to_string().trim().is_empty());
    assert!(lines[1].to_string().starts_with("› first line"));
    assert!(lines[2].to_string().starts_with("  second line"));
    assert!(lines[3].to_string().trim().is_empty());
}

#[test]
fn assistant_render_collapses_excess_blank_lines_to_single_paragraph_gap() {
    let rendered = render_message_with_options(
        &Message::text(Role::Assistant, "first\n\n\n\nsecond".to_owned()),
        false,
        TranscriptDensity::Verbose,
        80,
    );

    assert_eq!(rendered, "first\n\nsecond");
}

#[test]
fn completed_tool_block_renders_call_header_and_result() {
    let rendered = render_tool_block_entry(
        "Called",
        "list",
        "call_list",
        Some("2 entries"),
        Some(&ToolResultEnvelope {
            images: Vec::new(),
            call_id: ToolCallId::new("call_list"),
            tool_name: "list".to_owned(),
            output: json!({ "entries": ["a", "b"] }),
            is_error: false,
            duration_ms: None,
        }),
        80,
    );

    assert!(rendered.contains("• Called list 2 entries · call_list"));
    assert!(rendered.contains("└ list: 2 entries"));
}

#[test]
fn slash_surface_collapses_when_slash_is_deleted() {
    let mut app = test_app();

    app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    assert_eq!(
        render_bottom_panel(&app).kind,
        BottomSurfaceKind::CommandMenu
    );

    app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(render_bottom_panel(&app).kind, BottomSurfaceKind::Footer);
}

#[test]
fn spawn_command_args_support_connection_and_model_selection() {
    let args = parse_spawn_command_args(&[
        "--connection",
        "chatgpt",
        "--model",
        "gpt-5.4-mini",
        "--max-descendants",
        "0",
        "prove",
        "the",
        "lemma",
    ])
    .expect("spawn args");

    assert_eq!(args.objective, "prove the lemma");
    assert_eq!(args.connection_id, Some(ConnectionId::new("chatgpt")));
    assert_eq!(args.model_id.as_deref(), Some("gpt-5.4-mini"));
    assert_eq!(args.max_descendants, Some(0));
    assert!(parse_spawn_command_args(&["--max-descendants", "-1", "prove"]).is_err());
}

#[test]
fn spawn_command_args_keep_existing_objective_only_form() {
    let args = parse_spawn_command_args(&["inspect", "the", "proof"]).expect("spawn args");

    assert_eq!(args.objective, "inspect the proof");
    assert_eq!(args.max_descendants, None);
    assert_eq!(args.connection_id, None);
    assert_eq!(args.model_id, None);
}

#[test]
fn spawn_command_args_reject_missing_model_value() {
    let message = parse_spawn_command_args(&["--model"]).expect_err("missing value should fail");

    assert!(message.contains("Usage: /spawn"));
}

#[tokio::test]
async fn export_without_path_prefills_editable_path_prompt() {
    let mut app = test_app();
    app.handle_command("/export").await.unwrap();
    assert_eq!(app.composer.input, "/export jsonl ");
    let help = command_help_output(true);
    for name in bt_protocol::ExportFormat::NAMES {
        let mut app = test_app();
        app.handle_paste("/export ");
        assert!(
            app.current_command_menu_items()
                .iter()
                .any(|item| item.insert_text == name)
        );
        assert!(help.contains(name));
        app.handle_paste(name);
        app.send_input().await.unwrap();
        assert_eq!(app.composer.input, format!("/export {name} "));
        assert_eq!(app.composer.cursor, app.composer.input.len());
        assert!(
            app.active_notice()
                .is_some_and(|notice| notice.contains("export path"))
        );
        if name == "otlp" {
            assert!(
                app.current_command_menu_items()
                    .iter()
                    .any(|item| item.label == "push")
            );
        }
    }
}

#[tokio::test]
async fn export_with_path_clears_the_path_prompt_notice() {
    let mut app = test_app();
    app.prompt_export_path("jsonl");

    app.handle_command("/export jsonl output.jsonl")
        .await
        .unwrap();

    assert!(app.active_notice().is_none());
}

#[tokio::test]
async fn remote_default_uses_host_settings_without_provider_diagnostics() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let (app, listener) = submission_fixture().await;
    let host = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut lines = BufReader::new(&mut socket).lines();
        assert!(
            lines
                .next_line()
                .await
                .unwrap()
                .unwrap()
                .starts_with("GET /connections ")
        );
        while !lines.next_line().await.unwrap().unwrap().is_empty() {}
        respond_json(
            &mut socket,
            &json!({"connections": [], "default_connection": "lab"}),
        )
        .await;
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            super::resolve_new_session_model(&app.client, None, false),
            host
        )
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), (ConnectionId::new("lab"), None));
}

#[tokio::test]
async fn question_accepts_literal_paths_and_ctrl_o_preserves_the_answer() {
    for answer in ["/workspace/sample.csv", "/status", "/res", "  /help"] {
        let (mut app, listener) = submission_fixture().await;
        let queue = question_queue(&app);
        let pending = queue.pending_inputs[0].clone();
        app.apply_queue_inspection(queue);
        app.handle_paste(answer);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(render_bottom_panel(&app).kind, BottomSurfaceKind::Question);
        assert_eq!(app.composer.input, answer);

        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        let surface = render_bottom_panel(&app);
        assert_eq!(surface.kind, BottomSurfaceKind::CommandMenu);
        assert_eq!(surface.title, "Commands");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.flush_pending_escape_prefix_if_expired(
            Instant::now() + ESCAPE_PREFIX_TIMEOUT + Duration::from_millis(1),
        );
        assert_eq!(app.composer.input, answer);
        assert_eq!(render_bottom_panel(&app).kind, BottomSurfaceKind::Question);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(ChatAction::Send)
        );
        app.send_input().await.unwrap();
        let request: bt_protocol::AnswerToolRequest =
            tokio::time::timeout(Duration::from_secs(5), async {
                let (mut socket, _) = listener.accept().await.unwrap();
                capture_request_body(&mut socket).await
            })
            .await
            .unwrap();
        assert_eq!(request.call_id, pending.call_id);
        assert_eq!(request.request_seq, pending.request_seq);
        assert_eq!(request.response, json!(answer));
        app.pending_send.take().unwrap().abort();
    }
}

#[test]
fn pasted_text_is_inserted_as_multiline_composer_input() {
    let mut app = test_app();

    app.handle_paste("first line\r\nsecond line\rthird line");

    assert_eq!(app.composer.input, "first line\nsecond line\nthird line");
}

#[test]
fn approval_menu_uses_canonical_queue_inspection() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_shell");
    app.upsert_pending_tool(
        call_id.clone(),
        "shell".to_owned(),
        Some("cargo test".to_owned()),
    );
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnApproval,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: vec![PendingApprovalInspection {
            request_seq: 9,
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
            request_snapshot: None,
        }],
        pending_inputs: Vec::new(),
    });

    assert!(app.approval_menu_is_active());
    let panel = render_bottom_panel(&app);
    let text = lines_to_text(&panel.lines);
    assert!(text.contains("approval: shell"));
    assert!(text.contains("cargo test"));
    assert!(text.contains("Use ↑/↓"));
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.handle_key(enter), None);
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(
        app.handle_key(enter),
        Some(ChatAction::ApproveLastPendingOnce)
    );
    for _ in 0..3 {
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    assert_eq!(app.handle_key(enter), Some(ChatAction::DenyLastPending));
    // An old resolution must not suppress a later request with the same call ID.
    let resolution = || EventPayload::ToolApprovalResolved {
        call_id: call_id.clone(),
        tool_name: "shell".into(),
        request_fingerprint: None,
        resolution: None,
        decision: super::ApprovalDecision::Denied {
            decided_at: OffsetDateTime::UNIX_EPOCH,
            decided_by: "peer".into(),
            reason: None,
            scope: super::ApprovalScope::Once,
            source: bt_core::ApprovalDecisionSource::Human,
        },
    };
    app.apply_stream_event(event(8, resolution()));
    assert_eq!(app.handle_key(enter), Some(ChatAction::DenyLastPending));
    // Another participant resolved the displayed request. Wait for the queue.
    app.apply_stream_event(event(10, resolution()));
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.handle_key(enter), None);
    app.handle_paste("/status");
    let mut replacement = app.queue_inspection.clone().unwrap();
    replacement.pending_approvals[0].request_seq = 11;
    app.apply_queue_inspection(replacement.clone());
    app.apply_queue_inspection(replacement);
    let panel = lines_to_text(&render_bottom_panel(&app).lines);
    assert!(panel.contains("Use ↑/↓"));
    assert!(!panel.contains("› Approve"));
    assert_eq!(app.handle_key(enter), None);
    assert_eq!(app.composer.input, "/status");
    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.handle_key(enter), Some(ChatAction::DenyLastPending));
}

#[test]
fn pending_details_use_the_new_request_when_a_call_id_is_reused() {
    let messages = [
        assistant_tool_call_message("shell", "same", serde_json::json!({"command":"old"})),
        tool_result_message("shell", "same", serde_json::json!({})),
        assistant_tool_call_message("shell", "same", serde_json::json!({"command":"new"})),
    ];
    let pending = super::pending_tool_calls(&messages);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].detail.as_deref(), Some("new"));
}

#[test]
fn approval_menu_surfaces_over_draft_input_and_slash_menu() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_shell");
    app.upsert_pending_tool(
        call_id.clone(),
        "shell".to_owned(),
        Some("cargo test".to_owned()),
    );
    app.composer.input = "/status with draft".to_owned();
    app.composer.cursor = app.composer.input.len();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnApproval,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: vec![PendingApprovalInspection {
            request_seq: 9,
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
            request_snapshot: None,
        }],
        pending_inputs: Vec::new(),
    });

    let panel = render_bottom_panel(&app);
    assert_eq!(panel.kind, BottomSurfaceKind::Approval);
    assert!(lines_to_text(&panel.lines).contains("approval: shell"));

    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(app.handle_key(enter), None);
    app.handle_key(down);
    assert_eq!(
        app.handle_key(enter),
        Some(ChatAction::ApproveLastPendingOnce)
    );
    app.handle_key(down);
    assert_eq!(app.bottom_shell.prompt_selection, Some(1));
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(ChatAction::ApproveLastPendingSession)
    );
    assert_eq!(app.composer.input, "/status with draft");
}

#[tokio::test]
async fn approval_menu_resolves_while_send_is_in_flight() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_shell");
    app.upsert_pending_tool(
        call_id.clone(),
        "shell".to_owned(),
        Some("cargo test".to_owned()),
    );
    app.composer.input = "draft prompt".to_owned();
    app.composer.cursor = app.composer.input.len();
    app.pending_send = Some(tokio::spawn(async {
        std::future::pending::<std::result::Result<PendingSendCompletion, String>>().await
    }));
    app.pending_send_started_at = Some(Instant::now());
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnApproval,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: vec![PendingApprovalInspection {
            request_seq: 9,
            call_id: call_id.clone(),
            tool_name: "shell".to_owned(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
            request_snapshot: None,
        }],
        pending_inputs: Vec::new(),
    });

    assert!(app.has_pending_request());
    assert!(app.approval_menu_is_active());
    assert_eq!(render_bottom_panel(&app).kind, BottomSurfaceKind::Approval);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.handle_key(enter), None);
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.bottom_shell.prompt_selection, Some(0));
    app.handle_paste(" edited");
    assert_eq!(app.handle_key(enter), None);
    assert_eq!(app.composer.input, "draft prompt edited");
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(
        app.handle_key(enter),
        Some(ChatAction::ApproveLastPendingOnce)
    );

    app.start_resolve_last_pending(true, bt_core::ApprovalScope::Once, None)
        .await
        .expect("approval should dispatch while a send is in flight");
    assert!(app.pending_approval.is_some());
    app.handle_paste(" again");
    app.pending_approval.take().unwrap().abort();
    // Before the queue refreshes the previous prompt is visible again.
    assert!(app.approval_menu_is_active());
    assert_eq!(app.handle_key(enter), None);
    assert_eq!(app.composer.input, "draft prompt edited again");
    if let Some(handle) = app.pending_send.take() {
        handle.abort();
    }
}

#[test]
fn question_panel_uses_canonical_queue_inspection() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: vec![PendingInputInspection {
            request_seq: 10,
            call_id: ToolCallId::new("call_ask"),
            prompt: "Pick a mode".to_owned(),
            choices: vec!["fast".to_owned(), "safe".to_owned()],
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
        }],
    });

    assert!(app.question_panel_is_active());
    let panel = render_bottom_panel(&app);
    let text = lines_to_text(&panel.lines);
    assert_eq!(panel.kind, BottomSurfaceKind::Question);
    assert!(text.contains("Use ↑/↓"));
    assert!(text.contains("Pick a mode"));
    assert!(!text.contains("› 1.  fast"));
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let text = lines_to_text(&render_bottom_panel(&app).lines);
    assert!(text.contains("› 1.  fast"));
    assert!(text.contains("2.  safe"));
    assert!(text.contains("enter to submit answer"));
}

#[test]
fn question_panel_stays_active_while_answer_is_typed() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnInput,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: vec![PendingInputInspection {
            request_seq: 10,
            call_id: ToolCallId::new("call_ask"),
            prompt: "Where is the calendar?".to_owned(),
            choices: Vec::new(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
        }],
    });

    for ch in "default location".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }

    let panel = render_bottom_panel(&app);
    let text = lines_to_text(&panel.lines);
    assert_eq!(panel.kind, BottomSurfaceKind::Question);
    assert!(text.contains("Where is the calendar?"));
    assert!(text.contains("› default location"));
}

#[test]
fn question_panel_owns_bottom_surface_without_duplicate_waiting_status() {
    let mut app = test_app();
    app.set_task_status("Waiting on input", Some("ask call_ask".to_owned()));
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnInput,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: vec![PendingInputInspection {
            request_seq: 10,
            call_id: ToolCallId::new("call_ask"),
            prompt: "Where is the calendar?".to_owned(),
            choices: Vec::new(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
        }],
    });

    assert!(shell_aux_lines(&app, 80).is_empty());
    assert_eq!(render_bottom_panel(&app).kind, BottomSurfaceKind::Question);
}

#[test]
fn question_choice_selection_uses_arrow_keys() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnInput,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: vec![PendingInputInspection {
            request_seq: 10,
            call_id: ToolCallId::new("call_ask"),
            prompt: "Pick a mode".to_owned(),
            choices: vec!["fast".to_owned(), "safe".to_owned()],
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
        }],
    });

    let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
    app.handle_key(down);
    assert_eq!(app.selected_question_choice().as_deref(), Some("fast"));
    app.handle_key(down);

    let panel = render_bottom_panel(&app);
    let text = lines_to_text(&panel.lines);
    assert!(text.contains("  1.  fast"));
    assert!(text.contains("› 2.  safe"));
}

pub(super) fn question_queue(app: &ChatApp) -> SessionQueueInspection {
    SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnInput,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: vec![PendingInputInspection {
            request_seq: 10,
            call_id: ToolCallId::new("repeated"),
            prompt: "Choose".into(),
            choices: vec!["a".into(), "b".into()],
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
        }],
    }
}

#[tokio::test]
async fn question_drafts_stay_with_the_displayed_prompt() {
    let mut app = test_app();
    app.handle_paste("original chat draft");
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(app.bottom_shell.menu_draft.is_some());
    let mut queue = question_queue(&app);
    app.apply_queue_inspection(queue.clone());
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.flush_pending_escape_prefix_if_expired(
        Instant::now() + ESCAPE_PREFIX_TIMEOUT + Duration::from_millis(1),
    );
    app.send_input().await.unwrap();
    assert!(app.pending_send.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_paste("my answer");
    app.apply_queue_inspection(queue.clone());
    assert_eq!(app.composer.input, "my answer");
    assert_eq!(app.bottom_shell.prompt_selection, Some(1));
    queue.pending_inputs[0].request_seq += 1;
    app.apply_queue_inspection(queue.clone());
    assert!(app.selected_question_choice().is_none());
    app.send_input().await.unwrap();
    assert!(app.pending_send.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.selected_question_choice().as_deref(), Some("a"));
    assert!(app.composer.input.is_empty());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert_eq!(app.composer.input, "my answer");
    app.reset_transcript_view_state();
    assert_eq!(app.composer.input, "original chat draft");
    assert_eq!(app.composer.kill_buffer, "my answer");
}

#[test]
fn question_panel_wraps_long_prompts_inside_bottom_surface() {
    let mut app = test_app();
    app.set_bottom_panel_view_width(24);
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: vec![PendingInputInspection {
            request_seq: 10,
            call_id: ToolCallId::new("call_ask"),
            prompt: "Tell me which calendar file I should inspect and include the full path."
                .to_owned(),
            choices: Vec::new(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
        }],
    });

    let panel = render_bottom_panel(&app);
    let text = lines_to_text(&panel.lines);

    assert_eq!(panel.kind, BottomSurfaceKind::Question);
    assert!(panel.lines.len() > 3);
    assert!(text.contains("Tell me which"));
    assert!(text.contains("Type your answer"));
    assert!(text.contains("enter to submit"));

    app.set_bottom_panel_view_width(19);
    app.set_input_view_width(composer_wrap_width(19));
    app.handle_paste("first\nsecond\nlast");
    let panel = render_bottom_panel(&app);
    let scroll = panel.scroll_offset(19, 3);
    let mut frame = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 19, 3));
    use ratatui::text::Text;
    use ratatui::widgets::{Paragraph, Widget, Wrap};
    Paragraph::new(Text::from(panel.lines))
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0))
        .render(frame.area, &mut frame);
    let last: String = (0..19).map(|x| frame[(x, 2)].symbol()).collect();
    assert!(last.contains("last"), "{last}");
}

#[test]
fn ask_tool_request_does_not_render_live_tool_cell() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_ask");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id,
            tool_name: "ask".to_owned(),
            arguments: json!({ "question": "Pick a mode" }),
        },
    ));

    let live = lines_to_text(&app.active_view_lines(80));
    assert!(!live.contains("Calling ask"));
    assert!(!live.contains("Called ask"));
    let task_status = app.task_status.as_ref().expect("task status");
    assert_eq!(task_status.header, "Waiting on input");
    assert_eq!(task_status.detail.as_deref(), Some("ask call_ask"));
    assert!(app.active_notice().is_none());
}

#[test]
fn canonical_ask_message_stays_transient_until_answered() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_ask");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "ask".to_owned(),
            arguments: json!({ "question": "Pick a mode" }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::MessageAppended {
            message: assistant_tool_call_message(
                "ask",
                &call_id.to_string(),
                json!({ "question": "Pick a mode" }),
            ),
        },
    ));

    assert!(app.take_new_history_lines().is_none());
}

#[test]
fn ask_tool_result_does_not_commit_tool_block() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_ask");

    app.apply_stream_event(event(
        1,
        EventPayload::ToolCallRequested {
            call_id: call_id.clone(),
            tool_name: "ask".to_owned(),
            arguments: json!({ "question": "Pick a mode" }),
        },
    ));
    app.apply_stream_event(event(
        2,
        EventPayload::ToolExecutionFinished {
            call_id: call_id.clone(),
            tool_name: "ask".to_owned(),
            result: ToolResultEnvelope {
                images: Vec::new(),
                call_id,
                tool_name: "ask".to_owned(),
                is_error: false,
                output: json!({ "response": "safe" }),
                duration_ms: Some(5),
            },
        },
    ));

    assert!(app.take_new_history_lines().is_none());
    let live = lines_to_text(&app.active_view_lines(80));
    assert!(!live.contains("Calling ask"));
    assert!(!live.contains("Called ask"));
}

#[test]
fn canonical_ask_result_commits_completed_history_cell() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_ask");

    app.apply_stream_event(event(
        1,
        EventPayload::MessageAppended {
            message: assistant_tool_call_message(
                "ask",
                &call_id.to_string(),
                json!({ "question": "Pick a mode" }),
            ),
        },
    ));

    app.apply_stream_event(event(
        2,
        EventPayload::MessageAppended {
            message: assistant_tool_result_message(
                "ask",
                &call_id.to_string(),
                json!({ "response": "safe" }),
            ),
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("canonical ask answer should commit to history"),
    );
    assert!(committed.contains("Questions 1/1 answered"));
    assert!(committed.contains("Pick a mode"));
    assert!(committed.contains("answer: safe"));
    assert!(!committed.contains("Question:"));
    assert!(!committed.contains("Answer:"));
    assert!(!committed.contains("Calling ask"));
    assert!(!committed.contains("Called ask"));
}

#[test]
fn tool_role_ask_result_commits_completed_history_cell() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_ask");

    app.apply_stream_event(event(
        1,
        EventPayload::MessageAppended {
            message: assistant_tool_call_message(
                "ask",
                &call_id.to_string(),
                json!({ "question": "Pick a mode" }),
            ),
        },
    ));

    app.apply_stream_event(event(
        2,
        EventPayload::MessageAppended {
            message: tool_result_message("ask", &call_id.to_string(), json!({ "response": "Yes" })),
        },
    ));

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("tool-role ask answer should commit to history"),
    );
    assert!(committed.contains("Questions 1/1 answered"));
    assert!(committed.contains("Pick a mode"));
    assert!(committed.contains("answer: Yes"));
    assert!(!committed.contains("└ Yes"));
    assert!(!committed.contains("Question:"));
    assert!(!committed.contains("Answer:"));
    assert!(!committed.contains("Calling ask"));
    assert!(!committed.contains("Called ask"));
}

#[test]
fn footer_shows_canonical_queue_summary() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: true,
        pending_steer_count: 1,
        queued_messages: vec![bt_core::QueuedMessageInspection {
            branch_id: app.branch_id,
            enqueued_at: OffsetDateTime::UNIX_EPOCH,
            message: Message::text(Role::User, "queued follow-up"),
            settings_revision_id: default_settings_revision_id(),
        }],
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });

    let footer = lines_to_text(&render_footer_lines(&app));
    assert!(footer.contains("1 queued · 1 steering · Stopping turn…"));
    assert!(!footer.contains("awaiting approval"));
}

#[test]
fn shell_aux_lines_show_working_status_and_queued_follow_ups() {
    let mut app = test_app();
    app.active_turn.live = true;
    app.active_turn.started_at = Some(Instant::now());
    app.set_task_status("Working", Some("openai (gpt-5.4-mini)".to_owned()));
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: vec![bt_core::QueuedMessageInspection {
            branch_id: app.branch_id,
            enqueued_at: OffsetDateTime::UNIX_EPOCH,
            message: Message::text(Role::User, "summarize this project"),
            settings_revision_id: default_settings_revision_id(),
        }],
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });

    let text = lines_to_text(&shell_aux_lines(&app, 80));

    assert!(text.contains("• Working"));
    assert!(text.contains("└ openai (gpt-5.4-mini)"));
    assert!(text.contains("• Queued follow-up messages"));
    assert!(text.contains("summarize this project"));
}

#[test]
fn shell_aux_lines_remain_visible_while_slash_menu_is_open() {
    let mut app = test_app();
    app.active_turn.live = true;
    app.active_turn.started_at = Some(Instant::now());
    app.set_task_status("Working", Some("openai (gpt-5.4-mini)".to_owned()));
    app.composer.input = "/".to_owned();
    app.composer.cursor = app.composer.input.len();

    assert!(app.should_show_command_menu());
    let text = lines_to_text(&shell_aux_lines(&app, 80));

    assert!(text.contains("• Working"));
    assert!(text.contains("└ openai (gpt-5.4-mini)"));
}

#[test]
fn shell_aux_lines_prefer_task_status_over_generic_status_string() {
    let mut app = test_app();
    app.active_turn.live = true;
    app.active_turn.started_at = Some(Instant::now());
    app.status = "Ready. 3 messages loaded.".to_owned();
    app.set_task_status("Waiting on approval", Some("shell call_123".to_owned()));

    let text = lines_to_text(&shell_aux_lines(&app, 80));

    assert!(text.contains("• Waiting on approval"));
    assert!(text.contains("└ shell call_123"));
    assert!(!text.contains("Ready. 3 messages loaded."));
}

#[test]
fn shell_aux_lines_fall_back_to_runtime_state_without_task_status() {
    let mut app = test_app();
    app.active_turn.live = true;
    app.active_turn.started_at = Some(Instant::now());
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnApproval,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });

    let text = lines_to_text(&shell_aux_lines(&app, 80));

    assert!(text.contains("• Waiting on approval"));
}

#[test]
fn completion_requested_updates_task_status_without_overwriting_stable_status() {
    let mut app = test_app();
    app.status = "Ready. 3 messages loaded.".to_owned();

    app.apply_stream_event(event(
        1,
        EventPayload::CompletionRequested {
            llm_call_ordinal: 1,
            provider: "openai".to_owned(),
            model: "gpt-5.4-mini".to_owned(),
            message_count: 1,
        },
    ));

    let task_status = app.task_status.as_ref().expect("task status");
    assert_eq!(task_status.header, "Working");
    assert_eq!(task_status.detail.as_deref(), Some("openai (gpt-5.4-mini)"));
    assert_eq!(app.status, "Ready. 3 messages loaded.");
}

#[test]
fn provider_wait_is_visible_until_the_next_attempt() {
    let mut app = test_app();
    let chunk = |seq| {
        event(
            seq,
            EventPayload::CompletionChunk {
                llm_call_ordinal: Some(1),
                deltas: vec![],
                raw_chunk_index: None,
            },
        )
    };
    let until = (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64 + 32000;
    app.apply_stream_event(
        chunk(1).with_attribute(bt_core::PROVIDER_RETRY_ATTRIBUTE, until.into()),
    );
    assert!(lines_to_text(&shell_aux_lines(&app, 100)).contains("Provider busy · retrying in"));
    app.apply_stream_event(
        chunk(2)
            .with_attribute(bt_core::PROVIDER_RETRY_ATTRIBUTE, until.into())
            .with_attribute(
                bt_core::PROVIDER_RETRY_REASON_ATTRIBUTE,
                "provider_credit_wait".into(),
            ),
    );
    assert!(
        lines_to_text(&shell_aux_lines(&app, 100))
            .contains("Waiting for credits to settle · retrying in")
    );
    app.apply_stream_event(chunk(3));
    assert_eq!(app.task_status.as_ref().unwrap().header, "Working");
}

#[test]
fn tool_approval_requested_updates_task_status_without_overwriting_stable_status() {
    let mut app = test_app();
    app.status = "Ready. 3 messages loaded.".to_owned();

    app.apply_stream_event(event(
        1,
        EventPayload::ToolApprovalRequested {
            tool_name: "shell".to_owned(),
            call_id: ToolCallId::new("call_123"),
            snapshot: None,
        },
    ));

    let task_status = app.task_status.as_ref().expect("task status");
    assert_eq!(task_status.header, "Waiting on approval");
    assert_eq!(task_status.detail.as_deref(), Some("shell call_123"));
    assert_eq!(app.status, "Ready. 3 messages loaded.");
}

#[test]
fn rebuilt_history_collapses_ask_exchange_into_completed_entry() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_ask");

    app.messages.push(assistant_tool_call_message(
        "ask",
        &call_id.to_string(),
        json!({ "question": "Pick a mode" }),
    ));
    app.message_seq_ids.push(Some(1));
    app.messages.push(tool_result_message(
        "ask",
        &call_id.to_string(),
        json!({ "response": "safe" }),
    ));
    app.message_seq_ids.push(Some(2));

    app.rebuild_committed_history_from_transcript();

    let committed = lines_to_text(
        &app.take_new_history_lines()
            .expect("rebuilt ask exchange should render in history"),
    );
    assert!(committed.contains("Questions 1/1 answered"));
    assert!(committed.contains("Pick a mode"));
    assert!(committed.contains("answer: safe"));
    assert!(!committed.contains("Question:"));
    assert!(!committed.contains("Answer:"));
}

#[test]
fn active_view_lines_exclude_shell_status_and_queue_preview() {
    let mut app = test_app();
    app.pending_send_started_at = Some(Instant::now());
    app.active_turn.live = true;
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: vec![bt_core::QueuedMessageInspection {
            branch_id: app.branch_id,
            enqueued_at: OffsetDateTime::UNIX_EPOCH,
            message: Message::text(Role::User, "summarize this project"),
            settings_revision_id: default_settings_revision_id(),
        }],
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });

    let text = lines_to_text(&app.active_view_lines(80));

    assert!(!text.contains("• Working"));
    assert!(!text.contains("• Queued follow-up messages"));
    assert!(!text.contains("summarize this project"));
}

#[test]
fn turn_busy_uses_canonical_runtime_state() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });

    assert!(app.turn_is_busy());
    assert!(app.active_turn_is_live());
}

#[test]
fn terminal_turn_event_requests_refresh_without_rewriting_queue_projection() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });
    app.queue_refresh_requested = false;

    app.apply_stream_event(event(
        1,
        EventPayload::TurnFinished {
            turn_id: bt_core::TurnId::new(),
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            status: "completed".to_owned(),
            finish_reason: Some("stop".to_owned()),
            latency_ms: 10,
        },
    ));

    assert!(app.turn_is_busy());
    assert_eq!(
        app.queue_inspection
            .as_ref()
            .map(|inspection| inspection.runtime_state),
        Some(SessionRuntimeState::Working)
    );
    assert!(app.queue_refresh_requested);
    assert!(app.last_queue_refresh.elapsed() >= QUEUE_REFRESH_INTERVAL);
}

#[test]
fn nonterminal_turn_event_preserves_waiting_runtime_projection() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnApproval,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });
    app.queue_refresh_requested = false;

    app.apply_stream_event(event(
        1,
        EventPayload::TurnFinished {
            turn_id: bt_core::TurnId::new(),
            provider: "openai".to_owned(),
            model: "o4-mini".to_owned(),
            status: "awaiting_approval".to_owned(),
            finish_reason: Some("tool_calls".to_owned()),
            latency_ms: 10,
        },
    ));

    assert!(app.turn_is_busy());
    assert_eq!(
        app.queue_inspection
            .as_ref()
            .map(|inspection| inspection.runtime_state),
        Some(SessionRuntimeState::WaitingOnApproval)
    );
    assert!(app.queue_refresh_requested);
}

#[test]
fn ctrl_c_targets_streamed_turn_before_queue_refresh_then_quits_when_idle() {
    let mut app = test_app();
    let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let turn_id = bt_core::TurnId::new();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Idle,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: vec![],
        pending_approvals: vec![],
        pending_inputs: vec![],
    });
    let message = Message::text(Role::User, "start");
    app.active_turn.pending_user_message_id = Some(message.message_id);
    assert_eq!(app.handle_key(key), Some(ChatAction::Cancel));
    app.cancel_active_turn(None);
    assert!(
        app.active_notice()
            .unwrap()
            .contains("Waiting for the turn")
    );
    assert!(!app.should_quit);

    app.apply_stream_event(
        event(1, EventPayload::MessageAppended { message }).with_turn_id(turn_id),
    );
    assert_eq!(app.active_turn.turn_id, Some(turn_id));
    assert_eq!(app.handle_key(key), Some(ChatAction::Cancel));
    assert!(!app.should_quit);
    app.apply_stream_event(event(
        2,
        EventPayload::TurnStarted {
            turn_id,
            provider: "fixture".into(),
            model: "fixture".into(),
            message_count: 1,
            settings_revision_id: default_settings_revision_id(),
            source: Default::default(),
            resumed_from_call_id: None,
        },
    ));
    assert_eq!(app.active_turn.turn_id, Some(turn_id));
    assert_eq!(app.handle_key(key), Some(ChatAction::Cancel));
    assert!(!app.should_quit);
    app.apply_stream_event(event(
        3,
        EventPayload::TurnFinished {
            turn_id,
            provider: "fixture".into(),
            model: "fixture".into(),
            status: "cancelled".into(),
            finish_reason: Some("Cancelled".into()),
            latency_ms: 0,
        },
    ));
    app.handle_key(key);
    assert!(app.should_quit);
}

#[test]
fn session_cancel_releases_an_optimistic_message_without_a_turn() {
    let mut app = test_app();
    app.active_turn.pending_user_message_id = Some(bt_core::MessageId::new());
    assert!(app.turn_is_busy());
    app.apply_stream_event(event(
        1,
        EventPayload::SessionCancelled {
            reason: "cancelled by another participant".into(),
        },
    ));
    assert!(!app.turn_is_busy());
    assert!(!app.active_turn_is_live());
}

#[test]
fn ctrl_c_cancels_when_runtime_reports_active_turn() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });

    let action = app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(action, Some(ChatAction::Cancel));
    assert!(!app.should_quit);
}

#[test]
fn ctrl_j_inserts_newline_via_composer_binding_table() {
    let mut app = test_app();

    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
    app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));

    assert_eq!(app.composer.input, "a\nb");
}

#[test]
fn arrow_keys_move_within_multiline_composer_before_history_browse() {
    let mut app = test_app();
    app.handle_paste("one\ntwo\nsix");
    assert_eq!(app.composer.cursor, "one\ntwo\nsix".len());

    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, "one\ntwo".len());
    assert_eq!(app.composer.history_browse_index, None);

    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, "one".len());
    assert_eq!(app.composer.history_browse_index, None);

    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, "one\ntwo".len());
    assert_eq!(app.composer.history_browse_index, None);
}

#[test]
fn arrow_keys_move_across_wrapped_composer_rows_before_history_browse() {
    let mut app = test_app();
    app.set_input_view_width(6);
    app.handle_paste("abcdefghi");
    app.composer.cursor = 3;

    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, 7);
    assert_eq!(app.composer.history_browse_index, None);

    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, "abcdefghi".len());
    assert_eq!(app.composer.history_browse_index, None);

    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, 7);
    assert_eq!(app.composer.history_browse_index, None);
}

#[test]
fn ctrl_k_kills_text_after_cursor() {
    let mut app = test_app();
    app.handle_paste("alpha beta gamma");
    app.move_input_cursor_start();
    app.move_input_cursor_word_right();
    app.move_input_cursor_right();

    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));

    assert_eq!(app.composer.input, "alpha ");
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert_eq!(app.composer.input, "alpha beta gamma");
}

#[test]
fn ctrl_u_kills_to_line_start_and_yanks_it_back() {
    let mut app = test_app();
    app.handle_paste("alpha beta gamma");
    app.move_input_cursor_end();

    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));

    assert!(app.composer.input.is_empty());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert_eq!(app.composer.input, "alpha beta gamma");
}

#[test]
fn ctrl_w_kills_previous_word_and_yanks_it_back() {
    let mut app = test_app();
    app.handle_paste("alpha beta gamma");
    app.move_input_cursor_end();

    app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));

    assert_eq!(app.composer.input, "alpha beta ");
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert_eq!(app.composer.input, "alpha beta gamma");
}

#[test]
fn kill_buffer_survives_composer_clear() {
    let mut app = test_app();
    app.handle_paste("alpha beta");
    app.move_input_cursor_end();
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));

    // Models the composer reset path used after slash-command dispatch.
    app.composer.input.clear();
    app.composer.cursor = 0;
    app.clear_input_history_browse();

    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert_eq!(app.composer.input, "alpha beta");
}

fn draft_session_record(session_id: SessionId) -> SessionRecord {
    let now = OffsetDateTime::now_utc();
    SessionRecord {
        session_id,
        project_root: "/tmp/belltower".into(),
        connection_id: ConnectionId::new("local"),
        provider_endpoint: None,
        model_id: None,
        tool_mode: SessionToolMode::Extended,
        settings_revision_id: default_settings_revision_id(),
        created_at: now,
        updated_at: now,
        status: SessionStatus::Active,
        display_name: None,
        objective: None,
        parent_session_id: None,
        parent_branch_id: None,
        parent_turn_id: None,
    }
}

#[test]
fn session_switch_restores_the_draft_instead_of_the_history_preview() {
    let mut app = test_app();
    let first = app.session_id;
    let second = SessionId::new();
    let kill = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
    let yank = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    app.handle_paste("discarded in first chat");
    app.handle_key(kill);
    app.handle_paste("first draft α");
    app.move_input_cursor_left();
    let first_cursor = app.composer.cursor;
    app.messages.push(Message::text(Role::User, "Already sent"));
    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.composer.input, "Already sent");

    app.switch_session(second);
    app.handle_key(yank);
    assert!(app.composer.input.is_empty());
    app.handle_paste("second\nmultiline draft");

    app.switch_session(first);
    assert_eq!(app.composer.input, "first draft α");
    assert_eq!(app.composer.cursor, first_cursor);
    assert!(app.composer.history_browse_index.is_none());
    assert!(!app.session_drafts.contains_key(&first));

    app.switch_session(second);
    assert_eq!(app.composer.input, "second\nmultiline draft");
    assert!(!app.session_drafts.contains_key(&second));
}

#[test]
fn draft_only_sessions_survive_metadata_refresh_without_duplicate_entries() {
    let mut app = test_app();
    let first = draft_session_record(app.session_id);
    let second = draft_session_record(SessionId::new());
    app.sessions.push(first.clone());
    app.update_session_list(Vec::new());
    assert_eq!(app.sessions.len(), 1, "keep active eventless session");
    app.handle_paste("unsent first draft");
    app.switch_session(second.session_id);
    app.update_session_list(vec![second.clone()]);
    assert_eq!(app.sessions.len(), 2, "keep draft-only session");

    app.update_session_list(vec![first, second]);
    assert_eq!(
        app.sessions.len(),
        2,
        "use the server record once it appears"
    );
}

#[tokio::test]
async fn failed_session_load_keeps_the_current_draft_and_edits() {
    let mut app = test_app();
    let original = app.session_id;
    app.last_event_id = Some(1);
    let (_sender, receiver) = tokio::sync::mpsc::channel(1);
    app.event_stream = Some(super::ChatStream {
        task: tokio::spawn(std::future::pending()),
        events: receiver,
    });
    app.handle_paste("draft before");

    app.start_resume_session(draft_session_record(SessionId::new()), None)
        .await
        .expect("start resume");
    assert_eq!(app.composer.input, "draft before");
    app.handle_paste(" and during the switch");

    app.pending_session_load
        .take()
        .expect("pending resume")
        .abort();
    app.pending_session_load = Some(tokio::spawn(async {
        Err("fixture load failed".to_owned())
    }));
    while !app.pending_session_load.as_ref().unwrap().is_finished() {
        tokio::task::yield_now().await;
    }
    app.poll_background().await.expect("poll failed load");

    assert_eq!(app.session_id, original);
    assert_eq!(app.composer.input, "draft before and during the switch");
    assert!(app.session_drafts.is_empty());
    assert!(
        app.operator_commands
            .last()
            .unwrap()
            .output
            .contains("session switch failed: fixture load failed")
    );
    app.stop_event_stream();
}

#[test]
fn command_menu_scroll_advances_without_recentering() {
    let mut app = test_app();
    app.handle_paste("/");
    let visible_rows = crate::bottom_pane::command_menu_visible_row_count();
    let items_len = app.current_command_menu_items().len();
    assert!(items_len > visible_rows + 1);
    assert_eq!(app.bottom_shell.command_menu_selection, 0);
    assert_eq!(app.bottom_shell.command_menu_scroll_top, 0);

    for expected_selection in 1..=visible_rows {
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.bottom_shell.command_menu_selection, expected_selection);
    }

    assert_eq!(app.bottom_shell.command_menu_scroll_top, 1);
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.bottom_shell.command_menu_selection, visible_rows + 1);
    assert_eq!(app.bottom_shell.command_menu_scroll_top, 2);
}

#[test]
fn composer_moves_deletes_and_wraps_whole_graphemes() {
    let mut app = test_app();
    let accent = "e\u{301}";
    let scientist = "👩🏽‍🔬";
    let draft = format!("{accent}{scientist}x");
    app.handle_paste(&draft);
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(key(KeyCode::Left));
    assert_eq!(app.composer.cursor, draft.len() - 1);
    app.handle_key(key(KeyCode::Left));
    assert_eq!(app.composer.cursor, accent.len());
    app.handle_key(key(KeyCode::Left));
    assert_eq!(app.composer.cursor, 0);
    app.handle_key(key(KeyCode::Right));
    assert_eq!(app.composer.cursor, accent.len());
    app.handle_key(key(KeyCode::Delete));
    assert_eq!(app.composer.input, format!("{accent}x"));
    app.handle_key(key(KeyCode::Backspace));
    assert_eq!(app.composer.input, "x");
    assert_eq!(crate::display_width(&draft), 4);
    assert_eq!(
        crate::text_utils::wrap_composer_input(&draft, 2),
        [accent, scientist, "x"]
    );
}

#[test]
fn vertical_motion_and_joiner_insertion_never_leave_a_partial_emoji() {
    let mut app = test_app();
    app.handle_paste("a\ne\u{301}👩🔬");
    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    app.handle_paste("\u{200d}");
    assert_eq!(app.composer.cursor, app.composer.input.len());
    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, 1);
    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.composer.cursor, "a\ne\u{301}".len());
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(app.composer.input, "a\ne\u{301}");
}

#[test]
fn alt_left_and_right_move_by_word() {
    let mut app = test_app();
    app.handle_paste("alpha beta gamma");
    app.move_input_cursor_end();

    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT));
    assert_eq!(app.composer.cursor, "alpha beta ".len());

    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT));
    assert_eq!(app.composer.cursor, "alpha ".len());

    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT));
    assert_eq!(app.composer.cursor, "alpha beta".len());
}

#[test]
fn option_delete_escape_variants_delete_previous_word() {
    for code in [
        KeyCode::Backspace,
        KeyCode::Char('\u{7f}'),
        KeyCode::Char('\u{8}'),
    ] {
        let mut app = test_app();
        app.handle_paste("alpha beta gamma");
        app.move_input_cursor_end();

        app.handle_key(KeyEvent::new(code, KeyModifiers::ALT));

        assert_eq!(app.composer.input, "alpha beta ");
        assert_eq!(app.composer.cursor, "alpha beta ".len());
    }
}

#[test]
fn option_backspace_meta_variants_delete_previous_word() {
    for modifiers in [
        KeyModifiers::META,
        KeyModifiers::SUPER,
        KeyModifiers::HYPER,
        KeyModifiers::ALT | KeyModifiers::META,
    ] {
        let mut app = test_app();
        app.handle_paste("alpha beta gamma");
        app.move_input_cursor_end();

        app.handle_key(KeyEvent::new(KeyCode::Backspace, modifiers));

        assert_eq!(app.composer.input, "alpha beta ");
        assert_eq!(app.composer.cursor, "alpha beta ".len());
    }
}

#[test]
fn option_del_escape_meta_variant_deletes_previous_word() {
    let mut app = test_app();
    app.handle_paste("alpha beta gamma");
    app.move_input_cursor_end();

    app.handle_key(KeyEvent::new(KeyCode::Char('\u{7f}'), KeyModifiers::META));

    assert_eq!(app.composer.input, "alpha beta ");
    assert_eq!(app.composer.cursor, "alpha beta ".len());
}

#[test]
fn escape_prefixed_option_backspace_deletes_previous_word() {
    for code in [
        KeyCode::Backspace,
        KeyCode::Char('\u{7f}'),
        KeyCode::Char('\u{8}'),
    ] {
        let mut app = test_app();
        app.handle_paste("alpha beta gamma");
        app.move_input_cursor_end();

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.should_quit);
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));

        assert_eq!(app.composer.input, "alpha beta ");
        assert_eq!(app.composer.cursor, "alpha beta ".len());
        assert!(!app.should_quit);
    }
}

#[test]
fn plain_escape_keeps_the_chat_open_after_prefix_timeout() {
    let mut app = test_app();

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.should_quit);
    app.flush_pending_escape_prefix_if_expired(
        Instant::now() + ESCAPE_PREFIX_TIMEOUT + Duration::from_millis(1),
    );

    assert!(!app.should_quit);
    assert!(app.active_notice().unwrap().contains("Ctrl+C"));
}

#[test]
fn escaping_the_command_menu_returns_to_the_composer() {
    let mut app = test_app();
    app.handle_paste("/");
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.flush_pending_escape_prefix_if_expired(
        Instant::now() + ESCAPE_PREFIX_TIMEOUT + Duration::from_millis(1),
    );
    assert!(!app.should_quit);
    assert!(app.composer.input.is_empty());
    assert!(!app.should_show_command_menu());
}

#[test]
fn shortcut_keys_are_text_inside_a_message_and_paste_is_literal() {
    let mut app = test_app();
    let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    app.handle_key(key('?'));
    assert!(app.bottom_shell.shortcuts_open);
    assert!(app.composer.input.is_empty());
    for c in "Which [1,2]?".chars() {
        assert!(app.handle_key(key(c)).is_none());
    }
    assert!(!app.bottom_shell.shortcuts_open);
    assert_eq!(app.composer.input, "Which [1,2]?");
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app.should_quit);
    assert!(app.composer.input.is_empty());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert_eq!(app.composer.input, "Which [1,2]?");
    let mut app = test_app();
    app.handle_paste("? [a]");
    assert_eq!(app.composer.input, "? [a]");
    assert!(!app.bottom_shell.shortcuts_open);
}

#[test]
fn leaving_the_menu_restores_unicode_input_and_cursor_without_quitting() {
    let mut app = test_app();
    app.handle_paste("draft α\nβ");
    app.move_input_cursor_left();
    let cursor = app.composer.cursor;
    for key in [KeyCode::Esc, KeyCode::Backspace, KeyCode::Char('o')] {
        let toggle = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
        app.handle_key(toggle);
        assert_eq!(app.composer.input, "/");
        app.handle_key(if key == toggle.code {
            toggle
        } else {
            KeyEvent::new(key, KeyModifiers::NONE)
        });
        app.flush_pending_escape_prefix_if_expired(
            Instant::now() + ESCAPE_PREFIX_TIMEOUT + Duration::from_millis(1),
        );
        assert_eq!(app.composer.input, "draft α\nβ");
        assert_eq!(app.composer.cursor, cursor);
        assert!(!app.should_quit);
    }
}

#[tokio::test]
async fn setup_from_menu_preserves_a_draft_and_opens_in_one_enter() {
    let mut app = test_app();
    app.setup.local = true;
    app.handle_paste("keep this");
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    app.handle_paste("set");
    assert!(matches!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(ChatAction::Send)
    ));
    app.send_input().await.unwrap();
    assert_eq!(app.setup.requested, Some(""));
    assert_eq!(app.composer.input, "keep this");
    app.finish_setup(Ok(None)).await;
    assert_eq!(app.composer.input, "keep this");
    assert!(app.pending_send.is_none());
}

#[test]
fn setup_is_only_providers_and_linux_host_actions_are_separate() {
    let mut app = test_app();
    app.setup.local = true;
    app.handle_paste("/setup ");
    let items = app.current_command_menu_items();
    assert!(items.iter().any(|item| item.label == "model"));
    assert!(items.iter().any(|item| item.label == "search"));
    assert_eq!(items.len(), 2);
    let mut local = test_app();
    local.setup.local = true;
    local.handle_paste("/");
    for name in ["/login", "/logout", "/host", "/invite"] {
        assert_eq!(
            local
                .current_command_menu_items()
                .iter()
                .any(|i| i.label == name),
            matches!(name, "/login" | "/logout") || cfg!(target_os = "linux")
        );
    }
}

#[test]
fn tab_completes_and_enter_selects_with_an_updated_filter() {
    let mut app = test_app();
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_paste("/");
    app.handle_key(key(KeyCode::Down));
    app.handle_paste("mo");
    assert_eq!(app.bottom_shell.command_menu_selection, 0);
    assert_eq!(app.current_command_menu_items()[0].label, "/model");
    assert!(app.handle_key(key(KeyCode::Enter)).is_none());
    assert_eq!(app.composer.input, "/model ");
    for use_tab in [true, false] {
        let mut app = test_app();
        app.handle_paste("/ne");
        if use_tab {
            assert!(app.handle_key(key(KeyCode::Tab)).is_none());
            assert_eq!(app.composer.input, "/new");
        }
        assert!(matches!(
            app.handle_key(key(KeyCode::Enter)),
            Some(ChatAction::Send)
        ));
        assert_eq!(app.composer.input, "/new");
    }
}

#[test]
fn resume_distinguishes_same_title_chats_and_never_submits_a_failed_search() {
    let mut app = test_app();
    for id in [app.session_id, SessionId::new(), SessionId::new()] {
        let mut session = draft_session_record(id);
        session.display_name = Some("My notes".into());
        app.sessions.push(session);
    }
    app.handle_paste("/resume my notes");
    let items = app.current_command_menu_items();
    assert_eq!(items.len(), 2);
    assert_ne!(items[0].insert_text, items[1].insert_text);
    assert_ne!(items[0].description, items[1].description);
    assert!(
        items
            .iter()
            .all(|item| item.insert_text != app.session_id.to_string())
    );
    app.handle_paste(" missing");
    assert!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .is_none()
    );
    assert_eq!(app.composer.input, "/resume my notes missing");
}

#[tokio::test]
async fn menu_keeps_a_draft_through_a_second_prompt_and_a_chat_switch() {
    let mut app = test_app();
    let original = app.session_id;
    app.sessions.push(draft_session_record(original));
    app.messages
        .push(Message::text(Role::User, "What changed this week?"));
    app.handle_paste("keep writing");
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    app.handle_paste("export jsonl");
    app.send_input().await.unwrap();
    assert_eq!(app.composer.input, "/export jsonl ");
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.flush_pending_escape_prefix_if_expired(
        Instant::now() + ESCAPE_PREFIX_TIMEOUT + Duration::from_millis(1),
    );
    assert_eq!(app.composer.input, "keep writing");
    app.switch_session(SessionId::new());
    app.handle_paste("/resume week");
    let items = app.current_command_menu_items();
    assert_eq!(items[0].label, "Draft · What changed this week?");
    assert_eq!(items[0].insert_text, original.to_string());
    assert!(app.sessions[0].display_name.is_none());
}

#[test]
fn model_filter_matches_the_model_after_a_provider_and_prefers_an_exact_id() {
    let mut app = test_app();
    app.connections.push(ConnectionDescriptor {
        id: app.connection_id.clone(),
        provider: "openai-compatible".into(),
        base_url: "https://provider.example.test/".parse().unwrap(),
        default_model: "example/model-mini".into(),
        auth_methods: Vec::new(),
        auth_sources: Vec::new(),
        model_fallbacks: vec!["example/model".into()],
        discoverable_model_selectors: Vec::new(),
    });
    app.handle_paste("/model MINI");
    assert_eq!(
        app.current_command_menu_items()[0].label,
        "example/model-mini"
    );
    app.composer.input = "/model example/model".into();
    assert_eq!(app.current_command_menu_items()[0].label, "example/model");
}

#[tokio::test]
async fn remote_and_busy_menus_show_relevant_actions_at_narrow_widths() {
    let mut app = test_app();
    app.handle_paste("/");
    let remote = app.current_command_menu_items();
    assert!(!remote.iter().any(|item| item.label == "/setup"));
    app.pending_send = Some(tokio::spawn(std::future::pending()));
    let busy = app.current_command_menu_items();
    assert_eq!(busy[0].label, "/cancel");
    assert!(
        busy.iter()
            .all(|item| resolve_command(&item.label).unwrap().allow_during_request)
    );
    for width in [24, 40, 80] {
        app.set_bottom_panel_view_width(width);
        let panel = render_bottom_panel(&app);
        assert!(panel.lines.iter().all(|line| line.width() <= width.into()));
    }
    app.pending_send.take().unwrap().abort();
    app.handle_paste("exit");
    app.send_input().await.unwrap();
    assert!(app.should_quit);
}

#[test]
fn resume_by_title_words_accepts_the_matching_chat_in_one_enter() {
    let mut app = test_app();
    let mut chat = draft_session_record(SessionId::new());
    chat.display_name = Some("Recheck plate counts".into());
    let id = chat.session_id;
    app.sessions.push(chat);
    app.handle_paste("/resume count PLATE");
    assert_eq!(
        app.current_command_menu_items()[0].label,
        "Recheck plate counts"
    );
    assert!(matches!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(ChatAction::Send)
    ));
    assert_eq!(app.composer.input, format!("/resume {id}"));
}

#[test]
fn repeat_key_events_advance_command_menu_selection() {
    let mut app = test_app();
    app.handle_paste("/d");
    assert!(app.should_show_command_menu());
    let initial = app.bottom_shell.command_menu_selection;

    app.handle_key(KeyEvent {
        code: KeyCode::Down,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Repeat,
        state: KeyEventState::NONE,
    });

    assert_ne!(app.bottom_shell.command_menu_selection, initial);
}

#[tokio::test]
async fn queued_send_outcome_clears_optimistic_turn_state() {
    let mut app = test_app();
    app.mark_live_turn_start();
    app.active_turn.live = true;
    app.active_turn.pending_user_message_id = Some(bt_core::MessageId::new());
    app.last_metadata_refresh = Instant::now();

    app.apply_message_submission_outcome(
        SendMessageResponse {
            session_id: app.session_id,
            branch_id: app.branch_id,
            outcome: SendMessageOutcome::Queued { position: 2 },
        },
        None,
        true,
    )
    .await
    .expect("queued outcome should apply");

    assert!(!app.active_turn.live);
    assert!(app.active_turn.pending_user_message_id.is_none());
    assert!(app.active_notice().is_none());
}

#[tokio::test]
async fn slash_busy_gate_uses_canonical_runtime_state() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });
    app.composer.input = "/use openai o4-mini".to_owned();
    app.composer.cursor = app.composer.input.len();

    app.send_input().await.expect("send input");

    assert_eq!(app.composer.input, "/use openai o4-mini");
    assert_eq!(
        app.active_notice(),
        Some("Wait for the current request before running that command.")
    );
}

#[tokio::test]
async fn operator_shell_busy_gate_uses_canonical_runtime_state() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });
    app.composer.input = "! echo hi".to_owned();
    app.composer.cursor = app.composer.input.len();

    app.send_input().await.expect("send input");

    assert!(app.pending_shell_command.is_none());
    assert_eq!(
        app.active_notice(),
        Some("Wait for the current response before running a shell command.")
    );
    assert_eq!(app.composer.input, "! echo hi");
}

#[tokio::test]
async fn pending_input_answer_does_not_replace_in_flight_send() {
    let mut app = test_app();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnInput,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: vec![PendingInputInspection {
            request_seq: 10,
            call_id: ToolCallId::new("call_ask"),
            prompt: "Pick a mode".to_owned(),
            choices: Vec::new(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
        }],
    });
    app.pending_send = Some(tokio::spawn(async { Ok(PendingSendCompletion::Ack) }));
    let original_started_at = Some(Instant::now() - Duration::from_secs(5));
    app.pending_send_started_at = original_started_at;

    app.start_answer_pending_input(json!("safe"));

    assert_eq!(
        app.active_notice(),
        Some("Wait for the current question answer to finish.")
    );
    assert_eq!(app.pending_send_started_at, original_started_at);
}

#[tokio::test]
async fn shell_ack_clears_stale_working_status() {
    let mut app = test_app();
    app.pending_shell_command = Some("pwd".to_owned());
    app.pending_send = Some(tokio::spawn(async { Ok(PendingSendCompletion::Ack) }));
    app.pending_send_started_at = Some(Instant::now());
    app.active_turn.live = true;
    app.active_turn.started_at = Some(Instant::now());
    app.last_metadata_refresh = Instant::now();
    app.set_task_status("Running", Some("!pwd".to_owned()));
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::Working,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: Vec::new(),
        pending_inputs: Vec::new(),
    });
    tokio::task::yield_now().await;

    app.poll_send_completion()
        .await
        .expect("shell ACK should apply");

    assert!(app.pending_shell_command.is_none());
    assert!(app.pending_send.is_none());
    assert!(app.task_status.is_none());
    assert!(!app.active_turn.live);
    assert_eq!(
        app.queue_inspection
            .as_ref()
            .map(|state| state.runtime_state),
        Some(SessionRuntimeState::Idle)
    );
    assert!(shell_aux_lines(&app, 80).is_empty());
}

#[tokio::test]
async fn cancelling_setup_keeps_an_unsent_draft_without_a_retry_prompt() {
    let mut app = test_app();
    app.handle_paste("Unsent analysis");
    app.finish_setup(Ok(None)).await;
    assert_eq!(app.composer.input, "Unsent analysis");
    assert_eq!(app.active_notice(), Some("Setup closed. Draft kept."));
}

#[test]
fn usage_distinguishes_task_charges_from_a_single_session() {
    let root = SessionId::new();
    let child = SessionId::new();
    let mut usage = bt_core::SessionUsageSummary {
        tokens: 24,
        calls: 1,
        cost: bt_core::ModelCost {
            settled_calls: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut task = bt_core::TaskUsage {
        title_usage: None,
        root_session_id: root,
        total: usage.clone(),
        sessions: vec![bt_core::TaskSessionUsage {
            session_id: root,
            parent_session_id: None,
            usage: usage.clone(),
            budget: None,
            last_prompt_tokens: None,
            reached_limits: Vec::new(),
        }],
    };
    usage.calls = 2;
    usage.calls_without_usage = 1;
    usage.cost = bt_core::ModelCost {
        estimated_usd: "0.000000123".parse().unwrap(),
        estimated_calls: 1,
        pending_calls: 1,
        ..Default::default()
    };
    task.total.add_session(&usage).unwrap();
    task.sessions.push(bt_core::TaskSessionUsage {
        session_id: child,
        parent_session_id: Some(root),
        usage,
        budget: None,
        last_prompt_tokens: None,
        reached_limits: Vec::new(),
    });
    let execution = SessionExecutionInspection {
        session_id: root,
        total_events: 0,
        event_counts: TraceEventCounts::default(),
        related_sessions: vec![],
        turns: vec![],
    };
    let output = super::render_usage_output(&task, &execution, 5);
    let title = bt_core::TitleUsage {
        model: "title-only-model".into(),
        tokens: Some(5),
        cost: Default::default(),
    };
    assert!(super::command_render::title_notice(&title).contains("title-only-model"));
    task.title_usage = Some(Box::new(title));
    assert_eq!(super::render_usage_output(&task, &execution, 5), output);
    let mut lines = output.lines();
    let summary = lines.next().unwrap();
    assert!(summary.contains("48+ tokens"));
    assert!(summary.contains("$0 settled · $0.000000123 estimated · 1 pending"));
    assert!(
        lines
            .next()
            .unwrap()
            .ends_with("24 tokens · Model calls 1 · Tools 0 · $0 settled")
    );
    assert!(
        lines
            .next()
            .unwrap()
            .ends_with("$0.000000123 estimated · 1 pending")
    );
}

fn sample_execution() -> SessionExecutionInspection {
    let turn_id = bt_core::TurnId::new();
    let branch_id = BranchId::new();
    SessionExecutionInspection {
        session_id: SessionId::new(),
        total_events: 3,
        event_counts: TraceEventCounts::default(),
        related_sessions: Vec::new(),
        turns: vec![TraceTurnInspection {
            reported_cost_usd: None,
            configured_cost_usd: None,
            turn_id,
            branch_id,
            settings_revision_id: default_settings_revision_id(),
            source: Some(TurnStartSource::ApprovalResume),
            resumed_from_call_id: Some(ToolCallId::new("call-resume-1")),
            provider: "openai".to_owned(),
            model: "gpt-5.1".to_owned(),
            started_at: OffsetDateTime::UNIX_EPOCH,
            finished_at: Some(OffsetDateTime::UNIX_EPOCH),
            status: Some("completed".to_owned()),
            finish_reason: Some("stop".to_owned()),
            latency_ms: Some(10),
            event_seq_start: Some(1),
            event_seq_end: Some(3),
            event_count: 3,
            raw_chunk_count: 0,
            llm_call_count: 1,
            approval_pause_count: 1,
            resumed_after_approval: true,
            event_counts: TraceEventCounts::default(),
            usage: None,
            cost: None,
            context_manifests: vec![ContextManifest {
                request: None,
                turn_id,
                branch_id,
                llm_call_ordinal: 1,
                provider: "openai".to_owned(),
                model: "gpt-5.1".to_owned(),
                settings_revision_id: default_settings_revision_id(),
                context_boundary_seq_id: Some(2),
                system_prompt: ContextSystemPromptRef {
                    present: true,
                    char_count: 96,
                },
                messages: vec![ContextMessageRef {
                    message_id: MessageId::new(),
                    role: Role::User,
                    source_branch_id: Some(branch_id),
                    source_seq_id: Some(1),
                    part_count: 1,
                    visible_text_chars: 18,
                }],
                tools: vec![ContextToolRef {
                    name: "shell".to_owned(),
                    risk_class: ToolRiskClass::Moderate,
                    is_read_only: false,
                    execution_mode: ToolExecutionMode::UserInput,
                    should_defer: false,
                }],
                attachments: Vec::new(),
                max_tokens: Some(1024),
                thinking: None,
                compacted: false,
            }],
            tool_calls: Vec::new(),
        }],
    }
}

#[test]
fn usage_separates_charges_for_turns_with_multiple_models_and_missing_usage() {
    let mut execution = sample_execution();
    let turn = &mut execution.turns[0];
    turn.llm_call_count = 2;
    let mut summarizer = turn.context_manifests[0].clone();
    summarizer.model = "summary".to_owned();
    summarizer.llm_call_ordinal = 2;
    turn.context_manifests.push(summarizer);
    turn.usage = Some(bt_core::TokenUsage {
        reported: None,
        ..bt_core::TokenUsage::unavailable()
    });
    turn.reported_cost_usd = Some(0.02);
    turn.cost = Some(bt_core::CostBreakdown {
        prompt_usd: 0.000000123,
        completion_usd: 0.0,
        total_usd: 0.000000123,
        cache_read_usd: None,
        cache_write_usd: None,
        reasoning_usd: None,
    });
    let task = bt_core::TaskUsage {
        title_usage: None,
        root_session_id: execution.session_id,
        total: bt_core::SessionUsageSummary {
            calls: 2,
            calls_without_usage: 2,
            cost: bt_core::ModelCost {
                settled_calls: 1,
                usd: "0.02".parse().unwrap(),
                estimated_calls: 1,
                estimated_usd: "0.000000123".parse().unwrap(),
                ..Default::default()
            },
            ..Default::default()
        },
        sessions: Vec::new(),
    };
    let output = super::render_usage_output(&task, &execution, 5);
    assert!(output.contains("Turns by selected model · totals include context maintenance"));
    assert!(output.contains("tokens=0 (incomplete)"));
    assert!(output.contains("tokens=na $0.02 reported · $0.000000123 estimated"));
    execution.turns[0].usage.as_mut().unwrap().reported = Some(true);
    let output = super::render_usage_output(&task, &execution, 5);
    assert!(output.contains("tokens=0 $0.02 reported"));

    let turn = &mut execution.turns[0];
    let usage = turn.usage.as_mut().unwrap();
    usage.reported = Some(false);
    usage.total_tokens = 24;
    usage.prompt_tokens = 24;
    turn.reported_cost_usd = Some(0.1 + 0.2);
    let output = super::render_usage_output(&task, &execution, 5);
    assert!(output.contains("prompt=24 completion=0 tokens=24 (incomplete)"));
    let details = "tokens=24+ $0.3 reported · $0.000000123 estimated";
    assert!(output.contains(details));
    assert!(render_execution_output(&execution, 5).contains(details));
}

#[test]
fn execution_output_renders_canonical_turn_provenance() {
    let execution = sample_execution();
    let output = render_execution_output(&execution, 5);
    assert!(output.contains("source=approval_resume"));
    assert!(output.contains("resumed_from=call-res"));
    assert!(output.contains("contexts=1"));
    assert!(output.contains("context_boundary=2"));
    assert!(output.contains("context_messages=1"));
    assert!(output.contains("context_tools=1"));
    assert_eq!(
        render_turn_start_source(&TurnStartSource::RelatedSessionMessage),
        "related_session_message"
    );
}

#[test]
fn compaction_noop_output_does_not_claim_an_unnecessary_attempt() {
    let output = render_compaction_output("branch-1".to_owned(), "o4-mini", None);

    assert_eq!(
        output,
        "No context reduction was recorded for branch branch-1 on model o4-mini."
    );
}

#[tokio::test]
async fn explicit_host_defaults_do_not_read_write_or_publish_local_settings() {
    for input in [
        "/defaults",
        "/defaults connection local",
        "/defaults model private",
        "/defaults use local private",
    ] {
        let mut app = test_app();
        assert!(!app.local_defaults);
        app.handle_command(input).await.unwrap();
        assert!(app.pending_commands.is_empty(), "{input}");
        assert!(
            app.transient_status
                .as_deref()
                .is_some_and(|s| s.contains("local chat")),
            "{input}"
        );
    }
}

#[test]
fn help_output_mentions_defaults_command() {
    let output = command_help_output(false);
    assert!(output.contains("/defaults"));
    assert!(output.contains("/help all"));
    assert!(output.lines().count() <= 10);
    assert!(!output.contains("/approve [once|session|always]"));
    assert!(!output.contains("/queue [clear]"));
}

#[test]
fn help_all_includes_hidden_slash_commands() {
    let output = command_help_output(true);
    assert!(output.contains("/resume [session-id]"));
    assert!(output.contains("/doctor"));
}

#[test]
fn root_slash_menu_prefers_primary_commands() {
    let mut app = test_app();
    app.handle_paste("/");
    let items = app.current_command_menu_items();

    assert!(items.iter().any(|item| item.label.starts_with("/help")));
    assert!(items.iter().any(|item| item.label.starts_with("/use")));
    assert!(!items.iter().any(|item| item.label.starts_with("/approve")));
    assert!(!items.iter().any(|item| item.label.starts_with("/queue")));
    assert_eq!(items[0].insert_text.trim(), "/model");
    assert_eq!(items[1].insert_text.trim(), "/resume");
}

#[test]
fn explicit_prefix_reveals_hidden_slash_commands() {
    let mut app = test_app();
    app.handle_paste("/res");
    let items = app.current_command_menu_items();

    assert!(items.iter().any(|item| item.label.starts_with("/resume")));
}

#[test]
fn contextual_only_commands_are_rejected_from_slash_surface() {
    let error = resolve_command("/approve").expect_err("approve should be contextual only");
    assert!(error.contains("approval chooser"));
}

#[test]
fn defaults_command_completion_suggests_actions() {
    let app = test_app();
    let completion = completion_for_input(
        "/defaults ",
        &app.connection_id,
        app.connection_model.as_deref(),
        &app.connections,
        &app.connection_models,
    )
    .expect("defaults actions should complete");
    assert!(
        completion
            .candidates
            .iter()
            .any(|candidate| candidate == "connection")
    );
    assert!(
        completion
            .candidates
            .iter()
            .any(|candidate| candidate == "model")
    );
    assert!(
        completion
            .candidates
            .iter()
            .any(|candidate| candidate == "use")
    );
}

#[test]
fn shift_enter_preserves_committed_scrollback_history() {
    let mut app = test_app();
    app.queue_scrollback_message(&Message::text(Role::User, "existing history"), Some(1));
    app.take_new_history_lines().expect("committed history");

    let before = lines_to_text(&app.compose_scrollback_reset_lines());

    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));

    let after = lines_to_text(&app.compose_scrollback_reset_lines());
    assert_eq!(before, after);
    assert_eq!(app.composer.input, "\nm");
}

#[test]
fn double_shift_enter_keeps_composer_blank_lines_visible() {
    let mut app = test_app();
    app.set_input_view_width(40);

    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));

    assert_eq!(app.composer.input, "\n\nhi");
    assert_eq!(
        app.input_visual_lines(),
        vec!["".to_owned(), "".to_owned(), "hi".to_owned()]
    );

    let (rendered_text, _) =
        render_input_text(&app, app.input_panel_height(), super::INPUT_PLACEHOLDER);
    let rendered = lines_to_text(&rendered_text.lines);
    assert!(rendered.contains("› "));
    assert!(rendered.contains("  hi"));
}

#[test]
fn composer_space_advances_cursor_before_next_word() {
    let mut app = test_app();
    app.set_input_view_width(40);

    for ch in "hello ".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }

    assert_eq!(app.composer.input, "hello ");
    assert_eq!(app.input_cursor_position(), (6, 0));
    assert_eq!(app.input_visual_lines(), vec!["hello ".to_owned()]);

    app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));

    assert_eq!(app.composer.input, "hello w");
    assert_eq!(app.input_cursor_position(), (7, 0));
    assert_eq!(app.input_visual_lines(), vec!["hello w".to_owned()]);
}

#[test]
fn operator_surface_help_matches_fixture() {
    let actual = command_help_output(false);
    assert_operator_fixture("help.txt", &actual);
}

#[test]
fn history_identifies_turns_from_different_branches_in_session_order() {
    let response: bt_protocol::SessionTurnsResponse =
        serde_json::from_value(inspection_fixture_root()["session_turns_response"].clone())
            .unwrap();
    let mut turns = response.turns;
    let mut fork = turns[0].clone();
    fork.branch_id = "facefeed-0000-0000-0000-000000000002".parse().unwrap();
    fork.turn_id = "deadbeef-0000-0000-0000-000000000002".parse().unwrap();
    turns.push(fork);
    let history = super::render_turn_history_output(&turns, 2);
    assert!(history.contains("all branches"));
    assert!(history.contains("30000000 branch=20000000"));
    assert!(history.contains("deadbeef branch=facefeed"));
    let last = super::render_turn_history_output(&turns, 1);
    assert!(!last.contains("branch=20000000"));
    assert!(last.contains("branch=facefeed"));
}

#[test]
fn diagnostics_separate_healthy_server_from_unreachable_provider() {
    let (mut inspection, _, _, _, _, _) = sample_operator_surface_matrix();
    let current = &mut inspection.connections[0];
    current.readiness_state = ConnectionReadinessState::Unreachable;
    current.probe_ready = false;
    current.probe_status = "connection refused".into();
    let id = &inspection.default_connection;
    let model = "gpt-5.4-mini";
    let mode = SessionToolMode::Extended;
    let doctor = render_doctor_output(
        &sample_health(),
        &inspection,
        &[],
        &[],
        &[],
        &[],
        id,
        model,
        mode,
    );
    assert!(doctor.contains("server=ok"));
    for output in [doctor, render_status_output(&inspection, id, model, mode)] {
        assert!(output.contains("Current provider readiness=unreachable"));
        assert!(output.contains("/use"));
        assert!(output.contains("connection refused"));
    }
}

#[test]
fn operator_surface_status_matches_fixture() {
    let (inspection, _, _, _, _, _) = sample_operator_surface_matrix();
    let actual = render_status_output(
        &inspection,
        &ConnectionId::new("openai"),
        "gpt-5.4-mini",
        SessionToolMode::Extended,
    );

    assert_operator_fixture("status.txt", &actual);
}

#[test]
fn operator_surface_doctor_matches_fixture_and_fits_80_columns() {
    let (inspection, connections, backends, report, servers, tools) =
        sample_operator_surface_matrix();
    let actual = render_doctor_output(
        &sample_health(),
        &inspection,
        &connections,
        &backends,
        &servers,
        &tools,
        &ConnectionId::new("openai"),
        "gpt-5.4-mini",
        SessionToolMode::Extended,
    );

    assert_operator_fixture("doctor.txt", &actual);
    assert!(
        actual.lines().all(|line| crate::display_width(line) <= 80),
        "doctor output exceeded 80 columns:\n{actual}"
    );

    let status = render_status_output(
        &inspection,
        &ConnectionId::new("openai"),
        "gpt-5.4-mini",
        SessionToolMode::Extended,
    );
    for connection in &inspection.connections {
        assert!(status.contains(&format!(
            "- {} readiness={}",
            connection.connection_id,
            connection.readiness_label()
        )));
        assert!(actual.contains(&format!(
            "- {} ({}) readiness={}",
            connection.connection_id,
            connection.provider,
            connection.readiness_label()
        )));
    }

    let models = render_models_output(
        &connections,
        &backends,
        &report,
        &ConnectionId::new("openai"),
        "gpt-5.4-mini",
    );
    assert!(models.contains("chatgpt (openai-chatgpt)"));
}

#[test]
fn operator_surface_models_matches_fixture() {
    let (_, connections, backends, report, _, _) = sample_operator_surface_matrix();
    let actual = render_models_output(
        &connections,
        &backends,
        &report,
        &ConnectionId::new("openai"),
        "gpt-5.4-mini",
    );

    assert_operator_fixture("models.txt", &actual);
}

#[test]
fn operator_surface_session_inspect_matches_fixture() {
    let root = inspection_fixture_root();
    let response: SessionInspectionResponse = serde_json::from_value(
        root.get("session_inspection_response")
            .cloned()
            .expect("session inspection fixture"),
    )
    .expect("session inspection decode");
    let actual = render_session_output(&response.inspection);

    assert_operator_fixture("inspect-session.txt", &actual);
}

#[test]
fn operator_surface_execution_inspect_matches_fixture() {
    let root = inspection_fixture_root();
    let response: SessionExecutionResponse = serde_json::from_value(
        root.get("session_execution_response")
            .cloned()
            .expect("session execution fixture"),
    )
    .expect("session execution decode");
    let actual = render_execution_output(&response.inspection, 5);

    assert_operator_fixture("inspect-execution.txt", &actual);
}

#[test]
fn operator_surface_tool_call_inspection_matches_fixture() {
    let inspection = SessionToolCallInspection {
        session_id: "00000000-0000-0000-0000-000000000011"
            .parse()
            .expect("session id"),
        call_id: ToolCallId::new("call_shell"),
        tool_name: "shell".to_owned(),
        branch_id: Some(
            "20000000-0000-0000-0000-000000000011"
                .parse()
                .expect("branch id"),
        ),
        turn_id: Some(
            "30000000-0000-0000-0000-000000000011"
                .parse()
                .expect("turn id"),
        ),
        requested_seq_id: Some(7),
        completed_seq_id: Some(9),
        requested_at: Some(OffsetDateTime::UNIX_EPOCH),
        completed_at: Some(OffsetDateTime::UNIX_EPOCH),
        approval_status: Some("approved".to_owned()),
        approval_decision: Some(bt_core::ApprovalDecision::Approved {
            decided_at: OffsetDateTime::UNIX_EPOCH,
            decided_by: "operator".to_owned(),
            scope: bt_core::ApprovalScope::Session,
            source: bt_core::ApprovalDecisionSource::Human,
        }),
        approval_request_snapshot: None,
        approval_resolution: None,
        approval_updated_at: Some(OffsetDateTime::UNIX_EPOCH),
        execution_status: Some("completed".to_owned()),
        arguments: Some(json!({ "command": "cargo test -p bt-tui" })),
        result: Some(json!({ "stdout": "ok", "exit_code": 0 })),
    };
    let actual = render_tool_call_inspection_output(&inspection);

    assert_operator_fixture("inspect-tool-call.txt", &actual);
}

#[test]
fn operator_surface_approval_prompt_matches_fixture() {
    let mut app = test_app();
    let call_id = ToolCallId::new("call_shell");
    app.upsert_pending_tool(
        call_id.clone(),
        "shell".to_owned(),
        Some("cargo test -p bt-tui".to_owned()),
    );
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnApproval,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: Vec::new(),
        pending_approvals: vec![PendingApprovalInspection {
            request_seq: 9,
            call_id,
            tool_name: "shell".to_owned(),
            branch_id: app.branch_id,
            turn_id: bt_core::TurnId::new(),
            settings_revision_id: default_settings_revision_id(),
            requested_at: OffsetDateTime::UNIX_EPOCH,
            request_snapshot: None,
        }],
        pending_inputs: Vec::new(),
    });

    let surface = render_bottom_panel(&app);
    assert_eq!(surface.kind, BottomSurfaceKind::Approval);
    let actual = lines_to_text(&surface.lines);
    assert_operator_fixture("approval-prompt.txt", &actual);
    assert!(!actual.contains("› Approve"));
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let selected = lines_to_text(&render_bottom_panel(&app).lines);
    assert!(selected.contains("› Approve once"));
    assert!(!selected.contains("Use ↑/↓"));
}

#[test]
fn operator_surface_error_projection_matches_fixture() {
    let turn = bt_core::TurnInspection {
        turn_id: "30000000-0000-0000-0000-000000000021"
            .parse()
            .expect("turn id"),
        branch_id: "20000000-0000-0000-0000-000000000021"
            .parse()
            .expect("branch id"),
        provider: "openai".to_owned(),
        model: "gpt-5.4-mini".to_owned(),
        message_count: 1,
        settings_revision_id: default_settings_revision_id(),
        started_at: OffsetDateTime::UNIX_EPOCH,
        finished_at: Some(OffsetDateTime::UNIX_EPOCH),
        status: Some("failed".to_owned()),
        finish_reason: Some("error".to_owned()),
        latency_ms: Some(12),
        event_seq_start: Some(1),
        event_seq_end: Some(2),
        event_count: 2,
        pending_approval_count: 0,
        raw_chunk_count: 0,
        tool_calls: Vec::new(),
    };
    let events = vec![event(
        2,
        EventPayload::SessionError {
            class: ErrorClass::Runtime,
            code: "tool.shell_failed".to_owned(),
            message: "Shell command failed; retry with a smaller scope.".to_owned(),
            retryable: true,
        },
    )];

    let actual = render_raw_diff_output(&turn, &[], None, false, &events);
    assert_operator_fixture("error-render.txt", &actual);
}

fn queued_command(
    label: &str,
    raw_input: Option<&str>,
    handle: tokio::task::JoinHandle<std::result::Result<CommandOutcome, String>>,
) -> PendingCommand {
    PendingCommand {
        label: label.to_owned(),
        raw_input: raw_input.map(str::to_owned),
        handle,
    }
}

async fn wait_for_front_command(app: &ChatApp) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if app
                .pending_commands
                .front()
                .is_some_and(|pending| pending.handle.is_finished())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("queued command should finish");
}

#[tokio::test]
async fn queued_command_completion_applies_result() {
    let mut app = test_app();
    app.pending_commands.push_back(queued_command(
        "/mcp",
        Some("/mcp"),
        tokio::spawn(async {
            Ok(CommandOutcome::McpInventory {
                servers: vec![McpServerDescriptor {
                    name: "docs".to_owned(),
                    transport: bt_core::McpTransportKind::StreamableHttp,
                    enabled: true,
                    status: McpServerStatus::Ready,
                }],
                tools: Vec::new(),
            })
        }),
    ));

    wait_for_front_command(&app).await;
    app.poll_command_completion()
        .await
        .expect("completion poll");

    assert!(app.pending_commands.is_empty());
    assert_eq!(app.mcp_servers.len(), 1);
    assert_eq!(app.mcp_servers[0].name, "docs");
    assert!(app.operator_commands.is_empty(), "no local error expected");
}

#[tokio::test]
async fn failed_queued_command_lands_in_show_error() {
    let mut app = test_app();
    app.pending_commands.push_back(queued_command(
        "/status",
        Some("/status"),
        tokio::spawn(async { Err("connection refused".to_owned()) }),
    ));

    wait_for_front_command(&app).await;
    app.poll_command_completion()
        .await
        .expect("completion poll");

    assert!(app.pending_commands.is_empty());
    let error = app.operator_commands.last().expect("local error recorded");
    assert_eq!(error.command_type, "local_error");
    assert!(!error.success);
    assert!(
        error.output.contains("/status failed: connection refused"),
        "unexpected error output: {}",
        error.output
    );
}

#[tokio::test]
async fn queued_command_completions_apply_in_submission_order() {
    let mut app = test_app();
    app.pending_commands.push_back(queued_command(
        "/models",
        Some("/models"),
        tokio::spawn(std::future::pending::<
            std::result::Result<CommandOutcome, String>,
        >()),
    ));
    app.pending_commands.push_back(queued_command(
        "/status",
        Some("/status"),
        tokio::spawn(async { Ok(CommandOutcome::Notice("second finished".to_owned())) }),
    ));

    // Give the second task time to finish; the first never will.
    tokio::time::sleep(Duration::from_millis(20)).await;
    app.poll_command_completion()
        .await
        .expect("completion poll");

    // The unfinished front command blocks the later completion so results
    // are always applied in submission order.
    assert_eq!(app.pending_commands.len(), 2);
    assert!(app.active_notice().is_none());

    app.pending_commands
        .front()
        .expect("front command")
        .handle
        .abort();
    wait_for_front_command(&app).await;
    app.poll_command_completion()
        .await
        .expect("completion poll");

    assert!(app.pending_commands.is_empty());
    assert_eq!(app.active_notice(), Some("second finished"));
    assert!(
        app.operator_commands
            .last()
            .is_some_and(|command| command.output.contains("/models task failed")),
        "aborted front command should surface through show_error"
    );
}

#[tokio::test]
async fn enqueued_commands_execute_serially_and_show_running_status() {
    let mut app = test_app();
    app.enqueue_pending_command(
        "/model",
        Some("/model gpt".to_owned()),
        std::future::pending::<std::result::Result<CommandOutcome, String>>(),
    );
    app.enqueue_pending_command("/status", Some("/status".to_owned()), async {
        Ok(CommandOutcome::Notice("status done".to_owned()))
    });

    let status = app.task_status.as_ref().expect("running status");
    assert_eq!(status.header, "Running");
    assert_eq!(status.detail.as_deref(), Some("/model …"));
    assert!(!status.show_interrupt_hint);

    // The second command is chained behind the first and must not start
    // (let alone finish) while the first is still running.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!app.pending_commands[1].handle.is_finished());

    app.pending_commands[0].handle.abort();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !app.pending_commands.is_empty() {
            app.poll_command_completion()
                .await
                .expect("completion poll");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("queue should drain after the front command resolves");

    assert_eq!(app.active_notice(), Some("status done"));
    assert!(
        app.task_status.is_none(),
        "running status should clear when the queue empties"
    );
}

#[tokio::test]
async fn network_slash_command_enqueues_instead_of_blocking_dispatch() {
    let mut app = test_app();

    app.handle_command("/status").await.expect("dispatch");

    assert_eq!(app.pending_commands.len(), 1);
    assert_eq!(app.pending_commands[0].label, "/status");
    assert_eq!(
        app.pending_commands[0].raw_input.as_deref(),
        Some("/status")
    );
    while let Some(pending) = app.pending_commands.pop_front() {
        pending.handle.abort();
    }
}

async fn respond_json(socket: &mut tokio::net::TcpStream, response: &impl serde::Serialize) {
    use tokio::io::AsyncWriteExt;

    let response_body = serde_json::to_vec(&response).expect("serialize response");
    let headers = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        response_body.len()
    );
    socket
        .write_all(headers.as_bytes())
        .await
        .expect("write response headers");
    socket
        .write_all(&response_body)
        .await
        .expect("write response body");
}

async fn capture_request_body<T: serde::de::DeserializeOwned>(
    socket: &mut tokio::net::TcpStream,
) -> T {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let mut reader = BufReader::new(socket);
    let mut content_length = None;
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut bytes = vec![0; content_length.expect("request body length")];
    reader.read_exact(&mut bytes).await.unwrap();
    serde_json::from_slice(&bytes).expect("request body")
}

#[tokio::test]
async fn enqueued_slash_command_keeps_its_invocation_branch() {
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind capture server");
    let address = listener.local_addr().expect("capture server address");
    let captured_request = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept request");
        let request: bt_protocol::RecordOperatorCommandRequest =
            capture_request_body(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await
            .expect("write response");
        request
    });

    let client = BelltowerClient::new_with_auth_token(
        format!("http://{address}/").parse().expect("capture URL"),
        "fixture-token",
    )
    .expect("capture client");
    let invocation_branch = BranchId::new();
    let mut app = ChatApp::new(
        client,
        SessionId::new(),
        invocation_branch,
        "/tmp/belltower".to_owned(),
        ConnectionId::new("local"),
    );
    app.enqueue_recorded_command_output("/help", "help output".to_owned());
    app.branch_id = BranchId::new();

    let pending = app.pending_commands.pop_front().expect("pending command");
    pending
        .handle
        .await
        .expect("command task")
        .expect("record command");
    let request = captured_request.await.expect("capture task");
    assert_eq!(request.branch_id, invocation_branch);
    assert_eq!(request.raw_input, "/help");
}

#[tokio::test]
async fn enqueued_settings_update_keeps_its_invocation_branch() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind capture server");
    let address = listener.local_addr().expect("capture server address");
    let session_id = SessionId::new();
    let invocation_branch = BranchId::new();
    let captured_request = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept request");
        let request: bt_protocol::UpdateSessionRequest = capture_request_body(&mut socket).await;
        let now = OffsetDateTime::now_utc();
        let response = bt_protocol::CreateSessionResponse {
            session: SessionRecord {
                provider_endpoint: None,
                session_id,
                project_root: "/tmp/belltower".into(),
                connection_id: ConnectionId::new("local"),
                model_id: Some("qwen3.5:latest".to_owned()),
                tool_mode: SessionToolMode::Extended,
                settings_revision_id: default_settings_revision_id() + 1,
                created_at: now,
                updated_at: now,
                status: SessionStatus::Active,
                display_name: None,
                objective: None,
                parent_session_id: None,
                parent_branch_id: None,
                parent_turn_id: None,
            },
            branch: bt_core::BranchRecord {
                branch_id: invocation_branch,
                session_id,
                parent_branch_id: None,
                parent_event_id: None,
                head_event_id: None,
                summary: None,
                created_at: now,
                is_default: true,
            },
        };
        respond_json(&mut socket, &response).await;
        request
    });

    let client = BelltowerClient::new_with_auth_token(
        format!("http://{address}/").parse().expect("capture URL"),
        "fixture-token",
    )
    .expect("capture client");
    let mut app = ChatApp::new(
        client,
        session_id,
        invocation_branch,
        "/tmp/belltower".to_owned(),
        ConnectionId::new("local"),
    );
    app.apply_session_settings(None, Some("qwen3.5:latest".to_owned()), None, false, None);
    app.branch_id = BranchId::new();

    let pending = app.pending_commands.pop_front().expect("pending command");
    pending
        .handle
        .await
        .expect("command task")
        .expect("update settings");
    let request = captured_request.await.expect("capture task");
    assert_eq!(request.branch_id, invocation_branch);
}

#[tokio::test]
async fn stream_retries_once_per_disconnect_and_replays_only_new_text() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut app = test_app();
    app.client = BelltowerClient::new_with_auth_token(
        format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
        "fixture-token",
    )
    .unwrap();
    app.last_event_id = Some(10);
    app.queue_refresh_requested = false;
    let chunk = |seq_id, text: &str| {
        let mut envelope = event(
            seq_id,
            EventPayload::CompletionChunk {
                llm_call_ordinal: Some(1),
                raw_chunk_index: None,
                deltas: vec![CompletionDelta::AppendText {
                    text: text.to_owned(),
                }],
            },
        );
        envelope.session_id = app.session_id;
        envelope.branch_id = app.branch_id;
        let frame = json!({
            "id": seq_id, "event": "completion.chunk",
            "protocol_version": bt_protocol::PROTOCOL_VERSION, "data": envelope,
        });
        format!("data: {frame}\n\n")
    };
    let first = chunk(11, "First.\n\n");
    let mut printed = String::new();
    let second = chunk(12, "Second.\n");

    // Let each response finish before the UI can poll. Even on a slow terminal
    // the receiver must deliver its final buffered events before being replaced.
    for (body, cursor, delay) in [
        ("data: invalid\n\n", 10, 1),
        ("", 10, 2),
        ("", 10, 4),
        ("", 10, 5),
        ("", 10, 5),
        (&first, 10, 1),
        ("", 11, 2),
        (&format!("{first}{second}"), 11, 1),
    ] {
        app.stream_retry_at = app.stream_retry_at.map(|_| Instant::now());
        app.poll_background().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut lines = BufReader::new(&mut socket).lines();
            let mut last_event_id = None;
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() { break; }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("last-event-id: ") {
                    last_event_id = Some(value.parse::<i64>().unwrap());
                }
            }
            assert_eq!(last_event_id, Some(cursor));
            let response = if cursor == 11 && body.is_empty() {
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            } else {
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}")
            };
            socket.write_all(response.as_bytes()).await.unwrap();
            drop(socket);
            while !app.event_stream.as_ref().unwrap().task.is_finished() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();

        let before = Instant::now();
        app.poll_background().await.unwrap();
        if cursor == 10 && app.last_event_id == Some(11) {
            app.run_stream_commit_tick();
            printed = lines_to_text(&app.take_new_history_lines().expect("streamed prefix"));
            assert!(printed.contains("First."));
        }
        let wait = Duration::from_secs(delay);
        let deadline = app
            .stream_retry_at
            .expect("disconnect should schedule a retry");
        assert!((before + wait..=Instant::now() + wait).contains(&deadline));
        app.poll_background().await.unwrap();
        assert!(app.event_stream.is_none(), "retried before the deadline");
        assert!(lines_to_text(&shell_aux_lines(&app, 80)).contains("Reconnecting"));
    }
    assert_eq!(app.last_event_id, Some(12));
    app.apply_stream_event(event(
        13,
        EventPayload::TurnFinished {
            turn_id: bt_core::TurnId::new(),
            provider: "fixture".to_owned(),
            model: "fixture".to_owned(),
            status: "completed".to_owned(),
            finish_reason: Some("stop".to_owned()),
            latency_ms: 10,
        },
    ));
    printed.push_str(&lines_to_text(
        &app.take_new_history_lines().expect("remaining output"),
    ));
    let redraw = lines_to_text(&app.compose_scrollback_reset_lines());
    for text in [printed, redraw] {
        assert_eq!(text.matches("First.").count(), 1, "{text}");
        assert_eq!(text.matches("Second.").count(), 1, "{text}");
        assert!(text.contains("503"), "{text}");
    }
    assert_eq!(
        app.operator_commands.len(),
        2,
        "one error for each failed read"
    );
}

#[tokio::test]
async fn remote_activation_keeps_transcript_and_next_send_on_selected_branch() {
    let mut app = test_app();
    let selected = app.branch_id;
    let other = BranchId::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    app.client = BelltowerClient::new_with_auth_token(
        format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
        "fixture-token",
    )
    .unwrap();
    let session_id = app.session_id;
    let sibling = |seq, payload| EventEnvelope {
        branch_id: other,
        session_id,
        ..event(seq, payload)
    };
    app.apply_stream_event(sibling(
        1,
        EventPayload::BranchActivated { branch_id: other },
    ));
    app.apply_stream_event(sibling(
        2,
        EventPayload::SessionSettingsUpdated {
            settings_revision_id: 2,
            connection_id: "alternate".into(),
            model_id: Some("alternate-model".into()),
            provider_endpoint: None,
            tool_mode: "extended".into(),
        },
    ));
    app.apply_stream_event(sibling(
        3,
        EventPayload::CompletionChunk {
            llm_call_ordinal: Some(1),
            raw_chunk_index: None,
            deltas: vec![CompletionDelta::AppendText {
                text: "Sibling output.\n".into(),
            }],
        },
    ));
    app.apply_stream_event(sibling(
        4,
        EventPayload::MessageAppended {
            message: assistant_message("Sibling output."),
        },
    ));

    // An ordinary send must still target the conversation the operator sees.
    app.start_send_text("Run the analysis.".into());
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let request: bt_protocol::SendMessageRequest = capture_request_body(&mut socket).await;
    respond_json(
        &mut socket,
        &SendMessageResponse {
            session_id,
            branch_id: request.branch_id,
            outcome: SendMessageOutcome::Dispatched,
        },
    )
    .await;
    app.pending_send.take().unwrap().await.unwrap().unwrap();
    assert_eq!(request.branch_id, selected);
    assert_eq!(app.branch_id, selected);
    assert_eq!(app.effective_model(), "alternate-model");
    assert_eq!(app.last_event_id, Some(4));
    assert!(app.active_turn.completion_text.is_empty());
    assert!(app.messages.is_empty());

    let mut collaborator = Message::text(Role::User, "Same branch.");
    collaborator.participant = Some("Ada".to_owned().try_into().unwrap());
    app.apply_stream_event(event(
        5,
        EventPayload::MessageAppended {
            message: collaborator.clone(),
        },
    ));
    app.apply_stream_event(event(
        6,
        EventPayload::MessageAppended {
            message: request.message.clone(),
        },
    ));
    assert_eq!(app.messages, vec![collaborator, request.message]);
    assert!(app.active_turn.pending_user_message_id.is_none());
    let text = lines_to_text(&app.take_new_history_lines().unwrap());
    assert!(text.contains("Same branch.") && text.contains("Run the analysis."));
    assert!(!text.contains("Sibling output."));
}

#[test]
fn sibling_queue_items_do_not_capture_the_composer_or_show_previews() {
    let mut app = test_app();
    let branch_id = BranchId::new();
    let requested_at = OffsetDateTime::UNIX_EPOCH;
    let turn_id = bt_core::TurnId::new();
    let settings_revision_id = default_settings_revision_id();
    app.apply_queue_inspection(SessionQueueInspection {
        session_id: app.session_id,
        runtime_state: SessionRuntimeState::WaitingOnInput,
        cancel_requested: false,
        pending_steer_count: 0,
        queued_messages: vec![bt_core::QueuedMessageInspection {
            branch_id,
            settings_revision_id,
            enqueued_at: requested_at,
            message: Message::text(Role::User, "Sibling follow-up"),
        }],
        pending_approvals: vec![PendingApprovalInspection {
            request_seq: 1,
            branch_id,
            settings_revision_id,
            requested_at,
            turn_id,
            tool_name: "shell".into(),
            call_id: ToolCallId::new("sibling-shell"),
            request_snapshot: None,
        }],
        pending_inputs: vec![PendingInputInspection {
            request_seq: 2,
            branch_id,
            settings_revision_id,
            requested_at,
            turn_id,
            choices: Vec::new(),
            prompt: "Sibling question".into(),
            call_id: ToolCallId::new("sibling-ask"),
        }],
    });
    assert!(app.runtime_busy_for_controls(), "session is still occupied");
    assert!(app.pending_inputs.is_empty() && app.pending_approvals.is_empty());
    let shell = lines_to_text(&shell_aux_lines(&app, 80));
    assert!(shell.contains("another branch"));
    assert!(!shell.contains("Sibling"));
}

#[tokio::test]
async fn local_branch_selection_replaces_history_and_discards_a_late_refresh() {
    let mut app = test_app();
    let original = app.branch_id;
    let selected = BranchId::new();
    app.handle_paste("unsent draft");
    let page = |seq, text: &str| LoadedTranscript {
        messages: vec![Message::text(Role::User, text)],
        message_seq_ids: vec![Some(seq)],
        last_event_id: Some(seq),
        ..Default::default()
    };
    app.apply_loaded_transcript(page(9, "Original branch"));
    app.pending_message_submissions
        .push_back(super::PendingMessageSubmission {
            message_id: MessageId::new(),
            branch_id: original,
            preview: "Original follow-up".into(),
            handle: tokio::spawn(std::future::pending()),
        });
    assert!(lines_to_text(&shell_aux_lines(&app, 80)).contains("Original follow-up"));
    // The session advanced while the branch selection was loading. Catch up
    // from the selected snapshot even if the previous cursor was newer.
    for outcome in [
        CommandOutcome::BranchSelected {
            branch_id: selected,
            transcript: page(8, "Selected branch"),
            notice: "Switched".into(),
        },
        CommandOutcome::TranscriptRefreshed {
            branch_id: original,
            events: vec![event(
                10,
                EventPayload::MessageAppended {
                    message: Message::text(Role::User, "Late original message"),
                },
            )],
            notice: None,
        },
    ] {
        app.pending_commands.push_back(queued_command(
            "branch fixture",
            None,
            tokio::spawn(async move { Ok(outcome) }),
        ));
        wait_for_front_command(&app).await;
        app.poll_command_completion().await.unwrap();
    }
    assert_eq!(app.branch_id, selected);
    assert_eq!(app.last_event_id, Some(8));
    assert!(!lines_to_text(&shell_aux_lines(&app, 80)).contains("Original follow-up"));
    assert_eq!(app.composer.input, "unsent draft");
    assert_eq!(app.messages.len(), 1);
    let history = lines_to_text(&app.compose_scrollback_reset_lines());
    assert!(history.contains("Selected branch"));
    assert!(!history.contains("Original branch") && !history.contains("Late original message"));
}

#[tokio::test]
async fn shortened_branch_rows_show_sources_without_recalling_a_partial_prompt() {
    let mut app = test_app();
    let host = stalled_host(&mut app).await;
    let sid = app.session_id;
    let mut prompt = event(
        1,
        EventPayload::MessageAppended {
            message: Message::text(Role::User, "beginning of prompt"),
        },
    );
    let mut command = event(
        2,
        EventPayload::OperatorCommandRecorded {
            command_type: "slash_command".into(),
            raw_input: "/new".into(),
            output: "partial command output".into(),
            success: true,
        },
    );
    prompt.session_id = sid;
    command.session_id = sid;
    let sources = [prompt.event_id, command.event_id];
    let server = tokio::spawn(async move {
        let (_, mut socket) = accept_read(&host).await;
        let mut rows = json!([prompt, command]);
        for row in rows.as_array_mut().unwrap() {
            row["deferred"] = json!(true);
        }
        respond_json(&mut socket, &json!({"events":rows,"context":[],"cursor":2})).await;
    });
    let page = super::load_transcript_window(app.client.clone(), sid, app.branch_id, None)
        .await
        .unwrap();
    server.await.unwrap();
    app.apply_loaded_transcript(page);
    let history = lines_to_text(&app.compose_scrollback_reset_lines());
    assert!(history.contains("beginning of prompt"));
    assert!(history.contains("partial command output"));
    assert!(history.contains("/export jsonl"));
    for id in sources {
        assert!(history.contains(&id.to_string()), "{history}");
    }
    app.handle_paste("draft");
    app.browse_input_history(-1);
    assert_eq!(app.composer.input, "draft");
    assert_eq!(app.last_event_id, Some(2));
}

#[tokio::test]
async fn branch_window_opens_once_then_backfills_sparse_commands_without_rewinding_live_work() {
    tokio::time::timeout(Duration::from_secs(5), backfill_sparse_history())
        .await
        .unwrap();
}

async fn backfill_sparse_history() {
    let mut app = test_app();
    let host = stalled_host(&mut app).await;
    let sid = app.session_id;
    let branch = app.branch_id;
    let server = tokio::spawn(async move {
        let path = format!("/sessions/{sid}/branches/{branch}/chat/window");
        for end in (1..=251).rev().step_by(48) {
            let (request, mut socket) = accept_read(&host).await;
            assert_eq!(
                request,
                if end == 251 {
                    path.clone()
                } else {
                    format!("{path}?through={end}")
                }
            );
            let start = (end - 47).max(1);
            let mut events = Vec::new();
            for seq in start..=end {
                let payload = if seq == 1 {
                    EventPayload::OperatorCommandRecorded {
                        command_type: "slash_command".into(),
                        raw_input: "/help".into(),
                        output: "Commands available.".into(),
                        success: true,
                    }
                } else {
                    EventPayload::MessageAppended {
                        message: Message::text(Role::User, format!("Sample {seq}.")),
                    }
                };
                let mut row = json!(event(seq, payload));
                row["session_id"] = json!(sid);
                row["deferred"] = json!(false);
                events.push(row);
            }
            let older = (start > 1).then_some(start - 1);
            let page = json!({"events":events,"context":[],"cursor":end,"older":older});
            respond_json(&mut socket, &page).await;
        }
    });
    let transcript = super::load_transcript_window(app.client.clone(), sid, branch, None)
        .await
        .unwrap();
    app.apply_loaded_transcript(transcript);
    assert_eq!(app.messages.len(), 48);
    app.pending_hard_clear = false;
    app.handle_paste("unsent");
    for _ in 0..48 {
        app.browse_input_history(-1);
    }
    assert_eq!(app.composer.input, "Sample 204.");
    app.browse_input_history(-1);
    while app.messages.len() == 48 {
        app.poll_older_history().await;
        tokio::task::yield_now().await;
    }
    assert_eq!(app.composer.input, "Sample 203.");
    assert!(!app.pending_hard_clear);
    for _ in 0..49 {
        app.browse_input_history(1);
    }
    assert_eq!(app.composer.input, "unsent");
    app.apply_stream_event(event(
        263,
        EventPayload::MessageAppended {
            message: assistant_message("Live reply"),
        },
    ));
    while app.reads.older.is_some() {
        app.load_older_history(false);
        app.poll_older_history().await;
        tokio::task::yield_now().await;
    }
    server.await.unwrap();
    assert_eq!(app.last_event_id, Some(263));
    assert_eq!(app.operator_commands.len(), 1);
    let printed = lines_to_text(&app.compose_scrollback_reset_lines());
    assert_eq!(printed.matches("Sample ").count(), 250);
    assert_eq!(printed.matches("Live reply").count(), 1);
    assert!(printed.find("Commands available.").unwrap() < printed.find("Sample 2.").unwrap());
    assert!(printed.find("Sample 2.").unwrap() < printed.find("Sample 251.").unwrap());
}

#[test]
fn older_page_shows_split_questions_and_calls_reusing_a_live_id() {
    let mut app = test_app();
    app.apply_loaded_transcript(LoadedTranscript {
        messages: vec![tool_result_message(
            "ask",
            "question",
            json!({"response":"Safe mode"}),
        )],
        message_seq_ids: vec![Some(11)],
        older: Some(10),
        last_event_id: Some(14),
        ..Default::default()
    });
    app.show_notice("Switched branch");
    assert!(lines_to_text(&app.compose_scrollback_reset_lines()).contains("/history older"));
    app.apply_stream_event(event(
        15,
        EventPayload::MessageAppended {
            message: tool_result_message("write", "reused", json!({"path":"later.txt"})),
        },
    ));
    app.prepend_history(LoadedTranscript {
        messages: vec![
            assistant_tool_call_message("write", "reused", json!({"path":"first.txt"})),
            tool_result_message("write", "reused", json!({"path":"first.txt"})),
            assistant_tool_call_message("ask", "question", json!({"question":"Which mode?"})),
        ],
        message_seq_ids: vec![Some(3), Some(4), Some(9)],
        ..Default::default()
    });
    let history = lines_to_text(&app.compose_scrollback_reset_lines());
    assert_eq!(history.matches("Which mode?").count(), 1, "{history}");
    assert_eq!(history.matches("Safe mode").count(), 1, "{history}");
    assert!(history.contains("first.txt"), "{history}");
    assert!(!history.contains("/history older"));
    assert!(history.contains("later.txt"), "{history}");
    assert_eq!(app.last_event_id, Some(15));
}

#[test]
fn partial_window_merges_replay_once_even_when_the_snapshot_was_truncated() {
    for truncated in [false, true] {
        let mut app = test_app();
        let chunk = |seq, text: &str| {
            event(
                seq,
                EventPayload::CompletionChunk {
                    llm_call_ordinal: Some(1),
                    raw_chunk_index: None,
                    deltas: vec![CompletionDelta::AppendText { text: text.into() }],
                },
            )
        };
        let mut source = json!(chunk(7, "Start "));
        source["deferred"] = json!(false);
        source["session_id"] = json!(app.session_id);
        app.apply_loaded_transcript(LoadedTranscript {
            last_event_id: Some(10),
            partial: Some(bt_protocol::ChatPartialReply {
                event: serde_json::from_value(source).unwrap(),
                llm_call_ordinal: 1,
                text: "Start ".into(),
                reasoning: String::new(),
                summary: String::new(),
                truncated,
            }),
            ..Default::default()
        });
        assert_eq!(app.active_turn.completion_text, "Start ");
        app.apply_stream_event(chunk(9, "ignored"));
        app.apply_stream_event(chunk(12, "end."));
        let canonical = if truncated {
            "Start missing end."
        } else {
            "Start end."
        };
        app.apply_stream_event(event(
            13,
            EventPayload::CompletionFinished {
                llm_call_ordinal: 1,
                provider: "test".into(),
                model: "local".into(),
                serving_provider: None,
                finish_reason: "Stop".into(),
                usage: TokenUsage::unavailable(),
                cost: None,
                latency_ms: 1,
            },
        ));
        app.apply_stream_event(event(
            14,
            EventPayload::MessageAppended {
                message: assistant_message(canonical),
            },
        ));
        let printed = lines_to_text(&app.compose_scrollback_reset_lines());
        assert_eq!(printed.matches("Start").count(), 1, "{printed}");
        assert_eq!(printed.matches("end.").count(), 1, "{printed}");
        assert_eq!(printed.contains("missing"), truncated);
        assert!(!printed.contains("ignored"));
    }
}

#[tokio::test]
async fn refresh_and_failed_send_replay_cannot_skip_buffered_chunks_or_terminal_events() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    for failed_send in [false, true] {
        let mut app = test_app();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        app.client = BelltowerClient::new_with_auth_token(
            format!("http://{}/", listener.local_addr().unwrap())
                .parse()
                .unwrap(),
            "fixture-token",
        )
        .unwrap();
        app.last_metadata_refresh = Instant::now();
        let chunk = |seq, text: &str| {
            event(
                seq,
                EventPayload::CompletionChunk {
                    llm_call_ordinal: Some(1),
                    raw_chunk_index: None,
                    deltas: vec![CompletionDelta::AppendText { text: text.into() }],
                },
            )
        };
        app.apply_stream_event(event(
            9,
            EventPayload::MessageAppended {
                message: Message::text(Role::User, "Question"),
            },
        ));
        app.apply_stream_event(chunk(10, "Recovered "));
        assert!(app.active_turn.live);
        if failed_send {
            // Failure of the HTTP acknowledgement can follow the first SSE chunk.
            app.pending_send = Some(tokio::spawn(async { Err("lost acknowledgement".into()) }));
            while !app.pending_send.as_ref().unwrap().is_finished() {
                tokio::task::yield_now().await;
            }
            app.poll_send_completion().await.unwrap();
        } else {
            app.request_transcript_refresh(None);
        }
        let mut next = chunk(11, "output.\n");
        next.session_id = app.session_id;
        let mut finished = event(
            12,
            EventPayload::TurnFinished {
                turn_id: bt_core::TurnId::new(),
                provider: "fixture".into(),
                model: "fixture".into(),
                status: "completed".into(),
                finish_reason: Some("stop".into()),
                latency_ms: 20,
            },
        );
        finished.session_id = app.session_id;
        // The first page stops before the terminal event. Both can also arrive
        // over SSE while refresh is completing, and must render only once.
        for (cursor, envelope) in [(10, next.clone()), (11, finished.clone())] {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut lines = BufReader::new(&mut socket).lines();
            let path = format!("GET /sessions/{}/events ", app.session_id);
            assert!(lines.next_line().await.unwrap().unwrap().starts_with(&path));
            let mut saw_cursor = false;
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
                saw_cursor |= line.eq_ignore_ascii_case(&format!("last-event-id: {cursor}"));
            }
            assert!(saw_cursor);
            respond_json(
                &mut socket,
                &bt_protocol::SessionEventsResponse {
                    session_id: app.session_id,
                    events: vec![envelope],
                    last_seq_id: Some(12),
                },
            )
            .await;
        }
        wait_for_front_command(&app).await;
        app.apply_stream_event(next);
        assert_eq!(app.last_event_id, Some(11));
        app.poll_command_completion().await.unwrap();
        assert_eq!(app.last_event_id, Some(12));
        app.apply_stream_event(finished);
        assert!(!app.active_turn.live);
        assert_eq!(app.last_event_id, Some(12));
        let printed = lines_to_text(&app.take_new_history_lines().expect("flushed reply"));
        assert_eq!(printed.matches("Recovered output.").count(), 1, "{printed}");
        assert_eq!(printed.matches("Recovered").count(), 1);
        assert_eq!(printed.matches("output.").count(), 1);
    }
}

async fn submission_fixture() -> (ChatApp, tokio::net::TcpListener) {
    let mut app = test_app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    app.client = BelltowerClient::new_with_auth_token(
        format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
        "fixture-token",
    )
    .unwrap();
    app.last_metadata_refresh = Instant::now();
    (app, listener)
}

async fn capture_submission(
    listener: &tokio::net::TcpListener,
) -> (tokio::net::TcpStream, bt_protocol::SendMessageRequest) {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = capture_request_body(&mut socket).await;
        (socket, request)
    })
    .await
    .unwrap()
}

async fn answer_empty_refresh(app: &mut ChatApp, listener: &tokio::net::TcpListener) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let session_id = app.session_id;
    let (mut refresh, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut reader = BufReader::new(&mut refresh).lines();
    assert!(
        reader
            .next_line()
            .await
            .unwrap()
            .unwrap()
            .starts_with("GET ")
    );
    while !reader.next_line().await.unwrap().unwrap().is_empty() {}
    respond_json(
        &mut refresh,
        &bt_protocol::SessionEventsResponse {
            session_id,
            events: vec![],
            last_seq_id: None,
        },
    )
    .await;
    wait_for_front_command(app).await;
    app.poll_command_completion().await.unwrap();
}

#[tokio::test]
async fn retry_lost_message_response_reuses_exact_receipt_until_dropped() {
    use tokio::io::AsyncWriteExt;
    let (mut app, listener) = submission_fixture().await;
    let session_id = app.session_id;
    let original = app.branch_id;
    let body = "Measure ΔT\nfor all wells.";
    app.handle_paste(body);
    app.send_input().await.unwrap();
    let (socket, first) = capture_submission(&listener).await;
    // The server accepted this exact request but the reply never arrived.
    drop(socket);
    finish_foreground_submission(&mut app).await;
    assert_eq!(app.composer.input, body);
    assert_eq!(app.composer.cursor, body.len());
    assert!(!app.active_turn.live);
    // Only a read may follow a lost acknowledgement without a new Enter.
    answer_empty_refresh(&mut app, &listener).await;

    app.active_turn.live = true;
    app.send_input().await.unwrap();
    let (socket, retry) = capture_submission(&listener).await;
    assert_eq!(retry, first);
    app.handle_paste("new edit");
    drop(socket);
    finish_background_submission(&mut app).await;
    assert_eq!(app.composer.input, "new edit");
    assert_eq!(app.composer.kill_buffer, body);

    app.composer.input.clear();
    app.composer.cursor = 0;
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    app.send_input().await.unwrap();
    let (mut socket, again) = capture_submission(&listener).await;
    assert_eq!(again, first);
    let error = serde_json::to_string(&bt_protocol::ErrorEnvelope::new(
        ErrorClass::Protocol,
        "message_dropped",
        "Queue cleared.",
        false,
    ))
    .unwrap();
    socket
        .write_all(
            format!(
                "HTTP/1.1 410 Gone\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{error}",
                error.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    finish_background_submission(&mut app).await;
    assert_eq!(app.composer.input, body);
    app.send_input().await.unwrap();
    let (mut socket, fresh) = capture_submission(&listener).await;
    assert_ne!(fresh.message.message_id, first.message.message_id);
    assert_eq!(fresh.branch_id, original);
    respond_json(
        &mut socket,
        &SendMessageResponse {
            session_id,
            branch_id: original,
            outcome: SendMessageOutcome::Queued { position: 1 },
        },
    )
    .await;
    finish_background_submission(&mut app).await;
    assert!(app.composer.input.is_empty());
}

async fn finish_background_submission(app: &mut ChatApp) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !app
            .pending_message_submissions
            .front()
            .unwrap()
            .handle
            .is_finished()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    app.poll_message_submission_completion().await.unwrap();
}

#[tokio::test]
async fn retry_receipt_requires_same_chat_branch_and_text_and_retires_on_ack() {
    let (mut app, listener) = submission_fixture().await;
    let session = app.session_id;
    let branch = app.branch_id;
    let other = BranchId::new();
    let text = "Plot all wells";
    app.active_turn.live = true;
    app.start_send_text(text.into());
    let (socket, first) = capture_submission(&listener).await;
    app.branch_id = other;
    drop(socket);
    finish_background_submission(&mut app).await;
    assert!(app.composer.input.is_empty());
    assert!(app.composer.kill_buffer.is_empty());

    for (session_id, branch_id, input, retry) in [
        (session, other, text, false),
        (SessionId::new(), branch, text, false),
        (session, branch, "Plot one well", false),
        (session, branch, text, true),
        (session, branch, text, false),
    ] {
        app.session_id = session_id;
        app.branch_id = branch_id;
        app.active_turn.live = !retry;
        app.handle_paste(input);
        app.send_input().await.unwrap();
        let (mut socket, request) = capture_submission(&listener).await;
        assert_eq!(request.branch_id, branch_id);
        assert_eq!(request.message.text_parts().next(), Some(input));
        if retry {
            assert_eq!(request, first);
        } else {
            assert_ne!(request.message.message_id, first.message.message_id);
        }
        respond_json(
            &mut socket,
            &SendMessageResponse {
                session_id,
                branch_id,
                outcome: SendMessageOutcome::Dispatched,
            },
        )
        .await;
        finish_background_submission(&mut app).await;
        // Re-acknowledging a completed turn won't trigger a new stream event.
        assert_eq!(app.active_turn.live, !retry);
        assert!(app.active_turn.pending_user_message_id.is_none());
        assert!(app.composer.input.is_empty());
    }
}

async fn finish_foreground_submission(app: &mut ChatApp) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !app.pending_send.as_ref().unwrap().is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    app.poll_send_completion().await.unwrap();
}

#[tokio::test]
async fn retry_during_submission_posts_once_until_ack_or_failure() {
    for accepted in [true, false] {
        let (mut app, listener) = submission_fixture().await;
        let text = "Plot all wells";
        app.handle_paste(text);
        app.send_input().await.unwrap();
        let (mut original, first) = capture_submission(&listener).await;
        app.handle_paste(text);
        app.send_input().await.unwrap();
        // Neither response order can restore a stale draft if the second
        // Enter cannot start a second POST while the first is unconfirmed.
        assert!(app.pending_message_submissions.is_empty());
        let ack = SendMessageResponse {
            session_id: app.session_id,
            branch_id: app.branch_id,
            outcome: SendMessageOutcome::Queued { position: 1 },
        };
        if accepted {
            respond_json(&mut original, &ack).await;
        }
        drop(original);
        finish_foreground_submission(&mut app).await;
        assert!(!app.active_turn.live);
        assert!(app.active_turn.pending_user_message_id.is_none());
        if !accepted {
            assert_eq!(app.composer.input, text);
            // The failure schedules a read. Complete it before the explicit retry.
            answer_empty_refresh(&mut app, &listener).await;
            app.send_input().await.unwrap();
            let (mut retry, second) = capture_submission(&listener).await;
            assert_eq!(first, second);
            app.handle_paste(text);
            app.send_input().await.unwrap();
            assert_eq!(app.pending_message_submissions.len(), 1);
            respond_json(&mut retry, &ack).await;
            finish_background_submission(&mut app).await;
        }
        assert!(app.composer.input.is_empty());
        assert!(app.composer.kill_buffer.is_empty());
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn retry_after_journal_confirmation_is_an_intentional_new_message() {
    let (mut app, listener) = submission_fixture().await;
    app.active_turn.live = true;
    let text = "Plot all wells";
    app.start_send_text(text.into());
    let (socket, first) = capture_submission(&listener).await;
    app.apply_stream_event(event(
        7,
        EventPayload::MessageAppended {
            message: first.message.clone(),
        },
    ));
    drop(socket);
    finish_background_submission(&mut app).await;
    assert!(app.composer.input.is_empty());
    app.start_send_text(text.into());
    let (mut socket, next) = capture_submission(&listener).await;
    assert_ne!(first.message.message_id, next.message.message_id);
    respond_json(
        &mut socket,
        &SendMessageResponse {
            session_id: app.session_id,
            branch_id: app.branch_id,
            outcome: SendMessageOutcome::Queued { position: 1 },
        },
    )
    .await;
    finish_background_submission(&mut app).await;
}

#[tokio::test]
async fn retry_restores_chat_behind_question_and_menu_without_inserting_an_answer() {
    for menu in [false, true] {
        let (mut app, listener) = submission_fixture().await;
        app.active_turn.live = true;
        let text = "Plot all wells";
        app.start_send_text(text.into());
        let (socket, _) = capture_submission(&listener).await;
        // A question may arrive behind an already-open command menu.
        if menu {
            app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
            assert!(app.bottom_shell.menu_draft.is_some());
        }
        let mut queue = question_queue(&app);
        app.apply_queue_inspection(queue.clone());
        if !menu {
            app.handle_paste("my answer");
            app.composer.kill_buffer = "answer fragment".into();
        }
        drop(socket);
        finish_background_submission(&mut app).await;
        let answer = app
            .bottom_shell
            .menu_draft
            .as_ref()
            .unwrap_or(&app.composer);
        assert_eq!(answer.input, if menu { "" } else { "my answer" });
        assert_eq!(
            answer.kill_buffer,
            if menu { "" } else { "answer fragment" }
        );
        queue.pending_inputs.clear();
        queue.runtime_state = SessionRuntimeState::Working;
        app.apply_queue_inspection(queue);
        if menu {
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            app.flush_pending_escape_prefix_if_expired(
                Instant::now() + ESCAPE_PREFIX_TIMEOUT + Duration::from_millis(1),
            );
        }
        assert_eq!(app.composer.input, text);
        assert_eq!(app.composer.cursor, text.len());
        assert_eq!(
            app.composer.kill_buffer,
            if menu { "" } else { "my answer" }
        );
    }
}
