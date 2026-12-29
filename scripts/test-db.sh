#!/usr/bin/env bash
set -euo pipefail

IMAGE="${BOTSEAT_TEST_PG_IMAGE:-postgres:17-alpine}"
DB_USER="${BOTSEAT_TEST_PG_USER:-botseat_test}"
DB_PASS="${BOTSEAT_TEST_PG_PASSWORD:-botseat_test}"
DB_NAME="${BOTSEAT_TEST_PG_DB:-botseat_test}"
CONTAINER_NAME="botseat-pg17-test-$$-$(date +%s)"

START_TS=$(date +%s)

cleanup() {
  docker rm -fv "${CONTAINER_NAME}" >/dev/null 2>&1 || true
  if [[ "${BOTSEAT_AUTO_PRUNE_TARGET:-1}" != "0" ]] && command -v node >/dev/null 2>&1 && [[ -f "scripts/prune-target.mjs" ]]; then
    node scripts/prune-target.mjs --quiet || true
  fi
}
trap cleanup EXIT INT TERM

echo "[test-db] Starting ephemeral PostgreSQL 17 container (${CONTAINER_NAME})..."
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

PORT=""
for _ in $(seq 1 50); do
  PORT=$(docker port "${CONTAINER_NAME}" 5432/tcp 2>/dev/null | head -n 1 | awk -F: '{print $NF}')
  if [[ -n "${PORT}" ]]; then
    break
  fi
  sleep 0.1
done

if [[ -z "${PORT}" ]]; then
  echo "[test-db] Failed to discover published PostgreSQL port" >&2
  exit 1
fi

READY=0
for _ in $(seq 1 100); do
  if docker exec "${CONTAINER_NAME}" pg_isready -U "${DB_USER}" -d "${DB_NAME}" >/dev/null 2>&1; then
    READY=1
    break
  fi
  sleep 0.15
done

if [[ "${READY}" -ne 1 ]]; then
  echo "[test-db] PostgreSQL 17 container failed to become ready in time" >&2
  docker logs "${CONTAINER_NAME}" >&2 || true
  exit 1
fi

export TEST_DATABASE_URL="postgres://${DB_USER}:${DB_PASS}@127.0.0.1:${PORT}/${DB_NAME}"
export BOTSEAT_TEST_DB_EPHEMERAL="1"

echo "[test-db] Ephemeral PG17 ready at 127.0.0.1:${PORT}/${DB_NAME}"

if [[ $# -eq 0 ]]; then
  cargo test -p botseat-db --all-targets
else
  cargo test "$@"
fi

END_TS=$(date +%s)
echo "[test-db] Completed in $((END_TS - START_TS))s"
