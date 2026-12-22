//! Runtime Silero VAD v5 engine with read-only model volume verification
//! (`botseat_voice_models:/voice-models:ro`), pluggable ONNX inference scorer trait,
//! and honest fallback to Energy VAD (`FP-067`).
//!
//! When native ONNX Runtime inference is not linked/injected, `RuntimeVadDriver::build`
//! NEVER fakes `vadMode: silero` with energy/ZCR heuristics — it verifies the model file
//! (reporting missing/corrupted/checksum mismatch if applicable) and otherwise honestly
//! falls back to `VoiceVadKind::Energy` with `vadFallbackReason = "onnx_runtime_unavailable"`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use botseat_core::ids::sha256_hex;
use botseat_core::voice::{
    EnergyVad, EnergyVadConfig, SILERO_VAD_WINDOW_SAMPLES, SileroVadConfig, SileroVadStateMachine,
    VadEvent, VoiceVadKind,
};
use serde_json::Value;

pub const DEFAULT_VOICE_MODELS_RO_DIR: &str = "/voice-models";
pub const SILERO_MODEL_DIR_NAME: &str = "silero-vad-v5";
pub const SILERO_MODEL_FILENAME: &str = "silero_vad.onnx";
pub const SILERO_INIT_TIMEOUT: Duration = Duration::from_secs(3);
pub const SILERO_ONNX_UNAVAILABLE_REASON: &str = "onnx_runtime_unavailable";

/// Pluggable 512-sample Silero inference scorer (for real ONNX Runtime backends and
/// deterministic unit tests, executed on a dedicated blocking worker thread).
pub trait SileroWindowScorer: Send + Sync {
    fn score_window(&self, window: &[i16; SILERO_VAD_WINDOW_SAMPLES]) -> Result<f32, String>;
}

/// Verify the read-only Silero VAD v5 model directory (`silero_vad.onnx` + optional manifest SHA-256).
pub fn verify_silero_model_file(models_root: &Path) -> Result<PathBuf, String> {
    let model_dir = models_root.join(SILERO_MODEL_DIR_NAME);
    let onnx_path = model_dir.join(SILERO_MODEL_FILENAME);
    if !onnx_path.is_file() {
        return Err("silero_model_missing".to_owned());
    }
    let bytes = std::fs::read(&onnx_path).map_err(|_| "silero_model_unreadable".to_owned())?;
    if bytes.is_empty() {
        return Err("silero_model_corrupted".to_owned());
    }

    // If `.verified-manifest.json` or `manifest.sha256.json` exists, verify exact SHA-256 digest.
    for manifest_name in [".verified-manifest.json", "manifest.sha256.json"] {
        let manifest_path = model_dir.join(manifest_name);
        if manifest_path.is_file() {
            let raw = std::fs::read_to_string(&manifest_path)
                .map_err(|_| "silero_manifest_unreadable".to_owned())?;
            let val: Value =
                serde_json::from_str(&raw).map_err(|_| "silero_manifest_corrupted".to_owned())?;
            let expected = val
                .pointer("/files/silero_vad.onnx")
                .or_else(|| val.get("sha256"))
                .and_then(Value::as_str);
            if let Some(exp) = expected {
                let actual = sha256_hex(&bytes);
                if !actual.eq_ignore_ascii_case(exp.trim()) {
                    return Err("silero_checksum_mismatch".to_owned());
                }
            }
        }
    }

    Ok(onnx_path)
}

/// Unified runtime VAD driver supporting both `Energy` and `Silero` (with honest fallback
/// to `Energy` whenever the ONNX model is missing/invalid or ONNX Runtime is unavailable,
/// plus seamless mid-turn degradation on runtime inference error).
pub enum RuntimeVadDriver {
    Energy {
        vad: EnergyVad,
        fallback_reason: Option<String>,
    },
    Silero {
        state: SileroVadStateMachine,
        scorer: Arc<dyn SileroWindowScorer>,
    },
}

impl RuntimeVadDriver {
    /// Construct a runtime VAD driver according to requested `vad_kind` and `end_silence_ms`.
    /// Returns `(driver, effective_vad_kind, fallback_reason)`.
    ///
    /// Without an injected native ONNX Runtime scorer, `VoiceVadKind::Silero` validates the
    /// mounted model file and then honestly degrades to `VoiceVadKind::Energy` with
    /// `fallback_reason = Some("onnx_runtime_unavailable")` (or the model verification error).
    pub fn build(
        requested: VoiceVadKind,
        end_silence_ms: u32,
        models_root: Option<&Path>,
    ) -> (Self, VoiceVadKind, Option<String>) {
        Self::build_with_scorer(requested, end_silence_ms, models_root, None)
    }

    /// Construct a runtime VAD driver with an optional real ONNX Runtime scorer.
    pub fn build_with_scorer(
        requested: VoiceVadKind,
        end_silence_ms: u32,
        models_root: Option<&Path>,
        onnx_scorer: Option<Arc<dyn SileroWindowScorer>>,
    ) -> (Self, VoiceVadKind, Option<String>) {
        match requested {
            VoiceVadKind::Energy => (
                Self::Energy {
                    vad: EnergyVad::new(
                        EnergyVadConfig::default().with_end_silence_ms(end_silence_ms),
                    ),
                    fallback_reason: None,
                },
                VoiceVadKind::Energy,
                None,
            ),
            VoiceVadKind::Silero => {
                let default_root = std::env::var("BOTSEAT_VOICE_MODELS_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| PathBuf::from(DEFAULT_VOICE_MODELS_RO_DIR));
                let root = models_root.unwrap_or(&default_root);
                match verify_silero_model_file(root) {
                    Ok(_onnx_path) => {
                        if let Some(scorer) = onnx_scorer {
                            let state = SileroVadStateMachine::new(SileroVadConfig {
                                end_silence_ms,
                                ..SileroVadConfig::default()
                            });
                            (Self::Silero { state, scorer }, VoiceVadKind::Silero, None)
                        } else {
                            let reason = SILERO_ONNX_UNAVAILABLE_REASON.to_owned();
                            tracing::info!(
                                requested_vad = "silero",
                                effective_vad = "energy",
                                reason_code = %reason,
                                "Silero ONNX Runtime not linked; honestly falling back to Energy VAD"
                            );
                            (
                                Self::Energy {
                                    vad: EnergyVad::new(
                                        EnergyVadConfig::default()
                                            .with_end_silence_ms(end_silence_ms),
                                    ),
                                    fallback_reason: Some(reason.clone()),
                                },
                                VoiceVadKind::Energy,
                                Some(reason),
                            )
                        }
                    }
                    Err(reason) => (
                        Self::Energy {
                            vad: EnergyVad::new(
                                EnergyVadConfig::default().with_end_silence_ms(end_silence_ms),
                            ),
                            fallback_reason: Some(reason.clone()),
                        },
                        VoiceVadKind::Energy,
                        Some(reason),
                    ),
                }
            }
        }
    }

    /// Build a Silero driver with an injected custom scorer (used in tests and real ONNX runtimes).
    pub fn with_custom_silero(end_silence_ms: u32, scorer: Arc<dyn SileroWindowScorer>) -> Self {
        Self::Silero {
            state: SileroVadStateMachine::new(SileroVadConfig {
                end_silence_ms,
                ..SileroVadConfig::default()
            }),
            scorer,
        }
    }

    pub fn effective_kind(&self) -> VoiceVadKind {
        match self {
            Self::Energy { .. } => VoiceVadKind::Energy,
            Self::Silero { state, .. } => {
                if state.is_permanently_degraded() {
                    VoiceVadKind::Energy
                } else {
                    VoiceVadKind::Silero
                }
            }
        }
    }

    pub fn fallback_reason(&self) -> Option<&str> {
        match self {
            Self::Energy {
                fallback_reason, ..
            } => fallback_reason.as_deref(),
            Self::Silero { state, .. } => state.fallback_reason(),
        }
    }

    pub fn is_in_speech(&self) -> bool {
        match self {
            Self::Energy { vad, .. } => vad.is_in_speech(),
            Self::Silero { state, .. } => state.is_in_speech(),
        }
    }

    pub fn reset(&mut self) {
        match self {
            Self::Energy { vad, .. } => vad.reset(),
            Self::Silero { state, .. } => state.reset(),
        }
    }

    /// Process a 16kHz mono PCM16 frame (20ms = 320 samples).
    /// Silero inference runs off the Tokio runtime via `spawn_blocking`.
    pub async fn process_frame(&mut self, samples_16k: &[i16]) -> Vec<VadEvent> {
        match self {
            Self::Energy { vad, .. } => vad.process_frame(samples_16k).into_iter().collect(),
            Self::Silero { state, scorer } => match state.push_samples_or_fallback(samples_16k) {
                Err(fallback_events) => fallback_events,
                Ok(windows) => {
                    let mut out = Vec::new();
                    for win in windows {
                        let scorer_clone = Arc::clone(scorer);
                        let score_res =
                            tokio::task::spawn_blocking(move || scorer_clone.score_window(&win))
                                .await;
                        match score_res {
                            Ok(Ok(prob)) => {
                                if let Some(ev) = state.process_probability(prob) {
                                    out.push(ev);
                                }
                            }
                            Ok(Err(_)) | Err(_) => {
                                state.degrade_to_energy("silero_runtime_error");
                                // Process current frame immediately through degraded Energy VAD
                                if let Err(evs) = state.push_samples_or_fallback(samples_16k) {
                                    out.extend(evs);
                                }
                                break;
                            }
                        }
                    }
                    out
                }
            },
        }
    }
}
