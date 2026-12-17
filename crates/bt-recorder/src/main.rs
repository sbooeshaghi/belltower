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
    /// List native Belltower sessions and attached Codex or Claude sessions as JSON.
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
    /// Inspect a verified .bttrace archive or a stored session as JSON.
    Inspect {
        #[arg(value_name = "SESSION_OR_ARCHIVE")]
        target: PathBuf,
        /// Include native descendants or inspect the attached task graph and missing-child warnings.
        #[arg(long)]
        children: bool,
        #[arg(long)]
        search: Option<String>,
        /// Filter entries, e.g. approval, tool_call, tool_result or a native event kind.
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
// Show the combined price only when every call is priced. Preserve exact
// subtotals and call counts even when some charges are pending.
fn usage_report(usage: &bt_recorder::ArchiveUsage) -> Result<serde_json::Value> {
    let mut report = serde_json::to_value(usage)?;
    if let bt_recorder::ArchiveUsage::Native(task) = usage {
        if task.total.cost.pending_calls > 0 {
            report["total"]["cost_usd"] = serde_json::Value::Null;
        }
        for (index, session) in task.sessions.iter().enumerate() {
            if session.usage.cost.pending_calls > 0 {
                report["sessions"][index]["usage"]["cost_usd"] = serde_json::Value::Null;
            }
        }
    }
    Ok(report)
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
    if let Command::Inspect {
        target,
        children,
        kind,
        search,
    } = cli.command
    {
        return print(&bt_recorder::inspect(
            &cli.db,
            &target,
            children,
            kind.as_deref(),
            search.as_deref(),
        )?);
    }
    if let Command::Usage { ref path } = cli.command {
        let (verification, usage) = bt_recorder::archive_usage(path)?;
        return print(
            &serde_json::json!({"verification":verification,"usage":usage_report(&usage)?}),
        );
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
        Command::List => print(&recorder.list_sessions()?),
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
        | Command::Inspect { .. }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settled_zero_remains_a_price() {
        let root = SessionId::new();
        let mut task = bt_core::TaskUsage {
            title_usage: None,
            root_session_id: root,
            total: Default::default(),
            sessions: vec![bt_core::TaskSessionUsage {
                session_id: root,
                parent_session_id: None,
                usage: Default::default(),
                budget: None,
                last_prompt_tokens: None,
                reached_limits: Vec::new(),
            }],
        };
        task.sessions[0].usage.calls = 1;
        task.sessions[0].usage.cost.settled_calls = 1;
        task.total = task.sessions[0].usage.clone();
        let report = usage_report(&bt_recorder::ArchiveUsage::Native(task)).unwrap();
        assert_eq!(report["sessions"][0]["usage"]["cost_usd"], 0.0);
        assert_eq!(report["total"]["cost_usd"], 0.0);
    }
}
