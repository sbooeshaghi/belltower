#![forbid(unsafe_code)]
use bt_core::{PortableHash, SessionId};
use bt_recorder::{Format, Recorder, Result};
use clap::{Parser, Subcommand};
use std::{io::Write, path::PathBuf};

#[derive(Parser)]
#[command(
    name = "bt-record",
    version,
    about = "Capture, review and share agent session evidence locally.",
    long_about = "A native recorder for Codex and Claude JSONL sessions and Belltower task snapshots. Push writes verified evidence to the selected filesystem remote. Exports and shares preserve the exact source by default; share --redact-secrets creates a separate common-secret-scrubbed derivative. Review before distributing."
)]
struct Cli {
    #[arg(long, global = true, default_value = ".belltower/recordings.sqlite")]
    db: PathBuf,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Open the local web viewer for .bttrace uploads (no recorder database needed).
    Serve {
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Open a scientific workspace manifest referencing native session bundles.
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Attach or resume a source file. Prints a receipt after committed capture.
    Attach {
        file: PathBuf,
        #[arg(long, value_enum, default_value = "auto")]
        format: Format,
        /// Discover and capture descendant sessions as one task.
        #[arg(long, conflicts_with = "view")]
        children: bool,
        /// Directory to scan for child JSONL files (otherwise harness layout).
        #[arg(long, requires = "children")]
        search_root: Option<PathBuf>,
        /// Keep capturing new bytes. Ctrl-C stops; reattach to resume.
        #[arg(long)]
        follow: bool,
        #[arg(long, default_value_t=1000, value_parser=clap::value_parser!(u64).range(100..=60000))]
        interval_ms: u64,
        /// Refresh an offline HTML view after each changed capture.
        #[arg(long)]
        view: Option<PathBuf>,
    },
    /// List attached sessions as JSON.
    List,
    /// Write a searchable offline HTML timeline with original source download.
    View {
        session: SessionId,
        /// Write a task review folder including captured descendants.
        #[arg(long)]
        children: bool,
        #[arg(long)]
        out: PathBuf,
    },
    /// Inspect a derived timeline as JSON, optionally searching and filtering.
    Inspect {
        session: SessionId,
        /// Inspect the captured task graph and missing-child warnings.
        #[arg(long, conflicts_with_all = ["search", "kind"])]
        children: bool,
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        kind: Option<String>,
    },
    /// Recover the exact original bytes, including unknown and incomplete records.
    Extract {
        session: SessionId,
        #[arg(long)]
        out: PathBuf,
    },
    /// Export a standard portable Belltower .bt directory.
    Export {
        session: SessionId,
        /// Export a task package containing each captured session bundle.
        #[arg(long)]
        children: bool,
        #[arg(long)]
        out: PathBuf,
    },
    /// Create an offline review folder with full evidence and snapshot checksums.
    Share {
        session: SessionId,
        /// Freeze the whole captured task and its linked review.
        #[arg(long, conflicts_with = "redact_secrets")]
        children: bool,
        #[arg(long)]
        out: PathBuf,
        /// Create a separately identified derivative masking common secrets.
        #[arg(long)]
        redact_secrets: bool,
    },
    /// Freeze task evidence, optionally including named files from the current directory.
    Pack {
        session: SessionId,
        #[arg(long)]
        out: PathBuf,
        /// Include this relative path as a workspace file at the task root's current head.
        #[arg(long = "include-file", value_name = "RELATIVE_PATH")]
        files: Vec<PathBuf>,
    },
    /// Continue a native .bttrace in a separate local workspace and sibling journal.
    Fork {
        archive: PathBuf,
        /// New working directory. The journal is stored in DIR.belltower/session.sqlite.
        #[arg(long, value_name = "DIR")]
        workspace: PathBuf,
        #[arg(long, value_name = "SHA256")]
        event_hash: Option<PortableHash>,
        /// Restore the sender's explicit file selection at this exact fork point.
        #[arg(long)]
        restore_files: bool,
    },
    /// Store a verified whole-task snapshot in a filesystem remote.
    Push {
        path: PathBuf,
        #[arg(long)]
        remote: PathBuf,
    },
    /// Restore one immutable whole-task snapshot as a .bttrace.
    Pull {
        snapshot: PortableHash,
        #[arg(long)]
        remote: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify a .bttrace archive and print the versioned task document for a reader.
    Ingest { path: PathBuf },
    /// Verify a .bttrace and report task and per-session model usage from its evidence.
    Usage { path: PathBuf },
    /// Print the current JSON Schema for the task document or archive manifest.
    Schema {
        #[arg(long)]
        manifest: bool,
    },
    /// Import a .bt bundle, shared folder or .bttrace archive; retry safely after interruption.
    Import { path: PathBuf },
    /// Check bundle integrity; shares also bind the HTML and full manifest.
    Verify {
        path: PathBuf,
        #[arg(long)]
        expected_snapshot: Option<String>,
    },
}
fn print(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    std::io::stdout().flush()?;
    Ok(())
}
fn run() -> Result<()> {
    let cli = Cli::parse();
    if let Command::Fork {
        archive,
        workspace,
        event_hash,
        restore_files,
    } = &cli.command
    {
        return print(&bt_recorder::fork_archive(
            archive,
            workspace,
            event_hash.as_ref(),
            *restore_files,
        )?);
    }
    if let Command::Serve { port, workspace } = cli.command {
        return tokio::runtime::Runtime::new()?
            .block_on(bt_recorder::serve_workspace(port, workspace.as_deref()));
    }
    if let Command::Push { path, remote } = cli.command {
        let (snapshot, storage) = bt_recorder::push_archive(&path, &remote)?;
        return print(&serde_json::json!({"snapshot_hash":snapshot, "storage":storage}));
    }
    if let Command::Pull {
        snapshot,
        remote,
        out,
    } = cli.command
    {
        return print(&bt_recorder::pull_archive(&remote, &snapshot, &out)?);
    }
    if let Command::Ingest { ref path } = cli.command {
        return print(&bt_recorder::ingest(path)?);
    }
    if let Command::Usage { ref path } = cli.command {
        let (verification, usage) = bt_recorder::archive_usage(path)?;
        return print(&serde_json::json!({"verification":verification,"usage":usage}));
    }
    if let Command::Schema { manifest } = cli.command {
        return print(&if manifest {
            bt_recorder::archive_schema()
        } else {
            bt_recorder::task_schema()
        });
    }
    if let Command::Verify {
        path,
        expected_snapshot,
    } = cli.command
    {
        let report = bt_recorder::verify(&path)?;
        if expected_snapshot.is_some() && report.snapshot_hash != expected_snapshot {
            return Err("snapshot does not match the expected identity".into());
        }
        return print(&report);
    }
    if let Command::Attach {
        file,
        format,
        children,
        search_root,
        follow,
        interval_ms,
        view,
    } = cli.command
    {
        let mut first = true;
        let mut previous_task = String::new();
        loop {
            // Release the lock between polls so view/export remain available.
            let mut recorder = Recorder::open(&cli.db)?;
            if children {
                let receipt = recorder.attach_task(&file, format, search_root.as_deref())?;
                let current = serde_json::to_string(&receipt.task)?;
                if current != previous_task {
                    print(&receipt)?;
                    previous_task = current;
                }
                drop(recorder);
                if !follow {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(interval_ms));
                continue;
            }
            let receipt = recorder.attach(&file, format)?;
            if first || receipt.added_bytes > 0 {
                print(&receipt)?;
                if let Some(path) = &view {
                    recorder.refresh_view(receipt.session_id, path)?;
                }
            }
            drop(recorder);
            first = false;
            if !follow {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(interval_ms));
        }
    }
    let mut recorder = Recorder::open(&cli.db)?;
    match cli.command {
        Command::List => print(&recorder.list()?),
        Command::View {
            session,
            out,
            children,
        } => {
            if children {
                return print(&recorder.share_task(session, &out)?);
            }
            recorder.view(session, &out)?;
            print(&serde_json::json!({"view":out}))
        }
        Command::Inspect {
            session,
            children,
            search,
            kind,
        } => {
            if children {
                return print(&recorder.task(session)?);
            }
            let mut timeline = bt_recorder::timeline(&recorder.load(session)?);
            timeline.entries.retain(|e| {
                kind.as_ref().is_none_or(|k| e.kind == *k)
                    && search.as_ref().is_none_or(|q| {
                        format!("{} {} {:?}", e.title, e.text, e.call_id)
                            .to_lowercase()
                            .contains(&q.to_lowercase())
                    })
            });
            print(&timeline)
        }
        Command::Extract { session, out } => {
            recorder.extract(session, &out)?;
            print(&serde_json::json!({"source":out}))
        }
        Command::Export {
            session,
            out,
            children,
        } => {
            if children {
                print(&recorder.share_task(session, &out)?)
            } else {
                print(&recorder.export(session, &out)?)
            }
        }
        Command::Share {
            session,
            children,
            out,
            redact_secrets,
        } => {
            if children {
                return print(&recorder.share_task(session, &out)?);
            }
            if redact_secrets {
                print(&recorder.share_redacted(session, &out)?)
            } else {
                print(&recorder.share(session, &out)?)
            }
        }
        Command::Pack {
            session,
            out,
            files,
        } => print(&recorder.pack_with_workspace_files(
            session,
            &out,
            std::path::Path::new("."),
            &files,
        )?),
        Command::Import { path } => print(&recorder.import(&path)?),
        Command::Fork { .. }
        | Command::Attach { .. }
        | Command::Push { .. }
        | Command::Pull { .. }
        | Command::Verify { .. }
        | Command::Ingest { .. }
        | Command::Usage { .. }
        | Command::Schema { .. } => unreachable!(),
        Command::Serve { .. } => unreachable!(),
    }
}
fn main() {
    if let Err(error) = run() {
        eprintln!("bt-record: {error}");
        std::process::exit(1);
    }
}
