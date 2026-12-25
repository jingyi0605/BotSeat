#!/usr/bin/env bash
# Smoke-checks built BotSeat release images without starting full services.
# Usage: bash scripts/release/smoke-image.sh <worker|computer|voice-local> <image-ref>
set -euo pipefail

KIND="${1:-}"
IMAGE="${2:-}"

if [ -z "$KIND" ] || [ -z "$IMAGE" ]; then
  echo "Usage: $0 <worker|computer|voice-local> <image-ref>" >&2
  exit 1
fi

case "$KIND" in
  worker)
    docker run --rm --entrypoint sh "$IMAGE" -ceu '
      test -x /usr/local/bin/botseat-worker-init
      test -x /usr/local/bin/botseat-daemon
      test -x /usr/local/bin/bun
      test -f /app/web/index.html
      test -f /app/pi-model-bridge/index.ts
      curl --version >/dev/null
      postgres --version >/dev/null
      pg_dump --version >/dev/null
      test "$(/usr/local/bin/bun -e "console.log(1+1)")" = "2"
    '
    ;;
  computer)
    docker run --rm --entrypoint sh "$IMAGE" -ceu '
      test -x /usr/lib/botseat/botseat-box-init
      test -x /usr/lib/botseat/botseat-computer
      test -x /usr/bin/botseat-installs
      test -x /usr/bin/botseat-screen-launch
      curl --version >/dev/null
      chromium --version >/dev/null
      command -v Xvfb >/dev/null
      command -v x11vnc >/dev/null
      python3 -c "import openpyxl, PIL, pandas"
    '
    ;;
  voice-local)
    docker run --rm --entrypoint sh "$IMAGE" -ceu '
      test -f /app/server.py
      test -f /app/runtime.py
      test -f /app/catalog.json
      python3 -c "import json, sherpa_onnx; json.load(open(\"/app/catalog.json\")); print(\"sherpa-onnx ok\")"
    '
    ;;
  *)
    echo "Unknown image kind: $KIND (expected worker, computer, or voice-local)" >&2
    exit 1
    ;;
esac

echo "Smoke verification passed for ${KIND} (${IMAGE})"
