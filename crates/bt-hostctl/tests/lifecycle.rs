#![cfg(unix)]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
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
  info) case "$*" in *SecurityOptions*) echo '[]';; *) echo engine;; esac ;;
  image) [ -z "$MISSING_IMAGES" ] && echo "$VERSION" ;;
  container) [ -f "$STATE/phase" ] || exit 1
    read -r phase < "$STATE/phase"
    echo "$LABEL $phase $VERSION ${STARTED:-2000-01-01T00:00:00Z}" ;;
  context) case "$2" in inspect) [ "$DOCKER_CONTEXT" = keep ] && echo unix:///saved.sock || exit 1 ;; show) echo keep ;; esac ;;
  run) echo 998 ;;
  create) printf '%s\n' "$@" > "$STATE/create-args" ;;
  start) echo running > "$STATE/phase"
    printf '{"stage":"online"}' > "$STATE/headless-status.json" ;;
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
