#![forbid(unsafe_code)]

use bt_core::{
    ApprovalRequirement, BelltowerConfig, BelltowerError, CancellationSignal, McpServerConfig,
    McpServerDescriptor, McpServerStatus, McpToolDescriptor, McpTransportConfig, McpTransportKind,
    Result, ToolContext, ToolDisplayGroup, ToolInterruptBehavior, ToolMetadata, ToolResultEnvelope,
    ToolRiskClass, ToolSpec,
    traits::{ToolExecutor, ToolFuture},
};
use futures_util::future::join_all;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client as HttpClient, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::{Instant as TokioInstant, timeout_at};

const MAX_RPC_BYTES: usize = 8 * 1024 * 1024;
const MCP_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const MCP_TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub struct McpRegisteredTool {
    pub descriptor: McpToolDescriptor,
    pub executor: Arc<dyn ToolExecutor>,
}

#[derive(Clone, Debug, Default)]
pub struct McpInventorySnapshot {
    pub servers: Vec<McpServerDescriptor>,
    pub tools: Vec<McpToolDescriptor>,
}

#[derive(Clone, Default)]
pub struct McpRegistry {
    servers: BTreeMap<String, Arc<McpServerHandle>>,
}

impl McpRegistry {
    #[must_use]
    pub fn from_config(config: &BelltowerConfig) -> Self {
        let servers = config
            .mcp
            .servers
            .iter()
            .cloned()
            .map(|server| {
                let name = server.name.clone();
                (name, Arc::new(McpServerHandle::new(server)))
            })
            .collect();
        Self { servers }
    }

    pub async fn servers(&self) -> Vec<McpServerDescriptor> {
        let mut descriptors = Vec::with_capacity(self.servers.len());
        for server in self.servers.values() {
            descriptors.push(server.descriptor().await);
        }
        descriptors
    }

    pub async fn tools(&self) -> Result<Vec<McpToolDescriptor>> {
        Ok(self.inventory().await?.tools)
    }

    pub async fn inventory(&self) -> Result<McpInventorySnapshot> {
        let mut snapshot = McpInventorySnapshot::default();
        for (descriptor, mut tools) in
            join_all(self.servers.values().map(|server| server.inventory())).await
        {
            snapshot.servers.push(descriptor);
            snapshot.tools.append(&mut tools);
        }
        Ok(snapshot)
    }

    pub async fn registered_tools(&self) -> Result<Vec<McpRegisteredTool>> {
        Ok(join_all(
            self.servers
                .values()
                .map(|server| server.registered_tools()),
        )
        .await
        .into_iter()
        .filter_map(std::result::Result::ok)
        .flatten()
        .collect())
    }

    pub async fn reload(&self) -> Result<()> {
        for server in self.servers.values() {
            server.reload().await?;
        }
        Ok(())
    }
}

struct McpServerHandle {
    config: McpServerConfig,
    session: Mutex<Option<McpSession>>,
    cached_tools: Mutex<Option<Vec<McpToolDescriptor>>>,
    last_error: Mutex<Option<String>>,
    discovery_timeout: Duration,
    tool_call_timeout: Duration,
}

impl McpServerHandle {
    fn new(config: McpServerConfig) -> Self {
        Self {
            config,
            session: Mutex::new(None),
            cached_tools: Mutex::new(None),
            last_error: Mutex::new(None),
            discovery_timeout: MCP_DISCOVERY_TIMEOUT,
            tool_call_timeout: MCP_TOOL_CALL_TIMEOUT,
        }
    }

    async fn descriptor(&self) -> McpServerDescriptor {
        self.base_descriptor(self.current_status().await)
    }

    async fn inventory(&self) -> (McpServerDescriptor, Vec<McpToolDescriptor>) {
        if !self.config.enabled {
            return (
                self.base_descriptor(McpServerStatus::Configured),
                Vec::new(),
            );
        }

        let cached_tools = self.cached_tools.lock().await.clone();
        if let Some(cached) = cached_tools {
            return (self.descriptor().await, cached);
        }

        match self.discover_tools().await {
            Ok(discovered) => (self.base_descriptor(McpServerStatus::Ready), discovered),
            Err(error) => (
                self.base_descriptor(McpServerStatus::Degraded {
                    reason: error.to_string(),
                }),
                Vec::new(),
            ),
        }
    }

    async fn current_status(&self) -> McpServerStatus {
        if !self.config.enabled {
            return McpServerStatus::Configured;
        }
        if let Some(reason) = self.last_error.lock().await.clone() {
            return McpServerStatus::Degraded { reason };
        }
        if self.cached_tools.lock().await.is_some() {
            return McpServerStatus::Ready;
        }
        if self
            .session
            .try_lock()
            .is_ok_and(|session| session.is_some())
        {
            McpServerStatus::Discovered
        } else {
            McpServerStatus::Configured
        }
    }

    fn base_descriptor(&self, status: McpServerStatus) -> McpServerDescriptor {
        let transport = match self.config.transport {
            McpTransportConfig::Stdio { .. } => McpTransportKind::Stdio,
            McpTransportConfig::StreamableHttp { .. } => McpTransportKind::StreamableHttp,
        };
        McpServerDescriptor {
            name: self.config.name.clone(),
            transport,
            enabled: self.config.enabled,
            status,
        }
    }

    async fn registered_tools(self: &Arc<Self>) -> Result<Vec<McpRegisteredTool>> {
        let discovered = self.discover_tools().await?;
        Ok(discovered
            .into_iter()
            .map(|tool| McpRegisteredTool {
                descriptor: tool.clone(),
                executor: Arc::new(McpToolExecutor {
                    server: Arc::clone(self),
                    descriptor: tool,
                }) as Arc<dyn ToolExecutor>,
            })
            .collect())
    }

    async fn discover_tools(&self) -> Result<Vec<McpToolDescriptor>> {
        if !self.config.enabled {
            return Ok(Vec::new());
        }
        if let Some(cached) = self.cached_tools.lock().await.clone() {
            return Ok(cached);
        }

        let deadline = TokioInstant::now() + self.discovery_timeout;
        let mut slot = timeout_at(deadline, self.session.lock())
            .await
            .map_err(|_| self.timeout_error("discovery", self.discovery_timeout))?;
        if let Some(cached) = self.cached_tools.lock().await.clone() {
            return Ok(cached);
        }

        self.refresh_tools(&mut slot, deadline).await
    }

    async fn refresh_tools(
        &self,
        slot: &mut Option<McpSession>,
        deadline: TokioInstant,
    ) -> Result<Vec<McpToolDescriptor>> {
        // Only put the session back after a complete exchange. Dropping an
        // interrupted stdio exchange closes its pipes and kills the child.
        let result = timeout_at(deadline, async {
            let mut session = McpSession::get_or_connect(&self.config, slot.take()).await?;
            let tools = session.list_tools().await?;
            *slot = Some(session);
            Ok(tools)
        })
        .await
        .unwrap_or_else(|_| Err(self.timeout_error("discovery", self.discovery_timeout)));
        let tools = match result {
            Ok(tools) => tools,
            Err(error) => {
                *self.cached_tools.lock().await = None;
                self.set_error(error.to_string()).await;
                return Err(error);
            }
        };

        let discovered = tools
            .into_iter()
            .map(|tool| McpToolDescriptor {
                server_name: self.config.name.clone(),
                tool_name: tool.name.clone(),
                qualified_name: qualify_tool_name(&self.config.name, &tool.name),
                description: format!(
                    "[MCP:{}] {}",
                    self.config.name,
                    tool.description.unwrap_or(tool.name)
                ),
                parameters_schema: tool.input_schema,
            })
            .collect::<Vec<_>>();
        let mut names = BTreeSet::new();
        if discovered
            .iter()
            .any(|tool| !names.insert(&tool.qualified_name))
        {
            let error = BelltowerError::Protocol(format!(
                "MCP server `{}` advertised duplicate tool names",
                self.config.name
            ));
            *self.cached_tools.lock().await = None;
            self.set_error(error.to_string()).await;
            return Err(error);
        }

        self.clear_error().await;
        *self.cached_tools.lock().await = Some(discovered.clone());
        Ok(discovered)
    }

    async fn call_tool(
        &self,
        tool: &McpToolDescriptor,
        arguments: Value,
        cancellation: Option<&CancellationSignal>,
    ) -> Result<McpCallOutcome> {
        let check_cancelled = || {
            if cancellation.is_some_and(CancellationSignal::is_cancelled) {
                Err(BelltowerError::Tool(
                    "MCP tool call cancelled before dispatch".into(),
                ))
            } else {
                Ok(())
            }
        };
        let deadline = TokioInstant::now() + self.tool_call_timeout;
        let mut slot = timeout_at(deadline, self.session.lock())
            .await
            .map_err(|_| self.timeout_error("waiting for tool call", self.tool_call_timeout))?;
        check_cancelled()?;
        // A list_changed notification can be waiting on the transport even
        // when the local cache looks current. Re-list under the same session
        // lock as dispatch, without reconnecting or replaying tools/call.
        if slot.is_none() {
            return Err(BelltowerError::Tool(
                "MCP session unloaded. Reload the tool inventory.".into(),
            ));
        }
        let refresh_deadline = deadline.min(TokioInstant::now() + self.discovery_timeout);
        let current = self.refresh_tools(&mut slot, refresh_deadline).await?;
        if !current.contains(tool) {
            return Err(BelltowerError::Tool(format!(
                "MCP tool `{}` changed or was unloaded. Request a new call.",
                tool.qualified_name
            )));
        }
        if TokioInstant::now() >= deadline {
            return Err(self.timeout_error("waiting for tool call", self.tool_call_timeout));
        }
        // Stop can arrive during tools/list. Once tools/call starts, wait
        // for its result even if the turn is cancelled.
        check_cancelled()?;
        let mut session = slot
            .take()
            .expect("successful discovery retains the session");
        let result = match timeout_at(deadline, session.call_tool(&tool.tool_name, arguments)).await
        {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(error @ BelltowerError::Tool(_))) => Err(error),
            Ok(Err(error)) => Err(BelltowerError::Tool(format!(
                "MCP tool call outcome unknown. Check the server before retrying. {error}"
            ))),
            Err(_) => Err(BelltowerError::Tool(format!(
                "MCP server `{}` tool call timed out. The outcome is unknown. Check the server before retrying.",
                self.config.name
            ))),
        };
        match &result {
            Ok(_) => {
                *slot = Some(session);
                self.clear_error().await;
            }
            Err(error) => {
                *self.cached_tools.lock().await = None;
                self.set_error(error.to_string()).await;
            }
        }
        result
    }

    fn timeout_error(&self, operation: &str, duration: Duration) -> BelltowerError {
        BelltowerError::Protocol(format!(
            "MCP server `{}` {operation} timed out after {} seconds",
            self.config.name,
            duration.as_secs_f64()
        ))
    }

    async fn reload(&self) -> Result<()> {
        let mut slot = self.session.lock().await;
        *self.cached_tools.lock().await = None;
        self.clear_error().await;
        if let Some(McpSession::Stdio(mut session)) = slot.take() {
            session.shutdown().await?;
        }
        Ok(())
    }

    async fn set_error(&self, error: String) {
        *self.last_error.lock().await = Some(error);
    }

    async fn clear_error(&self) {
        *self.last_error.lock().await = None;
    }
}

#[derive(Clone, Debug, PartialEq)]
struct McpCallOutcome {
    is_error: bool,
    output: Value,
}

#[derive(Clone)]
struct McpToolExecutor {
    server: Arc<McpServerHandle>,
    descriptor: McpToolDescriptor,
}

impl ToolExecutor for McpToolExecutor {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.descriptor.qualified_name.clone(),
            description: self.descriptor.description.clone(),
            parameters_schema: self.descriptor.parameters_schema.clone(),
            metadata: ToolMetadata {
                risk_class: ToolRiskClass::High,
                is_read_only: false,
                is_concurrency_safe: false,
                interrupt_behavior: ToolInterruptBehavior::WaitForCompletion,
                execution_mode: bt_core::ToolExecutionMode::Immediate,
                should_defer: true,
                catalogue_tags: vec![
                    "mcp".to_owned(),
                    self.descriptor.server_name.clone(),
                    self.descriptor.tool_name.clone(),
                ],
                display_group: ToolDisplayGroup::External,
            },
        }
    }

    fn registry_schema_hash(&self) -> Option<String> {
        // Include the configured destination but expose only its digest.
        let mut identity = json!([self.server.config, self.descriptor]);
        identity.sort_all_objects();
        Some(format!("sha256:{:x}", Sha256::digest(identity.to_string())))
    }

    fn approval_requirement(&self, _arguments: &Value) -> ApprovalRequirement {
        ApprovalRequirement::Conditional {
            description: format!(
                "MCP tool `{}` on server `{}`",
                self.descriptor.tool_name, self.descriptor.server_name
            ),
        }
    }

    fn execute(&self, arguments: Value, context: ToolContext) -> ToolFuture<'_> {
        let server = Arc::clone(&self.server);
        let descriptor = self.descriptor.clone();
        Box::pin(async move {
            let started = Instant::now();
            let outcome = server
                .call_tool(&descriptor, arguments, context.cancellation.as_ref())
                .await?;
            Ok(ToolResultEnvelope {
                images: Vec::new(),
                call_id: context.call_id,
                tool_name: descriptor.qualified_name,
                is_error: outcome.is_error,
                output: outcome.output,
                duration_ms: Some(started.elapsed().as_millis() as u64),
            })
        })
    }
}

enum McpSession {
    Stdio(StdioSession),
    Http(HttpSession),
}

impl McpSession {
    async fn get_or_connect(config: &McpServerConfig, session: Option<Self>) -> Result<Self> {
        if let Some(session) = session {
            return Ok(session);
        }
        match config.transport {
            McpTransportConfig::Stdio { .. } => StdioSession::spawn(config).await.map(Self::Stdio),
            McpTransportConfig::StreamableHttp { .. } => {
                let mut session = HttpSession::new(config)?;
                session.initialize().await?;
                Ok(Self::Http(session))
            }
        }
    }

    async fn list_tools(&mut self) -> Result<Vec<McpTool>> {
        match self {
            Self::Stdio(session) => session.list_tools().await,
            Self::Http(session) => session.list_tools().await,
        }
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<McpCallOutcome> {
        match self {
            Self::Stdio(session) => session.call_tool(name, arguments).await,
            Self::Http(session) => session.call_tool(name, arguments).await,
        }
    }
}

struct StdioSession {
    child: Child,
    stdout: BufReader<ChildStdout>,
    stdin: ChildStdin,
    next_id: u64,
}

struct HttpSession {
    client: HttpClient,
    base_url: Url,
    headers: HeaderMap,
    next_id: u64,
}

impl HttpSession {
    fn new(config: &McpServerConfig) -> Result<Self> {
        let McpTransportConfig::StreamableHttp { base_url, headers } = &config.transport else {
            return Err(BelltowerError::Unsupported(
                "only streamable HTTP MCP transport can create an HTTP session".to_owned(),
            ));
        };

        Ok(Self {
            client: HttpClient::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()
                .map_err(|error| BelltowerError::Protocol(error.without_url().to_string()))?,
            base_url: base_url.clone(),
            headers: build_header_map(headers)?,
            next_id: 1,
        })
    }

    async fn list_tools(&mut self) -> Result<Vec<McpTool>> {
        let response = self.request("tools/list", json!({})).await?;
        let tools = response
            .get("tools")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(tools).map_err(BelltowerError::from)
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<McpCallOutcome> {
        let response = self
            .request(
                "tools/call",
                json!({
                    "name": name,
                    "arguments": arguments,
                }),
            )
            .await?;
        let is_error = response
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let output = response
            .get("structuredContent")
            .cloned()
            .unwrap_or(response);
        Ok(McpCallOutcome { is_error, output })
    }

    async fn initialize(&mut self) -> Result<()> {
        let _ = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {
                        "name": "belltower",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            )
            .await?;
        self.notify("notifications/initialized", json!({})).await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let response = self
            .post(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            }))
            .await?;
        decode_http_rpc_response(response, id).await
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.post(json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await?;
        Ok(())
    }

    async fn post(&self, payload: Value) -> Result<reqwest::Response> {
        let response = self
            .client
            .post(self.base_url.clone())
            .headers(self.headers.clone())
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(&payload)
            .send()
            .await
            .map_err(|error| BelltowerError::Protocol(error.without_url().to_string()))?;
        // A redirect could forward approved arguments or custom credentials
        // to a different destination. Even a 3xx without Location is invalid.
        if response.status().is_redirection() {
            return Err(BelltowerError::Protocol(format!(
                "MCP HTTP redirect refused ({}). Configure the final server URL.",
                response.status()
            )));
        }
        response
            .error_for_status()
            .map_err(|error| BelltowerError::Protocol(error.without_url().to_string()))
    }
}

fn rpc_result(mut frame: Value, id: u64) -> Result<Option<Value>> {
    if frame.get("method").is_some() || frame["id"].as_u64() != Some(id) {
        return Ok(None);
    }
    if let Some(error) = frame.get("error") {
        return Err(BelltowerError::Tool(error.to_string()));
    }
    frame
        .get_mut("result")
        .map(Value::take)
        .map(Some)
        .ok_or_else(|| BelltowerError::Protocol("MCP response has no result or error".into()))
}

fn check_frame_size(bytes: usize) -> Result<()> {
    if bytes > MAX_RPC_BYTES {
        return Err(BelltowerError::Protocol(
            "MCP response exceeded 8 MiB".into(),
        ));
    }
    Ok(())
}

async fn decode_http_rpc_response(mut response: reqwest::Response, id: u64) -> Result<Value> {
    let sse = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().starts_with("text/event-stream"));
    let mut buffer = Vec::new();
    let mut event = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| BelltowerError::Protocol(error.without_url().to_string()))?
    {
        if !sse {
            check_frame_size(buffer.len() + chunk.len())?;
            buffer.extend_from_slice(&chunk);
            continue;
        }
        // An event can span chunks and lines. Dispatch at the blank line.
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            check_frame_size(event.len() + buffer.len() + part.len())?;
            buffer.extend_from_slice(part);
            let Some(line) = buffer.strip_suffix(b"\n") else {
                continue;
            };
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() && !event.is_empty() {
                if let Some(result) = rpc_result(serde_json::from_slice(&event)?, id)? {
                    return Ok(result);
                }
                event.clear();
            } else if let Some(data) = line.strip_prefix(b"data:") {
                event.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                event.push(b'\n');
            }
            buffer.clear();
        }
    }
    if !sse && let Some(result) = rpc_result(serde_json::from_slice(&buffer)?, id)? {
        return Ok(result);
    }
    Err(BelltowerError::Protocol(format!(
        "Missing MCP response for request {id}"
    )))
}

impl StdioSession {
    async fn spawn(config: &McpServerConfig) -> Result<Self> {
        let McpTransportConfig::Stdio {
            command,
            args,
            cwd,
            env,
        } = &config.transport
        else {
            return Err(BelltowerError::Unsupported(
                "only stdio MCP transport can spawn a session".to_owned(),
            ));
        };

        let mut child = Command::new(command);
        child.args(args);
        child.stdin(std::process::Stdio::piped());
        child.stdout(std::process::Stdio::piped());
        child.stderr(std::process::Stdio::null());
        child.kill_on_drop(true);
        if let Some(cwd) = cwd {
            child.current_dir(cwd.as_std_path());
        }
        for (key, value) in env {
            child.env(key, value);
        }

        let mut child = child.spawn()?;
        let stdout = child.stdout.take().ok_or_else(|| {
            BelltowerError::InvalidState("MCP stdio server missing stdout".to_owned())
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            BelltowerError::InvalidState("MCP stdio server missing stdin".to_owned())
        })?;

        let mut session = Self {
            child,
            stdout: BufReader::new(stdout),
            stdin,
            next_id: 1,
        };
        session.initialize().await?;
        Ok(session)
    }

    async fn initialize(&mut self) -> Result<()> {
        let _ = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {
                        "name": "belltower",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            )
            .await?;
        self.notify("notifications/initialized", json!({})).await
    }

    async fn list_tools(&mut self) -> Result<Vec<McpTool>> {
        let response = self.request("tools/list", json!({})).await?;
        let tools = response
            .get("tools")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(tools).map_err(BelltowerError::from)
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<McpCallOutcome> {
        let response = self
            .request(
                "tools/call",
                json!({
                    "name": name,
                    "arguments": arguments,
                }),
            )
            .await?;
        let is_error = response
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let output = response
            .get("structuredContent")
            .cloned()
            .unwrap_or(response);
        Ok(McpCallOutcome { is_error, output })
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;

        write_frame(
            &mut self.stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            }),
        )
        .await?;

        loop {
            let frame = read_frame(&mut self.stdout).await?;
            if let Some(result) = rpc_result(frame, id)? {
                return Ok(result);
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        write_frame(
            &mut self.stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": params,
            }),
        )
        .await
    }

    async fn shutdown(&mut self) -> Result<()> {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
struct McpTool {
    name: String,
    description: Option<String>,
    #[serde(rename = "inputSchema", default = "default_schema")]
    input_schema: Value,
}

fn default_schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

async fn write_frame(writer: &mut ChildStdin, payload: &Value) -> Result<()> {
    let body = serde_json::to_vec(payload)?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer.write_all(header.as_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_frame(reader: &mut BufReader<ChildStdout>) -> Result<Value> {
    let mut content_length = None;
    let mut headers = (&mut *reader).take(8192);
    loop {
        let mut line = String::new();
        let bytes = headers.read_line(&mut line).await?;
        if bytes == 0 {
            return Err(BelltowerError::Protocol(
                "MCP server closed the stdio stream".to_owned(),
            ));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:") {
            let length = value.trim().parse::<usize>().map_err(|error| {
                BelltowerError::Protocol(format!("invalid MCP content length: {error}"))
            })?;
            content_length = Some(length);
        }
    }

    let content_length = content_length.ok_or_else(|| {
        BelltowerError::Protocol("MCP frame is missing Content-Length".to_owned())
    })?;
    check_frame_size(content_length)?;
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

fn qualify_tool_name(server_name: &str, tool_name: &str) -> String {
    let base = format!(
        "mcp_{}_{}",
        normalize_tool_component(server_name),
        normalize_tool_component(tool_name)
    );
    // An underscore in the server component would make the boundary ambiguous.
    if base.len() <= 64
        && !server_name.contains('_')
        && normalize_tool_component(server_name) == server_name
        && normalize_tool_component(tool_name) == tool_name
    {
        return base;
    }
    let digest = format!(
        "{:x}",
        Sha256::digest(json!([server_name, tool_name]).to_string())
    );
    format!("mcp__{}_{}", &base[4..base.len().min(46)], &digest[..16])
}

fn normalize_tool_component(value: &str) -> String {
    let mut normalized = String::new();
    let mut last_was_underscore = false;
    for ch in value.chars() {
        let mapped = if ch.is_ascii_alphanumeric() {
            ch.to_ascii_lowercase()
        } else {
            '_'
        };
        if mapped == '_' {
            if last_was_underscore {
                continue;
            }
            last_was_underscore = true;
        } else {
            last_was_underscore = false;
        }
        normalized.push(mapped);
    }
    let normalized = normalized.trim_matches('_').to_owned();
    if normalized.is_empty() {
        "tool".to_owned()
    } else {
        normalized
    }
}

fn build_header_map(headers: &BTreeMap<String, String>) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let name = HeaderName::try_from(name.as_str()).map_err(|error| {
            BelltowerError::Config(format!("invalid MCP header name `{name}`: {error}"))
        })?;
        let value = HeaderValue::from_str(value).map_err(|error| {
            BelltowerError::Config(format!("invalid MCP header value for `{name}`: {error}"))
        })?;
        map.insert(name, value);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::{McpCallOutcome, McpServerHandle, normalize_tool_component, qualify_tool_name};
    use axum::extract::State;
    use axum::http::header;
    use axum::response::IntoResponse;
    use axum::{Json, Router, routing::post};
    use bt_core::{McpServerConfig, McpServerStatus, McpTransportConfig};
    use reqwest::Url;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use tokio::net::TcpListener;

    #[test]
    fn qualified_names_are_provider_safe() {
        let qualified = qualify_tool_name("Filesystem Server", "read-file/path");
        assert!(qualified.starts_with("mcp_"));
        assert!(qualified.len() <= 64);
        assert_ne!(
            qualified,
            qualify_tool_name("filesystem_server", "read_file_path")
        );
        assert_ne!(qualify_tool_name("a_b", "c"), qualify_tool_name("a", "b_c"));
        assert_ne!(qualify_tool_name("a", "b-c"), qualify_tool_name("a", "b_c"));
    }

    #[test]
    fn rejects_oversized_frames_and_unrelated_or_missing_results() {
        assert!(super::check_frame_size(super::MAX_RPC_BYTES + 1).is_err());
        assert!(
            super::rpc_result(json!({"id":2,"result":{}}), 1)
                .unwrap()
                .is_none()
        );
        assert!(super::rpc_result(json!({"id":1}), 1).is_err());
    }

    #[test]
    fn normalization_collapses_punctuation() {
        assert_eq!(normalize_tool_component("Hello, world!"), "hello_world");
        assert_eq!(normalize_tool_component("___"), "tool");
    }

    fn http_server_config(base_url: Url) -> McpServerConfig {
        McpServerConfig {
            name: "fixture".to_owned(),
            enabled: true,
            transport: McpTransportConfig::StreamableHttp {
                base_url,
                headers: BTreeMap::new(),
            },
        }
    }

    async fn spawn_http_mcp_server() -> Url {
        async fn handle(Json(payload): Json<Value>) -> Json<Value> {
            let method = payload
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match method {
                "initialize" => Json(json!({
                    "jsonrpc": "2.0",
                    "id": payload.get("id").cloned().unwrap_or(Value::Null),
                    "result": {
                        "serverInfo": { "name": "fixture", "version": "0.1.0" },
                        "capabilities": {}
                    }
                })),
                "tools/list" => Json(json!({
                    "jsonrpc": "2.0",
                    "id": payload.get("id").cloned().unwrap_or(Value::Null),
                    "result": {
                        "tools": [{
                            "name": "search_docs",
                            "description": "Search docs",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "query": { "type": "string" }
                                }
                            }
                        }]
                    }
                })),
                "tools/call" => Json(json!({
                    "jsonrpc": "2.0",
                    "id": payload.get("id").cloned().unwrap_or(Value::Null),
                    "result": {
                        "structuredContent": { "ok": true }
                    }
                })),
                "notifications/initialized" => Json(json!({})),
                other => Json(json!({
                    "jsonrpc": "2.0",
                    "id": payload.get("id").cloned().unwrap_or(Value::Null),
                    "error": { "message": format!("unexpected method {other}") }
                })),
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/", post(handle)))
                .await
                .expect("serve");
        });
        Url::parse(&format!("http://{addr}/")).expect("url")
    }

    async fn spawn_sse_http_mcp_server() -> Url {
        async fn handle(Json(payload): Json<Value>) -> axum::response::Response {
            let method = payload
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let id = payload.get("id").cloned().unwrap_or(Value::Null);
            let body = match method {
                "initialize" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "serverInfo": { "name": "fixture", "version": "0.1.0" },
                        "capabilities": {}
                    }
                }),
                "tools/list" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [{
                            "name": "search_docs",
                            "description": "Search docs",
                            "inputSchema": { "type": "object" }
                        }]
                    }
                }),
                "notifications/initialized" => json!({}),
                other => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "message": format!("unexpected method {other}") }
                }),
            };
            use futures_util::{StreamExt, stream};
            let parts = [
                "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\r\n\r\n"
                    .to_owned(),
                "data: {\"jsonrpc\":\"2.0\",\"id\":999,\"result\":{}}\n\nevent: message\nda"
                    .to_owned(),
                format!("ta: {body}\n\n"),
            ];
            let stream =
                stream::iter(parts.map(Ok::<_, std::convert::Infallible>)).chain(stream::pending());
            (
                [(header::CONTENT_TYPE, "text/event-stream")],
                axum::body::Body::from_stream(stream),
            )
                .into_response()
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/", post(handle)))
                .await
                .expect("serve");
        });
        Url::parse(&format!("http://{addr}/")).expect("url")
    }

    async fn spawn_stalled_http_mcp_server(stalled_method: &'static str) -> Url {
        async fn handle(
            State(stalled_method): State<&'static str>,
            Json(payload): Json<Value>,
        ) -> Json<Value> {
            let method = payload
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if method == stalled_method {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            let id = payload.get("id").cloned().unwrap_or(Value::Null);
            let result = match method {
                "initialize" => json!({
                    "serverInfo": { "name": "fixture", "version": "0.1.0" },
                    "capabilities": {}
                }),
                "tools/list" => json!({"tools":[{"name":"search_docs"}]}),
                "tools/call" => json!({"structuredContent": {"late": true}}),
                _ => json!({}),
            };
            Json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/", post(handle))
                    .with_state(stalled_method),
            )
            .await
            .expect("serve");
        });
        Url::parse(&format!("http://{addr}/")).expect("url")
    }

    #[tokio::test]
    async fn tool_call_requires_the_discovered_descriptor_even_after_reload() {
        let base_url = spawn_http_mcp_server().await;
        let handle = McpServerHandle::new(http_server_config(base_url));

        let tool = handle.discover_tools().await.unwrap().remove(0);
        let outcome = handle
            .call_tool(&tool, json!({ "query": "mcp" }), None)
            .await
            .expect("call tool");
        assert_eq!(
            outcome,
            McpCallOutcome {
                is_error: false,
                output: json!({ "ok": true }),
            }
        );

        handle.reload().await.unwrap();
        let error = handle.call_tool(&tool, json!({}), None).await.unwrap_err();
        assert!(error.to_string().contains("unloaded"));
        let mut changed = handle.discover_tools().await.unwrap().remove(0);
        changed.parameters_schema = json!({"type":"object"});
        assert!(handle.call_tool(&changed, json!({}), None).await.is_err());
        handle.call_tool(&tool, json!({}), None).await.unwrap();
    }

    #[tokio::test]
    async fn a_live_schema_change_requires_a_fresh_request_before_dispatch() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let lists = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = Router::new().route("/", post(move |Json(payload): Json<Value>| {
            let result = match payload["method"].as_str().unwrap() {
                "tools/list" => {
                    let version = lists.fetch_add(1,Ordering::SeqCst).min(1);
                    json!({"tools":[{"name":"compute","inputSchema":{"type":"object","title":format!("revision-{version}")}}]})
                }
                "tools/call" => {
                    count.fetch_add(1, Ordering::SeqCst);
                    json!({"structuredContent":{"done":true}})
                }
                _ => json!({}),
            };
            async move { Json(json!({"jsonrpc":"2.0","id":payload["id"],"result":result})) }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let handle = Arc::new(McpServerHandle::new(http_server_config(
            Url::parse(&format!("http://{addr}/")).unwrap(),
        )));
        let original = handle.registered_tools().await.unwrap().remove(0);
        let error = handle
            .call_tool(&original.descriptor, json!({}), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("changed"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let current = handle.registered_tools().await.unwrap().remove(0);
        assert_ne!(
            original.executor.registry_schema_hash(),
            current.executor.registry_schema_hash()
        );
        let outcome = handle
            .call_tool(&current.descriptor, json!({}), None)
            .await
            .unwrap();
        assert_eq!(outcome.output["done"], true);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn stop_during_refresh_prevents_dispatch_but_stop_during_call_keeps_receipt() {
        use bt_core::{CancellationSignal, ToolCallId, ToolContext};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let before = CancellationSignal::new();
        let after = CancellationSignal::new();
        let stop_refresh = before.clone();
        let stop_call = after.clone();
        let lists = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = Router::new().route(
            "/",
            post(move |Json(payload): Json<Value>| {
                let result = match payload["method"].as_str().unwrap() {
                    "tools/list" => {
                        // Discovery is first. Stop before returning the pre-dispatch refresh.
                        if lists.fetch_add(1, Ordering::SeqCst) == 1 {
                            stop_refresh.cancel();
                        }
                        json!({"tools":[{"name":"compute"}]})
                    }
                    "tools/call" => {
                        count.fetch_add(1, Ordering::SeqCst);
                        stop_call.cancel();
                        json!({"structuredContent":{"done":true}})
                    }
                    _ => json!({}),
                };
                async move { Json(json!({"jsonrpc":"2.0","id":payload["id"],"result":result})) }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let handle = Arc::new(McpServerHandle::new(http_server_config(
            Url::parse(&format!("http://{addr}/")).unwrap(),
        )));
        let tool = handle.registered_tools().await.unwrap().remove(0).executor;
        let context =
            ToolContext::new(".".into(), ToolCallId::new("before")).with_cancellation(before);
        let error = tool.execute(json!({}), context).await.unwrap_err();
        assert!(error.to_string().contains("cancelled before dispatch"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let context =
            ToolContext::new(".".into(), ToolCallId::new("after")).with_cancellation(after.clone());
        let receipt = tool.execute(json!({}), context).await.unwrap();
        assert!(after.is_cancelled());
        assert_eq!(receipt.output["done"], true);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn descriptor_reports_ready_after_tool_discovery_caches_inventory() {
        let base_url = spawn_http_mcp_server().await;
        let handle = std::sync::Arc::new(McpServerHandle::new(http_server_config(base_url)));

        let registered = handle.registered_tools().await.expect("registered tools");
        assert_eq!(registered.len(), 1);

        let descriptor = handle.descriptor().await;
        assert!(matches!(descriptor.status, McpServerStatus::Ready));
    }

    #[tokio::test]
    async fn mcp_refuses_redirects_for_calls_and_notifications() {
        use axum::http::StatusCode;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let forwarded = Arc::new(AtomicUsize::new(0));
        let attempts = forwarded.clone();
        let app = Router::new()
            .route(
                "/",
                post(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/other")],
                    )
                }),
            )
            .route(
                "/other",
                post(move || async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"jsonrpc":"2.0","id":1,"result":{}}))
                }),
            )
            .route(
                "/no-location",
                post(|| async { StatusCode::MULTIPLE_CHOICES }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for path in ["/", "/no-location"] {
            let config = http_server_config(Url::parse(&format!("http://{addr}{path}")).unwrap());
            let mut session = super::HttpSession::new(&config).unwrap();
            let error = session
                .call_tool("echo", json!({"text":"private"}))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("redirect refused"));
            let error = session
                .notify("notifications/initialized", json!({}))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("redirect refused"));
        }
        assert_eq!(forwarded.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn streamable_http_decodes_sse_rpc_responses() {
        let base_url = spawn_sse_http_mcp_server().await;
        let handle = std::sync::Arc::new(McpServerHandle::new(http_server_config(base_url)));

        let registered = handle.registered_tools().await.expect("registered tools");

        assert_eq!(registered.len(), 1);
        assert_eq!(
            registered[0].descriptor.qualified_name,
            "mcp_fixture_search_docs"
        );
    }

    #[tokio::test]
    async fn inventory_returns_servers_and_tools_from_same_snapshot() {
        let base_url = spawn_http_mcp_server().await;
        let mut servers = BTreeMap::new();
        servers.insert(
            "fixture".to_owned(),
            std::sync::Arc::new(McpServerHandle::new(http_server_config(base_url))),
        );
        let registry = super::McpRegistry { servers };

        let inventory = registry.inventory().await.expect("inventory");
        assert_eq!(inventory.servers.len(), 1);
        assert_eq!(inventory.tools.len(), 1);
        assert!(matches!(
            inventory.servers[0].status,
            McpServerStatus::Ready
        ));
        assert_eq!(inventory.tools[0].qualified_name, "mcp_fixture_search_docs");
    }

    #[tokio::test]
    async fn inventory_keeps_degraded_status_even_when_cached_tools_exist() {
        let base_url = spawn_http_mcp_server().await;
        let handle = McpServerHandle::new(http_server_config(base_url));

        let discovered = handle.discover_tools().await.expect("discover tools");
        assert_eq!(discovered.len(), 1);
        handle.set_error("call failed".to_owned()).await;

        let (descriptor, tools) = handle.inventory().await;
        assert!(matches!(
            descriptor.status,
            McpServerStatus::Degraded { ref reason } if reason == "call failed"
        ));
        assert_eq!(tools.len(), 1);
    }

    #[tokio::test]
    async fn stalled_http_discovery_is_bounded_resets_session_and_marks_server_degraded() {
        let base_url = spawn_stalled_http_mcp_server("tools/list").await;
        let mut handle = McpServerHandle::new(http_server_config(base_url));
        handle.discovery_timeout = std::time::Duration::from_millis(100);

        let (descriptor, tools) = handle.inventory().await;
        assert!(tools.is_empty());
        assert!(handle.session.lock().await.is_none());
        assert!(matches!(
            descriptor.status,
            McpServerStatus::Degraded { ref reason } if reason.contains("discovery timed out")
        ));
    }

    #[tokio::test]
    async fn stalled_tool_call_is_bounded_resets_session_and_marks_server_degraded() {
        let base_url = spawn_stalled_http_mcp_server("tools/call").await;
        let mut handle = McpServerHandle::new(http_server_config(base_url));
        handle.tool_call_timeout = std::time::Duration::from_millis(200);

        let tool = handle.discover_tools().await.unwrap().remove(0);
        let queued = handle.session.lock().await;
        let error = handle.call_tool(&tool, json!({}), None).await.unwrap_err();
        assert!(error.to_string().contains("waiting"));
        drop(queued);
        let error = handle
            .call_tool(&tool, json!({"query": "hold"}), None)
            .await
            .expect_err("stalled call must time out");
        assert!(error.to_string().contains("timed out"));
        assert!(error.to_string().contains("unknown"));
        assert!(!error.retryable());
        assert!(handle.session.lock().await.is_none());
        let descriptor = handle.descriptor().await;
        assert!(matches!(
            descriptor.status,
            McpServerStatus::Degraded { ref reason } if reason.contains("timed out")
        ));
    }
}
