use crate::web::WebCredentials;
use crate::{
    EditTool, ListTool, ReadTool, SearchTool, ShellTool, WebFetchTool, WebSearchTool, WriteTool,
};
use bt_core::{
    BelltowerConfig, CancellationSignal, SessionToolMode, ToolCallId, ToolContext,
    ToolInterruptBehavior, ToolResultEnvelope, ToolSpec, traits::ToolExecutor,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Wait for an explicit stop or the active turn's budget deadline.
pub async fn wait_for_cancellation(signal: &CancellationSignal) {
    while !signal.is_cancelled() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[must_use]
pub fn cancelled_tool_result(name: &str, call_id: ToolCallId) -> ToolResultEnvelope {
    ToolResultEnvelope {
        images: Vec::new(),
        call_id,
        tool_name: name.to_owned(),
        is_error: true,
        output: serde_json::json!({
            "error": {"code": "cancelled", "message": "tool execution cancelled before completion"},
            "cancelled": true
        }),
        duration_ms: None,
    }
}

#[derive(Clone, Default)]
pub struct BuiltInToolRegistry {
    tools: BTreeMap<String, Arc<dyn ToolExecutor>>,
}

impl BuiltInToolRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::new_with_mode(SessionToolMode::Extended)
    }

    #[must_use]
    pub fn new_with_mode(mode: SessionToolMode) -> Self {
        let config = BelltowerConfig::from_embedded().expect("embedded Belltower config is valid");
        Self::new_with_config(mode, &config)
    }

    #[must_use]
    pub fn new_with_config(mode: SessionToolMode, config: &BelltowerConfig) -> Self {
        Self::new_with_config_and_web_credentials(mode, config, Vec::new())
    }

    #[must_use]
    pub fn new_with_config_and_web_credentials(
        mode: SessionToolMode,
        config: &BelltowerConfig,
        web_credentials: impl WebCredentials + Clone + 'static,
    ) -> Self {
        let mut registry = Self::default();
        registry.register(ReadTool);
        registry.register(WriteTool);
        registry.register(EditTool);
        registry.register(ListTool);
        registry.register(SearchTool);
        registry.register(ShellTool::new(config.approval.shell_timeout_seconds));
        if mode.is_extended() {
            registry.register(WebSearchTool::new_with_credentials(
                config.web.clone(),
                web_credentials.clone(),
            ));
            registry.register(WebFetchTool::new_with_credentials(
                config.web.clone(),
                web_credentials,
            ));
        }
        registry
    }

    pub fn register<T>(&mut self, tool: T)
    where
        T: ToolExecutor + 'static,
    {
        self.register_arc(Arc::new(tool) as Arc<dyn ToolExecutor>);
    }

    pub fn register_arc(&mut self, tool: Arc<dyn ToolExecutor>) {
        self.tools.insert(tool.spec().name.clone(), tool);
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn ToolExecutor>> {
        self.tools.get(name).cloned()
    }

    /// Dispatch an admitted call. Only immediate tools can be dropped mid-call.
    /// Writers and process owners must return their own terminal evidence.
    #[tracing::instrument(name="tool_execution", skip_all, fields(
        %session_id, tool_name=%call.tool_name, call_id=%call.call_id, %project_root
    ))]
    pub async fn invoke(
        &self,
        call: &bt_core::ToolCall,
        session_id: bt_core::SessionId,
        project_root: &camino::Utf8Path,
        expected_file_hash: Option<bt_core::PortableHash>,
        cancellation: Option<CancellationSignal>,
    ) -> bt_core::Result<ToolResultEnvelope> {
        let name = call.tool_name.as_str();
        let context = ToolContext {
            call_id: ToolCallId::new(&call.call_id),
            session_id: Some(session_id),
            project_root: project_root.to_owned(),
            expected_file_hash,
            cancellation,
        };
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| bt_core::BelltowerError::Tool(format!("unknown tool `{name}`")))?;
        let signal = context.cancellation.clone();
        if signal
            .as_ref()
            .is_some_and(CancellationSignal::is_cancelled)
        {
            return Ok(cancelled_tool_result(name, context.call_id));
        }
        let call_id = context.call_id.clone();
        let execution = tool.execute(call.arguments.clone(), context);
        let result = if let Some(signal) = signal.as_ref()
            && matches!(
                tool.spec().metadata.interrupt_behavior,
                ToolInterruptBehavior::Immediate
            ) {
            tokio::select! {
                biased;
                () = wait_for_cancellation(signal) => return Ok(cancelled_tool_result(name, call_id)),
                result = execution => result?,
            }
        } else {
            execution.await?
        };
        if result.call_id != call_id || result.tool_name != name {
            return Err(bt_core::BelltowerError::Tool(format!(
                "tool `{name}` returned a result for a different invocation"
            )));
        }
        Ok(result)
    }

    #[must_use]
    pub fn specs(&self) -> Vec<ToolSpec> {
        let has_catalogue = self.tools.contains_key("catalogue");
        self.descriptors()
            .into_iter()
            .filter(|spec| !has_catalogue || !spec.metadata.should_defer)
            .map(sanitize_model_facing_spec)
            .collect()
    }

    /// Offer the registered definitions for the deferred names this lookup returned.
    pub fn include_catalogue_result(
        &self,
        offered: &mut Vec<ToolSpec>,
        result: &ToolResultEnvelope,
    ) {
        if result.tool_name != "catalogue" || result.is_error {
            return;
        }
        let Some(entries) = result.output["tools"].as_array() else {
            return;
        };
        for name in entries.iter().filter_map(|entry| entry["name"].as_str()) {
            if offered.iter().any(|spec| spec.name == name) {
                continue;
            }
            if let Some(tool) = self.tools.get(name) {
                let spec = tool.spec();
                if spec.metadata.should_defer {
                    offered.push(sanitize_model_facing_spec(spec));
                }
            }
        }
    }

    #[must_use]
    pub fn descriptors(&self) -> Vec<ToolSpec> {
        self.tools.values().map(|tool| tool.spec()).collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

fn sanitize_model_facing_spec(mut spec: ToolSpec) -> ToolSpec {
    if spec.name == "web_search"
        && let Some(properties) = spec
            .parameters_schema
            .get_mut("properties")
            .and_then(serde_json::Value::as_object_mut)
    {
        properties.remove("backend");
    }
    spec
}

#[cfg(test)]
mod tests {
    use super::BuiltInToolRegistry;
    use bt_core::{
        ApprovalRequirement, ToolContext, ToolDisplayGroup, ToolExecutionMode, ToolExecutor,
        ToolInterruptBehavior, ToolMetadata, ToolResultEnvelope, ToolRiskClass, ToolSpec,
    };
    use serde_json::{Value, json};

    #[test]
    fn model_facing_specs_hide_internal_call_id_argument() {
        let registry = BuiltInToolRegistry::new();
        let shell = registry
            .specs()
            .into_iter()
            .find(|spec| spec.name == "shell")
            .expect("shell spec");

        let required = shell.parameters_schema["required"]
            .as_array()
            .expect("required array");
        assert!(
            !required
                .iter()
                .any(|entry| entry.as_str() == Some("call_id"))
        );
        assert!(
            shell.parameters_schema["properties"]
                .get("call_id")
                .is_none()
        );
    }

    #[derive(Clone)]
    struct DeferredTool;

    impl ToolExecutor for DeferredTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "external_lookup".to_owned(),
                description: "Deferred external tool".to_owned(),
                parameters_schema: json!({
                    "type": "object",
                    "required": ["call_id"],
                    "properties": {
                        "call_id": {"type": "string"}
                    }
                }),
                metadata: ToolMetadata {
                    risk_class: ToolRiskClass::High,
                    is_read_only: false,
                    is_concurrency_safe: false,
                    interrupt_behavior: ToolInterruptBehavior::WaitForCompletion,
                    execution_mode: ToolExecutionMode::Immediate,
                    should_defer: true,
                    catalogue_tags: vec!["external".to_owned()],
                    display_group: ToolDisplayGroup::External,
                },
            }
        }

        fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
            ApprovalRequirement::Always
        }

        fn execute(
            &self,
            _arguments: Value,
            _context: ToolContext,
        ) -> bt_core::traits::ToolFuture<'_> {
            Box::pin(async move {
                Ok(ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: bt_core::ToolCallId::new("call-1"),
                    tool_name: "external_lookup".to_owned(),
                    is_error: false,
                    output: json!({}),
                    duration_ms: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn admitted_invocation_checks_ownership_and_keeps_cancellation_identity() {
        let mut registry = BuiltInToolRegistry::default();
        registry.register(DeferredTool); // Fixture always returns call-1.
        let name = "external_lookup";
        let call = bt_core::ToolCall {
            call_id: "call-2".into(),
            tool_name: name.into(),
            arguments: json!({}),
        };
        let session = bt_core::SessionId::new();
        let root = camino::Utf8Path::new(".");
        let error = registry
            .invoke(&call, session, root, None, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different invocation"));
        let signal = bt_core::CancellationSignal::new();
        signal.cancel();
        let result = registry
            .invoke(&call, session, root, None, Some(signal))
            .await
            .unwrap();
        assert_eq!(result.call_id.0, call.call_id);
        assert_eq!(result.tool_name, name);
        assert_eq!(result.output["cancelled"], true);
    }

    #[test]
    fn deferred_tools_are_hidden_when_catalogue_is_present() {
        let mut registry = BuiltInToolRegistry::default();
        registry.register(DeferredTool);
        assert_eq!(registry.specs(), vec![DeferredTool.spec()]);
        registry.register(crate::CatalogueTool::new(registry.descriptors()));

        let visible = registry
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>();

        assert!(visible.contains(&"catalogue".to_owned()));
        assert!(!visible.contains(&"external_lookup".to_owned()));
    }

    #[test]
    fn standard_mode_hides_web_tools_but_extended_mode_keeps_them() {
        let standard = BuiltInToolRegistry::new_with_mode(bt_core::SessionToolMode::Standard);
        let extended = BuiltInToolRegistry::new_with_mode(bt_core::SessionToolMode::Extended);

        assert!(standard.get("web_search").is_none());
        assert!(standard.get("web_fetch").is_none());
        assert!(extended.get("web_search").is_some());
        assert!(extended.get("web_fetch").is_some());
    }

    #[test]
    fn initial_release_mode_inventories_are_explicit() {
        let standard = BuiltInToolRegistry::new_with_mode(bt_core::SessionToolMode::Standard)
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>();
        let extended = BuiltInToolRegistry::new_with_mode(bt_core::SessionToolMode::Extended)
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>();

        assert_eq!(
            standard,
            vec![
                "edit".to_owned(),
                "list".to_owned(),
                "read".to_owned(),
                "search".to_owned(),
                "shell".to_owned(),
                "write".to_owned(),
            ]
        );
        assert_eq!(
            extended,
            vec![
                "edit".to_owned(),
                "list".to_owned(),
                "read".to_owned(),
                "search".to_owned(),
                "shell".to_owned(),
                "web_fetch".to_owned(),
                "web_search".to_owned(),
                "write".to_owned(),
            ]
        );
    }
}
