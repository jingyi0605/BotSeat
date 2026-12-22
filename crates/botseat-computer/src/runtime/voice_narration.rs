//! Slow-tool voice narration helper with 3000ms silence + 1500ms opening reserve,
//! max 5 narrations per turn, `SaidLog`, and strict argument/path/command sanitization (`FP-058`).

use botseat_core::execution_env::{
    SaidLog, VOICE_NARRATION_MAX_PER_TURN, VOICE_NARRATION_OPENING_RESERVE_MS,
    VOICE_NARRATION_SILENCE_MS, sanitize_voice_tool_label,
};

#[derive(Debug, Clone)]
pub struct VoiceNarrator {
    narrations_emitted: usize,
    last_spoken_at_ms: u64,
    next_eligible_at_ms: u64,
    said_log: SaidLog,
}

impl VoiceNarrator {
    pub fn new(turn_started_at_ms: u64) -> Self {
        Self {
            narrations_emitted: 0,
            last_spoken_at_ms: turn_started_at_ms,
            // First utterance reserves an extra 1500ms opening window.
            next_eligible_at_ms: turn_started_at_ms
                + VOICE_NARRATION_SILENCE_MS
                + VOICE_NARRATION_OPENING_RESERVE_MS,
            said_log: SaidLog::default(),
        }
    }

    /// Record assistant speech so silence timer resets by `estimate_speech_duration_ms`.
    pub fn record_bot_spoke(&mut self, now_ms: u64, utterance: &str) {
        let est = self.said_log.record(utterance);
        self.last_spoken_at_ms = now_ms;
        self.next_eligible_at_ms = now_ms + est + VOICE_NARRATION_SILENCE_MS;
    }

    /// Evaluate whether a slow tool warrants a sanitized progress narration at `now_ms`.
    ///
    /// Strictly receives ONLY `tool_name` (never arguments, paths, commands, errors, or output).
    pub fn maybe_narrate_tool(&mut self, now_ms: u64, tool_name: &str) -> Option<String> {
        if self.narrations_emitted >= VOICE_NARRATION_MAX_PER_TURN {
            return None;
        }
        if now_ms < self.next_eligible_at_ms {
            return None;
        }
        let action_label = sanitize_voice_tool_label(tool_name);
        let text = format!("I'm {action_label} now, just a moment.");
        let est = self.said_log.record(text.clone());
        self.narrations_emitted += 1;
        self.last_spoken_at_ms = now_ms;
        self.next_eligible_at_ms = now_ms + est + VOICE_NARRATION_SILENCE_MS;
        Some(text)
    }

    pub fn said_log(&self) -> &[String] {
        self.said_log.entries()
    }

    pub fn hidden_context_reminder(&self) -> Option<String> {
        if self.said_log.entries().is_empty() {
            return None;
        }
        let joined = self.said_log.entries().join(" | ");
        Some(format!(
            "<system_reminder>Already spoken aloud to user (do not repeat): {joined}</system_reminder>"
        ))
    }
}
