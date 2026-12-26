"""Real CPU-only sherpa-onnx inference runtime adapters & WAV/PCM helpers for BotSeat voice-local.

`sherpa_onnx` is imported lazily inside `SherpaOnnxBackend` so control-plane operations
and integration tests run cleanly even on hosts without `sherpa-onnx` wheels installed.
"""

from __future__ import annotations

import array
import os
import struct
import sys
from collections.abc import Iterator, Sequence
from pathlib import Path
from typing import Any, Literal

PCM_CHUNK_BYTES = 4800  # 100 ms of 24 kHz mono 16-bit PCM (2400 samples * 2 bytes)
TARGET_STT_SAMPLE_RATE = 16000
TARGET_TTS_SAMPLE_RATE = 24000

# Kokoro multi-lang v1_1 speaker IDs (103 speakers in sherpa-onnx):
#   0-1: American English female (af_maple=0, af_sol=1)
#   2:   British English female (bf_vale=2)
#   3-57: Mandarin Chinese female (zf_001..zf_099 sorted)
#   58-102: Mandarin Chinese male (zm_009..zm_100 sorted)
KOKORO_VOICE_SPEAKER_IDS: dict[str, int] = {
    "zf_001": 3,
    "zf_002": 4,
    "zf_003": 5,
    "zf_004": 6,
    "zm_001": 58,
    "zm_002": 59,
    "zm_003": 60,
    "zm_004": 61,
    "af_maple": 0,
    "af_sol": 1,
    "bf_vale": 2,
    "af_heart": 0,
    "af_bella": 1,
    "am_adam": 58,
}


class VoiceRuntimeError(Exception):
    """Structured error carrying a BotSeat error code and HTTP status."""

    def __init__(
        self,
        code: str,
        status_code: int,
        message: str,
        *,
        retryable: bool = False,
    ) -> None:
        super().__init__(message)
        self.code = code
        self.status_code = status_code
        self.message = message
        self.retryable = retryable


def resolve_kokoro_speaker_id(voice_id: str | None) -> int:
    if not voice_id or not voice_id.strip():
        return KOKORO_VOICE_SPEAKER_IDS["zf_001"]
    return KOKORO_VOICE_SPEAKER_IDS.get(voice_id.strip(), KOKORO_VOICE_SPEAKER_IDS["zf_001"])


def parse_wav_pcm16_mono(
    wav_bytes: bytes,
    target_sample_rate: int = TARGET_STT_SAMPLE_RATE,
) -> tuple[list[float], int]:
    """Parse 16-bit PCM WAV (8-48 kHz, mono/stereo) into normalized float samples."""
    if len(wav_bytes) < 44 or wav_bytes[0:4] != b"RIFF" or wav_bytes[8:12] != b"WAVE":
        raise VoiceRuntimeError(
            "voice_format_unsupported",
            400,
            "Input audio must be a RIFF/WAVE PCM16 file",
        )

    offset = 12
    total_len = len(wav_bytes)
    audio_format: int | None = None
    channels: int | None = None
    sample_rate: int | None = None
    bits_per_sample: int | None = None
    data_payload: bytes | None = None

    while offset + 8 <= total_len:
        chunk_id = wav_bytes[offset : offset + 4]
        chunk_size = struct.unpack_from("<I", wav_bytes, offset + 4)[0]
        chunk_start = offset + 8
        chunk_end = chunk_start + chunk_size
        if chunk_end > total_len:
            raise VoiceRuntimeError("voice_format_unsupported", 400, "WAV chunk is truncated")
        if chunk_id == b"fmt ":
            if chunk_size < 16:
                raise VoiceRuntimeError("voice_format_unsupported", 400, "WAV fmt chunk is malformed")
            audio_format, channels, sample_rate, _br, _ba, bits_per_sample = struct.unpack_from(
                "<HHIIHH", wav_bytes, chunk_start
            )
        elif chunk_id == b"data":
            data_payload = wav_bytes[chunk_start:chunk_end]
            break
        offset = chunk_end + (chunk_size & 1)

    if audio_format is None or channels is None or sample_rate is None or bits_per_sample is None:
        raise VoiceRuntimeError("voice_format_unsupported", 400, "WAV is missing fmt chunk")
    if data_payload is None:
        raise VoiceRuntimeError("voice_format_unsupported", 400, "WAV is missing data chunk")
    if audio_format != 1 or bits_per_sample != 16:
        raise VoiceRuntimeError("voice_format_unsupported", 400, "Only 16-bit PCM WAV is supported")
    if channels not in (1, 2) or sample_rate < 8000 or sample_rate > 48000:
        raise VoiceRuntimeError("voice_format_unsupported", 400, "Unsupported WAV channels or sample rate")

    frame_bytes = channels * 2
    if len(data_payload) % frame_bytes != 0:
        raise VoiceRuntimeError("voice_format_unsupported", 400, "WAV PCM data is misaligned")

    pcm = array.array("h")
    pcm.frombytes(data_payload)
    if sys.byteorder != "little":
        pcm.byteswap()

    if channels == 1:
        mono = [sample / 32768.0 for sample in pcm]
    else:
        mono = [((pcm[i] + pcm[i + 1]) * 0.5) / 32768.0 for i in range(0, len(pcm), 2)]

    if sample_rate == target_sample_rate or len(mono) <= 1:
        return mono, target_sample_rate
    return _linear_resample(mono, sample_rate, target_sample_rate), target_sample_rate


def _linear_resample(samples: Sequence[float], src_rate: int, dst_rate: int) -> list[float]:
    if src_rate == dst_rate or not samples:
        return list(samples)
    src_len = len(samples)
    if src_len == 1:
        return [float(samples[0])]
    dst_len = max(1, int(round(src_len * dst_rate / src_rate)))
    ratio = src_rate / dst_rate
    out: list[float] = [0.0] * dst_len
    last_idx = src_len - 1
    for i in range(dst_len):
        pos = i * ratio
        idx = int(pos)
        if idx >= last_idx:
            out[i] = float(samples[last_idx])
        else:
            frac = pos - idx
            out[i] = float(samples[idx]) * (1.0 - frac) + float(samples[idx + 1]) * frac
    return out


def resample_float_to_pcm16_24k(
    samples: Sequence[float],
    src_sample_rate: int,
    target_sample_rate: int = TARGET_TTS_SAMPLE_RATE,
) -> bytes:
    if src_sample_rate <= 0:
        raise VoiceRuntimeError("voice_tts_failed", 500, "Invalid synthesized sample rate")
    resampled = (
        samples
        if src_sample_rate == target_sample_rate
        else _linear_resample(samples, src_sample_rate, target_sample_rate)
    )
    pcm = array.array("h")
    for sample in resampled:
        clamped = max(-1.0, min(1.0, float(sample)))
        scaled = max(-32768, min(32767, int(round(clamped * 32767.0))))
        pcm.append(scaled)
    if sys.byteorder != "little":
        pcm.byteswap()
    return pcm.tobytes()


def wrap_pcm16_as_wav(
    pcm_bytes: bytes,
    sample_rate: int = TARGET_TTS_SAMPLE_RATE,
    channels: int = 1,
) -> bytes:
    bits_per_sample = 16
    byte_rate = sample_rate * channels * (bits_per_sample // 8)
    block_align = channels * (bits_per_sample // 8)
    data_size = len(pcm_bytes)
    header = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        36 + data_size,
        b"WAVE",
        b"fmt ",
        16,
        1,
        channels,
        sample_rate,
        byte_rate,
        block_align,
        bits_per_sample,
        b"data",
        data_size,
    )
    return header + pcm_bytes


class SherpaOnnxBackend:
    """Real CPU-only sherpa-onnx inference adapter (SenseVoice, Whisper, Kokoro, Silero VAD)."""

    def __init__(self, num_threads: int | None = None) -> None:
        if num_threads is not None:
            self.num_threads = max(1, int(num_threads))
        else:
            env_threads = os.environ.get("VOICE_LOCAL_NUM_THREADS")
            if env_threads and env_threads.isdigit():
                self.num_threads = max(1, int(env_threads))
            else:
                self.num_threads = max(1, min(4, os.cpu_count() or 2))

    @staticmethod
    def is_available() -> bool:
        try:
            import sherpa_onnx  # type: ignore[import-not-found]  # noqa: F401

            return True
        except ImportError:
            return False

    @staticmethod
    def _import_sherpa() -> Any:
        try:
            import sherpa_onnx  # type: ignore[import-not-found]
        except ImportError as exc:
            raise VoiceRuntimeError(
                "voice_local_runtime_unavailable",
                503,
                "sherpa-onnx runtime is not installed in this environment",
            ) from exc
        return sherpa_onnx

    @staticmethod
    def _infer_runtime_kind(model_id: str, spec: dict[str, Any]) -> str:
        explicit = str(spec.get("runtimeKind", "")).strip()
        if explicit:
            return explicit
        if "sensevoice" in model_id:
            return "sensevoice"
        if "whisper" in model_id:
            return "whisper"
        if "kokoro" in model_id:
            return "kokoro"
        return "silero_vad"

    def load_model(self, model_id: str, spec: dict[str, Any], model_dir: Path) -> Any:
        sherpa_onnx = self._import_sherpa()
        kind = self._infer_runtime_kind(model_id, spec)

        if kind == "sensevoice":
            return sherpa_onnx.OfflineRecognizer.from_sense_voice(
                model=str(model_dir / "model.int8.onnx"),
                tokens=str(model_dir / "tokens.txt"),
                num_threads=self.num_threads,
                use_itn=True,
                provider="cpu",
            )

        if kind == "whisper":
            encoder = (
                model_dir / "turbo-encoder.int8.onnx"
                if (model_dir / "turbo-encoder.int8.onnx").is_file()
                else model_dir / "encoder.int8.onnx"
            )
            decoder = (
                model_dir / "turbo-decoder.int8.onnx"
                if (model_dir / "turbo-decoder.int8.onnx").is_file()
                else model_dir / "decoder.int8.onnx"
            )
            tokens = (
                model_dir / "turbo-tokens.txt"
                if (model_dir / "turbo-tokens.txt").is_file()
                else model_dir / "tokens.txt"
            )
            return sherpa_onnx.OfflineRecognizer.from_whisper(
                encoder=str(encoder),
                decoder=str(decoder),
                tokens=str(tokens),
                num_threads=self.num_threads,
                provider="cpu",
            )

        if kind == "kokoro":
            data_dir = model_dir / "espeak-ng-data"
            dict_dir = model_dir / "dict"
            lexicons = [
                str(model_dir / name)
                for name in ("lexicon-us-en.txt", "lexicon-zh.txt")
                if (model_dir / name).is_file()
            ]
            kokoro_cfg = sherpa_onnx.OfflineTtsKokoroModelConfig(
                model=str(model_dir / "model.onnx"),
                voices=str(model_dir / "voices.bin"),
                tokens=str(model_dir / "tokens.txt"),
                data_dir=str(data_dir) if data_dir.is_dir() else "",
                dict_dir=str(dict_dir) if dict_dir.is_dir() else "",
                lexicon=",".join(lexicons),
            )
            model_cfg = sherpa_onnx.OfflineTtsModelConfig(
                kokoro=kokoro_cfg,
                num_threads=self.num_threads,
                provider="cpu",
            )
            return sherpa_onnx.OfflineTts(sherpa_onnx.OfflineTtsConfig(model=model_cfg))

        if kind == "silero_vad":
            vad_cfg = sherpa_onnx.VadModelConfig(
                silero_vad=sherpa_onnx.SileroVadModelConfig(
                    model=str(model_dir / "silero_vad.onnx"),
                    threshold=0.5,
                    min_silence_duration=0.25,
                    min_speech_duration=0.25,
                    window_size=512,
                ),
                sample_rate=TARGET_STT_SAMPLE_RATE,
                num_threads=1,
                provider="cpu",
            )
            return sherpa_onnx.VoiceActivityDetector(vad_cfg, buffer_size_in_seconds=30.0)

        raise VoiceRuntimeError("voice_model_not_ready", 409, f"Unsupported runtime kind: {kind}")

    def transcribe(self, handle: Any, wav_bytes: bytes) -> str:
        samples, sample_rate = parse_wav_pcm16_mono(wav_bytes, TARGET_STT_SAMPLE_RATE)
        if not samples:
            return ""
        try:
            stream = handle.create_stream()
            stream.accept_waveform(sample_rate, samples)
            handle.decode_stream(stream)
            return str(stream.result.text).strip()
        except VoiceRuntimeError:
            raise
        except Exception as exc:
            raise VoiceRuntimeError(
                "voice_stt_failed",
                500,
                f"Local STT inference failed ({type(exc).__name__})",
                retryable=True,
            ) from exc

    def synthesize(
        self,
        handle: Any,
        text: str,
        voice_id: str | None,
        response_format: Literal["pcm", "wav"],
    ) -> Iterator[bytes]:
        if response_format not in ("pcm", "wav"):
            raise VoiceRuntimeError(
                "voice_format_unsupported",
                400,
                "Supported response formats are pcm and wav",
            )
        sid = resolve_kokoro_speaker_id(voice_id)
        try:
            audio = handle.generate(text, sid=sid, speed=1.0)
            pcm_bytes = resample_float_to_pcm16_24k(
                audio.samples,
                int(audio.sample_rate),
                TARGET_TTS_SAMPLE_RATE,
            )
        except VoiceRuntimeError:
            raise
        except Exception as exc:
            raise VoiceRuntimeError(
                "voice_tts_failed",
                500,
                f"Local TTS inference failed ({type(exc).__name__})",
                retryable=True,
            ) from exc

        if response_format == "wav":
            yield wrap_pcm16_as_wav(pcm_bytes, sample_rate=TARGET_TTS_SAMPLE_RATE, channels=1)
            return

        for offset in range(0, len(pcm_bytes), PCM_CHUNK_BYTES):
            yield pcm_bytes[offset : offset + PCM_CHUNK_BYTES]
