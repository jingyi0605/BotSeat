#!/usr/bin/env bash
set -euo pipefail

readonly BASE_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly WORKSPACE_BASE="${BOTSEAT_WORKSPACE_ROOT:-/workspace}"

FORCE_OVERWRITE=0
BUNDLE_ARG=""

usage_exit() {
  printf '%s\n' "Usage: bash dws-auth-import.sh [--force] <workspace-bundle-path>" >&2
  exit 2
}

parse_cli_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --force)
        FORCE_OVERWRITE=1
        shift
        ;;
      --)
        shift
        if [[ $# -ne 1 || -n "$BUNDLE_ARG" ]]; then
          usage_exit
        fi
        BUNDLE_ARG="$1"
        break
        ;;
      -*)
        usage_exit
        ;;
      *)
        if [[ -n "$BUNDLE_ARG" ]]; then
          usage_exit
        fi
        BUNDLE_ARG="$1"
        shift
        ;;
    esac
  done

  if [[ -z "$BUNDLE_ARG" || "$BUNDLE_ARG" != /* ]]; then
    usage_exit
  fi
}

resolve_bundle_in_workspace() {
  local raw_path="$1"
  local real_ws=""
  real_ws="$(cd -P -- "$WORKSPACE_BASE" && pwd)"

  if [[ ! -f "$raw_path" || -L "$raw_path" ]]; then
    printf '%s\n' "Expected a regular non-symlink file for the auth bundle." >&2
    exit 2
  fi

  local parent_real=""
  parent_real="$(cd -P -- "$(dirname -- "$raw_path")" && pwd)"
  local canonical_path="$parent_real/$(basename -- "$raw_path")"

  if [[ "$canonical_path" != "$real_ws"/* ]]; then
    printf '%s\n' "Auth bundle path must reside inside the active workspace ($real_ws)." >&2
    exit 2
  fi

  printf '%s\n' "$canonical_path"
}

verify_imported_session() {
  local status_json=""
  if ! status_json="$(bash "$BASE_DIR/dws-status.sh")"; then
    printf '%s\n' "$status_json"
    printf '%s\n' "Failed to confirm login state via dws-status.sh; keeping the bundle file untouched." >&2
    exit 1
  fi

  printf '%s\n' "$status_json"

  local auth_pattern='"authenticated"[[:space:]]*:[[:space:]]*true'
  if [[ ! "$status_json" =~ $auth_pattern ]]; then
    printf '%s\n' "Status response did not confirm an active login; keeping the bundle file untouched." >&2
    exit 1
  fi
}

main() {
  parse_cli_args "$@"

  local bundle_file=""
  bundle_file="$(resolve_bundle_in_workspace "$BUNDLE_ARG")"

  local cli_args=(auth import --input "$bundle_file")
  if (( FORCE_OVERWRITE )); then
    cli_args+=(--force)
  fi

  bash "$BASE_DIR/dws.sh" "${cli_args[@]}"
  verify_imported_session

  rm -f -- "$bundle_file"
  printf '%s\n' "Imported and verified DingTalk login; deleted the one-time auth bundle." >&2
}

main "$@"
