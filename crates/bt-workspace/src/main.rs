//! One request per invocation. Keeping stdin open leases the operation to its caller.
#![forbid(unsafe_code)]
use bt_core::{BelltowerConfig, CancellationSignal, PortableHash, SessionToolMode, ToolContext};
use bt_tools::BuiltInToolRegistry;
use bt_workspace::{CONTAINER_ROOT, PROJECT_TOOLS, WorkspaceRequest};
use camino::Utf8Path;
use std::io::{self, BufRead, Read};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Utf8Path::new(CONTAINER_ROOT);
    let args: Vec<_> = std::env::args().skip(1).collect();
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
        } => execute(&name, arguments, timeout_seconds, None).await?,
        WorkspaceRequest::Write {
            arguments,
            expected_hash,
            timeout_seconds,
        } => execute("write", arguments, timeout_seconds, expected_hash).await?,
    };
    serde_json::to_writer(io::stdout().lock(), &value)?;
    Ok(())
}

async fn execute(
    name: &str,
    arguments: serde_json::Value,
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
    let mut context = ToolContext::new(CONTAINER_ROOT.into()).with_cancellation(signal);
    context.expected_file_hash = expected_file_hash;
    Ok(serde_json::to_value(
        tool.execute(arguments, context).await?,
    )?)
}
