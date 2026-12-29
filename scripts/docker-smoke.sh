#!/usr/bin/env bash
# Reproducible Spec 004 (`FP-017` + 2026-12-22 architecture update) Docker acceptance smoke script:
# 1. Builds docker/worker.Dockerfile (pinned Bun 1.5.0 + /run/botseat + /app/pi-model-bridge),
#    checks image size <= 200 MiB, verifies real JSC (`console.log(1+1)` == `2`) and
#    real `Bun.serve({ unix: "/run/botseat/pi-bridge.sock" })` + `fetch({ unix })`
# 2. Personal embedded PG17 mode: 83 tables migrated, --role=all idle VmRSS < 40 MB,
#    3 consecutive SIGTERM stop/restart cycles with 0 PostgreSQL crash recovery logs
# 3. Personal mode `pi-model-bridge` Unix Socket E2E + SIGTERM zero-orphan verification
#    (mounts minimal stub entrypoint, verifies live Unix socket response, SIGTERM exit 0, 0 orphans)
# 4. BOTSEAT_SANDBOX_PROVIDER=none single-container smoke: /api/v0/health returns 200 ready
#    with runtime.computer == "disabled"
# 5. --pg-only-maintenance offline maintenance mode (psql + pg_dump, 0 botseat-daemon)
# 6. Enterprise Fail-Closed missing external DB (non-zero exit, 0 files touched in /data/postgres)
# 7. Enterprise external PG17 mode (200 ready, 0 embedded postgres processes,
#    0 pi-model-bridge/bun processes even with stub + warmup env, idle VmRSS < 40 MB)
# 8. Full cleanup & zero-residual container/volume assertion
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${ROOT_DIR}"

SUFFIX="$$-$(date +%s)"
IMG="botseat-worker:smoke-${SUFFIX}"
VOL_PG="botseat_smoke_pg_${SUFFIX}"
VOL_BRIDGE="botseat_smoke_bridge_${SUFFIX}"
VOL_NONE="botseat_smoke_none_${SUFFIX}"
VOL_FC="botseat_smoke_fc_${SUFFIX}"
NET="botseat_smoke_net_${SUFFIX}"
C_PERS="botseat-smoke-personal-${SUFFIX}"
C_BRIDGE="botseat-smoke-bridge-${SUFFIX}"
C_NONE="botseat-smoke-none-${SUFFIX}"
C_EXTPG="botseat-smoke-extpg-${SUFFIX}"
C_ENT="botseat-smoke-enterprise-${SUFFIX}"
TMP_HEALTH="/tmp/botseat_smoke_health_${SUFFIX}.json"
TMP_STUB_DIR="/tmp/botseat_smoke_bridge_stub_${SUFFIX}"

cleanup() {
  docker rm -fv "$C_PERS" "$C_BRIDGE" "$C_NONE" "$C_ENT" "$C_EXTPG" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  docker volume rm "$VOL_PG" "$VOL_BRIDGE" "$VOL_NONE" "$VOL_FC" >/dev/null 2>&1 || true
  docker rmi -f "$IMG" >/dev/null 2>&1 || true
  rm -rf "$TMP_HEALTH" "$TMP_STUB_DIR" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

echo "=== [1/8] Building docker/worker.Dockerfile & Verifying Bun JSC + Unix Socket ==="
docker build -f docker/worker.Dockerfile -t "$IMG" .
SIZE_BYTES=$(docker image inspect "$IMG" --format '{{.Size}}')
SIZE_MB=$(awk "BEGIN {printf \"%.2f\", ${SIZE_BYTES}/1048576}")
SIZE_HUMAN=$(docker images "$IMG" --format '{{.Size}}')
echo "Built image ${IMG}: ${SIZE_HUMAN} (${SIZE_MB} MiB, ${SIZE_BYTES} bytes)"
if [ "$SIZE_BYTES" -gt 209715200 ]; then
  echo "ERROR: Image size ${SIZE_MB} MiB exceeds 200 MiB budget!" >&2
  exit 1
fi
BUN_VER=$(docker run --rm --entrypoint bun "$IMG" --version)
echo "Embedded Bun runtime version: ${BUN_VER}"

JSC_OUT=$(docker run --rm --entrypoint bun "$IMG" -e 'console.log(1+1)')
echo "Bun JSC check (console.log(1+1)): ${JSC_OUT}"
[ "$JSC_OUT" = "2" ] || { echo "ERROR: expected JSC output '2', got '${JSC_OUT}'" >&2; exit 1; }

UNIX_OUT=$(docker run --rm --entrypoint bun "$IMG" -e '
  const sock = "/run/botseat/pi-bridge.sock";
  const server = Bun.serve({
    unix: sock,
    fetch() { return new Response("pi-bridge-unix-ok"); }
  });
  const res = await fetch("http://localhost/health", { unix: sock });
  const body = await res.text();
  server.stop(true);
  console.log(body);
')
echo "Bun.serve({ unix }) check: ${UNIX_OUT}"
[ "$UNIX_OUT" = "pi-bridge-unix-ok" ] || { echo "ERROR: unexpected Bun.serve unix output '${UNIX_OUT}'" >&2; exit 1; }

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

echo "=== [2/8] Personal Embedded PG17 + Idle RSS + 3x SIGTERM Clean Restart Cycles ==="
docker volume create "$VOL_PG" >/dev/null
docker run -d --name "$C_PERS" \
  -p 127.0.0.1::8787 \
  -v "${VOL_PG}:/data/postgres" \
  -e BOTSEAT_SERVER_KIND=personal \
  "$IMG" >/dev/null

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
  PERS_LOGS=$(docker logs "$C_PERS" 2>&1)
  if printf '%s\n' "$PERS_LOGS" | grep -qi "was not properly shut down"; then
    echo "ERROR: PostgreSQL crash recovery log detected on cycle ${cycle}!" >&2
    exit 1
  fi
done
echo "3x SIGTERM restart cycles: ALL clean (0 crash recovery logs)"

docker stop -t 60 "$C_PERS" >/dev/null
docker rm "$C_PERS" >/dev/null

echo "=== [3/8] Personal pi-model-bridge Unix Socket Stub + SIGTERM Zero-Orphan Verification ==="
mkdir -p "$TMP_STUB_DIR"
cat > "${TMP_STUB_DIR}/index.ts" <<'EOF'
const sock = process.env.BOTSEAT_PI_BRIDGE_SOCKET || "/run/botseat/pi-bridge.sock";
const server = Bun.serve({
  unix: sock,
  fetch() {
    const leaked = Boolean(
      process.env.DATABASE_URL ||
      process.env.BOTSEAT_AUTH_SECRET ||
      process.env.BOTSEAT_CONTROL_TOKEN
    );
    return new Response(leaked ? "LEAKED" : "bridge-stub-ok");
  },
});
const stop = () => {
  server.stop(true);
  process.exit(0);
};
process.on("SIGTERM", stop);
process.on("SIGINT", stop);
EOF

docker volume create "$VOL_BRIDGE" >/dev/null
docker run -d --name "$C_BRIDGE" \
  -p 127.0.0.1::8787 \
  -v "${VOL_BRIDGE}:/data/postgres" \
  -v "${TMP_STUB_DIR}:/app/pi-model-bridge:ro" \
  -e BOTSEAT_SERVER_KIND=personal \
  -e BOTSEAT_SANDBOX_PROVIDER=none \
  -e BOTSEAT_CONTROL_TOKEN=smoke-secret-control-token \
  -e BOTSEAT_AUTH_SECRET=smoke-secret-auth-token-32-bytes-minimum \
  -e BOTSEAT_PI_BRIDGE_WARMUP=1 \
  "$IMG" >/dev/null

BRIDGE_PORT=$(wait_healthy "$C_BRIDGE")
echo "Personal bridge-enabled health (port ${BRIDGE_PORT}): $(cat "$TMP_HEALTH")"

BRIDGE_PROCS=$(docker exec "$C_BRIDGE" sh -c "ps -ef | grep -E '[b]un run /app/pi-model-bridge/index.ts' | wc -l" | tr -d ' ')
echo "Active personal pi-model-bridge bun process count: ${BRIDGE_PROCS}"
[ "$BRIDGE_PROCS" -eq 1 ] || { echo "ERROR: expected 1 active bun pi-model-bridge process, got ${BRIDGE_PROCS}" >&2; docker logs "$C_BRIDGE" >&2; exit 1; }

BRIDGE_PING=$(docker exec "$C_BRIDGE" bun -e '
  const res = await fetch("http://localhost/ping", { unix: "/run/botseat/pi-bridge.sock" });
  console.log(await res.text());
')
echo "Personal pi-model-bridge Unix socket probe: ${BRIDGE_PING}"
[ "$BRIDGE_PING" = "bridge-stub-ok" ] || { echo "ERROR: unexpected bridge response '${BRIDGE_PING}'" >&2; exit 1; }

# Send SIGTERM via docker stop and verify clean exit 0 + graceful shutdown of pi-model-bridge & 0 orphans
docker stop -t 60 "$C_BRIDGE" >/dev/null
BRIDGE_EXIT=$(docker inspect -f '{{.State.ExitCode}}' "$C_BRIDGE")
echo "Personal pi-model-bridge SIGTERM exit_code=${BRIDGE_EXIT}"
[ "$BRIDGE_EXIT" -eq 0 ] || { echo "ERROR: non-zero exit code ${BRIDGE_EXIT} stopping bridge container" >&2; docker logs "$C_BRIDGE" >&2; exit 1; }
BRIDGE_LOGS=$(docker logs "$C_BRIDGE" 2>&1)
printf '%s\n' "$BRIDGE_LOGS" | grep -Fq "Shutting down pi-model-bridge" || { echo "ERROR: missing graceful pi-model-bridge shutdown log" >&2; printf '%s\n' "$BRIDGE_LOGS" >&2; exit 1; }

# Restart without warmup -> verify 0 stale bun processes and 0 stale socket file
docker start "$C_BRIDGE" >/dev/null
BRIDGE_PORT=$(wait_healthy "$C_BRIDGE")
# Note: container still has WARMUP=1; verify clean shutdown already removed any prior orphan and only 1 fresh process exists
BRIDGE_PROCS_AFTER=$(docker exec "$C_BRIDGE" sh -c "ps -ef | grep -E '[b]un run /app/pi-model-bridge/index.ts' | wc -l" | tr -d ' ')
echo "Post-restart pi-model-bridge bun process count (zero orphans): ${BRIDGE_PROCS_AFTER}"
[ "$BRIDGE_PROCS_AFTER" -eq 1 ] || { echo "ERROR: orphan bun processes detected (${BRIDGE_PROCS_AFTER})" >&2; exit 1; }
docker stop -t 60 "$C_BRIDGE" >/dev/null
[ "$(docker inspect -f '{{.State.ExitCode}}' "$C_BRIDGE")" -eq 0 ]
docker rm "$C_BRIDGE" >/dev/null

echo "=== [4/8] BOTSEAT_SANDBOX_PROVIDER=none Single-Container Smoke Verification ==="
docker volume create "$VOL_NONE" >/dev/null
docker run -d --name "$C_NONE" \
  -p 127.0.0.1::8787 \
  -v "${VOL_NONE}:/data/postgres" \
  -e BOTSEAT_SERVER_KIND=personal \
  -e BOTSEAT_SANDBOX_PROVIDER=none \
  -e BOTSEAT_COMPUTER_URL=http://127.0.0.1:19999 \
  "$IMG" >/dev/null

NONE_PORT=$(wait_healthy "$C_NONE")
NONE_HEALTH=$(cat "$TMP_HEALTH")
echo "Zero-sandbox health (port ${NONE_PORT}): ${NONE_HEALTH}"
echo "$NONE_HEALTH" | grep -q '"status":"ready"' || { echo "ERROR: expected status=ready in sandbox=none mode!" >&2; exit 1; }
echo "$NONE_HEALTH" | grep -q '"computer":"disabled"' || { echo "ERROR: expected runtime.computer=disabled in sandbox=none mode!" >&2; exit 1; }
docker stop -t 60 "$C_NONE" >/dev/null
docker rm "$C_NONE" >/dev/null

echo "=== [5/8] --pg-only-maintenance Offline Maintenance Verification ==="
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

echo "=== [6/8] Enterprise Fail-Closed Missing External DB Verification ==="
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

echo "=== [7/8] Enterprise External PG17 Mode (0 Embedded PG & 0 pi-model-bridge/bun Processes) ==="
docker network create "$NET" >/dev/null
docker run -d --name "$C_EXTPG" --network "$NET" \
  --tmpfs /var/lib/postgresql/data \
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
  -v "${TMP_STUB_DIR}:/app/pi-model-bridge:ro" \
  -e BOTSEAT_SERVER_KIND=enterprise_employee_instance \
  -e BOTSEAT_ENTERPRISE_ID=ent-smoke-01 \
  -e BOTSEAT_HUB_URL=https://hub.acme.example \
  -e BOTSEAT_PI_BRIDGE_WARMUP=1 \
  -e DATABASE_URL="postgres://extuser:extpass@${C_EXTPG}:5432/extdb" \
  "$IMG" >/dev/null

ENT_PORT=$(wait_healthy "$C_ENT")
echo "Enterprise health (port ${ENT_PORT}): $(cat "$TMP_HEALTH")"
echo "Enterprise version: $(curl -sf "http://127.0.0.1:${ENT_PORT}/api/v0/system/version")"

ENT_PG_COUNT=$(docker exec "$C_ENT" sh -c "ps -ef | grep -E '[p]ostgres' | wc -l" | tr -d ' ')
echo "Enterprise embedded postgres process count: ${ENT_PG_COUNT}"
[ "$ENT_PG_COUNT" -eq 0 ] || { echo "ERROR: embedded postgres running in enterprise mode!" >&2; exit 1; }

ENT_BRIDGE_COUNT=$(docker exec "$C_ENT" sh -c "ps -ef | grep -E '[b]un|[p]i-model-bridge' | wc -l" | tr -d ' ')
echo "Enterprise pi-model-bridge/bun process count (even with stub + warmup): ${ENT_BRIDGE_COUNT}"
[ "$ENT_BRIDGE_COUNT" -eq 0 ] || { echo "ERROR: pi-model-bridge/bun running in enterprise mode!" >&2; exit 1; }

ENT_PID=$(docker exec "$C_ENT" sh -c "pidof botseat-daemon")
ENT_RSS_KB=$(docker exec "$C_ENT" sh -c "awk '/VmRSS:/ {print \$2}' /proc/${ENT_PID}/status")
ENT_RSS_MB=$(awk "BEGIN {printf \"%.2f\", ${ENT_RSS_KB}/1024}")
echo "Enterprise --role=all botseat-daemon PID=${ENT_PID} idle VmRSS=${ENT_RSS_KB} kB (${ENT_RSS_MB} MiB)"
if [ "$ENT_RSS_KB" -ge 40960 ]; then
  echo "ERROR: Enterprise idle VmRSS ${ENT_RSS_MB} MiB >= 40 MiB!" >&2
  exit 1
fi

docker stop -t 60 "$C_ENT" >/dev/null

echo "=== [8/8] Cleanup & Zero-Residual Verification ==="
cleanup
trap - EXIT INT TERM
RES_C=$(docker ps -a --filter "name=botseat-smoke-.*-${SUFFIX}" -q | wc -l | tr -d ' ')
RES_V=$(docker volume ls --filter "name=botseat_smoke_.*_${SUFFIX}" -q | wc -l | tr -d ' ')
echo "Residual containers=${RES_C}, residual volumes=${RES_V}"
[ "$RES_C" -eq 0 ] && [ "$RES_V" -eq 0 ]
echo "ALL DOCKER SMOKE CHECKS PASSED!"
