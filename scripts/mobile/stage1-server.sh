#!/usr/bin/env bash
# Ephemeral Stage 1 integration server:
# 1. Launches a disposable PostgreSQL 17 container on 127.0.0.1:<random_port>
# 2. Explicitly sets and validates DATABASE_URL (NEVER inherits root .env)
# 3. Launches `botseat-daemon --role all` bound to 0.0.0.0:<port> (LAN accessible for real devices)
# 4. Initializes a test owner account + bot DM channel and prints connection details
# 5. Cleans up daemon + PG17 container on EXIT / INT / TERM
#
# Usage:
#   bash scripts/mobile/stage1-server.sh [--port 18791] [--ready-file /tmp/stage1.env]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT_DIR"

SERVER_PORT="${BOTSEAT_STAGE1_PORT:-18791}"
READY_FILE=""
USERNAME="${BOTSEAT_STAGE1_USERNAME:-stage1_owner}"
PASSWORD="${BOTSEAT_STAGE1_PASSWORD:-Stage1Pass!2026}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --port) SERVER_PORT="$2"; shift 2 ;;
    --ready-file) READY_FILE="$2"; shift 2 ;;
    *) echo "Unknown arg: $1" >&2; exit 1 ;;
  esac
done

IMAGE="${BOTSEAT_TEST_PG_IMAGE:-postgres:17-alpine}"
DB_USER="botseat_stage1"
DB_PASS="botseat_stage1"
DB_NAME="botseat_stage1"
CONTAINER_NAME="botseat-stage1-pg17-$$-$(date +%s)"
DAEMON_PID=""
TMP_LOG="$(mktemp -t botseat-stage1-daemon.XXXXXX.log)"
TMP_DATA_DIR="$(mktemp -d -t botseat-stage1-data.XXXXXX)"

cleanup() {
  if [[ -n "$DAEMON_PID" ]]; then
    kill "$DAEMON_PID" >/dev/null 2>&1 || true
    wait "$DAEMON_PID" >/dev/null 2>&1 || true
  fi
  docker rm -fv "${CONTAINER_NAME}" >/dev/null 2>&1 || true
  rm -f "${TMP_LOG}" >/dev/null 2>&1 || true
  rm -rf "${TMP_DATA_DIR}" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

echo "[stage1-server] Starting ephemeral PostgreSQL 17 container (${CONTAINER_NAME})..."
docker run -d --rm \
  --name "${CONTAINER_NAME}" \
  --tmpfs /var/lib/postgresql/data \
  -e "POSTGRES_USER=${DB_USER}" \
  -e "POSTGRES_PASSWORD=${DB_PASS}" \
  -e "POSTGRES_DB=${DB_NAME}" \
  -p 127.0.0.1::5432 \
  "${IMAGE}" \
  postgres -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c max_connections=200 \
  >/dev/null

PG_PORT=""
for _ in $(seq 1 50); do
  PG_PORT=$(docker port "${CONTAINER_NAME}" 5432/tcp 2>/dev/null | head -n 1 | awk -F: '{print $NF}')
  if [[ -n "${PG_PORT}" ]]; then break; fi
  sleep 0.1
done
if [[ -z "${PG_PORT}" ]]; then
  echo "[stage1-server] ERROR: failed to discover PG17 port" >&2
  exit 1
fi

READY=0
for _ in $(seq 1 120); do
  if docker exec "${CONTAINER_NAME}" psql -h 127.0.0.1 -p 5432 -U "${DB_USER}" -d "${DB_NAME}" -c "SELECT 1" >/dev/null 2>&1; then
    READY=1
    break
  fi
  sleep 0.2
done
if [[ "${READY}" -ne 1 ]]; then
  echo "[stage1-server] ERROR: PG17 failed to become ready" >&2
  exit 1
fi

EPHEMERAL_DB_URL="postgres://${DB_USER}:${DB_PASS}@127.0.0.1:${PG_PORT}/${DB_NAME}?sslmode=disable"
if [[ ! "$EPHEMERAL_DB_URL" =~ ^postgres://botseat_stage1:botseat_stage1@127\.0\.0\.1:[0-9]+/botseat_stage1\?sslmode=disable$ ]]; then
  echo "[stage1-server] SAFETY ABORT: DATABASE_URL does not match ephemeral local PG17 pattern!" >&2
  exit 1
fi

DAEMON_BIN="${BOTSEAT_STAGE1_DAEMON_BIN:-target/debug/botseat-daemon}"
if [[ "${BOTSEAT_STAGE1_SKIP_BUILD:-0}" != "1" || ! -x "${DAEMON_BIN}" ]]; then
  echo "[stage1-server] Building botseat-daemon (if needed)..."
  cargo build -p botseat-daemon --bin botseat-daemon
fi

echo "[stage1-server] Starting botseat-daemon --role all on 0.0.0.0:${SERVER_PORT} (ephemeral PG 127.0.0.1:${PG_PORT})..."
# Run in a clean sub-environment so root .env is NEVER inherited!
(
  unset DATABASE_URL BOTSEAT_AUTH_SECRET BOTSEAT_CONTROL_TOKEN BOTSEAT_SPACE_TYPE BOTSEAT_SPACE_KIND BOTSEAT_ENTERPRISE_ID BOTSEAT_HUB_URL BOTSEAT_HUB_PUBLIC_KEY_PEM
  export DATABASE_URL="${EPHEMERAL_DB_URL}"
  export BOTSEAT_SERVER_HOST="0.0.0.0"
  export BOTSEAT_PORT="${SERVER_PORT}"
  export BOTSEAT_AUTH_MODE="required"
  export BOTSEAT_AUTH_SECRET="stage1-ephemeral-secret-$(date +%s)-0123456789abcdef"
  export BOTSEAT_CONTROL_TOKEN="stage1-ephemeral-ctrl-$(date +%s)"
  export BOTSEAT_ALLOW_UNCONFIGURED_COMPUTER="1"
  export BOTSEAT_ASSET_DIR="${TMP_DATA_DIR}/assets"
  export BOTSEAT_HOME_STORE_DIR="${TMP_DATA_DIR}/assets/agent-home-store"
  exec "${DAEMON_BIN}" --role all
) >"${TMP_LOG}" 2>&1 &
DAEMON_PID=$!

SERVER_LOCAL="http://127.0.0.1:${SERVER_PORT}"
UP=0
for _ in $(seq 1 120); do
  if curl -fsS "${SERVER_LOCAL}/api/v0/auth/config" >/dev/null 2>&1; then
    UP=1
    break
  fi
  if ! kill -0 "$DAEMON_PID" >/dev/null 2>&1; then
    echo "[stage1-server] ERROR: botseat-daemon exited prematurely:" >&2
    cat "${TMP_LOG}" >&2
    exit 1
  fi
  sleep 0.25
done
if [[ "${UP}" -ne 1 ]]; then
  echo "[stage1-server] ERROR: botseat-daemon did not become healthy in time:" >&2
  tail -n 60 "${TMP_LOG}" >&2
  exit 1
fi

echo "[stage1-server] Seeding first owner account (${USERNAME}) and initial bot DM channel..."
SETUP_JSON=$(curl -fsS -X POST "${SERVER_LOCAL}/api/v0/auth/setup" \
  -H "Content-Type: application/json" \
  -d "{\"username\":\"${USERNAME}\",\"password\":\"${PASSWORD}\"}")

TOKEN=$(python3 -c 'import json,sys; print(json.loads(sys.argv[1]).get("token",""))' "$SETUP_JSON")
if [[ -z "$TOKEN" ]]; then
  echo "[stage1-server] ERROR: setup_owner did not return a token" >&2
  exit 1
fi

curl -fsS -X POST "${SERVER_LOCAL}/api/v0/bots" \
  -H "Authorization: Bearer ${TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"name":"Stage1Bot","description":"Stage 1 mobile integration bot"}' >/dev/null

BOOTSTRAP_JSON=$(curl -fsS "${SERVER_LOCAL}/api/v0/client-bootstrap" \
  -H "Authorization: Bearer ${TOKEN}")

CHANNEL_ID=$(python3 -c '
import json, sys
b = json.loads(sys.argv[1])
chs = b.get("channels") or []
print(chs[0]["id"] if chs else "")
' "$BOOTSTRAP_JSON")

if [[ -z "$CHANNEL_ID" ]]; then
  echo "[stage1-server] ERROR: no channel found in bootstrap after bot creation" >&2
  exit 1
fi

LAN_IP=$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null || ifconfig 2>/dev/null | awk '/inet / && $2 != "127.0.0.1" {print $2; exit}' || true)
LAN_URL="${SERVER_LOCAL}"
if [[ -n "$LAN_IP" ]]; then
  LAN_URL="http://${LAN_IP}:${SERVER_PORT}"
fi

cat <<EOF
[stage1-server] READY
STAGE1_SERVER_URL=${SERVER_LOCAL}
STAGE1_LAN_URL=${LAN_URL}
STAGE1_USERNAME=${USERNAME}
STAGE1_PASSWORD=${PASSWORD}
STAGE1_CHANNEL_ID=${CHANNEL_ID}
EOF

if [[ -n "${READY_FILE}" ]]; then
  cat <<EOF >"${READY_FILE}"
STAGE1_SERVER_URL=${SERVER_LOCAL}
STAGE1_LAN_URL=${LAN_URL}
STAGE1_USERNAME=${USERNAME}
STAGE1_PASSWORD=${PASSWORD}
STAGE1_CHANNEL_ID=${CHANNEL_ID}
EOF
fi

echo "[stage1-server] Running (Ctrl-C to stop and destroy ephemeral PG17 container)..."
wait "$DAEMON_PID"
