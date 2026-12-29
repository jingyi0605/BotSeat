//! `PiBridgeGateway` Unix-socket client for Plan B1 (`services/pi-model-bridge`).
//!
//! Hard invariants:
//! - In enterprise spaces (`is_enterprise == true`), unconditionally refuses without ever
//!   spawning or connecting to `pi-model-bridge` (0 processes, 0 memory).
//! - Unidirectional HTTP/1.1 + NDJSON protocol over a local Unix Domain Socket.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use botseat_core::inference::{
    InferenceApiFormat, ModelErrorCategory, classify_model_error, provider_template_id,
    sanitize_error_message,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::gateway::{
    DiscoveredModel, GatewayError, InferenceEventStream, InferenceRequest, InferenceStreamEvent,
    ModelStreamGateway, ProviderAuthMaterial, UsageMetrics,
};

/// Opaque RAII lease handle held across a bridge request to prevent idle reaping.
pub trait BridgeLeaseHandle: Send + Sync {
    fn socket_path(&self) -> &Path;
}

/// Optional lazy-start lease acquirer (wired to `botseat-daemon`'s `PiModelBridgeSupervisor`).
#[async_trait]
pub trait PiBridgeLeaseProvider: Send + Sync {
    async fn acquire_lease(&self) -> Result<Box<dyn BridgeLeaseHandle>, String>;
}

/// Client invoking the local `pi-model-bridge` Unix socket sidecar.
#[derive(Clone)]
pub struct PiBridgeGateway {
    socket_path: PathBuf,
    is_enterprise: bool,
    lease_provider: Option<Arc<dyn PiBridgeLeaseProvider>>,
}

impl PiBridgeGateway {
    pub fn new(socket_path: PathBuf, is_enterprise: bool) -> Self {
        Self {
            socket_path,
            is_enterprise,
            lease_provider: None,
        }
    }

    pub fn with_lease_provider(mut self, provider: Arc<dyn PiBridgeLeaseProvider>) -> Self {
        self.lease_provider = Some(provider);
        self
    }

    pub fn is_enterprise(&self) -> bool {
        self.is_enterprise
    }

    async fn resolve_socket_and_lease(
        &self,
    ) -> Result<(PathBuf, Option<Box<dyn BridgeLeaseHandle>>), GatewayError> {
        if self.is_enterprise {
            return Err(GatewayError::simple(
                ModelErrorCategory::CapabilityDisabled,
                "pi-model-bridge is strictly forbidden in enterprise space (0 processes, 0 memory)",
            ));
        }
        if let Some(provider) = &self.lease_provider {
            let lease = provider.acquire_lease().await.map_err(|e| {
                GatewayError::simple(
                    ModelErrorCategory::TransientNetwork,
                    format!("Failed to acquire pi-model-bridge lease: {e}"),
                )
            })?;
            let path = lease.socket_path().to_path_buf();
            Ok((path, Some(lease)))
        } else {
            Ok((self.socket_path.clone(), None))
        }
    }

    /// Call `GET /health` on the Unix socket bridge.
    pub async fn health_check(&self) -> Result<Value, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let (status, body) = unix_http_request(&sock, "GET", "/health", None).await?;
        if status != 200 {
            return Err(GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("pi-model-bridge health returned HTTP {status}"),
            ));
        }
        serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid health JSON from pi-model-bridge: {e}"),
            )
        })
    }

    /// Call `POST /v1/oauth/exchange` on the Unix socket bridge.
    pub async fn oauth_exchange(&self, payload: &Value) -> Result<Value, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let body_bytes = serde_json::to_vec(payload).map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        let (status, body) =
            unix_http_request(&sock, "POST", "/v1/oauth/exchange", Some(&body_bytes)).await?;
        if status >= 400 {
            let txt = String::from_utf8_lossy(&body);
            return Err(GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                format!("pi-model-bridge oauth/exchange failed (HTTP {status}): {txt}"),
            ));
        }
        serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid oauth/exchange JSON: {e}"),
            )
        })
    }

    /// Call `POST /v1/oauth/refresh` on the Unix socket bridge.
    pub async fn oauth_refresh(&self, payload: &Value) -> Result<Value, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let body_bytes = serde_json::to_vec(payload).map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        let (status, body) =
            unix_http_request(&sock, "POST", "/v1/oauth/refresh", Some(&body_bytes)).await?;
        if status >= 400 {
            let txt = String::from_utf8_lossy(&body);
            return Err(GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                format!("pi-model-bridge oauth/refresh failed (HTTP {status}): {txt}"),
            ));
        }
        serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid oauth/refresh JSON: {e}"),
            )
        })
    }

    /// Start a native Pi OAuth login session (`POST /v1/oauth/sessions`), returning the initial
    /// session payload alongside the held bridge lease so the idle reaper cannot terminate the
    /// bridge while the user completes browser authentication.
    pub async fn oauth_session_start(
        &self,
        provider_id: &str,
    ) -> Result<(Value, Option<Box<dyn BridgeLeaseHandle>>), GatewayError> {
        let (sock, lease) = self.resolve_socket_and_lease().await?;
        let body_bytes = serde_json::to_vec(&json!({
            "providerId": provider_template_id(provider_id),
        }))
        .map_err(|e| GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string()))?;
        let (status, body) =
            unix_http_request(&sock, "POST", "/v1/oauth/sessions", Some(&body_bytes)).await?;
        if status >= 400 {
            let txt = String::from_utf8_lossy(&body);
            return Err(GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                format!("pi-model-bridge oauth/sessions start failed (HTTP {status}): {txt}"),
            ));
        }
        let val = serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid oauth/sessions start JSON: {e}"),
            )
        })?;
        Ok((val, lease))
    }

    /// Poll a native Pi OAuth login session (`GET /v1/oauth/sessions/:sid`).
    pub async fn oauth_session_get(&self, bridge_sid: &str) -> Result<Value, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let path = format!("/v1/oauth/sessions/{bridge_sid}");
        let (status, body) = unix_http_request(&sock, "GET", &path, None).await?;
        if status >= 400 {
            let txt = String::from_utf8_lossy(&body);
            return Err(GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                format!("pi-model-bridge oauth/sessions get failed (HTTP {status}): {txt}"),
            ));
        }
        serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid oauth/sessions get JSON: {e}"),
            )
        })
    }

    /// Submit a manual callback URL / response to a native Pi OAuth login session
    /// (`POST /v1/oauth/sessions/:sid/respond`).
    pub async fn oauth_session_respond(
        &self,
        bridge_sid: &str,
        value: &str,
    ) -> Result<Value, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let path = format!("/v1/oauth/sessions/{bridge_sid}/respond");
        let body_bytes = serde_json::to_vec(&json!({ "value": value })).map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        let (status, body) = unix_http_request(&sock, "POST", &path, Some(&body_bytes)).await?;
        if status >= 400 {
            let txt = String::from_utf8_lossy(&body);
            return Err(GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                format!("pi-model-bridge oauth/sessions respond failed (HTTP {status}): {txt}"),
            ));
        }
        serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid oauth/sessions respond JSON: {e}"),
            )
        })
    }

    /// Cancel a native Pi OAuth login session (`DELETE /v1/oauth/sessions/:sid`).
    pub async fn oauth_session_cancel(&self, bridge_sid: &str) -> Result<Value, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let path = format!("/v1/oauth/sessions/{bridge_sid}");
        let (status, body) = unix_http_request(&sock, "DELETE", &path, None).await?;
        if status >= 400 {
            let txt = String::from_utf8_lossy(&body);
            return Err(GatewayError::simple(
                ModelErrorCategory::AuthInvalid,
                format!("pi-model-bridge oauth/sessions cancel failed (HTTP {status}): {txt}"),
            ));
        }
        serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid oauth/sessions cancel JSON: {e}"),
            )
        })
    }

    /// Call `POST /v1/oauth/start` on the Unix socket bridge.
    pub async fn oauth_start_metadata(
        &self,
        provider_id: &str,
        redirect_uri: Option<&str>,
        state: Option<&str>,
    ) -> Result<Value, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let payload = serde_json::to_vec(&json!({
            "providerId": provider_template_id(provider_id),
            "redirectUri": redirect_uri,
            "state": state,
        }))
        .map_err(|e| GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string()))?;
        let (status, body) =
            unix_http_request(&sock, "POST", "/v1/oauth/start", Some(&payload)).await?;
        if status >= 400 {
            return Err(GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("pi-model-bridge oauth/start failed with HTTP {status}"),
            ));
        }
        serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("Invalid oauth/start JSON: {e}"),
            )
        })
    }
}

#[async_trait]
impl ModelStreamGateway for PiBridgeGateway {
    async fn stream_turn(
        &self,
        req: InferenceRequest,
    ) -> Result<InferenceEventStream, GatewayError> {
        let (sock, lease) = self.resolve_socket_and_lease().await?;

        let payload = json!({
            "providerId": provider_template_id(&req.provider_id),
            "apiFormat": req.api_format.as_str(),
            "baseUrl": req.base_url,
            "modelId": req.model_id,
            "apiKey": req.auth.api_key,
            "oauthAccessToken": req.auth.oauth_access_token,
            "chatgptAccountId": req.auth.chatgpt_account_id,
            "reasoning": req.reasoning.map(|r| r.as_str()),
            "maxTokens": req.max_tokens,
            "messages": req.messages,
            "tools": req.tools,
            "extraHeaders": req.extra_headers,
        });
        let body_bytes = serde_json::to_vec(&payload).map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;

        #[cfg(unix)]
        {
            let mut stream = tokio::net::UnixStream::connect(&sock).await.map_err(|e| {
                GatewayError::simple(
                    ModelErrorCategory::TransientNetwork,
                    format!(
                        "Failed to connect to pi-model-bridge socket '{}': {e}",
                        sock.display()
                    ),
                )
            })?;

            let req_head = format!(
                "POST /v1/stream HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body_bytes.len()
            );
            stream.write_all(req_head.as_bytes()).await.map_err(|e| {
                GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
            })?;
            stream.write_all(&body_bytes).await.map_err(|e| {
                GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
            })?;
            stream.flush().await.map_err(|e| {
                GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
            })?;

            let mut reader = BufReader::new(stream);
            let (status, is_chunked) = read_http_response_head(&mut reader).await?;

            if status >= 400 {
                let err_body = read_http_body(&mut reader, is_chunked)
                    .await
                    .unwrap_or_default();
                let err_str = String::from_utf8_lossy(&err_body);
                let cls = classify_model_error(Some(status), None, &err_str, None);
                return Err(GatewayError::from_classification(
                    cls,
                    sanitize_error_message(&err_str, &[]),
                ));
            }

            let fallback = req.fallback_record.clone();
            let (tx, rx) = mpsc::channel::<Result<InferenceStreamEvent, GatewayError>>(64);
            tokio::spawn(async move {
                // Keep lease alive for the duration of the stream
                let _held_lease = lease;
                let mut emitted_done = false;
                let mut pending = String::new();
                loop {
                    let read_res = if is_chunked {
                        read_chunked_piece(&mut reader, &mut pending).await
                    } else {
                        let mut line_buf = String::new();
                        match reader.read_line(&mut line_buf).await {
                            Ok(0) => Ok(0),
                            Ok(n) => {
                                pending.push_str(&line_buf);
                                Ok(n)
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    };
                    let eof = match read_res {
                        Ok(0) => true,
                        Ok(_) => false,
                        Err(e) => {
                            let _ = tx
                                .send(Err(GatewayError::simple(
                                    ModelErrorCategory::TransientNetwork,
                                    e,
                                )))
                                .await;
                            return;
                        }
                    };

                    while let Some(nl) = pending.find('\n') {
                        let line = pending[..nl].trim().to_owned();
                        pending.drain(..=nl);
                        if line.is_empty() {
                            continue;
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(&line)
                            && let Some(ev) = parse_bridge_event(&val, &fallback)
                        {
                            match ev {
                                Ok(event) => {
                                    if matches!(event, InferenceStreamEvent::Done { .. }) {
                                        emitted_done = true;
                                    }
                                    if tx.send(Ok(event)).await.is_err() {
                                        return;
                                    }
                                }
                                Err(err) => {
                                    let _ = tx.send(Err(err)).await;
                                    return;
                                }
                            }
                        }
                    }

                    if eof {
                        let tail = pending.trim();
                        if !tail.is_empty()
                            && let Ok(val) = serde_json::from_str::<Value>(tail)
                            && let Some(Ok(event)) = parse_bridge_event(&val, &fallback)
                        {
                            if matches!(event, InferenceStreamEvent::Done { .. }) {
                                emitted_done = true;
                            }
                            let _ = tx.send(Ok(event)).await;
                        }
                        break;
                    }
                }
                if !emitted_done {
                    let _ = tx
                        .send(Ok(InferenceStreamEvent::Done {
                            finish_reason: Some("stop".to_owned()),
                            usage: None,
                            fallback,
                        }))
                        .await;
                }
            });

            Ok(Box::pin(ReceiverStream::new(rx)))
        }
        #[cfg(not(unix))]
        {
            let _ = (sock, lease, body_bytes);
            Err(GatewayError::simple(
                ModelErrorCategory::CapabilityDisabled,
                "pi-model-bridge Unix sockets are only supported on Unix",
            ))
        }
    }

    async fn list_models(
        &self,
        provider_id: &str,
        _api_format: InferenceApiFormat,
        _base_url: &str,
        _auth: &ProviderAuthMaterial,
    ) -> Result<Vec<DiscoveredModel>, GatewayError> {
        let (sock, _lease) = self.resolve_socket_and_lease().await?;
        let payload =
            serde_json::to_vec(&json!({ "providerId": provider_template_id(provider_id) }))
                .map_err(|e| {
                    GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
                })?;
        let (status, body) = unix_http_request(&sock, "POST", "/v1/models", Some(&payload)).await?;
        if status >= 400 {
            return Err(GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!("pi-model-bridge /v1/models returned HTTP {status}"),
            ));
        }
        let val: Value = serde_json::from_slice(&body).map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        let models = val
            .get("models")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(models)
            .map_err(|e| GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string()))
    }
}

fn parse_bridge_event(
    val: &Value,
    fallback: &Option<botseat_core::inference::InferenceFallbackRecord>,
) -> Option<Result<InferenceStreamEvent, GatewayError>> {
    match val.get("type").and_then(Value::as_str)? {
        "text_delta" => Some(Ok(InferenceStreamEvent::TextDelta {
            delta: val
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })),
        "thinking_delta" => Some(Ok(InferenceStreamEvent::ThinkingDelta {
            delta: val
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })),
        "tool_call_delta" => Some(Ok(InferenceStreamEvent::ToolCallDelta {
            id: val
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("0")
                .to_owned(),
            name: val.get("name").and_then(Value::as_str).map(str::to_owned),
            arguments_delta: val
                .get("argumentsDelta")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })),
        "done" => {
            let usage = val
                .get("usage")
                .and_then(|u| serde_json::from_value::<UsageMetrics>(u.clone()).ok());
            Some(Ok(InferenceStreamEvent::Done {
                finish_reason: val
                    .get("finishReason")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                usage,
                fallback: fallback.clone(),
            }))
        }
        "error" => {
            let status = val.get("status").and_then(Value::as_u64).map(|s| s as u16);
            let code = val.get("code").and_then(Value::as_str);
            let msg = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("bridge error");
            let cls = classify_model_error(status, code, msg, None);
            Some(Err(GatewayError::from_classification(
                cls,
                sanitize_error_message(msg, &[]),
            )))
        }
        _ => None,
    }
}

#[cfg(unix)]
async fn unix_http_request(
    socket_path: &Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> Result<(u16, Vec<u8>), GatewayError> {
    let mut stream = tokio::net::UnixStream::connect(socket_path)
        .await
        .map_err(|e| {
            GatewayError::simple(
                ModelErrorCategory::TransientNetwork,
                format!(
                    "Failed to connect to pi-model-bridge '{}': {e}",
                    socket_path.display()
                ),
            )
        })?;

    let payload = body.unwrap_or(&[]);
    let head = if body.is_some() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        )
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    };

    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|e| GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string()))?;
    if !payload.is_empty() {
        stream.write_all(payload).await.map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
    }
    stream
        .flush()
        .await
        .map_err(|e| GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string()))?;

    let mut reader = BufReader::new(stream);
    let (status, is_chunked) = read_http_response_head(&mut reader).await?;
    let resp_body = read_http_body(&mut reader, is_chunked).await?;
    Ok((status, resp_body))
}

#[cfg(not(unix))]
async fn unix_http_request(
    _socket_path: &Path,
    _method: &str,
    _path: &str,
    _body: Option<&[u8]>,
) -> Result<(u16, Vec<u8>), GatewayError> {
    Err(GatewayError::simple(
        ModelErrorCategory::CapabilityDisabled,
        "Unix sockets are unsupported on this platform",
    ))
}

#[cfg(unix)]
async fn read_http_response_head(
    reader: &mut BufReader<tokio::net::UnixStream>,
) -> Result<(u16, bool), GatewayError> {
    let mut status_line = String::new();
    let n = reader
        .read_line(&mut status_line)
        .await
        .map_err(|e| GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string()))?;
    if n == 0 {
        return Err(GatewayError::simple(
            ModelErrorCategory::TransientNetwork,
            "Unexpected EOF reading pi-model-bridge status line",
        ));
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(502);

    let mut is_chunked = false;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await.map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let lc = line.to_ascii_lowercase();
        if lc.starts_with("transfer-encoding:") && lc.contains("chunked") {
            is_chunked = true;
        }
    }
    Ok((status, is_chunked))
}

#[cfg(unix)]
async fn read_http_body(
    reader: &mut BufReader<tokio::net::UnixStream>,
    is_chunked: bool,
) -> Result<Vec<u8>, GatewayError> {
    if !is_chunked {
        let mut out = Vec::new();
        reader.read_to_end(&mut out).await.map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        return Ok(out);
    }
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = reader.read_line(&mut size_line).await.map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        if n == 0 {
            break;
        }
        let hex_size = size_line.trim().split(';').next().unwrap_or("0");
        let chunk_len = usize::from_str_radix(hex_size, 16).unwrap_or(0);
        if chunk_len == 0 {
            break;
        }
        let mut chunk = vec![0u8; chunk_len];
        reader.read_exact(&mut chunk).await.map_err(|e| {
            GatewayError::simple(ModelErrorCategory::TransientNetwork, e.to_string())
        })?;
        out.extend_from_slice(&chunk);
        // Consume trailing CRLF
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf).await;
    }
    Ok(out)
}

#[cfg(unix)]
async fn read_chunked_piece(
    reader: &mut BufReader<tokio::net::UnixStream>,
    out: &mut String,
) -> Result<usize, String> {
    let mut size_line = String::new();
    let n = reader
        .read_line(&mut size_line)
        .await
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(0);
    }
    let trimmed = size_line.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let hex_size = trimmed.split(';').next().unwrap_or("0");
    let chunk_len = usize::from_str_radix(hex_size, 16).unwrap_or(0);
    if chunk_len == 0 {
        return Ok(0);
    }
    let mut buf = vec![0u8; chunk_len];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| e.to_string())?;
    let mut crlf = [0u8; 2];
    let _ = reader.read_exact(&mut crlf).await;
    out.push_str(&String::from_utf8_lossy(&buf));
    Ok(buf.len())
}
