#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
executable="$(bash "$script_dir/ensure-dws.sh" --check)"

# Keep both configuration and file-DEK state on writable, persistent storage.
if [[ "$(uname -s)" == Linux && ! -w "$HOME" ]]; then
  if [[ -n "${BOTSEAT_DWS_STATE_DIR:-}" && -w "${BOTSEAT_DWS_STATE_DIR:-}" ]]; then
    export DWS_CONFIG_DIR="${DWS_CONFIG_DIR:-$BOTSEAT_DWS_STATE_DIR/config}"
    export DWS_KEYCHAIN_DIR="${DWS_KEYCHAIN_DIR:-$BOTSEAT_DWS_STATE_DIR/keychain}"
  elif [[ -d /workspace && -w /workspace ]]; then
    export DWS_CONFIG_DIR="${DWS_CONFIG_DIR:-/workspace/.config/dws}"
    export DWS_KEYCHAIN_DIR="${DWS_KEYCHAIN_DIR:-/workspace/.local/share/botseat/dws-keychain}"
  fi
fi

exec "$executable" "$@"
