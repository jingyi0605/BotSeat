#!/usr/bin/env bash
# Reproducible Spec 004 (`FP-017`) Docker acceptance smoke script:
# 1. Builds docker/worker.Dockerfile and checks image size <= 140 MB (typically ~80 MB)
# 2. Personal embedded PG17 mode: 83 tables migrated, --role=all idle VmRSS < 40 MB,
#    3 consecutive SIGTERM stop/restart cycles with 0 PostgreSQL crash recovery logs
# 3. --pg-only-maintenance offline maintenance mode (psql + pg_dump, 0 botseat-daemon)
# 4. Enterprise Fail-Closed missing external DB (non-zero exit, 0 files touched in /data/postgres)
# 5. Enterprise external PG17 mode (200 ready, 0 embedded postgres processes, idle VmRSS < 40 MB)
# 6. Full cleanup & zero-residual container/volume assertion
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${ROOT_DIR}"

SUFFIX="$$-$(date +%s)"
IMG="botseat-worker:smoke-${SUFFIX}"
VOL_PG="botseat_smoke_pg_${SUFFIX}"
VOL_FC="botseat_smoke_fc_${SUFFIX}"
NET="botseat_smoke_net_${SUFFIX}"
C_PERS="botseat-smoke-personal-${SUFFIX}"
C_EXTPG="botseat-smoke-extpg-${SUFFIX}"
C_ENT="botseat-smoke-enterprise-${SUFFIX}"
TMP_HEALTH="/tmp/botseat_smoke_health_${SUFFIX}.json"

cleanup() {
  docker rm -f "$C_PERS" "$C_ENT" "$C_EXTPG" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  docker volume rm "$VOL_PG" "$VOL_FC" >/dev/null 2>&1 || true
  docker rmi -f "$IMG" >/dev/null 2>&1 || true
  rm -f "$TMP_HEALTH" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

echo "=== [1/6] Building docker/worker.Dockerfile ==="
docker build -f docker/worker.Dockerfile -t "$IMG" .
SIZE_BYTES=$(docker image inspect "$IMG" --format '{{.Size}}')
SIZE_MB=$(awk "BEGIN {printf \"%.2f\", ${SIZE_BYTES}/1048576}")
SIZE_HUMAN=$(docker images "$IMG" --format '{{.Size}}')
echo "Built image ${IMG}: ${SIZE_HUMAN} (${SIZE_MB} MiB, ${SIZE_BYTES} bytes)"
if [ "$SIZE_BYTES" -gt 146800640 ]; then
  echo "ERROR: Image size ${SIZE_MB} MiB exceeds 140 MiB budget!" >&2
  exit 1
fi

echo "=== [2/6] Personal Embedded PG17 + Idle RSS + 3x SIGTERM Clean Restart Cycles ==="
docker volume create "$VOL_PG" >/dev/null
docker run -d --name "$C_PERS" \
  -p 127.0.0.1::8787 \
  -v "${VOL_PG}:/data/postgres" \
  -e BOTSEAT_SERVER_KIND=personal \
  "$IMG" >/dev/null

wait_healthy() {
  local cname="$1"
  local port=""
  for _ in $(seq 1 40); do
    port=$(docker port "$cname" 8787/tcp 2>/dev/null | head -n 1 | awk -F: '{print $NF}')
    if [ -n "$port" ]; then break; fi
    sleep 0.2
  done
  [ -n "$port" ] || { echo "ERROR: failed to resolve port for $cname" >&2; docker logs "$cname" >&2; exit 1; }
  for _ in $(seq 1 80); do
    if curl -sf "http://127.0.0.1:${port}/api/v0/health" >"$TMP_HEALTH" 2>/dev/null; then
      echo "$port"
      return 0
    fi
    sleep 0.25
  done
  echo "ERROR: $cname failed to become healthy" >&2
  docker logs "$cname" >&2
  exit 1
}

PERS_PORT=$(wait_healthy "$C_PERS")
echo "Personal health (port ${PERS_PORT}): $(cat "$TMP_HEALTH")"

DAEMON_PID=$(docker exec "$C_PERS" sh -c "pidof botseat-daemon")
RSS_KB=$(docker exec "$C_PERS" sh -c "awk '/VmRSS:/ {print \$2}' /proc/${DAEMON_PID}/status")
RSS_MB=$(awk "BEGIN {printf \"%.2f\", ${RSS_KB}/1024}")
echo "Personal --role=all botseat-daemon PID=${DAEMON_PID} idle VmRSS=${RSS_KB} kB (${RSS_MB} MiB)"
if [ "$RSS_KB" -ge 40960 ]; then
  echo "ERROR: Personal idle VmRSS ${RSS_MB} MiB >= 40 MiB!" >&2
  exit 1
fi

for cycle in 1 2 3; do
  T0=$(date +%s)
  docker stop -t 60 "$C_PERS" >/dev/null
  T1=$(date +%s)
  EXIT_CODE=$(docker inspect -f '{{.State.ExitCode}}' "$C_PERS")
  echo "SIGTERM cycle ${cycle}: stop_duration=$((T1 - T0))s exit_code=${EXIT_CODE}"
  [ "$EXIT_CODE" -eq 0 ] || { echo "ERROR: non-zero exit code ${EXIT_CODE} on SIGTERM!" >&2; docker logs "$C_PERS" >&2; exit 1; }
  docker start "$C_PERS" >/dev/null
  PERS_PORT=$(wait_healthy "$C_PERS")
  if docker logs "$C_PERS" 2>&1 | grep -qi "was not properly shut down"; then
    echo "ERROR: PostgreSQL crash recovery log detected on cycle ${cycle}!" >&2
    exit 1
  fi
done
echo "3x SIGTERM restart cycles: ALL clean (0 crash recovery logs)"

docker stop -t 60 "$C_PERS" >/dev/null
docker rm "$C_PERS" >/dev/null

echo "=== [3/6] --pg-only-maintenance Offline Maintenance Verification ==="
MAINT_OUT=$(docker run --rm \
  -v "${VOL_PG}:/data/postgres" \
  -e BOTSEAT_SERVER_KIND=personal \
  "$IMG" --pg-only-maintenance -- sh -c '
    if pidof botseat-daemon >/dev/null 2>&1; then
      echo "ERROR: botseat-daemon must NOT run in --pg-only-maintenance" >&2
      exit 1
    fi
    TABLES=$(psql -h 127.0.0.1 -U botseat -d botseat -tAc "SELECT COUNT(*) FROM pg_tables WHERE schemaname='\''public'\'' AND tablename NOT LIKE '\''_sqlx_%'\''")
    DUMP_LINES=$(pg_dump -h 127.0.0.1 -U botseat --schema-only botseat | wc -l)
    echo "MAINT_OK tables=${TABLES} pg_dump_lines=${DUMP_LINES}"
  ')
echo "$MAINT_OUT" | grep "MAINT_OK"
echo "$MAINT_OUT" | grep -q "MAINT_OK tables=83"

echo "=== [4/6] Enterprise Fail-Closed Missing External DB Verification ==="
docker volume create "$VOL_FC" >/dev/null
set +e
FC_OUT=$(docker run --rm \
  -v "${VOL_FC}:/data/postgres" \
  -e BOTSEAT_SERVER_KIND=enterprise_employee_instance \
  "$IMG" 2>&1)
FC_CODE=$?
set -e
echo "Fail-Closed exit_code=${FC_CODE}: ${FC_OUT}"
[ "$FC_CODE" -ne 0 ] || { echo "ERROR: expected non-zero exit on missing enterprise external DB" >&2; exit 1; }
FC_FILES=$(docker run --rm -v "${VOL_FC}:/check" alpine:3.21 sh -c 'ls -A /check | wc -l')
echo "Files in /data/postgres after Fail-Closed: ${FC_FILES}"
[ "$FC_FILES" -eq 0 ] || { echo "ERROR: Fail-Closed touched /data/postgres!" >&2; exit 1; }

echo "=== [5/6] Enterprise External PG17 Mode (ZERO Embedded PG Processes) ==="
docker network create "$NET" >/dev/null
docker run -d --name "$C_EXTPG" --network "$NET" \
  -e POSTGRES_USER=extuser -e POSTGRES_PASSWORD=extpass -e POSTGRES_DB=extdb \
  postgres:17-alpine >/dev/null

for _ in $(seq 1 60); do
  if docker exec "$C_EXTPG" pg_isready -U extuser -d extdb >/dev/null 2>&1; then
    break
  fi
  sleep 0.2
done

docker run -d --name "$C_ENT" --network "$NET" \
  -p 127.0.0.1::8787 \
  -e BOTSEAT_SERVER_KIND=enterprise_employee_instance \
  -e BOTSEAT_ENTERPRISE_ID=ent-smoke-01 \
  -e BOTSEAT_HUB_URL=https://hub.acme.example \
  -e DATABASE_URL="postgres://extuser:extpass@${C_EXTPG}:5432/extdb" \
  "$IMG" >/dev/null

ENT_PORT=$(wait_healthy "$C_ENT")
echo "Enterprise health (port ${ENT_PORT}): $(cat "$TMP_HEALTH")"
echo "Enterprise version: $(curl -sf "http://127.0.0.1:${ENT_PORT}/api/v0/system/version")"

ENT_PG_COUNT=$(docker exec "$C_ENT" sh -c "ps -ef | grep -E '[p]ostgres' | wc -l")
echo "Enterprise embedded postgres process count: ${ENT_PG_COUNT}"
[ "$ENT_PG_COUNT" -eq 0 ] || { echo "ERROR: embedded postgres running in enterprise mode!" >&2; exit 1; }

ENT_PID=$(docker exec "$C_ENT" sh -c "pidof botseat-daemon")
ENT_RSS_KB=$(docker exec "$C_ENT" sh -c "awk '/VmRSS:/ {print \$2}' /proc/${ENT_PID}/status")
ENT_RSS_MB=$(awk "BEGIN {printf \"%.2f\", ${ENT_RSS_KB}/1024}")
echo "Enterprise --role=all botseat-daemon PID=${ENT_PID} idle VmRSS=${ENT_RSS_KB} kB (${ENT_RSS_MB} MiB)"
if [ "$ENT_RSS_KB" -ge 40960 ]; then
  echo "ERROR: Enterprise idle VmRSS ${ENT_RSS_MB} MiB >= 40 MiB!" >&2
  exit 1
fi

docker stop -t 60 "$C_ENT" >/dev/null

echo "=== [6/6] Cleanup & Zero-Residual Verification ==="
cleanup
trap - EXIT INT TERM
RES_C=$(docker ps -a --filter "name=botseat-smoke-.*-${SUFFIX}" -q | wc -l | tr -d ' ')
RES_V=$(docker volume ls --filter "name=botseat_smoke_.*_${SUFFIX}" -q | wc -l | tr -d ' ')
echo "Residual containers=${RES_C}, residual volumes=${RES_V}"
[ "$RES_C" -eq 0 ] && [ "$RES_V" -eq 0 ]
echo "ALL DOCKER SMOKE CHECKS PASSED!"
