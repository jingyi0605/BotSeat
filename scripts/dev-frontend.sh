#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../apps/desktop"

export VITE_DEV_API_PROXY=http://127.0.0.1:8985
case "${1:-}" in
  --web)
    exec pnpm dev --port 5175 --strictPort
    ;;
  "")
    exec pnpm tauri dev --config '{"build":{"devUrl":"http://127.0.0.1:5175","beforeDevCommand":"pnpm dev --port 5175 --strictPort"}}'
    ;;
  *)
    echo "Usage: $0 [--web]" >&2
    exit 2
    ;;
esac
