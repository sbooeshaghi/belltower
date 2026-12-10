#![cfg(unix)]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempdir};

struct Fixture {
    tmp: TempDir,
    state: PathBuf,
    version: String,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempdir().unwrap();
        let state = tmp.path().join("Host data");
        let version = "a".repeat(64);
        let f = Self {
            tmp,
            state,
            version,
        };
        f.manifest(None);
        let docker = f.tmp.path().join("docker");
        fs::write(&docker, r#"#!/bin/sh
case "$1" in
  info)
    [ -z "$STOP_READY" ] || : > "$STATE/stop-ready"
    case "$*" in *SecurityOptions*) echo '[]';; *) echo "${ENGINE_ID:-engine}";; esac ;;
  image) [ -z "$MISSING_IMAGES" ] && echo "$VERSION" ;;
  container)
    if [ -n "$INSPECT_ERROR" ]; then echo "$INSPECT_ERROR" >&2; exit 1; fi
    if [ ! -f "$STATE/phase" ]; then
      echo "Error response from daemon: No such container: $5" >&2
      exit 1
    fi
    read -r phase < "$STATE/phase"
    echo "$LABEL|$phase|$VERSION|${STARTED:-2000-01-01T00:00:00Z}" ;;
  context) case "$2" in inspect) [ "$DOCKER_CONTEXT" = keep ] && echo unix:///saved.sock || exit 1 ;; show) echo keep ;; esac ;;
  run) echo 998 ;;
  create)
    printf '%s\n' "$@" > "$STATE/create-args"
    if [ -n "$PAUSE_CREATE" ]; then
      echo created > "$STATE/phase"
      count=0
      while [ ! -f "$STATE/continue" ] && [ $count -lt 100 ]; do
        /bin/sleep 0.1
        count=$((count + 1))
      done
      [ -f "$STATE/continue" ] || exit 1
    fi ;;
  start)
    if [ -n "$LOUD_START" ]; then
      line=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
      i=0
      while [ $i -lt 4096 ]; do
        printf '%s\n' "$line" >&2
        i=$((i + 1))
      done
      echo 'Docker rejected gateway start.' >&2
      exit 1
    fi
    echo running > "$STATE/phase"
    printf '{"stage":"online"}' > "$STATE/headless-status.json" ;;
  volume)
    [ "$2" = inspect ] && [ "$3" = --format ] && [ "$4" = '{{.Name}}' ] || exit 1
    [ -f "$STATE/volume" ] || exit 1
    echo "$5" ;;
  stop) echo exited > "$STATE/phase" ;;
  *) exit 1 ;;
esac
"#).unwrap();
        fs::set_permissions(docker, fs::Permissions::from_mode(0o755)).unwrap();
        f
    }
    fn manifest(&self, sum: Option<&str>) {
        let manifest =
            json!({"origin":"https://router.example","version":self.version,"archive_sha256":sum});
        fs::write(self.tmp.path().join("runtime.json"), manifest.to_string()).unwrap();
    }
    fn cmd(&self, action: &str) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_bt-hostctl"));
        c.arg(action)
            .arg(self.tmp.path())
            .arg(&self.state)
            .env("PATH", self.tmp.path())
            .env("STATE", &self.state)
            .env(
                "LABEL",
                format!(
                    "{:x}",
                    Sha256::digest(self.state.as_os_str().as_encoded_bytes())
                ),
            )
            .env("VERSION", &self.version)
            .env_remove("DOCKER_CONTEXT")
            .env("DOCKER_HOST", "unix:///local.sock");
        c
    }
    fn identity(&self) {
        fs::create_dir_all(self.state.join("identity")).unwrap();
        fs::set_permissions(&self.state, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            self.state.join("identity/host.pem"),
            "-----BEGIN CERTIFICATE-----\ndGVzdA==\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
    }
    fn run(&self, action: &str) -> String {
        let o = self.cmd(action).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    }
}

fn failure(out: Output, expected: &str) {
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains(expected), "{err}");
}

#[test]
fn device_free_guest_and_migrated_workspace_identity() {
    let f = Fixture::new();
    let status = || serde_json::from_str::<Value>(&f.run("status")).unwrap();
    assert_eq!(status()["stage"], "new");
    assert!(!f.state.exists());
    f.identity();
    let workspace = format!(
        "https://router.example/connect/{:x}/workspace",
        Sha256::digest(b"test")
    );
    assert_eq!(
        status(),
        json!({"stage":"existing","managed":false,"workspace":workspace})
    );
    fs::write(f.state.join("desktop-context"), "keep").unwrap();
    let out = f
        .cmd("headless-status")
        .env_remove("DOCKER_HOST")
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
fn first_start_orcid_receipts_restart_and_stop() {
    let f = Fixture::new();
    f.identity();
    let online = f.run("headless-start");
    assert!(
        online.contains("Host is online.")
            && online.contains("belltower://router.example/connect/")
    );
    let args = fs::read_to_string(f.state.join("create-args")).unwrap();
    assert!(args.contains("--restart\nunless-stopped\n") && args.contains("/host.py\nheadless\n"));
    assert!(!args.contains("--publish") && !args.contains("--device-port"));
    assert_eq!(online, f.run("headless-start"));
    fs::write(
        f.state.join("headless-status.json"),
        r#"{"stage":"approval","code":"12AB","approval":"https://router.example/approve"}"#,
    )
    .unwrap();
    let approval = f.run("headless-status");
    assert!(approval.contains("ORCID") && approval.contains("Approval code: 12AB"));
    let stale = f
        .cmd("headless-status")
        .env("STARTED", "2099-01-01T00:00:00Z")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(stale.stdout).unwrap().trim(),
        "Checking the workspace runtime…"
    );
    assert_eq!(f.run("headless-stop").trim(), "Host is stopped.");
}

#[test]
fn permission_errors_precede_enrollment_and_state_creation() {
    let f = Fixture::new();
    fs::write(
        f.tmp.path().join("docker"),
        "#!/bin/sh\necho 'permission denied' >&2\nexit 1\n",
    )
    .unwrap();
    failure(
        f.cmd("headless-start").output().unwrap(),
        "docker info as this user",
    );
    failure(
        f.cmd("headless-start")
            .env("DOCKER_HOST", "ssh://remote")
            .output()
            .unwrap(),
        "local Docker",
    );
    assert!(!f.state.exists());
}

#[test]
fn keep_private_state_original_engine_and_serving_lock() {
    let f = Fixture::new();
    f.identity();
    let lock = File::create(f.state.join("gateway.lock")).unwrap();
    lock.lock().unwrap();
    failure(
        f.cmd("headless-start").output().unwrap(),
        "original gateway is running",
    );
    drop(lock);
    fs::write(f.state.join("desktop-engine"), "other").unwrap();
    failure(f.cmd("headless-start").output().unwrap(), "original Docker");
    fs::set_permissions(&f.state, fs::Permissions::from_mode(0o755)).unwrap();
    failure(f.cmd("headless-start").output().unwrap(), "private");
}

#[test]
fn verify_bundled_and_source_runtime_before_loading() {
    let f = Fixture::new();
    f.manifest(Some(&"0".repeat(64)));
    fs::write(f.tmp.path().join("runtime.tar.gz"), b"changed").unwrap();
    failure(
        f.cmd("headless-start")
            .env("MISSING_IMAGES", "1")
            .output()
            .unwrap(),
        "failed its checksum",
    );
    f.manifest(None);
    let file = File::create(f.tmp.path().join("source.tar.gz")).unwrap();
    let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
    gz.write_all(b"unexpected source").unwrap();
    gz.finish().unwrap();
    failure(
        f.cmd("headless-start")
            .env("MISSING_IMAGES", "1")
            .output()
            .unwrap(),
        "does not match",
    );
}

#[test]
fn headless_status_reports_docker_errors_and_engine_mismatch() {
    let f = Fixture::new();
    failure(
        f.cmd("headless-status")
            .env("INSPECT_ERROR", "Docker could not read the container")
            .output()
            .unwrap(),
        "Docker could not read the container",
    );
    f.identity();
    fs::write(f.state.join("desktop-engine"), "engine").unwrap();
    failure(
        f.cmd("headless-status")
            .env("ENGINE_ID", "other")
            .output()
            .unwrap(),
        "original Docker engine",
    );
    failure(
        f.cmd("headless-stop")
            .env("ENGINE_ID", "other")
            .output()
            .unwrap(),
        "original Docker engine",
    );
    let out = f
        .cmd("status")
        .env("PATH", f.state.join("no-docker"))
        .output()
        .unwrap();
    assert!(out.status.success());
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status["stage"], "existing");
}

#[test]
fn large_docker_errors_reach_the_caller_and_failed_start_can_retry() {
    let f = Fixture::new();
    f.identity();
    let folder = f.state.join("a3ed15df-55e0-47af-94c2-5485cfda8531");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("journal.sqlite"), "").unwrap();
    fs::write(f.state.join("volume"), "").unwrap();
    failure(
        f.cmd("headless-start")
            .env("LOUD_START", "1")
            .output()
            .unwrap(),
        "Docker rejected gateway start.",
    );
    let engine = f.state.join("desktop-engine");
    assert_eq!(fs::read_to_string(&engine).unwrap(), "engine");
    assert_eq!(engine.metadata().unwrap().permissions().mode() & 0o077, 0);
    assert!(f.run("headless-start").contains("Host is online."));
}

fn wait_for(path: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(Instant::now() < deadline, "did not see {}", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn stop_waits_for_an_in_progress_start() {
    let f = Fixture::new();
    f.identity();
    let mut start = f
        .cmd("headless-start")
        .env("PAUSE_CREATE", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&f.state.join("phase"));
    let mut stop = f
        .cmd("headless-stop")
        .env("STOP_READY", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&f.state.join("stop-ready"));
    std::thread::sleep(Duration::from_millis(200));
    let early_stop = stop.try_wait().unwrap();
    fs::write(f.state.join("continue"), "").unwrap();
    let stopped = stop.wait_with_output().unwrap();
    start.wait().unwrap();
    assert!(
        early_stop.is_none(),
        "stop returned before creation finished"
    );
    assert!(stopped.status.success());
    assert_eq!(
        String::from_utf8_lossy(&stopped.stdout).trim(),
        "Host is stopped."
    );
    assert_eq!(
        fs::read_to_string(f.state.join("phase")).unwrap().trim(),
        "exited"
    );
}
