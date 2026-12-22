//! Lightweight multimodal streaming inference endpoint `POST /v1/infer/stream` (`FP-070`).
//!
//! - Validates `ComputerStreamInferenceRequest` (`instructions <= 20k`, `messages 1..=40`,
//!   `total text <= 200k`, `images <= 2`, `jpeg/png/webp`, `base64 <= 4MB`, `maxTokens 64..=8192`,
//!   `timeoutMs 1000..=90000`, default `reasoning = "off"`).
//! - Rejects enterprise space immediately with `enterprise_stream_unsupported`.
//! - Detects non-vision models receiving image inputs and emits `vision_unsupported` immediately.
//! - Streams `application/x-ndjson; charset=utf-8` (`delta` / `done` / `error`) and cancels the
//!   upstream request immediately on client drop or timeout.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::SpaceType;
use botseat_core::voice::{
    ComputerStreamInferenceEvent, ComputerStreamInferenceRequest, StreamInferenceUsage,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::routes::ComputerAppState;

/// Pluggable streaming inference backend for `POST /v1/infer/stream` (HTTP proxy in production,
/// deterministic mock in unit/integration tests).
#[async_trait]
pub trait StreamInferBackend: Send + Sync {
    async fn stream_infer(
        &self,
        req: ComputerStreamInferenceRequest,
        cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent>;
}

/// Configuration for the HTTP upstream OpenAI-compatible / worker proxy streaming backend.
#[derive(Debug, Clone)]
pub struct HttpStreamInferConfig {
    pub upstream_url: Option<String>,
    pub bearer_token: Option<String>,
    pub default_provider_id: String,
    pub default_model_id: String,
    pub supports_image_input: bool,
}

impl HttpStreamInferConfig {
    pub fn from_env() -> Self {
        let upstream_url = std::env::var("BOTSEAT_INFER_STREAM_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("BOTSEAT_WORKER_INTERNAL_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(|u| {
                        format!(
                            "{}/api/internal/acp-model-proxy/v1/chat/completions",
                            u.trim_end_matches('/')
                        )
                    })
            });
        let bearer_token = std::env::var("BOTSEAT_CONTROL_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let default_provider_id = std::env::var("BOTSEAT_DEFAULT_PROVIDER_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_owned());
        let default_model_id = std::env::var("BOTSEAT_DEFAULT_MODEL_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_owned());
        let supports_image_input = std::env::var("BOTSEAT_DEFAULT_MODEL_VISION")
            .ok()
            .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
            .unwrap_or(true);
        Self {
            upstream_url,
            bearer_token,
            default_provider_id,
            default_model_id,
            supports_image_input,
        }
    }
}

/// Default HTTP backend that forwards `POST /v1/infer/stream` to the configured upstream
/// streaming endpoint (such as worker's `/api/internal/acp-model-proxy/v1/chat/completions`).
pub struct HttpStreamInferBackend {
    cfg: HttpStreamInferConfig,
    http: reqwest::Client,
}

impl HttpStreamInferBackend {
    pub fn new(cfg: HttpStreamInferConfig) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("build HttpStreamInferBackend http client");
        Self { cfg, http }
    }
}

#[async_trait]
impl StreamInferBackend for HttpStreamInferBackend {
    async fn stream_infer(
        &self,
        req: ComputerStreamInferenceRequest,
        cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent> {
        let (tx, rx) = mpsc::unbounded_channel();

        if req.has_images() && !self.cfg.supports_image_input {
            let _ = tx.send(ComputerStreamInferenceEvent::Error {
                code: "vision_unsupported".to_owned(),
                message: "Selected inference model does not support image input".to_owned(),
            });
            return rx;
        }

        let Some(upstream_url) = self.cfg.upstream_url.clone() else {
            let _ = tx.send(ComputerStreamInferenceEvent::Error {
                code: "model_unconfigured".to_owned(),
                message: "No default inference model is configured for stream inference".to_owned(),
            });
            return rx;
        };

        let (provider_id, model_id) = match req.model.as_deref().and_then(|m| m.split_once('/')) {
            Some((p, m)) => (p.to_owned(), m.to_owned()),
            None => (
                self.cfg.default_provider_id.clone(),
                req.model
                    .clone()
                    .unwrap_or_else(|| self.cfg.default_model_id.clone()),
            ),
        };

        let http = self.http.clone();
        let token = self.cfg.bearer_token.clone();
        let timeout = Duration::from_millis(req.effective_timeout_ms());

        tokio::spawn(async move {
            let mut messages = Vec::with_capacity(req.messages.len() + 1);
            messages.push(json!({
                "role": "system",
                "content": req.instructions,
            }));
            for m in &req.messages {
                if m.images.is_empty() {
                    messages.push(json!({
                        "role": m.role,
                        "content": m.text,
                    }));
                } else {
                    let mut parts = Vec::with_capacity(m.images.len() + 1);
                    if !m.text.is_empty() {
                        parts.push(json!({ "type": "text", "text": m.text }));
                    }
                    for img in &m.images {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{};base64,{}", img.mime_type, img.data_base64)
                            }
                        }));
                    }
                    messages.push(json!({
                        "role": m.role,
                        "content": parts,
                    }));
                }
            }

            let body = json!({
                "model": model_id,
                "messages": messages,
                "max_tokens": req.effective_max_tokens(),
                "reasoning_effort": req.effective_reasoning().as_str(),
                "stream": true,
            });

            let mut builder = http.post(&upstream_url).json(&body);
            if let Some(tok) = token.as_deref() {
                builder = builder.bearer_auth(tok);
            }

            let resp = tokio::select! {
                _ = cancel.cancelled() => return,
                res = tokio::time::timeout(timeout, builder.send()) => {
                    match res {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => {
                            let _ = tx.send(ComputerStreamInferenceEvent::Error {
                                code: "stream_infer_upstream_error".to_owned(),
                                message: format!("Stream inference upstream unreachable: {e}"),
                            });
                            return;
                        }
                        Err(_) => {
                            let _ = tx.send(ComputerStreamInferenceEvent::Error {
                                code: "stream_infer_timeout".to_owned(),
                                message: "Stream inference request timed out".to_owned(),
                            });
                            return;
                        }
                    }
                }
            };

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let raw = resp.text().await.unwrap_or_default();
                let lower = raw.to_ascii_lowercase();
                let code = if req.has_images()
                    && (lower.contains("vision")
                        || lower.contains("image")
                        || lower.contains("multimodal")
                        || lower.contains("vision_unsupported"))
                {
                    "vision_unsupported"
                } else if lower.contains("model_unconfigured")
                    || lower.contains("acp_model_proxy_not_configured")
                {
                    "model_unconfigured"
                } else {
                    "stream_infer_upstream_error"
                };
                let _ = tx.send(ComputerStreamInferenceEvent::Error {
                    code: code.to_owned(),
                    message: format!("Stream inference upstream returned HTTP {status}"),
                });
                return;
            }

            let mut byte_stream = resp.bytes_stream();
            let mut raw_buf: Vec<u8> = Vec::new();
            let mut full_text = String::new();
            let mut usage: Option<StreamInferenceUsage> = None;

            loop {
                let next = tokio::select! {
                    _ = cancel.cancelled() => return,
                    item = tokio::time::timeout(timeout, byte_stream.next()) => item,
                };
                match next {
                    Ok(Some(Ok(chunk))) => {
                        raw_buf.extend_from_slice(&chunk);
                        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
                            let line = String::from_utf8_lossy(&line_bytes).trim().to_owned();
                            if line.is_empty() {
                                continue;
                            }
                            let payload =
                                line.strip_prefix("data:").map(str::trim).unwrap_or(&line);
                            if payload == "[DONE]" {
                                let _ = tx.send(ComputerStreamInferenceEvent::Done {
                                    text: full_text,
                                    provider_id: Some(provider_id),
                                    model_id: Some(model_id),
                                    usage,
                                });
                                return;
                            }
                            if let Ok(val) = serde_json::from_str::<Value>(payload) {
                                // Native NDJSON pass-through support
                                if let Some(ev_type) = val.get("type").and_then(Value::as_str) {
                                    if ev_type == "delta"
                                        && let Some(t) = val.get("text").and_then(Value::as_str)
                                    {
                                        full_text.push_str(t);
                                        let _ = tx.send(ComputerStreamInferenceEvent::Delta {
                                            text: t.to_owned(),
                                        });
                                        continue;
                                    }
                                    if ev_type == "error" {
                                        let code = val
                                            .get("code")
                                            .and_then(Value::as_str)
                                            .unwrap_or("stream_infer_upstream_error")
                                            .to_owned();
                                        let msg = val
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("Stream inference error")
                                            .to_owned();
                                        let _ = tx.send(ComputerStreamInferenceEvent::Error {
                                            code,
                                            message: msg,
                                        });
                                        return;
                                    }
                                    if ev_type == "done" {
                                        let text = val
                                            .get("text")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned)
                                            .unwrap_or(full_text);
                                        let _ = tx.send(ComputerStreamInferenceEvent::Done {
                                            text,
                                            provider_id: Some(provider_id),
                                            model_id: Some(model_id),
                                            usage,
                                        });
                                        return;
                                    }
                                }

                                // Standard OpenAI Chat Completions SSE chunk
                                if let Some(delta) = val
                                    .pointer("/choices/0/delta/content")
                                    .and_then(Value::as_str)
                                    && !delta.is_empty()
                                {
                                    full_text.push_str(delta);
                                    let _ = tx.send(ComputerStreamInferenceEvent::Delta {
                                        text: delta.to_owned(),
                                    });
                                }
                                if let Some(u) = val.get("usage") {
                                    usage = Some(StreamInferenceUsage {
                                        input_tokens: u
                                            .get("prompt_tokens")
                                            .or_else(|| u.get("input_tokens"))
                                            .and_then(Value::as_i64),
                                        output_tokens: u
                                            .get("completion_tokens")
                                            .or_else(|| u.get("output_tokens"))
                                            .and_then(Value::as_i64),
                                    });
                                }
                            }
                        }
                    }
                    Ok(Some(Err(e))) => {
                        let _ = tx.send(ComputerStreamInferenceEvent::Error {
                            code: "stream_infer_upstream_error".to_owned(),
                            message: format!("Stream read error: {e}"),
                        });
                        return;
                    }
                    Ok(None) => {
                        let _ = tx.send(ComputerStreamInferenceEvent::Done {
                            text: full_text,
                            provider_id: Some(provider_id),
                            model_id: Some(model_id),
                            usage,
                        });
                        return;
                    }
                    Err(_) => {
                        let _ = tx.send(ComputerStreamInferenceEvent::Error {
                            code: "stream_infer_timeout".to_owned(),
                            message: "Stream inference timed out while reading chunks".to_owned(),
                        });
                        return;
                    }
                }
            }
        });

        rx
    }
}

/// Drop guard that cancels the upstream inference stream immediately if the HTTP response body
/// stream is dropped by the caller (e.g., voice barge-in or emergency stop).
struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// `POST /v1/infer/stream` handler mounted on `botseat-computer :8790`.
pub async fn post_infer_stream(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Json(req): Json<ComputerStreamInferenceRequest>,
) -> Response {
    let header_enterprise = headers
        .get("x-botseat-space-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("enterprise"));
    if state.space_type == SpaceType::Enterprise || header_enterprise {
        let ev = ComputerStreamInferenceEvent::Error {
            code: "enterprise_stream_unsupported".to_owned(),
            message: "Direct personal /v1/infer/stream is forbidden in enterprise space".to_owned(),
        };
        let mut line = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned());
        line.push('\n');
        return Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
            )
            .header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
            .body(Body::from(line))
            .unwrap_or_else(|_| StatusCode::FORBIDDEN.into_response());
    }

    if let Err(err) = req.validate() {
        let ev = ComputerStreamInferenceEvent::Error {
            code: err.code().to_owned(),
            message: err.message().to_owned(),
        };
        let mut line = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned());
        line.push('\n');
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .header(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
            )
            .header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
            .body(Body::from(line))
            .unwrap_or_else(|_| StatusCode::BAD_REQUEST.into_response());
    }

    let cancel = CancellationToken::new();
    let rx = state
        .infer_stream_backend
        .stream_infer(req, cancel.clone())
        .await;
    let guard = Arc::new(CancelOnDrop(cancel));

    let stream = UnboundedReceiverStream::new(rx).map(move |ev| {
        let _keep_alive = &guard;
        let mut line = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned());
        line.push('\n');
        Ok::<Bytes, std::io::Error>(Bytes::from(line))
    });

    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
        )
        .header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Re-export canonical `voice-digest-silent` tool isolation from `botseat-core`.
pub use botseat_core::voice::{
    VOICE_DIGEST_FORBIDDEN_TOOLS, VOICE_DIGEST_SILENT_SOURCE, VoiceDigestIsolationPolicy,
    apply_voice_digest_isolation,
};
