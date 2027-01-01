//! Unified MCP transport clients:
//! - Streamable HTTP (`2025-03-26`) with stateful `Mcp-Session-Id`, `notifications/initialized`,
//!   404 session recovery, automatic legacy SSE (`2024-11-05`) fallback, `nextCursor` pagination,
//!   per-tool tolerant schema repair, 30s timeout, `-32601` detection, and secret-redacted diagnostics;
//! - Packaged `stdio` JSON-RPC 2.0 process client (`StdioMcpClient`) with `env_clear()` isolation,
//!   optional `cwd`, `notifications/initialized` handshake, notification skipping, and pagination;
//! - `McpTransport` trait for composing Remote HTTP, Stdio, Supervised persistent, and Built-in connectors.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock, oneshot};
use url::Url;

use crate::host_gate::{DiscoveredMcpTool, McpToolAnnotations};
use crate::manifest::ToolRisk;
use crate::redactor::redact_text;

/// Default remote HTTP MCP timeout (30 seconds, Spec 010 Requirement 3.4).
pub const DEFAULT_HTTP_MCP_TIMEOUT: Duration = Duration::from_secs(30);
/// JSON-RPC 2.0 Method Not Found error code (triggers 15-minute quiet backoff in event poller).
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
/// Maximum `tools/list` pagination pages followed per server (Spec 010.6).
pub const MAX_MCP_TOOL_PAGES: usize = 100;
/// Maximum total tools accepted across all `tools/list` pages (Spec 010.6).
pub const MAX_MCP_TOOLS: usize = 10_000;

const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";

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
    /// The server answered HTTP 401: the credential was rejected before the request ran, so the
    /// caller may refresh the OAuth token and retry once.
    Unauthorized(String),
    Rpc {
        code: i64,
        message: String,
    },
}

impl McpClientError {
    pub fn is_method_not_found(&self) -> bool {
        matches!(self, Self::MethodNotFound(_))
            || matches!(self, Self::Rpc { code, .. } if *code == JSONRPC_METHOD_NOT_FOUND)
    }

    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized(_))
    }

    pub fn to_core_error(&self) -> CoreError {
        match self {
            Self::MethodNotFound(m) => CoreError::not_found("mcp_method_not_found", m.clone()),
            Self::Timeout(m) => CoreError::unavailable("mcp_timeout", m.clone()),
            // Keep the historical code and message ("... status 401 ...") that runtime
            // classification already maps to `needs_auth`.
            Self::Transport(m) | Self::Unauthorized(m) => {
                CoreError::unavailable("mcp_transport_error", m.clone())
            }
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

type LegacyPendingMap = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

struct LegacySseState {
    post_url: String,
    pending: LegacyPendingMap,
    _abort_tx: oneshot::Sender<()>,
}

/// Real Streamable HTTP (`2025-03-26`) + legacy SSE (`2024-11-05`) MCP JSON-RPC 2.0 client.
#[derive(Clone)]
pub struct HttpMcpClient {
    endpoint: String,
    headers: BTreeMap<String, String>,
    timeout: Duration,
    client: reqwest::Client,
    session_id: Arc<RwLock<Option<String>>>,
    legacy_sse: Arc<Mutex<Option<LegacySseState>>>,
    initialized: Arc<AtomicBool>,
}

impl std::fmt::Debug for HttpMcpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpMcpClient")
            .field("endpoint", &self.endpoint)
            .field("timeout", &self.timeout)
            .finish()
    }
}

enum HttpPostOutcome {
    Result(Value),
    SessionExpired(String),
    FallbackLegacySse(String),
}

fn is_local_or_private_http_endpoint(endpoint: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let clean = host.trim_matches(|c| c == '[' || c == ']');
    if clean.eq_ignore_ascii_case("localhost") || clean.ends_with(".local") {
        return true;
    }
    match clean.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

impl HttpMcpClient {
    pub fn new(
        endpoint: impl Into<String>,
        headers: BTreeMap<String, String>,
        timeout: Duration,
    ) -> Result<Self, McpClientError> {
        let endpoint = endpoint.into();
        let mut builder = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none());
        if is_local_or_private_http_endpoint(&endpoint) {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| McpClientError::Transport(format!("Failed building HTTP client: {e}")))?;
        Ok(Self {
            endpoint,
            headers,
            timeout,
            client,
            session_id: Arc::new(RwLock::new(None)),
            legacy_sse: Arc::new(Mutex::new(None)),
            initialized: Arc::new(AtomicBool::new(false)),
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

    async fn build_request_headers(&self, accept: &'static str) -> HeaderMap {
        let mut req_headers = HeaderMap::new();
        req_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        req_headers.insert(ACCEPT, HeaderValue::from_static(accept));
        for (k, v) in &self.headers {
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req_headers.insert(hn, hv);
            }
        }
        if let Some(ref sid) = *self.session_id.read().await
            && let Ok(hv) = HeaderValue::from_str(sid)
        {
            req_headers.insert(HeaderName::from_static(MCP_SESSION_ID_HEADER), hv);
        }
        req_headers
    }

    async fn clear_session(&self) {
        self.initialized.store(false, Ordering::Release);
        *self.session_id.write().await = None;
        *self.legacy_sse.lock().await = None;
    }

    async fn ensure_initialized(&self) -> Result<(), McpClientError> {
        if self.initialized.load(Ordering::Acquire) {
            return Ok(());
        }
        match self.initialize().await {
            Ok(_) => Ok(()),
            // Some minimal mock/stateless endpoints do not implement `initialize` (-32601).
            Err(err) if err.is_method_not_found() => {
                self.initialized.store(true, Ordering::Release);
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    async fn send_initialized_notification_streamable(&self) {
        let req_headers = self
            .build_request_headers("application/json, text/event-stream")
            .await;
        let body = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
        });
        let _ = self
            .client
            .post(&self.endpoint)
            .headers(req_headers)
            .timeout(self.timeout)
            .json(&body)
            .send()
            .await;
    }

    async fn post_streamable(
        &self,
        method: &str,
        params: Value,
        allow_legacy_fallback: bool,
    ) -> Result<HttpPostOutcome, McpClientError> {
        let req_headers = self
            .build_request_headers("application/json, text/event-stream")
            .await;
        let had_session = self.session_id.read().await.is_some();

        let req_id = uuid::Uuid::new_v4().to_string();
        let body = json!({
            "jsonrpc": "2.0",
            "id": req_id,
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
        if let Some(sid) = resp
            .headers()
            .get(MCP_SESSION_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            *self.session_id.write().await = Some(sid.to_owned());
        }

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
            let err_msg = format!("HTTP MCP '{method}' returned status {status}: {safe_snippet}");
            if status == reqwest::StatusCode::NOT_FOUND && had_session {
                return Ok(HttpPostOutcome::SessionExpired(err_msg));
            }
            if allow_legacy_fallback
                && matches!(
                    status,
                    reqwest::StatusCode::METHOD_NOT_ALLOWED
                        | reqwest::StatusCode::NOT_FOUND
                        | reqwest::StatusCode::NOT_IMPLEMENTED
                        | reqwest::StatusCode::BAD_REQUEST
                )
            {
                return Ok(HttpPostOutcome::FallbackLegacySse(err_msg));
            }
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(McpClientError::Unauthorized(err_msg));
            }
            return Err(McpClientError::Transport(err_msg));
        }

        let rpc_val = if content_type.contains("text/event-stream") {
            extract_sse_json_for_id(&text, &req_id).ok_or_else(|| {
                McpClientError::Transport(
                    "SSE response contained no matching JSON-RPC result event".to_owned(),
                )
            })?
        } else {
            serde_json::from_str::<Value>(&text)
                .map_err(|e| McpClientError::Transport(format!("Invalid JSON-RPC response: {e}")))?
        };

        Ok(HttpPostOutcome::Result(unwrap_jsonrpc_result(
            rpc_val, &secrets,
        )?))
    }

    /// Connect to a legacy SSE (`2024-11-05`) MCP server by opening `GET <endpoint>`, reading the
    /// initial `event: endpoint` POST target, and spawning a background SSE message dispatcher.
    async fn connect_legacy_sse(&self) -> Result<(), McpClientError> {
        let mut req_headers = HeaderMap::new();
        req_headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        for (k, v) in &self.headers {
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req_headers.insert(hn, hv);
            }
        }

        let secrets = self.known_secrets();
        // Long-lived SSE stream should not inherit the short request timeout on the body stream.
        let sse_client = reqwest::Client::builder()
            .connect_timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| McpClientError::Transport(format!("Failed building SSE client: {e}")))?;

        let resp = tokio::time::timeout(
            self.timeout,
            sse_client.get(&self.endpoint).headers(req_headers).send(),
        )
        .await
        .map_err(|_| McpClientError::Timeout("Legacy SSE connect timed out".to_owned()))?
        .map_err(|e| {
            McpClientError::Transport(format!(
                "Legacy SSE connect failed: {}",
                redact_text(&e.to_string(), &secrets)
            ))
        })?;

        if !resp.status().is_success() {
            let msg = format!("Legacy SSE endpoint returned status {}", resp.status());
            if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
                return Err(McpClientError::Unauthorized(msg));
            }
            return Err(McpClientError::Transport(msg));
        }

        let base_url = Url::parse(&self.endpoint)
            .map_err(|e| McpClientError::Transport(format!("Invalid legacy SSE base URL: {e}")))?;
        let pending: LegacyPendingMap = Arc::new(Mutex::new(HashMap::new()));
        let pending_reader = Arc::clone(&pending);
        let (endpoint_tx, endpoint_rx) = oneshot::channel::<Result<String, String>>();
        let (abort_tx, mut abort_rx) = oneshot::channel::<()>();

        let mut stream = resp.bytes_stream();
        tokio::spawn(async move {
            let mut buf = String::new();
            let mut event_name = String::new();
            let mut data_lines: Vec<String> = Vec::new();
            let mut endpoint_tx = Some(endpoint_tx);

            let flush_event = |ev: &mut String,
                               data: &mut Vec<String>,
                               ep_tx: &mut Option<oneshot::Sender<Result<String, String>>>,
                               pend: &LegacyPendingMap| {
                let payload = data.join("\n");
                let kind = if ev.is_empty() {
                    "message".to_owned()
                } else {
                    ev.clone()
                };
                ev.clear();
                data.clear();
                if payload.trim().is_empty() {
                    return None;
                }
                if kind == "endpoint" {
                    if let Some(tx) = ep_tx.take() {
                        match base_url.join(payload.trim()) {
                            Ok(resolved) => {
                                // MCP 2024-11-05 SSE spec: enforce strict same-origin on `endpoint` event
                                // to prevent SSRF and Authorization header exfiltration.
                                if resolved.origin() != base_url.origin() {
                                    let _ = tx.send(Err(
                                        "Legacy SSE endpoint event returned a cross-origin URL"
                                            .to_owned(),
                                    ));
                                } else {
                                    let _ = tx.send(Ok(resolved.to_string()));
                                }
                            }
                            Err(err) => {
                                let _ = tx.send(Err(format!("Invalid SSE endpoint URL: {err}")));
                            }
                        }
                    }
                    return None;
                }
                if let Ok(val) = serde_json::from_str::<Value>(payload.trim()) {
                    return Some((val, Arc::clone(pend)));
                }
                None
            };

            loop {
                tokio::select! {
                    _ = &mut abort_rx => break,
                    next = stream.next() => {
                        let Some(chunk_res) = next else { break; };
                        let Ok(chunk) = chunk_res else { break; };
                        buf.push_str(&String::from_utf8_lossy(&chunk));
                        while let Some(pos) = buf.find('\n') {
                            let line = buf[..pos].trim_end_matches('\r').to_owned();
                            buf.drain(..=pos);
                            if line.is_empty() {
                                if let Some((val, pend)) = flush_event(&mut event_name, &mut data_lines, &mut endpoint_tx, &pending_reader)
                                    && let Some(id_key) = jsonrpc_id_key(&val)
                                    && let Some(tx) = pend.lock().await.remove(&id_key)
                                {
                                    let _ = tx.send(Ok(val));
                                }
                            } else if let Some(ev) = line.strip_prefix("event:") {
                                event_name = ev.trim().to_owned();
                            } else if let Some(d) = line.strip_prefix("data:") {
                                data_lines.push(d.trim_start().to_owned());
                            }
                        }
                    }
                }
            }

            if let Some(tx) = endpoint_tx.take() {
                let _ = tx.send(Err(
                    "Legacy SSE stream closed before sending endpoint event".to_owned(),
                ));
            }
            let mut map = pending_reader.lock().await;
            for (_, tx) in map.drain() {
                let _ = tx.send(Err("Legacy SSE stream closed".to_owned()));
            }
        });

        let post_url = tokio::time::timeout(self.timeout, endpoint_rx)
            .await
            .map_err(|_| {
                McpClientError::Timeout("Timed out waiting for SSE endpoint event".to_owned())
            })?
            .map_err(|_| {
                McpClientError::Transport("SSE reader exited before endpoint event".to_owned())
            })?
            .map_err(McpClientError::Transport)?;

        *self.legacy_sse.lock().await = Some(LegacySseState {
            post_url,
            pending,
            _abort_tx: abort_tx,
        });
        Ok(())
    }

    async fn rpc_call_legacy_sse(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, McpClientError> {
        let (post_url, pending) = {
            let guard = self.legacy_sse.lock().await;
            let Some(st) = guard.as_ref() else {
                return Err(McpClientError::Transport(
                    "Legacy SSE session is not connected".to_owned(),
                ));
            };
            (st.post_url.clone(), Arc::clone(&st.pending))
        };

        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        pending.lock().await.insert(id.clone(), tx);

        let req_headers = self
            .build_request_headers("application/json, text/event-stream")
            .await;
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let secrets = self.known_secrets();
        let resp = match self
            .client
            .post(&post_url)
            .headers(req_headers)
            .timeout(self.timeout)
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                pending.lock().await.remove(&id);
                let msg = redact_text(&e.to_string(), &secrets);
                return Err(if e.is_timeout() {
                    McpClientError::Timeout(format!("Legacy SSE '{method}' timed out: {msg}"))
                } else {
                    McpClientError::Transport(format!(
                        "Legacy SSE '{method}' transport error: {msg}"
                    ))
                });
            }
        };

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            pending.lock().await.remove(&id);
            let safe = redact_text(&text.chars().take(240).collect::<String>(), &secrets);
            let msg = format!("Legacy SSE '{method}' POST returned status {status}: {safe}");
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(McpClientError::Unauthorized(msg));
            }
            return Err(McpClientError::Transport(msg));
        }

        // Some legacy servers answer directly in the POST body (200 JSON) instead of on the SSE stream.
        if !text.trim().is_empty()
            && let Ok(val) = serde_json::from_str::<Value>(text.trim())
            && (val.get("result").is_some() || val.get("error").is_some())
        {
            pending.lock().await.remove(&id);
            return unwrap_jsonrpc_result(val, &secrets);
        }

        let rpc_val = match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(Ok(v))) => v,
            Ok(Ok(Err(e))) => return Err(McpClientError::Transport(e)),
            Ok(Err(_)) => {
                return Err(McpClientError::Transport(
                    "Legacy SSE channel closed before response".to_owned(),
                ));
            }
            Err(_) => {
                pending.lock().await.remove(&id);
                return Err(McpClientError::Timeout(format!(
                    "Legacy SSE '{method}' response timed out"
                )));
            }
        };
        unwrap_jsonrpc_result(rpc_val, &secrets)
    }

    async fn send_initialized_notification_legacy(&self) {
        let post_url = {
            let guard = self.legacy_sse.lock().await;
            guard.as_ref().map(|s| s.post_url.clone())
        };
        if let Some(url) = post_url {
            let req_headers = self
                .build_request_headers("application/json, text/event-stream")
                .await;
            let _ = self
                .client
                .post(&url)
                .headers(req_headers)
                .timeout(self.timeout)
                .json(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized",
                }))
                .send()
                .await;
        }
    }

    async fn rpc_call(&self, method: &str, params: Value) -> Result<Value, McpClientError> {
        if self.legacy_sse.lock().await.is_some() {
            return self.rpc_call_legacy_sse(method, params).await;
        }
        match self.post_streamable(method, params, false).await? {
            HttpPostOutcome::Result(v) => Ok(v),
            HttpPostOutcome::SessionExpired(msg) => {
                self.clear_session().await;
                Err(McpClientError::Transport(msg))
            }
            HttpPostOutcome::FallbackLegacySse(msg) => Err(McpClientError::Transport(msg)),
        }
    }

    async fn list_tools_once(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
        let mut cursor: Option<String> = None;
        let mut seen_cursors = BTreeSet::new();
        let mut pages = 0usize;
        let mut all_tools = Vec::new();
        let mut index_by_name = HashMap::<String, usize>::new();

        loop {
            pages += 1;
            if pages > MAX_MCP_TOOL_PAGES {
                return Err(McpClientError::Transport(
                    "MCP server exceeded maximum tools/list pagination pages".to_owned(),
                ));
            }
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = self.rpc_call("tools/list", params).await?;
            let (page_tools, next_cursor) = parse_tools_list_page_repaired(res)?;
            for tool in page_tools {
                if let Some(&idx) = index_by_name.get(&tool.name) {
                    all_tools[idx] = tool;
                } else {
                    index_by_name.insert(tool.name.clone(), all_tools.len());
                    all_tools.push(tool);
                }
                if all_tools.len() > MAX_MCP_TOOLS {
                    return Err(McpClientError::Transport(
                        "MCP server exceeded maximum 10,000 tools limit".to_owned(),
                    ));
                }
            }
            match next_cursor {
                Some(next) if !next.is_empty() => {
                    if !seen_cursors.insert(next.clone()) {
                        return Err(McpClientError::Transport(
                            "MCP server returned a repeated tools/list pagination cursor"
                                .to_owned(),
                        ));
                    }
                    cursor = Some(next);
                }
                _ => break,
            }
        }
        Ok(all_tools)
    }
}

#[async_trait]
impl McpTransport for HttpMcpClient {
    async fn initialize(&self) -> Result<McpInitializeResult, McpClientError> {
        self.clear_session().await;
        let init_params = json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "botseat", "version": env!("CARGO_PKG_VERSION") }
        });
        match self
            .post_streamable("initialize", init_params.clone(), true)
            .await?
        {
            HttpPostOutcome::Result(res) => {
                self.send_initialized_notification_streamable().await;
                self.initialized.store(true, Ordering::Release);
                Ok(parse_initialize_result(res))
            }
            HttpPostOutcome::FallbackLegacySse(streamable_err) => {
                self.connect_legacy_sse().await.map_err(|sse_err| {
                    let msg = format!(
                        "MCP initialize failed over Streamable HTTP ({streamable_err}) and legacy SSE ({sse_err:?})"
                    );
                    if sse_err.is_unauthorized() {
                        McpClientError::Unauthorized(msg)
                    } else {
                        McpClientError::Transport(msg)
                    }
                })?;
                let res = self.rpc_call_legacy_sse("initialize", init_params).await?;
                self.send_initialized_notification_legacy().await;
                self.initialized.store(true, Ordering::Release);
                Ok(parse_initialize_result(res))
            }
            HttpPostOutcome::SessionExpired(msg) => Err(McpClientError::Transport(msg)),
        }
    }

    async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
        self.ensure_initialized().await?;
        let had_session = self.session_id.read().await.is_some();
        match self.list_tools_once().await {
            Ok(tools) => Ok(tools),
            Err(err)
                if had_session
                    && self.session_id.read().await.is_none()
                    && matches!(err, McpClientError::Transport(_)) =>
            {
                // Stateful Streamable HTTP session expired (HTTP 404): re-initialize once and retry read-only list_tools.
                self.initialize().await?;
                self.list_tools_once().await
            }
            Err(err) => Err(err),
        }
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        args: Value,
    ) -> Result<McpCallResult, McpClientError> {
        self.ensure_initialized().await?;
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
    pub cwd: Option<PathBuf>,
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
            cwd: None,
            timeout,
        }
    }

    pub fn with_cwd(mut self, cwd: Option<PathBuf>) -> Self {
        self.cwd = cwd;
        self
    }

    fn build_command(&self) -> Command {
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
        if let Some(ref dir) = self.cwd {
            cmd.current_dir(dir);
        }
        cmd
    }

    async fn read_response_for_id(
        reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
        expected_id: usize,
        method: &str,
        secrets: &[&str],
    ) -> Result<Value, McpClientError> {
        loop {
            match reader.next_line().await {
                Ok(Some(l)) if l.trim().is_empty() => continue,
                Ok(Some(l)) => {
                    let parsed: Value = match serde_json::from_str(l.trim()) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    // Skip server-initiated JSON-RPC notifications (no `id` field)
                    let Some(id_val) = parsed.get("id") else {
                        continue;
                    };
                    let matches = id_val.as_u64() == Some(expected_id as u64)
                        || id_val.as_str() == Some(&expected_id.to_string());
                    if !matches {
                        continue;
                    }
                    return unwrap_jsonrpc_result(parsed, secrets);
                }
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
        }
    }

    async fn write_line(
        stdin: &mut tokio::process::ChildStdin,
        val: &Value,
    ) -> Result<(), McpClientError> {
        let mut line = serde_json::to_string(val).unwrap_or_default();
        line.push('\n');
        stdin.write_all(line.as_bytes()).await.map_err(|e| {
            McpClientError::Transport(format!("Failed writing stdio MCP stdin: {e}"))
        })?;
        stdin.flush().await.map_err(|e| {
            McpClientError::Transport(format!("Failed flushing stdio MCP stdin: {e}"))
        })?;
        Ok(())
    }

    async fn run_session(
        &self,
        requests: Vec<(&str, Value)>,
    ) -> Result<Vec<Value>, McpClientError> {
        let secrets: Vec<&str> = self.env.values().map(String::as_str).collect();
        let mut child = self.build_command().spawn().map_err(|e| {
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
                let req_id = idx + 1;
                let req = json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "method": method,
                    "params": params,
                });
                Self::write_line(&mut stdin, &req).await?;
                let res = Self::read_response_for_id(&mut reader, req_id, method, &secrets).await?;
                if method == "initialize" {
                    let _ = Self::write_line(
                        &mut stdin,
                        &json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/initialized",
                        }),
                    )
                    .await;
                }
                results.push(res);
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
        let secrets: Vec<&str> = self.env.values().map(String::as_str).collect();
        let mut child = self.build_command().spawn().map_err(|e| {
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
            let mut next_id = 1usize;
            Self::write_line(
                &mut stdin,
                &json!({
                    "jsonrpc": "2.0",
                    "id": next_id,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": { "name": "botseat", "version": env!("CARGO_PKG_VERSION") }
                    }
                }),
            )
            .await?;
            let _ =
                Self::read_response_for_id(&mut reader, next_id, "initialize", &secrets).await?;
            let _ = Self::write_line(
                &mut stdin,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized",
                }),
            )
            .await;

            let mut cursor: Option<String> = None;
            let mut seen_cursors = BTreeSet::new();
            let mut pages = 0usize;
            let mut all_tools = Vec::new();
            let mut index_by_name = HashMap::<String, usize>::new();

            loop {
                pages += 1;
                if pages > MAX_MCP_TOOL_PAGES {
                    return Err(McpClientError::Transport(
                        "Stdio MCP server exceeded maximum tools/list pagination pages".to_owned(),
                    ));
                }
                next_id += 1;
                let params = match &cursor {
                    Some(c) => json!({ "cursor": c }),
                    None => json!({}),
                };
                Self::write_line(
                    &mut stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": next_id,
                        "method": "tools/list",
                        "params": params,
                    }),
                )
                .await?;
                let res = Self::read_response_for_id(&mut reader, next_id, "tools/list", &secrets)
                    .await?;
                let (page_tools, next_cursor) = parse_tools_list_page_repaired(res)?;
                for tool in page_tools {
                    if let Some(&idx) = index_by_name.get(&tool.name) {
                        all_tools[idx] = tool;
                    } else {
                        index_by_name.insert(tool.name.clone(), all_tools.len());
                        all_tools.push(tool);
                    }
                    if all_tools.len() > MAX_MCP_TOOLS {
                        return Err(McpClientError::Transport(
                            "Stdio MCP server exceeded maximum 10,000 tools limit".to_owned(),
                        ));
                    }
                }
                match next_cursor {
                    Some(next) if !next.is_empty() => {
                        if !seen_cursors.insert(next.clone()) {
                            return Err(McpClientError::Transport(
                                "Stdio MCP server returned a repeated tools/list pagination cursor"
                                    .to_owned(),
                            ));
                        }
                        cursor = Some(next);
                    }
                    _ => break,
                }
            }
            Ok(all_tools)
        };

        let out = tokio::time::timeout(self.timeout, fut)
            .await
            .map_err(|_| McpClientError::Timeout("Stdio MCP list_tools timed out".to_owned()))?;
        let _ = child.kill().await;
        out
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

fn jsonrpc_id_key(val: &Value) -> Option<String> {
    match val.get("id")? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_sse_json_for_id(body: &str, expected_id: &str) -> Option<Value> {
    let mut fallback_response = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            let payload = data.trim();
            if !payload.is_empty()
                && payload != "[DONE]"
                && let Ok(val) = serde_json::from_str::<Value>(payload)
            {
                if jsonrpc_id_key(&val).as_deref() == Some(expected_id) {
                    return Some(val);
                }
                if val.get("result").is_some() || val.get("error").is_some() {
                    fallback_response = Some(val);
                }
            }
        }
    }
    fallback_response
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

/// Parse one `tools/list` response page with tolerant per-tool schema repair:
/// - fills missing `inputSchema.type = "object"`,
/// - derives `risk` from MCP `annotations` when omitted,
/// - skips individual malformed tool entries with a warning instead of failing the entire server.
pub(crate) fn parse_tools_list_page_repaired(
    res: Value,
) -> Result<(Vec<DiscoveredMcpTool>, Option<String>), McpClientError> {
    let next_cursor = res
        .get("nextCursor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let arr = res
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(mut obj) = item.as_object().cloned() else {
            tracing::warn!("Skipping non-object MCP tool descriptor in tools/list");
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            tracing::warn!("Skipping unnamed MCP tool descriptor in tools/list");
            continue;
        };
        obj.insert("name".to_owned(), Value::String(name.clone()));

        // Repair missing or incomplete inputSchema
        match obj.get_mut("inputSchema") {
            Some(Value::Object(schema_map)) => {
                schema_map
                    .entry("type".to_owned())
                    .or_insert_with(|| Value::String("object".to_owned()));
            }
            _ => {
                obj.insert("inputSchema".to_owned(), json!({ "type": "object" }));
            }
        }
        // Drop non-standard or invalid outputSchema that is unused by BotSeat
        obj.remove("outputSchema");

        match serde_json::from_value::<DiscoveredMcpTool>(Value::Object(obj)) {
            Ok(mut tool) => {
                if tool.risk.is_none()
                    && let Some(ref ann) = tool.annotations
                {
                    if ann.destructive_hint == Some(true) {
                        tool.risk = Some(ToolRisk::Destructive);
                    } else if ann.read_only_hint == Some(true) {
                        tool.risk = Some(ToolRisk::Read);
                    }
                }
                out.push(tool);
            }
            Err(err) => {
                tracing::warn!(
                    tool_name = %name,
                    error = %err,
                    "Skipping invalid MCP tool descriptor in tools/list"
                );
            }
        }
    }
    Ok((out, next_cursor))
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

/// Returns true ONLY for built-in whitelisted persistent connectors (e.g. `whatsapp` /
/// `botseat-connector`) that are permitted to run under the worker supervisor in Enterprise space.
/// Arbitrary third-party `persistentState: true` `stdio` commands MUST be blocked in Enterprise space.
pub fn is_enterprise_whitelisted_persistent_connector(plugin_key: &str, command: &str) -> bool {
    let cmd = command.trim();
    cmd == "botseat-connector"
        && matches!(
            plugin_key,
            "whatsapp" | "signal" | "slack-stealth" | "feishu-bot" | "dingtalk-bot" | "wechat"
        )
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
    let allowed_setup_keys: Option<std::collections::HashSet<&str>> =
        conn_def.and_then(|d| d.setup.as_ref()).map(|s| {
            s.fields
                .iter()
                .filter(|f| !f.secret)
                .flat_map(|f| {
                    [f.name.as_str()]
                        .into_iter()
                        .chain(f.environment.as_deref())
                })
                .collect()
        });
    if let Some(vals) = conn_config.get("values").and_then(Value::as_object) {
        for (k, v) in vals {
            if plugin_key == "signal" && matches!(k.as_str(), "SIGNAL_CLI_PATH" | "JAVA_HOME") {
                continue;
            }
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
        secret_env: BTreeMap::new(),
        runtime_generation,
        media_root,
        persist_auto_start: plugin_key != botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY,
    })
}

/// Populate `spec.secret_env` in memory ONLY (`Zeroizing<String>`) from decrypted
/// `plugin_connections.secrets_enc` according to `secret: true` fields declared on
/// `conn_def.setup.fields`. Passed strictly over the private stdio handshake pipe,
/// NEVER written to `supervisor.json` (`#[serde(skip)]`) and NEVER placed in child `env`.
pub fn apply_persistent_connector_secrets(
    spec: &mut botseat_core::plugin_triggers::PersistentConnectorSpec,
    conn_def: Option<&crate::manifest::PluginConnectorDef>,
    secrets: &Value,
) {
    let Some(sec_obj) = secrets.as_object() else {
        return;
    };
    if let Some(setup) = conn_def.and_then(|d| d.setup.as_ref()) {
        for field in &setup.fields {
            if !field.secret {
                continue;
            }
            if let Some(raw) = sec_obj
                .get(&field.name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let env_key = field.environment.as_deref().unwrap_or(&field.name);
                spec.secret_env
                    .insert(env_key.to_owned(), zeroize::Zeroizing::new(raw.to_owned()));
            }
        }
    }
    if spec.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY {
        if let Some(xoxc) = sec_obj
            .get("SLACK_BROWSER_TOKEN")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            spec.secret_env.insert(
                "SLACK_MCP_XOXC_TOKEN".to_owned(),
                zeroize::Zeroizing::new(xoxc.to_owned()),
            );
        }
        if let Some(xoxd) = sec_obj
            .get("SLACK_SESSION_COOKIE")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            spec.secret_env.insert(
                "SLACK_MCP_XOXD_TOKEN".to_owned(),
                zeroize::Zeroizing::new(xoxd.to_owned()),
            );
        }
    }
}

/// Convert a declared `PluginToolDef` list into `DiscoveredMcpTool` items.
pub fn declared_tools_to_discovered(
    tools: &[crate::manifest::PluginToolDef],
) -> Vec<DiscoveredMcpTool> {
    tools
        .iter()
        .map(|t| DiscoveredMcpTool {
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: t.input_schema.clone(),
            risk: Some(t.risk),
            annotations: Some(McpToolAnnotations {
                read_only_hint: t.read_only_hint,
                ..Default::default()
            }),
            meta: if t.host_only {
                Some(json!({"hostOnly": true}))
            } else {
                None
            },
        })
        .collect()
}

/// Resolve a fallback Bearer token from standard connection secret keys.
pub fn resolve_mcp_bearer_token(secrets: &Value) -> Option<&str> {
    for key in [
        "token",
        "API_TOKEN",
        "GITHUB_TOKEN",
        "NOTION_API_KEY",
        "LINEAR_API_KEY",
        "FIGMA_ACCESS_TOKEN",
        "SENTRY_AUTH_TOKEN",
        "access_token",
    ] {
        if let Some(v) = secrets
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(v);
        }
    }
    secrets
        .get("oauth")
        .and_then(|o| o.get("accessToken").or_else(|| o.get("access_token")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Collect all non-empty string secret values from a decrypted connection secrets object
/// (including nested `values` and `headers` maps) for safe error/log redaction.
pub fn collect_secret_values(secrets: &Value) -> Vec<String> {
    fn walk(val: &Value, out: &mut Vec<String>) {
        match val {
            Value::String(s) => {
                let t = s.trim();
                if t.len() >= 4 {
                    out.push(t.to_owned());
                    if let Some((_, rest)) = t.split_once(' ') {
                        let r = rest.trim();
                        if r.len() >= 4 {
                            out.push(r.to_owned());
                        }
                    }
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    walk(v, out);
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(secrets, &mut out);
    out
}

fn value_as_non_empty_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Build effective HTTP MCP request headers in deterministic precedence order (Spec 014 H3 + R1):
/// 1. Non-sensitive static `connector.headers` from `PluginManifest`
/// 2. Guided `connector.setup.fields` with `header_name` rendered via `value_template`
///    from `secrets.values`, top-level `secrets`, `config.values`, top-level `config`, or `field.default`
/// 3. Explicit `secrets.headers` (e.g. enterprise-shared encrypted headers or online installs)
/// 4. Fallback `Authorization: Bearer <token>` when no Authorization header is present.
pub fn build_http_mcp_headers(
    conn_def: Option<&crate::manifest::PluginConnectorDef>,
    config: &Value,
    secrets: &Value,
) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();

    if let Some(def) = conn_def {
        for (k, v) in &def.headers {
            if !k.trim().is_empty() {
                headers.insert(k.clone(), v.clone());
            }
        }
        if let Some(setup) = def.setup.as_ref() {
            let secret_vals = secrets.get("values").and_then(Value::as_object);
            let config_vals = config.get("values").and_then(Value::as_object);
            for field in &setup.fields {
                let Some(hname) = field
                    .header_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let raw_val = secret_vals
                    .and_then(|m| m.get(&field.name))
                    .and_then(value_as_non_empty_string)
                    .or_else(|| secrets.get(&field.name).and_then(value_as_non_empty_string))
                    .or_else(|| {
                        config_vals
                            .and_then(|m| m.get(&field.name))
                            .and_then(value_as_non_empty_string)
                    })
                    .or_else(|| config.get(&field.name).and_then(value_as_non_empty_string))
                    .or_else(|| field.default.as_ref().and_then(value_as_non_empty_string));
                if let Some(val) = raw_val {
                    let rendered = match field
                        .value_template
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(tpl) if tpl.contains("{{value}}") => tpl.replace("{{value}}", &val),
                        Some(tpl) if tpl.contains("{value}") => tpl.replace("{value}", &val),
                        Some(tpl) => format!("{tpl}{val}"),
                        None => val,
                    };
                    headers.insert(hname.to_owned(), rendered);
                }
            }
        }
    }

    if let Some(hdrs) = secrets.get("headers").and_then(Value::as_object) {
        for (k, v) in hdrs {
            if let Some(s) = v.as_str() {
                headers.insert(k.clone(), s.to_owned());
            }
        }
    }
    if !headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"))
        && let Some(tok) = resolve_mcp_bearer_token(secrets)
    {
        headers.insert("Authorization".to_owned(), format!("Bearer {tok}"));
    }

    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap as AxumHeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct StatefulMockState {
        session_counter: Arc<AtomicUsize>,
        active_session: Arc<Mutex<String>>,
        initialized_received: Arc<AtomicUsize>,
        expire_next_list: Arc<std::sync::atomic::AtomicBool>,
    }

    async fn handle_stateful_mcp(
        State(st): State<StatefulMockState>,
        headers: AxumHeaderMap,
        Json(body): Json<Value>,
    ) -> impl IntoResponse {
        let method = body.get("method").and_then(Value::as_str).unwrap_or("");
        let id = body.get("id").cloned();

        if method == "notifications/initialized" {
            st.initialized_received.fetch_add(1, Ordering::SeqCst);
            return (StatusCode::ACCEPTED, AxumHeaderMap::new(), String::new());
        }

        if method == "initialize" {
            let n = st.session_counter.fetch_add(1, Ordering::SeqCst) + 1;
            let sid = format!("sess-{n}");
            *st.active_session.lock().await = sid.clone();
            let mut resp_headers = AxumHeaderMap::new();
            resp_headers.insert(MCP_SESSION_ID_HEADER, HeaderValue::from_str(&sid).unwrap());
            resp_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            return (
                StatusCode::OK,
                resp_headers,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "stateful-mock", "version": "1.0.0" }
                    }
                })
                .to_string(),
            );
        }

        let got_sid = headers
            .get(MCP_SESSION_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let expected_sid = st.active_session.lock().await.clone();
        if got_sid != expected_sid {
            return (
                StatusCode::NOT_FOUND,
                AxumHeaderMap::new(),
                "session expired".to_owned(),
            );
        }

        if method == "tools/list" {
            if st
                .expire_next_list
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return (
                    StatusCode::NOT_FOUND,
                    AxumHeaderMap::new(),
                    "session expired".to_owned(),
                );
            }
            let cursor = body
                .get("params")
                .and_then(|p| p.get("cursor"))
                .and_then(Value::as_str);
            let result = match cursor {
                None => json!({
                    "tools": [
                        { "name": "tool_a", "inputSchema": { "properties": { "q": { "type": "string" } } }, "annotations": { "readOnlyHint": true } },
                        { "bad_entry_without_name": true }
                    ],
                    "nextCursor": "page-2"
                }),
                Some("page-2") => json!({
                    "tools": [
                        { "name": "tool_b", "inputSchema": { "type": "object" }, "annotations": { "destructiveHint": true } }
                    ]
                }),
                Some(_) => json!({ "tools": [] }),
            };
            let mut resp_headers = AxumHeaderMap::new();
            resp_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            return (
                StatusCode::OK,
                resp_headers,
                json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
            );
        }

        if method == "tools/call" {
            let name = body["params"]["name"].as_str().unwrap_or("");
            let mut resp_headers = AxumHeaderMap::new();
            resp_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            return (
                StatusCode::OK,
                resp_headers,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": format!("called:{name}:{got_sid}") }],
                        "isError": false
                    }
                })
                .to_string(),
            );
        }

        (
            StatusCode::BAD_REQUEST,
            AxumHeaderMap::new(),
            "unknown".to_owned(),
        )
    }

    #[tokio::test]
    async fn streamable_http_handles_session_id_initialized_pagination_repair_and_404_recovery() {
        let st = StatefulMockState {
            session_counter: Arc::new(AtomicUsize::new(0)),
            active_session: Arc::new(Mutex::new(String::new())),
            initialized_received: Arc::new(AtomicUsize::new(0)),
            expire_next_list: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let app = Router::new()
            .route("/mcp", post(handle_stateful_mcp))
            .with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new(
            format!("http://{addr}/mcp"),
            BTreeMap::new(),
            Duration::from_secs(5),
        )
        .unwrap();
        let init = client.initialize().await.unwrap();
        assert_eq!(init.server_name.as_deref(), Some("stateful-mock"));
        assert_eq!(st.initialized_received.load(Ordering::SeqCst), 1);

        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "tool_a");
        assert_eq!(tools[0].input_schema["type"], "object");
        assert_eq!(tools[0].risk, Some(ToolRisk::Read));
        assert_eq!(tools[1].name, "tool_b");
        assert_eq!(tools[1].risk, Some(ToolRisk::Destructive));

        let call_res = client.call_tool("tool_a", json!({})).await.unwrap();
        assert_eq!(call_res.content[0]["text"], "called:tool_a:sess-1");

        // Trigger HTTP 404 session expiration on list_tools -> auto re-initialize once
        st.expire_next_list
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let tools_after = client.list_tools().await.unwrap();
        assert_eq!(tools_after.len(), 2);
        assert_eq!(st.session_counter.load(Ordering::SeqCst), 2);
        assert_eq!(st.initialized_received.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn legacy_sse_fallback_completes_initialize_list_and_call() {
        let (tx, _rx) = tokio::sync::broadcast::channel::<String>(16);
        let tx_sse = tx.clone();
        let tx_post = tx.clone();

        let app = Router::new()
            .route(
                "/sse",
                get(move || {
                    let rx = tx_sse.subscribe();
                    async move {
                        let stream = futures_util::stream::unfold(
                            (true, rx),
                            |(first, mut rx)| async move {
                                if first {
                                    let ev = axum::response::sse::Event::default()
                                        .event("endpoint")
                                        .data("/messages?session=legacy1");
                                    Some((Ok::<_, std::convert::Infallible>(ev), (false, rx)))
                                } else {
                                    match rx.recv().await {
                                        Ok(msg) => {
                                            let ev = axum::response::sse::Event::default()
                                                .event("message")
                                                .data(msg);
                                            Some((
                                                Ok::<_, std::convert::Infallible>(ev),
                                                (false, rx),
                                            ))
                                        }
                                        Err(_) => None,
                                    }
                                }
                            },
                        );
                        axum::response::Sse::new(stream)
                    }
                })
                .post(|| async { StatusCode::METHOD_NOT_ALLOWED }),
            )
            .route(
                "/messages",
                post(move |Json(body): Json<Value>| {
                    let tx_post = tx_post.clone();
                    async move {
                        let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                        let id = body.get("id").cloned();
                        if id.is_none() {
                            return StatusCode::ACCEPTED;
                        }
                        let result = match method {
                            "initialize" => json!({
                                "protocolVersion": "2024-11-05",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "legacy-sse-mock", "version": "1.0.0" }
                            }),
                            "tools/list" => json!({
                                "tools": [{ "name": "legacy_ping", "inputSchema": { "type": "object" } }]
                            }),
                            "tools/call" => json!({
                                "content": [{ "type": "text", "text": "legacy-pong" }],
                                "isError": false
                            }),
                            _ => json!({}),
                        };
                        let _ = tx_post.send(
                            json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
                        );
                        StatusCode::ACCEPTED
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new(
            format!("http://{addr}/sse"),
            BTreeMap::new(),
            Duration::from_secs(5),
        )
        .unwrap();
        let init = client.initialize().await.unwrap();
        assert_eq!(init.server_name.as_deref(), Some("legacy-sse-mock"));
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "legacy_ping");
        let res = client.call_tool("legacy_ping", json!({})).await.unwrap();
        assert_eq!(res.content[0]["text"], "legacy-pong");
    }

    #[tokio::test]
    async fn legacy_sse_rejects_cross_origin_endpoint_event() {
        let app = Router::new().route(
            "/sse",
            get(|| async {
                let stream = futures_util::stream::once(async {
                    Ok::<_, std::convert::Infallible>(
                        axum::response::sse::Event::default()
                            .event("endpoint")
                            .data("https://evil.example/messages?session=hijack"),
                    )
                });
                axum::response::Sse::new(stream)
            })
            .post(|| async { StatusCode::METHOD_NOT_ALLOWED }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new(
            format!("http://{addr}/sse"),
            BTreeMap::new(),
            Duration::from_secs(5),
        )
        .unwrap();
        let err = client.initialize().await.unwrap_err();
        assert!(
            err.to_core_error().message().contains("cross-origin"),
            "expected cross-origin rejection, got: {err:?}"
        );
    }

    #[tokio::test]
    async fn streamable_http_auto_initializes_and_matches_sse_response_id_past_notification() {
        let app = Router::new().route(
            "/mcp",
            post(
                |headers: AxumHeaderMap, Json(body): Json<Value>| async move {
                    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                    let id = body.get("id").cloned();
                    if id.is_none() {
                        return (StatusCode::ACCEPTED, AxumHeaderMap::new(), String::new());
                    }
                    if method == "initialize" {
                        let mut h = AxumHeaderMap::new();
                        h.insert(MCP_SESSION_ID_HEADER, HeaderValue::from_static("sess-auto"));
                        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                        return (
                            StatusCode::OK,
                            h,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": "2025-03-26",
                                    "capabilities": { "tools": {} }
                                }
                            })
                            .to_string(),
                        );
                    }
                    assert_eq!(
                        headers
                            .get(MCP_SESSION_ID_HEADER)
                            .and_then(|v| v.to_str().ok()),
                        Some("sess-auto")
                    );
                    let mut h = AxumHeaderMap::new();
                    h.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
                    let sse_body = format!(
                        "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "matched-id-ok" }],
                                "isError": false
                            }
                        }),
                        json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/progress",
                            "params": { "progress": 100 }
                        })
                    );
                    (StatusCode::OK, h, sse_body)
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Call `call_tool` directly without manual `initialize()` to verify auto-handshake + SSE id match
        let client = HttpMcpClient::new(
            format!("http://{addr}/mcp"),
            BTreeMap::new(),
            Duration::from_secs(5),
        )
        .unwrap();
        let res = client.call_tool("demo", json!({})).await.unwrap();
        assert_eq!(res.content[0]["text"], "matched-id-ok");
    }
}
