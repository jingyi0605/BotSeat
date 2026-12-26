#!/usr/bin/env bash
set -euo pipefail

readonly BASE_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
TMP_MARKER=""

cleanup_tmp_marker() {
  if [[ -n "${TMP_MARKER:-}" ]]; then
    rm -f -- "$TMP_MARKER"
  fi
}

extract_semver() {
  local version_banner="$1"
  local pattern='^dws version (v[0-9]+\.[0-9]+\.[0-9]+) \('
  if [[ "$version_banner" =~ $pattern ]]; then
    printf '%s\n' "${BASH_REMATCH[1]}"
    return 0
  fi
  return 1
}

record_version_marker() {
  local bin_path="$1"
  local semver="$2"
  local marker_path=""
  marker_path="$(dirname -- "$bin_path")/.botseat-dws-version"

  TMP_MARKER="$(mktemp "${marker_path}.XXXXXX")"
  trap cleanup_tmp_marker EXIT

  printf '%s\n' "$semver" > "$TMP_MARKER"
  chmod 600 "$TMP_MARKER"
  mv -f -- "$TMP_MARKER" "$marker_path"
  TMP_MARKER=""
}

main() {
  local dws_bin=""
  dws_bin="$(bash "$BASE_DIR/ensure-dws.sh" --check)"

  # Let the official DWS updater replace the binary in place while preserving BotSeat's bundled skills.
  bash "$BASE_DIR/dws.sh" upgrade --skip-skills --yes

  local banner=""
  banner="$(DWS_NO_UPDATE_CHECK=1 "$dws_bin" --version)"

  local new_semver=""
  if ! new_semver="$(extract_semver "$banner")"; then
    printf '%s\n' "Failed to parse upgraded DWS version output." >&2
    exit 1
  fi

  record_version_marker "$dws_bin" "$new_semver"
  printf '%s\n' "$banner"
}

main "$@"
