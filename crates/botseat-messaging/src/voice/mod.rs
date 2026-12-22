//! Independent STT/TTS streaming voice engine abstractions and 5-provider registry (`FP-068`).

pub mod compatible;
pub mod deepgram;
pub mod gemini;
pub mod registry;
pub mod volcengine;
pub mod warm_pool;
pub mod wav_normalizer;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::voice::VoiceProviderKind;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Channel sender carrying normalized 24kHz mono PCM16LE TTS chunks.
pub type TtsAudioSender = mpsc::UnboundedSender<Result<Vec<u8>, VoiceStageError>>;
/// Channel receiver carrying normalized 24kHz mono PCM16LE TTS chunks.
pub type TtsAudioReceiver = mpsc::UnboundedReceiver<Result<Vec<u8>, VoiceStageError>>;

pub use compatible::{
    COMPATIBLE_STT_MAX_PCM_BYTES, CompatibleSttConfig, CompatibleSttFactory, CompatibleTtsConfig,
    CompatibleTtsFactory,
};
pub use deepgram::{DeepgramSttConfig, DeepgramSttFactory, DeepgramTtsConfig, DeepgramTtsFactory};
pub use gemini::{
    GEMINI_TTS_VOICES, GeminiLiveSttConfig, GeminiLiveSttFactory, GeminiTtsConfig,
    GeminiTtsFactory, is_valid_gemini_voice,
};
pub use registry::{ResolvedVoiceStageConfig, VoiceProviderRegistry};
pub use volcengine::{
    VolcengineSttConfig, VolcengineSttFactory, VolcengineTtsConfig, VolcengineTtsFactory,
    decode_volcengine_frame, encode_volcengine_frame,
};
pub use warm_pool::WarmTtsPool;
pub use wav_normalizer::{
    ContinuousMonoResampler, MAX_TTS_SEGMENT_PCM_BYTES, MAX_TTS_SEGMENT_RAW_BYTES,
    NORMALIZED_TTS_SAMPLE_RATE, StreamingTtsAudioNormalizer, TtsInputFormat, encode_pcm16_wav,
};

/// Real-time STT stream event emitted by every STT adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SttEvent {
    Partial(String),
    Final(String),
    Error(VoiceStageError),
}

/// Capabilities exposed by a `VoiceSttFactory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SttCapabilities {
    pub partial: bool,
    pub warmable: bool,
}

/// Capabilities exposed by a `VoiceTtsFactory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsCapabilities {
    pub warmable: bool,
    pub format: String,
}

/// Sanitized error returned by STT/TTS stages (NEVER echoes API keys or internal tokens).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct VoiceStageError {
    pub code: String,
    pub message: String,
    pub http_status: Option<u16>,
    pub retryable: bool,
}

impl VoiceStageError {
    pub fn retryable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            http_status: None,
            retryable: true,
        }
    }

    pub fn non_retryable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            http_status: None,
            retryable: false,
        }
    }

    pub fn with_http_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }
}

/// Strip any configured secret or URL query credentials from upstream error text.
pub fn sanitize_voice_error_text(raw: &str, secrets: &[&str]) -> String {
    let mut clean = raw.to_owned();
    for secret in secrets {
        let s = secret.trim();
        if s.len() >= 4 {
            clean = clean.replace(s, "[REDACTED]");
        }
    }
    if clean.chars().count() > 240 {
        let truncated: String = clean.chars().take(240).collect();
        format!("{truncated}…")
    } else {
        clean
    }
}

#[async_trait]
pub trait StreamingSttSession: Send + Sync {
    async fn send_pcm16_16k(&self, pcm_bytes: &[u8]) -> Result<(), VoiceStageError>;
    async fn finish(&self) -> Result<(), VoiceStageError>;
    async fn abort(&self);
}

#[async_trait]
pub trait VoiceSttFactory: Send + Sync {
    fn kind(&self) -> VoiceProviderKind;
    fn capabilities(&self) -> SttCapabilities;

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
    >;

    /// Probe connectivity using a short 400ms silence sample (no chat/session side effects).
    async fn check_connection(&self, cancel: CancellationToken) -> Result<(), VoiceStageError> {
        let (session, mut rx) = self.open_session(None, cancel.clone()).await?;
        // 400ms @ 16kHz s16le mono = 12,800 zero bytes
        let silence = vec![0u8; 16_000 * 2 * 400 / 1000];
        session.send_pcm16_16k(&silence).await?;
        session.finish().await?;

        let deadline = tokio::time::sleep(Duration::from_secs(8));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    session.abort().await;
                    return Err(VoiceStageError::retryable("voice_check_cancelled", "Voice STT check cancelled"));
                }
                _ = &mut deadline => {
                    session.abort().await;
                    return Err(VoiceStageError::retryable("voice_check_timeout", "Voice STT check timed out"));
                }
                ev = rx.recv() => {
                    match ev {
                        Some(SttEvent::Error(err)) => return Err(err),
                        Some(SttEvent::Final(_)) | None => return Ok(()),
                        Some(SttEvent::Partial(_)) => {}
                    }
                }
            }
        }
    }
}

#[async_trait]
pub trait StreamingTtsSession: Send + Sync {
    async fn send_text(&self, text: &str) -> Result<(), VoiceStageError>;
    async fn finish(&self) -> Result<(), VoiceStageError>;
    async fn abort(&self);
}

#[async_trait]
pub trait VoiceTtsFactory: Send + Sync {
    fn kind(&self) -> VoiceProviderKind;
    fn capabilities(&self) -> TtsCapabilities;
    fn default_voice(&self) -> &str;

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
    >;
}

/// Convert an HTTP(S) base URL to its corresponding WS(S) URL.
pub fn to_ws_url(base_url: &str, path: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        trimmed.to_owned()
    };
    if path.is_empty() {
        ws_base
    } else if path.starts_with('/') {
        format!("{ws_base}{path}")
    } else {
        format!("{ws_base}/{path}")
    }
}
