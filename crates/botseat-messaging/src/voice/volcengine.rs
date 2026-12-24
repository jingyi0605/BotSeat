//! Volcengine binary WebSocket streaming ASR & unidirectional streaming TTS adapters (`FP-068`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::voice::VoiceProviderKind;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::voice::{
    StreamingSttSession, StreamingTtsSession, SttCapabilities, SttEvent, TtsCapabilities,
    VoiceStageError, VoiceSttFactory, VoiceTtsFactory, sanitize_voice_error_text, to_ws_url,
};

pub const VOLCENGINE_DEFAULT_ASR_RESOURCE_ID: &str = "volc.seedasr.sauc.duration";
pub const VOLCENGINE_DEFAULT_TTS_RESOURCE_ID: &str = "seed-tts-2.0";
pub const VOLCENGINE_DEFAULT_TTS_VOICE: &str = "zh_female_vv_uranus_bigtts";

/// Encode a Volcengine 8-byte binary frame (`header[0]=0x11`, msg_type, flags, serialization, payload).
pub fn encode_volcengine_frame(
    msg_type: u8,
    flags: u8,
    serialization: u8,
    compression: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(8 + payload.len());
    buf.push(0x11); // protocol v1, header size = 1 (4 bytes)
    buf.push(((msg_type & 0x0F) << 4) | (flags & 0x0F));
    buf.push(((serialization & 0x0F) << 4) | (compression & 0x0F));
    buf.push(0x00);
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(payload);
    buf
}

/// Decoded Volcengine binary WS frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolcengineFrame {
    pub msg_type: u8,
    pub flags: u8,
    pub serialization: u8,
    pub compression: u8,
    pub event_code: Option<u32>,
    pub payload: Vec<u8>,
}

/// Decode a Volcengine binary frame (handles standard 8B frames and event-flagged frames).
pub fn decode_volcengine_frame(bytes: &[u8]) -> Option<VolcengineFrame> {
    if bytes.len() < 8 {
        return None;
    }
    let header_words = (bytes[0] & 0x0F) as usize;
    let header_bytes = header_words.saturating_mul(4);
    if header_bytes < 4 || bytes.len() < header_bytes + 4 {
        return None;
    }
    let msg_type = (bytes[1] >> 4) & 0x0F;
    let flags = bytes[1] & 0x0F;
    let serialization = (bytes[2] >> 4) & 0x0F;
    let compression = bytes[2] & 0x0F;

    let mut offset = header_bytes;
    let event_code = if (flags & 0x04) != 0 {
        if bytes.len() < offset + 4 {
            return None;
        }
        let code = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]);
        offset += 4;
        Some(code)
    } else {
        None
    };

    if bytes.len() < offset + 4 {
        return None;
    }
    let payload_len = u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]) as usize;
    offset += 4;
    if bytes.len() < offset + payload_len {
        return None;
    }

    Some(VolcengineFrame {
        msg_type,
        flags,
        serialization,
        compression,
        event_code,
        payload: bytes[offset..offset + payload_len].to_vec(),
    })
}

#[derive(Debug, Clone)]
pub struct VolcengineSttConfig {
    pub base_url: String,
    pub api_key: String,
    pub resource_id: String,
    pub model: String,
    pub language: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VolcengineSttFactory {
    cfg: VolcengineSttConfig,
}

impl VolcengineSttFactory {
    pub fn new(cfg: VolcengineSttConfig) -> Self {
        Self { cfg }
    }
}

enum SttCmd {
    Audio(Vec<u8>),
    Finish,
    Abort,
}

struct VolcengineSttSession {
    cmd_tx: mpsc::UnboundedSender<SttCmd>,
}

#[async_trait]
impl StreamingSttSession for VolcengineSttSession {
    async fn send_pcm16_16k(&self, pcm_bytes: &[u8]) -> Result<(), VoiceStageError> {
        self.cmd_tx
            .send(SttCmd::Audio(pcm_bytes.to_vec()))
            .map_err(|_| {
                VoiceStageError::retryable("voice_stt_failed", "Volcengine STT stream closed")
            })
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.cmd_tx.send(SttCmd::Finish);
        Ok(())
    }

    async fn abort(&self) {
        let _ = self.cmd_tx.send(SttCmd::Abort);
    }
}

#[async_trait]
impl VoiceSttFactory for VolcengineSttFactory {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Volcengine
    }

    fn capabilities(&self) -> SttCapabilities {
        SttCapabilities {
            partial: true,
            warmable: true,
        }
    }

    async fn open_session(
        &self,
        language: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<
        (
            Arc<dyn StreamingSttSession>,
            mpsc::UnboundedReceiver<SttEvent>,
        ),
        VoiceStageError,
    > {
        let url =
            if self.cfg.base_url.starts_with("ws://") || self.cfg.base_url.starts_with("wss://") {
                self.cfg.base_url.clone()
            } else {
                to_ws_url(&self.cfg.base_url, "/api/v3/sauc/bigmodel_async")
            };
        let mut req = url.into_client_request().map_err(|e| {
            VoiceStageError::non_retryable(
                "voice_stt_failed",
                sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
            )
        })?;
        let resource_id = if self.cfg.resource_id.trim().is_empty() {
            VOLCENGINE_DEFAULT_ASR_RESOURCE_ID
        } else {
            self.cfg.resource_id.as_str()
        };
        req.headers_mut().insert(
            "X-Api-Key",
            HeaderValue::from_str(&self.cfg.api_key).map_err(|_| {
                VoiceStageError::non_retryable("voice_stt_failed", "Invalid Volcengine API key")
            })?,
        );
        req.headers_mut().insert(
            "X-Api-Resource-Id",
            HeaderValue::from_str(resource_id)
                .unwrap_or_else(|_| HeaderValue::from_static(VOLCENGINE_DEFAULT_ASR_RESOURCE_ID)),
        );
        req.headers_mut().insert(
            "X-Api-Connect-Id",
            HeaderValue::from_str(&Uuid::now_v7().to_string())
                .unwrap_or_else(|_| HeaderValue::from_static("connect-1")),
        );

        let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(10), connect_async(req))
            .await
            .map_err(|_| {
                VoiceStageError::retryable(
                    "voice_stt_failed",
                    "Volcengine ASR WebSocket connect timeout",
                )
            })?
            .map_err(|e| map_ws_connect_err("voice_stt_failed", &e, &self.cfg.api_key))?;

        let (mut sink, mut stream) = ws_stream.split();
        let lang = language.or(self.cfg.language.as_deref()).unwrap_or("zh-CN");
        let model_name = if self.cfg.model.trim().is_empty() {
            "bigmodel"
        } else {
            self.cfg.model.trim()
        };
        let init_json = serde_json::to_vec(&json!({
            "audio": { "format": "pcm", "rate": 16000, "bits": 16, "channel": 1 },
            "request": {
                "model_name": model_name,
                "language": lang,
                "enable_itn": true,
                "enable_punc": true,
            }
        }))
        .unwrap_or_default();
        let init_frame = encode_volcengine_frame(1, 0, 1, 0, &init_json);
        sink.send(WsMsg::Binary(init_frame.into()))
            .await
            .map_err(|e| {
                VoiceStageError::retryable(
                    "voice_stt_failed",
                    sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
                )
            })?;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<SttCmd>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<SttEvent>();
        let secret = self.cfg.api_key.clone();

        tokio::spawn(async move {
            let mut last_text = String::new();
            let mut finished_sent = false;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = sink.send(WsMsg::Close(None)).await;
                        break;
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(SttCmd::Audio(bytes)) => {
                                let frame = encode_volcengine_frame(2, 0, 0, 0, &bytes);
                                if sink.send(WsMsg::Binary(frame.into())).await.is_err() {
                                    break;
                                }
                            }
                            Some(SttCmd::Finish) => {
                                if !finished_sent {
                                    finished_sent = true;
                                    let frame = encode_volcengine_frame(2, 0x2, 0, 0, &[]);
                                    let _ = sink.send(WsMsg::Binary(frame.into())).await;
                                }
                            }
                            Some(SttCmd::Abort) | None => {
                                let _ = sink.send(WsMsg::Close(None)).await;
                                break;
                            }
                        }
                    }
                    msg = stream.next() => {
                        match msg {
                            Some(Ok(WsMsg::Binary(data))) => {
                                if let Some(frame) = decode_volcengine_frame(&data) {
                                    if frame.msg_type == 15 {
                                        let raw = String::from_utf8_lossy(&frame.payload);
                                        let _ = ev_tx.send(SttEvent::Error(
                                            VoiceStageError::retryable(
                                                "voice_stt_failed",
                                                sanitize_voice_error_text(&raw, &[&secret]),
                                            ),
                                        ));
                                        break;
                                    }
                                    if frame.msg_type == 9
                                        && let Ok(val) = serde_json::from_slice::<Value>(&frame.payload)
                                    {
                                        let text = val
                                            .pointer("/result/text")
                                            .or_else(|| val.get("text"))
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_owned();
                                        let is_final = (frame.flags & 0x2) != 0
                                            || val.get("is_final").and_then(Value::as_bool).unwrap_or(false);
                                        if !text.is_empty() {
                                            last_text = text.clone();
                                        }
                                        if is_final {
                                            let _ = ev_tx.send(SttEvent::Final(last_text.clone()));
                                            break;
                                        } else if !text.is_empty() {
                                            let _ = ev_tx.send(SttEvent::Partial(text));
                                        }
                                    }
                                }
                            }
                            Some(Ok(WsMsg::Text(txt))) => {
                                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                                    let text = val
                                        .pointer("/result/text")
                                        .or_else(|| val.get("text"))
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let is_final = val.get("is_final").and_then(Value::as_bool).unwrap_or(false);
                                    if !text.is_empty() {
                                        last_text = text.clone();
                                    }
                                    if is_final {
                                        let _ = ev_tx.send(SttEvent::Final(last_text.clone()));
                                        break;
                                    } else if !text.is_empty() {
                                        let _ = ev_tx.send(SttEvent::Partial(text));
                                    }
                                }
                            }
                            Some(Ok(WsMsg::Close(_))) | None => {
                                if finished_sent {
                                    let _ = ev_tx.send(SttEvent::Final(last_text));
                                }
                                break;
                            }
                            Some(Err(e)) => {
                                let _ = ev_tx.send(SttEvent::Error(
                                    VoiceStageError::retryable(
                                        "voice_stt_failed",
                                        sanitize_voice_error_text(&e.to_string(), &[&secret]),
                                    ),
                                ));
                                break;
                            }
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }
        });

        Ok((Arc::new(VolcengineSttSession { cmd_tx }), ev_rx))
    }
}

#[derive(Debug, Clone)]
pub struct VolcengineTtsConfig {
    pub base_url: String,
    pub api_key: String,
    pub resource_id: String,
    pub voice: String,
}

#[derive(Debug, Clone)]
pub struct VolcengineTtsFactory {
    cfg: VolcengineTtsConfig,
}

impl VolcengineTtsFactory {
    pub fn new(cfg: VolcengineTtsConfig) -> Self {
        Self { cfg }
    }
}

enum TtsCmd {
    Text(String),
    Finish,
    Abort,
}

struct VolcengineTtsSession {
    cmd_tx: mpsc::UnboundedSender<TtsCmd>,
}

#[async_trait]
impl StreamingTtsSession for VolcengineTtsSession {
    async fn send_text(&self, text: &str) -> Result<(), VoiceStageError> {
        self.cmd_tx
            .send(TtsCmd::Text(text.to_owned()))
            .map_err(|_| {
                VoiceStageError::retryable("voice_tts_failed", "Volcengine TTS stream closed")
            })
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.cmd_tx.send(TtsCmd::Finish);
        Ok(())
    }

    async fn abort(&self) {
        let _ = self.cmd_tx.send(TtsCmd::Abort);
    }
}

#[async_trait]
impl VoiceTtsFactory for VolcengineTtsFactory {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Volcengine
    }

    fn capabilities(&self) -> TtsCapabilities {
        TtsCapabilities {
            warmable: true,
            format: "pcm".to_owned(),
        }
    }

    fn default_voice(&self) -> &str {
        if self.cfg.voice.trim().is_empty() {
            VOLCENGINE_DEFAULT_TTS_VOICE
        } else {
            &self.cfg.voice
        }
    }

    async fn open_session(
        &self,
        voice: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<
        (
            Arc<dyn StreamingTtsSession>,
            mpsc::UnboundedReceiver<Result<Vec<u8>, VoiceStageError>>,
        ),
        VoiceStageError,
    > {
        let url =
            if self.cfg.base_url.starts_with("ws://") || self.cfg.base_url.starts_with("wss://") {
                self.cfg.base_url.clone()
            } else {
                to_ws_url(&self.cfg.base_url, "/api/v3/tts/unidirectional/stream")
            };
        let mut req = url.into_client_request().map_err(|e| {
            VoiceStageError::non_retryable(
                "voice_tts_failed",
                sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
            )
        })?;
        let resource_id = if self.cfg.resource_id.trim().is_empty() {
            VOLCENGINE_DEFAULT_TTS_RESOURCE_ID
        } else {
            self.cfg.resource_id.as_str()
        };
        req.headers_mut().insert(
            "X-Api-Key",
            HeaderValue::from_str(&self.cfg.api_key).map_err(|_| {
                VoiceStageError::non_retryable("voice_tts_failed", "Invalid Volcengine API key")
            })?,
        );
        req.headers_mut().insert(
            "X-Api-Resource-Id",
            HeaderValue::from_str(resource_id)
                .unwrap_or_else(|_| HeaderValue::from_static(VOLCENGINE_DEFAULT_TTS_RESOURCE_ID)),
        );

        let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(10), connect_async(req))
            .await
            .map_err(|_| {
                VoiceStageError::retryable(
                    "voice_tts_failed",
                    "Volcengine TTS WebSocket connect timeout",
                )
            })?
            .map_err(|e| map_ws_connect_err("voice_tts_failed", &e, &self.cfg.api_key))?;

        let (mut sink, mut stream) = ws_stream.split();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<TtsCmd>();
        let (out_tx, out_rx) = mpsc::unbounded_channel::<Result<Vec<u8>, VoiceStageError>>();
        let chosen_voice = voice
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.default_voice())
            .to_owned();
        let secret = self.cfg.api_key.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = sink.send(WsMsg::Close(None)).await;
                        break;
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(TtsCmd::Text(text)) => {
                                let req_payload = serde_json::to_vec(&json!({
                                    "req_params": {
                                        "text": text,
                                        "speaker": chosen_voice,
                                        "audio_params": {
                                            "format": "pcm",
                                            "sample_rate": 24000,
                                        }
                                    }
                                }))
                                .unwrap_or_default();
                                let frame = encode_volcengine_frame(1, 0, 1, 0, &req_payload);
                                if sink.send(WsMsg::Binary(frame.into())).await.is_err() {
                                    break;
                                }
                            }
                            Some(TtsCmd::Finish) => {
                                let end_frame = encode_volcengine_frame(1, 0x2, 1, 0, b"{}");
                                let _ = sink.send(WsMsg::Binary(end_frame.into())).await;
                            }
                            Some(TtsCmd::Abort) | None => {
                                let _ = sink.send(WsMsg::Close(None)).await;
                                break;
                            }
                        }
                    }
                    msg = stream.next() => {
                        match msg {
                            Some(Ok(WsMsg::Binary(data))) => {
                                if let Some(frame) = decode_volcengine_frame(&data) {
                                    if frame.msg_type == 15 {
                                        let raw = String::from_utf8_lossy(&frame.payload);
                                        let _ = out_tx.send(Err(VoiceStageError::retryable(
                                            "voice_tts_failed",
                                            sanitize_voice_error_text(&raw, &[&secret]),
                                        )));
                                        break;
                                    }
                                    if frame.event_code == Some(152) {
                                        break;
                                    }
                                    if (frame.event_code == Some(352) || frame.msg_type == 11)
                                        && !frame.payload.is_empty()
                                    {
                                        let _ = out_tx.send(Ok(frame.payload));
                                    }
                                }
                            }
                            Some(Ok(WsMsg::Close(_))) | None => break,
                            Some(Err(e)) => {
                                let _ = out_tx.send(Err(VoiceStageError::retryable(
                                    "voice_tts_failed",
                                    sanitize_voice_error_text(&e.to_string(), &[&secret]),
                                )));
                                break;
                            }
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }
        });

        Ok((Arc::new(VolcengineTtsSession { cmd_tx }), out_rx))
    }
}

fn map_ws_connect_err(
    code: &str,
    err: &tokio_tungstenite::tungstenite::Error,
    secret: &str,
) -> VoiceStageError {
    if let tokio_tungstenite::tungstenite::Error::Http(resp) = err {
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return VoiceStageError::non_retryable(
                code,
                format!("Volcengine authentication failed (HTTP {status})"),
            )
            .with_http_status(status);
        }
        return VoiceStageError::retryable(
            code,
            format!("Volcengine WebSocket handshake failed (HTTP {status})"),
        )
        .with_http_status(status);
    }
    VoiceStageError::retryable(code, sanitize_voice_error_text(&err.to_string(), &[secret]))
}
