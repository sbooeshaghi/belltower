//! Private engine bootstrap. Only the host invokes this, never a worker or a client.
//! Downloads are release-pinned and installed atomically under the user's account.
use crate::engine::{Engine, digest};
use std::{
    env, fs,
    io::{self, Error, Read, Seek},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, serde::Serialize)]
pub struct Endpoint {
    pub bin: PathBuf,
    pub socket: String,
}

impl Endpoint {
    pub fn configure(&self, cmd: &mut Command) {
        cmd.env_remove("DOCKER_CONTEXT")
            .env("DOCKER_HOST", &self.socket);
    }

    fn ready(&self) -> bool {
        Engine::configured(self.clone()).id().is_ok()
    }
}

fn private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.uid() != rustix::process::getuid().as_raw() || m.mode() & 0o077 != 0 {
        return Err(Error::other(format!(
            "A private user directory is required at {}",
            dir.display()
        )));
    }
    Ok(())
}

fn which(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        })
}

fn run(command: &mut Command, seconds: u64) -> io::Result<()> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).spawn()?;
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(Error::other(format!(
                    "{} failed ({status})",
                    command.get_program().to_string_lossy()
                )))
            };
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::new(
                io::ErrorKind::TimedOut,
                "Isolated folder setup timed out. Try again.",
            ));
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn fetch(dir: &Path, url: &str, sha: &str, binary: Option<&str>) -> io::Result<()> {
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(240))
        .build()
        .map_err(Error::other)?;
    let mut response = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| Error::other(e.without_url()))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    let cap = 256 * 1024 * 1024;
    if io::copy(&mut response.by_ref().take(cap), file.as_file_mut())? == cap {
        return Err(Error::other("Engine package exceeds the download limit."));
    }
    file.rewind()?;
    if digest(&file)? != sha {
        return Err(Error::other("Engine package failed checksum verification."));
    }
    if let Some(name) = binary {
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
        file.persist_noclobber(dir.join(name))
            .map_err(|e| e.error)?;
    } else {
        run(
            Command::new(if Path::new("/usr/bin/tar").is_file() {
                "/usr/bin/tar"
            } else {
                "/bin/tar"
            })
            .arg("-xzf")
            .arg(file.path())
            .arg("-C")
            .arg(dir),
            90,
        )?;
    }
    Ok(())
}

fn tools(
    root: &Path,
    version: &str,
    install: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let target = root.join(version);
    if !target.try_exists()? {
        let stage = tempfile::tempdir_in(root)?;
        install(stage.path())?;
        fs::rename(stage.path(), &target)?;
    }
    Ok(target)
}

fn managed_root() -> io::Result<PathBuf> {
    Ok(env::home_dir()
        .ok_or_else(|| Error::other("Set HOME for isolated folders."))?
        .join(".local/share/belltower/engine"))
}

fn saved(root: &Path) -> io::Result<Endpoint> {
    let socket = fs::read_to_string(root.join("endpoint"))?;
    if !socket.starts_with("unix:///") {
        return Err(Error::other("Invalid engine socket."));
    }
    Ok(Endpoint {
        socket,
        bin: fs::read_link(root.join("client"))?,
    })
}

pub fn active() -> Option<Endpoint> {
    if env::var_os("DOCKER_HOST").is_some() || env::var_os("DOCKER_CONTEXT").is_some() {
        return None;
    }
    let root = managed_root().ok()?;
    if let Ok(endpoint) = saved(&root) {
        return Some(endpoint);
    }
    #[cfg(target_os = "linux")]
    {
        // Reuse an existing per-user Belltower service from interactive shells.
        let bin = root.with_file_name("docker").join("client/docker");
        let path =
            PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?).join("belltower-docker/docker.sock");
        if bin.is_file() && path.exists() {
            return Some(Endpoint {
                bin,
                socket: format!("unix://{}", path.display()),
            });
        }
    }
    None
}

pub fn ensure(state: &Path) -> io::Result<Endpoint> {
    let root = managed_root()?;
    private_dir(&root)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("setup.lock"))?;
    guard.lock()?;
    let explicit = env::var_os("DOCKER_HOST").is_some() || env::var_os("DOCKER_CONTEXT").is_some();
    let managed = root.join("endpoint").try_exists()?;
    if !managed || explicit {
        let engine = Engine::load(state, true);
        let local = (|| {
            let socket = engine.endpoint()?;
            let bin = active()
                .map(|e| e.bin)
                .or_else(|| which("docker"))
                .ok_or_else(|| Error::other("No local engine client."))?;
            let endpoint = Endpoint { bin, socket };
            Engine::configured(endpoint.clone()).id()?;
            Ok(endpoint)
        })();
        if local.is_ok()
            || explicit
            || state.join("desktop-engine").exists()
            || state.join("scope.json").exists()
        {
            return local;
        }
    }
    if managed {
        let prior = saved(&root)?;
        if prior.ready() {
            return Ok(prior);
        }
    }
    let endpoint = start(&root)?;
    for _ in 0..60 {
        if endpoint.ready() {
            let link = root.join("client.next");
            if link.is_symlink() {
                fs::remove_file(&link)?;
            }
            std::os::unix::fs::symlink(&endpoint.bin, &link)?;
            fs::rename(link, root.join("client"))?;
            fs::write(root.join("endpoint.next"), &endpoint.socket)?;
            fs::rename(root.join("endpoint.next"), root.join("endpoint"))?;
            return Ok(endpoint);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(Error::other(
        "The isolated folder engine did not become ready.",
    ))
}

#[cfg(target_os = "macos")]
fn start(root: &Path) -> io::Result<Endpoint> {
    let home =
        env::home_dir().ok_or_else(|| Error::other("Set HOME to prepare isolated folders."))?;
    let arm = cfg!(target_arch = "aarch64");
    let cpu = if arm { "arm64" } else { "x86_64" };
    let installed = which("colima").zip(which("limactl")).zip(which("docker"));
    let (colima, bin) = if let Some(((colima, _), bin)) = installed {
        (colima, bin)
    } else {
        let dir = tools(root, "colima-0.10.3-lima-2.3.0", |dir| {
            fetch(
                dir,
                &format!(
                    "https://github.com/lima-vm/lima/releases/download/v2.3.0/lima-2.3.0-Darwin-{cpu}.tar.gz"
                ),
                if arm {
                    "b7af444bd8f91d3c307477e562f2cf3bd7595d62b9429185e4fa841563578cfc"
                } else {
                    "d58bc7d6b8158d638720d8c8fdb17eb58527dfead6a29a5b60f48a35ee4a65a6"
                },
                None,
            )?;
            fetch(
                &dir.join("bin"),
                &format!(
                    "https://github.com/abiosoft/colima/releases/download/v0.10.3/colima-Darwin-{cpu}"
                ),
                if arm {
                    "980ad8bf61a4ca370243f4cb41401a61276dcd2c2502bee7b9b86f9250169f34"
                } else {
                    "3082737fe8a98afda11cba7d9a20b6e56fe80c6153464beda04bec630758770b"
                },
                Some("colima"),
            )?;
            fetch(
                dir,
                &format!(
                    "https://download.docker.com/mac/static/stable/{}/docker-29.10.1.tgz",
                    env::consts::ARCH
                ),
                if arm {
                    "c4fc3a3afe720b76a23d499a8f43d5b9774a09f7b85f1af75d9005b32a7b2cf4"
                } else {
                    "3dc940c19679e254a9d03930af5fa03aeff14b35200b0d5945e1b018eba60e7f"
                },
                None,
            )?;
            fs::rename(dir.join("docker/docker"), dir.join("bin/docker"))
        })?;
        (dir.join("bin/colima"), dir.join("bin/docker"))
    };
    // The gateway needs only its own private state. Never mount Colima's default home.
    let gateway = home.join("Library/Application Support/OpenSci/WorkspaceHost");
    private_dir(&gateway)?;
    let profile = home.join(".colima/belltower");
    let mut command = Command::new(&colima);
    let mut paths = vec![colima.parent().unwrap().to_owned()];
    paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    command
        .env("PATH", env::join_paths(paths).map_err(Error::other)?)
        .env_remove("COLIMA_HOME")
        .env_remove("LIMA_HOME")
        .args([
            "start",
            "belltower",
            "--activate=false",
            "--ssh-config=false",
            "--template=false",
            "--runtime",
            "docker",
            "--cpus",
            "2",
            "--memory",
            "3",
            "--disk",
            "16",
            "--mount",
        ])
        .arg(format!("{}:w", gateway.display()));
    run(&mut command, 600)?;
    Ok(Endpoint {
        bin,
        socket: format!("unix://{}", profile.join("docker.sock").display()),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn start(_: &Path) -> io::Result<Endpoint> {
    Err(Error::other(
        "Automatic engine setup is unavailable on this system.",
    ))
}

#[cfg(target_os = "linux")]
fn rootless_launcher(program: &Path) -> io::Result<Command> {
    // Static RootlessKit needs USER when the account comes from directory
    // services. Resolve the effective user through the host's name service.
    let id = if Path::new("/usr/bin/id").is_file() {
        "/usr/bin/id"
    } else {
        "/bin/id"
    };
    let output = Command::new(id).arg("-un").env_clear().output()?;
    let user = std::str::from_utf8(&output.stdout)
        .map_err(Error::other)?
        .trim_end();
    if !output.status.success() || user.is_empty() {
        return Err(Error::other(
            "Cannot identify the user for rootless Docker.",
        ));
    }
    let mut command = Command::new(program);
    command.env_clear().env("USER", user).env(
        "HOME",
        env::home_dir().ok_or_else(|| Error::other("Missing home directory."))?,
    );
    Ok(command)
}

#[cfg(target_os = "linux")]
fn start(root: &Path) -> io::Result<Endpoint> {
    use std::os::unix::process::CommandExt;
    let uid = rustix::process::getuid().as_raw();
    if uid == 0
        || ["newuidmap", "newgidmap", "nsenter"]
            .iter()
            .any(|name| which(name).is_none())
    {
        return Err(Error::other(
            "This host needs user namespaces and uidmap for isolated folders. Choose a private host folder or a different host.",
        ));
    }
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
    let runtime = if runtime.is_dir() {
        runtime.join("belltower-engine")
    } else {
        root.join("run")
    };
    private_dir(&runtime)?;
    let dir = tools(root, "docker-29.10.2", |dir| {
        let arch = env::consts::ARCH;
        let arm = arch == "aarch64";
        for (package, sha) in [
            (
                "docker",
                if arm {
                    "99b00c61e432feedd1c723fb95c9d8b639e7d46948d527346764f467611d205f"
                } else {
                    "6813af07af22b513006ef8c5a06ce9de8e19342274fdd300999ebd11ef5501d9"
                },
            ),
            (
                "docker-rootless-extras",
                if arm {
                    "9cdadfde2a77c27308ed06d0b610e9ddaf8b21449cb38f99f674020de91fc932"
                } else {
                    "6d5c1ca19b94d47a7fe07af0156fb1a228728880d2a45baaa013afa39bf2d200"
                },
            ),
        ] {
            fetch(
                dir,
                &format!(
                    "https://download.docker.com/linux/static/stable/{arch}/{package}-29.10.2.tgz"
                ),
                sha,
                None,
            )?;
        }
        // dockerd bind-mounts this executable into the worker. Even under
        // umask 077, the mapped non-root worker UID must be able to run it.
        // Its parent directory remains private to the host account.
        fs::set_permissions(
            dir.join("docker/docker-init"),
            fs::Permissions::from_mode(0o755),
        )
    })?;
    let socket = format!("unix://{}/docker.sock", runtime.display());
    let endpoint = Endpoint {
        socket,
        bin: dir.join("docker/docker"),
    };
    if endpoint.ready() {
        return Ok(endpoint);
    }
    let log = fs::File::create(root.join("engine.log"))?;
    // Minimal login shells often omit /sbin. The rootless launcher needs
    // sysctl inside its own network namespace even for the offline worker.
    let mut paths = vec![
        dir.join("docker"),
        dir.join("docker-rootless-extras"),
        PathBuf::from("/usr/sbin"),
        PathBuf::from("/sbin"),
    ];
    paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    let mut child = rootless_launcher(&dir.join("docker-rootless-extras/dockerd-rootless.sh"))?
        .process_group(0)
        .stdin(Stdio::null())
        .stderr(log.try_clone()?)
        .stdout(log)
        .env("PATH", env::join_paths(paths).map_err(Error::other)?)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env(
            "DOCKERD_ROOTLESS_ROOTLESSKIT_STATE_DIR",
            runtime.join("rootlesskit"),
        )
        .env("DOCKERD_ROOTLESS_ROOTLESSKIT_NET", "none")
        .env("DOCKERD_ROOTLESS_ROOTLESSKIT_PORT_DRIVER", "none")
        .arg(format!("--host={}", endpoint.socket))
        .arg(format!("--pidfile={}/engine.pid", runtime.display()))
        .arg(format!("--exec-root={}/exec", runtime.display()))
        .arg(format!("--data-root={}/data", root.display()))
        .args([
            "--feature=containerd-snapshotter=false",
            "--bridge=none",
            "--ip-forward=false",
            "--ip-masq=false",
            "--iptables=false",
            "--ip6tables=false",
        ])
        .spawn()?;
    for _ in 0..120 {
        if endpoint.ready() {
            return Ok(endpoint);
        }
        if child.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(Error::other(format!(
        "This host cannot start a private engine. Check user namespaces and subordinate IDs. Details in {}",
        root.join("engine.log").display()
    )))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn rootless_launcher_resolves_the_service_account_without_inheriting_its_environment() {
    let output = rootless_launcher(Path::new("/usr/bin/env"))
        .unwrap()
        .output()
        .unwrap();
    assert!(output.status.success());
    let vars = String::from_utf8(output.stdout).unwrap();
    let user = Command::new("id").arg("-un").output().unwrap();
    assert!(user.status.success());
    let login = String::from_utf8(user.stdout).unwrap();
    assert!(
        vars.lines()
            .any(|v| v == format!("USER={}", login.trim_end()))
    );
    assert!(vars.lines().any(|v| v.starts_with("HOME=")));
    assert_eq!(vars.lines().count(), 2);
}
