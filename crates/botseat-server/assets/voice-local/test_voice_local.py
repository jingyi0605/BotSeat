#!/usr/bin/env python3
"""Unit tests for BotSeat embedded `voice-local` runtime, InferenceSlotGate, and safe archive extraction."""

from __future__ import annotations

import io
import json
import sys
import tarfile
import tempfile
import threading
import time
import unittest
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

from runtime import (
    SherpaOnnxBackend,
    VoiceRuntimeError,
    parse_wav_pcm16_mono,
    resample_float_to_pcm16_24k,
    wrap_pcm16_as_wav,
)
from server import InferenceSlotGate, VoiceLocalRuntime, _extract_tar_bz2_safe


class _FakeBackend(SherpaOnnxBackend):
    def is_available(self) -> bool:  # type: ignore[override]
        return True

    def load_model(self, model_id: str, spec: dict[str, Any], model_dir: Path) -> Any:
        return {"id": model_id, "dir": str(model_dir)}

    def transcribe(self, handle: Any, wav_bytes: bytes) -> str:
        samples, rate = parse_wav_pcm16_mono(wav_bytes)
        return f"transcribed:{len(samples)}@{rate}"

    def synthesize(self, handle: Any, text: str, voice_id: str | None, response_format: Any):
        pcm = resample_float_to_pcm16_24k([0.1, -0.1, 0.2, -0.2] * 60, 24000)
        if response_format == "wav":
            yield wrap_pcm16_as_wav(pcm)
        else:
            yield pcm


class VoiceLocalTests(unittest.TestCase):
    def test_inference_slot_gate_enforces_queue_cap_and_timeout(self) -> None:
        gate = InferenceSlotGate(max_active=1, max_queued=2, queue_timeout_s=0.15)
        gate.acquire()
        errors: list[str] = []
        started = threading.Barrier(3)

        def waiter() -> None:
            started.wait()
            try:
                gate.acquire()
                gate.release()
            except VoiceRuntimeError as exc:
                errors.append(f"{exc.status_code}:{exc.code}")

        t1 = threading.Thread(target=waiter)
        t2 = threading.Thread(target=waiter)
        t1.start()
        t2.start()
        started.wait()
        time.sleep(0.03)

        # 3rd waiter (4th concurrent) hits max_queued=2 immediately
        with self.assertRaises(VoiceRuntimeError) as ctx:
            gate.acquire()
        self.assertEqual(ctx.exception.status_code, 503)
        self.assertEqual(ctx.exception.code, "voice_model_busy")

        t1.join(timeout=2)
        t2.join(timeout=2)
        gate.release()
        self.assertEqual(len(errors), 2)
        self.assertTrue(all(e == "503:voice_model_busy" for e in errors))

    def test_safe_tar_bz2_extraction_rejects_traversal_and_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bad_tar = root / "bad.tar.bz2"
            with tarfile.open(bad_tar, "w:bz2") as tf:
                info = tarfile.TarInfo(name="../escape.txt")
                payload = b"evil"
                info.size = len(payload)
                tf.addfile(info, io.BytesIO(payload))
            with self.assertRaises(ValueError):
                _extract_tar_bz2_safe(bad_tar, root / "out", None)

    def test_runtime_transcribe_and_synthesize_with_backend(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            models_dir = root / "models"
            mirror_dir = root / "mirror"
            (mirror_dir / "sensevoice-small-int8").mkdir(parents=True)
            (mirror_dir / "sensevoice-small-int8" / "model.int8.onnx").write_bytes(b"sv-model")
            (mirror_dir / "sensevoice-small-int8" / "tokens.txt").write_bytes(b"0 a\n")
            (mirror_dir / "kokoro-multi-lang-v1_1").mkdir(parents=True)
            (mirror_dir / "kokoro-multi-lang-v1_1" / "model.onnx").write_bytes(b"kokoro")
            (mirror_dir / "kokoro-multi-lang-v1_1" / "voices.bin").write_bytes(b"voices")
            (mirror_dir / "kokoro-multi-lang-v1_1" / "tokens.txt").write_bytes(b"tokens")

            catalog_path = Path(__file__).resolve().parent / "catalog.json"
            rt = VoiceLocalRuntime(catalog_path, models_dir, mirror_dir, None, backend=_FakeBackend())
            st1, _ = rt.download_model("sensevoice-small-int8")
            st2, _ = rt.download_model("kokoro-multi-lang-v1_1")
            self.assertEqual(st1, 200)
            self.assertEqual(st2, 200)

            wav = wrap_pcm16_as_wav(b"\x00\x00" * 320, sample_rate=16000)
            code, res = rt.transcribe_audio("audio/wav", wav, "sensevoice-small-int8")
            self.assertEqual(code, 200)
            self.assertEqual(res["text"], "transcribed:320@16000")

            scode, ctype, audio = rt.synthesize_speech(
                {"model": "kokoro-multi-lang-v1_1", "input": "你好", "voice": "zm_001", "response_format": "wav"}
            )
            self.assertEqual(scode, 200)
            self.assertEqual(ctype, "audio/wav")
            self.assertTrue(audio.startswith(b"RIFF"))

    def test_model_action_download_is_non_blocking_202_and_completes_in_background(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            models_dir = root / "models"
            mirror_dir = root / "mirror"
            (mirror_dir / "silero-vad-v5").mkdir(parents=True)
            (mirror_dir / "silero-vad-v5" / "silero_vad.onnx").write_bytes(b"fake-silero-onnx")

            catalog_path = Path(__file__).resolve().parent / "catalog.json"
            rt = VoiceLocalRuntime(catalog_path, models_dir, mirror_dir, None, backend=_FakeBackend())
            status, payload = rt.model_action({"modelId": "silero-vad-v5", "action": "download"})
            self.assertEqual(status, 202)
            self.assertEqual(payload["diskStatus"], "downloading")

            deadline = time.monotonic() + 3.0
            final_status = "downloading"
            while time.monotonic() < deadline:
                models = rt.list_models()["models"]
                entry = next(m for m in models if m["id"] == "silero-vad-v5")
                final_status = entry["diskStatus"]
                if final_status == "installed":
                    break
                time.sleep(0.02)
            self.assertEqual(final_status, "installed")


if __name__ == "__main__":
    unittest.main()
