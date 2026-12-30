#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

export BOTSEAT_SERVER_HOST=0.0.0.0
export BOTSEAT_PORT=8985
export BOTSEAT_DB_MODE=external
export BOTSEAT_SANDBOX_PROVIDER="${BOTSEAT_SANDBOX_PROVIDER:-none}"
export BOTSEAT_ASSET_DIR="${BOTSEAT_ASSET_DIR:-$PWD/data/dev-assets}"
export BOTSEAT_PI_BRIDGE_DIR="${BOTSEAT_PI_BRIDGE_DIR:-$PWD/services/pi-model-bridge}"
export BOTSEAT_PI_BRIDGE_SOCKET="${BOTSEAT_PI_BRIDGE_SOCKET:-$BOTSEAT_ASSET_DIR/pi.sock}"
export BOTSEAT_TRUSTED_ORIGINS="${BOTSEAT_TRUSTED_ORIGINS:-http://127.0.0.1:5175,http://localhost:5175}"

exec node scripts/run-daemon.mjs
