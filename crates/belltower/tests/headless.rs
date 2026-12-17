mod support;

use axum::{Json, Router, http::Uri};
use bt_core::{Message, Role};
use serde_json::{Value, json};
use std::process::Command;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_distinguishes_a_cancelled_turn_from_a_pause() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let _account = support::login(home);
    let token = home.join("token");
    std::fs::write(&token, "fixture").unwrap();
    let control: Value = serde_json::from_str(include_str!(
        "../../bt-protocol/tests/fixtures/session_control.json"
    ))
    .unwrap();
    let inspection: Value = serde_json::from_str(include_str!(
        "../../bt-protocol/tests/fixtures/inspection.json"
    ))
    .unwrap();
    let created = &control["create_session_response"];
    let session = &created["session"]["session_id"];
    let branch = &created["branch"]["branch_id"];
    for (status, state) in [
        ("cancelled", "Idle"),
        ("awaiting_approval", "WaitingOnApproval"),
        ("awaiting_input", "WaitingOnInput"),
        ("completed", "Idle"),
    ] {
        let mut turns = inspection["session_turns_response"].clone();
        turns["turns"][0]["status"] = json!(status);
        turns["turns"][0]["finish_reason"] = json!(status);
        let responses = json!({
            "sessions": created,
            "message": {"session_id":session, "branch_id":branch, "outcome":"dispatched"},
            "queue": {"inspection":{"session_id":session, "runtime_state":state, "cancel_requested":false,
                "pending_steer_count":0, "queued_messages":[], "pending_approvals":[], "pending_inputs":[]}},
            "messages": {"session_id":session, "branch_id":branch,
                "messages":[Message::text(Role::Assistant, "Working draft")]},
            "turns": turns,
        });
        let app = Router::new().fallback(move |uri: Uri| {
            let key = uri.path().rsplit('/').next().unwrap();
            std::future::ready(Json(responses[key].clone()))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for json_mode in [true, false] {
            let mut cli = Command::new(env!("CARGO_BIN_EXE_belltower"));
            cli.env_clear()
                .env("HOME", home)
                .env("BELLTOWER_CONFIG_DIR", home)
                .env("BELLTOWER_AUTH_STORE", "file")
                .args([
                    "run",
                    "--server",
                    &url,
                    "--connection",
                    "openai",
                    "--project-root",
                    "/project",
                    "--prompt",
                    "check",
                    "--token-file",
                ])
                .arg(&token);
            support::authorize(&mut cli, home);
            if json_mode {
                cli.arg("--json");
            }
            let output = cli.output().unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(
                output.status.success(),
                status != "cancelled",
                "{status}: {stderr}"
            );
            if json_mode {
                let result: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(result["turn_status"], status);
                assert_eq!(result["outcome"], "dispatched");
                if status == "cancelled" {
                    let error: Value = serde_json::from_str(&stderr).unwrap();
                    assert_eq!(error["error"]["code"], "turn_cancelled");
                    assert_eq!(error["error"]["class"], "runtime");
                    assert_eq!(error["error"]["retryable"], false);
                }
            } else if status == "cancelled" {
                assert!(output.stdout.is_empty());
                assert!(stderr.contains("Turn cancelled"), "{stderr}");
            } else if status == "completed" {
                assert_eq!(
                    String::from_utf8(output.stdout).unwrap().trim(),
                    "Working draft"
                );
            } else {
                assert!(stderr.contains("belltower resume"), "{stderr}");
            }
        }
        server.abort();
    }
}
