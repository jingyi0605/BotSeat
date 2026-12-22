//! Bounded PCM16 preroll ring buffer (default 600ms @ 16kHz = 30 frames of 20ms).
//!
//! Captures audio immediately preceding VAD speech onset so the opening phonemes are never clipped,
//! while guaranteeing the triggering frame is never duplicated.

use std::collections::VecDeque;

pub const DEFAULT_PREROLL_MS: usize = 600;

#[derive(Debug, Clone)]
pub struct PcmPreroll {
    max_frames: usize,
    frames: VecDeque<Vec<i16>>,
}

impl PcmPreroll {
    pub fn new(preroll_ms: usize, frame_ms: usize) -> Self {
        let frame_ms = frame_ms.max(1);
        let max_frames = preroll_ms.div_ceil(frame_ms).max(1);
        Self {
            max_frames,
            frames: VecDeque::with_capacity(max_frames),
        }
    }

    pub fn default_600ms() -> Self {
        Self::new(DEFAULT_PREROLL_MS, 20)
    }

    /// Push a PCM frame into the rolling buffer, evicting the oldest frame when full.
    pub fn push(&mut self, samples: &[i16]) {
        if self.frames.len() >= self.max_frames {
            self.frames.pop_front();
        }
        self.frames.push_back(samples.to_vec());
    }

    /// Drain all buffered frames in chronological order, leaving the buffer empty.
    pub fn drain_ordered(&mut self) -> Vec<Vec<i16>> {
        self.frames.drain(..).collect()
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }
}
