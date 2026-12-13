mod support;
use axum::{Json, Router, extract::State, routing::get};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::net::TcpListener;

#[derive(Default)]
struct Requests {
    tags: AtomicUsize,
    provider_models: AtomicUsize,
}

fn cli(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_belltower"));
    cmd.env_clear()
        .env("HOME", home)
        .env("BELLTOWER_CONFIG_DIR", home)
        .env("BELLTOWER_AUTH_STORE", "file");
    support::authorize(&mut cmd, home);
    cmd
}

fn run_cli(home: &Path, args: &[&str]) -> String {
    let child = cli(home).args(args).output().expect("run CLI");
    assert!(
        child.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&child.stderr)
    );
    String::from_utf8(child.stdout).expect("CLI output")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_model_commands_observe_backends_once_per_invocation() {
    let requests = Arc::new(Requests::default());
    let app = Router::new()
        .route(
            "/api/tags",
            get(|State(requests): State<Arc<Requests>>| async move {
                let models = if requests.tags.fetch_add(1, Ordering::Relaxed) == 0 {
                    json!([{ "name": "demo" }, { "name": "fresh" }])
                } else {
                    json!([])
                };
                Json(json!({ "models": models }))
            }),
        )
        .route(
            "/v1/models",
            get(|State(requests): State<Arc<Requests>>| async move {
                requests.provider_models.fetch_add(1, Ordering::Relaxed);
                Json(json!({ "data": [{ "id": "demo" }, { "id": "fresh" }] }))
            }),
        )
        .route(
            "/native/v1/models",
            get(|| async { Json::<Value>(json!({ "data": [{ "id": "qwen3.5:latest" }] })) }),
        )
        .with_state(Arc::clone(&requests));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move { axum::serve(listener, app).await.expect("server") });
    let home = tempfile::tempdir().expect("temp config");
    let _account = support::login(home.path());
    fs::write(
        home.path().join("config.toml"),
        format!(
            r#"
[server]
port = {port}

[connections.local]
base_url = "http://{addr}/v1"
default_model = "removed"

[connections.ollama]
base_url = "http://{addr}/native/v1"

[models.backends.ollama]
base_url = "http://{addr}"

[models.backends.lm_studio]
enabled = false

[models.backends.llama_cpp]
enabled = false
"#,
            port = addr.port()
        ),
    )
    .expect("write config");

    let cmds: [&[&str]; 4] = [
        &["model", "--connection", "local", "--non-interactive"],
        &[
            "setup",
            "model",
            "--connection",
            "local",
            "--model",
            "fresh",
            "--non-interactive",
        ],
        &["status", "--probe"],
        &["doctor"],
    ];
    let mut counts = Vec::new();
    let mut output = Vec::new();
    for args in cmds {
        output.push(run_cli(home.path(), args));
        counts.push((
            requests.tags.swap(0, Ordering::Relaxed),
            requests.provider_models.swap(0, Ordering::Relaxed),
        ));
    }

    assert_eq!(counts, [(1, 0), (1, 1), (1, 1), (1, 1)]);
    assert!(output[0].contains("Default model set to `demo`"));
    assert!(output[1].contains("healthy on Ollama with model `fresh`"));
    for diagnostic in &output[2..] {
        assert!(diagnostic.contains("healthy on Ollama with model `fresh`"));
        assert!(diagnostic.contains("fresh (default), demo (discovered)"));
        assert!(diagnostic.contains("models=demo, fresh"));
    }

    // Discovery returned only demo and fresh. An extra entry used to allow
    // persisting any typed ID even though --model rejected the same value.
    let config = home.path().join("config.toml");
    let saved = fs::read(&config).unwrap();
    let answers = home.path().join("answers");
    fs::write(&answers, b"3\nmissing\n").unwrap();
    let result = cli(home.path())
        .args(["model", "--connection", "local"])
        .stdin(fs::File::open(answers).unwrap())
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("fresh"));
    assert_eq!(fs::read(config).unwrap(), saved);

    server.abort();
}
