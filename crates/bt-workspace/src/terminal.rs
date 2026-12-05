//! Start the PTY in the same execution boundary as the session's project tools.
use super::{CONTAINER_ROOT, Workspace};
use bt_core::Result;
use camino::Utf8Path;
use std::process::Stdio;
use tokio::process::{Child, Command};

impl Workspace {
    pub fn open_terminal(&self, root: &Utf8Path, cols: u16, rows: u16) -> Result<Child> {
        let mut command = match self {
            Self::Container(container) => {
                let mut docker = Command::new("docker");
                docker.args([
                    "exec",
                    "-i",
                    "--workdir",
                    CONTAINER_ROOT,
                    &container.id,
                    "python3",
                ]);
                docker
            }
            Self::Local => {
                if !cfg!(unix) {
                    return Err(bt_core::BelltowerError::Unsupported(
                        "A local terminal requires a POSIX workspace.".into(),
                    ));
                }
                let mut python = Command::new("python3");
                python
                    .current_dir(root)
                    .env_clear()
                    .env(
                        "PATH",
                        std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
                    )
                    .env("HOME", root.as_str())
                    .env("LANG", "en_US.UTF-8");
                python
            }
        };
        Ok(command
            .args([
                "-I",
                "-S",
                "-u",
                "-c",
                include_str!("terminal.py"),
                &cols.to_string(),
                &rows.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?)
    }
}
