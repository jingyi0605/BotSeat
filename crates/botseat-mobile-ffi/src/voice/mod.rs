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

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use botseat_core::voice::{
    VOICE_INPUT_SAMPLE_RATE, VOICE_MAX_OPUS_PACKET_BYTES, VOICE_OUTPUT_SAMPLE_RATE,
    VOICE_SUBPROTOCOL, VoiceFrame, VoiceFrameKind, calculate_pcm16_rms,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;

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
pub struct SpscPcmRing {
    buf: Box<[std::cell::UnsafeCell<i16>]>,
    mask: usize,
    head: AtomicUsize, // next write index (producer only)
    tail: AtomicUsize, // next read index (consumer only)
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

    pub fn clear(&self) {
        let head = self.head.load(Ordering::Acquire);
        self.tail.store(head, Ordering::Release);
    }

    pub fn available(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        head.wrapping_sub(tail)
    }
}

pub struct VoiceAudioRingPair {
    pub uplink_48k: SpscPcmRing,
    pub downlink_24k: SpscPcmRing,
    pub closed: AtomicBool,
}

impl VoiceAudioRingPair {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            uplink_48k: SpscPcmRing::with_power_of_two_capacity(RING_CAPACITY_UPLINK),
            downlink_24k: SpscPcmRing::with_power_of_two_capacity(RING_CAPACITY_DOWNLINK),
            closed: AtomicBool::new(false),
        })
    }
}

static RING_REGISTRY: OnceLock<Mutex<HashMap<u64, Arc<VoiceAudioRingPair>>>> = OnceLock::new();
static NEXT_RING_HANDLE: AtomicU64 = AtomicU64::new(1);

fn ring_registry() -> &'static Mutex<HashMap<u64, Arc<VoiceAudioRingPair>>> {
    RING_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register_audio_ring(pair: Arc<VoiceAudioRingPair>) -> u64 {
    let handle = NEXT_RING_HANDLE.fetch_add(1, Ordering::Relaxed);
    ring_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, pair);
    handle
}

fn lookup_audio_ring(handle: u64) -> Option<Arc<VoiceAudioRingPair>> {
    if handle == 0 {
        return None;
    }
    ring_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&handle)
        .cloned()
}

/// Native audio capture thread writes 48kHz mono `i16` PCM directly into Rust uplink ring.
///
/// # Safety
/// `samples_48k` must be valid for `sample_count` contiguous `i16` values (or null if `sample_count == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn botseat_voice_ring_write_uplink(
    ring_handle: u64,
    samples_48k: *const i16,
    sample_count: usize,
) -> usize {
    if samples_48k.is_null() || sample_count == 0 {
        return 0;
    }
    let Some(ring) = lookup_audio_ring(ring_handle) else {
        return 0;
    };
    if ring.closed.load(Ordering::Acquire) {
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts(samples_48k, sample_count) };
    ring.uplink_48k.write(slice)
}

/// Native audio playback thread reads 24kHz mono `i16` PCM directly from Rust downlink ring.
/// Automatically zero-fills any underrun tail to prevent pops/clicks.
///
/// # Safety
/// `out_samples_24k` must be valid for writing `sample_count` contiguous `i16` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn botseat_voice_ring_read_downlink(
    ring_handle: u64,
    out_samples_24k: *mut i16,
    sample_count: usize,
) -> usize {
    if out_samples_24k.is_null() || sample_count == 0 {
        return 0;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(out_samples_24k, sample_count) };
    let Some(ring) = lookup_audio_ring(ring_handle) else {
        out.fill(0);
        return 0;
    };
    if ring.closed.load(Ordering::Acquire) {
        out.fill(0);
        return 0;
    }
    let read = ring.downlink_24k.read(out);
    if read < sample_count {
        out[read..].fill(0);
    }
    read
}

/// Releases the C-ABI ring handle once the native audio callback thread has fully drained.
#[unsafe(no_mangle)]
pub extern "C" fn botseat_voice_ring_release(ring_handle: u64) {
    if let Some(ring) = ring_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&ring_handle)
    {
        ring.closed.store(true, Ordering::Release);
    }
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
    PttActive(bool),
    BargeIn,
    SetEndSilenceMs(u32),
    AudioInterruption(String),
}

struct ActiveVoiceSession {
    ring_handle: u64,
    ring: Arc<VoiceAudioRingPair>,
    cancel: CancellationToken,
    ctrl_tx: mpsc::UnboundedSender<VoiceControlMsg>,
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
        let cancel = CancellationToken::new();
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let stopped_generation = Arc::new(AtomicU32::new(0));

        let ws_url = build_ws_url(&session.server_url, &stream_path)?;
        let events_tx = self.events_tx.clone();
        let sid_clone = session_id.clone();
        let ring_clone = Arc::clone(&ring);
        let cancel_clone = cancel.clone();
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
                ring_clone,
                ctrl_rx,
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

    pub fn control_action(&self, action: &str, value_u32: Option<u32>) -> Result<(), MobileError> {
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
            "ptt_start" => VoiceControlMsg::PttActive(true),
            "ptt_end" => VoiceControlMsg::PttActive(false),
            "barge_in" => {
                active.stopped_generation.fetch_add(1, Ordering::AcqRel);
                active.ring.downlink_24k.clear();
                VoiceControlMsg::BargeIn
            }
            "set_end_silence_ms" => {
                VoiceControlMsg::SetEndSilenceMs(value_u32.unwrap_or(900).clamp(500, 2500))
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
                active.ring.downlink_24k.clear();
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

#[allow(clippy::too_many_arguments)]
async fn run_voice_ws_loop(
    session_id: String,
    ws_url: String,
    protocols: Vec<String>,
    ring: Arc<VoiceAudioRingPair>,
    mut ctrl_rx: mpsc::UnboundedReceiver<VoiceControlMsg>,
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

    let _ = events_tx.send(LiveVoiceEvent {
        session_id: session_id.clone(),
        state: "listening".to_owned(),
        uplink_rms: 0.0,
        downlink_rms: 0.0,
        generation: 0,
        speaker_bot_id: None,
        transcript_text: None,
        is_final_transcript: false,
        error_message: None,
    });

    let (mut ws_write, mut ws_read) = ws_stream.split();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut pcm_frame = vec![0i16; OPUS_UPLINK_SAMPLES_48K];
    let mut uplink_seq: u32 = 0;
    let mut muted = false;
    let start_instant = Instant::now();

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = ws_write.send(WsMessage::Close(None)).await;
                break;
            }
            Some(ctrl) = ctrl_rx.recv() => {
                match ctrl {
                    VoiceControlMsg::Mute(m) => muted = m,
                    VoiceControlMsg::PttActive(active) => {
                        let ev = json!({ "type": if active { "ptt.start" } else { "ptt.end" } });
                        let _ = ws_write.send(WsMessage::Text(ev.to_string().into())).await;
                    }
                    VoiceControlMsg::BargeIn => {
                        let generation = stopped_generation.load(Ordering::Acquire);
                        let ev = json!({ "type": "barge_in", "stoppedGeneration": generation });
                        let _ = ws_write.send(WsMessage::Text(ev.to_string().into())).await;
                    }
                    VoiceControlMsg::SetEndSilenceMs(ms) => {
                        let ev = json!({ "type": "config.update", "endSilenceMs": ms });
                        let _ = ws_write.send(WsMessage::Text(ev.to_string().into())).await;
                    }
                    VoiceControlMsg::AudioInterruption(kind) => {
                        muted = kind == "began";
                        let ev = json!({ "type": if kind == "began" { "output.hold" } else { "output.resume" } });
                        let _ = ws_write.send(WsMessage::Text(ev.to_string().into())).await;
                    }
                }
            }
            _ = tick.tick() => {
                if !muted && ring.uplink_48k.available() >= OPUS_UPLINK_SAMPLES_48K {
                    let n = ring.uplink_48k.read(&mut pcm_frame);
                    if n == OPUS_UPLINK_SAMPLES_48K
                        && let Ok(opus_pkt) = encoder.encode_frame(&pcm_frame)
                    {
                        uplink_seq = uplink_seq.wrapping_add(1);
                        let ts = start_instant.elapsed().as_millis() as u32;
                        let frame = VoiceFrame {
                            kind: VoiceFrameKind::Input,
                            generation: stopped_generation.load(Ordering::Acquire),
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
                                generation: stopped_generation.load(Ordering::Acquire),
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
                let Some(Ok(msg)) = maybe_msg else {
                    break;
                };
                match msg {
                    WsMessage::Binary(bytes) => {
                        if let Ok(frame) = VoiceFrame::decode(&bytes)
                            && frame.kind == VoiceFrameKind::Output
                        {
                            let stopped = stopped_generation.load(Ordering::Acquire);
                            if should_drop_downlink_frame(frame.generation, stopped) {
                                continue;
                            }
                            if let Ok(pcm_24k) = decoder.decode_packet(&frame.payload) {
                                let _ = ring.downlink_24k.write(&pcm_24k);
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
                        if let Ok(v) = serde_json::from_str::<Value>(&text) {
                            let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
                            let transcript = v.get("text").or_else(|| v.get("transcript")).and_then(Value::as_str).map(str::to_owned);
                            let speaker = v.get("botId").or_else(|| v.get("speakerBotId")).and_then(Value::as_str).map(str::to_owned);
                            let generation =
                                v.get("generation").and_then(Value::as_u64).unwrap_or(0) as u32;
                            if kind == "output.stop" || kind == "audio.stop" {
                                stopped_generation.fetch_max(generation, Ordering::AcqRel);
                                ring.downlink_24k.clear();
                            }
                            let _ = events_tx.send(LiveVoiceEvent {
                                session_id: session_id.clone(),
                                state: if kind.contains("speak") { "speaking".to_owned() } else { "listening".to_owned() },
                                uplink_rms: 0.0,
                                downlink_rms: 0.0,
                                generation,
                                speaker_bot_id: speaker,
                                transcript_text: transcript,
                                is_final_transcript: kind.contains("final"),
                                error_message: None,
                            });
                        }
                    }
                    WsMessage::Close(_) => break,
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
        let mut after = vec![777i16; 4];
        let got_after =
            unsafe { botseat_voice_ring_read_downlink(handle, after.as_mut_ptr(), after.len()) };
        assert_eq!(got_after, 0);
        assert_eq!(after, vec![0, 0, 0, 0]);
    }
}
