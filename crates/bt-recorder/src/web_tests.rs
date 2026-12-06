use super::*;
use crate::{Format, Recorder};
use serde_json::{Value, json};
use std::fs;

struct Server(tokio::task::JoinHandle<()>);

#[tokio::test]
async fn upload_limits_are_checked_before_reading_or_validation() {
    let state = Viewer {
        host: "127.0.0.1:0".into(),
        task: Arc::new(RwLock::new(None)),
        upload: Arc::new(Semaphore::new(1)),
    };
    let request = || {
        Request::builder()
            .header("content-type", "application/octet-stream")
            .header("content-length", UPLOAD_LIMIT + 1)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        upload(State(state.clone()), request()).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let _in_flight = state.upload.clone().acquire_owned().await.unwrap();
    assert_eq!(
        upload(State(state.clone()), request()).await.status(),
        StatusCode::CONFLICT
    );
    assert!(state.task.read().unwrap().is_none());
}
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn start() -> (Server, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, router(address.to_string()))
            .await
            .unwrap();
    });
    (Server(server), format!("http://{address}"))
}
async fn post(client: &reqwest::Client, base: &str, bytes: Vec<u8>) -> reqwest::Response {
    client
        .post(format!("{base}/api/task"))
        .header("x-bt-viewer", "1")
        .header("content-type", "application/octet-stream")
        .body(bytes)
        .send()
        .await
        .unwrap()
}
#[tokio::test]
async fn upload_review_exact_evidence_rejection_and_snapshot_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("root.jsonl");
    fs::write(&source, include_bytes!("../tests/fixtures/codex.jsonl")).unwrap();
    let child = dir.path().join("child.jsonl");
    fs::write(&child,b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"child\",\"source\":{\"subagent\":{\"thread_spawn\":{\"parent_thread_id\":\"codex-fixture\"}}}}}\n{\"partial\":\xff").unwrap();
    let mut recorder = Recorder::open(&dir.path().join("db")).unwrap();
    let task = recorder
        .attach_task(&source, Format::Auto, None)
        .unwrap()
        .task;
    let archive = dir.path().join("task.bttrace");
    recorder.pack(task.root, &archive).unwrap();
    let (_server, base) = start().await;
    let client = reqwest::Client::new();
    assert_eq!(
        client
            .get(format!("{base}/api/task"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let response = post(&client, &base, fs::read(&archive).unwrap()).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let loaded: Value = response.json().await.unwrap();
    assert_eq!(
        loaded["document"]["task"]["members"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(loaded["usage"]["source"], "observational");
    assert!(loaded["usage"].get("total").is_none());
    let snapshot = loaded["verification"]["snapshot_hash"].as_str().unwrap();
    for member in &task.members {
        let expected = recorder.load(member.session_id).unwrap().bytes;
        let url = format!(
            "{base}/api/tasks/{snapshot}/sessions/{}/raw",
            member.session_id
        );
        let full = client
            .get(format!("{url}?download=true"))
            .send()
            .await
            .unwrap();
        assert_eq!(full.status(), 200);
        assert!(
            full.headers()["content-disposition"]
                .to_str()
                .unwrap()
                .contains("attachment")
        );
        assert_eq!(full.bytes().await.unwrap().as_ref(), expected);
        let part = client
            .get(format!("{url}?start=3&end=17"))
            .send()
            .await
            .unwrap();
        assert_eq!(part.bytes().await.unwrap().as_ref(), &expected[3..17]);
        assert_eq!(
            client
                .get(format!("{url}?start=20&end=2"))
                .send()
                .await
                .unwrap()
                .status(),
            416
        );
        assert_eq!(
            client
                .get(format!("{url}?start=0&end={}", expected.len() + 1))
                .send()
                .await
                .unwrap()
                .status(),
            416
        );
    }
    assert_eq!(
        post(&client, &base, b"broken archive".to_vec())
            .await
            .status(),
        422
    );
    let still: Value = client
        .get(format!("{base}/api/task"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(loaded, still);
    // Replace only after a complete successful validation. An old tab may not
    // fetch a newer record using the same session ID and byte offsets.
    writeln!(
        fs::OpenOptions::new().append(true).open(&source).unwrap(),
        "{}",
        json!({"type":"later"})
    )
    .unwrap();
    recorder.attach(&source, Format::Auto).unwrap();
    let newer = dir.path().join("new.bttrace");
    recorder.pack(task.root, &newer).unwrap();
    assert_eq!(
        post(&client, &base, fs::read(newer).unwrap())
            .await
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!(
                "{base}/api/tasks/{snapshot}/sessions/{}/raw?start=0&end=1",
                task.root
            ))
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
}
#[tokio::test]
async fn local_boundary_and_safe_static_assets() {
    let (_server, base) = start().await;
    let client = reqwest::Client::new();
    let page = client.get(&base).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(
        page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("script-src 'self'")
    );
    assert_eq!(page.headers()["x-content-type-options"], "nosniff");
    assert!(page.text().await.unwrap().contains("Open a trace"));
    assert_eq!(
        client
            .get(&base)
            .header("origin", "https://elsewhere.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .get(&base)
            .header("host", "elsewhere.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(format!("{base}/api/task"))
            .body("data")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(format!("{base}/api/task"))
            .header("x-bt-viewer", "1")
            .body("data")
            .send()
            .await
            .unwrap()
            .status(),
        415
    );
    for asset in [
        "app.js",
        "timeline.js",
        "submission.js",
        "tool-format.mjs",
        "mentions.mjs",
        "app.css",
    ] {
        assert_eq!(
            client
                .get(format!("{base}/{asset}"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
    assert_eq!(
        client
            .get(format!("{base}/not-a-file"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}
