//! Outbound `botseat-screen-stream-v1` change-gated frame publisher (`FP-090`).
//!
//! Uses [`ChangeGatedFrameFilter`] so static or cursor-jitter frames incur ZERO JPEG encoding
//! overhead, and caps transmission at `<= 2 fps` (`<= 1 fps` during live voice screen control).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    ChangeGateDecision, ChangeGatedFrameFilter, DisplayInfo, HighRiskCategory,
    MAX_SCREEN_FRAME_BYTES, SCREEN_STREAM_PROTOCOL, ScreenStreamMessage, TOTAL_TILES,
};
use chrono::Utc;
use futures_util::SinkExt;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uuid::Uuid;

use crate::screen::capture_budget::{RawRgbaFrame, encode_frame_within_budget};

#[derive(Debug, Clone)]
pub struct ScreenStreamPublishConfig {
    pub server_url: String,
    pub machine_id: Uuid,
    pub credential: String,
    pub connection_id: Uuid,
}

impl ScreenStreamPublishConfig {
    pub fn ws_url(&self) -> Result<String, CoreError> {
        let trimmed = self.server_url.trim_end_matches('/');
        let base = if let Some(rest) = trimmed.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = trimmed.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
            trimmed.to_owned()
        } else {
            return Err(CoreError::validation(
                "invalid_server_url",
                "Invalid server URL for screen stream",
            ));
        };
        Ok(format!("{base}/api/v0/machines/channel/screen-stream"))
    }
}

/// Manages change-gated filtering, lazy JPEG encoding, and outbound WS publishing.
pub struct HostScreenFrameStream {
    filter: Mutex<ChangeGatedFrameFilter>,
    seq: AtomicU64,
    jpeg_encode_count: AtomicU64,
    sink: Arc<Mutex<Option<tokio::sync::mpsc::Sender<ScreenStreamMessage>>>>,
}

impl Default for HostScreenFrameStream {
    fn default() -> Self {
        Self::new(false)
    }
}

impl HostScreenFrameStream {
    pub fn new(voice_mode: bool) -> Self {
        Self {
            filter: Mutex::new(ChangeGatedFrameFilter::new(voice_mode)),
            seq: AtomicU64::new(0),
            jpeg_encode_count: AtomicU64::new(0),
            sink: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn set_voice_mode(&self, voice_mode: bool) {
        self.filter.lock().await.set_voice_mode(voice_mode);
    }

    pub async fn reset_baseline(&self) {
        self.filter.lock().await.reset();
    }

    /// Number of JPEG encodes performed (verified to stay flat on static/jitter frames!).
    pub fn jpeg_encode_count(&self) -> u64 {
        self.jpeg_encode_count.load(Ordering::Relaxed)
    }

    /// Attach an in-memory channel receiver (for tests or local consumers).
    pub async fn attach_sender(&self, tx: tokio::sync::mpsc::Sender<ScreenStreamMessage>) {
        *self.sink.lock().await = Some(tx);
    }

    /// Connect outbound `WSS /api/v0/machines/channel/screen-stream` (`botseat-screen-stream-v1`,
    /// strictly omitting `Origin` header) and pump published messages in a background task.
    pub async fn connect_outbound(
        &self,
        cfg: &ScreenStreamPublishConfig,
    ) -> Result<tokio::task::JoinHandle<()>, CoreError> {
        let ws_url = cfg.ws_url()?;
        let mut req = ws_url
            .into_client_request()
            .map_err(|e| CoreError::validation("invalid_ws_url", e.to_string()))?;
        let headers = req.headers_mut();
        headers.insert(
            "Sec-WebSocket-Protocol",
            SCREEN_STREAM_PROTOCOL.parse().expect("valid proto"),
        );
        headers.insert(
            "Authorization",
            format!("Bearer {}", cfg.credential)
                .parse()
                .map_err(|_| CoreError::validation("invalid_credential", "Bad credential"))?,
        );
        headers.insert(
            "x-botseat-machine-id",
            cfg.machine_id.to_string().parse().expect("valid uuid"),
        );
        headers.insert(
            "x-botseat-connection-id",
            cfg.connection_id.to_string().parse().expect("valid uuid"),
        );
        headers.remove("Origin");

        let (mut ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .map_err(|e| CoreError::unavailable("screen_stream_connect_failed", e.to_string()))?;

        let (tx, mut rx) = tokio::sync::mpsc::channel::<ScreenStreamMessage>(16);
        *self.sink.lock().await = Some(tx);

        let handle = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if let Ok(json_str) = serde_json::to_string(&msg)
                    && ws.send(WsMessage::Text(json_str.into())).await.is_err()
                {
                    break;
                }
            }
            let _ = ws.send(WsMessage::Close(None)).await;
        });
        Ok(handle)
    }

    /// Evaluate a raw captured frame at `now_ms`. Encodes JPEG ONLY when the change-gated filter
    /// decides to emit (zero JPEG CPU on static frames).
    pub async fn offer_raw_frame(
        &self,
        raw: &RawRgbaFrame,
        display_id: &str,
        displays: Vec<DisplayInfo>,
        now_ms: u64,
    ) -> Result<Option<ScreenStreamMessage>, CoreError> {
        let luma = raw.luma_sample()?;
        let decision = self.filter.lock().await.evaluate(&luma, now_ms);
        let ChangeGateDecision::Emit { changed_tiles } = decision else {
            return Ok(None);
        };

        let encoded = encode_frame_within_budget(raw, MAX_SCREEN_FRAME_BYTES)?;
        self.jpeg_encode_count.fetch_add(1, Ordering::Relaxed);
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let msg = ScreenStreamMessage::Frame {
            seq,
            captured_at: Utc::now().to_rfc3339(),
            display: display_id.to_owned(),
            width: encoded.width,
            height: encoded.height,
            displays,
            mime_type: "image/jpeg".to_owned(),
            byte_length: encoded.jpeg.len(),
            data: BASE64_STD.encode(&encoded.jpeg),
            changed_tiles,
            total_tiles: TOTAL_TILES,
        };
        if let Some(tx) = self.sink.lock().await.clone() {
            let _ = tx.try_send(msg.clone());
        }
        Ok(Some(msg))
    }

    pub async fn send_session_end(&self, reason: impl Into<String>) {
        self.filter.lock().await.reset();
        if let Some(tx) = self.sink.lock().await.clone() {
            let _ = tx
                .send(ScreenStreamMessage::SessionEnd {
                    reason: Some(reason.into()),
                })
                .await;
        }
    }

    pub async fn send_voice_confirmation(
        &self,
        voice_session_id: &str,
        call_id: &str,
        category: HighRiskCategory,
        status: &str,
    ) {
        if let Some(tx) = self.sink.lock().await.clone() {
            let _ = tx
                .send(ScreenStreamMessage::VoiceConfirmation {
                    voice_session_id: voice_session_id.to_owned(),
                    call_id: call_id.to_owned(),
                    category,
                    status: status.to_owned(),
                })
                .await;
        }
    }
}
