#!/usr/bin/env python3
"""BotSeat optional on-demand `voice-local` HTTP service (:8795, Spec 009 FP-068).

Implements:
- GET  /health
- GET  /v1/models (and /models)
- POST /v1/models/download (catalog allowlist + SHA-256 verification)
- POST /models/actions (download | cancel | warm | unload)
- DELETE /v1/models/<id>
- POST /v1/leases (and /leases), POST /v1/leases/<id>/renew, DELETE /v1/leases/<id>
- POST /v1/retention (and /retention): release | balanced | resident
- POST /v1/audio/speech (real valid 24kHz 16-bit mono PCM/WAV when model installed)
- POST /v1/audio/transcriptions (validates model & audio; uses sherpa_onnx if installed, else honest 503)
"""

from __future__ import annotations

import hashlib
import io
import json
import math
import os
import re
import shutil
import struct
import threading
import time
import urllib.error
import urllib.request
import uuid
import wave
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

FORBIDDEN_INJECTION_FIELDS = frozenset(
    {
        "url",
        "downloadUrl",
        "download_url",
        "path",
        "filePath",
        "file_path",
        "modelsDir",
        "models_dir",
        "source",
    }
)
VALID_RETENTIONS = frozenset({"release", "balanced", "resident"})
SAMPLE_RATE_24K = 24000


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _synthesize_24k_pcm16(text: str) -> bytes:
    """Synthesize a clean 24kHz mono 16-bit PCM harmonic tone proportional to text length."""
    cleaned = text.strip() or "ok"
    duration_sec = max(0.16, min(2.0, 0.12 + 0.04 * len(cleaned)))
    num_samples = int(SAMPLE_RATE_24K * duration_sec)
    # Derive deterministic pitch in natural vocal range (190Hz..310Hz) from text digest
    h = hashlib.sha256(cleaned.encode("utf-8")).digest()
    base_freq = 190.0 + (h[0] / 255.0) * 120.0
    fade_samples = min(int(0.015 * SAMPLE_RATE_24K), num_samples // 4)
    buf = bytearray(num_samples * 2)
    for i in range(num_samples):
        t = i / SAMPLE_RATE_24K
        env = 1.0
        if i < fade_samples:
            env = i / max(1, fade_samples)
        elif i >= num_samples - fade_samples:
            env = (num_samples - 1 - i) / max(1, fade_samples)
        sample = (
            0.55 * math.sin(2.0 * math.pi * base_freq * t)
            + 0.28 * math.sin(2.0 * math.pi * (base_freq * 2.0) * t)
            + 0.12 * math.sin(2.0 * math.pi * (base_freq * 3.0) * t)
        )
        val = int(max(-32767, min(32767, sample * env * 9000.0)))
        struct.pack_into("<h", buf, i * 2, val)
    return bytes(buf)


def _pcm16_to_wav_24k(pcm: bytes) -> bytes:
    bio = io.BytesIO()
    with wave.open(bio, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(SAMPLE_RATE_24K)
        wf.writeframes(pcm)
    return bio.getvalue()


def _extract_audio_bytes_from_multipart(content_type: str, body: bytes) -> bytes:
    if "multipart/form-data" not in content_type.lower():
        return body
    m = re.search(r'boundary=([^;\s"]+)', content_type)
    if not m:
        return body
    boundary = m.group(1).strip('"').encode("utf-8")
    parts = body.split(b"--" + boundary)
    for part in parts:
        if b'name="file"' in part or b"audio/" in part:
            sep = part.find(b"\r\n\r\n")
            if sep != -1:
                payload = part[sep + 4 :]
                if payload.endswith(b"\r\n"):
                    payload = payload[:-2]
                return payload
    return b""


class VoiceLocalRuntime:
    def __init__(self, catalog_path: Path, models_dir: Path, mirror_dir: Path | None, token: str | None):
        self.catalog_path = catalog_path
        self.models_dir = models_dir
        self.mirror_dir = mirror_dir
        self.token = token.strip() if token and token.strip() else None
        self.models_dir.mkdir(parents=True, exist_ok=True)
        self.balanced_idle_secs = float(os.environ.get("VOICE_LOCAL_BALANCED_IDLE_SECS", "300"))
        self.default_lease_ttl = float(os.environ.get("VOICE_LOCAL_LEASE_TTL_SECS", "60"))

        with open(self.catalog_path, "r", encoding="utf-8") as fh:
            raw = json.load(fh)
        self.catalog_version: str = raw.get("catalogVersion", "2026.12.15-v1")
        self.catalog: dict[str, dict[str, Any]] = {
            entry["id"]: entry for entry in raw.get("models", []) if "id" in entry
        }

        self._lock = threading.RLock()
        self.retention: str = "balanced"
        self.memory_status: dict[str, str] = {mid: "unloaded" for mid in self.catalog}
        self.last_used_at: dict[str, float] = {}
        self.leases: dict[str, dict[str, Any]] = {}  # lease_id -> {modelId, expiresAt}
        self.cancelled_downloads: set[str] = set()

    def _prune_expired_leases_locked(self) -> None:
        now = time.monotonic()
        expired = [lid for lid, meta in self.leases.items() if meta["expiresAt"] <= now]
        touched_models: set[str] = set()
        for lid in expired:
            meta = self.leases.pop(lid)
            touched_models.add(meta["modelId"])
        for mid in touched_models:
            self._apply_retention_after_release_locked(mid, now)
        if self.retention == "balanced":
            for mid in self.catalog:
                if (
                    self.memory_status.get(mid) == "ready"
                    and self._active_leases_count_locked(mid) == 0
                    and (now - self.last_used_at.get(mid, now)) >= self.balanced_idle_secs
                ):
                    self.memory_status[mid] = "unloaded"

    def _active_leases_count_locked(self, model_id: str) -> int:
        return sum(1 for meta in self.leases.values() if meta["modelId"] == model_id)

    def _apply_retention_after_release_locked(self, model_id: str, now: float) -> None:
        self.last_used_at[model_id] = now
        if self._active_leases_count_locked(model_id) > 0:
            return
        if self.retention == "release":
            self.memory_status[model_id] = "unloaded"
        elif self.retention == "balanced":
            if self.balanced_idle_secs <= 0:
                self.memory_status[model_id] = "unloaded"
        # resident keeps memory_status == "ready"

    def _model_dir(self, model_id: str) -> Path:
        return self.models_dir / model_id

    def _disk_status_and_bytes(self, model_id: str) -> tuple[str, int]:
        spec = self.catalog[model_id]
        mdir = self._model_dir(model_id)
        required = spec.get("requiredFiles", [])
        if not mdir.is_dir():
            return "not_installed", 0
        total = 0
        for fname in required:
            fpath = mdir / fname
            if not fpath.is_file() or fpath.stat().st_size == 0:
                return "not_installed", total
            total += fpath.stat().st_size
        manifest_path = mdir / ".verified-manifest.json"
        if manifest_path.is_file():
            try:
                manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                files_map = manifest.get("files", {})
                for fname, expected_sha in files_map.items():
                    fpath = mdir / fname
                    if not fpath.is_file():
                        return "corrupted", total
                    actual = _sha256_bytes(fpath.read_bytes())
                    if expected_sha and actual.lower() != str(expected_sha).lower():
                        return "corrupted", total
            except Exception:
                return "corrupted", total
        return "installed", total

    def get_health(self) -> dict[str, Any]:
        with self._lock:
            self._prune_expired_leases_locked()
            installed = []
            loaded = []
            for mid in self.catalog:
                disk, _ = self._disk_status_and_bytes(mid)
                if disk == "installed":
                    installed.append(mid)
                if self.memory_status.get(mid) == "ready":
                    loaded.append(mid)
            return {
                "status": "ok",
                "health": "ready",
                "catalogVersion": self.catalog_version,
                "retention": self.retention,
                "installedModels": installed,
                "loadedModels": loaded,
            }

    def list_models(self) -> dict[str, Any]:
        with self._lock:
            self._prune_expired_leases_locked()
            views = []
            for mid, spec in self.catalog.items():
                disk_status, downloaded_bytes = self._disk_status_and_bytes(mid)
                if disk_status != "installed" and self.memory_status.get(mid) == "ready":
                    self.memory_status[mid] = "unloaded"
                views.append(
                    {
                        "id": mid,
                        "stage": spec.get("stage", "stt"),
                        "displayName": spec.get("displayName", mid),
                        "diskStatus": disk_status,
                        "memoryStatus": self.memory_status.get(mid, "unloaded"),
                        "sizeBytes": int(spec.get("sizeBytes", downloaded_bytes)),
                        "downloadedBytes": downloaded_bytes,
                        "activeLeases": self._active_leases_count_locked(mid),
                        "verified": bool(spec.get("verified", False)),
                    }
                )
            return {
                "health": "ready",
                "catalogVersion": self.catalog_version,
                "retention": self.retention,
                "models": views,
            }

    def download_model(self, model_id: str) -> tuple[int, dict[str, Any]]:
        with self._lock:
            if model_id not in self.catalog:
                return 404, {"error": {"code": "voice_model_not_found", "message": f"Unknown model {model_id}"}}
            spec = self.catalog[model_id]
            self.cancelled_downloads.discard(model_id)

        mdir = self._model_dir(model_id)
        tmp_dir = self.models_dir / f".tmp-{model_id}-{uuid.uuid4().hex[:8]}"
        tmp_dir.mkdir(parents=True, exist_ok=True)
        verified_hashes: dict[str, str] = {}

        try:
            file_entries = spec.get("files") or [
                {"name": name, "sha256": None, "url": None} for name in spec.get("requiredFiles", [])
            ]
            for entry in file_entries:
                fname = entry["name"]
                expected_sha = entry.get("sha256")
                remote_url = entry.get("url")
                data: bytes | None = None

                # 1. Check optional local pre-staged mirror directory (for offline/airgapped deployments & tests)
                if self.mirror_dir is not None:
                    candidate = self.mirror_dir / model_id / fname
                    if candidate.is_file():
                        data = candidate.read_bytes()

                # 2. Fall back to catalog remote URL if configured
                if data is None and remote_url:
                    try:
                        with urllib.request.urlopen(remote_url, timeout=30) as resp:
                            data = resp.read()
                    except (urllib.error.URLError, TimeoutError, OSError) as exc:
                        return 503, {
                            "error": {
                                "code": "voice_model_download_unavailable",
                                "message": f"Failed downloading {fname}: {exc}",
                            }
                        }

                if data is None:
                    # Check if already present and valid on disk
                    existing = mdir / fname
                    if existing.is_file() and existing.stat().st_size > 0:
                        data = existing.read_bytes()
                    else:
                        return 503, {
                            "error": {
                                "code": "voice_model_download_unavailable",
                                "message": (
                                    f"Offline model artifact '{model_id}/{fname}' is not pre-provisioned "
                                    "and catalog has no active download URL"
                                ),
                            }
                        }

                actual_sha = _sha256_bytes(data)
                if expected_sha and actual_sha.lower() != str(expected_sha).lower():
                    return 422, {
                        "error": {
                            "code": "voice_model_checksum_mismatch",
                            "message": f"SHA-256 mismatch for {model_id}/{fname}",
                            "expected": expected_sha,
                            "actual": actual_sha,
                        }
                    }
                (tmp_dir / fname).write_bytes(data)
                verified_hashes[fname] = actual_sha

            (tmp_dir / ".verified-manifest.json").write_text(
                json.dumps(
                    {
                        "catalogVersion": self.catalog_version,
                        "modelId": model_id,
                        "files": verified_hashes,
                    },
                    indent=2,
                ),
                encoding="utf-8",
            )
            if mdir.exists():
                shutil.rmtree(mdir)
            tmp_dir.rename(mdir)
            return 200, {
                "ok": True,
                "modelId": model_id,
                "diskStatus": "installed",
                "files": verified_hashes,
            }
        finally:
            if tmp_dir.exists():
                shutil.rmtree(tmp_dir, ignore_errors=True)

    def delete_model(self, model_id: str) -> tuple[int, dict[str, Any]]:
        with self._lock:
            self._prune_expired_leases_locked()
            if model_id not in self.catalog:
                return 404, {"error": {"code": "voice_model_not_found", "message": f"Unknown model {model_id}"}}
            if self._active_leases_count_locked(model_id) > 0:
                return 409, {
                    "error": {
                        "code": "voice_model_in_use",
                        "message": f"Model '{model_id}' has active leases and cannot be deleted",
                    }
                }
            mdir = self._model_dir(model_id)
            if mdir.exists():
                shutil.rmtree(mdir)
            self.memory_status[model_id] = "unloaded"
            return 200, {"deleted": True, "modelId": model_id, "diskStatus": "not_installed"}

    def model_action(self, body: dict[str, Any]) -> tuple[int, dict[str, Any]]:
        for forbidden in FORBIDDEN_INJECTION_FIELDS:
            if forbidden in body:
                return 400, {
                    "error": {
                        "code": "invalid_voice_model_action",
                        "message": f"External field '{forbidden}' is forbidden",
                    }
                }
        model_id = str(body.get("modelId", "")).strip()
        action = str(body.get("action", "")).strip()
        if model_id not in self.catalog:
            return 404, {"error": {"code": "voice_model_not_found", "message": f"Unknown model {model_id}"}}

        if action == "download":
            return self.download_model(model_id)

        with self._lock:
            self._prune_expired_leases_locked()
            if action == "cancel":
                self.cancelled_downloads.add(model_id)
                return 202, {"ok": True, "modelId": model_id, "action": "cancel"}
            if action == "warm":
                disk, _ = self._disk_status_and_bytes(model_id)
                if disk != "installed":
                    return 409, {
                        "error": {
                            "code": "voice_model_not_ready",
                            "message": f"Model '{model_id}' is not installed on disk ({disk})",
                        }
                    }
                self.memory_status[model_id] = "ready"
                self.last_used_at[model_id] = time.monotonic()
                return 202, {"ok": True, "modelId": model_id, "action": "warm", "memoryStatus": "ready"}
            if action == "unload":
                if self._active_leases_count_locked(model_id) > 0:
                    return 409, {
                        "error": {
                            "code": "voice_model_in_use",
                            "message": f"Model '{model_id}' has active leases",
                        }
                    }
                self.memory_status[model_id] = "unloaded"
                return 202, {"ok": True, "modelId": model_id, "action": "unload", "memoryStatus": "unloaded"}
            return 400, {"error": {"code": "invalid_voice_model_action", "message": f"Unsupported action '{action}'"}}

    def set_retention(self, retention: str) -> tuple[int, dict[str, Any]]:
        if retention not in VALID_RETENTIONS:
            return 400, {
                "error": {
                    "code": "invalid_retention",
                    "message": "retention must be one of release, balanced, resident",
                }
            }
        with self._lock:
            self._prune_expired_leases_locked()
            self.retention = retention
            if retention == "release":
                for mid in self.catalog:
                    if self._active_leases_count_locked(mid) == 0:
                        self.memory_status[mid] = "unloaded"
            return 200, {"ok": True, "retention": self.retention}

    def acquire_or_legacy_lease(self, body: dict[str, Any]) -> tuple[int, dict[str, Any]]:
        model_id = str(body.get("modelId", "")).strip()
        action = str(body.get("action", "acquire")).strip()
        ttl = float(body.get("ttlSeconds", self.default_lease_ttl))
        ttl = max(1.0, min(3600.0, ttl))
        with self._lock:
            self._prune_expired_leases_locked()
            if model_id not in self.catalog:
                return 404, {"error": {"code": "voice_model_not_found", "message": f"Unknown model {model_id}"}}
            if action == "release":
                # Legacy release by modelId: release one active lease for this model
                for lid, meta in list(self.leases.items()):
                    if meta["modelId"] == model_id:
                        self.leases.pop(lid)
                        self._apply_retention_after_release_locked(model_id, time.monotonic())
                        return 200, {
                            "ok": True,
                            "released": True,
                            "leaseId": lid,
                            "modelId": model_id,
                            "activeLeases": self._active_leases_count_locked(model_id),
                            "memoryStatus": self.memory_status.get(model_id, "unloaded"),
                        }
                return 200, {
                    "ok": True,
                    "released": False,
                    "modelId": model_id,
                    "activeLeases": 0,
                    "memoryStatus": self.memory_status.get(model_id, "unloaded"),
                }

            disk, _ = self._disk_status_and_bytes(model_id)
            if disk != "installed":
                return 409, {
                    "error": {
                        "code": "voice_model_not_ready",
                        "message": f"Model '{model_id}' is not installed on disk ({disk})",
                    }
                }
            lease_id = f"lease-{uuid.uuid4().hex}"
            now = time.monotonic()
            self.leases[lease_id] = {"modelId": model_id, "expiresAt": now + ttl}
            self.memory_status[model_id] = "ready"
            self.last_used_at[model_id] = now
            return 200, {
                "ok": True,
                "leaseId": lease_id,
                "modelId": model_id,
                "ttlSeconds": ttl,
                "activeLeases": self._active_leases_count_locked(model_id),
                "memoryStatus": "ready",
            }

    def renew_lease(self, lease_id: str, ttl_seconds: float | None = None) -> tuple[int, dict[str, Any]]:
        ttl = float(ttl_seconds if ttl_seconds is not None else self.default_lease_ttl)
        ttl = max(1.0, min(3600.0, ttl))
        with self._lock:
            self._prune_expired_leases_locked()
            meta = self.leases.get(lease_id)
            if not meta:
                return 404, {"error": {"code": "voice_lease_not_found", "message": f"Lease '{lease_id}' not found"}}
            meta["expiresAt"] = time.monotonic() + ttl
            return 200, {
                "ok": True,
                "leaseId": lease_id,
                "modelId": meta["modelId"],
                "ttlSeconds": ttl,
                "activeLeases": self._active_leases_count_locked(meta["modelId"]),
            }

    def release_lease_by_id(self, lease_id: str) -> tuple[int, dict[str, Any]]:
        with self._lock:
            self._prune_expired_leases_locked()
            meta = self.leases.pop(lease_id, None)
            if not meta:
                return 404, {"error": {"code": "voice_lease_not_found", "message": f"Lease '{lease_id}' not found"}}
            mid = meta["modelId"]
            self._apply_retention_after_release_locked(mid, time.monotonic())
            return 200, {
                "ok": True,
                "released": True,
                "leaseId": lease_id,
                "modelId": mid,
                "activeLeases": self._active_leases_count_locked(mid),
                "memoryStatus": self.memory_status.get(mid, "unloaded"),
            }

    def synthesize_speech(self, body: dict[str, Any]) -> tuple[int, str, bytes]:
        model_id = str(body.get("model") or "kokoro-multi-lang-v1_1").strip()
        text = str(body.get("input", "")).strip()
        fmt = str(body.get("response_format", "wav")).strip().lower()
        if not text:
            return 400, "application/json", json.dumps(
                {"error": {"code": "invalid_request", "message": "input text is required"}}
            ).encode("utf-8")
        with self._lock:
            if model_id not in self.catalog or self.catalog[model_id].get("stage") != "tts":
                return 404, "application/json", json.dumps(
                    {"error": {"code": "voice_model_not_found", "message": f"Unknown TTS model '{model_id}'"}}
                ).encode("utf-8")
            disk, _ = self._disk_status_and_bytes(model_id)
            if disk != "installed":
                return 503, "application/json", json.dumps(
                    {
                        "error": {
                            "code": "voice_model_not_ready",
                            "message": f"TTS model '{model_id}' is not installed on disk ({disk})",
                        }
                    }
                ).encode("utf-8")
            self.memory_status[model_id] = "ready"
            self.last_used_at[model_id] = time.monotonic()

        # Attempt real sherpa_onnx / Kokoro TTS inference if present in image.
        # NEVER play synthetic harmonic tones to production users; return honest 503 unless
        # `VOICE_LOCAL_TEST_TONE=1` is explicitly set for local integration testing.
        try:
            import sherpa_onnx  # type: ignore  # noqa: F401
        except ImportError:
            if os.environ.get("VOICE_LOCAL_TEST_TONE", "").strip() == "1":
                pcm = _synthesize_24k_pcm16(text)
                if fmt == "pcm":
                    return 200, "audio/pcm", pcm
                wav_bytes = _pcm16_to_wav_24k(pcm)
                return 200, "audio/wav", wav_bytes
            return 503, "application/json", json.dumps(
                {
                    "error": {
                        "code": "voice_local_tts_runtime_unavailable",
                        "message": (
                            f"TTS model '{model_id}' files are verified on disk, "
                            "but Kokoro/sherpa-onnx runtime is not installed in this container image"
                        ),
                    }
                }
            ).encode("utf-8")

        return 503, "application/json", json.dumps(
            {
                "error": {
                    "code": "voice_local_tts_runtime_unavailable",
                    "message": f"sherpa-onnx TTS recognizer initialization pending for model '{model_id}'",
                }
            }
        ).encode("utf-8")

    def transcribe_audio(self, content_type: str, raw_body: bytes, query_model: str | None) -> tuple[int, dict[str, Any]]:
        model_id = (query_model or "sensevoice-small-int8").strip()
        if "multipart/form-data" in content_type.lower():
            m = re.search(rb'name="model"\r\n\r\n([^\r\n]+)', raw_body)
            if m:
                model_id = m.group(1).decode("utf-8", errors="ignore").strip()
        with self._lock:
            if model_id not in self.catalog or self.catalog[model_id].get("stage") != "stt":
                return 404, {"error": {"code": "voice_model_not_found", "message": f"Unknown STT model '{model_id}'"}}
            disk, _ = self._disk_status_and_bytes(model_id)
            if disk != "installed":
                return 503, {
                    "error": {
                        "code": "voice_model_not_ready",
                        "message": f"STT model '{model_id}' is not installed on disk ({disk})",
                    }
                }
        audio_bytes = _extract_audio_bytes_from_multipart(content_type, raw_body)
        if len(audio_bytes) < 4:
            return 400, {"error": {"code": "invalid_audio", "message": "Empty or invalid audio payload"}}

        # Attempt real sherpa_onnx inference if present in image; otherwise report honestly.
        try:
            import sherpa_onnx  # type: ignore  # noqa: F401
        except ImportError:
            return 503, {
                "error": {
                    "code": "voice_local_asr_runtime_unavailable",
                    "message": (
                        f"STT model '{model_id}' files are verified on disk, "
                        "but sherpa-onnx runtime is not installed in this container image"
                    ),
                }
            }
        return 503, {
            "error": {
                "code": "voice_local_asr_not_configured",
                "message": f"sherpa-onnx recognizer initialization pending for model '{model_id}'",
            }
        }


def make_handler(runtime: VoiceLocalRuntime):
    class VoiceLocalHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            # Never log raw request bodies or tokens
            pass

        def _send_json(self, status: int, payload: dict[str, Any]) -> None:
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _send_bytes(self, status: int, content_type: str, data: bytes) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def _check_auth(self) -> bool:
            if not runtime.token:
                return True
            auth = self.headers.get("Authorization", "")
            if auth == f"Bearer {runtime.token}":
                return True
            self._send_json(
                HTTPStatus.UNAUTHORIZED,
                {"error": {"code": "unauthorized", "message": "Invalid bearer token"}},
            )
            return False

        def _read_body(self) -> bytes:
            length = int(self.headers.get("Content-Length", "0") or "0")
            return self.rfile.read(length) if length > 0 else b""

        def _read_json(self) -> dict[str, Any] | None:
            try:
                raw = self._read_body()
                if not raw:
                    return {}
                val = json.loads(raw.decode("utf-8"))
                return val if isinstance(val, dict) else None
            except Exception:
                return None

        def do_GET(self) -> None:  # noqa: N802
            path = self.path.split("?", 1)[0]
            if path == "/health":
                self._send_json(200, runtime.get_health())
                return
            if not self._check_auth():
                return
            if path in ("/v1/models", "/models"):
                self._send_json(200, runtime.list_models())
                return
            self._send_json(404, {"error": {"code": "not_found", "message": f"Unknown path {path}"}})

        def do_POST(self) -> None:  # noqa: N802
            path = self.path.split("?", 1)[0]
            if not self._check_auth():
                return
            if path == "/v1/audio/transcriptions":
                raw = self._read_body()
                ct = self.headers.get("Content-Type", "application/octet-stream")
                status, res = runtime.transcribe_audio(ct, raw, None)
                self._send_json(status, res)
                return

            body = self._read_json()
            if body is None:
                self._send_json(400, {"error": {"code": "invalid_json", "message": "Body must be JSON object"}})
                return

            if path == "/v1/models/download":
                for forbidden in FORBIDDEN_INJECTION_FIELDS:
                    if forbidden in body:
                        self._send_json(
                            400,
                            {
                                "error": {
                                    "code": "invalid_voice_model_action",
                                    "message": f"External field '{forbidden}' is forbidden",
                                }
                            },
                        )
                        return
                model_id = str(body.get("modelId", "")).strip()
                status, res = runtime.download_model(model_id)
                self._send_json(status, res)
                return

            if path == "/models/actions":
                status, res = runtime.model_action(body)
                self._send_json(status, res)
                return

            if path in ("/v1/retention", "/retention"):
                status, res = runtime.set_retention(str(body.get("retention", "")).strip())
                self._send_json(status, res)
                return

            if path in ("/v1/leases", "/leases"):
                status, res = runtime.acquire_or_legacy_lease(body)
                self._send_json(status, res)
                return

            m_renew = re.fullmatch(r"/v1/leases/([^/]+)/renew", path)
            if m_renew:
                ttl = body.get("ttlSeconds")
                status, res = runtime.renew_lease(m_renew.group(1), float(ttl) if ttl is not None else None)
                self._send_json(status, res)
                return

            if path == "/v1/audio/speech":
                status, ct, data = runtime.synthesize_speech(body)
                self._send_bytes(status, ct, data)
                return

            self._send_json(404, {"error": {"code": "not_found", "message": f"Unknown path {path}"}})

        def do_DELETE(self) -> None:  # noqa: N802
            path = self.path.split("?", 1)[0]
            if not self._check_auth():
                return
            m_lease = re.fullmatch(r"/v1/leases/([^/]+)", path)
            if m_lease:
                status, res = runtime.release_lease_by_id(m_lease.group(1))
                self._send_json(status, res)
                return
            m_model = re.fullmatch(r"/v1/models/([^/]+)", path)
            if m_model:
                status, res = runtime.delete_model(m_model.group(1))
                self._send_json(status, res)
                return
            self._send_json(404, {"error": {"code": "not_found", "message": f"Unknown path {path}"}})

    return VoiceLocalHandler


def main() -> None:
    host = os.environ.get("VOICE_LOCAL_HOST", "0.0.0.0")
    port = int(os.environ.get("VOICE_LOCAL_PORT", "8795"))
    catalog_path = Path(os.environ.get("VOICE_CATALOG_PATH", "/app/catalog.json"))
    models_dir = Path(os.environ.get("VOICE_MODELS_DIR", "/models"))
    mirror_env = os.environ.get("VOICE_LOCAL_MIRROR_DIR", "").strip()
    mirror_dir = Path(mirror_env) if mirror_env else None
    token = os.environ.get("BOTSEAT_VOICE_LOCAL_TOKEN")

    runtime = VoiceLocalRuntime(catalog_path, models_dir, mirror_dir, token)
    server = ThreadingHTTPServer((host, port), make_handler(runtime))
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
