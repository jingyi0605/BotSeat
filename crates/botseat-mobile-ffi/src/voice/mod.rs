//! Real-time full-duplex Opus voice engine (`botseat-voice.v1`) and lock-free SPSC
//! C-ABI PCM ring buffers (`Spec 014` §2.3.3, §4.2.2, `tasks.md` 4.2).
//!
//! Architecture invariants:
//! - PCM audio hot path stays strictly between native OS audio callbacks (iOS `AVAudioEngine` /
//!   Android `AudioRecord` & `AudioTrack`) and Rust lock-free SPSC ring buffers via C-ABI
//!   (`botseat_voice_ring_write_uplink`, `botseat_voice_ring_read_downlink`, `botseat_voice_ring_release`).
//! - Flutter / Dart receives ONLY low-frequency state, RMS energy, transcripts, and errors.
//! - Uses `botseat_core::voice::VoiceFrame` 18-byte big-endian binary frames (`0x4F56` magic,
//!   48kHz mono 20ms uplink / 24kHz mono 20ms downlink, Opus payload `<= 1275` bytes).
//! - Instant barge-in drops every downlink frame whose `generation <= stopped_generation`.

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use botseat_core::voice::{
    VOICE_INPUT_SAMPLE_RATE, VOICE_MAX_OPUS_PACKET_BYTES, VOICE_OUTPUT_SAMPLE_RATE,
    VOICE_PROTOCOL_VERSION, VOICE_SUBPROTOCOL, VoiceClientEnvelope, VoiceClientPayload,
    VoiceFeature, VoiceFrame, VoiceFrameKind, VoiceInputMode, VoiceServerEnvelope,
    VoiceServerPayload, calculate_pcm16_rms,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::MobileError;
use crate::http_client::MobileHttpClient;
use crate::types::MobileSpaceSession;

pub const OPUS_UPLINK_SAMPLES_48K: usize = (VOICE_INPUT_SAMPLE_RATE as usize) * 20 / 1000; // 960
pub const OPUS_DOWNLINK_SAMPLES_24K: usize = (VOICE_OUTPUT_SAMPLE_RATE as usize) * 20 / 1000; // 480
const RING_CAPACITY_UPLINK: usize = 32_768; // Power of 2 (~682ms @ 48kHz)
const RING_CAPACITY_DOWNLINK: usize = 32_768; // Power of 2 (~1.36s @ 24kHz)

// -----------------------------------------------------------------------------
// Native `libopus` FFI Wrapper
// -----------------------------------------------------------------------------

#[cfg(botseat_native_libopus)]
mod opus_ffi {
    use std::ffi::c_int;

    #[repr(C)]
    pub struct OpusEncoder {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct OpusDecoder {
        _private: [u8; 0],
    }

    pub const OPUS_APPLICATION_VOIP: c_int = 2048;

    unsafe extern "C" {
        pub fn opus_encoder_create(
            fs: i32,
            channels: c_int,
            application: c_int,
            error: *mut c_int,
        ) -> *mut OpusEncoder;
        pub fn opus_encoder_destroy(st: *mut OpusEncoder);
        pub fn opus_encode(
            st: *mut OpusEncoder,
            pcm: *const i16,
            frame_size: c_int,
            data: *mut u8,
            max_data_bytes: i32,
        ) -> i32;

        pub fn opus_decoder_create(fs: i32, channels: c_int, error: *mut c_int)
        -> *mut OpusDecoder;
        pub fn opus_decoder_destroy(st: *mut OpusDecoder);
        pub fn opus_decode(
            st: *mut OpusDecoder,
            data: *const u8,
            len: i32,
            pcm: *mut i16,
            frame_size: c_int,
            decode_fec: c_int,
        ) -> c_int;
    }
}

/// 48kHz mono 20ms VoIP Opus encoder.
pub struct MobileOpusEncoder {
    #[cfg(botseat_native_libopus)]
    raw: *mut opus_ffi::OpusEncoder,
    sample_rate: u32,
    #[cfg_attr(not(botseat_native_libopus), allow(dead_code))]
    frame_samples: usize,
}

unsafe impl Send for MobileOpusEncoder {}

impl MobileOpusEncoder {
    pub fn new(sample_rate: u32) -> Result<Self, MobileError> {
        let frame_samples = (sample_rate as usize) * 20 / 1000;
        #[cfg(botseat_native_libopus)]
        {
            let mut err: std::ffi::c_int = 0;
            let raw = unsafe {
                opus_ffi::opus_encoder_create(
                    sample_rate as i32,
                    1,
                    opus_ffi::OPUS_APPLICATION_VOIP,
                    &mut err,
                )
            };
            if raw.is_null() || err != 0 {
                return Err(MobileError::internal(
                    "voice_codec_unavailable",
                    format!("opus_encoder_create({sample_rate}Hz) failed with error {err}"),
                ));
            }
            Ok(Self {
                raw,
                sample_rate,
                frame_samples,
            })
        }
        #[cfg(not(botseat_native_libopus))]
        {
            let _ = (sample_rate, frame_samples);
            Err(MobileError::internal(
                "voice_codec_unavailable",
                "Native libopus was not linked into this mobile binary (set BOTSEAT_OPUS_LIB_DIR)",
            ))
        }
    }

    pub fn new_48k_uplink() -> Result<Self, MobileError> {
        Self::new(VOICE_INPUT_SAMPLE_RATE)
    }

    pub fn is_native_libopus() -> bool {
        cfg!(botseat_native_libopus)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn encode_frame(&mut self, pcm: &[i16]) -> Result<Vec<u8>, MobileError> {
        if pcm.len() != self.frame_samples {
            return Err(MobileError::validation(
                "invalid_pcm_frame_len",
                "语音帧长度不符合 20ms 约束。",
                format!(
                    "expected {} PCM samples, got {}",
                    self.frame_samples,
                    pcm.len()
                ),
            ));
        }
        #[cfg(botseat_native_libopus)]
        {
            let mut out = vec![0u8; VOICE_MAX_OPUS_PACKET_BYTES];
            let written = unsafe {
                opus_ffi::opus_encode(
                    self.raw,
                    pcm.as_ptr(),
                    self.frame_samples as std::ffi::c_int,
                    out.as_mut_ptr(),
                    out.len() as i32,
                )
            };
            if written <= 0 {
                return Err(MobileError::internal(
                    "voice_encode_failed",
                    format!("opus_encode returned {written}"),
                ));
            }
            out.truncate(written as usize);
            Ok(out)
        }
        #[cfg(not(botseat_native_libopus))]
        {
            Err(MobileError::internal(
                "voice_codec_unavailable",
                "Native libopus is not linked",
            ))
        }
    }
}

impl Drop for MobileOpusEncoder {
    fn drop(&mut self) {
        #[cfg(botseat_native_libopus)]
        if !self.raw.is_null() {
            unsafe { opus_ffi::opus_encoder_destroy(self.raw) };
        }
    }
}

/// 24kHz mono 20ms Opus decoder.
pub struct MobileOpusDecoder {
    #[cfg(botseat_native_libopus)]
    raw: *mut opus_ffi::OpusDecoder,
    sample_rate: u32,
    #[cfg_attr(not(botseat_native_libopus), allow(dead_code))]
    frame_samples: usize,
}

unsafe impl Send for MobileOpusDecoder {}

impl MobileOpusDecoder {
    pub fn new(sample_rate: u32) -> Result<Self, MobileError> {
        let frame_samples = (sample_rate as usize) * 20 / 1000;
        #[cfg(botseat_native_libopus)]
        {
            let mut err: std::ffi::c_int = 0;
            let raw = unsafe { opus_ffi::opus_decoder_create(sample_rate as i32, 1, &mut err) };
            if raw.is_null() || err != 0 {
                return Err(MobileError::internal(
                    "voice_codec_unavailable",
                    format!("opus_decoder_create({sample_rate}Hz) failed with error {err}"),
                ));
            }
            Ok(Self {
                raw,
                sample_rate,
                frame_samples,
            })
        }
        #[cfg(not(botseat_native_libopus))]
        {
            let _ = (sample_rate, frame_samples);
            Err(MobileError::internal(
                "voice_codec_unavailable",
                "Native libopus was not linked into this mobile binary (set BOTSEAT_OPUS_LIB_DIR)",
            ))
        }
    }

    pub fn new_24k_downlink() -> Result<Self, MobileError> {
        Self::new(VOICE_OUTPUT_SAMPLE_RATE)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn decode_packet(&mut self, packet: &[u8]) -> Result<Vec<i16>, MobileError> {
        if packet.is_empty() || packet.len() > VOICE_MAX_OPUS_PACKET_BYTES {
            return Err(MobileError::validation(
                "invalid_opus_packet",
                "收到非法长度的 Opus 音频包。",
                format!("invalid opus packet size {}", packet.len()),
            ));
        }
        #[cfg(botseat_native_libopus)]
        {
            let mut out = vec![0i16; self.frame_samples];
            let decoded = unsafe {
                opus_ffi::opus_decode(
                    self.raw,
                    packet.as_ptr(),
                    packet.len() as i32,
                    out.as_mut_ptr(),
                    self.frame_samples as std::ffi::c_int,
                    0,
                )
            };
            if decoded < 0 {
                return Err(MobileError::internal(
                    "voice_decode_failed",
                    format!("opus_decode returned {decoded}"),
                ));
            }
            out.truncate(decoded as usize);
            Ok(out)
        }
        #[cfg(not(botseat_native_libopus))]
        {
            Err(MobileError::internal(
                "voice_codec_unavailable",
                "Native libopus is not linked",
            ))
        }
    }
}

impl Drop for MobileOpusDecoder {
    fn drop(&mut self) {
        #[cfg(botseat_native_libopus)]
        if !self.raw.is_null() {
            unsafe { opus_ffi::opus_decoder_destroy(self.raw) };
        }
    }
}

// -----------------------------------------------------------------------------
// Lock-Free Single-Producer Single-Consumer (SPSC) PCM Ring Buffer + C-ABI
// -----------------------------------------------------------------------------

/// Wait-free SPSC ring buffer for `i16` PCM samples (zero heap allocation in audio callbacks).
///
/// Single-writer ownership invariants:
/// - `head` is mutated ONLY by the single producer (`write`).
/// - `tail` and `observed_flush_epoch` are mutated ONLY by the single consumer (`read`).
/// - Any thread may call `request_flush()` to bump `flush_epoch`; the consumer observes the
///   new epoch on its next `read()` and safely advances `tail = head` without racing.
pub(crate) struct SpscPcmRing {
    buf: Box<[std::cell::UnsafeCell<i16>]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
    flush_epoch: AtomicU64,
    observed_flush_epoch: AtomicU64,
}

unsafe impl Send for SpscPcmRing {}
unsafe impl Sync for SpscPcmRing {}

impl SpscPcmRing {
    pub fn with_power_of_two_capacity(cap: usize) -> Self {
        assert!(cap.is_power_of_two() && cap >= 64);
        let mut vec = Vec::with_capacity(cap);
        for _ in 0..cap {
            vec.push(std::cell::UnsafeCell::new(0));
        }
        Self {
            buf: vec.into_boxed_slice(),
            mask: cap - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            flush_epoch: AtomicU64::new(0),
            observed_flush_epoch: AtomicU64::new(0),
        }
    }

    pub fn write(&self, samples: &[i16]) -> usize {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let used = head.wrapping_sub(tail);
        let free = self.buf.len().saturating_sub(used);
        let n = samples.len().min(free);
        for (i, &s) in samples.iter().take(n).enumerate() {
            let slot = (head.wrapping_add(i)) & self.mask;
            unsafe {
                *self.buf[slot].get() = s;
            }
        }
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }

    pub fn read(&self, out: &mut [i16]) -> usize {
        let req_epoch = self.flush_epoch.load(Ordering::Acquire);
        let obs_epoch = self.observed_flush_epoch.load(Ordering::Relaxed);
        if req_epoch != obs_epoch {
            // Only the consumer advances `tail`, guaranteeing `head.wrapping_sub(tail) <= cap`.
            let head = self.head.load(Ordering::Acquire);
            self.tail.store(head, Ordering::Release);
            self.observed_flush_epoch
                .store(req_epoch, Ordering::Relaxed);
            return 0;
        }
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let available = head.wrapping_sub(tail);
        let n = out.len().min(available);
        for (i, dst) in out.iter_mut().take(n).enumerate() {
            let slot = (tail.wrapping_add(i)) & self.mask;
            unsafe {
                *dst = *self.buf[slot].get();
            }
        }
        self.tail.store(tail.wrapping_add(n), Ordering::Release);
        n
    }

    /// Requests a wait-free consumer-side flush without mutating `tail` from non-consumer threads.
    pub fn request_flush(&self) {
        self.flush_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub fn available(&self) -> usize {
        if self.flush_epoch.load(Ordering::Acquire)
            != self.observed_flush_epoch.load(Ordering::Relaxed)
        {
            return 0;
        }
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        head.wrapping_sub(tail)
    }
}

pub(crate) struct VoiceAudioRingPair {
    pub(crate) uplink_48k: SpscPcmRing,
    pub(crate) downlink_24k: SpscPcmRing,
    pub(crate) closed: AtomicBool,
}

impl VoiceAudioRingPair {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            uplink_48k: SpscPcmRing::with_power_of_two_capacity(RING_CAPACITY_UPLINK),
            downlink_24k: SpscPcmRing::with_power_of_two_capacity(RING_CAPACITY_DOWNLINK),
            closed: AtomicBool::new(false),
        })
    }
}

const MAX_RING_SLOTS: usize = 64;
const SLOT_INDEX_MASK: u64 = (MAX_RING_SLOTS as u64) - 1;
const HANDLE_RELEASING: u64 = u64::MAX;
const CLOSING_BIT: usize = 1usize << (usize::BITS - 1);
const MAX_C_ABI_SAMPLES: usize = (isize::MAX as usize) / std::mem::size_of::<i16>();

struct LockFreeRingSlot {
    handle: AtomicU64,
    ptr: AtomicPtr<VoiceAudioRingPair>,
    in_flight: AtomicUsize,
}

impl LockFreeRingSlot {
    const fn empty() -> Self {
        Self {
            handle: AtomicU64::new(0),
            ptr: AtomicPtr::new(ptr::null_mut()),
            in_flight: AtomicUsize::new(0),
        }
    }
}

static RING_SLOTS: [LockFreeRingSlot; MAX_RING_SLOTS] =
    [const { LockFreeRingSlot::empty() }; MAX_RING_SLOTS];
static NEXT_RING_GEN: AtomicU64 = AtomicU64::new(1);

/// Registers `pair` in a fixed lock-free slot table. Returns `0` only if all 64 slots are active.
pub(crate) fn register_audio_ring(pair: Arc<VoiceAudioRingPair>) -> u64 {
    let raw = Arc::into_raw(pair) as *mut VoiceAudioRingPair;
    for (idx, slot) in RING_SLOTS.iter().enumerate() {
        if slot
            .handle
            .compare_exchange(0, HANDLE_RELEASING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let generation = NEXT_RING_GEN.fetch_add(1, Ordering::Relaxed);
            // Guarantee non-zero handle that never collides with HANDLE_RELEASING.
            let handle = ((generation & 0x00FF_FFFF_FFFF_FFFF) << 6) | (idx as u64);
            let handle = if handle == 0 || handle == HANDLE_RELEASING {
                (1u64 << 6) | (idx as u64)
            } else {
                handle
            };
            slot.ptr.store(raw, Ordering::Release);
            // Never reset `in_flight` via store(0): stale callbacks may still be
            // finishing their paired fetch_add(1)/fetch_sub(1) on this slot.
            slot.handle.store(handle, Ordering::SeqCst);
            return handle;
        }
    }
    // Table full: reclaim the Arc immediately without leaking.
    unsafe {
        drop(Arc::from_raw(raw));
    }
    0
}

/// Lock-free, allocation-free borrow of an active slot for real-time OS audio callbacks.
/// Never takes a Mutex and never drops the `Arc` on the audio thread.
#[inline]
fn with_audio_ring_rt<F, R>(handle: u64, default: R, f: F) -> R
where
    F: FnOnce(&VoiceAudioRingPair) -> R,
{
    if handle == 0 || handle == HANDLE_RELEASING {
        return default;
    }
    let idx = (handle & SLOT_INDEX_MASK) as usize;
    let slot = &RING_SLOTS[idx];
    if slot.handle.load(Ordering::Acquire) != handle {
        return default;
    }
    // SeqCst Dekker pair with `botseat_voice_ring_release`:
    //   callback: fetch_add(in_flight, SeqCst) -> load(handle, SeqCst)
    //   release:  CAS(handle -> HANDLE_RELEASING, SeqCst) -> fetch_or(in_flight, CLOSING_BIT, SeqCst)
    // Guarantees that either release observes our in-flight count before draining,
    // or we observe handle != expected / CLOSING_BIT and exit before reading `ptr`.
    let prev = slot.in_flight.fetch_add(1, Ordering::SeqCst);
    if (prev & CLOSING_BIT) != 0 || slot.handle.load(Ordering::SeqCst) != handle {
        slot.in_flight.fetch_sub(1, Ordering::Release);
        return default;
    }
    let ptr = slot.ptr.load(Ordering::Acquire);
    let result = if !ptr.is_null() {
        let ring = unsafe { &*ptr };
        if ring.closed.load(Ordering::Acquire) {
            default
        } else {
            f(ring)
        }
    } else {
        default
    };
    slot.in_flight.fetch_sub(1, Ordering::Release);
    result
}

/// Native audio capture thread writes 48kHz mono `i16` PCM directly into Rust uplink ring.
/// Wait-free, zero-Mutex, panic-safe across the C ABI boundary.
///
/// # Safety
/// `samples_48k` must be valid for `sample_count` contiguous `i16` values (or null if `sample_count == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn botseat_voice_ring_write_uplink(
    ring_handle: u64,
    samples_48k: *const i16,
    sample_count: usize,
) -> usize {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if samples_48k.is_null() || sample_count == 0 || sample_count > MAX_C_ABI_SAMPLES {
            return 0;
        }
        let slice = unsafe { std::slice::from_raw_parts(samples_48k, sample_count) };
        with_audio_ring_rt(ring_handle, 0, |ring| ring.uplink_48k.write(slice))
    }))
    .unwrap_or(0)
}

/// Native audio playback thread reads 24kHz mono `i16` PCM directly from Rust downlink ring.
/// Automatically zero-fills any underrun tail to prevent pops/clicks.
/// Wait-free, zero-Mutex, panic-safe across the C ABI boundary.
///
/// # Safety
/// `out_samples_24k` must be valid for writing `sample_count` contiguous `i16` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn botseat_voice_ring_read_downlink(
    ring_handle: u64,
    out_samples_24k: *mut i16,
    sample_count: usize,
) -> usize {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if out_samples_24k.is_null() || sample_count == 0 || sample_count > MAX_C_ABI_SAMPLES {
            return 0;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(out_samples_24k, sample_count) };
        let read = with_audio_ring_rt(ring_handle, 0, |ring| ring.downlink_24k.read(out));
        if read < sample_count {
            out[read..].fill(0);
        }
        read
    }))
    .unwrap_or(0)
}

/// Releases the C-ABI ring handle from a non-real-time control thread after draining any
/// in-flight real-time callbacks. Panic-safe across the C ABI boundary.
#[unsafe(no_mangle)]
pub extern "C" fn botseat_voice_ring_release(ring_handle: u64) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if ring_handle == 0 || ring_handle == HANDLE_RELEASING {
            return;
        }
        let idx = (ring_handle & SLOT_INDEX_MASK) as usize;
        let slot = &RING_SLOTS[idx];
        if slot
            .handle
            .compare_exchange(
                ring_handle,
                HANDLE_RELEASING,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_err()
        {
            return;
        }
        slot.in_flight.fetch_or(CLOSING_BIT, Ordering::SeqCst);
        let ptr = slot.ptr.load(Ordering::Acquire);
        if !ptr.is_null() {
            unsafe {
                (*ptr).closed.store(true, Ordering::Release);
            }
        }
        // Drain barrier: wait until all active audio callbacks exit `with_audio_ring_rt`.
        while slot.in_flight.load(Ordering::Acquire) != CLOSING_BIT {
            std::hint::spin_loop();
            std::thread::yield_now();
        }
        let raw = slot.ptr.swap(ptr::null_mut(), Ordering::AcqRel);
        if !raw.is_null() {
            unsafe {
                drop(Arc::from_raw(raw));
            }
        }
        // Clear ONLY CLOSING_BIT (never store(0)) before releasing handle=0 so late
        // callbacks' paired fetch_add(1)/fetch_sub(1) can never underflow.
        slot.in_flight.fetch_and(!CLOSING_BIT, Ordering::AcqRel);
        slot.handle.store(0, Ordering::Release);
    }));
}

// -----------------------------------------------------------------------------
// FFI DTOs & Real-Time Voice Session Manager (`/api/v0/voice/sessions`)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartLiveVoiceRequest {
    pub conversation_id: String,
    pub bot_ids: Vec<String>,
    pub input_mode: String, // "open_mic" | "push_to_talk"
    pub end_silence_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceSessionHandleDto {
    pub session_id: String,
    pub ring_handle: u64,
    pub stream_path: String,
    pub uplink_sample_rate: u32,
    pub downlink_sample_rate: u32,
    pub native_libopus: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveVoiceEvent {
    pub session_id: String,
    pub state: String, // "connecting" | "listening" | "speaking" | "thinking" | "interrupted" | "ended" | "error"
    pub uplink_rms: f32,
    pub downlink_rms: f32,
    pub generation: u32,
    pub speaker_bot_id: Option<String>,
    pub transcript_text: Option<String>,
    pub is_final_transcript: bool,
    pub error_message: Option<String>,
}

enum VoiceControlMsg {
    Mute(bool),
    PttStart,
    PttEnd,
    PttCancel,
    InputMode(VoiceInputMode),
    BargeIn,
    AudioInterruption(String),
}

struct ActiveVoiceSession {
    ring_handle: u64,
    ring: Arc<VoiceAudioRingPair>,
    cancel: CancellationToken,
    ctrl_tx: mpsc::UnboundedSender<VoiceControlMsg>,
    current_downlink_generation: Arc<AtomicU32>,
    stopped_generation: Arc<AtomicU32>,
}

pub struct MobileVoiceManager {
    active: Mutex<Option<ActiveVoiceSession>>,
    events_tx: broadcast::Sender<LiveVoiceEvent>,
}

impl Default for MobileVoiceManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MobileVoiceManager {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            active: Mutex::new(None),
            events_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LiveVoiceEvent> {
        self.events_tx.subscribe()
    }

    pub async fn start_session(
        &self,
        http: &MobileHttpClient,
        session: &MobileSpaceSession,
        token: Option<&str>,
        client_platform: &str,
        client_instance_id: &str,
        req: StartLiveVoiceRequest,
    ) -> Result<VoiceSessionHandleDto, MobileError> {
        let token = token.ok_or_else(|| {
            MobileError::auth_required(
                "需要登录后才能发起实时语音。",
                "Voice requires active token",
            )
        })?;

        // Stop any existing voice session before creating a new one
        self.stop_local_only();

        let primary_bot_id = req.bot_ids.first().cloned().ok_or_else(|| {
            MobileError::validation(
                "missing_voice_bot_id",
                "实时语音需要至少指定一个机器人。",
                "bot_ids must contain at least one bot UUID",
            )
        })?;
        let mut create_body = json!({
            "botId": primary_bot_id,
            "channelId": req.conversation_id,
            "clientPlatform": client_platform,
            "clientInstanceId": client_instance_id,
        });
        if req.bot_ids.len() > 1
            && let Some(obj) = create_body.as_object_mut()
        {
            obj.insert("participantBotIds".to_owned(), json!(req.bot_ids));
        }

        let (_status, created) = http
            .request_json(
                session,
                Some(token),
                reqwest::Method::POST,
                "/api/v0/voice/sessions",
                Some(&create_body),
                Duration::from_secs(20),
            )
            .await?;

        let session_id = created
            .get("sessionId")
            .or_else(|| created.get("id"))
            .or_else(|| created.get("session").and_then(|s| s.get("id")))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                MobileError::internal("invalid_voice_session", "Server response missing sessionId")
            })?
            .to_owned();

        let stream_path = created
            .get("streamPath")
            .or_else(|| created.get("path"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("/api/v0/voice/sessions/{session_id}/stream"));

        let protocols: Vec<String> = created
            .get("protocols")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| {
                let mut p = vec![VOICE_SUBPROTOCOL.to_owned()];
                if let Some(t) = created.get("ticket").and_then(Value::as_str) {
                    if t.starts_with("ticket.") {
                        p.push(t.to_owned());
                    } else {
                        p.push(format!("ticket.{t}"));
                    }
                }
                p
            });

        let ring = VoiceAudioRingPair::new();
        let ring_handle = register_audio_ring(Arc::clone(&ring));
        if ring_handle == 0 {
            return Err(MobileError::internal(
                "voice_ring_slots_exhausted",
                "All audio ring buffer slots are in use",
            ));
        }
        let cancel = CancellationToken::new();
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let current_downlink_generation = Arc::new(AtomicU32::new(0));
        let stopped_generation = Arc::new(AtomicU32::new(0));
        let initial_input_mode = if req.input_mode == "push_to_talk" || req.input_mode == "hold" {
            VoiceInputMode::Hold
        } else {
            VoiceInputMode::Open
        };

        let ws_url = build_ws_url(&session.server_url, &stream_path)?;
        let events_tx = self.events_tx.clone();
        let sid_clone = session_id.clone();
        let ring_clone = Arc::clone(&ring);
        let cancel_clone = cancel.clone();
        let cur_gen_clone = Arc::clone(&current_downlink_generation);
        let stopped_gen_clone = Arc::clone(&stopped_generation);

        let _ = events_tx.send(LiveVoiceEvent {
            session_id: session_id.clone(),
            state: "connecting".to_owned(),
            uplink_rms: 0.0,
            downlink_rms: 0.0,
            generation: 0,
            speaker_bot_id: None,
            transcript_text: None,
            is_final_transcript: false,
            error_message: None,
        });

        tokio::spawn(async move {
            run_voice_ws_loop(
                sid_clone,
                ws_url,
                protocols,
                initial_input_mode,
                ring_clone,
                ctrl_rx,
                cur_gen_clone,
                stopped_gen_clone,
                events_tx,
                cancel_clone,
            )
            .await;
        });

        {
            let mut g = self.active.lock().unwrap_or_else(|e| e.into_inner());
            *g = Some(ActiveVoiceSession {
                ring_handle,
                ring,
                cancel,
                ctrl_tx,
                current_downlink_generation,
                stopped_generation,
            });
        }

        Ok(VoiceSessionHandleDto {
            session_id,
            ring_handle,
            stream_path,
            uplink_sample_rate: VOICE_INPUT_SAMPLE_RATE,
            downlink_sample_rate: VOICE_OUTPUT_SAMPLE_RATE,
            native_libopus: MobileOpusEncoder::is_native_libopus(),
        })
    }

    pub async fn stop_session(
        &self,
        http: &MobileHttpClient,
        session: &MobileSpaceSession,
        token: Option<&str>,
        session_id: &str,
    ) -> Result<(), MobileError> {
        self.stop_local_only();
        if let Some(tok) = token {
            let path = format!("/api/v0/voice/sessions/{session_id}");
            let _ = http
                .request_json(
                    session,
                    Some(tok),
                    reqwest::Method::DELETE,
                    &path,
                    None,
                    Duration::from_secs(10),
                )
                .await;
        }
        let _ = self.events_tx.send(LiveVoiceEvent {
            session_id: session_id.to_owned(),
            state: "ended".to_owned(),
            uplink_rms: 0.0,
            downlink_rms: 0.0,
            generation: 0,
            speaker_bot_id: None,
            transcript_text: None,
            is_final_transcript: false,
            error_message: None,
        });
        Ok(())
    }

    pub fn control_action(&self, action: &str, _value_u32: Option<u32>) -> Result<(), MobileError> {
        let g = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let Some(active) = g.as_ref() else {
            return Err(MobileError::validation(
                "voice_session_inactive",
                "当前没有进行中的实时语音会话。",
                "No active voice session",
            ));
        };
        let msg = match action {
            "mute" => VoiceControlMsg::Mute(true),
            "unmute" => VoiceControlMsg::Mute(false),
            "ptt_start" => VoiceControlMsg::PttStart,
            "ptt_end" => VoiceControlMsg::PttEnd,
            "ptt_cancel" => VoiceControlMsg::PttCancel,
            "input_mode_open" => VoiceControlMsg::InputMode(VoiceInputMode::Open),
            "input_mode_hold" => VoiceControlMsg::InputMode(VoiceInputMode::Hold),
            "barge_in" => {
                let current_gen = active.current_downlink_generation.load(Ordering::Acquire);
                if current_gen > 0 {
                    active
                        .stopped_generation
                        .fetch_max(current_gen, Ordering::AcqRel);
                }
                active.ring.downlink_24k.request_flush();
                VoiceControlMsg::BargeIn
            }
            other => {
                return Err(MobileError::validation(
                    "unknown_voice_action",
                    "不支持的语音控制动作。",
                    format!("Unknown voice action: {other}"),
                ));
            }
        };
        let _ = active.ctrl_tx.send(msg);
        Ok(())
    }

    pub fn notify_audio_interruption(&self, kind: &str) -> Result<(), MobileError> {
        let g = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = g.as_ref() {
            if kind == "began" {
                let current_gen = active.current_downlink_generation.load(Ordering::Acquire);
                if current_gen > 0 {
                    active
                        .stopped_generation
                        .fetch_max(current_gen, Ordering::AcqRel);
                }
                active.ring.downlink_24k.request_flush();
            }
            let _ = active
                .ctrl_tx
                .send(VoiceControlMsg::AudioInterruption(kind.to_owned()));
        }
        Ok(())
    }

    fn stop_local_only(&self) {
        let prev = {
            let mut g = self.active.lock().unwrap_or_else(|e| e.into_inner());
            g.take()
        };
        if let Some(old) = prev {
            old.cancel.cancel();
            old.ring.closed.store(true, Ordering::Release);
            botseat_voice_ring_release(old.ring_handle);
        }
    }
}

fn build_ws_url(server_url: &str, stream_path: &str) -> Result<String, MobileError> {
    let trimmed = server_url.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        return Err(MobileError::validation(
            "invalid_server_url",
            "无效的服务端地址。",
            format!("server_url must be http:// or https://: {server_url}"),
        ));
    };
    let clean_path = if stream_path.starts_with('/') {
        stream_path.to_owned()
    } else {
        format!("/{stream_path}")
    };
    Ok(format!("{ws_base}{clean_path}"))
}

fn encode_client_envelope(
    session_id: &str,
    client_seq: &mut u64,
    payload: VoiceClientPayload,
) -> Option<String> {
    *client_seq += 1;
    let env = VoiceClientEnvelope {
        version: VOICE_PROTOCOL_VERSION,
        session_id: session_id.to_owned(),
        sequence: *client_seq,
        payload,
    };
    serde_json::to_string(&env).ok()
}

#[allow(clippy::too_many_arguments)]
async fn run_voice_ws_loop(
    session_id: String,
    ws_url: String,
    protocols: Vec<String>,
    initial_input_mode: VoiceInputMode,
    ring: Arc<VoiceAudioRingPair>,
    mut ctrl_rx: mpsc::UnboundedReceiver<VoiceControlMsg>,
    current_downlink_generation: Arc<AtomicU32>,
    stopped_generation: Arc<AtomicU32>,
    events_tx: broadcast::Sender<LiveVoiceEvent>,
    cancel: CancellationToken,
) {
    let mut encoder = match MobileOpusEncoder::new_48k_uplink() {
        Ok(e) => e,
        Err(err) => {
            let _ = events_tx.send(LiveVoiceEvent {
                session_id,
                state: "error".to_owned(),
                uplink_rms: 0.0,
                downlink_rms: 0.0,
                generation: 0,
                speaker_bot_id: None,
                transcript_text: None,
                is_final_transcript: false,
                error_message: Some(err.user_message_en),
            });
            return;
        }
    };
    let mut decoder = match MobileOpusDecoder::new_24k_downlink() {
        Ok(d) => d,
        Err(err) => {
            let _ = events_tx.send(LiveVoiceEvent {
                session_id,
                state: "error".to_owned(),
                uplink_rms: 0.0,
                downlink_rms: 0.0,
                generation: 0,
                speaker_bot_id: None,
                transcript_text: None,
                is_final_transcript: false,
                error_message: Some(err.user_message_en),
            });
            return;
        }
    };

    let mut req = match ws_url.into_client_request() {
        Ok(r) => r,
        Err(err) => {
            let _ = events_tx.send(LiveVoiceEvent {
                session_id,
                state: "error".to_owned(),
                uplink_rms: 0.0,
                downlink_rms: 0.0,
                generation: 0,
                speaker_bot_id: None,
                transcript_text: None,
                is_final_transcript: false,
                error_message: Some(err.to_string()),
            });
            return;
        }
    };
    if !protocols.is_empty()
        && let Ok(hdr) = protocols.join(", ").parse()
    {
        req.headers_mut().insert("Sec-WebSocket-Protocol", hdr);
    }

    let ws_stream = match tokio::select! {
        biased;
        _ = cancel.cancelled() => return,
        res = connect_async(req) => res,
    } {
        Ok((s, _)) => s,
        Err(err) => {
            let _ = events_tx.send(LiveVoiceEvent {
                session_id,
                state: "error".to_owned(),
                uplink_rms: 0.0,
                downlink_rms: 0.0,
                generation: 0,
                speaker_bot_id: None,
                transcript_text: None,
                is_final_transcript: false,
                error_message: Some(format!("Voice WebSocket failed: {err}")),
            });
            return;
        }
    };

    let (mut ws_write, mut ws_read) = ws_stream.split();
    let mut client_seq: u64 = 0;

    // 1. Mandatory `botseat-voice.v1` handshake: send `hello` BEFORE any binary Opus frame.
    if let Some(hello_txt) = encode_client_envelope(
        &session_id,
        &mut client_seq,
        VoiceClientPayload::Hello {
            echo_cancellation: true,
            features: Some(vec![VoiceFeature::PauseOutput, VoiceFeature::PushToTalk]),
            input_mode: Some(initial_input_mode),
        },
    ) {
        if let Err(err) = ws_write.send(WsMessage::Text(hello_txt.into())).await {
            let _ = events_tx.send(LiveVoiceEvent {
                session_id,
                state: "error".to_owned(),
                uplink_rms: 0.0,
                downlink_rms: 0.0,
                generation: 0,
                speaker_bot_id: None,
                transcript_text: None,
                is_final_transcript: false,
                error_message: Some(format!("Voice handshake send failed: {err}")),
            });
            return;
        }
    }

    let mut handshake_ready = false;
    let mut active_press_id: Option<String> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut pcm_frame = vec![0i16; OPUS_UPLINK_SAMPLES_48K];
    let mut uplink_seq: u32 = 0;
    let mut muted = false;
    let mut last_acked: Option<(u32, u32)> = None;
    let start_instant = Instant::now();

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                if let Some(txt) = encode_client_envelope(&session_id, &mut client_seq, VoiceClientPayload::Stop) {
                    let _ = ws_write.send(WsMessage::Text(txt.into())).await;
                }
                let _ = ws_write.send(WsMessage::Close(None)).await;
                break;
            }
            Some(ctrl) = ctrl_rx.recv() => {
                match ctrl {
                    VoiceControlMsg::Mute(m) => muted = m,
                    VoiceControlMsg::PttStart => {
                        let pid = Uuid::new_v4().to_string();
                        active_press_id = Some(pid.clone());
                        if let Some(txt) = encode_client_envelope(
                            &session_id,
                            &mut client_seq,
                            VoiceClientPayload::PttStart { press_id: pid },
                        ) {
                            let _ = ws_write.send(WsMessage::Text(txt.into())).await;
                        }
                    }
                    VoiceControlMsg::PttEnd => {
                        let pid = active_press_id.take().unwrap_or_else(|| Uuid::new_v4().to_string());
                        if let Some(txt) = encode_client_envelope(
                            &session_id,
                            &mut client_seq,
                            VoiceClientPayload::PttEnd { press_id: pid },
                        ) {
                            let _ = ws_write.send(WsMessage::Text(txt.into())).await;
                        }
                    }
                    VoiceControlMsg::PttCancel => {
                        let pid = active_press_id.take().unwrap_or_else(|| Uuid::new_v4().to_string());
                        if let Some(txt) = encode_client_envelope(
                            &session_id,
                            &mut client_seq,
                            VoiceClientPayload::PttCancel { press_id: pid },
                        ) {
                            let _ = ws_write.send(WsMessage::Text(txt.into())).await;
                        }
                    }
                    VoiceControlMsg::InputMode(mode) => {
                        if let Some(txt) = encode_client_envelope(
                            &session_id,
                            &mut client_seq,
                            VoiceClientPayload::InputMode { mode },
                        ) {
                            let _ = ws_write.send(WsMessage::Text(txt.into())).await;
                        }
                    }
                    VoiceControlMsg::BargeIn => {
                        let cur = current_downlink_generation.load(Ordering::Acquire);
                        if cur > 0 {
                            stopped_generation.fetch_max(cur, Ordering::AcqRel);
                        }
                        ring.downlink_24k.request_flush();
                        if let Some(txt) = encode_client_envelope(
                            &session_id,
                            &mut client_seq,
                            VoiceClientPayload::CancelTurn { turn_id: None },
                        ) {
                            let _ = ws_write.send(WsMessage::Text(txt.into())).await;
                        }
                    }
                    VoiceControlMsg::AudioInterruption(kind) => {
                        muted = kind == "began";
                        if kind == "began" {
                            let cur = current_downlink_generation.load(Ordering::Acquire);
                            if cur > 0 {
                                stopped_generation.fetch_max(cur, Ordering::AcqRel);
                            }
                            ring.downlink_24k.request_flush();
                            if let Some(txt) = encode_client_envelope(
                                &session_id,
                                &mut client_seq,
                                VoiceClientPayload::CancelTurn { turn_id: None },
                            ) {
                                let _ = ws_write.send(WsMessage::Text(txt.into())).await;
                            }
                        }
                    }
                }
            }
            _ = tick.tick() => {
                if handshake_ready && !muted && ring.uplink_48k.available() >= OPUS_UPLINK_SAMPLES_48K {
                    let n = ring.uplink_48k.read(&mut pcm_frame);
                    if n == OPUS_UPLINK_SAMPLES_48K
                        && let Ok(opus_pkt) = encoder.encode_frame(&pcm_frame)
                    {
                        uplink_seq = uplink_seq.wrapping_add(1);
                        let ts = start_instant.elapsed().as_millis() as u32;
                        let frame = VoiceFrame {
                            kind: VoiceFrameKind::Input,
                            generation: current_downlink_generation.load(Ordering::Acquire),
                            sequence: uplink_seq,
                            timestamp_ms: ts,
                            payload: opus_pkt,
                        };
                        if let Ok(encoded) = frame.encode() {
                            let _ = ws_write.send(WsMessage::Binary(encoded.into())).await;
                        }
                        if uplink_seq % 5 == 0 {
                            let rms = calculate_pcm16_rms(&pcm_frame) as f32;
                            let _ = events_tx.send(LiveVoiceEvent {
                                session_id: session_id.clone(),
                                state: "listening".to_owned(),
                                uplink_rms: rms,
                                downlink_rms: 0.0,
                                generation: current_downlink_generation.load(Ordering::Acquire),
                                speaker_bot_id: None,
                                transcript_text: None,
                                is_final_transcript: false,
                                error_message: None,
                            });
                        }
                    }
                }
            }
            maybe_msg = ws_read.next() => {
                let msg = match maybe_msg {
                    Some(Ok(m)) => m,
                    Some(Err(err)) => {
                        let _ = events_tx.send(LiveVoiceEvent {
                            session_id: session_id.clone(),
                            state: "error".to_owned(),
                            uplink_rms: 0.0,
                            downlink_rms: 0.0,
                            generation: current_downlink_generation.load(Ordering::Acquire),
                            speaker_bot_id: None,
                            transcript_text: None,
                            is_final_transcript: false,
                            error_message: Some(format!("Voice WebSocket error: {err}")),
                        });
                        break;
                    }
                    None => {
                        let _ = events_tx.send(LiveVoiceEvent {
                            session_id: session_id.clone(),
                            state: "error".to_owned(),
                            uplink_rms: 0.0,
                            downlink_rms: 0.0,
                            generation: current_downlink_generation.load(Ordering::Acquire),
                            speaker_bot_id: None,
                            transcript_text: None,
                            is_final_transcript: false,
                            error_message: Some("Voice WebSocket closed unexpectedly".to_owned()),
                        });
                        break;
                    }
                };
                match msg {
                    WsMessage::Binary(bytes) => {
                        if let Ok(frame) = VoiceFrame::decode(&bytes)
                            && frame.kind == VoiceFrameKind::Output
                        {
                            current_downlink_generation.fetch_max(frame.generation, Ordering::AcqRel);
                            let stopped = stopped_generation.load(Ordering::Acquire);
                            if should_drop_downlink_frame(frame.generation, stopped) {
                                continue;
                            }
                            if let Ok(pcm_24k) = decoder.decode_packet(&frame.payload) {
                                let _ = ring.downlink_24k.write(&pcm_24k);

                                // Acknowledge downlink playback promptly so server stall watchdog
                                // (`VOICE_PLAYBACK_ACK_STALL_MS = 5000ms`) never closes 1013.
                                let should_ack = match last_acked {
                                    None => true,
                                    Some((g, s)) => g != frame.generation || frame.sequence.wrapping_sub(s) >= 4,
                                };
                                if should_ack {
                                    last_acked = Some((frame.generation, frame.sequence));
                                    if let Some(ack_txt) = encode_client_envelope(
                                        &session_id,
                                        &mut client_seq,
                                        VoiceClientPayload::PlaybackAck {
                                            generation: frame.generation,
                                            frame_sequence: frame.sequence,
                                        },
                                    ) {
                                        let _ = ws_write.send(WsMessage::Text(ack_txt.into())).await;
                                    }
                                }

                                if frame.sequence % 5 == 0 {
                                    let rms = calculate_pcm16_rms(&pcm_24k) as f32;
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "speaking".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: rms,
                                        generation: frame.generation,
                                        speaker_bot_id: None,
                                        transcript_text: None,
                                        is_final_transcript: false,
                                        error_message: None,
                                    });
                                }
                            }
                        }
                    }
                    WsMessage::Text(text) => {
                        if let Ok(env) = serde_json::from_str::<VoiceServerEnvelope>(&text) {
                            match env.payload {
                                VoiceServerPayload::Ready { .. } => {
                                    handshake_ready = true;
                                    if let Some(cr_txt) = encode_client_envelope(
                                        &session_id,
                                        &mut client_seq,
                                        VoiceClientPayload::ClientReady,
                                    ) {
                                        let _ = ws_write.send(WsMessage::Text(cr_txt.into())).await;
                                    }
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "listening".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation: current_downlink_generation.load(Ordering::Acquire),
                                        speaker_bot_id: None,
                                        transcript_text: None,
                                        is_final_transcript: false,
                                        error_message: None,
                                    });
                                }
                                VoiceServerPayload::AudioStarted { generation, speaker_bot_id, .. } => {
                                    current_downlink_generation.fetch_max(generation, Ordering::AcqRel);
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "speaking".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation,
                                        speaker_bot_id,
                                        transcript_text: None,
                                        is_final_transcript: false,
                                        error_message: None,
                                    });
                                }
                                VoiceServerPayload::AudioStopped { generation, .. }
                                | VoiceServerPayload::BargeIn { generation, .. } => {
                                    if generation > 0 {
                                        stopped_generation.fetch_max(generation, Ordering::AcqRel);
                                    }
                                    ring.downlink_24k.request_flush();
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "listening".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation,
                                        speaker_bot_id: None,
                                        transcript_text: None,
                                        is_final_transcript: false,
                                        error_message: None,
                                    });
                                }
                                VoiceServerPayload::OutputHold { generation, .. } => {
                                    ring.downlink_24k.request_flush();
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "listening".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation,
                                        speaker_bot_id: None,
                                        transcript_text: None,
                                        is_final_transcript: false,
                                        error_message: None,
                                    });
                                }
                                VoiceServerPayload::TranscriptPartial { text, is_final, .. }
                                | VoiceServerPayload::TranscriptFinal { text, is_final, .. } => {
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "listening".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation: current_downlink_generation.load(Ordering::Acquire),
                                        speaker_bot_id: None,
                                        transcript_text: Some(text),
                                        is_final_transcript: is_final,
                                        error_message: None,
                                    });
                                }
                                VoiceServerPayload::ReplyMessage {
                                    text,
                                    generation,
                                    speaker_bot_id,
                                    ..
                                } => {
                                    current_downlink_generation.fetch_max(generation, Ordering::AcqRel);
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "speaking".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation,
                                        speaker_bot_id,
                                        transcript_text: Some(text),
                                        is_final_transcript: true,
                                        error_message: None,
                                    });
                                }
                                VoiceServerPayload::Error { code, message, .. } => {
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "error".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation: current_downlink_generation.load(Ordering::Acquire),
                                        speaker_bot_id: None,
                                        transcript_text: None,
                                        is_final_transcript: false,
                                        error_message: Some(format!("{code}: {message}")),
                                    });
                                }
                                VoiceServerPayload::Ended { .. } => {
                                    let _ = events_tx.send(LiveVoiceEvent {
                                        session_id: session_id.clone(),
                                        state: "ended".to_owned(),
                                        uplink_rms: 0.0,
                                        downlink_rms: 0.0,
                                        generation: current_downlink_generation.load(Ordering::Acquire),
                                        speaker_bot_id: None,
                                        transcript_text: None,
                                        is_final_transcript: false,
                                        error_message: None,
                                    });
                                    break;
                                }
                                VoiceServerPayload::SessionState { .. }
                                | VoiceServerPayload::InputModeAck { .. }
                                | VoiceServerPayload::TurnStarted { .. }
                                | VoiceServerPayload::OutputResume { .. }
                                | VoiceServerPayload::ModelStatus { .. }
                                | VoiceServerPayload::ScreenControlState { .. }
                                | VoiceServerPayload::VoiceBackgroundTask { .. }
                                | VoiceServerPayload::TurnCompleted { .. }
                                | VoiceServerPayload::Pong => {}
                            }
                        }
                    }
                    WsMessage::Close(frame) => {
                        let (state, error_message) = match frame {
                            Some(cf)
                                if !matches!(
                                    cf.code,
                                    tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal
                                        | tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away
                                ) =>
                            {
                                let reason = cf.reason.to_string();
                                let msg = if reason.is_empty() {
                                    format!("Voice WebSocket closed ({})", cf.code)
                                } else {
                                    format!("Voice WebSocket closed ({}): {reason}", cf.code)
                                };
                                ("error".to_owned(), Some(msg))
                            }
                            _ => ("ended".to_owned(), None),
                        };
                        let _ = events_tx.send(LiveVoiceEvent {
                            session_id: session_id.clone(),
                            state,
                            uplink_rms: 0.0,
                            downlink_rms: 0.0,
                            generation: current_downlink_generation.load(Ordering::Acquire),
                            speaker_bot_id: None,
                            transcript_text: None,
                            is_final_transcript: false,
                            error_message,
                        });
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Returns `true` when an incoming downlink Opus frame belongs to a stopped/barge-in generation.
pub fn should_drop_downlink_frame(frame_generation: u32, stopped_generation: u32) -> bool {
    stopped_generation > 0 && frame_generation <= stopped_generation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_libopus_roundtrip_and_voice_frame_barge_in_filter() {
        assert!(
            MobileOpusEncoder::is_native_libopus(),
            "Host test build must link real native libopus via pkg-config"
        );
        let mut enc = MobileOpusEncoder::new_48k_uplink().expect("48k encoder");
        let mut dec = MobileOpusDecoder::new(VOICE_INPUT_SAMPLE_RATE).expect("48k decoder");

        // Synthesize 20ms 440Hz sine wave at 48kHz (960 samples)
        let pcm: Vec<i16> = (0..OPUS_UPLINK_SAMPLES_48K)
            .map(|i| {
                let t = i as f32 / VOICE_INPUT_SAMPLE_RATE as f32;
                ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12000.0) as i16
            })
            .collect();

        let packet = enc.encode_frame(&pcm).expect("opus encode");
        assert!(!packet.is_empty() && packet.len() <= VOICE_MAX_OPUS_PACKET_BYTES);

        let frame = VoiceFrame {
            kind: VoiceFrameKind::Input,
            generation: 2,
            sequence: 7,
            timestamp_ms: 140,
            payload: packet.clone(),
        };
        let wire = frame.encode().expect("18-byte voice frame encode");
        assert_eq!(&wire[0..2], &[0x4F, 0x56]);
        let decoded_frame = VoiceFrame::decode(&wire).expect("18-byte voice frame decode");
        assert_eq!(decoded_frame.generation, 2);
        assert_eq!(decoded_frame.sequence, 7);

        let decoded_pcm = dec
            .decode_packet(&decoded_frame.payload)
            .expect("opus decode");
        assert_eq!(decoded_pcm.len(), OPUS_UPLINK_SAMPLES_48K);

        // Verify barge-in stopped_generation filter
        assert!(should_drop_downlink_frame(2, 2));
        assert!(should_drop_downlink_frame(1, 2));
        assert!(!should_drop_downlink_frame(3, 2));
    }

    #[test]
    fn c_abi_spsc_ring_buffer_write_read_underrun_zero_fill_and_release() {
        let pair = VoiceAudioRingPair::new();
        let handle = register_audio_ring(Arc::clone(&pair));

        let input: Vec<i16> = (0..960).map(|i| (i * 7) as i16).collect();
        let written =
            unsafe { botseat_voice_ring_write_uplink(handle, input.as_ptr(), input.len()) };
        assert_eq!(written, 960);

        let mut read_back = vec![0i16; 960];
        assert_eq!(pair.uplink_48k.read(&mut read_back), 960);
        assert_eq!(read_back, input);

        // Downlink partial read must zero-fill underrun tail to prevent audio pops
        assert_eq!(pair.downlink_24k.write(&[100, 200, 300]), 3);
        let mut out = vec![999i16; 6];
        let got = unsafe { botseat_voice_ring_read_downlink(handle, out.as_mut_ptr(), out.len()) };
        assert_eq!(got, 3);
        assert_eq!(out, vec![100, 200, 300, 0, 0, 0]);

        // Release handle -> subsequent reads return 0 & zero-fill safely
        botseat_voice_ring_release(handle);
        // Double release is a safe no-op
        botseat_voice_ring_release(handle);
        let mut after = vec![777i16; 4];
        let got_after =
            unsafe { botseat_voice_ring_read_downlink(handle, after.as_mut_ptr(), after.len()) };
        assert_eq!(got_after, 0);
        assert_eq!(after, vec![0, 0, 0, 0]);
    }

    #[test]
    fn c_abi_ring_clamps_bounds_null_ptrs_and_never_panics() {
        let pair = VoiceAudioRingPair::new();
        let handle = register_audio_ring(Arc::clone(&pair));
        assert_ne!(handle, 0);

        let mut buf = [42i16; 4];
        // Null pointers
        assert_eq!(
            unsafe { botseat_voice_ring_write_uplink(handle, ptr::null(), 16) },
            0
        );
        assert_eq!(
            unsafe { botseat_voice_ring_read_downlink(handle, ptr::null_mut(), 16) },
            0
        );
        // Oversized sample_count (> isize::MAX / 2) rejected before slice::from_raw_parts(_mut)
        assert_eq!(
            unsafe { botseat_voice_ring_write_uplink(handle, buf.as_ptr(), usize::MAX) },
            0
        );
        assert_eq!(
            unsafe { botseat_voice_ring_read_downlink(handle, buf.as_mut_ptr(), usize::MAX) },
            0
        );
        assert_eq!(buf, [42; 4]);
        // Invalid handles
        assert_eq!(
            unsafe { botseat_voice_ring_write_uplink(0, buf.as_ptr(), 4) },
            0
        );
        assert_eq!(
            unsafe { botseat_voice_ring_read_downlink(HANDLE_RELEASING, buf.as_mut_ptr(), 4) },
            0
        );
        assert_eq!(buf, [0; 4]);
        botseat_voice_ring_release(0);
        botseat_voice_ring_release(HANDLE_RELEASING);
        botseat_voice_ring_release(handle);
    }

    #[test]
    fn spsc_ring_concurrent_producer_consumer_and_flush_stress() {
        let ring = Arc::new(SpscPcmRing::with_power_of_two_capacity(1024));
        let done = Arc::new(AtomicBool::new(false));

        let r_prod = Arc::clone(&ring);
        let d_prod = Arc::clone(&done);
        let producer = std::thread::spawn(move || {
            let mut next_val: u32 = 1;
            let mut batch = [0i16; 64];
            for _ in 0..4000 {
                for slot in &mut batch {
                    *slot = (next_val % 30_000) as i16;
                    next_val = next_val.wrapping_add(1);
                }
                let _ = r_prod.write(&batch);
                let avail = r_prod.available();
                assert!(avail <= 1024, "available wrapped: {avail}");
            }
            d_prod.store(true, Ordering::Release);
        });

        let r_flush = Arc::clone(&ring);
        let d_flush = Arc::clone(&done);
        let flusher = std::thread::spawn(move || {
            while !d_flush.load(Ordering::Acquire) {
                r_flush.request_flush();
                std::thread::yield_now();
            }
        });

        let r_cons = Arc::clone(&ring);
        let d_cons = Arc::clone(&done);
        let consumer = std::thread::spawn(move || {
            let mut out = [0i16; 48];
            let mut total_read = 0usize;
            while !d_cons.load(Ordering::Acquire) || r_cons.available() > 0 {
                let n = r_cons.read(&mut out);
                assert!(n <= out.len());
                let avail = r_cons.available();
                assert!(avail <= 1024, "consumer observed wrapped available={avail}");
                total_read += n;
            }
            total_read
        });

        producer.join().unwrap();
        flusher.join().unwrap();
        let _ = consumer.join().unwrap();

        // Final flush must leave the ring completely drained on next consumer read
        ring.request_flush();
        let mut drain = [0i16; 16];
        assert_eq!(ring.read(&mut drain), 0);
        assert_eq!(ring.available(), 0);
    }

    #[tokio::test]
    async fn voice_ws_loop_speaks_real_botseat_voice_v1_handshake_ack_and_barge_in() {
        use botseat_core::voice::VoiceAudioConfig;
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_hdr_async;
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let session_id = "sess-voice-v1-test".to_owned();
        let server_sid = session_id.clone();

        let (server_done_tx, server_done_rx) =
            tokio::sync::oneshot::channel::<(bool, bool, bool, bool)>();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = accept_hdr_async(tcp, |_req: &Request, mut resp: Response| {
                resp.headers_mut()
                    .insert("Sec-WebSocket-Protocol", VOICE_SUBPROTOCOL.parse().unwrap());
                Ok(resp)
            })
            .await
            .unwrap();
            let (mut tx, mut rx) = ws.split();

            let mut saw_hello_before_binary = false;
            let mut saw_client_ready = false;
            let mut saw_uplink_opus = false;
            let mut saw_playback_ack_gen3 = false;
            let mut saw_barge_in_cancel = false;

            // Prepare a real 24kHz Opus downlink packet so client decoder succeeds
            let mut enc24 = MobileOpusEncoder::new(VOICE_OUTPUT_SAMPLE_RATE).unwrap();
            let tone: Vec<i16> = (0..OPUS_DOWNLINK_SAMPLES_24K)
                .map(|i| ((i as f32 * 0.1).sin() * 8000.0) as i16)
                .collect();
            let opus_down = enc24.encode_frame(&tone).unwrap();

            let mut srv_seq: u64 = 0;
            while let Some(Ok(msg)) = rx.next().await {
                match msg {
                    WsMessage::Text(txt) => {
                        let env: VoiceClientEnvelope = serde_json::from_str(&txt).unwrap();
                        assert_eq!(env.version, VOICE_PROTOCOL_VERSION);
                        assert_eq!(env.session_id, server_sid);
                        match env.payload {
                            VoiceClientPayload::Hello { .. } => {
                                saw_hello_before_binary = !saw_uplink_opus;
                                srv_seq += 1;
                                let ready = VoiceServerEnvelope::new(
                                    &server_sid,
                                    srv_seq,
                                    VoiceServerPayload::Ready {
                                        input: VoiceAudioConfig::default_input(),
                                        output: VoiceAudioConfig::default_output(),
                                        echo_cancellation: true,
                                        features: Some(vec![
                                            VoiceFeature::PauseOutput,
                                            VoiceFeature::PushToTalk,
                                        ]),
                                        input_mode: Some(VoiceInputMode::Open),
                                        vad_mode: None,
                                        vad_fallback_reason: None,
                                    },
                                );
                                tx.send(WsMessage::Text(
                                    serde_json::to_string(&ready).unwrap().into(),
                                ))
                                .await
                                .unwrap();
                            }
                            VoiceClientPayload::ClientReady => {
                                saw_client_ready = true;
                                // Emit AudioStarted(gen=3) + 5 binary Output frames for gen=3
                                srv_seq += 1;
                                let started = VoiceServerEnvelope::new(
                                    &server_sid,
                                    srv_seq,
                                    VoiceServerPayload::AudioStarted {
                                        turn_id: "t-1".to_owned(),
                                        generation: 3,
                                        speaker_bot_id: Some("bot-1".to_owned()),
                                    },
                                );
                                tx.send(WsMessage::Text(
                                    serde_json::to_string(&started).unwrap().into(),
                                ))
                                .await
                                .unwrap();
                                for seq in 1..=5u32 {
                                    let f = VoiceFrame {
                                        kind: VoiceFrameKind::Output,
                                        generation: 3,
                                        sequence: seq,
                                        timestamp_ms: seq * 20,
                                        payload: opus_down.clone(),
                                    };
                                    tx.send(WsMessage::Binary(f.encode().unwrap().into()))
                                        .await
                                        .unwrap();
                                }
                            }
                            VoiceClientPayload::PlaybackAck { generation, .. } => {
                                if generation == 3 {
                                    saw_playback_ack_gen3 = true;
                                }
                            }
                            VoiceClientPayload::CancelTurn { .. } => {
                                saw_barge_in_cancel = true;
                                // Send one stale gen=3 frame (MUST be dropped) and one gen=4 frame (MUST pass)
                                let stale = VoiceFrame {
                                    kind: VoiceFrameKind::Output,
                                    generation: 3,
                                    sequence: 99,
                                    timestamp_ms: 999,
                                    payload: opus_down.clone(),
                                };
                                let fresh = VoiceFrame {
                                    kind: VoiceFrameKind::Output,
                                    generation: 4,
                                    sequence: 1,
                                    timestamp_ms: 1020,
                                    payload: opus_down.clone(),
                                };
                                tx.send(WsMessage::Binary(stale.encode().unwrap().into()))
                                    .await
                                    .unwrap();
                                tx.send(WsMessage::Binary(fresh.encode().unwrap().into()))
                                    .await
                                    .unwrap();
                            }
                            VoiceClientPayload::Stop => break,
                            _ => {}
                        }
                    }
                    WsMessage::Binary(bytes) => {
                        let f = VoiceFrame::decode(&bytes).unwrap();
                        assert_eq!(f.kind, VoiceFrameKind::Input);
                        saw_uplink_opus = true;
                    }
                    WsMessage::Close(_) => break,
                    _ => {}
                }
            }
            let _ = server_done_tx.send((
                saw_hello_before_binary && saw_client_ready,
                saw_uplink_opus,
                saw_playback_ack_gen3,
                saw_barge_in_cancel,
            ));
        });

        let ring = VoiceAudioRingPair::new();
        // Pre-seed one 48kHz uplink frame BEFORE handshake completes to verify client does NOT
        // send binary frames until after Ready!
        let up_samples: Vec<i16> = (0..OPUS_UPLINK_SAMPLES_48K)
            .map(|i| ((i as f32 * 0.05).sin() * 6000.0) as i16)
            .collect();
        ring.uplink_48k.write(&up_samples);

        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let cur_gen = Arc::new(AtomicU32::new(0));
        let stopped_gen = Arc::new(AtomicU32::new(0));
        let (events_tx, mut events_rx) = broadcast::channel(64);
        let cancel = CancellationToken::new();

        let ws_task = tokio::spawn(run_voice_ws_loop(
            session_id,
            format!("ws://{addr}/stream"),
            vec![VOICE_SUBPROTOCOL.to_owned()],
            VoiceInputMode::Open,
            Arc::clone(&ring),
            ctrl_rx,
            Arc::clone(&cur_gen),
            Arc::clone(&stopped_gen),
            events_tx,
            cancel.clone(),
        ));

        // Wait for gen=3 downlink frames to arrive in ring
        for _ in 0..50 {
            while let Ok(ev) = events_rx.try_recv() {
                if let Some(err) = ev.error_message {
                    panic!("voice_ws_loop emitted error: {err}");
                }
            }
            if cur_gen.load(Ordering::Acquire) == 3
                && ring.downlink_24k.available() >= OPUS_DOWNLINK_SAMPLES_24K
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(cur_gen.load(Ordering::Acquire), 3);

        // Trigger barge-in -> fences gen <= 3 and requests consumer flush
        ctrl_tx.send(VoiceControlMsg::BargeIn).unwrap();

        // Wait for gen=4 frame to arrive (after stale gen=3 is dropped)
        for _ in 0..50 {
            if cur_gen.load(Ordering::Acquire) == 4 && stopped_gen.load(Ordering::Acquire) == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(stopped_gen.load(Ordering::Acquire), 3);
        assert_eq!(cur_gen.load(Ordering::Acquire), 4);

        // Consumer read drains flush epoch first, then receives gen=4 audio cleanly
        let mut sink = vec![0i16; OPUS_DOWNLINK_SAMPLES_24K];
        let _ = ring.downlink_24k.read(&mut sink); // observes flush epoch

        cancel.cancel();
        let _ = ws_task.await;
        let (handshake_ok, uplink_ok, ack_ok, barge_in_ok) = server_done_rx.await.unwrap();
        assert!(
            handshake_ok,
            "must send hello before binary and client_ready after ready"
        );
        assert!(uplink_ok, "must send uplink Opus frames after Ready");
        assert!(ack_ok, "must send playback.ack for downlink frames");
        assert!(barge_in_ok, "must send CancelTurn on barge-in");
    }

    #[test]
    fn c_abi_ring_slot_concurrent_register_release_and_io_stress() {
        // Multi-threaded C-ABI stress test for LockFreeRingSlot:
        // - Control thread loops register_audio_ring + botseat_voice_ring_release on the same slot.
        // - Sole uplink writer thread hammers botseat_voice_ring_write_uplink.
        // - Sole downlink reader thread hammers botseat_voice_ring_read_downlink.
        // - Stale-handle threads hammer previously-released handles targeting the same slot index.
        // Guarded by a hard 10s watchdog so any deadlock / CLOSING_BIT livelock fails immediately.
        let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::spawn(move || {
            let active_handle = Arc::new(AtomicU64::new(0));
            let stale_handle = Arc::new(AtomicU64::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let writer_ops = Arc::new(AtomicUsize::new(0));
            let reader_ops = Arc::new(AtomicUsize::new(0));
            let mut touched_slots = Vec::new();

            let h_up = Arc::clone(&active_handle);
            let s_up = Arc::clone(&stop);
            let w_ops = Arc::clone(&writer_ops);
            let uplink_writer = std::thread::spawn(move || {
                let samples: [i16; 32] = std::array::from_fn(|i| (i as i16 + 1) * 7);
                while !s_up.load(Ordering::Acquire) {
                    let h = h_up.load(Ordering::Acquire);
                    if h != 0 {
                        let written = unsafe {
                            botseat_voice_ring_write_uplink(h, samples.as_ptr(), samples.len())
                        };
                        if written > 0 {
                            w_ops.fetch_add(1, Ordering::Relaxed);
                        }
                    } else {
                        std::thread::yield_now();
                    }
                }
            });

            let h_down = Arc::clone(&active_handle);
            let s_down = Arc::clone(&stop);
            let r_ops = Arc::clone(&reader_ops);
            let downlink_reader = std::thread::spawn(move || {
                let mut out = [0i16; 32];
                while !s_down.load(Ordering::Acquire) {
                    let h = h_down.load(Ordering::Acquire);
                    if h != 0 {
                        let n = unsafe {
                            botseat_voice_ring_read_downlink(h, out.as_mut_ptr(), out.len())
                        };
                        assert!(n <= out.len());
                        // Underrun tail must always be zero-filled.
                        assert!(out[n..].iter().all(|&v| v == 0));
                        if n > 0 {
                            r_ops.fetch_add(1, Ordering::Relaxed);
                        }
                    } else {
                        std::thread::yield_now();
                    }
                }
            });

            let stale_threads: Vec<_> = (0..2)
                .map(|_| {
                    let sh = Arc::clone(&stale_handle);
                    let st = Arc::clone(&stop);
                    std::thread::spawn(move || {
                        let mut out = [0i16; 16];
                        while !st.load(Ordering::Acquire) {
                            let h = sh.load(Ordering::Acquire);
                            if h != 0 {
                                let n = unsafe {
                                    botseat_voice_ring_read_downlink(h, out.as_mut_ptr(), out.len())
                                };
                                assert_eq!(n, 0, "stale handle must never read samples");
                                assert!(out.iter().all(|&v| v == 0));
                            } else {
                                std::thread::yield_now();
                            }
                        }
                    })
                })
                .collect();

            for cycle in 0..300u32 {
                let pair = VoiceAudioRingPair::new();
                // Pre-populate downlink with deterministic ascending values so reader exercises live reads.
                let seed: Vec<i16> = (1..=64)
                    .map(|k| ((cycle as i16) & 0x7F) * 100 + k)
                    .collect();
                pair.downlink_24k.write(&seed);

                let h = register_audio_ring(Arc::clone(&pair));
                assert_ne!(h, 0, "slot table unexpectedly exhausted at cycle {cycle}");
                let idx = (h & SLOT_INDEX_MASK) as usize;
                if !touched_slots.contains(&idx) {
                    touched_slots.push(idx);
                }

                active_handle.store(h, Ordering::Release);
                // Let audio callbacks run concurrently with this slot handle.
                for _ in 0..8 {
                    std::thread::yield_now();
                }
                if cycle < 50
                    && (writer_ops.load(Ordering::Relaxed) == 0
                        || reader_ops.load(Ordering::Relaxed) == 0)
                {
                    std::thread::sleep(Duration::from_millis(1));
                }

                // Release while callbacks are still actively calling with `h`!
                botseat_voice_ring_release(h);
                active_handle.store(0, Ordering::Release);
                stale_handle.store(h, Ordering::Release);
            }

            stop.store(true, Ordering::Release);
            uplink_writer.join().unwrap();
            downlink_reader.join().unwrap();
            for t in stale_threads {
                t.join().unwrap();
            }

            let total_writes = writer_ops.load(Ordering::Relaxed);
            let total_reads = reader_ops.load(Ordering::Relaxed);
            if total_writes == 0 || total_reads == 0 {
                let _ = done_tx.send(Err(format!(
                    "stress test did not exercise concurrent I/O: writer_ops={total_writes}, reader_ops={total_reads}"
                )));
                return;
            }

            // Every touched slot must have zero in_flight (no underflow, no lingering CLOSING_BIT)
            // and handle == 0.
            for idx in touched_slots {
                let in_flight = RING_SLOTS[idx].in_flight.load(Ordering::SeqCst);
                let handle = RING_SLOTS[idx].handle.load(Ordering::SeqCst);
                if in_flight != 0 || handle != 0 {
                    let _ = done_tx.send(Err(format!(
                        "slot {idx} corrupted after stress: in_flight={in_flight:#x}, handle={handle:#x}"
                    )));
                    return;
                }
            }
            let _ = done_tx.send(Ok(()));
        });

        match done_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {}
            Ok(Err(msg)) => panic!("{msg}"),
            Err(_) => panic!(
                "c_abi_ring_slot_concurrent_register_release_and_io_stress timed out (possible deadlock/underflow)"
            ),
        }
    }

    #[test]
    fn c_abi_ring_sample_order_and_flush_content_integrity() {
        let pair = VoiceAudioRingPair::new();
        let handle = register_audio_ring(Arc::clone(&pair));
        assert_ne!(handle, 0);

        // Verify strict monotonic sample content & ordering across C-ABI write + concurrent flush + read.
        let done = Arc::new(AtomicBool::new(false));
        let total_samples: i16 = 4000;

        let d_prod = Arc::clone(&done);
        let producer = std::thread::spawn(move || {
            let mut next: i16 = 1;
            let mut chunk = [0i16; 16];
            while next <= total_samples {
                let count = ((total_samples - next + 1) as usize).min(chunk.len());
                for (i, slot) in chunk[..count].iter_mut().enumerate() {
                    *slot = next + i as i16;
                }
                let mut offset = 0;
                while offset < count {
                    let written = unsafe {
                        botseat_voice_ring_write_uplink(
                            handle,
                            chunk[offset..count].as_ptr(),
                            count - offset,
                        )
                    };
                    offset += written;
                    if written == 0 {
                        std::thread::yield_now();
                    }
                }
                next += count as i16;
            }
            d_prod.store(true, Ordering::Release);
        });

        let pair_flush = Arc::clone(&pair);
        let d_flush = Arc::clone(&done);
        let flusher = std::thread::spawn(move || {
            let mut flushes = 0usize;
            while !d_flush.load(Ordering::Acquire) {
                if flushes % 17 == 0 {
                    pair_flush.uplink_48k.request_flush();
                }
                flushes += 1;
                std::thread::yield_now();
            }
        });

        let pair_cons = Arc::clone(&pair);
        let d_cons = Arc::clone(&done);
        let consumer = std::thread::spawn(move || {
            let mut out = [0i16; 24];
            let mut last_seen: i16 = 0;
            let mut read_count = 0usize;
            while !d_cons.load(Ordering::Acquire) || pair_cons.uplink_48k.available() > 0 {
                let n = pair_cons.uplink_48k.read(&mut out);
                for &val in &out[..n] {
                    assert!(
                        val > last_seen && val <= total_samples,
                        "sample order/content corrupted: prev={last_seen}, got={val}"
                    );
                    last_seen = val;
                    read_count += 1;
                }
            }
            read_count
        });

        producer.join().unwrap();
        flusher.join().unwrap();
        let read_count = consumer.join().unwrap();
        assert!(
            read_count > 0,
            "consumer should observe valid ordered samples"
        );

        // Verify downlink C-ABI read preserves exact sample contents + zero-fills underrun tail.
        let expected: Vec<i16> = (100..120).collect();
        assert_eq!(pair.downlink_24k.write(&expected), expected.len());
        let mut out = [999i16; 32];
        let n = unsafe { botseat_voice_ring_read_downlink(handle, out.as_mut_ptr(), out.len()) };
        assert_eq!(n, expected.len());
        assert_eq!(&out[..n], &expected[..]);
        assert!(out[n..].iter().all(|&v| v == 0));

        let idx = (handle & SLOT_INDEX_MASK) as usize;
        botseat_voice_ring_release(handle);
        assert_eq!(RING_SLOTS[idx].in_flight.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn voice_ws_loop_emits_terminal_event_on_unexpected_close() {
        use botseat_core::voice::VoiceAudioConfig;
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_hdr_async;
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let session_id = "sess-unexpected-close".to_owned();
        let server_sid = session_id.clone();

        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = accept_hdr_async(tcp, |_req: &Request, mut resp: Response| {
                resp.headers_mut()
                    .insert("Sec-WebSocket-Protocol", VOICE_SUBPROTOCOL.parse().unwrap());
                Ok(resp)
            })
            .await
            .unwrap();
            let (mut tx, mut rx) = ws.split();
            if let Some(Ok(WsMessage::Text(_))) = rx.next().await {
                let ready = VoiceServerEnvelope::new(
                    &server_sid,
                    1,
                    VoiceServerPayload::Ready {
                        input: VoiceAudioConfig::default_input(),
                        output: VoiceAudioConfig::default_output(),
                        echo_cancellation: true,
                        features: None,
                        input_mode: Some(VoiceInputMode::Open),
                        vad_mode: None,
                        vad_fallback_reason: None,
                    },
                );
                let _ = tx
                    .send(WsMessage::Text(
                        serde_json::to_string(&ready).unwrap().into(),
                    ))
                    .await;
            }
            // Drop socket abruptly without sending Ended so client must emit terminal error/ended.
            drop(tx);
            drop(rx);
        });

        let ring = VoiceAudioRingPair::new();
        let (_ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let cur_gen = Arc::new(AtomicU32::new(0));
        let stopped_gen = Arc::new(AtomicU32::new(0));
        let (events_tx, mut events_rx) = broadcast::channel(32);
        let cancel = CancellationToken::new();

        run_voice_ws_loop(
            session_id,
            format!("ws://{addr}/stream"),
            vec![VOICE_SUBPROTOCOL.to_owned()],
            VoiceInputMode::Open,
            ring,
            ctrl_rx,
            cur_gen,
            stopped_gen,
            events_tx,
            cancel,
        )
        .await;

        let mut saw_terminal = false;
        while let Ok(ev) = events_rx.try_recv() {
            if ev.state == "error" || ev.state == "ended" {
                saw_terminal = true;
            }
        }
        assert!(
            saw_terminal,
            "unexpected WS close/EOF must emit a terminal error or ended event"
        );
    }
}
