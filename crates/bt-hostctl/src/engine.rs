use crate::host::Host;
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Error, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Container {
    pub owner: String,
    pub phase: String,
    pub version: String,
}

pub struct Engine {
    saved: Option<String>,
    local: Option<crate::provision::Endpoint>,
    container_setup: bool,
}

pub fn valid_context(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

pub fn digest(mut reader: impl Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut reader, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

impl Engine {
    pub fn load(state: &Path, container_setup: bool) -> Self {
        let saved = if env("DOCKER_HOST").is_none() && env("DOCKER_CONTEXT").is_none() {
            fs::read_to_string(state.join("desktop-context"))
                .ok()
                .filter(|s| valid_context(s))
        } else {
            None
        };
        Self {
            local: crate::provision::active(),
            saved,
            container_setup,
        }
    }

    pub fn configured(endpoint: crate::provision::Endpoint) -> Self {
        Self {
            saved: None,
            local: Some(endpoint),
            container_setup: true,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = if let Some(endpoint) = &self.local {
            let mut cmd = Command::new(&endpoint.bin);
            endpoint.configure(&mut cmd);
            cmd
        } else {
            Command::new("docker")
        };
        cmd.args(args).stdin(Stdio::null());
        if let Some(context) = &self.saved {
            cmd.env("DOCKER_CONTEXT", context);
        }
        cmd
    }

    pub fn output(&self, args: &[&str]) -> io::Result<String> {
        // Capture both streams while waiting without blocking Docker on a full pipe.
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        let mut child = self
            .command(args)
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    let message = if self.container_setup {
                        "Install Docker Engine and its CLI on the server, then run belltower service containers."
                    } else {
                        "Open Docker Desktop or start your local Docker engine, then try again."
                    };
                    Error::new(e.kind(), message)
                } else {
                    e
                }
            })?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::new(
                    io::ErrorKind::TimedOut,
                    "Docker took too long to respond.",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let stream = if status.success() {
            &mut stdout
        } else {
            &mut stderr
        };
        stream.rewind()?;
        let mut output = Vec::new();
        stream.read_to_end(&mut output)?;
        let output = String::from_utf8_lossy(&output).trim().to_owned();
        if status.success() {
            Ok(output)
        } else if output.is_empty() {
            Err(Error::other(format!(
                "docker {} exited with {status}",
                args[0]
            )))
        } else {
            Err(Error::other(output))
        }
    }

    pub fn endpoint(&self) -> io::Result<String> {
        if let Some(local) = &self.local {
            return Ok(local.socket.clone());
        }
        let endpoint = match (env("DOCKER_HOST"), env("DOCKER_CONTEXT")) {
            (Some(host), None) => host,
            _ => self.output(&[
                "context",
                "inspect",
                "--format",
                r#"{{(index .Endpoints "docker").Host}}"#,
            ])?,
        };
        if !endpoint.starts_with("unix:///") {
            return Err(Error::other(
                "Isolated folders need a local Docker socket on the selected host.",
            ));
        }
        Ok(endpoint)
    }

    pub fn socket(&self) -> io::Result<PathBuf> {
        let endpoint = self.endpoint()?;
        let path = endpoint
            .strip_prefix("unix://")
            .filter(|p| p.starts_with('/'))
            .ok_or_else(|| Error::other("Hosting requires a local Docker engine."))?;
        Ok(PathBuf::from(if cfg!(target_os = "macos") {
            "/var/run/docker.sock"
        } else {
            path
        }))
    }

    pub fn id(&self) -> io::Result<String> {
        match self.output(&["info", "--format", "{{.ID}}"]) {
            Ok(id) if !id.is_empty() => Ok(id),
            Err(e) if e.to_string().to_lowercase().contains("permission denied") => {
                Err(Error::other(
                    "Docker denied access to this account. Check your local Docker context and socket permissions, then run docker info as this user. Sign in again if your group membership changed.",
                ))
            }
            Err(e) => Err(e),
            _ => Err(Error::other(
                "Cannot reach the local Docker engine. Start Docker and check that docker info works as this user.",
            )),
        }
    }

    pub fn current_context(&self) -> Option<String> {
        if env("DOCKER_HOST").is_some() && env("DOCKER_CONTEXT").is_none() {
            return None;
        }
        self.output(&["context", "show"])
            .ok()
            .filter(|s| valid_context(s))
    }

    pub fn inspect(&self, name: &str) -> io::Result<Container> {
        let info = match self.output(&[
            "container",
            "inspect",
            "--format",
            r#"{{index .Config.Labels "org.belltower.desktop"}}|{{.State.Status}}|{{index .Config.Labels "org.belltower.runtime"}}"#,
            name,
        ]) {
            Err(e) if e.to_string().lines().any(|line| {
                line.ends_with(&format!("No such container: {name}"))
                    || line.ends_with(&format!("No such object: {name}"))
            }) => return Ok(Container::default()),
            result => result?,
        };
        let fields: Vec<_> = info.split('|').collect();
        match fields.as_slice() {
            [owner, phase, version] if !phase.is_empty() => Ok(Container {
                owner: (*owner).into(),
                phase: (*phase).into(),
                version: (*version).into(),
            }),
            _ => Err(Error::other("Cannot read the gateway container's status.")),
        }
    }

    pub fn logged(&self, log: &File, input: Option<File>, args: &[&str]) -> io::Result<()> {
        let mut cmd = self.command(args);
        if let Some(file) = input {
            cmd.stdin(file);
        }
        let status = cmd
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::other(format!(
                "docker {} exited with {status}",
                args[0]
            )))
        }
    }
}

impl Host {
    // The CLI ships only the image digest. Fetch after checking Docker
    // access and the exact image label, and keep the verified file descriptor.
    fn runtime_archive(&self) -> io::Result<File> {
        let path = self.resources.join("runtime.tar.gz");
        if !self.container_setup || path.try_exists()? {
            return File::open(path);
        }
        let version = env!("CARGO_PKG_VERSION");
        let cpu = std::env::consts::ARCH;
        let url = format!(
            "https://github.com/sbooeshaghi/belltower/releases/download/v{version}/belltower-v{version}-{cpu}-unknown-linux-musl-runtime.tar.gz"
        );
        eprintln!("Downloading the Docker runtime for Belltower {version}…");
        let mut file = tempfile::tempfile_in(&self.dir)?;
        let mut response = reqwest::blocking::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(1200))
            .build().and_then(|client| client.get(url).send())
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|e| Error::other(format!("Could not download the Docker runtime ({}). Retry with belltower service containers.", e.without_url())))?;
        let limit = 2 * 1024 * 1024 * 1024_u64;
        if io::copy(&mut response.by_ref().take(limit), &mut file)? == limit {
            return Err(Error::other("Docker runtime exceeds the 2 GiB limit."));
        }
        file.rewind()?;
        Ok(file)
    }

    pub fn tag(&self, kind: &str) -> String {
        format!("belltower-desktop-{kind}:{}", &self.config.version[..16])
    }

    fn image_ready(&self, tag: &str) -> bool {
        self.engine
            .output(&[
                "image",
                "inspect",
                "--format",
                r#"{{index .Config.Labels "org.belltower.runtime"}}"#,
                tag,
            ])
            .is_ok_and(|v| v == self.config.version)
    }

    pub fn images(&self, log: &File, include_gateway: bool) -> io::Result<()> {
        let mut images = vec![(self.tag("workspace"), "containers/workspace/Dockerfile")];
        if include_gateway {
            images.push((self.tag("host"), "deploy/reference-host/Dockerfile"));
        }
        let ready = || images.iter().all(|(tag, _)| self.image_ready(tag));
        if ready() {
            return Ok(());
        }
        if self.container_setup {
            eprintln!(
                "Preparing the workspace runtime. Build and load progress: {}",
                self.log_path().display()
            );
        }
        if let Some(sum) = &self.config.archive_sha256 {
            let mut file = self.runtime_archive()?;
            if &digest(&mut file)? != sum {
                return Err(Error::other(
                    "The bundled runtime failed its checksum. Reinstall Belltower and try again.",
                ));
            }
            file.rewind()?;
            self.engine.logged(log, Some(file), &["load"]).map_err(|_| Error::other("Docker could not load the bundled runtime. Check Docker disk space and the setup log."))?;
        } else {
            let mut file = File::open(self.resources.join("source.tar.gz"))?;
            if digest(GzDecoder::new(&mut file))? != self.config.version {
                return Err(Error::other(
                    "The runtime source does not match the installed version. Reinstall Belltower and try again.",
                ));
            }
            let label = format!("org.belltower.runtime={}", self.config.version);
            for (tag, path) in &images {
                if self.image_ready(tag) {
                    continue;
                }
                file.rewind()?;
                self.engine.logged(log, Some(file.try_clone()?), &["build","--label",&label,"-t",tag,"-f",path,"-"])
                    .map_err(|_| Error::other("Docker could not prepare the workspace runtime. Check free disk space and the setup log."))?;
            }
        }
        if !ready() {
            return Err(Error::other(
                "The installed images do not match this Belltower runtime.",
            ));
        }
        Ok(())
    }
}
