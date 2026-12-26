#!/usr/bin/env bash
set -euo pipefail

readonly BASE_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly WORKSPACE_BASE="${BOTSEAT_WORKSPACE_ROOT:-/workspace}"

die() {
  local code="$1"
  shift
  printf '%s\n' "$*" >&2
  exit "$code"
}

resolve_export_target() {
  local raw_dest="$1"

  if [[ "$raw_dest" != /* ]]; then
    die 2 "Export destination must be an absolute path."
  fi

  local real_ws=""
  real_ws="$(cd -P -- "$WORKSPACE_BASE" && pwd)"

  local dest_parent=""
  if ! dest_parent="$(cd -P -- "$(dirname -- "$raw_dest")" 2>/dev/null && pwd)"; then
    die 2 "Destination parent directory does not exist."
  fi

  local canonical_dest="$dest_parent/$(basename -- "$raw_dest")"
  if [[ "$canonical_dest" != "$real_ws"/* ]]; then
    die 2 "Export destination must stay inside the active workspace ($real_ws)."
  fi

  if [[ -e "$canonical_dest" || -L "$canonical_dest" ]]; then
    die 1 "Destination path already exists; refusing to overwrite: $canonical_dest"
  fi

  printf '%s\n' "$canonical_dest"
}

main() {
  if [[ $# -ne 1 ]]; then
    die 2 "Usage: bash dws-auth-export.sh <workspace-output-path>"
  fi

  local target_file=""
  target_file="$(resolve_export_target "$1")"

  umask 077
  bash "$BASE_DIR/dws.sh" auth export --output "$target_file"
  chmod 600 "$target_file"

  printf '%s\n' "$target_file"
  printf '%s\n' "Warning: this archive holds encrypted login credentials. Move it once to the target host and delete all temporary copies." >&2
}

main "$@"
