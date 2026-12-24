//! Unified `RealtimeVoiceBrain` abstraction shared by `GeminiLiveSession` and `CascadedVoiceBrain`,
//! plus HTTP client trait for `botseat-computer` `POST /v1/infer/stream` (`FP-070`).

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::voice::{
    ComputerStreamInferenceEvent, ComputerStreamInferenceRequest, LiveVoiceSeedContext,
};
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct BrainToolCall {
    pub call_id: String,
    pub tool: String,
    pub args: Value,
}

#[derive(Debug, Clone)]
pub struct BrainToolResponse {
    pub call_id: String,
    pub tool: String,
    pub result: Value,
    pub terminal_status: Option<String>,
}

/// Events emitted by any `RealtimeVoiceBrain` into `LiveVoiceCoordinator`.
#[derive(Debug, Clone)]
pub enum BrainEvent {
    UserPartial { turn_id: String, text: String },
    UserFinal { turn_id: String, text: String },
    AssistantText { turn_id: String, text: String },
    AssistantAudio24k { turn_id: String, pcm_24k: Vec<u8> },
    ToolCall(BrainToolCall),
    Interrupted,
    TurnDone { turn_id: String },
    Unavailable { reason: String },
}

/// Unified duplex realtime brain trait implemented by `GeminiLiveSession` and `CascadedVoiceBrain`.
#[async_trait]
pub trait RealtimeVoiceBrain: Send + Sync {
    fn engine_name(&self) -> &'static str;

    async fn connect(
        &self,
        seed: LiveVoiceSeedContext,
    ) -> Result<mpsc::UnboundedReceiver<BrainEvent>, String>;

    async fn send_audio_16k(&self, samples_16k: &[i16]);

    async fn end_input(&self) {}

    async fn update_screen_frame(&self, jpeg_base64: String, ax_summary: String);

    async fn submit_tool_response(&self, resp: BrainToolResponse);

    async fn announce_when_idle(&self, text: String);

    async fn interrupt(&self);

    async fn close(&self);
}

/// Abstract client calling `botseat-computer` `POST /v1/infer/stream` (HTTP in production,
/// deterministic mock in tests).
#[async_trait]
pub trait StreamInferClient: Send + Sync {
    async fn stream_infer(
        &self,
        req: ComputerStreamInferenceRequest,
        cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent>;
}

/// Production HTTP client targeting `botseat-computer :8790/v1/infer/stream`.
#[derive(Clone)]
pub struct HttpStreamInferClient {
    base_url: String,
    control_token: Option<String>,
    http: reqwest::Client,
}

impl HttpStreamInferClient {
    pub fn new(base_url: String, control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("build HttpStreamInferClient");
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            control_token,
            http,
        }
    }
}

#[async_trait]
impl StreamInferClient for HttpStreamInferClient {
    async fn stream_infer(
        &self,
        req: ComputerStreamInferenceRequest,
        cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let url = format!("{}/v1/infer/stream", self.base_url);
        let http = self.http.clone();
        let token = self.control_token.clone();
        let timeout = Duration::from_millis(req.effective_timeout_ms());

        tokio::spawn(async move {
            let mut builder = http.post(&url).json(&req);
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
                                code: "live_brain_unavailable".to_owned(),
                                message: format!("Computer /v1/infer/stream unreachable: {e}"),
                            });
                            return;
                        }
                        Err(_) => {
                            let _ = tx.send(ComputerStreamInferenceEvent::Error {
                                code: "stream_infer_timeout".to_owned(),
                                message: "Computer /v1/infer/stream timed out".to_owned(),
                            });
                            return;
                        }
                    }
                }
            };

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    if let Ok(ev @ ComputerStreamInferenceEvent::Error { .. }) =
                        serde_json::from_str::<ComputerStreamInferenceEvent>(line)
                    {
                        let _ = tx.send(ev);
                        return;
                    }
                }
                let _ = tx.send(ComputerStreamInferenceEvent::Error {
                    code: format!("stream_infer_http_{status}"),
                    message: format!("Computer /v1/infer/stream returned HTTP {status}"),
                });
                return;
            }

            let mut byte_stream = resp.bytes_stream();
            let mut raw_buf: Vec<u8> = Vec::new();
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
                            if let Ok(ev) =
                                serde_json::from_str::<ComputerStreamInferenceEvent>(&line)
                            {
                                let is_terminal = matches!(
                                    ev,
                                    ComputerStreamInferenceEvent::Done { .. }
                                        | ComputerStreamInferenceEvent::Error { .. }
                                );
                                let _ = tx.send(ev);
                                if is_terminal {
                                    return;
                                }
                            }
                        }
                    }
                    Ok(Some(Err(e))) => {
                        let _ = tx.send(ComputerStreamInferenceEvent::Error {
                            code: "live_brain_unavailable".to_owned(),
                            message: format!("Stream read error: {e}"),
                        });
                        return;
                    }
                    Ok(None) => {
                        if !raw_buf.is_empty() {
                            let line = String::from_utf8_lossy(&raw_buf).trim().to_owned();
                            if !line.is_empty()
                                && let Ok(ev) =
                                    serde_json::from_str::<ComputerStreamInferenceEvent>(&line)
                            {
                                let _ = tx.send(ev);
                            }
                        }
                        break;
                    }
                    Err(_) => {
                        let _ = tx.send(ComputerStreamInferenceEvent::Error {
                            code: "stream_infer_timeout".to_owned(),
                            message: "Stream read timed out".to_owned(),
                        });
                        return;
                    }
                }
            }
        });

        rx
    }
}
