//! Downlink 24kHz PCM -> 20ms Opus media queue with:
//! - Monotonic irreversible `generation` counter (`stop` / `barge_in` invalidates stale frames)
//! - 1s playback lead window (`VOICE_PLAYBACK_LEAD_MS = 1000ms`)
//! - 2s output buffer cap (`VOICE_PLAYBACK_MAX_BUFFER_MS = 2000ms`)
//! - 5s `playback.ack` stall detection (paused cleanly during `output.hold`!)
//! - `wait_for_playback` synchronization barrier for `onAudible` subtitle ordering (`FP-067`, `FP-069`).

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use botseat_core::voice::{
    AudioStopReason, VOICE_FRAME_MS, VOICE_PLAYBACK_ACK_STALL_MS, VOICE_PLAYBACK_LEAD_MS,
    VOICE_PLAYBACK_MAX_BUFFER_MS, VoiceFrame, VoiceFrameKind, VoiceServerPayload,
};
use tokio::sync::{Mutex, Notify};

use crate::voice::opus::{OPUS_OUTPUT_FRAME_SAMPLES_24K, OpusCodecError, OpusMonoEncoder};

const MAX_LEAD_FRAMES: u32 = (VOICE_PLAYBACK_LEAD_MS / VOICE_FRAME_MS as u64) as u32; // 50 frames
const MAX_QUEUED_FRAMES: usize = (VOICE_PLAYBACK_MAX_BUFFER_MS / VOICE_FRAME_MS as u64) as usize; // 100 frames

/// Outbound item dispatched to the WebSocket writer task.
#[derive(Debug, Clone)]
pub enum OutboundWsItem {
    Control(VoiceServerPayload),
    AudioFrame(Vec<u8>),
}

struct MediaQueueInner {
    generation: u32,
    next_sequence: u32,
    sent_max_sequence: u32,
    acked_sequence: u32,
    has_sent_audio_in_gen: bool,
    speaking_active: bool,
    held: bool,
    hold_started_at: Option<Instant>,
    last_ack_progress_at: Instant,
    pcm_remainder: Vec<i16>,
    pending_frames: VecDeque<VoiceFrame>,
    encoder: OpusMonoEncoder,
}

/// Thread-safe downlink Opus playback & backpressure coordinator for a single voice connection.
#[derive(Clone)]
pub struct VoiceMediaQueue {
    inner: Arc<Mutex<MediaQueueInner>>,
    out_tx: tokio::sync::mpsc::UnboundedSender<OutboundWsItem>,
    ack_notify: Arc<Notify>,
}

impl VoiceMediaQueue {
    pub fn new(
        out_tx: tokio::sync::mpsc::UnboundedSender<OutboundWsItem>,
    ) -> Result<Self, OpusCodecError> {
        let encoder = OpusMonoEncoder::new_24k_output()?;
        Ok(Self {
            inner: Arc::new(Mutex::new(MediaQueueInner {
                generation: 1,
                next_sequence: 0,
                sent_max_sequence: 0,
                acked_sequence: 0,
                has_sent_audio_in_gen: false,
                speaking_active: false,
                held: false,
                hold_started_at: None,
                last_ack_progress_at: Instant::now(),
                pcm_remainder: Vec::with_capacity(OPUS_OUTPUT_FRAME_SAMPLES_24K * 2),
                pending_frames: VecDeque::with_capacity(MAX_QUEUED_FRAMES),
                encoder,
            })),
            out_tx,
            ack_notify: Arc::new(Notify::new()),
        })
    }

    pub async fn current_generation(&self) -> u32 {
        self.inner.lock().await.generation
    }

    pub async fn is_speaking(&self) -> bool {
        let g = self.inner.lock().await;
        g.speaking_active || !g.pending_frames.is_empty() || g.sent_max_sequence > g.acked_sequence
    }

    pub async fn is_held(&self) -> bool {
        self.inner.lock().await.held
    }

    /// Number of unacknowledged + queued 20ms frames currently buffered for playback.
    pub async fn buffered_ms(&self) -> u64 {
        let g = self.inner.lock().await;
        let in_flight = g.sent_max_sequence.saturating_sub(g.acked_sequence) as usize;
        ((in_flight + g.pending_frames.len()) as u64) * (VOICE_FRAME_MS as u64)
    }

    /// Hold downlink playback during Candidate Barge-in (`output.hold`).
    /// Freezes lead-window frame dispatch AND pauses the 5s `playback.ack` stall timer.
    pub async fn hold_output(&self, turn_id: &str) -> Option<u32> {
        let mut g = self.inner.lock().await;
        if g.held {
            return None;
        }
        g.held = true;
        g.hold_started_at = Some(Instant::now());
        let gen_id = g.generation;
        drop(g);
        let _ = self
            .out_tx
            .send(OutboundWsItem::Control(VoiceServerPayload::OutputHold {
                generation: gen_id,
                turn_id: turn_id.to_owned(),
            }));
        Some(gen_id)
    }

    /// Resume downlink playback after a noise-only candidate barge-in (`output.resume`).
    /// Only resumes if `expected_generation` is still the active generation (irreversible invariant).
    pub async fn resume_output(&self, expected_generation: u32, turn_id: &str) -> bool {
        let mut g = self.inner.lock().await;
        if !g.held || g.generation != expected_generation {
            return false;
        }
        g.held = false;
        g.hold_started_at = None;
        // Reset stall clock so pause duration NEVER consumes the 5s ack timeout budget
        g.last_ack_progress_at = Instant::now();
        let _ = self
            .out_tx
            .send(OutboundWsItem::Control(VoiceServerPayload::OutputResume {
                generation: expected_generation,
                turn_id: turn_id.to_owned(),
            }));
        self.drain_within_lead_locked(&mut g);
        drop(g);
        self.ack_notify.notify_waiters();
        true
    }

    /// Atomically advance `generation` (invalidating all queued/in-flight audio of the old generation),
    /// emit optional `barge_in` + `audio.stopped(old_generation, reason)` in strict order, and
    /// return the stopped **old** generation.
    pub async fn stop_generation(
        &self,
        reason: AudioStopReason,
        barge_in_turn_id: Option<&str>,
    ) -> u32 {
        let mut g = self.inner.lock().await;
        let old_gen = g.generation;
        g.generation = g.generation.saturating_add(1).max(1);
        g.next_sequence = 0;
        g.sent_max_sequence = 0;
        g.acked_sequence = 0;
        g.has_sent_audio_in_gen = false;
        g.speaking_active = false;
        g.held = false;
        g.hold_started_at = None;
        g.last_ack_progress_at = Instant::now();
        g.pcm_remainder.clear();
        g.pending_frames.clear();

        if let Some(tid) = barge_in_turn_id {
            let _ = self
                .out_tx
                .send(OutboundWsItem::Control(VoiceServerPayload::BargeIn {
                    turn_id: tid.to_owned(),
                    generation: old_gen,
                }));
        }
        let _ = self
            .out_tx
            .send(OutboundWsItem::Control(VoiceServerPayload::AudioStopped {
                generation: old_gen,
                reason,
            }));
        drop(g);
        self.ack_notify.notify_waiters();
        old_gen
    }

    /// Process a client `playback.ack(generation, frameSequence)` on the fast path.
    /// Ignores stale generations or out-of-range sequences.
    pub async fn on_playback_ack(&self, generation: u32, frame_sequence: u32) {
        let mut g = self.inner.lock().await;
        if generation != g.generation {
            return;
        }
        if frame_sequence <= g.sent_max_sequence && frame_sequence > g.acked_sequence {
            g.acked_sequence = frame_sequence;
            g.last_ack_progress_at = Instant::now();
            self.drain_within_lead_locked(&mut g);
        }
        drop(g);
        self.ack_notify.notify_waiters();
    }

    /// Check whether playback confirmation has stalled for >= 5s while unheld and audio is in flight.
    pub async fn is_ack_stalled(&self) -> bool {
        let g = self.inner.lock().await;
        if g.held || g.sent_max_sequence <= g.acked_sequence {
            return false;
        }
        g.last_ack_progress_at.elapsed() >= Duration::from_millis(VOICE_PLAYBACK_ACK_STALL_MS)
    }

    /// Enqueue raw 24kHz mono PCM16LE bytes for `expected_generation`.
    /// Silently drops bytes if `generation` has already advanced (stale turn protection).
    /// Returns `Ok(frames_enqueued)` or waits for backpressure when the 2s buffer cap is reached.
    pub async fn push_pcm24k_bytes(
        &self,
        expected_generation: u32,
        turn_id: &str,
        speaker_bot_id: Option<&str>,
        pcm_le_bytes: &[u8],
    ) -> Result<usize, OpusCodecError> {
        let mut samples = Vec::with_capacity(pcm_le_bytes.len() / 2);
        for pair in pcm_le_bytes.chunks_exact(2) {
            samples.push(i16::from_le_bytes([pair[0], pair[1]]));
        }
        self.push_pcm24k_samples(expected_generation, turn_id, speaker_bot_id, &samples)
            .await
    }

    pub async fn push_pcm24k_samples(
        &self,
        expected_generation: u32,
        turn_id: &str,
        speaker_bot_id: Option<&str>,
        samples: &[i16],
    ) -> Result<usize, OpusCodecError> {
        let mut enqueued = 0usize;
        let mut slice_offset = 0usize;

        while slice_offset < samples.len() {
            // Backpressure wait when pending queue hits the 2s hard cap (100 frames)
            loop {
                let (stale, has_space, stalled) = {
                    let g = self.inner.lock().await;
                    if g.generation != expected_generation {
                        (true, true, false)
                    } else {
                        let space = g.pending_frames.len() < MAX_QUEUED_FRAMES;
                        let stall = !g.held
                            && g.sent_max_sequence > g.acked_sequence
                            && g.last_ack_progress_at.elapsed()
                                >= Duration::from_millis(VOICE_PLAYBACK_ACK_STALL_MS);
                        (false, space, stall)
                    }
                };
                if stale {
                    return Ok(enqueued);
                }
                if stalled {
                    return Err(OpusCodecError("playback_ack_stalled".to_owned()));
                }
                if has_space {
                    break;
                }
                let _ =
                    tokio::time::timeout(Duration::from_millis(100), self.ack_notify.notified())
                        .await;
            }

            let mut g = self.inner.lock().await;
            if g.generation != expected_generation {
                return Ok(enqueued);
            }

            let take = (samples.len() - slice_offset).min(OPUS_OUTPUT_FRAME_SAMPLES_24K * 4);
            g.pcm_remainder
                .extend_from_slice(&samples[slice_offset..slice_offset + take]);
            slice_offset += take;

            while g.pcm_remainder.len() >= OPUS_OUTPUT_FRAME_SAMPLES_24K
                && g.pending_frames.len() < MAX_QUEUED_FRAMES
            {
                let frame_pcm: Vec<i16> = g
                    .pcm_remainder
                    .drain(..OPUS_OUTPUT_FRAME_SAMPLES_24K)
                    .collect();
                let opus_packet = g.encoder.encode_frame(&frame_pcm)?;
                g.next_sequence = g.next_sequence.saturating_add(1);
                let seq = g.next_sequence;
                let ts_ms = seq.saturating_mul(VOICE_FRAME_MS);

                if !g.has_sent_audio_in_gen {
                    g.has_sent_audio_in_gen = true;
                    g.speaking_active = true;
                    g.last_ack_progress_at = Instant::now();
                    let _ = self.out_tx.send(OutboundWsItem::Control(
                        VoiceServerPayload::AudioStarted {
                            turn_id: turn_id.to_owned(),
                            generation: expected_generation,
                            speaker_bot_id: speaker_bot_id.map(str::to_owned),
                        },
                    ));
                }

                g.pending_frames.push_back(VoiceFrame {
                    kind: VoiceFrameKind::Output,
                    generation: expected_generation,
                    sequence: seq,
                    timestamp_ms: ts_ms,
                    payload: opus_packet,
                });
                enqueued += 1;
            }
            self.drain_within_lead_locked(&mut g);
        }

        Ok(enqueued)
    }

    /// Flush any partial trailing 24kHz PCM frame (< 480 samples) by zero-padding to 20ms.
    pub async fn flush_pcm_tail(
        &self,
        expected_generation: u32,
        turn_id: &str,
        speaker_bot_id: Option<&str>,
    ) -> Result<u32, OpusCodecError> {
        let mut g = self.inner.lock().await;
        if g.generation != expected_generation {
            return Ok(0);
        }
        if !g.pcm_remainder.is_empty() {
            let mut padded = std::mem::take(&mut g.pcm_remainder);
            padded.resize(OPUS_OUTPUT_FRAME_SAMPLES_24K, 0);
            let opus_packet = g.encoder.encode_frame(&padded)?;
            g.next_sequence = g.next_sequence.saturating_add(1);
            let seq = g.next_sequence;
            if !g.has_sent_audio_in_gen {
                g.has_sent_audio_in_gen = true;
                g.speaking_active = true;
                g.last_ack_progress_at = Instant::now();
                let _ =
                    self.out_tx
                        .send(OutboundWsItem::Control(VoiceServerPayload::AudioStarted {
                            turn_id: turn_id.to_owned(),
                            generation: expected_generation,
                            speaker_bot_id: speaker_bot_id.map(str::to_owned),
                        }));
            }
            g.pending_frames.push_back(VoiceFrame {
                kind: VoiceFrameKind::Output,
                generation: expected_generation,
                sequence: seq,
                timestamp_ms: seq.saturating_mul(VOICE_FRAME_MS),
                payload: opus_packet,
            });
        }
        self.drain_within_lead_locked(&mut g);
        Ok(g.next_sequence)
    }

    /// Wait until client `playback.ack` reaches `target_sequence` for `expected_generation`
    /// (used by `onAudible` subtitle sync in group & single voice calls, `FP-069`).
    ///
    /// - Pauses timeout accounting while `output.hold` is active.
    /// - Returns `true` when playback caught up, or `false` if generation changed / timed out.
    pub async fn wait_for_playback(
        &self,
        expected_generation: u32,
        target_sequence: u32,
        timeout_ms: u64,
    ) -> bool {
        if target_sequence == 0 {
            return true;
        }
        let max_wait = Duration::from_millis(timeout_ms.max(200));
        let mut active_elapsed = Duration::ZERO;
        let mut last_tick = Instant::now();

        loop {
            let (done, stale, held) = {
                let g = self.inner.lock().await;
                if g.generation != expected_generation {
                    (false, true, false)
                } else if g.acked_sequence >= target_sequence {
                    (true, false, g.held)
                } else {
                    (false, false, g.held)
                }
            };
            if stale {
                return false;
            }
            if done {
                return true;
            }

            let now = Instant::now();
            if !held {
                active_elapsed += now.saturating_duration_since(last_tick);
                if active_elapsed >= max_wait {
                    return false;
                }
            }
            last_tick = now;

            let _ =
                tokio::time::timeout(Duration::from_millis(40), self.ack_notify.notified()).await;
        }
    }

    pub async fn mark_completed_if_same_gen(&self, expected_generation: u32) {
        let mut g = self.inner.lock().await;
        if g.generation == expected_generation && g.speaking_active {
            g.speaking_active = false;
            let _ = self
                .out_tx
                .send(OutboundWsItem::Control(VoiceServerPayload::AudioStopped {
                    generation: expected_generation,
                    reason: AudioStopReason::Completed,
                }));
        }
    }

    fn drain_within_lead_locked(&self, g: &mut MediaQueueInner) {
        if g.held {
            return;
        }
        while let Some(front) = g.pending_frames.front() {
            let lead = front.sequence.saturating_sub(g.acked_sequence);
            if lead > MAX_LEAD_FRAMES {
                break;
            }
            if let Some(frame) = g.pending_frames.pop_front()
                && let Ok(encoded) = frame.encode()
            {
                g.sent_max_sequence = g.sent_max_sequence.max(frame.sequence);
                let _ = self.out_tx.send(OutboundWsItem::AudioFrame(encoded));
            }
        }
    }
}
