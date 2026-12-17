use super::{FILE_LIMIT, Workspace, files};
use bt_core::{
    ApprovalRequirement, BelltowerError, CancellationSignal, Result, ToolContext, ToolExecutor,
    ToolFuture, ToolResultEnvelope, ToolSpec,
};
use bt_tools::{DownloadedFile, download_https, wait_for_cancellation};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) struct WorkspaceFetch {
    pub reader: Arc<dyn ToolExecutor>,
    pub workspace: Workspace,
}

async fn read_until_cancelled<T>(
    signal: Option<&CancellationSignal>,
    read: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let Some(signal) = signal else {
        return read.await;
    };
    tokio::select! {
        biased;
        () = wait_for_cancellation(signal) => Err(BelltowerError::Tool("Web fetch cancelled".into())),
        result = read => result,
    }
}

impl WorkspaceFetch {
    async fn save(&self, args: &Value, context: &ToolContext) -> Result<Value> {
        let url = args["url"]
            .as_str()
            .ok_or_else(|| BelltowerError::Tool("Expected a URL".into()))?;
        let path = args["save_to"].as_str().ok_or_else(|| {
            BelltowerError::Tool("Expected a relative file name in save_to".into())
        })?;
        if !args["format"].is_null() || !args["max_bytes"].is_null() || !args["line"].is_null() {
            let retry = json!({ "url": url, "save_to": path });
            return Err(BelltowerError::Tool(format!(
                "format, max_bytes and line apply only to excerpts. To save the whole file, retry web_fetch with exactly {retry}"
            )));
        }
        // Explicit ./null designates a real file. Keep the original spelling in retry instructions.
        let path = path.strip_prefix("./").unwrap_or(path);
        files::validate(path, true)?;
        let download = read_until_cancelled(
            context.cancellation.as_ref(),
            download_https(url, FILE_LIMIT),
        )
        .await?;
        self.publish(url, path, context, download).await
    }

    async fn publish(
        &self,
        url: &str,
        path: &str,
        context: &ToolContext,
        download: DownloadedFile,
    ) -> Result<Value> {
        if context
            .cancellation
            .as_ref()
            .is_some_and(CancellationSignal::is_cancelled)
        {
            return Err(BelltowerError::Tool("Download cancelled".into()));
        }
        // Once handed off, the worker can publish even if the caller drops
        // its future. Always await the receipt or the actual write error.
        let size = download.bytes.len();
        self.workspace
            .create_file(&context.project_root, path, download.bytes)
            .await?;
        Ok(json!({
            "backend":"direct_http", "requested_url":url, "saved_to":path, "bytes":size,
            "sha256":download.sha256, "verified_https":download.verified_https
        }))
    }
}

impl ToolExecutor for WorkspaceFetch {
    fn spec(&self) -> ToolSpec {
        let mut spec = self.reader.spec();
        spec.description = "Set save_to to a new relative workspace path to download a whole file and get its SHA-256. Send only url and save_to for a download. Omit save_to to read a text excerpt.".into();

        spec.parameters_schema["properties"]["save_to"] = json!({
            "type":["string","null"], "description":format!("A new workspace-relative file, such as paper.pdf, for the original HTTPS bytes (up to {FILE_LIMIT} bytes). Use visible directories. For a download, supply url and save_to alone. Omit save_to for an excerpt. Use ./null for a file literally named null.")
        });
        spec.metadata.interrupt_behavior = bt_core::ToolInterruptBehavior::WaitForCompletion;
        spec.metadata.is_read_only = false;
        spec.metadata.is_concurrency_safe = false;
        spec
    }

    fn approval_requirement(&self, args: &Value) -> ApprovalRequirement {
        match (args["url"].as_str(), args["save_to"].as_str()) {
            (Some(url), Some(path)) if path != "null" => ApprovalRequirement::Conditional {
                description: format!("Download {url} to workspace file {path}"),
            },
            _ => self.reader.approval_requirement(args),
        }
    }

    fn execute(&self, mut args: Value, context: ToolContext) -> ToolFuture<'_> {
        if args["save_to"].as_str() == Some("null") {
            args["save_to"] = Value::Null;
        }
        if args["save_to"].is_null() {
            let signal = context.cancellation.clone();
            let excerpt = self.reader.execute(args, context);
            return Box::pin(async move { read_until_cancelled(signal.as_ref(), excerpt).await });
        }
        Box::pin(async move {
            let result = self.save(&args, &context).await;
            Ok(ToolResultEnvelope {
                images: Vec::new(),
                call_id: context.call_id,
                tool_name: "web_fetch".into(),
                is_error: result.is_err(),
                output: result.unwrap_or_else(|error| json!({
                    "backend": "direct_http",
                    "requested_url": args["url"],
                    "save_to": args["save_to"],
                    "error": { "class": error.class(), "code": error.code(), "message": error.to_string(), "retryable": error.retryable() }
                })),
                duration_ms: None,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bt_tools::BuiltInToolRegistry;

    #[tokio::test]
    async fn an_excerpt_never_creates_or_overwrites_a_file_named_null() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("null"), "keep").unwrap();
        let mut registry = BuiltInToolRegistry::new();
        Workspace::Local.route_tools(&mut registry, 10);
        let tool = registry.get("web_fetch").unwrap();
        let context = ToolContext::new(
            root.path().to_str().unwrap().into(),
            bt_core::ToolCallId::new("test-call"),
        );
        // An invalid format makes the excerpt reader return before any network call.
        for args in [
            json!({"url":"https://example.invalid","format":"invalid"}),
            json!({"url":"https://example.invalid","format":"invalid","save_to":null}),
            json!({"url":"https://example.invalid","format":"invalid","save_to":"null"}),
        ] {
            assert!(
                !matches!(tool.approval_requirement(&args), ApprovalRequirement::Conditional { description } if description.contains("workspace file"))
            );
            let error = tool.execute(args, context.clone()).await.unwrap_err();
            assert!(
                error.to_string().to_lowercase().contains("format"),
                "{error}"
            );
        }
        let explicit = json!({"url":"http://example.invalid","save_to":"./null"});
        assert!(matches!(
            tool.approval_requirement(&explicit),
            ApprovalRequirement::Conditional { .. }
        ));
        let rejected = tool.execute(explicit, context).await.unwrap();
        assert!(
            rejected.output["error"]["message"]
                .as_str()
                .unwrap()
                .contains("HTTPS")
        );
        assert_eq!(std::fs::read(root.path().join("null")).unwrap(), b"keep");
    }

    #[tokio::test]
    async fn invalid_download_options_show_the_exact_retry_before_contacting_the_origin() {
        let mut registry = BuiltInToolRegistry::new();
        Workspace::Local.route_tools(&mut registry, 10);
        let tool = registry.get("web_fetch").unwrap();
        let root = tempfile::tempdir().unwrap();
        let url = "https://example.invalid/figure?a=1&b=2";
        let path = "figure 1.jpg";
        let ctx = ToolContext::new(
            root.path().to_str().unwrap().into(),
            bt_core::ToolCallId::new("test-call"),
        );
        for (field, value) in [
            ("format", json!("raw")),
            ("max_bytes", json!(1024)),
            ("line", json!(220)),
        ] {
            let mut args = json!({"url":url,"save_to":path});
            args[field] = value;
            let result = tool.execute(args, ctx.clone()).await.unwrap();
            assert!(result.is_error);
            let message = result.output["error"]["message"].as_str().unwrap();
            let (_, arguments) = message.split_once("retry web_fetch with exactly ").unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(arguments).unwrap(),
                json!({"url":url,"save_to":path})
            );
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn cancellation_during_publication_preserves_the_file_receipt() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            // Occupy the only worker until the file creation has been queued.
            let (release, held) = std::sync::mpsc::channel::<()>();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = held.recv();
            });
            let root = tempfile::tempdir().unwrap();
            let tool = WorkspaceFetch {
                reader: BuiltInToolRegistry::new().get("web_fetch").unwrap(),
                workspace: Workspace::Local,
            };
            assert_eq!(
                tool.spec().metadata.interrupt_behavior,
                bt_core::ToolInterruptBehavior::WaitForCompletion
            );
            let stop = CancellationSignal::new();
            let context = ToolContext::new(
                root.path().to_str().unwrap().into(),
                bt_core::ToolCallId::new("save"),
            )
            .with_cancellation(stop.clone());
            let download = DownloadedFile {
                bytes: b"abc".to_vec(),
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
                verified_https: vec![],
            };
            let publish = tool.publish("https://example.org/data", "data", &context, download);
            tokio::pin!(publish);
            // The first poll hands file creation to the blocking worker.
            tokio::select! {
                biased;
                done = &mut publish => panic!("publication did not yield: {done:?}"),
                () = std::future::ready(()) => stop.cancel(),
            }
            drop(release);
            blocker.await.unwrap();
            let receipt = publish.await.unwrap();
            assert_eq!(receipt["saved_to"], "data");
            assert_eq!(receipt["bytes"], 3);
            assert_eq!(std::fs::read(root.path().join("data")).unwrap(), b"abc");
        });
    }

    #[tokio::test]
    async fn failed_or_cancelled_download_never_publishes_a_file() {
        let mut registry = BuiltInToolRegistry::new();
        Workspace::Local.route_tools(&mut registry, 10);
        let tool = registry.get("web_fetch").unwrap();
        assert!(!tool.spec().metadata.is_read_only);
        let spec = registry
            .specs()
            .into_iter()
            .find(|s| s.name == "web_fetch")
            .unwrap();
        assert_eq!(spec.parameters_schema["required"], json!(["url"]));
        assert_eq!(
            spec.parameters_schema["properties"]["save_to"]["type"],
            json!(["string", "null"])
        );
        let root = tempfile::tempdir().unwrap();
        let ctx = ToolContext::new(
            root.path().to_str().unwrap().into(),
            bt_core::ToolCallId::new("test-call"),
        );
        let args = json!({"url":"http://example.org/file", "save_to":"paper"});
        assert!(matches!(tool.approval_requirement(&args),
            ApprovalRequirement::Conditional { description } if description.contains("paper")));
        for path in ["paper", "../outside", ".cache/elan-init.sh", ""] {
            let mut args = args.clone();
            args["save_to"] = json!(path);
            let error = tool.execute(args, ctx.clone()).await.unwrap();
            assert!(error.is_error && error.output["sha256"].is_null());
            if path.starts_with(".cache/") {
                assert!(
                    error.output["error"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("Hidden directories")
                );
            }
        }
        let stop = CancellationSignal::new();
        stop.cancel();
        let error = tool
            .execute(
                json!({"url":"https://example.org/file", "save_to":"paper"}),
                ctx.with_cancellation(stop),
            )
            .await
            .unwrap();
        assert!(
            error.output["error"]["message"]
                .as_str()
                .unwrap()
                .contains("cancelled")
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
