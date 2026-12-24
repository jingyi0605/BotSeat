//! Runtime Silero VAD v5 engine with read-only model volume verification
//! (`botseat_voice_models:/voice-models:ro`), real pure-Rust ONNX inference (`tract-onnx`),
//! pluggable scorer trait, and honest fallback to Energy VAD (`FP-067`).
//!
//! When `VoiceVadKind::Silero` is requested, `RuntimeVadDriver::build` verifies the mounted
//! `silero_vad.onnx` (and optional SHA-256 manifest) and loads it into `TractSileroScorer`
//! (maintaining Silero v5's 64-sample context prefix and `[2, 1, 128]` recurrent LSTM state).
//! If the model is missing, corrupted, or fails at runtime, it honestly degrades to Energy VAD
//! with a clear `vadFallbackReason`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use botseat_core::ids::sha256_hex;
use botseat_core::voice::{
    EnergyVad, EnergyVadConfig, SILERO_VAD_WINDOW_SAMPLES, SileroVadConfig, SileroVadStateMachine,
    VadEvent, VoiceVadKind,
};
use serde_json::Value;
use tract_onnx::prelude::*;

pub const DEFAULT_VOICE_MODELS_RO_DIR: &str = "/voice-models";
pub const SILERO_MODEL_DIR_NAME: &str = "silero-vad-v5";
pub const SILERO_MODEL_FILENAME: &str = "silero_vad.onnx";
pub const SILERO_INIT_TIMEOUT: Duration = Duration::from_secs(3);
const SILERO_V5_CONTEXT_SAMPLES: usize = 64;
const SILERO_V5_STATE_LEN: usize = 2 * 128;

type TractRunnable = Arc<TypedRunnableModel>;

struct TractSileroState {
    lstm_state: Vec<f32>,
    context: [f32; SILERO_V5_CONTEXT_SAMPLES],
}

/// Real pure-Rust Silero VAD v5 ONNX inference engine powered by `tract-onnx`.
/// Runs 16 kHz 512-sample windows with a 64-sample rolling context prefix (`[1, 576]`),
/// recurrent LSTM state (`[2, 1, 128]`), and `sr = 16000`.
pub struct TractSileroScorer {
    plan: TractRunnable,
    input_len: usize,
    sr_is_scalar: bool,
    has_state_input: bool,
    state: Mutex<TractSileroState>,
}

impl TractSileroScorer {
    pub fn load(onnx_path: &Path) -> Result<Self, String> {
        let mut model = tract_onnx::onnx()
            .model_for_path(onnx_path)
            .map_err(|_| "silero_model_corrupted".to_owned())?;

        let num_inputs = model.inputs.len();
        let has_state_input = num_inputs >= 2;
        let input_len = SILERO_V5_CONTEXT_SAMPLES + SILERO_VAD_WINDOW_SAMPLES; // 576

        // Set concrete facts for Silero v5 (`input: [1, 576]`, `state: [2, 1, 128]`, `sr: []` or `[1]`)
        model
            .set_input_fact(0, f32::fact([1, input_len]).into())
            .map_err(|_| "silero_model_corrupted".to_owned())?;
        if has_state_input {
            model
                .set_input_fact(1, f32::fact([2, 1, 128]).into())
                .map_err(|_| "silero_model_corrupted".to_owned())?;
        }
        let mut sr_is_scalar = true;
        if num_inputs >= 3 {
            let scalar_ok = model.set_input_fact(2, i64::fact(&[] as &[usize]).into());
            if scalar_ok.is_err() {
                sr_is_scalar = false;
                model
                    .set_input_fact(2, i64::fact([1usize]).into())
                    .map_err(|_| "silero_model_corrupted".to_owned())?;
            }
        }

        let plan = model
            .into_optimized()
            .map_err(|_| "silero_model_corrupted".to_owned())?
            .into_runnable()
            .map_err(|_| "silero_model_corrupted".to_owned())?;

        Ok(Self {
            plan,
            input_len,
            sr_is_scalar,
            has_state_input,
            state: Mutex::new(TractSileroState {
                lstm_state: vec![0.0f32; SILERO_V5_STATE_LEN],
                context: [0.0f32; SILERO_V5_CONTEXT_SAMPLES],
            }),
        })
    }
}

impl SileroWindowScorer for TractSileroScorer {
    fn score_window(&self, window: &[i16; SILERO_VAD_WINDOW_SAMPLES]) -> Result<f32, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "silero_state_poisoned".to_owned())?;

        let mut frame = Vec::with_capacity(self.input_len);
        frame.extend_from_slice(&guard.context);
        for &s in window {
            frame.push(f32::from(s) / 32768.0);
        }
        // Update rolling 64-sample context from the tail of this 512-sample window.
        let tail_start = frame.len().saturating_sub(SILERO_V5_CONTEXT_SAMPLES);
        guard.context.copy_from_slice(&frame[tail_start..]);

        let input_tensor: Tensor =
            tract_ndarray::Array2::from_shape_vec((1, self.input_len), frame)
                .map_err(|e| e.to_string())?
                .into();

        let outputs = if self.has_state_input {
            let state_tensor: Tensor =
                tract_ndarray::Array3::from_shape_vec((2, 1, 128), guard.lstm_state.clone())
                    .map_err(|e| e.to_string())?
                    .into();
            if self.plan.model().inputs.len() >= 3 {
                let sr_tensor: Tensor = if self.sr_is_scalar {
                    tract_ndarray::arr0(16_000i64).into()
                } else {
                    tract_ndarray::arr1(&[16_000i64]).into()
                };
                self.plan
                    .run(tvec!(
                        input_tensor.into(),
                        state_tensor.into(),
                        sr_tensor.into()
                    ))
                    .map_err(|e| format!("silero_inference_failed: {e}"))?
            } else {
                self.plan
                    .run(tvec!(input_tensor.into(), state_tensor.into()))
                    .map_err(|e| format!("silero_inference_failed: {e}"))?
            }
        } else {
            self.plan
                .run(tvec!(input_tensor.into()))
                .map_err(|e| format!("silero_inference_failed: {e}"))?
        };

        if let Some(next_state_val) = outputs.get(1)
            && let Ok(view) = next_state_val.to_plain_array_view::<f32>()
            && let Some(slice) = view.as_slice()
            && slice.len() == SILERO_V5_STATE_LEN
        {
            guard.lstm_state.copy_from_slice(slice);
        }

        let prob = outputs
            .first()
            .and_then(|v| v.to_plain_array_view::<f32>().ok())
            .and_then(|arr| arr.iter().next().copied())
            .unwrap_or(0.0f32)
            .clamp(0.0, 1.0);
        Ok(prob)
    }
}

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
    /// When `VoiceVadKind::Silero` is requested, verifies the mounted `silero_vad.onnx` (and
    /// optional SHA-256 manifest) and loads pure-Rust `TractSileroScorer`. If the model file is
    /// missing, fails checksum verification, or cannot be loaded by `tract-onnx`, it honestly
    /// degrades to `VoiceVadKind::Energy` with a deterministic `fallback_reason`.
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
                    Ok(onnx_path) => {
                        let resolved_scorer: Result<Arc<dyn SileroWindowScorer>, String> =
                            match onnx_scorer {
                                Some(s) => Ok(s),
                                None => TractSileroScorer::load(&onnx_path)
                                    .map(|s| Arc::new(s) as Arc<dyn SileroWindowScorer>),
                            };
                        match resolved_scorer {
                            Ok(scorer) => {
                                let state = SileroVadStateMachine::new(SileroVadConfig {
                                    end_silence_ms,
                                    ..SileroVadConfig::default()
                                });
                                (Self::Silero { state, scorer }, VoiceVadKind::Silero, None)
                            }
                            Err(reason) => {
                                tracing::info!(
                                    requested_vad = "silero",
                                    effective_vad = "energy",
                                    reason_code = %reason,
                                    "Silero ONNX model load failed; falling back to Energy VAD"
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
