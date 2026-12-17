mod support;

use axum::{Json, Router, http::Uri};
use bt_core::{Message, Role};
use serde_json::{Value, json};
use std::process::Command;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_distinguishes_terminal_turns_from_pauses() {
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
    for (status, finish_reason, state, expected_error) in [
        (
            "cancelled",
            "Cancelled",
            "Idle",
            Some(("turn_cancelled", "Turn cancelled")),
        ),
        (
            "cancelled",
            "BudgetExhausted",
            "Idle",
            Some(("budget_exhausted", "budget exhausted")),
        ),
        ("awaiting_approval", "tool_calls", "WaitingOnApproval", None),
        ("awaiting_input", "tool_calls", "WaitingOnInput", None),
        ("completed", "Stop", "Idle", None),
    ] {
        let mut turns = inspection["session_turns_response"].clone();
        turns["turns"][0]["status"] = json!(status);
        turns["turns"][0]["finish_reason"] = json!(finish_reason);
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
                expected_error.is_none(),
                "{status}/{finish_reason}: {stderr}"
            );
            if json_mode {
                let result: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(result["turn_status"], status);
                assert_eq!(result["outcome"], "dispatched");
                if let Some((code, message)) = expected_error {
                    let error: Value = serde_json::from_str(&stderr).unwrap();
                    assert_eq!(error["error"]["code"], code);
                    assert_eq!(error["error"]["class"], "runtime");
                    assert_eq!(error["error"]["retryable"], false);
                    assert!(
                        error["error"]["message"]
                            .as_str()
                            .unwrap()
                            .contains(message)
                    );
                }
            } else if let Some((_, message)) = expected_error {
                assert!(output.stdout.is_empty());
                assert!(stderr.contains(message), "{stderr}");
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
