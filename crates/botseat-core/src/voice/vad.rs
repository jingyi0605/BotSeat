//! Pure deterministic Energy VAD & Silero VAD v5 state machines (`FP-067`).
//!
//! Zero IO and virtual-clock driven (accumulated from frame durations) so unit tests can verify
//! onset accumulation, 100ms syllable tolerance, configurable `endSilenceMs` (`300..=5000ms`),
//! 60s max turn sealing, and mid-turn Silero->Energy fallback deterministically.

pub const ENERGY_VAD_DEFAULT_RMS_THRESHOLD: f64 = 1400.0;
pub const ENERGY_VAD_START_SPEECH_MS: u32 = 300;
pub const ENERGY_VAD_SYLLABLE_GAP_MS: u32 = 100;
pub const DEFAULT_END_SILENCE_MS: u32 = 650;
pub const MIN_END_SILENCE_MS: u32 = 300;
pub const MAX_END_SILENCE_MS: u32 = 5_000;
pub const VAD_DEFAULT_MAX_TURN_MS: u32 = 60_000;

pub const SILERO_VAD_WINDOW_SAMPLES: usize = 512; // 32ms @ 16kHz
pub const SILERO_VAD_WINDOW_MS: u32 = 32;
pub const SILERO_VAD_DEFAULT_THRESHOLD: f32 = 0.5;
pub const SILERO_VAD_START_WINDOWS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEndReason {
    Silence,
    MaxDuration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    /// Speech onset confirmed.
    Started,
    /// Ongoing active speech turn.
    Speech,
    /// Speech turn ended due to trailing silence or hitting 60s turn cap.
    Ended { reason: VadEndReason },
}

/// Compute Root-Mean-Square amplitude of a mono PCM16 frame.
pub fn calculate_pcm16_rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnergyVadConfig {
    pub rms_threshold: f64,
    pub start_speech_ms: u32,
    pub syllable_gap_ms: u32,
    pub end_silence_ms: u32,
    pub max_turn_ms: u32,
    pub frame_ms: u32,
}

impl Default for EnergyVadConfig {
    fn default() -> Self {
        Self {
            rms_threshold: ENERGY_VAD_DEFAULT_RMS_THRESHOLD,
            start_speech_ms: ENERGY_VAD_START_SPEECH_MS,
            syllable_gap_ms: ENERGY_VAD_SYLLABLE_GAP_MS,
            end_silence_ms: DEFAULT_END_SILENCE_MS,
            max_turn_ms: VAD_DEFAULT_MAX_TURN_MS,
            frame_ms: 20,
        }
    }
}

impl EnergyVadConfig {
    pub fn with_end_silence_ms(mut self, ms: u32) -> Self {
        self.end_silence_ms = ms.clamp(MIN_END_SILENCE_MS, MAX_END_SILENCE_MS);
        self
    }
}

/// Deterministic Energy VAD state machine.
#[derive(Debug, Clone)]
pub struct EnergyVad {
    cfg: EnergyVadConfig,
    in_speech: bool,
    onset_speech_ms: u32,
    onset_gap_ms: u32,
    trailing_silence_ms: u32,
    turn_elapsed_ms: u32,
}

impl EnergyVad {
    pub fn new(mut cfg: EnergyVadConfig) -> Self {
        cfg.end_silence_ms = cfg
            .end_silence_ms
            .clamp(MIN_END_SILENCE_MS, MAX_END_SILENCE_MS);
        cfg.frame_ms = cfg.frame_ms.max(1);
        Self {
            cfg,
            in_speech: false,
            onset_speech_ms: 0,
            onset_gap_ms: 0,
            trailing_silence_ms: 0,
            turn_elapsed_ms: 0,
        }
    }

    pub fn is_in_speech(&self) -> bool {
        self.in_speech
    }

    pub fn reset(&mut self) {
        self.in_speech = false;
        self.onset_speech_ms = 0;
        self.onset_gap_ms = 0;
        self.trailing_silence_ms = 0;
        self.turn_elapsed_ms = 0;
    }

    pub fn set_end_silence_ms(&mut self, ms: u32) {
        self.cfg.end_silence_ms = ms.clamp(MIN_END_SILENCE_MS, MAX_END_SILENCE_MS);
    }

    /// Force-enter active speech state (used when Silero VAD falls back mid-turn).
    pub fn adopt_active_turn(&mut self, elapsed_ms: u32) {
        self.in_speech = true;
        self.onset_speech_ms = self.cfg.start_speech_ms;
        self.onset_gap_ms = 0;
        self.trailing_silence_ms = 0;
        self.turn_elapsed_ms = elapsed_ms;
    }

    /// Process a single 16kHz mono PCM16 frame (default 20ms = 320 samples).
    pub fn process_frame(&mut self, samples: &[i16]) -> Option<VadEvent> {
        let rms = calculate_pcm16_rms(samples);
        self.process_rms(rms, self.cfg.frame_ms)
    }

    /// Process a frame given its precomputed RMS and duration in milliseconds.
    pub fn process_rms(&mut self, rms: f64, frame_ms: u32) -> Option<VadEvent> {
        let voiced = rms >= self.cfg.rms_threshold;

        if !self.in_speech {
            if voiced {
                self.onset_speech_ms = self.onset_speech_ms.saturating_add(frame_ms);
                self.onset_gap_ms = 0;
                if self.onset_speech_ms >= self.cfg.start_speech_ms {
                    self.in_speech = true;
                    self.turn_elapsed_ms = self.onset_speech_ms;
                    self.trailing_silence_ms = 0;
                    self.onset_speech_ms = 0;
                    self.onset_gap_ms = 0;
                    return Some(VadEvent::Started);
                }
            } else if self.onset_speech_ms > 0 {
                self.onset_gap_ms = self.onset_gap_ms.saturating_add(frame_ms);
                if self.onset_gap_ms > self.cfg.syllable_gap_ms {
                    self.onset_speech_ms = 0;
                    self.onset_gap_ms = 0;
                }
            }
            return None;
        }

        // Active speech turn
        self.turn_elapsed_ms = self.turn_elapsed_ms.saturating_add(frame_ms);
        if self.turn_elapsed_ms >= self.cfg.max_turn_ms {
            self.reset();
            return Some(VadEvent::Ended {
                reason: VadEndReason::MaxDuration,
            });
        }

        if voiced {
            self.trailing_silence_ms = 0;
            Some(VadEvent::Speech)
        } else {
            self.trailing_silence_ms = self.trailing_silence_ms.saturating_add(frame_ms);
            if self.trailing_silence_ms >= self.cfg.end_silence_ms {
                self.reset();
                Some(VadEvent::Ended {
                    reason: VadEndReason::Silence,
                })
            } else {
                Some(VadEvent::Speech)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SileroVadConfig {
    pub prob_threshold: f32,
    pub start_windows: u32,
    pub end_silence_ms: u32,
    pub max_turn_ms: u32,
}

impl Default for SileroVadConfig {
    fn default() -> Self {
        Self {
            prob_threshold: SILERO_VAD_DEFAULT_THRESHOLD,
            start_windows: SILERO_VAD_START_WINDOWS,
            end_silence_ms: DEFAULT_END_SILENCE_MS,
            max_turn_ms: VAD_DEFAULT_MAX_TURN_MS,
        }
    }
}

/// Pure Silero VAD v5 windowing & endpoint state machine with mid-turn Energy fallback.
#[derive(Debug, Clone)]
pub struct SileroVadStateMachine {
    cfg: SileroVadConfig,
    pending_samples: Vec<i16>,
    in_speech: bool,
    consecutive_voiced_windows: u32,
    trailing_silence_ms: u32,
    turn_elapsed_ms: u32,
    /// When `Some`, Silero failed during an active turn; finish this turn via Energy VAD and
    /// then report `permanently_degraded() == true`.
    fallback_energy: Option<EnergyVad>,
    permanently_degraded: bool,
    fallback_reason: Option<String>,
}

impl SileroVadStateMachine {
    pub fn new(mut cfg: SileroVadConfig) -> Self {
        cfg.end_silence_ms = cfg
            .end_silence_ms
            .clamp(MIN_END_SILENCE_MS, MAX_END_SILENCE_MS);
        cfg.start_windows = cfg.start_windows.max(1);
        Self {
            cfg,
            pending_samples: Vec::with_capacity(SILERO_VAD_WINDOW_SAMPLES * 2),
            in_speech: false,
            consecutive_voiced_windows: 0,
            trailing_silence_ms: 0,
            turn_elapsed_ms: 0,
            fallback_energy: None,
            permanently_degraded: false,
            fallback_reason: None,
        }
    }

    pub fn is_in_speech(&self) -> bool {
        if let Some(energy) = &self.fallback_energy {
            energy.is_in_speech()
        } else {
            self.in_speech
        }
    }

    pub fn is_permanently_degraded(&self) -> bool {
        self.permanently_degraded
    }

    pub fn fallback_reason(&self) -> Option<&str> {
        self.fallback_reason.as_deref()
    }

    pub fn reset(&mut self) {
        self.pending_samples.clear();
        self.in_speech = false;
        self.consecutive_voiced_windows = 0;
        self.trailing_silence_ms = 0;
        self.turn_elapsed_ms = 0;
        if let Some(energy) = &mut self.fallback_energy {
            energy.reset();
        }
    }

    /// Trigger graceful fallback to Energy VAD. If currently mid-turn, preserves active speech
    /// state so the ongoing turn finishes cleanly on energy silence detection.
    pub fn degrade_to_energy(&mut self, reason: impl Into<String>) {
        let reason_str = reason.into();
        if self.fallback_reason.is_none() {
            self.fallback_reason = Some(reason_str);
        }
        self.permanently_degraded = true;
        if self.fallback_energy.is_none() {
            let mut energy = EnergyVad::new(
                EnergyVadConfig::default().with_end_silence_ms(self.cfg.end_silence_ms),
            );
            if self.in_speech {
                energy.adopt_active_turn(self.turn_elapsed_ms);
            }
            self.fallback_energy = Some(energy);
            self.pending_samples.clear();
        }
    }

    /// Push raw 16kHz PCM16 samples and extract complete 512-sample windows for ONNX inference.
    /// If already degraded to Energy VAD, returns `Err(events)` handled directly by Energy VAD.
    pub fn push_samples_or_fallback(
        &mut self,
        samples: &[i16],
    ) -> Result<Vec<[i16; SILERO_VAD_WINDOW_SAMPLES]>, Vec<VadEvent>> {
        if let Some(energy) = &mut self.fallback_energy {
            let ev = energy.process_frame(samples).into_iter().collect();
            return Err(ev);
        }
        self.pending_samples.extend_from_slice(samples);
        let mut windows = Vec::new();
        while self.pending_samples.len() >= SILERO_VAD_WINDOW_SAMPLES {
            let mut win = [0i16; SILERO_VAD_WINDOW_SAMPLES];
            win.copy_from_slice(&self.pending_samples[..SILERO_VAD_WINDOW_SAMPLES]);
            self.pending_samples.drain(..SILERO_VAD_WINDOW_SAMPLES);
            windows.push(win);
        }
        Ok(windows)
    }

    /// Feed a single 512-sample Silero speech probability (`0.0..=1.0`).
    pub fn process_probability(&mut self, prob: f32) -> Option<VadEvent> {
        let voiced = prob.is_finite() && prob >= self.cfg.prob_threshold;

        if !self.in_speech {
            if voiced {
                self.consecutive_voiced_windows += 1;
                if self.consecutive_voiced_windows >= self.cfg.start_windows {
                    self.in_speech = true;
                    self.turn_elapsed_ms = self.consecutive_voiced_windows * SILERO_VAD_WINDOW_MS;
                    self.consecutive_voiced_windows = 0;
                    self.trailing_silence_ms = 0;
                    return Some(VadEvent::Started);
                }
            } else {
                self.consecutive_voiced_windows = 0;
            }
            return None;
        }

        self.turn_elapsed_ms = self.turn_elapsed_ms.saturating_add(SILERO_VAD_WINDOW_MS);
        if self.turn_elapsed_ms >= self.cfg.max_turn_ms {
            self.in_speech = false;
            self.trailing_silence_ms = 0;
            self.turn_elapsed_ms = 0;
            return Some(VadEvent::Ended {
                reason: VadEndReason::MaxDuration,
            });
        }

        if voiced {
            self.trailing_silence_ms = 0;
            Some(VadEvent::Speech)
        } else {
            self.trailing_silence_ms = self
                .trailing_silence_ms
                .saturating_add(SILERO_VAD_WINDOW_MS);
            if self.trailing_silence_ms >= self.cfg.end_silence_ms {
                self.in_speech = false;
                self.trailing_silence_ms = 0;
                self.turn_elapsed_ms = 0;
                Some(VadEvent::Ended {
                    reason: VadEndReason::Silence,
                })
            } else {
                Some(VadEvent::Speech)
            }
        }
    }
}
