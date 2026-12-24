//! Deepgram WebSocket streaming STT (`/v1/listen`) & TTS (`/v1/speak`) adapters (`FP-068`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::voice::VoiceProviderKind;
use futures_util::{SinkExt, StreamExt};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;

use crate::voice::{
    StreamingSttSession, StreamingTtsSession, SttCapabilities, SttEvent, TtsCapabilities,
    VoiceStageError, VoiceSttFactory, VoiceTtsFactory, sanitize_voice_error_text, to_ws_url,
};

pub const DEEPGRAM_DEFAULT_STT_MODEL: &str = "nova-3";
pub const DEEPGRAM_DEFAULT_TTS_VOICE: &str = "aura-2-thalia-en";

#[derive(Debug, Clone)]
pub struct DeepgramSttConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub language: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeepgramSttFactory {
    cfg: DeepgramSttConfig,
}

impl DeepgramSttFactory {
    pub fn new(cfg: DeepgramSttConfig) -> Self {
        Self { cfg }
    }
}

enum DgSttCmd {
    Audio(Vec<u8>),
    Finish,
    Abort,
}

struct DeepgramSttSession {
    cmd_tx: mpsc::UnboundedSender<DgSttCmd>,
}

#[async_trait]
impl StreamingSttSession for DeepgramSttSession {
    async fn send_pcm16_16k(&self, pcm_bytes: &[u8]) -> Result<(), VoiceStageError> {
        self.cmd_tx
            .send(DgSttCmd::Audio(pcm_bytes.to_vec()))
            .map_err(|_| {
                VoiceStageError::retryable("voice_stt_failed", "Deepgram STT stream closed")
            })
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.cmd_tx.send(DgSttCmd::Finish);
        Ok(())
    }

    async fn abort(&self) {
        let _ = self.cmd_tx.send(DgSttCmd::Abort);
    }
}

#[async_trait]
impl VoiceSttFactory for DeepgramSttFactory {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Deepgram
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
        let model = if self.cfg.model.trim().is_empty() {
            DEEPGRAM_DEFAULT_STT_MODEL
        } else {
            self.cfg.model.as_str()
        };
        let enc_model = utf8_percent_encode(model, NON_ALPHANUMERIC);
        let mut path = format!(
            "/v1/listen?encoding=linear16&sample_rate=16000&channels=1&interim_results=true&endpointing=300&model={enc_model}"
        );
        if let Some(lang) = language
            .or(self.cfg.language.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            let enc_lang = utf8_percent_encode(lang.trim(), NON_ALPHANUMERIC);
            path.push_str(&format!("&language={enc_lang}"));
        }

        let url = to_ws_url(&self.cfg.base_url, &path);
        let mut req = url.into_client_request().map_err(|e| {
            VoiceStageError::non_retryable(
                "voice_stt_failed",
                sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
            )
        })?;
        req.headers_mut().insert(
            "Authorization",
            HeaderValue::from_str(&format!("Token {}", self.cfg.api_key)).map_err(|_| {
                VoiceStageError::non_retryable("voice_stt_failed", "Invalid Deepgram API key")
            })?,
        );

        let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(10), connect_async(req))
            .await
            .map_err(|_| {
                VoiceStageError::retryable(
                    "voice_stt_failed",
                    "Deepgram STT WebSocket connect timeout",
                )
            })?
            .map_err(|e| {
                VoiceStageError::retryable(
                    "voice_stt_failed",
                    sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
                )
            })?;

        let (mut sink, mut stream) = ws_stream.split();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<DgSttCmd>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<SttEvent>();
        let secret = self.cfg.api_key.clone();

        tokio::spawn(async move {
            let mut accumulated = String::new();
            let mut latest_partial = String::new();
            let mut closing = false;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = sink.send(WsMsg::Close(None)).await;
                        break;
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(DgSttCmd::Audio(bytes)) => {
                                if sink.send(WsMsg::Binary(bytes.into())).await.is_err() {
                                    break;
                                }
                            }
                            Some(DgSttCmd::Finish) => {
                                if !closing {
                                    closing = true;
                                    let _ = sink
                                        .send(WsMsg::Text(r#"{"type":"CloseStream"}"#.into()))
                                        .await;
                                }
                            }
                            Some(DgSttCmd::Abort) | None => {
                                let _ = sink.send(WsMsg::Close(None)).await;
                                break;
                            }
                        }
                    }
                    msg = stream.next() => {
                        match msg {
                            Some(Ok(WsMsg::Text(txt))) => {
                                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                                    let transcript = val
                                        .pointer("/channel/alternatives/0/transcript")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .trim();
                                    let is_final = val
                                        .get("is_final")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    if !transcript.is_empty() {
                                        if is_final {
                                            if !accumulated.is_empty() {
                                                accumulated.push(' ');
                                            }
                                            accumulated.push_str(transcript);
                                            latest_partial.clear();
                                            let _ = ev_tx.send(SttEvent::Partial(accumulated.clone()));
                                        } else {
                                            latest_partial = transcript.to_owned();
                                            let preview = if accumulated.is_empty() {
                                                latest_partial.clone()
                                            } else {
                                                format!("{accumulated} {latest_partial}")
                                            };
                                            let _ = ev_tx.send(SttEvent::Partial(preview));
                                        }
                                    }
                                    if val.get("type").and_then(Value::as_str) == Some("Metadata")
                                        && closing
                                    {
                                        let final_text = if accumulated.is_empty() {
                                            latest_partial.clone()
                                        } else {
                                            accumulated.clone()
                                        };
                                        let _ = ev_tx.send(SttEvent::Final(final_text));
                                        break;
                                    }
                                }
                            }
                            Some(Ok(WsMsg::Close(_))) | None => {
                                let final_text = if accumulated.is_empty() {
                                    latest_partial
                                } else {
                                    accumulated
                                };
                                let _ = ev_tx.send(SttEvent::Final(final_text));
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

        Ok((Arc::new(DeepgramSttSession { cmd_tx }), ev_rx))
    }
}

#[derive(Debug, Clone)]
pub struct DeepgramTtsConfig {
    pub base_url: String,
    pub api_key: String,
    pub voice: String,
}

#[derive(Debug, Clone)]
pub struct DeepgramTtsFactory {
    cfg: DeepgramTtsConfig,
}

impl DeepgramTtsFactory {
    pub fn new(cfg: DeepgramTtsConfig) -> Self {
        Self { cfg }
    }
}

enum DgTtsCmd {
    Speak(String),
    Finish,
    Abort,
}

struct DeepgramTtsSession {
    cmd_tx: mpsc::UnboundedSender<DgTtsCmd>,
}

#[async_trait]
impl StreamingTtsSession for DeepgramTtsSession {
    async fn send_text(&self, text: &str) -> Result<(), VoiceStageError> {
        self.cmd_tx
            .send(DgTtsCmd::Speak(text.to_owned()))
            .map_err(|_| {
                VoiceStageError::retryable("voice_tts_failed", "Deepgram TTS stream closed")
            })
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.cmd_tx.send(DgTtsCmd::Finish);
        Ok(())
    }

    async fn abort(&self) {
        let _ = self.cmd_tx.send(DgTtsCmd::Abort);
    }
}

#[async_trait]
impl VoiceTtsFactory for DeepgramTtsFactory {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Deepgram
    }

    fn capabilities(&self) -> TtsCapabilities {
        TtsCapabilities {
            warmable: true,
            format: "pcm".to_owned(),
        }
    }

    fn default_voice(&self) -> &str {
        if self.cfg.voice.trim().is_empty() {
            DEEPGRAM_DEFAULT_TTS_VOICE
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
        let chosen = voice
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.default_voice());
        let enc_voice = utf8_percent_encode(chosen, NON_ALPHANUMERIC);
        let path = format!("/v1/speak?encoding=linear16&sample_rate=24000&model={enc_voice}");
        let url = to_ws_url(&self.cfg.base_url, &path);

        let mut req = url.into_client_request().map_err(|e| {
            VoiceStageError::non_retryable(
                "voice_tts_failed",
                sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
            )
        })?;
        req.headers_mut().insert(
            "Authorization",
            HeaderValue::from_str(&format!("Token {}", self.cfg.api_key)).map_err(|_| {
                VoiceStageError::non_retryable("voice_tts_failed", "Invalid Deepgram API key")
            })?,
        );

        let (ws_stream, _) = tokio::time::timeout(Duration::from_secs(10), connect_async(req))
            .await
            .map_err(|_| {
                VoiceStageError::retryable(
                    "voice_tts_failed",
                    "Deepgram TTS WebSocket connect timeout",
                )
            })?
            .map_err(|e| {
                VoiceStageError::retryable(
                    "voice_tts_failed",
                    sanitize_voice_error_text(&e.to_string(), &[&self.cfg.api_key]),
                )
            })?;

        let (mut sink, mut stream) = ws_stream.split();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<DgTtsCmd>();
        let (out_tx, out_rx) = mpsc::unbounded_channel::<Result<Vec<u8>, VoiceStageError>>();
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
                            Some(DgTtsCmd::Speak(text)) => {
                                let msg = json!({ "type": "Speak", "text": text }).to_string();
                                if sink.send(WsMsg::Text(msg.into())).await.is_err() {
                                    break;
                                }
                            }
                            Some(DgTtsCmd::Finish) => {
                                let _ = sink.send(WsMsg::Text(r#"{"type":"Flush"}"#.into())).await;
                                let _ = sink.send(WsMsg::Text(r#"{"type":"Close"}"#.into())).await;
                            }
                            Some(DgTtsCmd::Abort) | None => {
                                let _ = sink.send(WsMsg::Close(None)).await;
                                break;
                            }
                        }
                    }
                    msg = stream.next() => {
                        match msg {
                            Some(Ok(WsMsg::Binary(bytes))) if !bytes.is_empty() => {
                                let _ = out_tx.send(Ok(bytes.to_vec()));
                            }
                            Some(Ok(WsMsg::Text(txt))) => {
                                if let Ok(val) = serde_json::from_str::<Value>(&txt)
                                    && val.get("type").and_then(Value::as_str) == Some("Flushed")
                                {
                                    break;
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

        Ok((Arc::new(DeepgramTtsSession { cmd_tx }), out_rx))
    }
}
