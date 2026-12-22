//! Streaming sentence-chunked speech push helper (`SendToUserSpeech`, `FP-058` + `FP-069`).
//!
//! - Supports `to_room` filtering for group voice calls (ignoring messages targeted to `"dm"` or
//!   other channels).
//! - Emits sentences once at least 8 characters and a sentence-ending punctuation boundary appear.
//! - Stops streaming for the current call on the first chunk delivery failure so the server can
//!   cleanly play `unspoken_remainder` once the final message is persisted.

use botseat_core::execution_env::SendToUserSpeechChunker;

#[derive(Debug, Clone, Default)]
pub struct SendToUserSpeech {
    chunker: SendToUserSpeechChunker,
    to_room: bool,
    target_channel_id: Option<String>,
    aborted: bool,
    emitted_chunks: Vec<String>,
}

impl SendToUserSpeech {
    pub fn for_group_room(channel_id: impl Into<String>) -> Self {
        Self {
            chunker: SendToUserSpeechChunker::default(),
            to_room: true,
            target_channel_id: Some(channel_id.into()),
            aborted: false,
            emitted_chunks: Vec::new(),
        }
    }

    /// Check whether a `SendToUser` tool invocation targets this active voice room.
    pub fn matches_target(&self, target: Option<&str>, channel_id: Option<&str>) -> bool {
        if !self.to_room {
            return true;
        }
        if let Some(t) = target
            && t.eq_ignore_ascii_case("dm")
        {
            return false;
        }
        if let (Some(expected), Some(actual)) = (self.target_channel_id.as_deref(), channel_id)
            && expected != actual
        {
            return false;
        }
        true
    }

    pub fn push_delta<F>(&mut self, delta: &str, mut emit: F) -> Vec<String>
    where
        F: FnMut(&str) -> Result<(), String>,
    {
        if self.aborted {
            return Vec::new();
        }
        let chunks = self.chunker.push_delta(delta);
        let mut sent = Vec::new();
        for chunk in chunks {
            if emit(&chunk).is_err() {
                self.aborted = true;
                break;
            }
            self.emitted_chunks.push(chunk.clone());
            sent.push(chunk);
        }
        sent
    }

    pub fn finish<F>(&mut self, mut emit: F) -> Option<String>
    where
        F: FnMut(&str) -> Result<(), String>,
    {
        if self.aborted {
            return None;
        }
        let last = self.chunker.flush()?;
        if emit(&last).is_ok() {
            self.emitted_chunks.push(last.clone());
            Some(last)
        } else {
            self.aborted = true;
            None
        }
    }

    pub const fn is_aborted(&self) -> bool {
        self.aborted
    }

    pub fn emitted_chunks(&self) -> &[String] {
        &self.emitted_chunks
    }

    pub fn spoken_raw(&self) -> String {
        self.emitted_chunks.join("")
    }
}
