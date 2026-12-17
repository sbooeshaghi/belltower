use super::*;
use sha2::{Digest, Sha256};

#[tokio::test]
async fn upload_requires_committed_intent_and_records_only_attributed_metadata() {
    let server = spawn_server(BelltowerConfig::from_embedded().unwrap()).await;
    let client = Client::new();
    let project = TempDir::new().unwrap();
    let created: CreateSessionResponse = server
        .request(&client, Method::POST, "sessions")
        .json(&json!({"project_root":project.path(),"connection_id":"openai"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created.session.session_id;
    let path = format!("sessions/{id}/file?path=counts%20%CE%B1.csv");
    let bytes = "private-cohort,174";
    let upload = || {
        server
            .request(&client, Method::POST, &path)
            .header("x-belltower-actor", "spoofed")
            .body(bytes)
            .send()
    };
    server
        .runtime
        .inject_next_store_append_error_for_test("admission refused");
    assert_eq!(
        upload().await.unwrap().status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let file = project.path().join("counts α.csv");
    assert!(!file.exists());
    assert_eq!(upload().await.unwrap().status(), StatusCode::CREATED);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), bytes);
    assert_eq!(upload().await.unwrap().status(), StatusCode::CONFLICT);

    let events = api_client(&server).all_session_events(id).await.unwrap();
    let mut results = Vec::new();
    let mut requests = Vec::new();
    for event in &events {
        match &event.payload {
            EventPayload::ToolCallRequested {
                call_id,
                tool_name,
                arguments,
            } => {
                assert_eq!(event.branch_id, created.branch.branch_id);
                assert_eq!(tool_name, "upload_file");
                assert_eq!(
                    *arguments,
                    json!({"path":"counts α.csv","size_bytes":bytes.len(),
                    "sha256":format!("{:x}",Sha256::digest(bytes)), "participant":"operator"})
                );
                requests.push(call_id);
            }
            EventPayload::ToolExecutionFinished { result, .. } => {
                assert_eq!(requests[results.len()], &result.call_id);
                results.push((result.output["status"].as_u64().unwrap(), result.is_error));
            }
            _ => {}
        }
    }
    assert_eq!(requests.len(), 2);
    assert_ne!(requests[0], requests[1]);
    assert_eq!(results, [(201, false), (409, true)]);
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains(bytes));
    assert!(!serialized.contains("spoofed"));
    let archive = server
        .request(&client, Method::GET, &format!("sessions/{id}/task.bttrace"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let saved = project.path().join("export.bttrace");
    std::fs::write(&saved, archive).unwrap();
    let review = serde_json::to_string(&bt_recorder::ingest(&saved).unwrap()).unwrap();
    assert!(review.contains(&format!("{:x}", Sha256::digest(bytes))));
    assert!(!review.contains(bytes));
}
