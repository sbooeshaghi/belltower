mod support;
use serde_json::Value;
use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const MODEL_KEY: &str = "fixture-model-key";
const SEARCH_KEY: &str = "!literal-fixture-key";
const WRONG_KIND: &str = "fixture-oauth-token";

fn cli(home: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_belltower"));
    cmd.env_clear()
        .env("HOME", home)
        .env("BELLTOWER_CONFIG_DIR", home)
        .env("BELLTOWER_AUTH_STORE", "file")
        .args(args);
    support::authorize(&mut cmd, home);
    cmd
}

fn invoke(mut command: Command, stdin: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    for stream in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(
            !text.contains(MODEL_KEY)
                && !text.contains(SEARCH_KEY)
                && !text.contains(WRONG_KIND)
                && !text.contains("wrong-fixture")
                && !text.contains("outage-fixture")
        );
    }
    out
}

fn reply(home: &Path, args: &[&str], input: &str) -> Value {
    let out = invoke(cli(home, args), input);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn unsupported_provider_login_rejects_before_collecting_any_credential() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let _account = support::login(home);
    for (provider, auth) in [
        ("openai-chatgpt", "oauth_device_code"),
        ("claude-cli", "api_key"),
    ] {
        std::fs::write(
            home.join("config.toml"),
            format!(
                r#"[connections.external]
provider = "{provider}"
base_url = "http://127.0.0.1:1/v1"
default_model = "external-model"
auth_sources = ["auth_store"]
auth_methods = [{{id="external",kind="{auth}",label="External"}}]
"#
            ),
        )
        .unwrap();
        for mut args in [
            vec!["provider", "connect", "external"],
            vec!["setup", "--connection", "external", "--non-interactive"],
        ] {
            args.extend(["--api-key-command", "echo unexpected > collected"]);
            let mut command = cli(home, &args);
            command.current_dir(home);
            let output = invoke(command, "");
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success());
            assert!(
                error.contains(provider) && error.contains("not implemented"),
                "{error}"
            );
            assert!(!home.join("collected").exists());
            assert!(!home.join("auth.json").exists());
        }
    }
}

#[test]
fn installation_and_cli_share_keys_and_keep_fallback_sources_separate() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _account = support::login(home);
    std::fs::write(
        home.join("config.toml"),
        r#"[connections.openrouter]
base_url="http://127.0.0.1:1/v1"
[web.backends.exa]
base_url="http://127.0.0.1:1"
"#,
    )
    .unwrap();
    let fresh = reply(home, &["credentials", "list"], "");
    assert!(
        fresh["credentials"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["configured"] == false)
    );
    assert!(!home.join("auth.json").exists());
    let row = reply(
        home,
        &["credentials", "set", "model", "openrouter"],
        MODEL_KEY,
    );
    assert_eq!(row["credential"]["source"], "stored");
    assert_eq!(row["credential"]["stored"], true);
    assert!(
        invoke(cli(home, &["provider", "disconnect", "openrouter"]), "")
            .status
            .success()
    );

    let mut login = cli(
        home,
        &["web", "connect", "exa", "--api-key-env", "FIXTURE_KEY"],
    );
    login.env("FIXTURE_KEY", SEARCH_KEY);
    assert!(invoke(login, "").status.success());
    let mut status = cli(home, &["credentials", "status", "search", "exa"]);
    status.env("FIXTURE_KEY", SEARCH_KEY);
    let web: Value = serde_json::from_slice(&invoke(status, "").stdout).unwrap();
    assert_eq!(web["credential"]["stored"], true);
    assert_eq!(web["credential"]["configured"], true);

    let mut remove = cli(home, &["credentials", "remove", "search", "exa"]);
    remove.env("EXA_API_KEY", SEARCH_KEY);
    let web: Value = serde_json::from_slice(&invoke(remove, "").stdout).unwrap();
    assert_eq!(web["credential"]["source"], "external");
    assert_eq!(web["credential"]["stored"], false);
    let row = reply(home, &["credentials", "set", "search", "exa"], SEARCH_KEY);
    assert_eq!(row["credential"]["source"], "stored");
    let stable = std::fs::read(home.join("auth.json")).unwrap();
    for (args, input) in [
        (["credentials", "set", "model", "web:exa"], MODEL_KEY),
        (["credentials", "set", "model", "claude-cli"], MODEL_KEY),
        (["credentials", "set", "search", "exa"], "two\nlines"),
        (["credentials", "set", "search", "exa"], ""),
    ] {
        assert!(!invoke(cli(home, &args), input).status.success());
    }
    let mut ephemeral = cli(home, &["credentials", "set", "search", "exa"]);
    ephemeral.env("BELLTOWER_AUTH_STORE", "ephemeral");
    assert!(!invoke(ephemeral, SEARCH_KEY).status.success());
    assert_eq!(std::fs::read(home.join("auth.json")).unwrap(), stable);
}

#[test]
fn account_key_survives_reopening_and_only_resolves_for_the_approved_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let status = ["credentials", "status", "model", "openrouter"];
    let _account = support::login(home);
    let save = ["credentials", "set", "model", "openrouter"];
    let allowed = reply(home, &save, MODEL_KEY);
    assert_eq!(allowed["credential"]["source"], "opensci");
    assert_eq!(
        allowed["credential"]["account_target"]["endpoint"],
        "https://openrouter.ai/api/v1"
    );
    assert_eq!(reply(home, &status, "")["credential"]["configured"], true);
    assert!(!home.join("auth.json").exists());
    std::fs::write(
        home.join("config.toml"),
        r#"[connections.openrouter]
base_url="https://other.example/v1"
"#,
    )
    .unwrap();
    let moved = reply(home, &status, "");
    assert_eq!(moved["credential"]["configured"], false);
    assert_eq!(moved["credential"]["account_available"], false);
    std::fs::write(home.join("config.toml"), "").unwrap();
    assert_eq!(
        reply(home, &status, "")["credential"]["account"],
        allowed["credential"]["account"]
    );
    let row = reply(
        home,
        &["credentials", "disconnect", "model", "openrouter"],
        "",
    );
    assert_eq!(row["credential"]["configured"], false);
    assert_eq!(row["credential"]["account_available"], true);
    assert!(!home.join("auth.json").exists());
}

#[test]
fn search_setup_replaces_an_incompatible_credential_and_reports_the_effective_selection() {
    use bt_auth::{CredentialStore, FileAuthStore};
    use bt_core::{CredentialKind, Credentials};

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path();
    let _account = support::login(home);
    let store = FileAuthStore::new(home.join("auth.json"));
    store
        .store(
            "web:exa",
            Credentials {
                provider: "web:exa".to_owned(),
                kind: CredentialKind::OAuthToken,
                secret: WRONG_KIND.to_owned(),
                refresh_secret: None,
                metadata: Default::default(),
            },
        )
        .unwrap();
    reply(
        home,
        &["credentials", "set", "search", "openai"],
        SEARCH_KEY,
    );

    let status = invoke(cli(home, &["web", "status"]), "");
    assert!(status.status.success());
    let stdout = String::from_utf8(status.stdout).unwrap();
    assert!(stdout.contains("Search backend: openai"));
    assert!(stdout.contains("Search preference: auto"));
    assert!(stdout.contains("openai: API key configured (untested)"));
    assert!(stdout.contains("exa: unsupported credential type"));

    let mut setup = cli(home, &["setup", "search"]);
    setup
        .env("FIXTURE_KEY", SEARCH_KEY)
        .env("BELLTOWER_WEB_SEARCH_BACKEND", "OPENAI");
    let result = invoke(setup, "exa\n2\nFIXTURE_KEY\n");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(stdout.contains("Connect your provider\nweb:exa"));
    assert!(stdout.contains("Search preference: exa"));
    assert!(stdout.contains("Search backend: openai"));
    assert!(stdout.contains("Fetch backend: direct_http"));
    assert!(stdout.contains("exa: API key configured (untested)"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tests_selected_protected_providers_and_discards_provider_content() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    let app = Router::new()
        .route(
            "/api/v1/models",
            get(|| async { (StatusCode::UNAUTHORIZED, MODEL_KEY) }),
        )
        .route(
            "/api/v1/key",
            get(|headers: HeaderMap| async move {
                match headers.get("authorization").and_then(|h| h.to_str().ok()) {
                    Some("Bearer fixture-model-key") => {
                        (StatusCode::OK, r#"{"data":{"label":"fixture-model-key"}}"#)
                    }
                    Some("Bearer outage-fixture") => (StatusCode::SERVICE_UNAVAILABLE, MODEL_KEY),
                    _ => (StatusCode::UNAUTHORIZED, MODEL_KEY),
                }
            }),
        )
        .route(
            "/search",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(body["numResults"], 1);
                if headers.get("x-api-key").and_then(|h| h.to_str().ok()) == Some(SEARCH_KEY) {
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({"results":[], "metadata":SEARCH_KEY})),
                    )
                } else {
                    (
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({"error":SEARCH_KEY})),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _account = support::login(home);
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
[connections.openrouter]
base_url = "http://{addr}/api/v1"
[web.backends.exa]
base_url = "http://{addr}"
"#
        ),
    )
    .unwrap();
    let failure = |args: &[&str]| {
        let output = invoke(cli(home, args), "");
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };
    for (kind, id, key, repair) in [
        (
            "model",
            "openrouter",
            MODEL_KEY,
            "belltower provider connect openrouter",
        ),
        ("search", "exa", SEARCH_KEY, "belltower web connect exa"),
    ] {
        let test = ["credentials", "test", kind, id];
        let set = ["credentials", "set", kind, id];
        reply(home, &set, key);
        assert_eq!(reply(home, &test, "")["tested"], true);
        reply(home, &set, "wrong-fixture");
        let error = failure(&test);
        assert!(error.contains(repair), "{error}");
        if kind == "model" {
            assert!(error.contains("denied access (HTTP 401)"), "{error}");
            let message = failure(&[
                "run",
                "--connection",
                id,
                "--no-setup",
                "--json",
                "--prompt",
                "Hello",
            ]);
            assert!(
                message.contains("belltower credentials test model openrouter"),
                "{message}"
            );
            assert!(message.contains(repair), "{message}");
            assert!(!message.contains("degraded: degraded") && !message.contains("auth.json"));

            reply(home, &set, "outage-fixture");
            let outage = failure(&test);
            assert!(
                outage.contains("provider test failed") && !outage.contains("denied access"),
                "{outage}"
            );
        } else {
            assert!(error.contains("provider test failed"), "{error}");
        }
        reply(home, &["credentials", "remove", kind, id], "");
        let missing = failure(&test);
        assert!(
            missing.contains("No effective API key") && missing.contains(repair),
            "{missing}"
        );
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_setup_preserves_working_credentials_and_accepts_a_restricted_catalog() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        routing::get,
    };

    let app = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            let status = match headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
            {
                Some("Bearer fixture-model-key") => StatusCode::OK,
                Some("Bearer restricted-fixture") => StatusCode::FORBIDDEN,
                _ => StatusCode::UNAUTHORIZED,
            };
            (status, Json(serde_json::json!({"data":[{"id":"chosen"}]})))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let _account = support::login(home);
    let config_path = home.join("config.toml");
    let auth_path = home.join("auth.json");
    let config = format!(
        r#"[connections.lab]
provider = "openai-compatible"
base_url = "http://{addr}/v1"
default_model = "chosen"
auth_sources = ["env:LAB_SETUP_FIXTURE"]
"#
    );
    std::fs::write(&config_path, &config).unwrap();

    let setup = |key: &str| {
        invoke(
            cli(
                home,
                &[
                    "setup",
                    "model",
                    "--non-interactive",
                    "--connection",
                    "lab",
                    "--model",
                    "chosen",
                    "--api-key",
                    key,
                ],
            ),
            "",
        )
    };
    let first = setup(MODEL_KEY);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let auth_before = std::fs::read(&auth_path).unwrap();
    let config_before = std::fs::read(&config_path).unwrap();

    let rejected = setup("wrong-fixture");
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("denied access (HTTP 401)"));
    let reconnect = invoke(
        cli(
            home,
            &["provider", "connect", "lab", "--api-key", "wrong-fixture"],
        ),
        "",
    );
    assert!(!reconnect.status.success());
    assert_eq!(std::fs::read(&auth_path).unwrap(), auth_before);
    assert_eq!(std::fs::read(&config_path).unwrap(), config_before);

    let restricted = setup("restricted-fixture");
    assert!(
        restricted.status.success(),
        "{}",
        String::from_utf8_lossy(&restricted.stderr)
    );
    assert!(String::from_utf8_lossy(&restricted.stdout).contains("Key verification unavailable"));
    assert_ne!(std::fs::read(&auth_path).unwrap(), auth_before);
    provider.abort();
}
