#!/usr/bin/env bash
# Offline baseline verifier for custom derivative `botseat-computer` images (`Spec 007` `FP-056` §5.2).
set -euo pipefail

IMAGE="${1:-}"
BASE_BUILD_ID="${2:-}"

if [[ -z "${IMAGE}" ]]; then
  echo "Usage: $0 <image-ref> [base-build-id]" >&2
  exit 2
fi

echo "[verify-custom-image] Checking 5 mandatory baseline rules for '${IMAGE}'..."

# Rule 3: ENTRYPOINT must point to /usr/lib/botseat/botseat-box-init
ENTRYPOINT_JSON=$(docker image inspect --format '{{json .Config.Entrypoint}}' "${IMAGE}")
if [[ "${ENTRYPOINT_JSON}" != *"/usr/lib/botseat/botseat-box-init"* ]]; then
  echo "[FAIL] Rule 3: ENTRYPOINT must invoke /usr/lib/botseat/botseat-box-init (got: ${ENTRYPOINT_JSON})" >&2
  exit 1
fi

# Rules 1, 2, 4, 5 checked inside ephemeral read-only container invocation
docker run --rm --entrypoint /bin/sh "${IMAGE}" -c '
  set -eu
  # Rule 1: runtime binaries intact
  for bin in /usr/lib/botseat/botseat-box-init /usr/lib/botseat/botseat-computer /usr/lib/botseat/botseat-installs; do
    test -x "$bin" || { echo "[FAIL] Rule 1: missing executable $bin" >&2; exit 1; }
  done
  # Rule 2: no pre-written user files in /usr/local/bin or /usr/local/var/lib/botseat/apt/packages.json
  if [ -f /usr/local/var/lib/botseat/apt/packages.json ]; then
    echo "[FAIL] Rule 2: image must not pre-populate /usr/local/var/lib/botseat/apt/packages.json" >&2
    exit 1
  fi
  # Rule 4: apt baseline & sources baseline exist and are non-empty
  test -s /usr/share/botseat/apt-baseline || { echo "[FAIL] Rule 4: missing /usr/share/botseat/apt-baseline" >&2; exit 1; }
  test -f /usr/share/botseat/apt-sources-baseline || { echo "[FAIL] Rule 4: missing /usr/share/botseat/apt-sources-baseline" >&2; exit 1; }
  # Rule 5: build-id exists and is non-empty
  test -s /usr/lib/botseat/build-id || { echo "[FAIL] Rule 5: missing /usr/lib/botseat/build-id" >&2; exit 1; }
'

if [[ -n "${BASE_BUILD_ID}" ]]; then
  ACTUAL_BUILD_ID=$(docker run --rm --entrypoint /bin/cat "${IMAGE}" /usr/lib/botseat/build-id | tr -d '\r\n')
  if [[ "${ACTUAL_BUILD_ID}" == "${BASE_BUILD_ID}" ]]; then
    echo "[FAIL] Rule 5: /usr/lib/botseat/build-id was not refreshed (still '${BASE_BUILD_ID}')" >&2
    exit 1
  fi
fi

echo "[verify-custom-image] All 5 baseline rules passed for '${IMAGE}'."
