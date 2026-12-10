use crate::{
    engine::Container,
    host::{Host, Status, read_json},
};
use std::{
    fs::{self, File},
    io::{self, Error, Write},
    time::{Duration, Instant},
};

impl Host {
    pub fn check_gateway_lock(&self) -> io::Result<()> {
        let lock = match File::open(self.dir.join("gateway.lock")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        lock.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => Error::other("The original gateway is running. Stop its serving process when ready, then run belltower host with the same state directory."),
            fs::TryLockError::Error(e) => e,
        })
    }

    pub fn headless_status(&self, container: &Container) -> Status {
        if container.phase.is_empty() {
            return Status::new("stopped", false);
        }
        let mut st = Status::new("starting", true);
        let path = self.dir.join("headless-status.json");
        let modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if modified.zip(container.started).is_some_and(|(m, s)| m >= s) {
            st = match read_json(&path) {
                Ok(receipt) => receipt,
                Err(_) => return Status::error("Cannot read the host's startup status."),
            };
            st.managed = true;
        }
        if container.phase != "running" && st.stage != "error" {
            st = Status::new("stopped", true);
        }
        if st.stage == "online" {
            let Some(workspace) = self.workspace() else {
                return Status::error("Cannot read the running host's certificate.");
            };
            st.workspace = workspace;
        }
        st
    }

    pub fn run_headless(&self, action: &str, writer: &mut impl Write) -> io::Result<()> {
        match action {
            "containers" => {
                self.enable_containers()?;
                return writeln!(writer, "Containerized workspaces are ready.");
            }
            "stop" => {
                self.stop()?;
                return writeln!(writer, "Host is stopped.");
            }
            "status" => {
                self.engine.socket()?;
                self.verify_engine(&self.engine.id()?)?;
                return show(writer, &self.status()?);
            }
            "start" => {
                self.start()?;
            }
            _ => return Err(Error::other(format!("Unknown host action {action:?}."))),
        }
        let mut previous = Status::default();
        let mut deadline = Instant::now();
        loop {
            let st = self.status()?;
            if st != previous {
                if st.stage == "stopped" {
                    return Err(Error::other(format!(
                        "The gateway exited during startup. Check docker logs {}.",
                        self.name
                    )));
                }
                show(writer, &st)?;
                if st.stage == "online" {
                    return Ok(());
                }
                deadline = Instant::now()
                    + Duration::from_secs(if st.stage == "approval" { 11 * 60 } else { 90 });
                previous = st;
            }
            if Instant::now() >= deadline {
                return Err(Error::other(
                    "The host has not connected yet. Run belltower host again to check setup.",
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn show(w: &mut impl Write, st: &Status) -> io::Result<()> {
    match st.stage.as_str() {
        "online" => {
            writeln!(w, "Host is online.")?;
            writeln!(
                w,
                "Open in Belltower: belltower://{}",
                st.workspace.trim_start_matches("https://")
            )?;
            writeln!(w, "Continue in browser: {}", st.workspace)
        }
        "approval" => {
            writeln!(
                w,
                "Open this link on your own computer and approve the matching code with ORCID."
            )?;
            writeln!(w, "{}", st.approval)?;
            writeln!(w, "Approval code: {}", st.code)
        }
        "connecting" => writeln!(w, "Connecting to OpenSci…"),
        "starting" => writeln!(w, "Checking the workspace runtime…"),
        "stopped" => writeln!(w, "Host is stopped."),
        "error" => Err(Error::other(st.message.clone())),
        stage => Err(Error::other(format!("Unrecognized host status {stage:?}."))),
    }
}
