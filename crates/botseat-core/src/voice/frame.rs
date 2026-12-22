//! 18-byte big-endian binary audio frame codec for `botseat-voice.v1` (`FP-067`).
//!
//! Layout:
//! - `[0..2]`   magic (`0x4F56` = `"OV"`)
//! - `[2]`      version (`1`)
//! - `[3]`      kind (`1 = input`, `2 = output`)
//! - `[4..8]`   generation (`u32 BE`)
//! - `[8..12]`  sequence (`u32 BE`)
//! - `[12..16]` timestamp_ms (`u32 BE`)
//! - `[16..18]` payload_length (`u16 BE`, `1..=1275`)
//! - `[18..]`   Opus packet payload (`18 + payload_length == total_len <= 1500`)

use thiserror::Error;

pub const VOICE_SUBPROTOCOL: &str = "botseat-voice.v1";
pub const VOICE_TICKET_PREFIX: &str = "ticket.";

pub const VOICE_PROTOCOL_VERSION: u8 = 1;
pub const VOICE_FRAME_MAGIC: u16 = 0x4F56;
pub const VOICE_FRAME_HEADER_BYTES: usize = 18;
pub const VOICE_MAX_FRAME_BYTES: usize = 1500;
pub const VOICE_MAX_OPUS_PACKET_BYTES: usize = 1275;

pub const VOICE_FRAME_MS: u32 = 20;
pub const VOICE_INPUT_SAMPLE_RATE: u32 = 48_000;
pub const VOICE_STT_SAMPLE_RATE: u32 = 16_000;
pub const VOICE_OUTPUT_SAMPLE_RATE: u32 = 24_000;
pub const VOICE_CHANNELS: u8 = 1;

pub const VOICE_INPUT_QUEUE_MAX_FRAMES: usize = 50;
pub const VOICE_PLAYBACK_LEAD_MS: u64 = 1_000;
pub const VOICE_PLAYBACK_MAX_BUFFER_MS: u64 = 2_000;
pub const VOICE_PLAYBACK_ACK_STALL_MS: u64 = 5_000;
pub const VOICE_MAX_SESSION_MS: u64 = 1_800_000;
pub const VOICE_MAX_TURN_MS: u64 = 60_000;
pub const VOICE_MAX_CONCURRENT_SESSIONS: usize = 3;
pub const VOICE_MAX_FINALIZING_TURNS: usize = 2;

/// Binary audio frame direction (`1 = input`, `2 = output`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum VoiceFrameKind {
    Input = 1,
    Output = 2,
}

impl VoiceFrameKind {
    pub fn from_byte(b: u8) -> Result<Self, VoiceFrameError> {
        match b {
            1 => Ok(Self::Input),
            2 => Ok(Self::Output),
            other => Err(VoiceFrameError::InvalidKind(other)),
        }
    }
}

/// Errors returned while encoding or decoding an 18-byte `VoiceFrame`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VoiceFrameError {
    #[error("voice frame too short: {0} bytes (minimum 18)")]
    TooShort(usize),
    #[error("voice frame exceeds maximum length of {VOICE_MAX_FRAME_BYTES} bytes: {0}")]
    TooLarge(usize),
    #[error("invalid voice frame magic: expected 0x4F56, got 0x{0:04X}")]
    InvalidMagic(u16),
    #[error("unsupported voice frame version: {0}")]
    UnsupportedVersion(u8),
    #[error("invalid voice frame direction kind: {0}")]
    InvalidKind(u8),
    #[error("voice frame payload must be 1..={VOICE_MAX_OPUS_PACKET_BYTES} bytes, got {0}")]
    InvalidPayloadLength(usize),
    #[error("voice frame declared payload length {declared} does not match actual {actual}")]
    LengthMismatch { declared: usize, actual: usize },
}

/// Decoded 18-byte header + single 20ms mono Opus packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceFrame {
    pub kind: VoiceFrameKind,
    pub generation: u32,
    pub sequence: u32,
    pub timestamp_ms: u32,
    pub payload: Vec<u8>,
}

impl VoiceFrame {
    pub fn encode(&self) -> Result<Vec<u8>, VoiceFrameError> {
        let payload_len = self.payload.len();
        if payload_len == 0 || payload_len > VOICE_MAX_OPUS_PACKET_BYTES {
            return Err(VoiceFrameError::InvalidPayloadLength(payload_len));
        }
        let total_len = VOICE_FRAME_HEADER_BYTES + payload_len;
        if total_len > VOICE_MAX_FRAME_BYTES {
            return Err(VoiceFrameError::TooLarge(total_len));
        }

        let mut buf = Vec::with_capacity(total_len);
        buf.extend_from_slice(&VOICE_FRAME_MAGIC.to_be_bytes());
        buf.push(VOICE_PROTOCOL_VERSION);
        buf.push(self.kind as u8);
        buf.extend_from_slice(&self.generation.to_be_bytes());
        buf.extend_from_slice(&self.sequence.to_be_bytes());
        buf.extend_from_slice(&self.timestamp_ms.to_be_bytes());
        buf.extend_from_slice(&(payload_len as u16).to_be_bytes());
        buf.extend_from_slice(&self.payload);
        Ok(buf)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, VoiceFrameError> {
        if bytes.len() < VOICE_FRAME_HEADER_BYTES {
            return Err(VoiceFrameError::TooShort(bytes.len()));
        }
        if bytes.len() > VOICE_MAX_FRAME_BYTES {
            return Err(VoiceFrameError::TooLarge(bytes.len()));
        }

        let magic = u16::from_be_bytes([bytes[0], bytes[1]]);
        if magic != VOICE_FRAME_MAGIC {
            return Err(VoiceFrameError::InvalidMagic(magic));
        }

        let version = bytes[2];
        if version != VOICE_PROTOCOL_VERSION {
            return Err(VoiceFrameError::UnsupportedVersion(version));
        }

        let kind = VoiceFrameKind::from_byte(bytes[3])?;
        let generation = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let sequence = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let timestamp_ms = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let declared_len = u16::from_be_bytes([bytes[16], bytes[17]]) as usize;

        if declared_len == 0 || declared_len > VOICE_MAX_OPUS_PACKET_BYTES {
            return Err(VoiceFrameError::InvalidPayloadLength(declared_len));
        }
        let actual_len = bytes.len() - VOICE_FRAME_HEADER_BYTES;
        if declared_len != actual_len {
            return Err(VoiceFrameError::LengthMismatch {
                declared: declared_len,
                actual: actual_len,
            });
        }

        Ok(Self {
            kind,
            generation,
            sequence,
            timestamp_ms,
            payload: bytes[VOICE_FRAME_HEADER_BYTES..].to_vec(),
        })
    }
}
