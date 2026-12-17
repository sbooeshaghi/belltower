use super::*;
use bt_core::MessagePart;
use std::time::Instant;

fn tool_message(branch: &BranchRecord, bytes: usize) -> EventEnvelope {
    EventEnvelope::new(
        branch.session_id,
        branch.branch_id,
        SpanKind::Tool,
        EventPayload::MessageAppended {
            message: Message::from_part(
                Role::Tool,
                MessagePart::ToolResult {
                    result: ToolResultEnvelope {
                        call_id: ToolCallId::new("measurement"),
                        tool_name: "shell".into(),
                        output: serde_json::json!({"stdout":"x".repeat(bytes),"status":0}),
                        duration_ms: Some(1),
                        is_error: false,
                        images: vec![],
                    },
                },
            ),
        },
    )
}

// Isolate the first window from fixture and replay allocations in the RSS measurement.
#[test]
#[ignore = "manual SQLite history benchmark"]
fn history_profile() {
    const DB: &str = "BT_HISTORY_PROFILE_DB";
    if let Some(path) = std::env::var_os(DB) {
        let start = Instant::now();
        let store = SqliteSessionStore::open(path).unwrap();
        let session = store.list_sessions().unwrap().pop().unwrap().session_id;
        let branch = store.load_branches(session).unwrap()[0].branch_id;
        let page = store.chat_window(session, Some(branch), None).unwrap();
        assert_eq!(page.events.len(), 48);
        let bytes = serde_json::to_vec(&page).unwrap().len();
        println!("cold_open={:?} window_bytes={bytes}", start.elapsed());
        return;
    }
    for (count, size) in [(96, 1024), (2048, 1024), (2048, 256 * 1024)] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let mut store = SqliteSessionStore::open(&path).unwrap();
        let (parent, branch) = sample_session();
        let sid = parent.session_id;
        store.create_session(&parent, &branch).unwrap();
        for _ in 0..(count - 48) / 16 {
            let rows = (0..16)
                .map(|_| tool_message(&branch, 1024))
                .collect::<Vec<_>>();
            store.append_events(&rows).unwrap();
        }
        for _ in 0..48 {
            store.append_event(&tool_message(&branch, size)).unwrap();
        }
        drop(store);
        println!(
            "events={count} tail_tool_bytes={size} db_bytes={}",
            path.metadata().unwrap().len()
        );
        let exe = std::env::current_exe().unwrap();
        let mut child = if std::env::var_os("BT_HISTORY_RSS").is_some()
            && cfg!(any(target_os = "macos", target_os = "linux"))
            && std::path::Path::new("/usr/bin/time").exists()
        {
            let mut time = std::process::Command::new("/usr/bin/time");
            time.arg(if cfg!(target_os = "macos") {
                "-l"
            } else {
                "-v"
            })
            .arg(exe);
            time
        } else {
            std::process::Command::new(exe)
        };
        assert!(
            child
                .args(["history_profile", "--ignored", "--nocapture"])
                .env(DB, &path)
                .status()
                .unwrap()
                .success()
        );

        let mut store = SqliteSessionStore::open(&path).unwrap();
        let start = Instant::now();
        let mut cursor = None;
        let mut seen = 0;
        loop {
            let page = store
                .chat_window(sid, Some(branch.branch_id), cursor)
                .unwrap();
            seen += page.events.len();
            let Some(older) = page.older else {
                break;
            };
            assert!(cursor.is_none_or(|end| older < end));
            cursor = Some(older);
        }
        assert_eq!(seen, count);
        let paging = start.elapsed();
        let start = Instant::now();
        let replay = store.load_all_events(sid).unwrap();
        assert_eq!(replay.len(), count);
        let head = replay.last().unwrap().seq_id.unwrap();
        let replay_time = start.elapsed();
        drop(replay);
        let mut children = Vec::new();
        for _ in 0..4 {
            let (child, b) = child_session(&parent, &branch);
            let [requested, started, handoff, spawned] =
                child_spawn_events(&parent, &branch, &child, &b);
            store
                .commit_child_session_spawn(&child, &b, &requested, &started, &handoff, &spawned)
                .unwrap();
            children.push(b);
        }
        let start = Instant::now();
        let catchup = store.load_events_after(sid, Some(head), 48).unwrap();
        assert_eq!(catchup.len(), 8);
        let reconnect = start.elapsed();
        let writers = children
            .iter()
            .map(|_| SqliteSessionStore::open(&path).unwrap())
            .collect::<Vec<_>>();
        let start = Instant::now();
        std::thread::scope(|scope| {
            for (mut writer, b) in writers.into_iter().zip(&children) {
                scope.spawn(move || {
                    for _ in 0..48 {
                        writer.append_event(&tool_message(b, 1024)).unwrap();
                    }
                });
            }
        });
        let writes = start.elapsed();
        let start = Instant::now();
        for target in children.iter().chain([&branch]).cycle().take(20) {
            let page = store
                .chat_window(target.session_id, Some(target.branch_id), None)
                .unwrap();
            assert_eq!(page.events.len(), 48);
            assert!(
                page.events
                    .iter()
                    .all(|e| e.session_id == target.session_id)
            );
        }
        println!(
            "paging={paging:?} replay={replay_time:?} reconnect8={reconnect:?} writes4x48={writes:?} switch20={:?}",
            start.elapsed()
        );
    }
}

#[test]
fn branch_window_caps_records_and_backfills_the_original_lineage() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, mut branch) = sample_session();
    branch.summary = Some("🧪".repeat(20_000));
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let bid = branch.branch_id;
    let text = "δ".repeat(100_000);
    let event = |payload| EventEnvelope::new(sid, bid, SpanKind::Agent, payload);
    let prompt = event(EventPayload::MessageAppended {
        message: Message::text(Role::User, &text),
    });
    let first = store.append_event(&prompt).unwrap();
    for _ in 0..45 {
        store.append_event(&tool_message(&branch, 32)).unwrap();
    }
    let call = event(EventPayload::MessageAppended {
        message: Message::from_part(
            Role::Assistant,
            MessagePart::ToolCall {
                call: bt_core::ToolCall {
                    call_id: "measurement".into(),
                    tool_name: "shell".into(),
                    arguments: serde_json::json!({"command": text}),
                },
            },
        ),
    });
    let result = tool_message(&branch, 512 * 1024);
    let command = event(EventPayload::OperatorCommandRecorded {
        command_type: "shell".into(),
        raw_input: text.clone(),
        output: text.clone(),
        success: false,
    });
    for e in [&call, &result, &command] {
        store.append_event(e).unwrap();
    }
    let page = store.chat_window(sid, Some(bid), None).unwrap();
    assert_eq!(page.events.len(), 48);
    assert_eq!(page.older, Some(first));
    assert!(page.events[..45].iter().all(|e| !e.deferred));
    assert!(page.events[45..].iter().all(|e| e.deferred));
    assert!(serde_json::to_vec(&page).unwrap().len() < 64 * 1024);
    let message_part =
        |row: usize| page.events[row].payload["MessageAppended"]["message"]["parts"][0].clone();
    assert_eq!(
        message_part(45)["ToolCall"]["call"]["call_id"],
        "measurement"
    );
    assert_eq!(
        message_part(46)["ToolResult"]["result"]["call_id"],
        "measurement"
    );
    assert_eq!(
        message_part(46)["ToolResult"]["result"]["output"]["status"],
        0
    );
    assert_eq!(
        page.events[47].payload["OperatorCommandRecorded"]["success"],
        false
    );
    let older = store.chat_window(sid, Some(bid), page.older).unwrap();
    assert_eq!(older.events.len(), 1);
    assert_eq!(older.events[0].event_id, prompt.event_id);
    assert!(older.events[0].deferred && older.older.is_none());
    assert!(
        older
            .branch_summary
            .unwrap()
            .ends_with("[handoff shortened]")
    );
    assert_eq!(
        older.events[0].payload["MessageAppended"]["message"]["parts"][0]["Text"]["text"],
        "δ".repeat(2048)
    );
    for source in [&prompt, &call, &result, &command] {
        let full = store.load_event(sid, source.event_id).unwrap().unwrap();
        assert_eq!(full.payload, source.payload);
    }
}

#[test]
fn byte_limited_replay_delivers_an_oversized_event_once_and_advances() {
    let mut store = SqliteSessionStore::open_in_memory().unwrap();
    let (session, branch) = sample_session();
    store.create_session(&session, &branch).unwrap();
    let sid = session.session_id;
    let rows = [32, 4 * 1024 * 1024 + 1, 42].map(|len| tool_message(&branch, len));
    store.append_events(&rows).unwrap();
    let mut cursor = None;
    for expected in rows {
        let (page, head) = store.event_page(sid, cursor, 500).unwrap();
        assert_eq!(head, Some(3));
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].event_id, expected.event_id);
        assert_eq!(page[0].payload, expected.payload);
        assert!(page[0].seq_id > cursor);
        cursor = page[0].seq_id;
    }
    let (empty, head) = store.event_page(sid, cursor, 500).unwrap();
    assert!(empty.is_empty());
    assert_eq!(head, cursor);
}
