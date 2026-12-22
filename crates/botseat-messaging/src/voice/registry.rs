//! Independent STT/TTS factory registry (`VoiceProviderRegistry`, `FP-068`).

use std::sync::Arc;

use botseat_core::voice::VoiceProviderKind;

use crate::voice::{
    CompatibleSttConfig, CompatibleSttFactory, CompatibleTtsConfig, CompatibleTtsFactory,
    DeepgramSttConfig, DeepgramSttFactory, DeepgramTtsConfig, DeepgramTtsFactory,
    GeminiLiveSttConfig, GeminiLiveSttFactory, GeminiTtsConfig, GeminiTtsFactory, VoiceStageError,
    VoiceSttFactory, VoiceTtsFactory, VolcengineSttConfig, VolcengineSttFactory,
    VolcengineTtsConfig, VolcengineTtsFactory,
};

/// Resolved runtime stage configuration consumed by `VoiceProviderRegistry`.
#[derive(Debug, Clone)]
pub struct ResolvedVoiceStageConfig {
    pub kind: VoiceProviderKind,
    pub base_url: String,
    pub api_key: Option<String>,
    pub resource_id: Option<String>,
    pub model: String,
    pub voice: Option<String>,
    pub language: Option<String>,
    pub format: Option<String>,
}

/// Stateless factory builder that independently constructs `VoiceSttFactory` and `VoiceTtsFactory`
/// across all 5 supported route kinds (`volcengine`, `deepgram`, `gemini`, `compatible`, `managed`).
pub struct VoiceProviderRegistry;

impl VoiceProviderRegistry {
    pub fn build_stt(
        cfg: &ResolvedVoiceStageConfig,
    ) -> Result<Arc<dyn VoiceSttFactory>, VoiceStageError> {
        match cfg.kind {
            VoiceProviderKind::Volcengine => {
                let api_key = require_key(cfg.api_key.as_deref(), "Volcengine STT")?;
                Ok(Arc::new(VolcengineSttFactory::new(VolcengineSttConfig {
                    base_url: cfg.base_url.clone(),
                    api_key,
                    resource_id: cfg.resource_id.clone().unwrap_or_default(),
                    model: cfg.model.clone(),
                    language: cfg.language.clone(),
                })))
            }
            VoiceProviderKind::Deepgram => {
                let api_key = require_key(cfg.api_key.as_deref(), "Deepgram STT")?;
                Ok(Arc::new(DeepgramSttFactory::new(DeepgramSttConfig {
                    base_url: cfg.base_url.clone(),
                    api_key,
                    model: cfg.model.clone(),
                    language: cfg.language.clone(),
                })))
            }
            VoiceProviderKind::Gemini => {
                let api_key = require_key(cfg.api_key.as_deref(), "Gemini STT")?;
                Ok(Arc::new(GeminiLiveSttFactory::new(GeminiLiveSttConfig {
                    base_url: cfg.base_url.clone(),
                    api_key,
                    model: cfg.model.clone(),
                    language: cfg.language.clone(),
                })))
            }
            VoiceProviderKind::Compatible | VoiceProviderKind::Managed => {
                if cfg.base_url.trim().is_empty() {
                    return Err(VoiceStageError::non_retryable(
                        "voice_provider_unconfigured",
                        "STT base URL is empty",
                    ));
                }
                Ok(Arc::new(CompatibleSttFactory::new(CompatibleSttConfig {
                    kind: cfg.kind,
                    base_url: cfg.base_url.clone(),
                    api_key: cfg.api_key.clone(),
                    model: cfg.model.clone(),
                    language: cfg.language.clone(),
                })))
            }
        }
    }

    pub fn build_tts(
        cfg: &ResolvedVoiceStageConfig,
    ) -> Result<Arc<dyn VoiceTtsFactory>, VoiceStageError> {
        match cfg.kind {
            VoiceProviderKind::Volcengine => {
                let api_key = require_key(cfg.api_key.as_deref(), "Volcengine TTS")?;
                Ok(Arc::new(VolcengineTtsFactory::new(VolcengineTtsConfig {
                    base_url: cfg.base_url.clone(),
                    api_key,
                    resource_id: cfg.resource_id.clone().unwrap_or_default(),
                    voice: cfg.voice.clone().unwrap_or_default(),
                })))
            }
            VoiceProviderKind::Deepgram => {
                let api_key = require_key(cfg.api_key.as_deref(), "Deepgram TTS")?;
                Ok(Arc::new(DeepgramTtsFactory::new(DeepgramTtsConfig {
                    base_url: cfg.base_url.clone(),
                    api_key,
                    voice: cfg.voice.clone().unwrap_or_default(),
                })))
            }
            VoiceProviderKind::Gemini => {
                let api_key = require_key(cfg.api_key.as_deref(), "Gemini TTS")?;
                Ok(Arc::new(GeminiTtsFactory::new(GeminiTtsConfig {
                    base_url: cfg.base_url.clone(),
                    api_key,
                    model: cfg.model.clone(),
                    voice: cfg.voice.clone().unwrap_or_default(),
                })))
            }
            VoiceProviderKind::Compatible | VoiceProviderKind::Managed => {
                if cfg.base_url.trim().is_empty() {
                    return Err(VoiceStageError::non_retryable(
                        "voice_provider_unconfigured",
                        "TTS base URL is empty",
                    ));
                }
                Ok(Arc::new(CompatibleTtsFactory::new(CompatibleTtsConfig {
                    kind: cfg.kind,
                    base_url: cfg.base_url.clone(),
                    api_key: cfg.api_key.clone(),
                    model: cfg.model.clone(),
                    voice: cfg.voice.clone().unwrap_or_else(|| "zf_001".to_owned()),
                    format: cfg.format.clone().unwrap_or_else(|| "pcm".to_owned()),
                })))
            }
        }
    }
}

fn require_key(raw: Option<&str>, label: &str) -> Result<String, VoiceStageError> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            VoiceStageError::non_retryable(
                "voice_provider_unconfigured",
                format!("{label} API key is not configured"),
            )
        })
}
