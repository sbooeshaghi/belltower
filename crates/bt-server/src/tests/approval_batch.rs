use super::*;

#[derive(Clone, Default)]
struct Weather {
    model_inputs: Arc<Mutex<Vec<Value>>>,
    fetches: Arc<AtomicUsize>,
    searches: Arc<AtomicUsize>,
}

const SOURCE: &str = "https://1.1.1.1/berkeley";

async fn weather_model(
    State(weather): State<Weather>,
    Json(request): Json<Value>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let has_results = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role"] == "tool");
    weather.model_inputs.lock().unwrap().push(request);
    let (delta, finish) = if has_results {
        (json!({"content":"The two sources agree."}), "stop")
    } else {
        let call = |index, id, name, args: Value| {
            json!({
                "index": index, "id": id, "type": "function",
                "function": {"name": name, "arguments": args.to_string()}
            })
        };
        (
            json!({"tool_calls": [
                call(0, "fetch", "web_fetch", json!({"url": SOURCE, "save_to": null})),
                call(1, "search", "web_search", json!({"query": "Berkeley weather"}))
            ]}),
            "tool_calls",
        )
    };
    let chunks = [
        json!({"choices":[{"delta":delta,"finish_reason":finish}]}).to_string(),
        "[DONE]".to_owned(),
    ];
    Sse::new(futures_util::stream::iter(
        chunks.map(|c| Ok(Event::default().data(c))),
    ))
}

async fn fixture_fetch(State(weather): State<Weather>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["urls"], json!([SOURCE]));
    weather.fetches.fetch_add(1, Ordering::SeqCst);
    Json(json!({"results":[{"url":SOURCE,"text":"Berkeley station measured 18 C."}]}))
}

async fn fixture_search(State(weather): State<Weather>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["input"], "Berkeley weather");
    weather.searches.fetch_add(1, Ordering::SeqCst);
    Json(json!({
        "status": "completed",
        "output": [{
            "type": "web_search_call", "status": "completed",
            "action": {"type": "search", "sources": [{
                "type": "url", "url": "https://example.org/berkeley-observations", "title": "Station log"
            }]}
        }]
    }))
}

#[tokio::test]
async fn each_completion_and_web_dispatch_uses_the_current_key() {
    let dir = TempDir::new().unwrap();
    let key = dir.path().join("fixture.key");
    std::fs::write(&key, "first").unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let calls = observed.clone();
    let rotating_key = key.clone();
    let router = Router::new()
        .route("/v1/chat/completions", post(weather_model))
        .route("/v1/contents", post(fixture_fetch))
        .route("/v1/responses", post(fixture_search))
        .with_state(Weather::default())
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let calls = calls.clone();
                let key = rotating_key.clone();
                async move {
                    let token = request
                        .headers()
                        .get("authorization")
                        .or_else(|| request.headers().get("x-api-key"))
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .trim_start_matches("Bearer ")
                        .to_owned();
                    {
                        let mut calls = calls.lock().unwrap();
                        calls.push(token);
                        std::fs::write(
                            key,
                            ["second", "third", "fourth", "retired"][calls.len() - 1],
                        )
                        .unwrap();
                    }
                    next.run(request).await
                }
            },
        ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut config = config_for_mock_provider(&url);
    let source = vec![format!("file:{}", key.display())];
    let local = config
        .connections
        .iter_mut()
        .find(|c| c.id == ConnectionId::new("local"))
        .unwrap();
    local.auth_sources = source.clone();
    for backend in &mut config.web.backends {
        backend.id = format!("rotate-{}", backend.id);
        backend.base_url = url.parse().unwrap();
        backend.auth_sources = source.clone();
        backend.enabled = true;
    }
    config.web.search_backend = Some("rotate-openai".into());
    config.web.fetch_backend = "rotate-exa".into();
    let server = spawn_server(config).await;
    let api = api_client(&server);
    let chat = api
        .create_session(&CreateSessionRequest {
            request_id: None,
            project_root: server.project_root.clone(),
            connection_id: ConnectionId::new("local"),
            execution: None,
            approval_mode: Some("auto".into()),
            model_id: None,
            tool_mode: Some(bt_core::SessionToolMode::Extended),
            display_name: None,
            objective: None,
            budget: None,
        })
        .await
        .unwrap();
    let id = chat.session.session_id;
    api.send_message(
        id,
        &SendMessageRequest {
            branch_id: chat.branch.branch_id,
            message: Message::text(Role::User, "Check the weather."),
        },
    )
    .await
    .unwrap();
    settle(&api, id).await;
    service.abort();
    assert_eq!(
        *observed.lock().unwrap(),
        ["first", "second", "third", "fourth"]
    );
}

#[tokio::test]
async fn two_clients_resume_weather_batch_after_restart_and_export_both_results() {
    let weather = Weather::default();
    let router = Router::new()
        .route("/v1/models", get(|| async { Json(json!({"data":[]})) }))
        .route("/v1/chat/completions", post(weather_model))
        .route("/v1/contents", post(fixture_fetch))
        .route("/v1/responses", post(fixture_search))
        .with_state(weather.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("live.sqlite");
    let key = directory.path().join("test-key");
    std::fs::write(&key, "fixture-only").unwrap();
    let mut config = config_for_mock_provider(&url);
    for backend in &mut config.web.backends {
        backend.id = format!("fixture-{}", backend.id);
        backend.base_url = url.parse().unwrap();
        backend.auth_sources = vec![format!("file:{}", key.display())];
        backend.enabled = true;
    }
    config.web.search_backend = Some("fixture-openai".into());
    config.web.fetch_backend = "fixture-exa".into();
    let first_server = spawn_server_with_database_path(config.clone(), &db).await;
    let api = api_client(&first_server);
    let create = CreateSessionRequest {
        request_id: None,
        project_root: directory.path().display().to_string(),
        connection_id: ConnectionId::new("local"),
        execution: None,
        approval_mode: Some("prompt".into()),
        model_id: None,
        tool_mode: Some(bt_core::SessionToolMode::Extended),
        display_name: None,
        objective: None,
        budget: None,
    };
    let chat = api.create_session(&create).await.unwrap();
    let id = chat.session.session_id;
    api.send_message(
        id,
        &SendMessageRequest {
            branch_id: chat.branch.branch_id,
            message: Message::text(
                Role::User,
                "Check the Berkeley weather against two sources.",
            ),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        settle(&api, id).await,
        SessionRuntimeState::WaitingOnApproval
    );
    let proposals: Vec<_> = api
        .session_messages(id)
        .await
        .unwrap()
        .messages
        .into_iter()
        .filter_map(|message| message.tool_call().map(|call| call.call_id.clone()))
        .collect();
    assert_eq!(proposals, ["fetch", "search"]);
    let original = first_server.runtime.task_pending_approvals(id).unwrap();
    assert_eq!(original.len(), 1);
    let paused = original[0].turn_id.expect("approval belongs to a turn");
    assert_paused_stop_conflicts(&first_server, id, chat.branch.branch_id, paused).await;
    drop(first_server);
    let server = spawn_server_with_database_path(config.clone(), &db).await;
    let (sina, fil) = (Client::new(), Client::new());
    let approvals = format!("sessions/{id}/approvals");
    for client in [&sina, &fil] {
        let current: Vec<bt_core::EventEnvelope> = server
            .request(client, Method::GET, &approvals)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(current, original);
    }
    let window: bt_core::ChatWindowResponse = server
        .request(&sina, Method::GET, &format!("sessions/{id}/chat/window"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let visible = window
        .events
        .iter()
        .chain(&window.context)
        .find(|event| event.event_id == original[0].event_id)
        .unwrap();
    let call_id = &visible.attributes["tool.request_event_id"];
    assert_eq!(call_id, &original[0].attributes["tool.request_event_id"]);
    let call: bt_core::EventEnvelope = server
        .request(
            &sina,
            Method::GET,
            &format!("sessions/{id}/chat/events/{}", call_id.as_str().unwrap()),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(json!(call.event_id), *call_id);
    assert!(
        matches!(&call.payload, bt_core::EventPayload::ToolCallRequested { tool_name, .. } if tool_name == "web_fetch")
    );
    assert_eq!(call.turn_id, original[0].turn_id);
    assert!(call.seq_id < original[0].seq_id);
    let seq = original[0].seq_id.unwrap();
    let decide = |client: &Client, name: &str, request_seq: i64, choice: &str| {
        let path = format!("sessions/{id}/approve");
        let body = json!({
            "call_id": "fetch", "tool_name": "web_fetch", "request_seq":request_seq,"automatic_for_chat":true,
            "decision": { (choice): {
                "decided_at": time::OffsetDateTime::now_utc(), "decided_by": name,
                "scope": "Once", "source": {"kind": "human"}
            }}
        });
        server
            .request(client, Method::POST, &path)
            .json(&body)
            .send()
    };
    assert_eq!(
        decide(&fil, "Fil", seq - 1, "Approved")
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        decide(&fil, "Fil", seq, "Denied").await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert!(!server.runtime.session_approval_is_auto(id));
    let (sina_decision, fil_decision) = tokio::join!(
        decide(&sina, "Sina", seq, "Approved"),
        decide(&fil, "Fil", seq, "Approved")
    );
    let winner = match (
        sina_decision.unwrap().status(),
        fil_decision.unwrap().status(),
    ) {
        (StatusCode::ACCEPTED, StatusCode::NOT_FOUND) => "Sina",
        (StatusCode::NOT_FOUND, StatusCode::ACCEPTED) => "Fil",
        responses => {
            panic!("expected one accepted decision and one stale decision, got {responses:?}")
        }
    };
    let api = api_client(&server);
    settle(&api, id).await;
    assert!(server.runtime.session_approval_is_auto(id));
    let other = api.create_session(&create).await.unwrap();
    assert!(
        !server
            .runtime
            .session_approval_is_auto(other.session.session_id)
    );
    assert_eq!(weather.fetches.load(Ordering::SeqCst), 1);
    assert_eq!(weather.searches.load(Ordering::SeqCst), 1);
    {
        let requests = weather.model_inputs.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let messages = requests[1]["messages"].as_array().unwrap();
        let batches: Vec<_> = messages
            .iter()
            .filter_map(|m| m["tool_calls"].as_array())
            .collect();
        assert_eq!(batches.len(), 1, "one assistant response on the wire");
        let calls: Vec<_> = batches[0]
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(calls, ["fetch", "search"]);
        let outputs: Vec<_> = messages.iter().filter(|m| m["role"] == "tool").collect();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0]["tool_call_id"], "fetch");
        assert!(
            outputs[0]["content"]
                .to_string()
                .contains("Berkeley station measured 18 C.")
        );
        assert_eq!(outputs[1]["tool_call_id"], "search");
        assert!(
            outputs[1]["content"]
                .to_string()
                .contains("example.org/berkeley-observations")
        );
    }
    let archive = directory.path().join("weather.bttrace");
    let bytes = server
        .request(&fil, Method::GET, &format!("sessions/{id}/task.bttrace"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    std::fs::write(&archive, bytes).unwrap();
    drop(server);
    service.abort();
    let offline = bt_recorder::ingest(&archive).unwrap();
    let session = &offline.sessions[0];
    assert_eq!(session.health.pending_tools, 0);
    for key in ["fetch", "search"] {
        let entries: Vec<_> = session
            .events
            .iter()
            .map(|e| &e.entry)
            .filter(|e| e.call_id.as_deref() == Some(key))
            .collect();
        assert_eq!(entries.iter().filter(|e| e.kind == "tool_call").count(), 1);
        let results: Vec<_> = entries.iter().filter(|e| e.kind == "tool_result").collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].status.as_deref(), Some("success"));
    }
    let imported = directory.path().join("offline.sqlite");
    bt_recorder::Recorder::open(&imported)
        .unwrap()
        .import(&archive)
        .unwrap();
    let store = BelltowerRuntime::open(config, &imported).unwrap();
    let journal = store.replay_events_after(id, None, 500).unwrap();
    let humans: Vec<_> = journal
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::ToolApprovalResolved {
                decision:
                    bt_core::ApprovalDecision::Approved {
                        source: bt_core::ApprovalDecisionSource::Human,
                        decided_by,
                        ..
                    },
                ..
            } => Some((
                decided_by.as_str(),
                e.attributes.get("approval.automatic_for_chat"),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(humans, [(winner, Some(&json!(true)))]);
}

#[tokio::test]
async fn approved_spawn_uses_the_paused_route_and_explicit_child_policy() {
    async fn model(
        State(inputs): State<Arc<Mutex<Vec<Value>>>>,
        Json(request): Json<Value>,
    ) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
        let messages = request["messages"].as_array().unwrap();
        let call = if messages.iter().any(|m| m["role"] == "tool") {
            None
        } else if messages
            .iter()
            .any(|m| m["content"].to_string().contains("Verify the count"))
        {
            Some(("shell", json!({"command":"printf verified"})))
        } else {
            Some((
                "spawn_agent",
                json!({"objective":"Verify the count","allow_shared_workspace":true,"approval_mode":"auto"}),
            ))
        };
        inputs.lock().unwrap().push(request);
        let (delta, finish) = match call {
            Some((name, args)) => (
                json!({"tool_calls":[{"index":0,"id":name,"type":"function","function":{"name":name,"arguments":args.to_string()}}]}),
                "tool_calls",
            ),
            None => (json!({"content":"complete"}), "stop"),
        };
        Sse::new(futures_util::stream::iter(
            [
                json!({"choices":[{"delta":delta,"finish_reason":finish}]}).to_string(),
                "[DONE]".to_owned(),
            ]
            .map(|c| Ok(Event::default().data(c))),
        ))
    }

    let inputs = Arc::new(Mutex::new(Vec::<Value>::new()));
    let router = Router::new()
        .route("/v1/models", get(|| async { Json(json!({"data":[]})) }))
        .route("/v1/chat/completions", post(model))
        .with_state(inputs.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let next = spawn_mock_provider().await;
    let mut config = config_for_mock_provider(&url);
    let mut later = config
        .connections
        .iter()
        .find(|c| c.id == ConnectionId::new("local"))
        .unwrap()
        .clone();
    later.id = ConnectionId::new("later");
    later.base_url = next.base_url.parse().unwrap();
    config.connections.push(later);
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("spawn.sqlite");
    let server = spawn_server_with_database_path(config.clone(), &db).await;
    let api = api_client(&server);
    let chat = api
        .create_session(
            &serde_json::from_value(json!({
                "project_root":directory.path(),"connection_id":"local",
                "tool_mode":"extended"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let id = chat.session.session_id;
    let branch = chat.branch.branch_id;
    server
        .runtime
        .set_chat_approval_auto(id, branch, &"Lin".to_owned().try_into().unwrap(), true)
        .unwrap();
    api.send_message(
        id,
        &SendMessageRequest {
            branch_id: branch,
            message: Message::text(Role::User, "Delegate a check"),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        settle(&api, id).await,
        SessionRuntimeState::WaitingOnApproval
    );
    let seq = server.approval_seq(id);
    assert_eq!(server.runtime.list_sessions().unwrap().len(), 1);
    server
        .runtime
        .update_session_settings(
            id,
            branch,
            Some(ConnectionId::new("later")),
            Some(Some("new-model".into())),
            Some(SessionToolMode::Standard),
            None,
        )
        .unwrap();
    drop(server);
    // The initial turn admitted the old default. Neither its resumed
    // request nor its delegated assignment may switch to this replacement.
    config
        .connections
        .iter_mut()
        .find(|c| c.id == chat.session.connection_id)
        .unwrap()
        .default_model = "replacement".into();
    let server = spawn_server_with_database_path(config.clone(), &db).await;
    server.request(&Client::new(),Method::POST,&format!("sessions/{id}/approve")).json(&json!({
        "call_id":"spawn_agent","tool_name":"spawn_agent","request_seq":seq,
        "decision":{"Approved":{"decided_at":time::OffsetDateTime::now_utc(),"decided_by":"Lin","scope":"Once","source":{"kind":"human"}}}
    })).send().await.unwrap().error_for_status().unwrap();
    let api = api_client(&server);
    settle(&api, id).await;
    let child = server
        .runtime
        .list_sessions()
        .unwrap()
        .into_iter()
        .find(|c| c.parent_session_id == Some(id))
        .unwrap();
    let cid = child.session_id;
    assert_eq!(child.model_id.as_deref(), Some("o4-mini"));
    assert_eq!(child.connection_id, chat.session.connection_id);
    assert_eq!(child.tool_mode, SessionToolMode::Extended);
    settle(&api, cid).await;
    let events = server.runtime.all_events(cid).unwrap();
    assert_eq!(events[0].attributes["belltower.spawn.auto_approval"], true);
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.payload,EventPayload::ToolApprovalResolved {
        decision:ApprovalDecision::Approved{source:ApprovalDecisionSource::Policy{rule},..},..
    } if rule=="session_auto_approve"))
    );
    assert!(server.runtime.child_inherits_auto_approval(cid));
    {
        let sent = inputs.lock().unwrap();
        assert!(sent.len() >= 4);
        assert!(sent.iter().all(|r| r["model"] == "o4-mini"));
        assert!(
            sent.iter()
                .any(|r| r["messages"].to_string().contains("verified"))
        );
    }
    drop(server);
    let reopened = spawn_server_with_database_path(config, &db).await;
    assert!(reopened.runtime.session_approval_is_auto(id));
    assert!(!reopened.runtime.child_inherits_auto_approval(id));
    assert!(!reopened.runtime.session_approval_is_auto(cid));
    service.abort();
}
