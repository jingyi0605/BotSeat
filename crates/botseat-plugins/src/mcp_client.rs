//! Unified MCP transport clients:
//! - Streamable HTTP / SSE JSON-RPC 2.0 client (`HttpMcpClient`) with 30s timeout, `-32601` detection,
//!   and secret-redacted diagnostics;
//! - Packaged `stdio` JSON-RPC 2.0 process client (`StdioMcpClient`) with child process isolation;
//! - `McpTransport` trait for composing Remote HTTP, Stdio, Supervised persistent, and Built-in connectors.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::host_gate::DiscoveredMcpTool;
use crate::redactor::redact_text;

/// Default remote HTTP MCP timeout (30 seconds, Spec 010 Requirement 3.4).
pub const DEFAULT_HTTP_MCP_TIMEOUT: Duration = Duration::from_secs(30);
/// JSON-RPC 2.0 Method Not Found error code (triggers 15-minute quiet backoff in event poller).
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInitializeResult {
    pub protocol_version: String,
    #[serde(default)]
    pub server_name: Option<String>,
    #[serde(default)]
    pub server_version: Option<String>,
    #[serde(default)]
    pub capabilities: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCallResult {
    pub content: Value,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpClientError {
    MethodNotFound(String),
    Timeout(String),
    Transport(String),
    Rpc { code: i64, message: String },
}

impl McpClientError {
    pub fn is_method_not_found(&self) -> bool {
        matches!(self, Self::MethodNotFound(_))
            || matches!(self, Self::Rpc { code, .. } if *code == JSONRPC_METHOD_NOT_FOUND)
    }

    pub fn to_core_error(&self) -> CoreError {
        match self {
            Self::MethodNotFound(m) => CoreError::not_found("mcp_method_not_found", m.clone()),
            Self::Timeout(m) => CoreError::unavailable("mcp_timeout", m.clone()),
            Self::Transport(m) => CoreError::unavailable("mcp_transport_error", m.clone()),
            Self::Rpc { code, message } => {
                CoreError::unavailable("mcp_rpc_error", format!("MCP error ({code}): {message}"))
            }
        }
    }
}

#[async_trait]
pub trait McpTransport: Send + Sync {
    async fn initialize(&self) -> Result<McpInitializeResult, McpClientError>;
    async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError>;
    async fn call_tool(
        &self,
        tool_name: &str,
        args: Value,
    ) -> Result<McpCallResult, McpClientError>;
}

/// Real Streamable HTTP / SSE MCP JSON-RPC 2.0 client.
#[derive(Debug, Clone)]
pub struct HttpMcpClient {
    endpoint: String,
    headers: BTreeMap<String, String>,
    timeout: Duration,
    client: reqwest::Client,
}

impl HttpMcpClient {
    pub fn new(
        endpoint: impl Into<String>,
        headers: BTreeMap<String, String>,
        timeout: Duration,
    ) -> Result<Self, McpClientError> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| McpClientError::Transport(format!("Failed building HTTP client: {e}")))?;
        Ok(Self {
            endpoint: endpoint.into(),
            headers,
            timeout,
            client,
        })
    }

    pub fn with_bearer(
        endpoint: impl Into<String>,
        bearer_token: impl Into<String>,
    ) -> Result<Self, McpClientError> {
        let mut headers = BTreeMap::new();
        headers.insert(
            AUTHORIZATION.as_str().to_owned(),
            format!("Bearer {}", bearer_token.into()),
        );
        Self::new(endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
    }

    fn known_secrets(&self) -> Vec<&str> {
        self.headers.values().map(String::as_str).collect()
    }

    async fn rpc_call(&self, method: &str, params: Value) -> Result<Value, McpClientError> {
        let mut req_headers = HeaderMap::new();
        req_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        req_headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        for (k, v) in &self.headers {
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req_headers.insert(hn, hv);
            }
        }

        let body = json!({
            "jsonrpc": "2.0",
            "id": uuid::Uuid::new_v4().to_string(),
            "method": method,
            "params": params,
        });

        let secrets = self.known_secrets();
        let resp = self
            .client
            .post(&self.endpoint)
            .headers(req_headers)
            .timeout(self.timeout)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let msg = redact_text(&e.to_string(), &secrets);
                if e.is_timeout() {
                    McpClientError::Timeout(format!("HTTP MCP '{method}' timed out: {msg}"))
                } else {
                    McpClientError::Transport(format!("HTTP MCP '{method}' transport error: {msg}"))
                }
            })?;

        let status = resp.status();
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let text = resp.text().await.map_err(|e| {
            McpClientError::Transport(format!(
                "Failed reading HTTP MCP response: {}",
                redact_text(&e.to_string(), &secrets)
            ))
        })?;

        if !status.is_success() {
            let safe_snippet = redact_text(&text.chars().take(240).collect::<String>(), &secrets);
            return Err(McpClientError::Transport(format!(
                "HTTP MCP '{method}' returned status {status}: {safe_snippet}"
            )));
        }

        let rpc_val = if content_type.contains("text/event-stream") {
            extract_last_sse_json(&text).ok_or_else(|| {
                McpClientError::Transport(
                    "SSE response contained no JSON-RPC data event".to_owned(),
                )
            })?
        } else {
            serde_json::from_str::<Value>(&text)
                .map_err(|e| McpClientError::Transport(format!("Invalid JSON-RPC response: {e}")))?
        };

        unwrap_jsonrpc_result(rpc_val, &secrets)
    }
}

#[async_trait]
impl McpTransport for HttpMcpClient {
    async fn initialize(&self) -> Result<McpInitializeResult, McpClientError> {
        let res = self
            .rpc_call(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "botseat", "version": env!("CARGO_PKG_VERSION") }
                }),
            )
            .await?;
        Ok(parse_initialize_result(res))
    }

    async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
        let res = self.rpc_call("tools/list", json!({})).await?;
        parse_tools_list_result(res)
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        args: Value,
    ) -> Result<McpCallResult, McpClientError> {
        let res = self
            .rpc_call(
                "tools/call",
                json!({
                    "name": tool_name,
                    "arguments": args,
                }),
            )
            .await?;
        Ok(parse_call_tool_result(res))
    }
}

/// Real local `stdio` MCP client spawning a child process speaking newline-delimited JSON-RPC 2.0.
#[derive(Debug, Clone)]
pub struct StdioMcpClient {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub timeout: Duration,
}

/// Safe host environment variable whitelist passed to stdio MCP child processes (`P0-4`).
/// Server secrets (`DATABASE_URL`, `BOTSEAT_AUTH_SECRET`, `BOTSEAT_CONTROL_TOKEN`, etc.) are NEVER inherited.
pub const STDIO_SAFE_BASE_ENV_WHITELIST: &[&str] = &["PATH", "HOME", "TMPDIR", "LANG", "LC_ALL"];

impl StdioMcpClient {
    pub fn new(
        command: impl Into<String>,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        timeout: Duration,
    ) -> Self {
        Self {
            command: command.into(),
            args,
            env,
            timeout,
        }
    }

    async fn run_session(
        &self,
        requests: Vec<(&str, Value)>,
    ) -> Result<Vec<Value>, McpClientError> {
        let secrets: Vec<&str> = self.env.values().map(String::as_str).collect();
        let mut cmd = Command::new(&self.command);
        // P0-4: Always clear inherited server environment before injecting whitelisted base vars + plugin env
        cmd.env_clear();
        for &key in STDIO_SAFE_BASE_ENV_WHITELIST {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
        cmd.args(&self.args)
            .envs(&self.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| {
            McpClientError::Transport(format!(
                "Failed spawning stdio MCP command '{}': {}",
                self.command,
                redact_text(&e.to_string(), &secrets)
            ))
        })?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpClientError::Transport("Missing child stdin".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpClientError::Transport("Missing child stdout".to_owned()))?;
        let mut reader = BufReader::new(stdout).lines();

        let fut = async {
            let mut results = Vec::with_capacity(requests.len());
            for (idx, (method, params)) in requests.into_iter().enumerate() {
                let req = json!({
                    "jsonrpc": "2.0",
                    "id": idx + 1,
                    "method": method,
                    "params": params,
                });
                let mut line = serde_json::to_string(&req).unwrap_or_default();
                line.push('\n');
                stdin.write_all(line.as_bytes()).await.map_err(|e| {
                    McpClientError::Transport(format!("Failed writing stdio MCP stdin: {e}"))
                })?;
                stdin.flush().await.map_err(|e| {
                    McpClientError::Transport(format!("Failed flushing stdio MCP stdin: {e}"))
                })?;

                let resp_line = loop {
                    match reader.next_line().await {
                        Ok(Some(l)) if l.trim().is_empty() => continue,
                        Ok(Some(l)) => break l,
                        Ok(None) => {
                            return Err(McpClientError::Transport(format!(
                                "Stdio MCP process exited before answering '{method}'"
                            )));
                        }
                        Err(e) => {
                            return Err(McpClientError::Transport(format!(
                                "Failed reading stdio MCP stdout: {e}"
                            )));
                        }
                    }
                };
                let parsed: Value = serde_json::from_str(&resp_line).map_err(|e| {
                    McpClientError::Transport(format!("Invalid JSON-RPC line from stdio MCP: {e}"))
                })?;
                results.push(unwrap_jsonrpc_result(parsed, &secrets)?);
            }
            Ok(results)
        };

        let out = tokio::time::timeout(self.timeout, fut)
            .await
            .map_err(|_| McpClientError::Timeout("Stdio MCP call timed out".to_owned()))?;
        let _ = child.kill().await;
        out
    }
}

#[async_trait]
impl McpTransport for StdioMcpClient {
    async fn initialize(&self) -> Result<McpInitializeResult, McpClientError> {
        let mut res = self
            .run_session(vec![(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "botseat", "version": env!("CARGO_PKG_VERSION") }
                }),
            )])
            .await?;
        Ok(parse_initialize_result(res.pop().unwrap_or(Value::Null)))
    }

    async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
        let mut res = self
            .run_session(vec![
                (
                    "initialize",
                    json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": { "name": "botseat", "version": env!("CARGO_PKG_VERSION") }
                    }),
                ),
                ("tools/list", json!({})),
            ])
            .await?;
        parse_tools_list_result(res.pop().unwrap_or(Value::Null))
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        args: Value,
    ) -> Result<McpCallResult, McpClientError> {
        let mut res = self
            .run_session(vec![
                (
                    "initialize",
                    json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": { "name": "botseat", "version": env!("CARGO_PKG_VERSION") }
                    }),
                ),
                (
                    "tools/call",
                    json!({ "name": tool_name, "arguments": args }),
                ),
            ])
            .await?;
        Ok(parse_call_tool_result(res.pop().unwrap_or(Value::Null)))
    }
}

fn extract_last_sse_json(body: &str) -> Option<Value> {
    let mut last = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            let payload = data.trim();
            if !payload.is_empty()
                && payload != "[DONE]"
                && let Ok(val) = serde_json::from_str::<Value>(payload)
            {
                last = Some(val);
            }
        }
    }
    last
}

fn unwrap_jsonrpc_result(rpc_val: Value, known_secrets: &[&str]) -> Result<Value, McpClientError> {
    if let Some(err) = rpc_val.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Unknown MCP error");
        let safe_msg = redact_text(msg, known_secrets);
        if code == JSONRPC_METHOD_NOT_FOUND
            || safe_msg.to_ascii_lowercase().contains("unknown tool")
            || safe_msg.to_ascii_lowercase().contains("method not found")
        {
            return Err(McpClientError::MethodNotFound(safe_msg));
        }
        return Err(McpClientError::Rpc {
            code,
            message: safe_msg,
        });
    }
    Ok(rpc_val.get("result").cloned().unwrap_or(Value::Null))
}

fn parse_initialize_result(res: Value) -> McpInitializeResult {
    McpInitializeResult {
        protocol_version: res
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("2025-03-26")
            .to_owned(),
        server_name: res
            .get("serverInfo")
            .and_then(|s| s.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        server_version: res
            .get("serverInfo")
            .and_then(|s| s.get("version"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        capabilities: res
            .get("capabilities")
            .cloned()
            .unwrap_or_else(|| json!({})),
    }
}

fn parse_tools_list_result(res: Value) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
    let arr = res
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let tool: DiscoveredMcpTool = serde_json::from_value(item).map_err(|e| {
            McpClientError::Transport(format!("Invalid tool descriptor in tools/list: {e}"))
        })?;
        out.push(tool);
    }
    Ok(out)
}

fn parse_call_tool_result(res: Value) -> McpCallResult {
    let is_error = res.get("isError").and_then(Value::as_bool).unwrap_or(false);
    let content = res.get("content").cloned().unwrap_or_else(|| res.clone());
    McpCallResult {
        content,
        is_error,
        raw: res,
    }
}

/// Extract parsed JSON object from an MCP `tools/call` text content wrapper when applicable.
pub fn parse_mcp_call_json_content(res: &McpCallResult) -> Value {
    if let Some(sc) = res.raw.get("structuredContent")
        && !sc.is_null()
    {
        return sc.clone();
    }
    if let Some(arr) = res.content.as_array()
        && let Some(text) = arr
            .first()
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str)
        && let Ok(parsed) = serde_json::from_str::<Value>(text)
    {
        return parsed;
    }
    res.content.clone()
}

/// Build the canonical `PersistentConnectorSpec` shared identically by `botseat-server` and
/// `botseat-worker` so both sides target the same supervised process without spurious restarts.
pub fn build_persistent_connector_spec(
    connection_id: uuid::Uuid,
    plugin_key: &str,
    conn_config: &Value,
    conn_def: Option<&crate::manifest::PluginConnectorDef>,
) -> Option<botseat_core::plugin_triggers::PersistentConnectorSpec> {
    let persistent = conn_def.is_some_and(|d| {
        d.transport == crate::manifest::ConnectorTransport::Stdio && d.persistent_state
    }) || conn_config
        .get("persistentState")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !persistent {
        return None;
    }
    // WeChat iLink currently runs via its built-in HTTP client unless explicitly given a custom command.
    if plugin_key == "wechat"
        && conn_config
            .get("command")
            .and_then(Value::as_str)
            .is_none_or(|c| c.trim().is_empty())
    {
        return None;
    }
    let command = conn_config
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| conn_def.and_then(|d| d.command.clone()))?;
    let args = conn_config
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .or_else(|| conn_def.map(|d| d.args.clone()))
        .unwrap_or_default();

    let mut env = BTreeMap::new();
    let allowed_setup_keys: Option<std::collections::HashSet<&str>> = conn_def
        .and_then(|d| d.setup.as_ref())
        .filter(|s| !s.fields.is_empty())
        .map(|s| {
            s.fields
                .iter()
                .flat_map(|f| {
                    [f.name.as_str()]
                        .into_iter()
                        .chain(f.environment.as_deref())
                })
                .collect()
        });
    if let Some(vals) = conn_config.get("values").and_then(Value::as_object) {
        for (k, v) in vals {
            if let Some(ref allowed) = allowed_setup_keys
                && !allowed.contains(k.as_str())
            {
                continue;
            }
            if let Some(s) = v.as_str() {
                if !s.trim().is_empty() {
                    env.insert(k.clone(), s.trim().to_owned());
                }
            } else if let Some(b) = v.as_bool() {
                env.insert(k.clone(), if b { "true" } else { "false" }.to_owned());
            } else if let Some(n) = v.as_i64() {
                env.insert(k.clone(), n.to_string());
            }
        }
    }
    let runtime_generation = conn_config
        .get("runtime_generation")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let media_root = conn_config
        .get("mediaRoot")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(botseat_core::plugin_triggers::PersistentConnectorSpec {
        connection_id: connection_id.to_string(),
        plugin_key: plugin_key.to_owned(),
        command,
        args,
        env,
        runtime_generation,
        media_root,
    })
}
