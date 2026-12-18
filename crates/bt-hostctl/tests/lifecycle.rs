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
        fs::create_dir(f.tmp.path().join("Resources")).unwrap();
        fs::create_dir(f.tmp.path().join("MacOS")).unwrap();
        let helper = f.tmp.path().join("MacOS/bt-server");
        fs::write(
            &helper,
            r#"#!/bin/sh
[ "$1" = "--desktop-account" ] && [ "$2" = "handoff" ] || exit 1
[ "$BELLTOWER_ACCOUNT_ORIGIN" = "https://router.example" ] || exit 1
printf '%043d\n' 1
"#,
        )
        .unwrap();
        fs::set_permissions(helper, fs::Permissions::from_mode(0o755)).unwrap();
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
    echo "$LABEL|$phase|$VERSION" ;;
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
    echo running > "$STATE/phase" ;;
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
        fs::write(
            self.tmp.path().join("Resources/runtime.json"),
            manifest.to_string(),
        )
        .unwrap();
    }
    fn cmd(&self, action: &str) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_bt-hostctl"));
        c.arg(action)
            .arg(self.tmp.path().join("Resources"))
            .arg(&self.state)
            .env("PATH", self.tmp.path())
            .env("HOME", self.tmp.path())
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
    fn desktop(&self, action: &str) -> Value {
        serde_json::from_str(&self.run(action)).unwrap()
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
    assert_eq!(f.desktop("status")["stage"], "new");
    assert!(!f.state.exists());
    f.identity();
    let workspace = format!(
        "https://router.example/connect/{:x}/workspace",
        Sha256::digest(b"test")
    );
    let out = f
        .cmd("status")
        .env("PATH", f.state.join("no-docker"))
        .output()
        .unwrap();
    assert!(out.status.success());
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        status,
        json!({"stage":"existing","managed":false,"workspace":workspace})
    );
}

#[test]
fn desktop_starts_and_stops_a_loopback_gateway() {
    let f = Fixture::new();
    let started = f.desktop("start");
    let ticket = f.state.join("controller.ticket");
    assert_eq!(
        fs::metadata(&ticket).unwrap().permissions().mode() & 0o077,
        0
    );
    assert_eq!(fs::read(&ticket).unwrap().len(), 44);
    assert_eq!(started, json!({"stage":"connecting","managed":true}));
    let args = fs::read_to_string(f.state.join("create-args")).unwrap();
    assert!(args.contains("--publish\n127.0.0.1::7427\n"));
    assert!(args.contains("/host.py\ndesktop\n--device-port\n7427\n--device-container\n"));
    fs::remove_file(f.state.join("create-args")).unwrap();
    assert_eq!(f.desktop("start"), started);
    assert!(!f.state.join("create-args").exists());
    assert_eq!(f.desktop("stop")["stage"], "stopped");
    assert_eq!(f.desktop("start"), started);
    assert!(!f.state.join("create-args").exists());
}

#[test]
fn linux_container_setup_uses_the_saved_engine_without_starting_a_gateway() {
    let f = Fixture::new();
    f.identity();
    fs::write(f.state.join("desktop-context"), "keep").unwrap();
    let out = f
        .cmd("headless-containers")
        .env_remove("DOCKER_HOST")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The gateway uses this exact client, even when Docker is outside PATH.
    let endpoint: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        endpoint["bin"],
        f.tmp.path().join("docker").to_str().unwrap()
    );
    assert_eq!(endpoint["socket"], "unix:///saved.sock");
    assert_eq!(
        fs::read_to_string(f.state.join("desktop-engine")).unwrap(),
        "engine"
    );
    #[cfg(target_os = "macos")]
    let socket = "/var/run/docker.sock";
    #[cfg(not(target_os = "macos"))]
    let socket = "/saved.sock";
    assert_eq!(
        fs::read_to_string(f.state.join("container-socket")).unwrap(),
        socket
    );
    assert!(!f.state.join("phase").exists());
    assert!(!f.state.join("create-args").exists());
}

#[test]
fn permission_errors_precede_desktop_start_and_container_setup() {
    let f = Fixture::new();
    fs::write(
        f.tmp.path().join("docker"),
        "#!/bin/sh\necho 'permission denied' >&2\nexit 1\n",
    )
    .unwrap();
    for action in ["start", "headless-containers"] {
        failure(f.cmd(action).output().unwrap(), "docker info as this user");
        failure(
            f.cmd(action)
                .env("DOCKER_HOST", "ssh://remote")
                .output()
                .unwrap(),
            "local Docker",
        );
        assert!(!f.state.join("create-args").exists());
        assert!(!f.state.join("container-socket").exists());
    }
}

#[test]
fn container_setup_requires_private_state_and_the_original_engine() {
    let f = Fixture::new();
    f.identity();
    fs::write(f.state.join("desktop-engine"), "other").unwrap();
    failure(
        f.cmd("headless-containers").output().unwrap(),
        "original host connection",
    );
    fs::set_permissions(&f.state, fs::Permissions::from_mode(0o755)).unwrap();
    failure(f.cmd("headless-containers").output().unwrap(), "private");
    assert!(!f.state.join("container-socket").exists());
    assert_eq!(
        fs::read_to_string(f.state.join("desktop-engine")).unwrap(),
        "other"
    );
}

#[test]
fn verify_bundled_and_source_runtime_before_loading() {
    let f = Fixture::new();
    f.manifest(Some(&"0".repeat(64)));
    fs::write(f.tmp.path().join("Resources/runtime.tar.gz"), b"changed").unwrap();
    failure(
        f.cmd("headless-containers")
            .env("MISSING_IMAGES", "1")
            .output()
            .unwrap(),
        "failed its checksum",
    );
    f.manifest(None);
    let file = File::create(f.tmp.path().join("Resources/source.tar.gz")).unwrap();
    let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
    gz.write_all(b"unexpected source").unwrap();
    gz.finish().unwrap();
    failure(
        f.cmd("headless-containers")
            .env("MISSING_IMAGES", "1")
            .output()
            .unwrap(),
        "does not match",
    );
}

#[test]
fn desktop_start_and_stop_report_docker_errors_and_engine_mismatch() {
    let f = Fixture::new();
    failure(
        f.cmd("start")
            .env("INSPECT_ERROR", "Docker could not read the container")
            .output()
            .unwrap(),
        "Docker could not read the container",
    );
    f.identity();
    fs::write(f.state.join("desktop-engine"), "engine").unwrap();
    for action in ["start", "stop"] {
        failure(
            f.cmd(action).env("ENGINE_ID", "other").output().unwrap(),
            "original host connection",
        );
    }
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
        f.cmd("start").env("LOUD_START", "1").output().unwrap(),
        "Docker rejected gateway start.",
    );
    let engine = f.state.join("desktop-engine");
    assert_eq!(fs::read_to_string(&engine).unwrap(), "engine");
    assert_eq!(engine.metadata().unwrap().permissions().mode() & 0o077, 0);
    assert_eq!(f.desktop("start")["stage"], "connecting");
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
        .cmd("start")
        .env("PAUSE_CREATE", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&f.state.join("phase"));
    let mut stop = f
        .cmd("stop")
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
    let status: Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(status["stage"], "stopped");
    assert_eq!(
        fs::read_to_string(f.state.join("phase")).unwrap().trim(),
        "exited"
    );
}
