//! Tool execution adapters and server-side tool registry construction.
//!
//! Runtime turn orchestration calls through these adapters for provider auth and
//! tool execution. This module wires server dependencies without owning the turn
//! loop or canonical session state.

use super::{ApiError, AppState};
use crate::agent_tools::register_agent_tools;
use crate::inspection_tools::register_inspection_tools;
use crate::session_search_tool::register_session_search_tool;
use crate::session_tools::register_session_tools;
use bt_auth::{CredentialResolver, require_runtime_credential_fresh};
use bt_core::{
    ApprovalDecision, ApprovalRequirement, ConnectionDescriptor, Message, MessagePart,
    SessionRecord, ToolCall, ToolContext, ToolResultEnvelope, ToolSpec, TurnId,
};
use bt_runtime::{TurnAdapterFuture, TurnExecutionAdapters};
use bt_tools::{BuiltInToolRegistry, CatalogueTool, WebSearchCredential};
use camino::{Utf8Path, Utf8PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use tracing::{Instrument, info_span};

pub(super) async fn resolve_tool_after_approval(
    state: &AppState,
    session: &SessionRecord,
    branch_id: bt_core::BranchId,
    turn_id: Option<TurnId>,
    pending: &bt_runtime::ResumableToolCall,
    decision: ApprovalDecision,
) -> Result<ToolResultEnvelope, ApiError> {
    let tool_call = &pending.tool_call;
    match decision {
        ApprovalDecision::Approved { .. } => {
            execute_tool_call(
                state,
                session,
                branch_id,
                turn_id,
                tool_call,
                pending.expected_file_hash.clone(),
                pending
                    .approval_request_snapshot
                    .as_ref()
                    .and_then(|s| s.registry_schema_hash.as_deref()),
            )
            .await
        }
        ApprovalDecision::Denied { reason, .. } => Ok(ToolResultEnvelope {
            images: Vec::new(),
            call_id: bt_core::ToolCallId::new(tool_call.call_id.clone()),
            tool_name: tool_call.tool_name.clone(),
            is_error: true,
            output: serde_json::json!({
                "error": format!("tool `{}` was denied", tool_call.tool_name),
                "reason": reason,
            }),
            duration_ms: None,
        }),
    }
}

pub(super) async fn execute_tool_call(
    state: &AppState,
    session: &SessionRecord,
    branch_id: bt_core::BranchId,
    turn_id: Option<TurnId>,
    tool_call: &ToolCall,
    expected_file_hash: Option<bt_core::PortableHash>,
    approved_binding: Option<&str>,
) -> Result<ToolResultEnvelope, ApiError> {
    let tool_span = tool_scope_span(session, branch_id, turn_id, tool_call);
    async {
        let tools = build_tool_registry(state, session, branch_id).await?;
        // Check the same immutable registry that will dispatch this continuation.
        let binding = tools.get(&tool_call.tool_name).and_then(|tool| tool.registry_schema_hash());
        if binding.as_deref() != approved_binding {
            return Err(bt_core::BelltowerError::Tool(format!(
                "Tool `{}` changed or disappeared since approval was requested. Request a new call.",
                tool_call.tool_name
            )).into());
        }
        let cancellation = turn_id
            .map(|turn_id| {
                state.runtime.active_turn_cancellation_signal(
                    session.session_id,
                    branch_id,
                    turn_id,
                )
            })
            .transpose()?
            .flatten();
        let context = ToolContext {
            call_id: bt_core::ToolCallId::new(tool_call.call_id.clone()),
            project_root: session.project_root.clone(),
            session_id: Some(session.session_id),
            cancellation,
            expected_file_hash,
        };
        Ok(tools
            .invoke(&tool_call.tool_name, tool_call.arguments.clone(), context)
            .await?)
    }
    .instrument(tool_span)
    .await
}

pub(super) fn tool_execution_error_result(
    tool_call: &ToolCall,
    error: &bt_core::BelltowerError,
) -> ToolResultEnvelope {
    ToolResultEnvelope {
        images: Vec::new(),
        call_id: bt_core::ToolCallId::new(tool_call.call_id.clone()),
        tool_name: tool_call.tool_name.clone(),
        is_error: true,
        output: serde_json::json!({
            "command": tool_call.arguments.get("command"),
            "error": {
                "class": error.class(),
                "code": error.code(),
                "message": error.to_string(),
                "retryable": error.retryable(),
            }
        }),
        duration_ms: None,
    }
}

fn required_validation_surfaces_for_mutation(validation_surfaces: &[String]) -> Vec<String> {
    let check_surfaces = validation_surfaces
        .iter()
        .filter(|surface| is_check_validation_surface(surface))
        .cloned()
        .collect::<Vec<_>>();
    if check_surfaces.is_empty() {
        validation_surfaces.to_vec()
    } else {
        check_surfaces
    }
}

fn is_check_validation_surface(surface: &str) -> bool {
    let lower = surface.to_ascii_lowercase();
    lower.contains("test")
        || lower.contains("spec")
        || lower.contains("expected")
        || lower.contains("golden")
        || lower.contains("schema")
        || lower.contains("fixture")
}

fn validation_surfaces_were_inspected(
    project_root: &Utf8Path,
    validation_surfaces: &[String],
    messages: &[Message],
) -> bool {
    messages.iter().any(|message| {
        message.parts.iter().any(|part| {
            let MessagePart::ToolResult { result } = part else {
                return false;
            };
            !result.is_error
                && result.tool_name == "read"
                && result_path_relative_to_root(project_root, &result.output).is_some_and(|path| {
                    validation_surfaces.iter().any(|surface| {
                        path == *surface || surface.ends_with('/') && path.starts_with(surface)
                    })
                })
        })
    })
}

fn validation_surfaces_were_inspected_in_results(
    project_root: &Utf8Path,
    validation_surfaces: &[String],
    results: &[ToolResultEnvelope],
) -> bool {
    results.iter().any(|result| {
        !result.is_error
            && result.tool_name == "read"
            && result_path_relative_to_root(project_root, &result.output).is_some_and(|path| {
                validation_surfaces.iter().any(|surface| {
                    path == *surface || surface.ends_with('/') && path.starts_with(surface)
                })
            })
    })
}

fn result_path_relative_to_root(
    project_root: &Utf8Path,
    output: &serde_json::Value,
) -> Option<String> {
    let path = output.get("path")?.as_str()?;
    let path = camino::Utf8Path::new(path);
    let relative = path.strip_prefix(project_root).ok()?;
    let rendered = relative.as_str();
    (!rendered.is_empty()).then(|| rendered.to_owned())
}

#[derive(Clone)]
struct ValidationPreflightContext {
    project_root: Utf8PathBuf,
    required_surfaces: Arc<Vec<String>>,
    prior_messages: Arc<Vec<Message>>,
    turn_results: Arc<Mutex<Vec<ToolResultEnvelope>>>,
}

impl ValidationPreflightContext {
    fn allows_mutation(&self) -> bool {
        if self.required_surfaces.is_empty() {
            return true;
        }
        if validation_surfaces_were_inspected(
            &self.project_root,
            &self.required_surfaces,
            &self.prior_messages,
        ) {
            return true;
        }
        let Ok(turn_results) = self.turn_results.lock() else {
            return false;
        };
        validation_surfaces_were_inspected_in_results(
            &self.project_root,
            &self.required_surfaces,
            &turn_results,
        )
    }

    fn record_result(&self, result: &ToolResultEnvelope) {
        let Ok(mut turn_results) = self.turn_results.lock() else {
            return;
        };
        turn_results.push(result.clone());
    }

    fn warning_result(&self, call_id: bt_core::ToolCallId, tool_name: &str) -> ToolResultEnvelope {
        let unread = self
            .required_surfaces
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>();
        ToolResultEnvelope {
            images: Vec::new(),
            call_id,
            tool_name: tool_name.to_owned(),
            is_error: true,
            output: serde_json::json!({
                "error": "validation check surfaces detected but not inspected before mutation",
                "validation_surfaces_unread": unread,
                "recovery": "Read the relevant validation surface files, then retry the write/edit with the validated artifact.",
            }),
            duration_ms: None,
        }
    }
}

struct ValidationPreflightTool {
    inner: Arc<dyn bt_core::traits::ToolExecutor>,
    context: ValidationPreflightContext,
}

impl bt_core::traits::ToolExecutor for ValidationPreflightTool {
    fn spec(&self) -> ToolSpec {
        self.inner.spec()
    }

    fn approval_requirement(&self, arguments: &serde_json::Value) -> ApprovalRequirement {
        self.inner.approval_requirement(arguments)
    }

    fn execute(
        &self,
        arguments: serde_json::Value,
        context: ToolContext,
    ) -> bt_core::traits::ToolFuture<'_> {
        Box::pin(async move {
            let spec = self.inner.spec();
            if matches!(spec.name.as_str(), "write" | "edit") && !self.context.allows_mutation() {
                return Ok(self.context.warning_result(context.call_id, &spec.name));
            }

            let result = self.inner.execute(arguments, context).await?;
            if spec.name == "read" {
                self.context.record_result(&result);
            }
            Ok(result)
        })
    }
}

pub(super) fn session_scope_span(
    session: &SessionRecord,
    branch_id: bt_core::BranchId,
) -> tracing::Span {
    info_span!(
        "session",
        session_id = %session.session_id,
        branch_id = %branch_id,
        connection_id = %session.connection_id,
        project_root = %session.project_root,
    )
}

fn tool_scope_span(
    session: &SessionRecord,
    branch_id: bt_core::BranchId,
    turn_id: Option<TurnId>,
    tool_call: &ToolCall,
) -> tracing::Span {
    info_span!(
        "tool_execution",
        session_id = %session.session_id,
        branch_id = %branch_id,
        turn_id = ?turn_id,
        tool_name = %tool_call.tool_name,
        call_id = %tool_call.call_id,
        project_root = %session.project_root,
    )
}

pub(super) fn format_shell_command_output(result: &ToolResultEnvelope) -> String {
    let output = &result.output;
    let command = output
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("<unknown>");
    let status = output
        .get("status")
        .and_then(serde_json::Value::as_i64)
        .map(|value| value.to_string())
        .unwrap_or_else(|| "timeout".to_owned());
    let stdout = output
        .get("stdout")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim_end();
    let stderr = output
        .get("stderr")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim_end();
    let mut lines = vec![format!("$ {command}"), format!("status: {status}")];
    if !stdout.is_empty() {
        lines.push("stdout:".to_owned());
        lines.push(stdout.to_owned());
    }
    if !stderr.is_empty() {
        lines.push("stderr:".to_owned());
        lines.push(stderr.to_owned());
    }
    if output
        .get("timed_out")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        lines.push("timed out".to_owned());
    }
    if let Some(error) = output.get("error") {
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("shell command failed");
        lines.push("error:".to_owned());
        lines.push(message.to_owned());
    }
    lines.join("\n")
}

pub(super) async fn build_tool_registry(
    state: &AppState,
    session: &SessionRecord,
    branch_id: bt_core::BranchId,
) -> Result<BuiltInToolRegistry, ApiError> {
    crate::identity::check_dispatch()?;
    const CATALOGUE_THRESHOLD: usize = 10;
    if state.runtime.workspace().model_only() {
        return Ok(BuiltInToolRegistry::default());
    }

    let config = if session.tool_mode.is_extended() {
        state.provider_settings()?
    } else {
        std::borrow::Cow::Borrowed(state.runtime.config())
    };
    let mut tools = BuiltInToolRegistry::new_with_config_and_web_credentials(
        session.tool_mode,
        &config,
        state.clone(),
    );
    state.runtime.workspace().route_tools(
        &mut tools,
        state.runtime.config().approval.shell_timeout_seconds,
    );
    if session.tool_mode.is_extended() {
        register_inspection_tools(
            &mut tools,
            state.runtime.clone(),
            session.session_id,
            branch_id,
        );
        register_session_search_tool(
            &mut tools,
            state.runtime.clone(),
            session.session_id,
            branch_id,
        );
        register_session_tools(
            &mut tools,
            state.runtime.clone(),
            session.session_id,
            branch_id,
        );
        register_agent_tools(&mut tools, state.clone(), session.session_id, branch_id);
    }
    for tool in state.runtime.mcp_registered_tools().await? {
        if tools.get(&tool.descriptor.qualified_name).is_some() {
            return Err(bt_core::BelltowerError::Tool(format!(
                "Duplicate MCP tool name `{}`",
                tool.descriptor.qualified_name
            ))
            .into());
        }
        tools.register_arc(tool.executor);
    }
    install_validation_preflight_tools(&mut tools, state, session, branch_id).await?;
    if tools.len() > CATALOGUE_THRESHOLD {
        let descriptors = tools.specs();
        tools.register(CatalogueTool::new(descriptors));
    }
    Ok(tools)
}

impl bt_tools::WebCredentials for AppState {
    fn resolve<'a>(
        &'a self,
        config: &'a bt_core::WebRetrievalConfig,
        selected: Option<&'a str>,
    ) -> bt_core::traits::BoxFuture<'a, bt_core::Result<Vec<WebSearchCredential>>> {
        Box::pin(async move {
            let check_settings = || {
                crate::identity::check_dispatch()?;
                if &self.provider_settings().map_err(|e| e.0)?.web != config {
                    return Err(bt_core::BelltowerError::Tool(
                        "Web provider settings changed. Retry with the current settings.".into(),
                    ));
                }
                Ok(())
            };
            check_settings()?;
            let resolver = CredentialResolver::new()?;
            let mut keys = Vec::new();
            let mut first_error = None;
            for backend in config.backends.iter().filter(|backend| {
                backend.enabled && selected.is_none_or(|key| key.eq_ignore_ascii_case(&backend.id))
            }) {
                match resolver
                    .resolve_fresh(&backend.credential_descriptor())
                    .await
                {
                    Ok(Some(credential)) if credential.kind == bt_core::CredentialKind::ApiKey => {
                        keys.push(WebSearchCredential {
                            backend_id: backend.id.clone(),
                            api_key: credential.secret,
                        });
                    }
                    Err(error) if first_error.is_none() => first_error = Some(error),
                    _ => {}
                }
            }
            check_settings()?;
            if keys.is_empty()
                && let Some(error) = first_error
            {
                return Err(error);
            }
            Ok(keys)
        })
    }
}

async fn install_validation_preflight_tools(
    tools: &mut BuiltInToolRegistry,
    state: &AppState,
    session: &SessionRecord,
    branch_id: bt_core::BranchId,
) -> Result<(), ApiError> {
    let validation_surfaces = state
        .runtime
        .workspace()
        .validation(&session.project_root)
        .await?;
    if validation_surfaces.is_empty() {
        return Ok(());
    }
    let required_surfaces = required_validation_surfaces_for_mutation(&validation_surfaces);
    if required_surfaces.is_empty() {
        return Ok(());
    }

    let context = ValidationPreflightContext {
        project_root: session.project_root.clone(),
        required_surfaces: Arc::new(required_surfaces),
        prior_messages: Arc::new(
            state
                .runtime
                .messages(session.session_id, Some(branch_id))?,
        ),
        turn_results: Arc::new(Mutex::new(Vec::new())),
    };

    for tool_name in ["read", "write", "edit"] {
        let Some(inner) = tools.get(tool_name) else {
            continue;
        };
        tools.register_arc(Arc::new(ValidationPreflightTool {
            inner,
            context: context.clone(),
        }));
    }
    Ok(())
}

/// Keep the admitted route stable but never keep its secret across tool calls.
struct TurnProvider {
    routes: bt_providers::ProviderRoutes,
    connection: ConnectionDescriptor,
}

impl TurnProvider {
    async fn current(&self) -> bt_core::Result<Arc<dyn bt_core::traits::Provider>> {
        crate::identity::check_dispatch()?;
        let credential =
            require_runtime_credential_fresh(&CredentialResolver::new()?, &self.connection).await?;
        crate::identity::check_dispatch()?;
        self.routes
            .provider_for_connection(&self.connection, credential)
    }
}

impl bt_core::traits::Provider for TurnProvider {
    fn provider_id(&self) -> &str {
        self.connection.provider_profile()
    }

    fn reasoning_replay_sizer(&self) -> Option<bt_core::ReplaySizer> {
        bt_providers::reasoning_replay_sizer(self.provider_id())
    }

    fn validate(
        &self,
    ) -> bt_core::traits::BoxFuture<'_, bt_core::Result<bt_core::ConnectionStatus>> {
        Box::pin(async move { self.current().await?.validate().await })
    }

    fn list_models(&self) -> bt_core::traits::BoxFuture<'_, bt_core::Result<Vec<String>>> {
        Box::pin(async move { self.current().await?.list_models().await })
    }

    fn model_options(
        &self,
    ) -> bt_core::traits::BoxFuture<'_, bt_core::Result<Vec<bt_core::ConnectionModelOption>>> {
        Box::pin(async move { self.current().await?.model_options().await })
    }

    fn model_endpoints<'a>(
        &'a self,
        model: &'a str,
    ) -> bt_core::traits::BoxFuture<'a, bt_core::Result<Vec<bt_core::ModelEndpoint>>> {
        Box::pin(async move { self.current().await?.model_endpoints(model).await })
    }

    fn stream_completion(
        &self,
        request: bt_core::CompletionRequest,
    ) -> bt_core::traits::BoxFuture<
        '_,
        bt_core::Result<bt_core::traits::BoxStream<bt_core::Result<bt_core::CompletionChunk>>>,
    > {
        Box::pin(async move { self.current().await?.stream_completion(request).await })
    }
}

#[derive(Clone)]
pub(super) struct ServerTurnAdapters {
    pub(super) state: AppState,
}

impl TurnExecutionAdapters for ServerTurnAdapters {
    fn check_dispatch(&self) -> bt_core::Result<()> {
        crate::identity::check_dispatch()
    }

    fn build_tool_registry<'a>(
        &'a self,
        session: &'a SessionRecord,
        branch_id: bt_core::BranchId,
    ) -> TurnAdapterFuture<'a, BuiltInToolRegistry> {
        Box::pin(async move {
            build_tool_registry(&self.state, session, branch_id)
                .await
                .map_err(|error| error.0)
        })
    }

    fn provider_for_connection<'a>(
        &'a self,
        connection: &'a ConnectionDescriptor,
    ) -> TurnAdapterFuture<'a, Arc<dyn bt_core::traits::Provider>> {
        Box::pin(async move {
            self.check_dispatch()?;
            Ok(Arc::new(TurnProvider {
                routes: self.state.routes.clone(),
                connection: connection.clone(),
            }) as Arc<dyn bt_core::traits::Provider>)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::ValidationPreflightContext;
    use super::required_validation_surfaces_for_mutation;
    use super::validation_surfaces_were_inspected;
    use bt_core::{Message, MessagePart, Role, ToolCallId, ToolResultEnvelope};
    use camino::Utf8PathBuf;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn turn_provider_preserves_catalog_and_endpoint_discovery() {
        use axum::{Json, Router, routing::get};
        use bt_core::traits::Provider;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/", listener.local_addr().unwrap());
        let router = Router::new()
            .route(
                "/v1/models",
                get(|| async { Json(json!({"data":[{"id":"lab/model"}]})) }),
            )
            .route(
                "/v1/models/lab/model/endpoints",
                get(|| async {
                    Json(json!({"data":{"endpoints":[{"provider_name":"Lab","tag":"lab"}]}}))
                }),
            );
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("fixture.key");
        std::fs::write(&key, "fixture").unwrap();
        let mut connection = bt_core::BelltowerConfig::from_embedded()
            .unwrap()
            .connections
            .into_iter()
            .find(|c| c.provider == "openrouter")
            .unwrap();
        connection.id = bt_core::ConnectionId::new("lab-fixture");
        connection.base_url = url.parse().unwrap();
        connection.auth_sources = vec![format!("file:{}", key.display())];
        let provider = super::TurnProvider {
            routes: Default::default(),
            connection,
        };
        assert_eq!(provider.list_models().await.unwrap(), ["lab/model"]);
        assert_eq!(
            provider.model_options().await.unwrap()[0].model_id,
            "lab/model"
        );
        assert_eq!(
            provider.model_endpoints("lab/model").await.unwrap()[0].provider,
            "Lab"
        );
        service.abort();
    }

    #[test]
    fn validation_preflight_recognizes_read_validation_surface() {
        let project_root = Utf8PathBuf::from("/tmp/project");
        let messages = vec![Message::from_part(
            Role::Tool,
            MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: ToolCallId::new("call-read"),
                    tool_name: "read".to_owned(),
                    is_error: false,
                    output: json!({
                        "path": "/tmp/project/tests/test_outputs.py",
                        "binary": false,
                        "content": "assert output",
                    }),
                    duration_ms: None,
                },
            },
        )];

        assert!(validation_surfaces_were_inspected(
            &project_root,
            &["tests/test_outputs.py".to_owned()],
            &messages,
        ));
        assert!(validation_surfaces_were_inspected(
            &project_root,
            &["tests/".to_owned()],
            &messages,
        ));
    }

    #[test]
    fn missing_files_do_not_count_as_inspected_validation_surfaces() {
        let root = Utf8PathBuf::from("/tmp/project");
        let surfaces = ["tests/".to_owned()];
        let result = ToolResultEnvelope {
            images: Vec::new(),
            call_id: ToolCallId::new("missing"),
            tool_name: "read".into(),
            is_error: true,
            output: json!({"path": "/tmp/project/tests/missing", "exists": false}),
            duration_ms: None,
        };
        assert!(!super::validation_surfaces_were_inspected_in_results(
            &root,
            &surfaces,
            std::slice::from_ref(&result)
        ));
        let history = [Message::from_part(
            Role::Tool,
            MessagePart::ToolResult { result },
        )];
        assert!(!validation_surfaces_were_inspected(
            &root, &surfaces, &history
        ));
    }

    #[test]
    fn validation_preflight_ignores_non_validation_reads() {
        let project_root = Utf8PathBuf::from("/tmp/project");
        let messages = vec![Message::from_part(
            Role::Tool,
            MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: ToolCallId::new("call-read"),
                    tool_name: "read".to_owned(),
                    is_error: false,
                    output: json!({
                        "path": "/tmp/project/data.csv",
                        "binary": false,
                        "content": "date,value",
                    }),
                    duration_ms: None,
                },
            },
        )];

        assert!(!validation_surfaces_were_inspected(
            &project_root,
            &["tests/test_outputs.py".to_owned()],
            &messages,
        ));
    }

    #[test]
    fn validation_preflight_requires_check_surfaces_when_present() {
        let project_root = Utf8PathBuf::from("/tmp/project");
        let messages = vec![Message::from_part(
            Role::Tool,
            MessagePart::ToolResult {
                result: ToolResultEnvelope {
                    images: Vec::new(),
                    call_id: ToolCallId::new("call-read"),
                    tool_name: "read".to_owned(),
                    is_error: false,
                    output: json!({
                        "path": "/tmp/project/README.md",
                        "binary": false,
                        "content": "instructions",
                    }),
                    duration_ms: None,
                },
            },
        )];
        let required = required_validation_surfaces_for_mutation(&[
            "README.md".to_owned(),
            "tests/test_outputs.py".to_owned(),
        ]);

        assert_eq!(required, vec!["tests/test_outputs.py".to_owned()]);
        assert!(!validation_surfaces_were_inspected(
            &project_root,
            &required,
            &messages,
        ));
    }

    #[test]
    fn validation_preflight_tracks_reads_from_current_turn() {
        let project_root = Utf8PathBuf::from("/tmp/project");
        let context = ValidationPreflightContext {
            project_root: project_root.clone(),
            required_surfaces: Arc::new(vec!["tests/test_outputs.py".to_owned()]),
            prior_messages: Arc::new(Vec::new()),
            turn_results: Arc::new(Mutex::new(Vec::new())),
        };

        assert!(!context.allows_mutation());
        context.record_result(&ToolResultEnvelope {
            images: Vec::new(),
            call_id: ToolCallId::new("call-read"),
            tool_name: "read".to_owned(),
            is_error: false,
            output: json!({
                "path": "/tmp/project/tests/test_outputs.py",
                "binary": false,
                "content": "assert output",
            }),
            duration_ms: None,
        });
        assert!(context.allows_mutation());
    }
}
