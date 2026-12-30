#!/usr/bin/env bash
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR/apps/desktop"

if [[ "${BOTSEAT_AUTO_PRUNE_TARGET:-1}" != "0" ]] && command -v node >/dev/null 2>&1 && [[ -f "$ROOT_DIR/scripts/prune-target.mjs" ]]; then
  (cd "$ROOT_DIR" && node scripts/prune-target.mjs --quiet >/dev/null 2>&1 || true) &
fi

export VITE_DEV_API_PROXY=http://127.0.0.1:8985
case "${1:-}" in
  --web)
    exec pnpm dev --port 5175 --strictPort
    ;;
  "")
    exec pnpm tauri dev --config '{"identifier":"dev.botseat.desktop.dev","productName":"BotSeat Dev","build":{"devUrl":"http://127.0.0.1:5175","beforeDevCommand":"pnpm dev --port 5175 --strictPort"}}'
    ;;
  *)
    echo "Usage: $0 [--web]" >&2
    exit 2
    ;;
esac
