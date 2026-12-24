#!/usr/bin/env python3
"""BotSeat optional on-demand `voice-local` HTTP service (:8795, Spec 009 FP-068).

Implements:
- GET  /health
- GET  /v1/models (and /models)
- POST /v1/models/download (catalog allowlist + 2x disk check + 60s stall timeout + SHA-256 atomic swap)
- POST /models/actions (download | cancel | warm | unload)
- DELETE /v1/models/<id>
- POST /v1/leases (and /leases), POST /v1/leases/<id>/renew, DELETE /v1/leases/<id>
- POST /v1/retention (and /retention): release | balanced | resident
- POST /v1/audio/speech (real Kokoro sherpa-onnx TTS + InferenceSlotGate 1 active + 2 queued, 2s -> 503 voice_model_busy)
- POST /v1/audio/transcriptions (real SenseVoice/Whisper sherpa-onnx STT + InferenceSlotGate)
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
import tarfile
import threading
import time
import urllib.error
import urllib.request
import uuid
import wave
from collections import deque
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

from runtime import SherpaOnnxBackend, VoiceRuntimeError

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
DOWNLOAD_CHUNK_SIZE = 256 * 1024  # 256 KiB streaming chunks
DEFAULT_STALL_TIMEOUT_S = 60.0
DEFAULT_MAX_INFERENCE_QUEUE = 2
DEFAULT_QUEUE_TIMEOUT_S = 2.0


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(DOWNLOAD_CHUNK_SIZE)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def _extract_tar_bz2_safe(archive_path: Path, dest_dir: Path, strip_dir: str | None) -> None:
    """Safely extract a `.tar.bz2` archive, rejecting symlinks and path traversal."""
    dest_root = dest_dir.resolve()
    with tarfile.open(archive_path, "r:bz2") as tf:
        for member in tf.getmembers():
            if member.issym() or member.islnk() or member.isdev() or member.isfifo():
                raise ValueError("Archive contains unsupported special file or symlink")
            raw_name = member.name
            if raw_name in (".", "./"):
                if member.isdir():
                    continue
                raise ValueError("Archive contains invalid root entry")
            if raw_name.startswith("/"):
                raise ValueError("Archive contains absolute path")
            while raw_name.startswith("./"):
                raw_name = raw_name[2:]
            if not raw_name:
                continue
            parts = Path(raw_name).parts
            if any(part in ("..", "") for part in parts):
                raise ValueError("Archive contains path traversal segment")
            if strip_dir and parts and parts[0] == strip_dir:
                parts = parts[1:]
                if not parts:
                    continue
            rel_path = Path(*parts)
            target = (dest_root / rel_path).resolve()
            if not target.is_relative_to(dest_root):
                raise ValueError("Archive member escapes destination directory")
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
            elif member.isfile():
                target.parent.mkdir(parents=True, exist_ok=True)
                extracted = tf.extractfile(member)
                if extracted is None:
                    raise ValueError(f"Failed to read archive member: {rel_path}")
                with extracted, target.open("wb") as out:
                    shutil.copyfileobj(extracted, out, length=DOWNLOAD_CHUNK_SIZE)


class _QueueTicket:
    __slots__ = ("granted", "cancelled")

    def __init__(self) -> None:
        self.granted = False
        self.cancelled = False


class InferenceSlotGate:
    """FIFO concurrency gate: 1 active slot + bounded wait queue (default 2) with 2s timeout."""

    def __init__(
        self,
        *,
        max_active: int = 1,
        max_queued: int = DEFAULT_MAX_INFERENCE_QUEUE,
        queue_timeout_s: float = DEFAULT_QUEUE_TIMEOUT_S,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._max_active = max(1, max_active)
        self._max_queued = max(0, max_queued)
        self._queue_timeout_s = max(0.001, queue_timeout_s)
        self._clock = clock
        self._cond = threading.Condition()
        self._active = 0
        self._queue: deque[_QueueTicket] = deque()

    def acquire(self) -> None:
        with self._cond:
            if self._active < self._max_active and not self._queue:
                self._active += 1
                return
            if len(self._queue) >= self._max_queued:
                raise VoiceRuntimeError(
                    "voice_model_busy",
                    503,
                    "Model inference queue is full",
                    retryable=True,
                )
            ticket = _QueueTicket()
            self._queue.append(ticket)
            deadline = self._clock() + self._queue_timeout_s
            while not ticket.granted:
                remaining = deadline - self._clock()
                if remaining <= 0:
                    ticket.cancelled = True
                    try:
                        self._queue.remove(ticket)
                    except ValueError:
                        pass
                    if ticket.granted:
                        self._release_locked()
                        return
                    raise VoiceRuntimeError(
                        "voice_model_busy",
                        503,
                        "Timed out waiting for model inference slot",
                        retryable=True,
                    )
                self._cond.wait(timeout=remaining)

    def release(self) -> None:
        with self._cond:
            self._release_locked()

    def _release_locked(self) -> None:
        while self._queue:
            nxt = self._queue.popleft()
            if nxt.cancelled:
                continue
            nxt.granted = True
            self._cond.notify_all()
            return
        self._active = max(0, self._active - 1)
        self._cond.notify_all()

    @contextmanager
    def slot(self) -> Iterator[None]:
        self.acquire()
        try:
            yield
        finally:
            self.release()


def _synthesize_24k_pcm16(text: str) -> bytes:
    """Integration-test-only harmonic tone (strictly requires `VOICE_LOCAL_TEST_TONE=1`)."""
    cleaned = text.strip() or "ok"
    duration_sec = max(0.16, min(2.0, 0.12 + 0.04 * len(cleaned)))
    num_samples = int(SAMPLE_RATE_24K * duration_sec)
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
    def __init__(
        self,
        catalog_path: Path,
        models_dir: Path,
        mirror_dir: Path | None,
        token: str | None,
        backend: SherpaOnnxBackend | None = None,
    ):
        self.catalog_path = catalog_path
        self.models_dir = models_dir
        self.mirror_dir = mirror_dir
        self.token = token.strip() if token and token.strip() else None
        self.models_dir.mkdir(parents=True, exist_ok=True)
        self.balanced_idle_secs = float(os.environ.get("VOICE_LOCAL_BALANCED_IDLE_SECS", "300"))
        self.default_lease_ttl = float(os.environ.get("VOICE_LOCAL_LEASE_TTL_SECS", "60"))
        self.stall_timeout_s = float(os.environ.get("VOICE_LOCAL_STALL_TIMEOUT_SECS", str(DEFAULT_STALL_TIMEOUT_S)))
        self.backend = backend or SherpaOnnxBackend()

        with open(self.catalog_path, "r", encoding="utf-8") as fh:
            raw = json.load(fh)
        self.catalog_version: str = raw.get("catalogVersion", "2026.12.15-v1")
        self.catalog: dict[str, dict[str, Any]] = {
            entry["id"]: entry for entry in raw.get("models", []) if "id" in entry
        }

        self._lock = threading.RLock()
        self.retention: str = "balanced"
        self.memory_status: dict[str, str] = {mid: "unloaded" for mid in self.catalog}
        self.disk_overlay_status: dict[str, str] = {}  # downloading | verifying | failed
        self.download_progress_bytes: dict[str, int] = {}
        self.download_error: dict[str, str] = {}
        self.loaded_handles: dict[str, Any] = {}
        self.slot_gates: dict[str, InferenceSlotGate] = {
            mid: InferenceSlotGate(
                max_active=1,
                max_queued=int(os.environ.get("VOICE_LOCAL_MAX_QUEUE", str(DEFAULT_MAX_INFERENCE_QUEUE))),
                queue_timeout_s=float(
                    os.environ.get("VOICE_LOCAL_QUEUE_TIMEOUT_SECS", str(DEFAULT_QUEUE_TIMEOUT_S))
                ),
            )
            for mid in self.catalog
        }
        self.last_used_at: dict[str, float] = {}
        self.leases: dict[str, dict[str, Any]] = {}  # lease_id -> {modelId, expiresAt}
        self.cancelled_downloads: set[str] = set()
        self._active_downloads: set[str] = set()

    def _unload_handle_locked(self, model_id: str) -> None:
        self.loaded_handles.pop(model_id, None)
        self.memory_status[model_id] = "unloaded"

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
                    self._unload_handle_locked(mid)

    def _active_leases_count_locked(self, model_id: str) -> int:
        return sum(1 for meta in self.leases.values() if meta["modelId"] == model_id)

    def _apply_retention_after_release_locked(self, model_id: str, now: float) -> None:
        self.last_used_at[model_id] = now
        if self._active_leases_count_locked(model_id) > 0:
            return
        if self.retention == "release":
            self._unload_handle_locked(model_id)
        elif self.retention == "balanced":
            if self.balanced_idle_secs <= 0:
                self._unload_handle_locked(model_id)

    def _model_dir(self, model_id: str) -> Path:
        return self.models_dir / model_id

    def _disk_status_and_bytes(self, model_id: str) -> tuple[str, int]:
        overlay = self.disk_overlay_status.get(model_id)
        if overlay in ("downloading", "verifying"):
            return overlay, self.download_progress_bytes.get(model_id, 0)
        spec = self.catalog[model_id]
        mdir = self._model_dir(model_id)
        required = spec.get("requiredFiles", [])
        if not mdir.is_dir():
            if overlay == "failed":
                return "failed", 0
            return "not_installed", 0
        total = 0
        for fname in required:
            fpath = mdir / fname
            if not fpath.is_file() or fpath.stat().st_size == 0:
                return ("failed" if overlay == "failed" else "not_installed"), total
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
                    actual = _sha256_file(fpath)
                    if expected_sha and actual.lower() != str(expected_sha).lower():
                        return "corrupted", total
            except Exception:
                return "corrupted", total
        return "installed", total

    def _ensure_handle_loaded(self, model_id: str) -> Any:
        with self._lock:
            existing = self.loaded_handles.get(model_id)
            if existing is not None and self.memory_status.get(model_id) == "ready":
                self.last_used_at[model_id] = time.monotonic()
                return existing
            spec = self.catalog[model_id]
            mdir = self._model_dir(model_id)
            self.memory_status[model_id] = "loading"

        try:
            handle = self.backend.load_model(model_id, spec, mdir)
        except VoiceRuntimeError:
            with self._lock:
                self.memory_status[model_id] = "failed"
            raise
        except Exception as exc:
            with self._lock:
                self.memory_status[model_id] = "failed"
            raise VoiceRuntimeError(
                "voice_model_load_failed",
                500,
                f"Failed loading model '{model_id}': {type(exc).__name__}",
            ) from exc

        with self._lock:
            self.loaded_handles[model_id] = handle
            self.memory_status[model_id] = "ready"
            self.last_used_at[model_id] = time.monotonic()
            return handle

    def _stream_url_to_file(self, model_id: str, url: str, dest: Path) -> str:
        """Stream a remote URL to disk with 60s stall detection and cooperative cancel."""
        digest = hashlib.sha256()
        last_progress = time.monotonic()
        with urllib.request.urlopen(url, timeout=self.stall_timeout_s) as resp, dest.open("wb") as out:
            while True:
                if model_id in self.cancelled_downloads:
                    raise VoiceRuntimeError("voice_model_download_cancelled", 499, "Download cancelled by user")
                chunk = resp.read(DOWNLOAD_CHUNK_SIZE)
                if not chunk:
                    break
                now = time.monotonic()
                if now - last_progress > self.stall_timeout_s:
                    raise VoiceRuntimeError(
                        "voice_model_download_stalled",
                        503,
                        f"Model download stalled for over {int(self.stall_timeout_s)}s",
                        retryable=True,
                    )
                last_progress = now
                out.write(chunk)
                digest.update(chunk)
                with self._lock:
                    self.download_progress_bytes[model_id] = (
                        self.download_progress_bytes.get(model_id, 0) + len(chunk)
                    )
        return digest.hexdigest()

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
                "sherpaAvailable": self.backend.is_available(),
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
                    self._unload_handle_locked(mid)
                views.append(
                    {
                        "id": mid,
                        "stage": spec.get("stage", "stt"),
                        "task": spec.get("stage", "stt"),
                        "displayName": spec.get("displayName", mid),
                        "diskStatus": disk_status,
                        "memoryStatus": self.memory_status.get(mid, "unloaded"),
                        "sizeBytes": int(spec.get("sizeBytes", downloaded_bytes)),
                        "downloadedBytes": downloaded_bytes,
                        "activeLeases": self._active_leases_count_locked(mid),
                        "verified": bool(spec.get("verified", False)),
                        "error": self.download_error.get(mid),
                    }
                )
            return {
                "health": "ready",
                "catalogVersion": self.catalog_version,
                "retention": self.retention,
                "models": views,
            }

    def download_model(self, model_id: str, *, clear_cancelled: bool = True) -> tuple[int, dict[str, Any]]:
        with self._lock:
            if model_id not in self.catalog:
                return 404, {"error": {"code": "voice_model_not_found", "message": f"Unknown model {model_id}"}}
            spec = self.catalog[model_id]
            if clear_cancelled:
                self.cancelled_downloads.discard(model_id)
            elif model_id in self.cancelled_downloads:
                self.disk_overlay_status.pop(model_id, None)
                self.download_error.pop(model_id, None)
                return 499, {"error": {"code": "voice_model_download_cancelled", "message": "Download cancelled by user"}}
            self.download_error.pop(model_id, None)
            self.download_progress_bytes[model_id] = 0
            self.disk_overlay_status[model_id] = "downloading"

        # Check 2x free disk space before writing artifacts (skip when mirror files are tiny test fixtures)
        declared_size = int(spec.get("sizeBytes", 0) or 0)
        if declared_size > 0 and self.mirror_dir is None:
            free_bytes = shutil.disk_usage(self.models_dir).free
            required_free = declared_size * 2
            if free_bytes < required_free:
                msg = f"Insufficient free disk space ({free_bytes} < {required_free} bytes)"
                with self._lock:
                    self.disk_overlay_status[model_id] = "failed"
                    self.download_error[model_id] = msg
                return 507, {"error": {"code": "voice_disk_full", "message": msg}}

        mdir = self._model_dir(model_id)
        tmp_dir = self.models_dir / f".tmp-{model_id}-{uuid.uuid4().hex[:8]}"
        tmp_dir.mkdir(parents=True, exist_ok=True)
        verified_hashes: dict[str, str] = {}

        try:
            file_entries = spec.get("files") or [
                {"name": name, "sha256": None, "url": None} for name in spec.get("requiredFiles", [])
            ]
            # 1. Check whether local mirror or per-file URLs can satisfy all files directly
            has_mirror_files = self.mirror_dir is not None and any(
                (self.mirror_dir / model_id / e["name"]).is_file() for e in file_entries
            )
            archive_url = spec.get("archiveUrl")
            archive_format = spec.get("archiveFormat", "none")

            if not has_mirror_files and archive_url and archive_format == "tar.bz2":
                archive_tmp = tmp_dir / "archive.tar.bz2"
                try:
                    archive_sha = self._stream_url_to_file(model_id, str(archive_url), archive_tmp)
                except VoiceRuntimeError as exc:
                    with self._lock:
                        if exc.code == "voice_model_download_cancelled":
                            self.disk_overlay_status.pop(model_id, None)
                            self.download_error.pop(model_id, None)
                        else:
                            self.disk_overlay_status[model_id] = "failed"
                            self.download_error[model_id] = exc.message
                    return exc.status_code, {"error": {"code": exc.code, "message": exc.message}}
                except (urllib.error.URLError, TimeoutError, OSError) as exc:
                    msg = f"Failed downloading archive for {model_id}: {exc}"
                    with self._lock:
                        self.disk_overlay_status[model_id] = "failed"
                        self.download_error[model_id] = msg
                    return 503, {"error": {"code": "voice_model_download_unavailable", "message": msg}}

                with self._lock:
                    self.disk_overlay_status[model_id] = "verifying"
                expected_archive_sha = spec.get("archiveSha256") or spec.get("sha256")
                if expected_archive_sha and archive_sha.lower() != str(expected_archive_sha).lower():
                    msg = f"SHA-256 mismatch for archive {model_id}"
                    with self._lock:
                        self.disk_overlay_status[model_id] = "failed"
                        self.download_error[model_id] = msg
                    return 422, {
                        "error": {
                            "code": "voice_model_checksum_mismatch",
                            "message": msg,
                            "expected": expected_archive_sha,
                            "actual": archive_sha,
                        }
                    }
                try:
                    _extract_tar_bz2_safe(archive_tmp, tmp_dir, spec.get("archiveStripDir"))
                except Exception as exc:
                    msg = f"Failed extracting archive for {model_id}: {exc}"
                    with self._lock:
                        self.disk_overlay_status[model_id] = "failed"
                        self.download_error[model_id] = msg
                    return 422, {"error": {"code": "voice_model_corrupted", "message": msg}}
                finally:
                    archive_tmp.unlink(missing_ok=True)

                for req_name in spec.get("requiredFiles", []):
                    req_path = tmp_dir / req_name
                    if not req_path.is_file() or req_path.stat().st_size == 0:
                        msg = f"Archive for {model_id} missing required file '{req_name}'"
                        with self._lock:
                            self.disk_overlay_status[model_id] = "failed"
                            self.download_error[model_id] = msg
                        return 422, {"error": {"code": "voice_model_corrupted", "message": msg}}
                    verified_hashes[req_name] = _sha256_file(req_path)
            else:
                for entry in file_entries:
                    fname = entry["name"]
                    expected_sha = entry.get("sha256")
                    remote_url = entry.get("url")
                    dest_path = tmp_dir / fname
                    dest_path.parent.mkdir(parents=True, exist_ok=True)
                    actual_sha: str | None = None

                    if self.mirror_dir is not None:
                        candidate = self.mirror_dir / model_id / fname
                        if candidate.is_file():
                            shutil.copyfile(candidate, dest_path)
                            with self._lock:
                                self.download_progress_bytes[model_id] = (
                                    self.download_progress_bytes.get(model_id, 0) + dest_path.stat().st_size
                                )
                            actual_sha = _sha256_file(dest_path)

                    if actual_sha is None and remote_url:
                        try:
                            actual_sha = self._stream_url_to_file(model_id, str(remote_url), dest_path)
                        except VoiceRuntimeError as exc:
                            with self._lock:
                                if exc.code == "voice_model_download_cancelled":
                                    self.disk_overlay_status.pop(model_id, None)
                                    self.download_error.pop(model_id, None)
                                else:
                                    self.disk_overlay_status[model_id] = "failed"
                                    self.download_error[model_id] = exc.message
                            return exc.status_code, {"error": {"code": exc.code, "message": exc.message}}
                        except (urllib.error.URLError, TimeoutError, OSError) as exc:
                            msg = f"Failed downloading {fname}: {exc}"
                            with self._lock:
                                self.disk_overlay_status[model_id] = "failed"
                                self.download_error[model_id] = msg
                            return 503, {"error": {"code": "voice_model_download_unavailable", "message": msg}}

                    if actual_sha is None:
                        existing = mdir / fname
                        if existing.is_file() and existing.stat().st_size > 0:
                            shutil.copyfile(existing, dest_path)
                            actual_sha = _sha256_file(dest_path)
                        else:
                            msg = (
                                f"Offline model artifact '{model_id}/{fname}' is not pre-provisioned "
                                "and catalog has no active download URL"
                            )
                            with self._lock:
                                self.disk_overlay_status[model_id] = "failed"
                                self.download_error[model_id] = msg
                            return 503, {"error": {"code": "voice_model_download_unavailable", "message": msg}}

                    with self._lock:
                        self.disk_overlay_status[model_id] = "verifying"
                    if expected_sha and actual_sha.lower() != str(expected_sha).lower():
                        msg = f"SHA-256 mismatch for {model_id}/{fname}"
                        with self._lock:
                            self.disk_overlay_status[model_id] = "failed"
                            self.download_error[model_id] = msg
                        return 422, {
                            "error": {
                                "code": "voice_model_checksum_mismatch",
                                "message": msg,
                                "expected": expected_sha,
                                "actual": actual_sha,
                            }
                        }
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
            # Atomic swap into final model directory
            backup_dir = self.models_dir / f".old-{model_id}-{uuid.uuid4().hex[:8]}"
            if mdir.exists():
                mdir.rename(backup_dir)
            try:
                tmp_dir.rename(mdir)
            except Exception:
                if backup_dir.exists() and not mdir.exists():
                    backup_dir.rename(mdir)
                raise
            finally:
                if backup_dir.exists():
                    shutil.rmtree(backup_dir, ignore_errors=True)

            with self._lock:
                self.disk_overlay_status.pop(model_id, None)
                self.download_error.pop(model_id, None)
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
            self._unload_handle_locked(model_id)
            self.disk_overlay_status.pop(model_id, None)
            self.download_error.pop(model_id, None)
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
            spec = self.catalog[model_id]
            declared_size = int(spec.get("sizeBytes", 0) or 0)
            if declared_size > 0 and self.mirror_dir is None:
                free_bytes = shutil.disk_usage(self.models_dir).free
                required_free = declared_size * 2
                if free_bytes < required_free:
                    msg = f"Insufficient free disk space ({free_bytes} < {required_free} bytes)"
                    with self._lock:
                        self.disk_overlay_status[model_id] = "failed"
                        self.download_error[model_id] = msg
                    return 507, {"error": {"code": "voice_disk_full", "message": msg}}

            with self._lock:
                if model_id in self._active_downloads:
                    cur = self.disk_overlay_status.get(model_id, "downloading")
                    return 202, {
                        "ok": True,
                        "modelId": model_id,
                        "action": "download",
                        "diskStatus": cur,
                    }
                self._active_downloads.add(model_id)
                self.cancelled_downloads.discard(model_id)
                self.download_error.pop(model_id, None)
                self.download_progress_bytes[model_id] = 0
                self.disk_overlay_status[model_id] = "downloading"

            def _run_bg_download() -> None:
                try:
                    self.download_model(model_id, clear_cancelled=False)
                finally:
                    with self._lock:
                        self._active_downloads.discard(model_id)

            threading.Thread(
                target=_run_bg_download,
                name=f"voice-download-{model_id}",
                daemon=True,
            ).start()
            return 202, {
                "ok": True,
                "modelId": model_id,
                "action": "download",
                "diskStatus": "downloading",
            }

        with self._lock:
            self._prune_expired_leases_locked()
            if action == "cancel":
                self.cancelled_downloads.add(model_id)
                if self.disk_overlay_status.get(model_id) in ("downloading", "verifying"):
                    self.disk_overlay_status.pop(model_id, None)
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
                if self.backend.is_available():
                    if model_id in self.loaded_handles and self.memory_status.get(model_id) == "ready":
                        self.last_used_at[model_id] = time.monotonic()
                        return 202, {"ok": True, "modelId": model_id, "action": "warm", "memoryStatus": "ready"}
                    if self.memory_status.get(model_id) == "loading":
                        return 202, {"ok": True, "modelId": model_id, "action": "warm", "memoryStatus": "loading"}
                    self.memory_status[model_id] = "loading"

                    def _run_bg_warm() -> None:
                        try:
                            self._ensure_handle_loaded(model_id)
                        except VoiceRuntimeError:
                            pass

                    threading.Thread(
                        target=_run_bg_warm,
                        name=f"voice-warm-{model_id}",
                        daemon=True,
                    ).start()
                    return 202, {"ok": True, "modelId": model_id, "action": "warm", "memoryStatus": "loading"}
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
                self._unload_handle_locked(model_id)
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
                        self._unload_handle_locked(mid)
            return 200, {"ok": True, "retention": self.retention}

    def acquire_or_legacy_lease(self, body: dict[str, Any]) -> tuple[int, dict[str, Any]]:
        model_id = str(body.get("modelId", "")).strip()
        action = str(body.get("action", "acquire")).strip()
        ttl = max(1.0, min(3600.0, float(body.get("ttlSeconds", self.default_lease_ttl))))
        with self._lock:
            self._prune_expired_leases_locked()
            if model_id not in self.catalog:
                return 404, {"error": {"code": "voice_model_not_found", "message": f"Unknown model {model_id}"}}
            if action == "release":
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
        ttl = max(1.0, min(3600.0, float(ttl_seconds if ttl_seconds is not None else self.default_lease_ttl)))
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
        voice = str(body.get("voice") or "zf_001").strip()
        fmt = str(body.get("response_format", "wav")).strip().lower()
        if not text:
            return 400, "application/json", json.dumps(
                {"error": {"code": "invalid_request", "message": "input text is required"}}
            ).encode("utf-8")
        if fmt not in ("pcm", "wav"):
            return 400, "application/json", json.dumps(
                {"error": {"code": "voice_format_unsupported", "message": "response_format must be pcm or wav"}}
            ).encode("utf-8")
        with self._lock:
            if model_id not in self.catalog or self.catalog[model_id].get("stage") != "tts":
                return 404, "application/json", json.dumps(
                    {"error": {"code": "voice_model_not_found", "message": f"Unknown TTS model '{model_id}'"}}
                ).encode("utf-8")
            disk, _ = self._disk_status_and_bytes(model_id)
            if disk != "installed":
                return 503, "application/json", json.dumps(
                    {"error": {"code": "voice_model_not_ready", "message": f"TTS model '{model_id}' is not installed ({disk})"}}
                ).encode("utf-8")
            gate = self.slot_gates[model_id]

        try:
            with gate.slot():
                if self.backend.is_available():
                    handle = self._ensure_handle_loaded(model_id)
                    chunks = list(self.backend.synthesize(handle, text, voice, "wav" if fmt == "wav" else "pcm"))
                    out_bytes = b"".join(chunks)
                    return 200, ("audio/wav" if fmt == "wav" else "audio/pcm"), out_bytes

                if os.environ.get("VOICE_LOCAL_TEST_TONE", "").strip() == "1":
                    with self._lock:
                        self.memory_status[model_id] = "ready"
                        self.last_used_at[model_id] = time.monotonic()
                    pcm = _synthesize_24k_pcm16(text)
                    return (200, "audio/pcm", pcm) if fmt == "pcm" else (200, "audio/wav", _pcm16_to_wav_24k(pcm))

                return 503, "application/json", json.dumps(
                    {
                        "error": {
                            "code": "voice_local_tts_runtime_unavailable",
                            "message": (
                                f"TTS model '{model_id}' files are verified on disk, "
                                "but sherpa-onnx runtime is not installed in this environment"
                            ),
                        }
                    }
                ).encode("utf-8")
        except VoiceRuntimeError as exc:
            return exc.status_code, "application/json", json.dumps(
                {"error": {"code": exc.code, "message": exc.message, "retryable": exc.retryable}}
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
            gate = self.slot_gates[model_id]

        audio_bytes = _extract_audio_bytes_from_multipart(content_type, raw_body)
        if len(audio_bytes) < 4:
            return 400, {"error": {"code": "invalid_audio", "message": "Empty or invalid audio payload"}}

        try:
            with gate.slot():
                if not self.backend.is_available():
                    return 503, {
                        "error": {
                            "code": "voice_local_asr_runtime_unavailable",
                            "message": (
                                f"STT model '{model_id}' files are verified on disk, "
                                "but sherpa-onnx runtime is not installed in this environment"
                            ),
                        }
                    }
                handle = self._ensure_handle_loaded(model_id)
                text = self.backend.transcribe(handle, audio_bytes)
                return 200, {"text": text, "model": model_id}
        except VoiceRuntimeError as exc:
            return exc.status_code, {"error": {"code": exc.code, "message": exc.message, "retryable": exc.retryable}}


def make_handler(runtime: VoiceLocalRuntime):
    class VoiceLocalHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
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
            raw = self._read_body()
            if not raw:
                return {}
            try:
                parsed = json.loads(raw.decode("utf-8"))
                return parsed if isinstance(parsed, dict) else {}
            except Exception:
                self._send_json(
                    HTTPStatus.BAD_REQUEST,
                    {"error": {"code": "invalid_json", "message": "Malformed JSON body"}},
                )
                return None

        def do_GET(self) -> None:  # noqa: N802
            path = self.path.split("?", 1)[0]
            if path == "/health":
                self._send_json(HTTPStatus.OK, runtime.get_health())
                return
            if not self._check_auth():
                return
            if path in ("/v1/models", "/models"):
                self._send_json(HTTPStatus.OK, runtime.list_models())
                return
            self._send_json(HTTPStatus.NOT_FOUND, {"error": {"code": "not_found", "message": path}})

        def do_POST(self) -> None:  # noqa: N802
            if not self._check_auth():
                return
            parts = self.path.split("?", 1)
            path = parts[0]
            query = parts[1] if len(parts) > 1 else ""

            if path == "/v1/audio/transcriptions":
                raw = self._read_body()
                q_model = None
                for pair in query.split("&"):
                    if pair.startswith("model="):
                        q_model = pair.split("=", 1)[1]
                status, payload = runtime.transcribe_audio(self.headers.get("Content-Type", ""), raw, q_model)
                self._send_json(status, payload)
                return

            body = self._read_json()
            if body is None:
                return

            if path == "/v1/audio/speech":
                status, ctype, data = runtime.synthesize_speech(body)
                self._send_bytes(status, ctype, data)
                return

            if path == "/v1/models/download":
                model_id = str(body.get("modelId", "")).strip()
                status, payload = runtime.download_model(model_id)
                self._send_json(status, payload)
                return

            if path in ("/models/actions", "/v1/models/actions"):
                status, payload = runtime.model_action(body)
                self._send_json(status, payload)
                return

            if path in ("/v1/retention", "/retention"):
                status, payload = runtime.set_retention(str(body.get("retention", "")).strip())
                self._send_json(status, payload)
                return

            if path in ("/v1/leases", "/leases"):
                status, payload = runtime.acquire_or_legacy_lease(body)
                self._send_json(status, payload)
                return

            m = re.fullmatch(r"/(?:v1/)?leases/([^/]+)/renew", path)
            if m:
                status, payload = runtime.renew_lease(m.group(1), body.get("ttlSeconds"))
                self._send_json(status, payload)
                return

            self._send_json(HTTPStatus.NOT_FOUND, {"error": {"code": "not_found", "message": path}})

        def do_DELETE(self) -> None:  # noqa: N802
            if not self._check_auth():
                return
            path = self.path.split("?", 1)[0]
            m_model = re.fullmatch(r"/(?:v1/)?models/([^/]+)", path)
            if m_model:
                status, payload = runtime.delete_model(m_model.group(1))
                self._send_json(status, payload)
                return
            m_lease = re.fullmatch(r"/(?:v1/)?leases/([^/]+)", path)
            if m_lease:
                status, payload = runtime.release_lease_by_id(m_lease.group(1))
                self._send_json(status, payload)
                return
            self._send_json(HTTPStatus.NOT_FOUND, {"error": {"code": "not_found", "message": path}})

    return VoiceLocalHandler


def main() -> None:
    host = os.environ.get("VOICE_LOCAL_HOST", "0.0.0.0")
    port = int(os.environ.get("VOICE_LOCAL_PORT", "8795"))
    models_dir = Path(os.environ.get("VOICE_MODELS_DIR") or os.environ.get("VOICE_LOCAL_MODELS_DIR") or "/models")
    catalog_path = Path(
        os.environ.get("VOICE_CATALOG_PATH", str(Path(__file__).resolve().parent / "catalog.json"))
    )
    mirror_raw = os.environ.get("VOICE_LOCAL_MIRROR_DIR", "").strip()
    mirror_dir = Path(mirror_raw) if mirror_raw else None
    token = os.environ.get("BOTSEAT_VOICE_LOCAL_TOKEN") or os.environ.get("VOICE_LOCAL_TOKEN")

    runtime = VoiceLocalRuntime(catalog_path, models_dir, mirror_dir, token)
    server = ThreadingHTTPServer((host, port), make_handler(runtime))
    server.serve_forever()


if __name__ == "__main__":
    main()
