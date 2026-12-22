//! Streaming WAV/PCM audio normalizer & continuous mono linear resampler (`FP-068`).
//!
//! - Encodes standard 44-byte RIFF/WAVE PCM16LE headers (for compatible STT upload & TTS preview).
//! - Rejects compressed audio magic headers (`MP3`/`Ogg`/`FLAC`/`MP4`) with `voice_format_unsupported`.
//! - Parses arbitrary-chunked RIFF/WAVE streams, skipping non-`fmt `/`data` chunks (`LIST`, `INFO`,
//!   `JUNK`, `fact`, etc.) and supporting streaming indeterminate sizes (`0xFFFFFFFF`/`0x7FFFFFFF`).
//! - Downmixes 2-channel 16-bit PCM to mono and continuously resamples `8..=48 kHz` -> `24 kHz`
//!   while preserving phase and boundary samples across chunks.

use crate::voice::VoiceStageError;

pub const NORMALIZED_TTS_SAMPLE_RATE: u32 = 24_000;
pub const MAX_TTS_SEGMENT_PCM_BYTES: usize = 24_000 * 2 * 30; // 30s @ 24kHz s16le mono
pub const MAX_TTS_SEGMENT_RAW_BYTES: usize = 16 * 1024 * 1024; // 16 MiB raw input cap

/// Wrap raw mono/stereo PCM16LE bytes in a canonical 44-byte RIFF/WAVE header.
pub fn encode_pcm16_wav(pcm_s16le: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = pcm_s16le.len() as u32;
    let riff_size = 36u32.saturating_add(data_len);
    let bits_per_sample: u16 = 16;
    let block_align = channels.saturating_mul(bits_per_sample / 8);
    let byte_rate = sample_rate.saturating_mul(block_align as u32);

    let mut out = Vec::with_capacity(44 + pcm_s16le.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format = 1
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm_s16le);
    out
}

/// Stateful continuous linear resampler converting mono PCM16 from `in_rate` (`8000..=48000`)
/// to `out_rate` (typically `24000`) across arbitrary chunk boundaries with zero phase resets.
#[derive(Debug, Clone)]
pub struct ContinuousMonoResampler {
    in_rate: u32,
    out_rate: u32,
    step: f64,
    phase: f64,
    prev_sample: Option<f64>,
}

impl ContinuousMonoResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let in_r = in_rate.max(1);
        let out_r = out_rate.max(1);
        Self {
            in_rate: in_r,
            out_rate: out_r,
            step: (in_r as f64) / (out_r as f64),
            phase: 0.0,
            prev_sample: None,
        }
    }

    pub fn push(&mut self, samples: &[i16]) -> Vec<i16> {
        if samples.is_empty() {
            return Vec::new();
        }
        if self.in_rate == self.out_rate {
            self.prev_sample = samples.last().map(|&s| s as f64);
            return samples.to_vec();
        }

        let mut out = Vec::with_capacity(
            ((samples.len() as f64) * (self.out_rate as f64) / (self.in_rate as f64)).ceil()
                as usize
                + 2,
        );

        let mut working = Vec::with_capacity(samples.len() + 1);
        let has_prev = if let Some(prev) = self.prev_sample {
            working.push(prev);
            true
        } else {
            false
        };
        for &s in samples {
            working.push(s as f64);
        }

        let last_idx = working.len() - 1;
        let mut pos = if has_prev { self.phase } else { 0.0 };

        while (pos as usize) < last_idx {
            let idx = pos as usize;
            let frac = pos - (idx as f64);
            let s0 = working[idx];
            let s1 = working[idx + 1];
            let interp = s0 + (s1 - s0) * frac;
            out.push(interp.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16);
            pos += self.step;
        }

        self.phase = pos - (last_idx as f64);
        self.prev_sample = Some(working[last_idx]);
        out
    }

    pub fn flush(&mut self) -> Vec<i16> {
        if self.in_rate == self.out_rate {
            return Vec::new();
        }
        if let Some(last) = self.prev_sample.take()
            && self.phase < 0.5
        {
            return vec![last.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16];
        }
        Vec::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsInputFormat {
    Pcm24k,
    Wav,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WavParseState {
    RiffHeader,
    ChunkHeader,
    FmtBody { remaining: usize },
    SkipBody { remaining: usize, pad_byte: bool },
    DataStream { remaining: Option<usize> },
}

/// Streaming TTS audio normalizer turning raw 24kHz PCM or arbitrary chunked WAV into
/// continuous 24kHz mono PCM16LE bytes.
pub struct StreamingTtsAudioNormalizer {
    format: TtsInputFormat,
    raw_bytes_seen: usize,
    emitted_pcm_bytes: usize,
    sniff_buf: Vec<u8>,
    sniffed: bool,
    wav_state: WavParseState,
    wav_buf: Vec<u8>,
    fmt_seen: bool,
    wav_channels: u16,
    wav_sample_rate: u32,
    pcm_carry: Vec<u8>,
    resampler: Option<ContinuousMonoResampler>,
}

impl StreamingTtsAudioNormalizer {
    pub fn new(format: TtsInputFormat) -> Self {
        Self {
            format,
            raw_bytes_seen: 0,
            emitted_pcm_bytes: 0,
            sniff_buf: Vec::with_capacity(16),
            sniffed: false,
            wav_state: WavParseState::RiffHeader,
            wav_buf: Vec::new(),
            fmt_seen: false,
            wav_channels: 1,
            wav_sample_rate: NORMALIZED_TTS_SAMPLE_RATE,
            pcm_carry: Vec::with_capacity(8),
            resampler: if format == TtsInputFormat::Pcm24k {
                Some(ContinuousMonoResampler::new(
                    NORMALIZED_TTS_SAMPLE_RATE,
                    NORMALIZED_TTS_SAMPLE_RATE,
                ))
            } else {
                None
            },
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<u8>, VoiceStageError> {
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        self.raw_bytes_seen = self.raw_bytes_seen.saturating_add(chunk.len());
        if self.raw_bytes_seen > MAX_TTS_SEGMENT_RAW_BYTES {
            return Err(VoiceStageError::non_retryable(
                "voice_tts_failed",
                "TTS segment exceeded 16 MiB raw limit",
            ));
        }

        if !self.sniffed {
            self.sniff_buf.extend_from_slice(chunk);
            if self.sniff_buf.len() >= 12 {
                check_not_compressed_magic(&self.sniff_buf)?;
                self.sniffed = true;
                let buffered = std::mem::take(&mut self.sniff_buf);
                return self.process_bytes(&buffered);
            }
            // Early magic rejection as soon as 4 bytes arrive
            if self.sniff_buf.len() >= 4 {
                check_not_compressed_magic(&self.sniff_buf)?;
            }
            return Ok(Vec::new());
        }

        self.process_bytes(chunk)
    }

    pub fn finish(&mut self) -> Result<Vec<u8>, VoiceStageError> {
        let mut out = Vec::new();
        if !self.sniffed && !self.sniff_buf.is_empty() {
            check_not_compressed_magic(&self.sniff_buf)?;
            self.sniffed = true;
            let buffered = std::mem::take(&mut self.sniff_buf);
            out.extend_from_slice(&self.process_bytes(&buffered)?);
        }

        if self.format == TtsInputFormat::Wav
            && !matches!(self.wav_state, WavParseState::DataStream { .. })
        {
            return Err(VoiceStageError::non_retryable(
                "voice_format_unsupported",
                "Incomplete WAV stream: missing data chunk",
            ));
        }

        if !self.pcm_carry.is_empty() {
            return Err(VoiceStageError::non_retryable(
                "voice_format_unsupported",
                "Truncated PCM sample at end of TTS audio stream",
            ));
        }

        if let Some(resampler) = &mut self.resampler {
            let tail = resampler.flush();
            append_samples_le(&mut out, &tail);
        }

        self.emitted_pcm_bytes = self.emitted_pcm_bytes.saturating_add(out.len());
        if self.emitted_pcm_bytes > MAX_TTS_SEGMENT_PCM_BYTES {
            return Err(VoiceStageError::non_retryable(
                "voice_tts_failed",
                "TTS segment exceeded 30 second audio limit",
            ));
        }
        Ok(out)
    }

    fn process_bytes(&mut self, bytes: &[u8]) -> Result<Vec<u8>, VoiceStageError> {
        match self.format {
            TtsInputFormat::Pcm24k => self.emit_pcm_bytes(bytes),
            TtsInputFormat::Wav => self.process_wav_bytes(bytes),
        }
    }

    fn process_wav_bytes(&mut self, bytes: &[u8]) -> Result<Vec<u8>, VoiceStageError> {
        let mut out = Vec::new();
        let mut cursor = bytes;

        loop {
            match self.wav_state {
                WavParseState::RiffHeader => {
                    let need = 12usize.saturating_sub(self.wav_buf.len());
                    let take = need.min(cursor.len());
                    self.wav_buf.extend_from_slice(&cursor[..take]);
                    cursor = &cursor[take..];
                    if self.wav_buf.len() < 12 {
                        break;
                    }
                    if &self.wav_buf[0..4] != b"RIFF" || &self.wav_buf[8..12] != b"WAVE" {
                        return Err(VoiceStageError::non_retryable(
                            "voice_format_unsupported",
                            "TTS response is not a valid RIFF/WAVE stream",
                        ));
                    }
                    self.wav_buf.clear();
                    self.wav_state = WavParseState::ChunkHeader;
                }
                WavParseState::ChunkHeader => {
                    let need = 8usize.saturating_sub(self.wav_buf.len());
                    let take = need.min(cursor.len());
                    self.wav_buf.extend_from_slice(&cursor[..take]);
                    cursor = &cursor[take..];
                    if self.wav_buf.len() < 8 {
                        break;
                    }
                    let id = [
                        self.wav_buf[0],
                        self.wav_buf[1],
                        self.wav_buf[2],
                        self.wav_buf[3],
                    ];
                    let chunk_size = u32::from_le_bytes([
                        self.wav_buf[4],
                        self.wav_buf[5],
                        self.wav_buf[6],
                        self.wav_buf[7],
                    ]);
                    self.wav_buf.clear();

                    if &id == b"fmt " {
                        if !(16..=4096).contains(&chunk_size) {
                            return Err(VoiceStageError::non_retryable(
                                "voice_format_unsupported",
                                "Unsupported WAV fmt chunk size",
                            ));
                        }
                        self.wav_state = WavParseState::FmtBody {
                            remaining: chunk_size as usize,
                        };
                    } else if &id == b"data" {
                        if !self.fmt_seen {
                            return Err(VoiceStageError::non_retryable(
                                "voice_format_unsupported",
                                "WAV data chunk appeared before fmt chunk",
                            ));
                        }
                        let remaining = if chunk_size == 0xFFFF_FFFF || chunk_size == 0x7FFF_FFFF {
                            None
                        } else {
                            Some(chunk_size as usize)
                        };
                        self.wav_state = WavParseState::DataStream { remaining };
                    } else {
                        // Skip extension chunks (`LIST`, `INFO`, `JUNK`, `fact`, etc.)
                        let pad = (chunk_size & 1) == 1;
                        self.wav_state = WavParseState::SkipBody {
                            remaining: chunk_size as usize,
                            pad_byte: pad,
                        };
                    }
                }
                WavParseState::FmtBody { remaining } => {
                    let take = remaining.min(cursor.len());
                    self.wav_buf.extend_from_slice(&cursor[..take]);
                    cursor = &cursor[take..];
                    let left = remaining - take;
                    if left > 0 {
                        self.wav_state = WavParseState::FmtBody { remaining: left };
                        break;
                    }
                    let audio_format = u16::from_le_bytes([self.wav_buf[0], self.wav_buf[1]]);
                    let channels = u16::from_le_bytes([self.wav_buf[2], self.wav_buf[3]]);
                    let sample_rate = u32::from_le_bytes([
                        self.wav_buf[4],
                        self.wav_buf[5],
                        self.wav_buf[6],
                        self.wav_buf[7],
                    ]);
                    let bits_per_sample = u16::from_le_bytes([self.wav_buf[14], self.wav_buf[15]]);
                    let pad = (self.wav_buf.len() & 1) == 1;
                    self.wav_buf.clear();

                    if audio_format != 1 || bits_per_sample != 16 {
                        return Err(VoiceStageError::non_retryable(
                            "voice_format_unsupported",
                            "Only 16-bit uncompressed PCM WAV is supported",
                        ));
                    }
                    if !(1..=2).contains(&channels) {
                        return Err(VoiceStageError::non_retryable(
                            "voice_format_unsupported",
                            format!("Unsupported WAV channel count: {channels}"),
                        ));
                    }
                    if !(8_000..=48_000).contains(&sample_rate) {
                        return Err(VoiceStageError::non_retryable(
                            "voice_format_unsupported",
                            format!("Unsupported WAV sample rate: {sample_rate}"),
                        ));
                    }

                    self.fmt_seen = true;
                    self.wav_channels = channels;
                    self.wav_sample_rate = sample_rate;
                    self.resampler = Some(ContinuousMonoResampler::new(
                        sample_rate,
                        NORMALIZED_TTS_SAMPLE_RATE,
                    ));

                    if pad {
                        self.wav_state = WavParseState::SkipBody {
                            remaining: 1,
                            pad_byte: false,
                        };
                    } else {
                        self.wav_state = WavParseState::ChunkHeader;
                    }
                }
                WavParseState::SkipBody {
                    remaining,
                    pad_byte,
                } => {
                    let total = remaining + usize::from(pad_byte);
                    let take = total.min(cursor.len());
                    cursor = &cursor[take..];
                    let left = total - take;
                    if left > 0 {
                        self.wav_state = WavParseState::SkipBody {
                            remaining: left,
                            pad_byte: false,
                        };
                        break;
                    }
                    self.wav_state = WavParseState::ChunkHeader;
                }
                WavParseState::DataStream { remaining } => {
                    if cursor.is_empty() {
                        break;
                    }
                    let slice = match remaining {
                        Some(rem) => {
                            let take = rem.min(cursor.len());
                            let s = &cursor[..take];
                            cursor = &cursor[take..];
                            let next_rem = rem - take;
                            self.wav_state = WavParseState::DataStream {
                                remaining: Some(next_rem),
                            };
                            s
                        }
                        None => {
                            let s = cursor;
                            cursor = &[];
                            s
                        }
                    };
                    if !slice.is_empty() {
                        let chunk_out = self.emit_pcm_bytes(slice)?;
                        out.extend_from_slice(&chunk_out);
                    }
                    if cursor.is_empty() || matches!(remaining, Some(0)) {
                        break;
                    }
                }
            }
        }

        Ok(out)
    }

    fn emit_pcm_bytes(&mut self, bytes: &[u8]) -> Result<Vec<u8>, VoiceStageError> {
        let frame_bytes = (self.wav_channels as usize) * 2;
        self.pcm_carry.extend_from_slice(bytes);
        let usable = (self.pcm_carry.len() / frame_bytes) * frame_bytes;
        if usable == 0 {
            return Ok(Vec::new());
        }

        let mut mono_samples = Vec::with_capacity(usable / frame_bytes);
        let raw = &self.pcm_carry[..usable];
        if self.wav_channels == 1 {
            for pair in raw.chunks_exact(2) {
                mono_samples.push(i16::from_le_bytes([pair[0], pair[1]]));
            }
        } else {
            for quad in raw.chunks_exact(4) {
                let left = i16::from_le_bytes([quad[0], quad[1]]) as i32;
                let right = i16::from_le_bytes([quad[2], quad[3]]) as i32;
                mono_samples.push(((left + right) / 2) as i16);
            }
        }
        self.pcm_carry.drain(..usable);

        let resampled = if let Some(resampler) = &mut self.resampler {
            resampler.push(&mono_samples)
        } else {
            mono_samples
        };

        let mut out = Vec::with_capacity(resampled.len() * 2);
        append_samples_le(&mut out, &resampled);

        self.emitted_pcm_bytes = self.emitted_pcm_bytes.saturating_add(out.len());
        if self.emitted_pcm_bytes > MAX_TTS_SEGMENT_PCM_BYTES {
            return Err(VoiceStageError::non_retryable(
                "voice_tts_failed",
                "TTS segment exceeded 30 second audio limit",
            ));
        }

        Ok(out)
    }
}

fn append_samples_le(out: &mut Vec<u8>, samples: &[i16]) {
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
}

fn check_not_compressed_magic(buf: &[u8]) -> Result<(), VoiceStageError> {
    if buf.len() >= 3 && &buf[0..3] == b"ID3" {
        return Err(VoiceStageError::non_retryable(
            "voice_format_unsupported",
            "Compressed MP3 (ID3) TTS output is unsupported; expected PCM or WAV",
        ));
    }
    if buf.len() >= 2 && buf[0] == 0xFF && (buf[1] & 0xE0) == 0xE0 && (buf[1] & 0x06) != 0 {
        return Err(VoiceStageError::non_retryable(
            "voice_format_unsupported",
            "Compressed MPEG/MP3 TTS output is unsupported; expected PCM or WAV",
        ));
    }
    if buf.len() >= 4 && &buf[0..4] == b"OggS" {
        return Err(VoiceStageError::non_retryable(
            "voice_format_unsupported",
            "Compressed Ogg/Opus TTS output is unsupported; expected PCM or WAV",
        ));
    }
    if buf.len() >= 4 && &buf[0..4] == b"fLaC" {
        return Err(VoiceStageError::non_retryable(
            "voice_format_unsupported",
            "Compressed FLAC TTS output is unsupported; expected PCM or WAV",
        ));
    }
    if buf.len() >= 8 && &buf[4..8] == b"ftyp" {
        return Err(VoiceStageError::non_retryable(
            "voice_format_unsupported",
            "Compressed MP4/M4A TTS output is unsupported; expected PCM or WAV",
        ));
    }
    Ok(())
}
