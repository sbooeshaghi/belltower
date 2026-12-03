use super::{FILE_LIMIT, Workspace, files};
use bt_core::{
    ApprovalRequirement, BelltowerError, CancellationSignal, Result, ToolCallId, ToolContext,
    ToolExecutor, ToolFuture, ToolResultEnvelope, ToolSpec,
};
use bt_tools::download_https;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) struct WorkspaceFetch {
    pub reader: Arc<dyn ToolExecutor>,
    pub workspace: Workspace,
}

impl WorkspaceFetch {
    async fn save(&self, args: &Value, context: ToolContext) -> Result<Value> {
        let url = args["url"]
            .as_str()
            .ok_or_else(|| BelltowerError::Tool("Expected a URL".into()))?;
        let path = args["save_to"].as_str().ok_or_else(|| {
            BelltowerError::Tool("Expected a relative file name in save_to".into())
        })?;
        if args.get("format").is_some() || args.get("max_bytes").is_some() {
            let retry = json!({ "url": url, "save_to": path });
            return Err(BelltowerError::Tool(format!(
                "format and max_bytes apply only to excerpts. To save the whole file, retry web_fetch with exactly {retry}"
            )));
        }
        files::validate(path, true)?;
        let check_cancelled = || {
            if context
                .cancellation
                .as_ref()
                .is_some_and(CancellationSignal::is_cancelled)
            {
                Err(BelltowerError::Tool("Download cancelled".into()))
            } else {
                Ok(())
            }
        };
        check_cancelled()?;
        let download = download_https(url, FILE_LIMIT).await?;
        check_cancelled()?;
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
        spec.description = "Set save_to to a new relative workspace path to download a whole file and get its SHA-256. Send only url and save_to for a download. Set save_to to null to read a text excerpt.".into();
        spec.parameters_schema["required"] = json!(["url", "save_to", "call_id"]);
        spec.parameters_schema["properties"]["save_to"] = json!({
            "type":["string","null"], "description":format!("File path for the original HTTPS response (up to {FILE_LIMIT} bytes), or null for a text excerpt. format and max_bytes apply only to excerpts.")
        });
        spec.metadata.is_read_only = false;
        spec.metadata.is_concurrency_safe = false;
        spec
    }

    fn approval_requirement(&self, args: &Value) -> ApprovalRequirement {
        match (args["url"].as_str(), args["save_to"].as_str()) {
            (Some(url), Some(path)) => ApprovalRequirement::Conditional {
                description: format!("Download {url} to workspace file {path}"),
            },
            _ => self.reader.approval_requirement(args),
        }
    }

    fn execute(&self, args: Value, context: ToolContext) -> ToolFuture<'_> {
        if args["save_to"].is_null() {
            return self.reader.execute(args, context);
        }
        Box::pin(async move {
            let call_id = args["call_id"]
                .as_str()
                .ok_or_else(|| BelltowerError::Tool("Missing call_id".into()))?;
            let result = self.save(&args, context).await;
            Ok(ToolResultEnvelope {
                call_id: ToolCallId::new(call_id),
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
    async fn invalid_download_options_show_the_exact_retry_before_contacting_the_origin() {
        let mut registry = BuiltInToolRegistry::new();
        Workspace::Local.route_tools(&mut registry, 10);
        let tool = registry.get("web_fetch").unwrap();
        let root = tempfile::tempdir().unwrap();
        let url = "https://example.invalid/figure?a=1&b=2";
        let path = "figure 1.jpg";
        let args =
            json!({"url":url,"save_to":path,"format":"raw","max_bytes":1024,"call_id":"test"});
        let result = tool
            .execute(args, ToolContext::new(root.path().to_str().unwrap().into()))
            .await
            .unwrap();
        assert!(result.is_error);
        let message = result.output["error"]["message"].as_str().unwrap();
        let (_, arguments) = message.split_once("retry web_fetch with exactly ").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(arguments).unwrap(),
            json!({"url":url,"save_to":path})
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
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
        assert_eq!(
            spec.parameters_schema["required"],
            json!(["url", "save_to"])
        );
        assert_eq!(
            spec.parameters_schema["properties"]["save_to"]["type"],
            json!(["string", "null"])
        );
        let root = tempfile::tempdir().unwrap();
        let ctx = ToolContext::new(root.path().to_str().unwrap().into());
        let args = json!({"url":"http://example.org/file", "save_to":"paper", "call_id":"test"});
        assert!(matches!(tool.approval_requirement(&args),
            ApprovalRequirement::Conditional { description } if description.contains("paper")));
        for path in ["paper", "../outside", ""] {
            let mut args = args.clone();
            args["save_to"] = json!(path);
            let error = tool.execute(args, ctx.clone()).await.unwrap();
            assert!(error.is_error && error.output["sha256"].is_null());
        }
        let stop = CancellationSignal::new();
        stop.cancel();
        let error = tool
            .execute(
                json!({"url":"https://example.org/file", "save_to":"paper", "call_id":"test"}),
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
