//! Streaming sentence-chunked speech push helper (`SendToUserSpeech`, `FP-058`).
//!
//! Stops streaming for the current call on the first chunk delivery failure so the server
//! can cleanly play the remaining remainder once the final message is persisted.

use botseat_core::execution_env::SendToUserSpeechChunker;

#[derive(Debug, Clone, Default)]
pub struct SendToUserSpeech {
    chunker: SendToUserSpeechChunker,
    aborted: bool,
    emitted_chunks: Vec<String>,
}

impl SendToUserSpeech {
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
}
