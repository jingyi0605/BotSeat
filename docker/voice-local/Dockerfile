# syntax=docker/dockerfile:1.7
# Optional on-demand local voice inference container (`profile: ["voice-local"]`, Spec 009 `FP-068`).
# - Strictly opt-in (NOT started by default 2-container `worker` + `computer` deployment).
# - No host ports exposed; internal bearer auth via `BOTSEAT_VOICE_LOCAL_TOKEN`.
# - Mounts shared volume `botseat_voice_models:/models` (worker/server mounts `:ro` at `/voice-models`).
# - Python sidecar exception formally recorded in Spec 009 `design.md` §1.3 (CPU-only `sherpa-onnx`).

FROM python:3.12.8-slim

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    PIP_NO_CACHE_DIR=1 \
    VOICE_LOCAL_HOST=0.0.0.0 \
    VOICE_LOCAL_PORT=8795 \
    VOICE_MODELS_DIR=/models \
    VOICE_CATALOG_PATH=/app/catalog.json

WORKDIR /app

# Minimal runtime shared library needed by ONNX Runtime CPU wheels.
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates libgomp1 && \
    rm -rf /var/lib/apt/lists/*

COPY requirements.txt /app/requirements.txt
RUN pip install --no-cache-dir --only-binary=:all: -r /app/requirements.txt

COPY catalog.json /app/catalog.json
COPY runtime.py /app/runtime.py
COPY server.py /app/server.py

RUN groupadd --gid 1000 botseat-voice && \
    useradd --uid 1000 --gid 1000 --create-home --shell /usr/sbin/nologin botseat-voice && \
    mkdir -p /models && \
    chown -R 1000:1000 /app /models

USER 1000:1000

EXPOSE 8795

HEALTHCHECK --interval=5s --timeout=3s --start-period=5s --retries=12 \
  CMD ["python3", "-c", "import urllib.request, sys; r = urllib.request.urlopen('http://127.0.0.1:8795/health', timeout=2); sys.exit(0 if r.status == 200 else 1)"]

CMD ["python3", "/app/server.py"]
