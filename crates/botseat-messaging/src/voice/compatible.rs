//! OpenAI-compatible HTTP STT (`/audio/transcriptions`) and TTS (`/audio/speech`) adapters,
//! reused cleanly for both `compatible` and `managed` (`voice-local`) routes (`FP-068`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::voice::{VoiceProviderKind, split_tts_sentences};
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::voice::{
    StreamingSttSession, StreamingTtsAudioNormalizer, StreamingTtsSession, SttCapabilities,
    SttEvent, TtsAudioSender, TtsCapabilities, TtsInputFormat, VoiceStageError, VoiceSttFactory,
    VoiceTtsFactory, encode_pcm16_wav, sanitize_voice_error_text,
};

/// 60 seconds @ 16kHz mono s16le = 1,920,000 bytes.
pub const COMPATIBLE_STT_MAX_PCM_BYTES: usize = 1_920_000;
const COMPATIBLE_STT_TIMEOUT: Duration = Duration::from_secs(15);
const COMPATIBLE_TTS_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(10);
const COMPATIBLE_TTS_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct CompatibleSttConfig {
    pub kind: VoiceProviderKind,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub language: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CompatibleSttFactory {
    cfg: CompatibleSttConfig,
    http: reqwest::Client,
}

impl CompatibleSttFactory {
    pub fn new(cfg: CompatibleSttConfig) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("build CompatibleSttFactory http client");
        Self { cfg, http }
    }
}

struct CompatibleSttSession {
    cfg: CompatibleSttConfig,
    http: reqwest::Client,
    language: Option<String>,
    pcm_buf: Mutex<Vec<u8>>,
    ev_tx: mpsc::UnboundedSender<SttEvent>,
    cancel: CancellationToken,
}

#[async_trait]
impl StreamingSttSession for CompatibleSttSession {
    async fn send_pcm16_16k(&self, pcm_bytes: &[u8]) -> Result<(), VoiceStageError> {
        let mut buf = self.pcm_buf.lock().await;
        if buf.len().saturating_add(pcm_bytes.len()) > COMPATIBLE_STT_MAX_PCM_BYTES {
            return Err(VoiceStageError::non_retryable(
                "voice_turn_limit",
                "Audio turn exceeds 60s (1,920,000 bytes) compatible STT buffer limit",
            ));
        }
        buf.extend_from_slice(pcm_bytes);
        Ok(())
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let pcm = {
            let mut buf = self.pcm_buf.lock().await;
            std::mem::take(&mut *buf)
        };
        if pcm.is_empty() {
            let _ = self.ev_tx.send(SttEvent::Final(String::new()));
            return Ok(());
        }

        let wav = encode_pcm16_wav(&pcm, 16_000, 1);
        let file_part = Part::bytes(wav)
            .file_name("turn.wav")
            .mime_str("audio/wav")
            .map_err(|e| VoiceStageError::non_retryable("voice_stt_failed", e.to_string()))?;

        let mut form = Form::new()
            .part("file", file_part)
            .text("model", self.cfg.model.clone());
        if let Some(lang) = self
            .language
            .as_deref()
            .or(self.cfg.language.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            form = form.text("language", lang.to_owned());
        }

        let url = format!(
            "{}/audio/transcriptions",
            self.cfg.base_url.trim_end_matches('/')
        );
        let mut req = self.http.post(&url).multipart(form);
        if let Some(key) = self.cfg.api_key.as_deref().filter(|s| !s.trim().is_empty()) {
            req = req.bearer_auth(key);
        }

        let secrets: Vec<&str> = self
            .cfg
            .api_key
            .as_deref()
            .into_iter()
            .chain(
                std::iter::once(self.cfg.base_url.as_str())
                    .filter(|_| self.cfg.kind == VoiceProviderKind::Managed),
            )
            .collect();

        let resp = tokio::select! {
            _ = self.cancel.cancelled() => return Ok(()),
            res = tokio::time::timeout(COMPATIBLE_STT_TIMEOUT, req.send()) => {
                match res {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        let code = if self.cfg.kind == VoiceProviderKind::Managed {
                            "voice_local_unavailable"
                        } else {
                            "voice_stt_failed"
                        };
                        let err = VoiceStageError::retryable(
                            code,
                            sanitize_voice_error_text(&e.to_string(), &secrets),
                        );
                        let _ = self.ev_tx.send(SttEvent::Error(err.clone()));
                        return Err(err);
                    }
                    Err(_) => {
                        let err = VoiceStageError::retryable("voice_stt_failed", "Compatible STT request timed out (15s)");
                        let _ = self.ev_tx.send(SttEvent::Error(err.clone()));
                        return Err(err);
                    }
                }
            }
        };

        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let body_text = resp.text().await.unwrap_or_default();
            let code = if status == 503 && self.cfg.kind == VoiceProviderKind::Managed {
                "voice_model_busy"
            } else if status == 409 && self.cfg.kind == VoiceProviderKind::Managed {
                "voice_model_not_ready"
            } else {
                "voice_stt_failed"
            };
            let err = VoiceStageError::non_retryable(
                code,
                format!(
                    "STT endpoint returned HTTP {status}: {}",
                    sanitize_voice_error_text(&body_text, &secrets)
                ),
            )
            .with_http_status(status);
            let _ = self.ev_tx.send(SttEvent::Error(err.clone()));
            return Err(err);
        }

        let val: Value = resp.json().await.map_err(|e| {
            let err = VoiceStageError::retryable(
                "voice_stt_failed",
                sanitize_voice_error_text(&e.to_string(), &secrets),
            );
            let _ = self.ev_tx.send(SttEvent::Error(err.clone()));
            err
        })?;
        let text = val
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let _ = self.ev_tx.send(SttEvent::Final(text));
        Ok(())
    }

    async fn abort(&self) {
        self.cancel.cancel();
    }
}

#[async_trait]
impl VoiceSttFactory for CompatibleSttFactory {
    fn kind(&self) -> VoiceProviderKind {
        self.cfg.kind
    }

    fn capabilities(&self) -> SttCapabilities {
        SttCapabilities {
            partial: false,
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
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let sess = Arc::new(CompatibleSttSession {
            cfg: self.cfg.clone(),
            http: self.http.clone(),
            language: language.map(str::to_owned),
            pcm_buf: Mutex::new(Vec::new()),
            ev_tx,
            cancel,
        });
        Ok((sess, ev_rx))
    }
}

#[derive(Debug, Clone)]
pub struct CompatibleTtsConfig {
    pub kind: VoiceProviderKind,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub voice: String,
    pub format: String, // "pcm" | "wav"
}

#[derive(Debug, Clone)]
pub struct CompatibleTtsFactory {
    cfg: CompatibleTtsConfig,
    http: reqwest::Client,
}

impl CompatibleTtsFactory {
    pub fn new(cfg: CompatibleTtsConfig) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("build CompatibleTtsFactory http client");
        Self { cfg, http }
    }
}

struct CompatibleTtsSession {
    cfg: CompatibleTtsConfig,
    http: reqwest::Client,
    voice: String,
    text_buf: Mutex<String>,
    out_tx: Mutex<Option<TtsAudioSender>>,
    cancel: CancellationToken,
}

impl CompatibleTtsSession {
    async fn emit(&self, item: Result<Vec<u8>, VoiceStageError>) {
        if let Some(tx) = self.out_tx.lock().await.as_ref() {
            let _ = tx.send(item);
        }
    }

    async fn close_tx(&self) {
        let _ = self.out_tx.lock().await.take();
    }
    async fn synthesize_sentence(
        &self,
        sentence: &str,
        voice: &str,
    ) -> Result<(), VoiceStageError> {
        let fmt_str = if self.cfg.format.eq_ignore_ascii_case("wav") {
            "wav"
        } else {
            "pcm"
        };
        let input_fmt = if fmt_str == "wav" {
            TtsInputFormat::Wav
        } else {
            TtsInputFormat::Pcm24k
        };
        let url = format!("{}/audio/speech", self.cfg.base_url.trim_end_matches('/'));
        let body = json!({
            "model": self.cfg.model,
            "input": sentence,
            "voice": voice,
            "response_format": fmt_str,
        });

        let mut req = self.http.post(&url).json(&body);
        if let Some(key) = self.cfg.api_key.as_deref().filter(|s| !s.trim().is_empty()) {
            req = req.bearer_auth(key);
        }

        let secrets: Vec<&str> = self
            .cfg
            .api_key
            .as_deref()
            .into_iter()
            .chain(
                std::iter::once(self.cfg.base_url.as_str())
                    .filter(|_| self.cfg.kind == VoiceProviderKind::Managed),
            )
            .collect();

        let resp = tokio::select! {
            _ = self.cancel.cancelled() => return Ok(()),
            res = tokio::time::timeout(COMPATIBLE_TTS_FIRST_BYTE_TIMEOUT, req.send()) => {
                match res {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        let code = if self.cfg.kind == VoiceProviderKind::Managed {
                            "voice_local_unavailable"
                        } else {
                            "voice_tts_failed"
                        };
                        return Err(VoiceStageError::retryable(
                            code,
                            sanitize_voice_error_text(&e.to_string(), &secrets),
                        ));
                    }
                    Err(_) => {
                        return Err(VoiceStageError::retryable(
                            "voice_tts_failed",
                            "Compatible TTS first-byte timeout (10s)",
                        ));
                    }
                }
            }
        };

        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let body_text = resp.text().await.unwrap_or_default();
            let code = if status == 503 && self.cfg.kind == VoiceProviderKind::Managed {
                "voice_model_busy"
            } else if status == 409 && self.cfg.kind == VoiceProviderKind::Managed {
                "voice_model_not_ready"
            } else {
                "voice_tts_failed"
            };
            return Err(VoiceStageError::non_retryable(
                code,
                format!(
                    "TTS endpoint returned HTTP {status}: {}",
                    sanitize_voice_error_text(&body_text, &secrets)
                ),
            )
            .with_http_status(status));
        }

        let mut normalizer = StreamingTtsAudioNormalizer::new(input_fmt);
        let mut byte_stream = resp.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = self.cancel.cancelled() => return Ok(()),
                res = tokio::time::timeout(COMPATIBLE_TTS_IDLE_TIMEOUT, byte_stream.next()) => res,
            };
            match chunk {
                Ok(Some(Ok(bytes))) => {
                    let pcm = normalizer.push(&bytes)?;
                    if !pcm.is_empty() {
                        self.emit(Ok(pcm)).await;
                    }
                }
                Ok(Some(Err(e))) => {
                    return Err(VoiceStageError::retryable(
                        "voice_tts_failed",
                        sanitize_voice_error_text(&e.to_string(), &secrets),
                    ));
                }
                Ok(None) => break,
                Err(_) => {
                    return Err(VoiceStageError::retryable(
                        "voice_tts_failed",
                        "Compatible TTS stream idle timeout (10s)",
                    ));
                }
            }
        }
        let tail = normalizer.finish()?;
        if !tail.is_empty() {
            self.emit(Ok(tail)).await;
        }
        Ok(())
    }
}

#[async_trait]
impl StreamingTtsSession for CompatibleTtsSession {
    async fn send_text(&self, text: &str) -> Result<(), VoiceStageError> {
        let mut buf = self.text_buf.lock().await;
        buf.push_str(text);
        Ok(())
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let full = {
            let mut buf = self.text_buf.lock().await;
            std::mem::take(&mut *buf)
        };
        let sentences = split_tts_sentences(&full, 160);
        let mut active_voice = self.voice.clone();
        let mut produced_any_audio = false;

        for sentence in sentences {
            if self.cancel.is_cancelled() {
                break;
            }
            match self.synthesize_sentence(&sentence, &active_voice).await {
                Ok(()) => {
                    produced_any_audio = true;
                }
                Err(err)
                    if err.http_status == Some(400)
                        && err.code != "voice_format_unsupported"
                        && !produced_any_audio
                        && active_voice != self.cfg.voice
                        && !self.cfg.voice.is_empty() =>
                {
                    // Requirement §5.3: silent single retry with route default voice on HTTP 400
                    active_voice = self.cfg.voice.clone();
                    if let Err(retry_err) = self.synthesize_sentence(&sentence, &active_voice).await
                    {
                        self.emit(Err(retry_err.clone())).await;
                        self.close_tx().await;
                        return Err(retry_err);
                    }
                    produced_any_audio = true;
                }
                Err(err) => {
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
impl VoiceTtsFactory for CompatibleTtsFactory {
    fn kind(&self) -> VoiceProviderKind {
        self.cfg.kind
    }

    fn capabilities(&self) -> TtsCapabilities {
        TtsCapabilities {
            warmable: false,
            format: if self.cfg.format.eq_ignore_ascii_case("wav") {
                "wav".to_owned()
            } else {
                "pcm".to_owned()
            },
        }
    }

    fn default_voice(&self) -> &str {
        &self.cfg.voice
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
            .filter(|v| !v.is_empty())
            .unwrap_or(&self.cfg.voice)
            .to_owned();
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let sess = Arc::new(CompatibleTtsSession {
            cfg: self.cfg.clone(),
            http: self.http.clone(),
            voice: chosen,
            text_buf: Mutex::new(String::new()),
            out_tx: Mutex::new(Some(out_tx)),
            cancel,
        });
        Ok((sess, out_rx))
    }
}
