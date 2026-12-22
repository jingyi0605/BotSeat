//! Native `libopus` FFI wrapper for 20ms mono Opus audio (`FP-067`):
//! - Uplink: 48kHz mono Opus (960 samples) -> decode PCM16 -> 3:1 anti-aliased downsample to 16kHz (320 samples)
//! - Downlink: 24kHz mono PCM16 (480 samples / 960 bytes) -> encode Opus packet (<= 1275 bytes)

use std::ffi::c_int;

use botseat_core::voice::{
    VOICE_INPUT_SAMPLE_RATE, VOICE_MAX_OPUS_PACKET_BYTES, VOICE_OUTPUT_SAMPLE_RATE,
    VOICE_STT_SAMPLE_RATE,
};

pub const OPUS_INPUT_FRAME_SAMPLES_48K: usize = (VOICE_INPUT_SAMPLE_RATE as usize) * 20 / 1000; // 960
pub const OPUS_STT_FRAME_SAMPLES_16K: usize = (VOICE_STT_SAMPLE_RATE as usize) * 20 / 1000; // 320
pub const OPUS_OUTPUT_FRAME_SAMPLES_24K: usize = (VOICE_OUTPUT_SAMPLE_RATE as usize) * 20 / 1000; // 480
pub const OPUS_OUTPUT_FRAME_BYTES_24K: usize = OPUS_OUTPUT_FRAME_SAMPLES_24K * 2; // 960

#[derive(Debug, Clone, thiserror::Error)]
#[error("voice_codec_unavailable: {0}")]
pub struct OpusCodecError(pub String);

/// 3:1 low-pass anti-aliasing filter + decimation from 48kHz mono PCM16 to 16kHz mono PCM16.
/// Uses a symmetric 5-tap FIR `[1, 2, 3, 2, 1] / 9` across frame boundaries for clean speech.
#[derive(Debug, Clone, Default)]
pub struct Downsampler48kTo16k {
    tail: [i32; 2],
}

impl Downsampler48kTo16k {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process(&mut self, pcm_48k: &[i16]) -> Vec<i16> {
        if pcm_48k.len() < 3 {
            return Vec::new();
        }
        let out_len = pcm_48k.len() / 3;
        let mut out = Vec::with_capacity(out_len);
        let n = pcm_48k.len();
        let sample_at = |idx: isize| -> i32 {
            if idx == -2 {
                self.tail[0]
            } else if idx == -1 {
                self.tail[1]
            } else if idx < 0 {
                pcm_48k[0] as i32
            } else if (idx as usize) >= n {
                pcm_48k[n - 1] as i32
            } else {
                pcm_48k[idx as usize] as i32
            }
        };

        for k in 0..out_len {
            let center = (k * 3) as isize;
            let acc = sample_at(center - 2)
                + 2 * sample_at(center - 1)
                + 3 * sample_at(center)
                + 2 * sample_at(center + 1)
                + sample_at(center + 2);
            let val = (acc / 9).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            out.push(val);
        }

        if n >= 2 {
            self.tail = [pcm_48k[n - 2] as i32, pcm_48k[n - 1] as i32];
        }
        out
    }
}

mod ffi {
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

/// Thread-safe mono Opus encoder (20ms frames at configured sample rate, e.g. 24kHz or 48kHz).
pub struct OpusMonoEncoder {
    sample_rate: u32,
    frame_samples: usize,
    raw: *mut ffi::OpusEncoder,
}

unsafe impl Send for OpusMonoEncoder {}

impl OpusMonoEncoder {
    pub fn new(sample_rate: u32) -> Result<Self, OpusCodecError> {
        let frame_samples = (sample_rate as usize) * 20 / 1000;
        let mut err: c_int = 0;
        let raw = unsafe {
            ffi::opus_encoder_create(sample_rate as i32, 1, ffi::OPUS_APPLICATION_VOIP, &mut err)
        };
        if raw.is_null() || err != 0 {
            return Err(OpusCodecError(format!(
                "opus_encoder_create({sample_rate}Hz) failed with error {err}"
            )));
        }
        Ok(Self {
            sample_rate,
            frame_samples,
            raw,
        })
    }

    pub fn new_24k_output() -> Result<Self, OpusCodecError> {
        Self::new(VOICE_OUTPUT_SAMPLE_RATE)
    }

    pub fn new_48k_input() -> Result<Self, OpusCodecError> {
        Self::new(VOICE_INPUT_SAMPLE_RATE)
    }

    pub fn is_native_libopus() -> bool {
        true
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn encode_frame(&mut self, pcm: &[i16]) -> Result<Vec<u8>, OpusCodecError> {
        if pcm.len() != self.frame_samples {
            return Err(OpusCodecError(format!(
                "Expected {} PCM samples for 20ms @ {}Hz, got {}",
                self.frame_samples,
                self.sample_rate,
                pcm.len()
            )));
        }

        let mut out = vec![0u8; VOICE_MAX_OPUS_PACKET_BYTES];
        let written = unsafe {
            ffi::opus_encode(
                self.raw,
                pcm.as_ptr(),
                self.frame_samples as c_int,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if written <= 0 {
            return Err(OpusCodecError(format!("opus_encode failed: {written}")));
        }
        out.truncate(written as usize);
        Ok(out)
    }
}

impl Drop for OpusMonoEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { ffi::opus_encoder_destroy(self.raw) };
        }
    }
}

/// Thread-safe mono Opus decoder (20ms frames at configured sample rate, e.g. 48kHz or 24kHz).
pub struct OpusMonoDecoder {
    sample_rate: u32,
    frame_samples: usize,
    raw: *mut ffi::OpusDecoder,
}

unsafe impl Send for OpusMonoDecoder {}

impl OpusMonoDecoder {
    pub fn new(sample_rate: u32) -> Result<Self, OpusCodecError> {
        let frame_samples = (sample_rate as usize) * 20 / 1000;
        let mut err: c_int = 0;
        let raw = unsafe { ffi::opus_decoder_create(sample_rate as i32, 1, &mut err) };
        if raw.is_null() || err != 0 {
            return Err(OpusCodecError(format!(
                "opus_decoder_create({sample_rate}Hz) failed with error {err}"
            )));
        }
        Ok(Self {
            sample_rate,
            frame_samples,
            raw,
        })
    }

    pub fn new_48k_input() -> Result<Self, OpusCodecError> {
        Self::new(VOICE_INPUT_SAMPLE_RATE)
    }

    pub fn new_24k_output() -> Result<Self, OpusCodecError> {
        Self::new(VOICE_OUTPUT_SAMPLE_RATE)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn decode_frame(&mut self, packet: &[u8]) -> Result<Vec<i16>, OpusCodecError> {
        if packet.is_empty() || packet.len() > VOICE_MAX_OPUS_PACKET_BYTES {
            return Err(OpusCodecError(format!(
                "Invalid Opus packet length: {}",
                packet.len()
            )));
        }

        let mut pcm = vec![0i16; self.frame_samples];
        let decoded = unsafe {
            ffi::opus_decode(
                self.raw,
                packet.as_ptr(),
                packet.len() as i32,
                pcm.as_mut_ptr(),
                self.frame_samples as c_int,
                0,
            )
        };
        if decoded <= 0 {
            return Err(OpusCodecError(format!("opus_decode failed: {decoded}")));
        }
        pcm.truncate(decoded as usize);
        Ok(pcm)
    }
}

impl Drop for OpusMonoDecoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { ffi::opus_decoder_destroy(self.raw) };
        }
    }
}

/// Complete uplink + downlink Opus voice codec pipeline bound to a single voice session.
pub struct VoiceOpusPipeline {
    decoder_48k: OpusMonoDecoder,
    downsampler: Downsampler48kTo16k,
    encoder_24k: OpusMonoEncoder,
}

impl VoiceOpusPipeline {
    pub fn new() -> Result<Self, OpusCodecError> {
        Ok(Self {
            decoder_48k: OpusMonoDecoder::new_48k_input()?,
            downsampler: Downsampler48kTo16k::new(),
            encoder_24k: OpusMonoEncoder::new_24k_output()?,
        })
    }

    /// Decode a 20ms 48kHz mono Opus packet and downsample 3:1 to 16kHz PCM16 (320 samples).
    pub fn decode_uplink_to_16k(&mut self, opus_packet: &[u8]) -> Result<Vec<i16>, OpusCodecError> {
        let pcm_48k = self.decoder_48k.decode_frame(opus_packet)?;
        Ok(self.downsampler.process(&pcm_48k))
    }

    /// Encode a 20ms 24kHz mono PCM16 frame (480 samples) into a single Opus packet.
    pub fn encode_downlink_24k(&mut self, pcm_24k: &[i16]) -> Result<Vec<u8>, OpusCodecError> {
        self.encoder_24k.encode_frame(pcm_24k)
    }
}

pub fn pcm16_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::voice::calculate_pcm16_rms;

    #[test]
    fn real_libopus_roundtrip_verifies_rfc6716_toc_and_energy_fidelity() {
        assert!(OpusMonoEncoder::is_native_libopus());

        // 1. 48kHz uplink Opus encode -> decode -> 16kHz downsample
        let mut enc48 = OpusMonoEncoder::new_48k_input().expect("create 48k encoder");
        let mut pipe = VoiceOpusPipeline::new().expect("create pipeline");

        // Feed 6 consecutive 20ms frames of a 440Hz sine tone (amplitude 10000) so Opus settles
        let mut last_packet = Vec::new();
        let mut last_16k = Vec::new();
        for frame_idx in 0..6 {
            let pcm48: Vec<i16> = (0..OPUS_INPUT_FRAME_SAMPLES_48K)
                .map(|i| {
                    let t = (frame_idx * OPUS_INPUT_FRAME_SAMPLES_48K + i) as f64 / 48_000.0;
                    ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 10_000.0) as i16
                })
                .collect();
            let pkt = enc48.encode_frame(&pcm48).expect("encode 48k");
            // RFC 6716: mono (bit 2 == 0), single frame (bits 0..2 == 0), compressed << 960 bytes
            assert!(
                !pkt.is_empty() && pkt.len() < 300,
                "expected real compressed Opus packet, got {} bytes",
                pkt.len()
            );
            let toc = pkt[0];
            assert_eq!(toc & 0x04, 0, "mono Opus TOC must have stereo bit = 0");
            assert_eq!(toc & 0x03, 0, "single 20ms frame must have code = 0");
            last_16k = pipe.decode_uplink_to_16k(&pkt).expect("decode+downsample");
            assert_eq!(last_16k.len(), OPUS_STT_FRAME_SAMPLES_16K);
            last_packet = pkt;
        }
        assert!(last_packet.len() >= 10);
        let rms_16k = calculate_pcm16_rms(&last_16k);
        // Sine amplitude 10000 => theoretical RMS ~7071; allow Opus VOIP codec + FIR attenuation
        assert!(
            rms_16k > 3500.0 && rms_16k < 9500.0,
            "expected preserved 440Hz tone energy after Opus+FIR, got RMS={rms_16k}"
        );

        // 2. 24kHz downlink Opus encode -> decode round-trip
        let mut dec24 = OpusMonoDecoder::new_24k_output().expect("create 24k decoder");
        let mut decoded_rms = 0.0;
        for frame_idx in 0..6 {
            let pcm24: Vec<i16> = (0..OPUS_OUTPUT_FRAME_SAMPLES_24K)
                .map(|i| {
                    let t = (frame_idx * OPUS_OUTPUT_FRAME_SAMPLES_24K + i) as f64 / 24_000.0;
                    ((2.0 * std::f64::consts::PI * 520.0 * t).sin() * 9_000.0) as i16
                })
                .collect();
            let pkt = pipe.encode_downlink_24k(&pcm24).expect("encode 24k");
            assert!(pkt.len() < 300 && (pkt[0] & 0x04) == 0 && (pkt[0] & 0x03) == 0);
            let back = dec24.decode_frame(&pkt).expect("decode 24k");
            assert_eq!(back.len(), OPUS_OUTPUT_FRAME_SAMPLES_24K);
            decoded_rms = calculate_pcm16_rms(&back);
        }
        assert!(
            decoded_rms > 3000.0 && decoded_rms < 9000.0,
            "expected preserved 520Hz tone energy at 24kHz, got RMS={decoded_rms}"
        );
    }
}
