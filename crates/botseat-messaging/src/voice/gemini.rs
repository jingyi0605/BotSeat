//! Gemini Live STT (`BidiGenerateContent` WS with explicit `activityStart`/`activityEnd` & VERBATIM)
//! and Gemini Interactions SSE TTS (`POST /v1beta/interactions` 24kHz PCM) adapters (`FP-068`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::voice::VoiceProviderKind;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;

use crate::stream::SseParser;
use crate::voice::{
    StreamingSttSession, StreamingTtsSession, SttCapabilities, SttEvent, TtsAudioSender,
    TtsCapabilities, VoiceStageError, VoiceSttFactory, VoiceTtsFactory, sanitize_voice_error_text,
    to_ws_url,
};

pub const GEMINI_DEFAULT_STT_MODEL: &str = "gemini-transcribe-live-1";
pub const GEMINI_DEFAULT_TTS_MODEL: &str = "gemini-3.8-flash-tts";
pub const GEMINI_DEFAULT_TTS_VOICE: &str = "Kore";

/// Official 30-voice preset whitelist for Gemini TTS (`docs/protocol-and-api.md` §3).
pub const GEMINI_TTS_VOICES: &[&str] = &[
    "Zephyr",
    "Puck",
    "Charon",
    "Kore",
    "Fenrir",
    "Leda",
    "Orus",
    "Aoede",
    "Callirrhoe",
    "Autonoe",
    "Enceladus",
    "Iapetus",
    "Umbriel",
    "Algieba",
    "Despina",
    "Erinome",
    "Algenib",
    "Rasalgethi",
    "Laomedeia",
    "Achernar",
    "Alnilam",
    "Schedar",
    "Gacrux",
    "Pulcherrima",
    "Achird",
    "Zubenelgenubi",
    "Vindemiatrix",
    "Sadachbia",
    "Sadaltager",
    "Sulafat",
];

pub fn is_valid_gemini_voice(voice: &str) -> bool {
    GEMINI_TTS_VOICES.contains(&voice)
}

#[derive(Debug, Clone)]
pub struct GeminiLiveSttConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub language: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GeminiLiveSttFactory {
    cfg: GeminiLiveSttConfig,
}

impl GeminiLiveSttFactory {
    pub fn new(cfg: GeminiLiveSttConfig) -> Self {
        Self { cfg }
    }
}

enum GemSttCmd {
    Audio(Vec<u8>),
    Finish,
    Abort,
}

struct GeminiLiveSttSession {
    cmd_tx: mpsc::UnboundedSender<GemSttCmd>,
}

#[async_trait]
impl StreamingSttSession for GeminiLiveSttSession {
    async fn send_pcm16_16k(&self, pcm_bytes: &[u8]) -> Result<(), VoiceStageError> {
        self.cmd_tx
            .send(GemSttCmd::Audio(pcm_bytes.to_vec()))
            .map_err(|_| {
                VoiceStageError::retryable("voice_stt_failed", "Gemini Live STT stream closed")
            })
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.cmd_tx.send(GemSttCmd::Finish);
        Ok(())
    }

    async fn abort(&self) {
        let _ = self.cmd_tx.send(GemSttCmd::Abort);
    }
}

#[async_trait]
impl VoiceSttFactory for GeminiLiveSttFactory {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Gemini
    }

    fn capabilities(&self) -> SttCapabilities {
        SttCapabilities {
            partial: true,
            warmable: false,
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
        let path = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
        let url = to_ws_url(&self.cfg.base_url, path);
        let mut req = url.into_client_request().map_err(|e| {
            VoiceStageError::non_retryable(
                "voice_stt_failed",
                sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
            )
        })?;
        req.headers_mut().insert(
            "x-goog-api-key",
            HeaderValue::from_str(&self.cfg.api_key).map_err(|_| {
                VoiceStageError::non_retryable("voice_stt_failed", "Invalid Gemini API key")
            })?,
        );

        let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(10), connect_async(req))
            .await
            .map_err(|_| {
                VoiceStageError::retryable(
                    "voice_stt_failed",
                    "Gemini Live STT WebSocket connect timeout",
                )
            })?
            .map_err(|e| {
                VoiceStageError::retryable(
                    "voice_stt_failed",
                    sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
                )
            })?;

        let (mut sink, mut stream) = ws_stream.split();
        let model_name = if self.cfg.model.trim().is_empty() {
            GEMINI_DEFAULT_STT_MODEL
        } else {
            self.cfg.model.as_str()
        };
        let lang_hint = language.or(self.cfg.language.as_deref()).unwrap_or("zh-CN");
        let setup_msg = json!({
            "setup": {
                "model": format!("models/{model_name}"),
                "generationConfig": { "responseModalities": ["TEXT"] },
                "systemInstruction": {
                    "parts": [{ "text": format!("VERBATIM speech transcription only (language hint: {lang_hint}). Do not answer.") }]
                },
                "realtimeInputConfig": {
                    "automaticActivityDetection": { "disabled": true }
                },
                "inputAudioTranscription": {}
            }
        });
        sink.send(WsMsg::Text(setup_msg.to_string().into()))
            .await
            .map_err(|e| {
                VoiceStageError::retryable(
                    "voice_stt_failed",
                    sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
                )
            })?;
        // Send explicit `activityStart`
        let _ = sink
            .send(WsMsg::Text(
                json!({ "realtimeInput": { "activityStart": {} } })
                    .to_string()
                    .into(),
            ))
            .await;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<GemSttCmd>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<SttEvent>();
        let secret = self.cfg.api_key.clone();

        tokio::spawn(async move {
            let mut transcript_buf = String::new();
            let mut activity_ended = false;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = sink.send(WsMsg::Close(None)).await;
                        break;
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(GemSttCmd::Audio(pcm)) => {
                                let b64 = STANDARD.encode(&pcm);
                                let chunk = json!({
                                    "realtimeInput": {
                                        "audio": {
                                            "mimeType": "audio/pcm;rate=16000",
                                            "data": b64,
                                        }
                                    }
                                });
                                if sink.send(WsMsg::Text(chunk.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                            Some(GemSttCmd::Finish) => {
                                if !activity_ended {
                                    activity_ended = true;
                                    let end = json!({ "realtimeInput": { "activityEnd": {} } });
                                    let _ = sink.send(WsMsg::Text(end.to_string().into())).await;
                                }
                            }
                            Some(GemSttCmd::Abort) | None => {
                                let _ = sink.send(WsMsg::Close(None)).await;
                                break;
                            }
                        }
                    }
                    msg = stream.next() => {
                        match msg {
                            Some(Ok(WsMsg::Text(txt))) => {
                                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                                    if let Some(piece) = val
                                        .pointer("/serverContent/inputTranscription/text")
                                        .or_else(|| val.pointer("/serverContent/modelTurn/parts/0/text"))
                                        .and_then(Value::as_str)
                                        && !piece.is_empty()
                                    {
                                        transcript_buf.push_str(piece);
                                        let _ = ev_tx.send(SttEvent::Partial(transcript_buf.clone()));
                                    }
                                    let turn_done = val
                                        .pointer("/serverContent/turnComplete")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    if turn_done && activity_ended {
                                        let _ = ev_tx.send(SttEvent::Final(transcript_buf.trim().to_owned()));
                                        break;
                                    }
                                }
                            }
                            Some(Ok(WsMsg::Close(_))) | None => {
                                if activity_ended {
                                    let _ = ev_tx.send(SttEvent::Final(transcript_buf.trim().to_owned()));
                                }
                                break;
                            }
                            Some(Err(e)) => {
                                let _ = ev_tx.send(SttEvent::Error(VoiceStageError::retryable(
                                    "voice_stt_failed",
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

        Ok((Arc::new(GeminiLiveSttSession { cmd_tx }), ev_rx))
    }
}

#[derive(Debug, Clone)]
pub struct GeminiTtsConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
}

#[derive(Debug, Clone)]
pub struct GeminiTtsFactory {
    cfg: GeminiTtsConfig,
    http: reqwest::Client,
}

impl GeminiTtsFactory {
    pub fn new(cfg: GeminiTtsConfig) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("build GeminiTtsFactory http client");
        Self { cfg, http }
    }
}

struct GeminiTtsSession {
    cfg: GeminiTtsConfig,
    http: reqwest::Client,
    voice: String,
    buffer: Mutex<String>,
    out_tx: Mutex<Option<TtsAudioSender>>,
    cancel: CancellationToken,
}

impl GeminiTtsSession {
    async fn emit(&self, item: Result<Vec<u8>, VoiceStageError>) {
        if let Some(tx) = self.out_tx.lock().await.as_ref() {
            let _ = tx.send(item);
        }
    }

    async fn close_tx(&self) {
        let _ = self.out_tx.lock().await.take();
    }
}

#[async_trait]
impl StreamingTtsSession for GeminiTtsSession {
    async fn send_text(&self, text: &str) -> Result<(), VoiceStageError> {
        let mut buf = self.buffer.lock().await;
        buf.push_str(text);
        Ok(())
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let text = {
            let mut buf = self.buffer.lock().await;
            std::mem::take(&mut *buf)
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.close_tx().await;
            return Ok(());
        }

        let model = if self.cfg.model.trim().is_empty() {
            GEMINI_DEFAULT_TTS_MODEL
        } else {
            self.cfg.model.as_str()
        };
        let url = format!(
            "{}/v1beta/interactions?alt=sse",
            self.cfg.base_url.trim_end_matches('/')
        );
        let body = json!({
            "model": model,
            "input": trimmed,
            "response_format": { "type": "audio", "voice": self.voice },
            "stream": true
        });

        let req_fut = self
            .http
            .post(&url)
            .header("x-goog-api-key", &self.cfg.api_key)
            .json(&body)
            .send();

        let resp = tokio::select! {
            _ = self.cancel.cancelled() => {
                self.close_tx().await;
                return Ok(());
            }
            res = tokio::time::timeout(Duration::from_secs(10), req_fut) => {
                match res {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        let err = VoiceStageError::retryable(
                            "voice_tts_failed",
                            sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
                        );
                        self.emit(Err(err.clone())).await;
                        self.close_tx().await;
                        return Err(err);
                    }
                    Err(_) => {
                        let err = VoiceStageError::retryable("voice_tts_failed", "Gemini TTS first-byte timeout");
                        self.emit(Err(err.clone())).await;
                        self.close_tx().await;
                        return Err(err);
                    }
                }
            }
        };

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err = VoiceStageError::non_retryable(
                "voice_tts_failed",
                format!("Gemini Interactions TTS returned HTTP {status}"),
            )
            .with_http_status(status);
            self.emit(Err(err.clone())).await;
            self.close_tx().await;
            return Err(err);
        }

        let mut byte_stream = resp.bytes_stream();
        let mut parser = SseParser::new();
        loop {
            let next_chunk = tokio::select! {
                _ = self.cancel.cancelled() => break,
                chunk = tokio::time::timeout(Duration::from_secs(10), byte_stream.next()) => chunk,
            };
            match next_chunk {
                Ok(Some(Ok(bytes))) => {
                    let text_chunk = String::from_utf8_lossy(&bytes);
                    for frame in parser.push(&text_chunk) {
                        if frame.data == "[DONE]" {
                            self.close_tx().await;
                            return Ok(());
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(&frame.data) {
                            let delta = val.pointer("/step/delta").unwrap_or(&val);
                            if delta.get("type").and_then(Value::as_str) == Some("audio")
                                && let Some(b64) = delta
                                    .get("data")
                                    .or_else(|| delta.get("audio"))
                                    .and_then(Value::as_str)
                                && let Ok(pcm) = STANDARD.decode(b64)
                                && !pcm.is_empty()
                            {
                                self.emit(Ok(pcm)).await;
                            }
                        }
                    }
                }
                Ok(Some(Err(e))) => {
                    let err = VoiceStageError::retryable(
                        "voice_tts_failed",
                        sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
                    );
                    self.emit(Err(err.clone())).await;
                    self.close_tx().await;
                    return Err(err);
                }
                Ok(None) => break,
                Err(_) => {
                    let err = VoiceStageError::retryable(
                        "voice_tts_failed",
                        "Gemini TTS stream idle timeout",
                    );
                    self.emit(Err(err.clone())).await;
                    self.close_tx().await;
                    return Err(err);
                }
            }
        }
        self.close_tx().await;
        Ok(())
    }

    async fn abort(&self) {
        self.cancel.cancel();
        self.close_tx().await;
    }
}

#[async_trait]
impl VoiceTtsFactory for GeminiTtsFactory {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Gemini
    }

    fn capabilities(&self) -> TtsCapabilities {
        TtsCapabilities {
            warmable: false,
            format: "pcm".to_owned(),
        }
    }

    fn default_voice(&self) -> &str {
        if is_valid_gemini_voice(self.cfg.voice.trim()) {
            self.cfg.voice.trim()
        } else {
            GEMINI_DEFAULT_TTS_VOICE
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
        let chosen = voice
            .map(str::trim)
            .filter(|v| is_valid_gemini_voice(v))
            .unwrap_or_else(|| self.default_voice())
            .to_owned();
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let sess = Arc::new(GeminiTtsSession {
            cfg: self.cfg.clone(),
            http: self.http.clone(),
            voice: chosen,
            buffer: Mutex::new(String::new()),
            out_tx: Mutex::new(Some(out_tx)),
            cancel,
        });
        Ok((sess, out_rx))
    }
}
