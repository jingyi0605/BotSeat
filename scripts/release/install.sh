#!/bin/sh
set -eu

log() {
  printf '%s\n' "$*"
}

die() {
  printf 'BotSeat installer error: %s\n' "$*" >&2
  exit 1
}

has_cmd() {
  command -v "$1" >/dev/null 2>&1
}

env_or() {
  _var_name=$1
  _fallback=$2
  eval "_resolved=\${$_var_name:-}"
  if [ -n "$_resolved" ]; then
    printf '%s' "$_resolved"
  else
    printf '%s' "$_fallback"
  fi
}

c_accent=""
c_ok=""
c_bold=""
c_reset=""
init_colors() {
  [ -t 1 ] || return 0
  [ "${TERM:-dumb}" != "dumb" ] || return 0
  [ "${NO_COLOR+set}" != "set" ] || return 0
  c_accent=$(printf '\033[36m')
  c_ok=$(printf '\033[32m')
  c_bold=$(printf '\033[1m')
  c_reset=$(printf '\033[0m')
}
init_colors

status_line() {
  printf '  %b%s%b %s\n' "$3" "$1" "$c_reset" "$2"
}

sym_pending=$(printf '\342\227\207')
sym_done=$(printf '\342\234\223')
sym_dots=$(printf '\342\200\246')
sym_sep=$(printf '\302\267')

host_kernel=$(uname -s 2>/dev/null || printf unknown)
host_arch=$(uname -m 2>/dev/null || printf unknown)

case "$host_kernel" in
  Darwin) os_label="macOS"; os_slug="darwin" ;;
  Linux) os_label="Linux"; os_slug="linux" ;;
  *) die "unsupported operating system '$host_kernel'. See https://github.com/jingyi0605/BotSeat/releases/latest for available builds." ;;
esac

case "$os_slug:$host_arch" in
  darwin:arm64|darwin:aarch64) arch_slug="arm64" ;;
  darwin:x86_64|darwin:amd64) arch_slug="x86_64" ;;
  linux:x86_64|linux:amd64) arch_slug="x86_64" ;;
  linux:arm64|linux:aarch64) arch_slug="aarch64" ;;
  *) die "unsupported CPU architecture '$host_arch' on $os_label." ;;
esac

printf '\n  %bBOTSEAT%b / install\n' "$c_bold$c_accent" "$c_reset"
log "  $os_label $sym_sep $arch_slug"
log ""

if ! has_cmd curl; then
  die "missing dependency: install curl to fetch the BotSeat CLI."
fi

repo_slug=$(env_or BOTSEAT_REPOSITORY "jingyi0605/BotSeat")
requested_version=$(env_or BOTSEAT_VERSION "latest")
release_channel=$(env_or BOTSEAT_UPDATE_CHANNEL "stable")
custom_base_url=${BOTSEAT_RELEASE_BASE_URL:-}

normalize_tag() {
  case "$1" in
    v*) printf '%s' "$1" ;;
    *) printf 'v%s' "$1" ;;
  esac
}

if [ -n "$custom_base_url" ]; then
  download_root="${custom_base_url%/}"
  if [ "$requested_version" = "latest" ]; then
    target_tag="custom"
  else
    target_tag=$(normalize_tag "$requested_version")
  fi
else
  if [ "$requested_version" = "latest" ]; then
    if [ "$release_channel" = "beta" ]; then
      releases_payload=$(curl -fsSL --connect-timeout 15 --speed-limit 1 --speed-time 20 \
        "https://api.github.com/repos/$repo_slug/releases?per_page=20") ||
        die "failed to query GitHub for beta BotSeat releases. Verify connectivity or pass BOTSEAT_VERSION."
      if has_cmd python3; then
        target_tag=$(printf '%s' "$releases_payload" | python3 -c '
import json, re, sys
for entry in json.load(sys.stdin):
    name = entry.get("tag_name") or ""
    if not entry.get("draft") and re.match(r"^v[0-9]+\.[0-9]+\.[0-9]+", name):
        print(name)
        break
' 2>/dev/null || true)
      elif has_cmd jq; then
        target_tag=$(printf '%s' "$releases_payload" | jq -r '[.[] | select(.draft != true and (.tag_name | test("^v[0-9]+\\.[0-9]+\\.[0-9]+")))][0].tag_name // empty' 2>/dev/null || true)
      elif has_cmd node; then
        target_tag=$(printf '%s' "$releases_payload" | node -e '
const fs = require("node:fs");
const items = JSON.parse(fs.readFileSync(0, "utf8"));
const match = items.find((item) => !item.draft && /^v\d+\.\d+\.\d+/.test(item.tag_name || ""));
if (match) console.log(match.tag_name);
' 2>/dev/null || true)
      else
        target_tag=$(printf '%s' "$releases_payload" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"v[0-9]+\.[0-9]+\.[0-9]+[^"]*"' | head -n 1 | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
      fi
      [ -n "$target_tag" ] || die "no published beta release tag (vX.Y.Z*) was returned by GitHub."
    else
      latest_payload=$(curl -fsSL --connect-timeout 15 --speed-limit 1 --speed-time 20 \
        "https://api.github.com/repos/$repo_slug/releases/latest") ||
        die "failed to fetch the latest stable BotSeat release from GitHub. Use BOTSEAT_UPDATE_CHANNEL=beta or set BOTSEAT_VERSION explicitly for prereleases."
      target_tag=$(printf '%s' "$latest_payload" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"v[0-9]+\.[0-9]+\.[0-9]+[^"]*"' | head -n 1 | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
      [ -n "$target_tag" ] || die "GitHub latest release metadata lacked a valid vX.Y.Z tag."
    fi
  else
    target_tag=$(normalize_tag "$requested_version")
  fi
  download_root="https://github.com/${repo_slug}/releases/download/${target_tag}"
fi

binary_asset="botseat-${os_slug}-${arch_slug}"
staging_dir=$(mktemp -d 2>/dev/null || mktemp -d -t botseat)
staged_bin="$staging_dir/$binary_asset"
staged_sums="$staging_dir/SHA256SUMS"

remove_staging() {
  rm -rf "$staging_dir"
}
trap remove_staging EXIT HUP INT TERM

status_line "$sym_pending" "Downloading CLI $target_tag$sym_dots" "$c_accent"
curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1 --speed-time 20 \
  "$download_root/$binary_asset" -o "$staged_bin" ||
  die "failed downloading $binary_asset from $download_root."
curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1 --speed-time 20 \
  "$download_root/SHA256SUMS" -o "$staged_sums" ||
  die "failed downloading SHA256SUMS from $download_root."

manifest_hash=$(awk -v target="$binary_asset" '
  {
    path = $2
    sub(/^\*/, "", path)
    sub(/^\.\//, "", path)
    if (path == target || path ~ ("/" target "$")) {
      print tolower($1)
      exit
    }
  }
' "$staged_sums")
if [ -z "$manifest_hash" ]; then
  die "missing digest entry for $binary_asset in SHA256SUMS."
fi

if has_cmd sha256sum; then
  computed_hash=$(sha256sum "$staged_bin" | awk '{print tolower($1)}')
elif has_cmd shasum; then
  computed_hash=$(shasum -a 256 "$staged_bin" | awk '{print tolower($1)}')
else
  die "cannot verify download integrity: neither sha256sum nor shasum is installed."
fi

if [ "$computed_hash" != "$manifest_hash" ]; then
  die "SHA-256 verification failed: checksum did not match expected digest for $binary_asset."
fi
status_line "$sym_done" "Download verified" "$c_ok"
chmod +x "$staged_bin"

home_dir=${HOME:-}
install_dir=${BOTSEAT_BIN_DIR:-}
if [ -z "$install_dir" ]; then
  if [ -z "$home_dir" ]; then
    die "cannot determine install location because HOME is unset; provide BOTSEAT_BIN_DIR."
  fi
  install_dir="$home_dir/.local/bin"
fi
mkdir -p "$install_dir"
target_bin="$install_dir/botseat"
if has_cmd install; then
  install -m 0755 "$staged_bin" "$target_bin"
else
  cp "$staged_bin" "$target_bin"
  chmod +x "$target_bin"
fi

status_line "$sym_done" "CLI installed" "$c_ok"
log "    $target_bin"

comment_banner="# Added by the BotSeat installer"

quote_posix() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

shorten_home() {
  awk -v h="$home_dir" -v p="$1" 'BEGIN {
    if (h != "" && index(p, h "/") == 1) {
      print "~" substr(p, length(h) + 1)
    } else {
      print p
    }
  }'
}

append_profile_entry() {
  _rc_file=$1
  _entry=$2
  if [ -f "$_rc_file" ]; then
    if grep -qxF "$_entry" "$_rc_file" 2>/dev/null; then
      return 0
    fi
  fi
  mkdir -p "$(dirname "$_rc_file")" 2>/dev/null || return 1
  if [ -s "$_rc_file" ]; then
    printf '\n%s\n%s\n' "$comment_banner" "$_entry" >>"$_rc_file" 2>/dev/null || return 1
  else
    printf '%s\n%s\n' "$comment_banner" "$_entry" >>"$_rc_file" 2>/dev/null || return 1
  fi
  shorten_home "$_rc_file"
}

resolve_bash_login_rc() {
  for _rc in "$home_dir/.bash_profile" "$home_dir/.bash_login" "$home_dir/.profile"; do
    if [ -f "$_rc" ]; then
      printf '%s' "$_rc"
      return 0
    fi
  done
  printf '%s' "$home_dir/.bash_profile"
}

configure_shell_path() {
  [ -n "$home_dir" ] || return 1
  active_shell=$(basename "$(env_or SHELL sh)")
  path_stmt="export PATH=$(quote_posix "$install_dir"):\"\$PATH\""
  updated_files=""

  case "$active_shell" in
    zsh)
      zdot=$(env_or ZDOTDIR "$home_dir")
      updated_files=$(append_profile_entry "$zdot/.zshrc" "$path_stmt") || return 1
      ;;
    bash)
      primary_rc=$(append_profile_entry "$home_dir/.bashrc" "$path_stmt") || return 1
      updated_files="$primary_rc"
      if [ "$os_slug" = "darwin" ]; then
        mac_login_rc=$(resolve_bash_login_rc)
        extra_rc=$(append_profile_entry "$mac_login_rc" "$path_stmt") || return 1
        if [ -n "$updated_files" ] && [ -n "$extra_rc" ]; then
          updated_files="$updated_files, $extra_rc"
        elif [ -n "$extra_rc" ]; then
          updated_files="$extra_rc"
        fi
      fi
      ;;
    fish)
      xdg_cfg=$(env_or XDG_CONFIG_HOME "$home_dir/.config")
      fish_stmt="fish_add_path -g $(quote_posix "$install_dir")"
      updated_files=$(append_profile_entry "$xdg_cfg/fish/conf.d/botseat.fish" "$fish_stmt") || return 1
      ;;
    *)
      updated_files=$(append_profile_entry "$home_dir/.profile" "$path_stmt") || return 1
      ;;
  esac

  if [ -n "$updated_files" ]; then
    log "  Updated PATH with $(shorten_home "$install_dir") in $updated_files; restart your shell to run botseat."
  else
    log "  Restart your shell to run botseat."
  fi
}

path_contains_dir() {
  case ":$PATH:" in
    *":$1:"*) return 0 ;;
    *) return 1 ;;
  esac
}

if ! path_contains_dir "$install_dir"; then
  if [ "${BOTSEAT_NO_MODIFY_PATH:-}" = "1" ] || ! configure_shell_path; then
    log "  Add $install_dir to PATH to invoke botseat from future shell sessions."
  fi
fi

if [ "${BOTSEAT_SKIP_INSTALL:-}" = "1" ]; then
  exit 0
fi

printf '\n  %bSERVER SETUP%b\n\n' "$c_bold$c_accent" "$c_reset"
if ( : </dev/tty ) 2>/dev/null; then
  "$target_bin" install "$@" </dev/tty
  exit $?
fi

"$target_bin" install "$@" </dev/null
