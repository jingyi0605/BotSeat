# syntax=docker/dockerfile:1.7
# Optional on-demand local voice inference container (`profile: ["voice-local"]`, Spec 009 `FP-068`).
# - Strictly opt-in (NOT started by default 2-container `worker` + `computer` deployment).
# - No host ports exposed; internal bearer auth via `BOTSEAT_VOICE_LOCAL_TOKEN`.
# - Mounts shared volume `botseat_voice_models:/models` (worker mounts the same volume `:ro` at `/voice-models`).

FROM python:3.12-slim

WORKDIR /app
COPY catalog.json /app/catalog.json
COPY server.py /app/server.py

ENV VOICE_LOCAL_HOST=0.0.0.0 \
    VOICE_LOCAL_PORT=8795 \
    VOICE_MODELS_DIR=/models \
    VOICE_CATALOG_PATH=/app/catalog.json \
    PYTHONUNBUFFERED=1

EXPOSE 8795

CMD ["python3", "/app/server.py"]
