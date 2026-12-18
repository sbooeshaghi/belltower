//! One request per invocation. Keeping stdin open leases the operation to its caller.
#![forbid(unsafe_code)]
use bt_core::{BelltowerConfig, CancellationSignal, PortableHash, SessionToolMode, ToolContext};
use bt_tools::BuiltInToolRegistry;
use bt_workspace::{CONTAINER_ROOT, PROJECT_TOOLS, WorkerArguments, WorkspaceRequest};
use camino::{Utf8Path, Utf8PathBuf};
use std::io::{self, BufRead, Read};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--project") || args.next().as_deref() != Some(".") {
        return Err("expected --project . in the selected workspace folder".into());
    }
    let root = Utf8PathBuf::try_from(std::env::current_dir()?)?;
    // Only the controller constructs argv. User requests arrive on stdin.
    let mut args = args.peekable();
    let mount = if args.peek().is_some_and(|s| s == "--root") {
        args.next();
        Utf8PathBuf::from(args.next().ok_or("missing isolation root")?)
    } else {
        Utf8PathBuf::from(CONTAINER_ROOT)
    };
    if !mount.is_absolute() || mount.parent().is_none() || !root.starts_with(&mount) {
        return Err("project is outside the workspace".into());
    }
    let root = root.as_path();
    let args: Vec<_> = args.collect();
    if let [op, path] = args.as_slice() {
        let folder = match op.as_str() {
            "download-file" => false,
            "download-folder" => true,
            _ => return Err("unknown transfer operation".into()),
        };
        bt_workspace::write_download(root, path, folder, io::stdout().lock()).unwrap_or_else(
            |error| {
                std::process::exit(match error.kind() {
                    io::ErrorKind::FileTooLarge => 4,
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => 3,
                    _ => 1,
                })
            },
        );
        return Ok(());
    }
    if !args.is_empty() {
        return Err("unknown workspace operation".into());
    }
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let request = serde_json::from_str(&line)?;
    let value = match request {
        WorkspaceRequest::Validate => {
            serde_json::to_value(bt_context::validation_surfaces_for_project(root))?
        }
        WorkspaceRequest::Instructions => serde_json::to_value(bt_context::load_markdown_dir(
            &root.join(".belltower/skills"),
        )?)?,
        WorkspaceRequest::Execute {
            name,
            arguments,
            timeout_seconds,
        } => execute(root, &name, arguments, timeout_seconds, None).await?,
        WorkspaceRequest::Write {
            arguments,
            expected_hash,
            timeout_seconds,
        } => execute(root, "write", arguments, timeout_seconds, expected_hash).await?,
    };
    serde_json::to_writer(io::stdout().lock(), &value)?;
    Ok(())
}

async fn execute(
    root: &Utf8Path,
    name: &str,
    arguments: WorkerArguments,
    timeout_seconds: u64,
    expected_file_hash: Option<PortableHash>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    if !PROJECT_TOOLS.contains(&name) {
        return Err("unknown workspace operation".into());
    }
    let mut config = BelltowerConfig::from_embedded()?;
    config.approval.shell_timeout_seconds = timeout_seconds;
    let tool = BuiltInToolRegistry::new_with_config(SessionToolMode::Standard, &config)
        .get(name)
        .ok_or("unknown tool")?;
    let signal = CancellationSignal::new();
    let closed = signal.clone();
    std::thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        closed.cancel();
    });
    let (call_id, arguments) = arguments.into_parts();
    let mut context = ToolContext::new(root.to_owned(), call_id).with_cancellation(signal);
    context.expected_file_hash = expected_file_hash;
    Ok(serde_json::to_value(
        tool.execute(arguments, context).await?,
    )?)
}
