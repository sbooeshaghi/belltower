//! Run via scripts/controlled_worker.sh with a disposable managed worker.
use bt_core::{StorageLimits, ToolContext};
use bt_tools::BuiltInToolRegistry;
use bt_workspace::{CONTAINER_ROOT, Workspace};
use camino::Utf8Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn shell(worker: &Workspace, command: &str) -> String {
    let reply = run(worker, command).await.unwrap();
    assert!(!reply.is_error, "{}", reply.output);
    reply.output["stdout"].as_str().unwrap().to_string()
}

async fn run(worker: &Workspace, command: &str) -> bt_core::Result<bt_core::ToolResultEnvelope> {
    let mut tools = BuiltInToolRegistry::new();
    worker.route_tools(
        &mut tools,
        bt_core::BelltowerConfig::from_embedded()
            .unwrap()
            .approval
            .shell_timeout_seconds,
    );
    tools
        .get("shell")
        .unwrap()
        .execute(
            serde_json::json!({"command":command}),
            ToolContext::new(CONTAINER_ROOT.into(), bt_core::ToolCallId::new("test-call")),
        )
        .await
}

async fn storage_test(worker: &Workspace) {
    let limits = worker.storage_status().await.unwrap().unwrap().limits;
    let id = bt_core::SessionId::new();
    let root = worker.create_chat_folder(None, id).await.unwrap();
    assert_eq!(worker.create_chat_folder(None, id).await.unwrap(), root);
    let small = StorageLimits {
        folder_mib: 2,
        ..limits
    };
    worker.set_storage_limits(small).await.unwrap();
    worker
        .create_file(&root, "keep.txt", b"keep".to_vec())
        .await
        .unwrap();
    assert_eq!(
        worker
            .create_file(&root, "too-big", vec![1; 3 * 1024 * 1024])
            .await
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::StorageFull
    );
    let fill = "dd if=/dev/zero of=a bs=1M count=1 && dd if=/dev/zero of=b bs=1M count=1 && sleep 3 && touch missed";
    let err = run(worker, fill).await.err().unwrap();
    assert!(err.to_string().contains("Storage limit"), "{err}");
    assert!(worker.storage_status().await.unwrap().unwrap().full());
    assert_eq!(
        worker
            .preview_file(&root, "keep.txt", "")
            .await
            .unwrap()
            .bytes,
        b"keep"
    );
    assert!(
        worker
            .create_chat_folder(None, bt_core::SessionId::new())
            .await
            .is_err()
    );
    worker
        .set_storage_limits(StorageLimits {
            reserve_mib: 1_048_576_000,
            ..limits
        })
        .await
        .unwrap();
    assert_eq!(
        worker
            .create_file(&root, "reserved", vec![1])
            .await
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::StorageFull
    );
    worker.set_storage_limits(limits).await.unwrap();
    shell(worker, "test ! -e missed && echo restored > restored").await;
    eprintln!("Storage guard, readback, free-space reserve and recovery passed.");
}

#[tokio::test]
#[ignore = "requires a disposable worker and internet access"]
async fn controlled_worker() {
    let id = std::env::var("BT_DISPOSABLE_WORKER").unwrap();
    let worker = Workspace::attach_on(&id, None).await.unwrap();
    assert!(worker.shell_proxy());
    storage_test(&worker).await;
    let out = shell(
        &worker,
        r#"set -eu
test -n "$https_proxy"
test -n "$ALL_PROXY"
for host in 127.0.0.1 10.1.2.3 169.254.169.254 192.168.10.1 172.17.0.1; do
  test "$(curl --noproxy '' -so /dev/null --max-time 5 -w '%{http_code}' "http://$host/")" = 403
done
curl --noproxy '*' --max-time 3 -fsS https://github.com && exit 1
curl -x "$ALL_PROXY" --max-time 30 -fsS -o /dev/null https://github.com/
echo isolation-ok"#,
    )
    .await;
    assert!(out.contains("isolation-ok"));
    eprintln!("Private addresses and direct access blocked. SOCKS5h passed.");
    shell(&worker,r#"set -eu
curl --max-time 90 -fsSL "https://github.com/leanprover/elan/releases/download/v4.1.2/elan-$(uname -m)-unknown-linux-gnu.tar.gz" -o /tmp/elan.tar.gz
tar -xzf /tmp/elan.tar.gz -C /workspace
/workspace/elan-init -y --no-modify-path --default-toolchain none"#).await;
    let stable = std::env::var_os("BT_TEST_LEAN_STABLE").is_some();
    let version = if stable {
        "stable"
    } else {
        "leanprover/lean4:v4.8.0"
    };
    let mut terminal = worker
        .open_terminal(Utf8Path::new(CONTAINER_ROOT), 110, 30)
        .unwrap();
    let mut stdin = terminal.stdin.take().unwrap();
    // Run the interactive installation in the same PTY used by the file browser.
    let text = format!(
        "export PATH=/workspace/.elan/bin:$PATH\nelan default {version}\nlean --version\nprintf '#eval 7 * 9\\n' | lean --stdin\nexit\n"
    );
    let input = serde_json::json!({"action":"input","text":text});
    stdin
        .write_all(format!("{input}\n").as_bytes())
        .await
        .unwrap();
    let mut out = String::new();
    tokio::time::timeout(
        Duration::from_secs(600),
        terminal.stdout.take().unwrap().read_to_string(&mut out),
    )
    .await
    .unwrap()
    .unwrap();
    terminal.wait().await.unwrap();
    assert!(
        out.contains("Lean (version 4.") && out.split(['\n', '\r']).any(|l| l == "63"),
        "{out}"
    );
    eprintln!("Terminal installed Lean and returned 63.");
    let out = shell(
        &worker,
        r#"export PATH=/workspace/.elan/bin:$PATH
lean --version && printf '#eval 6 * 7\n' | lean --stdin"#,
    )
    .await;
    eprintln!("Shell {out}");
    assert!(out.contains("Lean (version 4.") && out.lines().any(|line| line == "42"));
}
