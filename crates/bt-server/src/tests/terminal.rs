use super::*;

#[cfg(unix)]
#[tokio::test]
async fn terminal_preserves_shell_state_and_records_the_display_on_the_owners_branch() {
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let client = Client::new();
    let work = TempDir::new().unwrap();
    std::fs::create_dir(work.path().join("notes")).unwrap();
    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&json!({"project_root":work.path(),"connection_id":"openai"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = created.session.session_id;
    let branch = created.branch.branch_id;
    let path = format!("sessions/{session}/terminal");
    let mut display = server
        .request(&client, Method::POST, &path)
        .json(&json!({"branch_id":branch,"participant":"Ada","cols":80,"rows":24}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mut bytes = Vec::new();
    while !bytes.contains(&b'\n') {
        bytes.extend(display.chunk().await.unwrap().unwrap());
    }
    let first = bytes.split(|c| *c == b'\n').next().unwrap();
    let ready = serde_json::from_slice::<Value>(first).unwrap();
    assert_eq!(ready["offline"], false);
    let id = ready["id"].as_str().unwrap().to_owned();
    let post = |actor: &str, mut action: Value| {
        action["branch_id"] = json!(branch);
        action["participant"] = json!(actor);
        server
            .request(&client, Method::POST, &format!("{path}/{id}"))
            .json(&action)
            .send()
    };
    assert_eq!(
        post("Lin", json!({"action":"input","text":"exit\n"}))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post("Ada", json!({"action":"resize","cols":89,"rows":31}))
            .await
            .unwrap()
            .status(),
        StatusCode::ACCEPTED
    );
    // Synchronize through a file instead of the PTY so the readiness marker
    // cannot be confused with the shell echoing the command itself.
    let hidden = "stty -echo && touch ready && read -r private && unset private && stty echo\n";
    assert_eq!(
        post("Ada", json!({"action":"input","text":hidden}))
            .await
            .unwrap()
            .status(),
        StatusCode::ACCEPTED
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !work.path().join("ready").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    for line in [
        "non-echoed-terminal-fixture",
        "cd notes && export LABEL=working",
        "test -t 0 && printf '%s:%s\\n' \"$LABEL\" \"$(stty size)\" > result; cat result; exit",
    ] {
        assert_eq!(
            post("Ada", json!({"action":"input","text":format!("{line}\n")}))
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );
    }
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        // Inspect the journal as soon as the close frame arrives, before EOF.
        while !bytes.ends_with(b"\"Shell exited\"}\n") {
            bytes.extend(display.chunk().await.unwrap().expect("close frame"));
        }
    })
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(work.path().join("notes/result")).unwrap(),
        "working:31 89\n"
    );
    let frames: Vec<Value> = bytes
        .split(|c| *c == b'\n')
        .filter(|f| !f.is_empty())
        .map(|f| serde_json::from_slice(f).unwrap())
        .collect();
    assert_eq!(frames.last().unwrap()["closed"], "Shell exited");
    let screen: Vec<_> = frames.iter().filter_map(|f| f["output"].as_str()).collect();
    assert!(!screen.is_empty());
    let events = api_client(&server)
        .all_session_events(session)
        .await
        .unwrap();
    let ops: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::OperatorCommandRecorded {
                command_type,
                raw_input,
                output,
                ..
            } if raw_input == &id => Some((command_type.as_str(), output.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(ops.first().unwrap().0, "terminal.open");
    assert_eq!(
        serde_json::from_str::<Value>(ops[0].1).unwrap()["offline"],
        ready["offline"]
    );
    assert_eq!(ops.last().unwrap(), &("terminal.close", "Shell exited"));
    assert_eq!(
        ops.iter().filter(|(k, _)| *k == "terminal.close").count(),
        1
    );
    assert!(display.chunk().await.unwrap().is_none());
    let evidence: Vec<_> = ops
        .iter()
        .filter_map(|(k, v)| (*k == "terminal.output").then_some(*v))
        .collect();
    assert_eq!(screen, evidence);
    // Frames are independently encoded. Hidden input must stay absent even
    // when its bytes would straddle two reads from the PTY.
    let mut decoded = Vec::new();
    for chunk in screen {
        base64::engine::general_purpose::STANDARD
            .decode_vec(chunk, &mut decoded)
            .unwrap();
    }
    let text = String::from_utf8_lossy(&decoded);
    assert!(text.contains("working:31 89"));
    assert!(!text.contains("non-echoed-terminal-fixture"));
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("non-echoed-terminal-fixture")
    );
    assert_eq!(
        post("Ada", json!({"action":"close"}))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}
