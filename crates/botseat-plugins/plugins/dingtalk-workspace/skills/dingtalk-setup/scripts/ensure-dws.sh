#!/usr/bin/env bash
set -euo pipefail

readonly PINNED_RELEASE="v1.0.68"
readonly RELEASE_BASE_URL="https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli/releases/download"

STAGE_DIR=""
RELEASE_ARCHIVE=""
RELEASE_SHA256=""
HASH_BIN=()

cleanup_stage() {
  if [[ -n "${STAGE_DIR:-}" && -d "$STAGE_DIR" ]]; then
    rm -rf -- "$STAGE_DIR"
  fi
}

die() {
  local code="$1"
  shift
  printf '%s\n' "$*" >&2
  exit "$code"
}

can_write_ancestor() {
  local dir="$1"
  while [[ ! -d "$dir" && "$dir" != "/" ]]; do
    dir="$(dirname -- "$dir")"
  done
  [[ -w "$dir" && -x "$dir" ]]
}

resolve_cli_dir() {
  local chosen="${BOTSEAT_DWS_CLI_DIR:-$HOME/.local/share/botseat/dws/$PINNED_RELEASE}"

  if [[ -z "${BOTSEAT_DWS_CLI_DIR:-}" ]] && ! can_write_ancestor "$chosen"; then
    if [[ -n "${BOTSEAT_DWS_STATE_DIR:-}" ]] && can_write_ancestor "$BOTSEAT_DWS_STATE_DIR"; then
      chosen="$BOTSEAT_DWS_STATE_DIR/cli/$PINNED_RELEASE"
    elif [[ -d /workspace && -w /workspace ]]; then
      chosen="/workspace/.local/share/botseat/dws/$PINNED_RELEASE"
    fi
  fi

  if [[ "$chosen" != /* ]]; then
    die 2 "BOTSEAT_DWS_CLI_DIR requires an absolute path."
  fi

  printf '%s\n' "$chosen"
}

expected_version_for() {
  local cli_dir="$1"
  local marker_file="$cli_dir/.botseat-dws-version"
  local expected="$PINNED_RELEASE"

  if [[ -f "$marker_file" ]]; then
    local stored=""
    stored="$(cat -- "$marker_file")"
    if [[ "$stored" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
      expected="$stored"
    fi
  fi

  printf '%s\n' "$expected"
}

verify_existing_cli() {
  local cli_dir="$1"
  local bin_path="$2"

  if [[ ! -f "$bin_path" || ! -x "$bin_path" ]]; then
    die 1 "Target DWS path exists but is not an executable regular file: $bin_path"
  fi

  local expected_ver=""
  local reported_ver=""
  expected_ver="$(expected_version_for "$cli_dir")"
  reported_ver="$(DWS_NO_UPDATE_CHECK=1 "$bin_path" --version)"

  if [[ "$reported_ver" != "dws version ${expected_ver} ("* ]]; then
    die 1 "Version mismatch for existing binary at $bin_path (expected $expected_ver); inspect before replacing."
  fi

  printf '%s\n' "$bin_path"
}

select_platform_asset() {
  local platform_key=""
  platform_key="$(uname -s)/$(uname -m)"

  case "$platform_key" in
    Darwin/arm64)
      RELEASE_ARCHIVE="dws-darwin-arm64.tar.gz"
      RELEASE_SHA256="f517d980bdaf18bfc8b1ae92707419d8ddcbb876b4565bbf7ef235d7db79a0fb"
      ;;
    Darwin/x86_64)
      RELEASE_ARCHIVE="dws-darwin-amd64.tar.gz"
      RELEASE_SHA256="92e49a50147d2295c129962db709ed906b88294d5975b963203eb5f72fd78c75"
      ;;
    Linux/aarch64|Linux/arm64)
      RELEASE_ARCHIVE="dws-linux-arm64.tar.gz"
      RELEASE_SHA256="bdcc2eb51d7c5d29f0dd88a527eab2d54bb3c09f042c721c0adfb5dd641f7556"
      ;;
    Linux/x86_64|Linux/amd64)
      RELEASE_ARCHIVE="dws-linux-amd64.tar.gz"
      RELEASE_SHA256="45be0f60c75a95d1287727ea0bfb8b2257a193106d9b008808813ce2ff167645"
      ;;
    *)
      die 2 "Unsupported host platform ($platform_key); only macOS/Linux on arm64 or x86_64 are supported."
      ;;
  esac
}

check_required_tools() {
  local cmd=""
  for cmd in curl tar install; do
    command -v "$cmd" >/dev/null 2>&1 || die 1 "Required utility missing from PATH: $cmd"
  done

  if command -v sha256sum >/dev/null 2>&1; then
    HASH_BIN=(sha256sum)
  elif command -v shasum >/dev/null 2>&1; then
    HASH_BIN=(shasum -a 256)
  else
    die 1 "Required checksum utility missing: install sha256sum or shasum."
  fi
}

download_and_install_cli() {
  local cli_dir="$1"
  local bin_path="$2"

  select_platform_asset
  check_required_tools

  mkdir -p "$cli_dir"
  chmod 700 "$cli_dir"

  # BotSeat containers may mount /tmp without exec permissions, so unpack inside cli_dir.
  STAGE_DIR="$(mktemp -d "$cli_dir/.dws-stage.XXXXXX")"
  trap cleanup_stage EXIT

  local archive_path="$STAGE_DIR/$RELEASE_ARCHIVE"
  local download_url="$RELEASE_BASE_URL/$PINNED_RELEASE/$RELEASE_ARCHIVE"

  curl -fsSL --proto '=https' --tlsv1.2 \
    --connect-timeout 15 --max-time 180 \
    -o "$archive_path" "$download_url"

  local digest_line=""
  digest_line="$("${HASH_BIN[@]}" "$archive_path")"
  if [[ "${digest_line%% *}" != "$RELEASE_SHA256" ]]; then
    die 1 "SHA-256 verification failed for $RELEASE_ARCHIVE; aborting installation."
  fi

  local member_path=""
  member_path="$(tar -tzf "$archive_path" | awk '/^(\.\/)?dws$/ { print; exit }')"
  if [[ -z "$member_path" ]]; then
    die 1 "Release archive does not contain a dws executable."
  fi

  tar -xzf "$archive_path" -C "$STAGE_DIR" "$member_path"
  install -m 755 "$STAGE_DIR/$member_path" "$bin_path"

  local installed_ver=""
  if ! installed_ver="$(DWS_NO_UPDATE_CHECK=1 "$bin_path" --version)" \
    || [[ "$installed_ver" != "dws version ${PINNED_RELEASE} ("* ]]; then
    die 1 "Installed binary failed version verification; inspect $bin_path."
  fi

  printf '%s\n' "$bin_path"
}

main() {
  local action="${1:---check}"
  if [[ $# -gt 1 ]] || [[ "$action" != "--check" && "$action" != "--install" ]]; then
    die 2 "Usage: bash ensure-dws.sh [--check|--install]"
  fi

  local cli_dir=""
  cli_dir="$(resolve_cli_dir)"
  local bin_path="$cli_dir/dws"

  if [[ -e "$bin_path" || -L "$bin_path" ]]; then
    verify_existing_cli "$cli_dir" "$bin_path"
    exit 0
  fi

  if [[ "$action" == "--check" ]]; then
    # Callers inspect stderr for the exact phrase "Managed DWS CLI is missing".
    die 1 "Managed DWS CLI is missing; invoke ensure-dws.sh --install to download it."
  fi

  download_and_install_cli "$cli_dir" "$bin_path"
}

main "$@"
