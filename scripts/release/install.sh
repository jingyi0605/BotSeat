#!/bin/sh
set -eu

say() {
  printf '%s\n' "$*"
}

fail() {
  say "BotSeat installer: $*" >&2
  exit 1
}

command_exists() {
  command -v "$1" >/dev/null 2>&1
}

cyan=""; green=""; bold=""; reset=""
if [ -t 1 ] && [ "$(printenv TERM 2>/dev/null || printf dumb)" != "dumb" ] && ! printenv NO_COLOR >/dev/null 2>&1; then
  cyan=$(printf '\033[36m'); green=$(printf '\033[32m')
  bold=$(printf '\033[1m'); reset=$(printf '\033[0m')
fi

step() {
  printf '  %b%s%b %s\n' "$3" "$1" "$reset" "$2"
}

diamond=$(printf '\342\227\207')
checkmark=$(printf '\342\234\223')
ellipsis=$(printf '\342\200\246')
middot=$(printf '\302\267')

os_name=$(uname -s 2>/dev/null || printf unknown)
arch_name=$(uname -m 2>/dev/null || printf unknown)

case "$os_name" in
  Darwin) platform="macOS"; binary_os="darwin" ;;
  Linux) platform="Linux"; binary_os="linux" ;;
  *) fail "unsupported system: $os_name. Visit https://github.com/jingyi0605/BotSeat/releases/latest for other platforms." ;;
esac

case "$binary_os:$arch_name" in
  darwin:arm64|darwin:aarch64) architecture="arm64" ;;
  darwin:x86_64|darwin:amd64) architecture="x86_64" ;;
  linux:x86_64|linux:amd64) architecture="x86_64" ;;
  linux:arm64|linux:aarch64) architecture="aarch64" ;;
  *) fail "unsupported architecture: $arch_name on $platform." ;;
esac

printf '\n  %bBOTSEAT%b / install\n' "$bold$cyan" "$reset"
say "  $platform $middot $architecture"
say ""

command_exists curl || fail "curl is required to download the BotSeat CLI."

repository=$(printenv BOTSEAT_REPOSITORY 2>/dev/null || printf jingyi0605/BotSeat)
cli_version=$(printenv BOTSEAT_VERSION 2>/dev/null || printf latest)
update_channel=$(printenv BOTSEAT_UPDATE_CHANNEL 2>/dev/null || printf stable)
release_base_override=$(printenv BOTSEAT_RELEASE_BASE_URL 2>/dev/null || true)

if [ -n "$release_base_override" ]; then
  release_base="${release_base_override%/}"
  if [ "$cli_version" = "latest" ]; then
    release_tag="custom"
  else
    case "$cli_version" in
      v*) release_tag="$cli_version" ;;
      *) release_tag="v$cli_version" ;;
    esac
  fi
else
  if [ "$cli_version" = "latest" ]; then
    if [ "$update_channel" = "beta" ]; then
      release_json=$(curl -fsSL --connect-timeout 15 --speed-limit 1 --speed-time 20 \
        "https://api.github.com/repos/$repository/releases?per_page=20") ||
        fail "could not look up beta BotSeat releases on GitHub. Check your internet connection or set BOTSEAT_VERSION."
      if command_exists python3; then
        release_tag=$(printf '%s' "$release_json" | python3 -c '
import json, re, sys
for r in json.load(sys.stdin):
    tag = r.get("tag_name") or ""
    if not r.get("draft") and re.match(r"^v[0-9]+\.[0-9]+\.[0-9]+", tag):
        print(tag)
        break
' 2>/dev/null || true)
      elif command_exists jq; then
        release_tag=$(printf '%s' "$release_json" | jq -r '[.[] | select(.draft != true and (.tag_name | test("^v[0-9]+\\.[0-9]+\\.[0-9]+")))][0].tag_name // empty' 2>/dev/null || true)
      elif command_exists node; then
        release_tag=$(printf '%s' "$release_json" | node -e '
const fs = require("node:fs");
const list = JSON.parse(fs.readFileSync(0, "utf8"));
const hit = list.find((r) => !r.draft && /^v\d+\.\d+\.\d+/.test(r.tag_name || ""));
if (hit) console.log(hit.tag_name);
' 2>/dev/null || true)
      else
        release_tag=$(printf '%s' "$release_json" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"v[0-9]+\.[0-9]+\.[0-9]+[^"]*"' | head -n 1 | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
      fi
      [ -n "$release_tag" ] || fail "no beta BotSeat release (vX.Y.Z*) was found on GitHub."
    else
      release_json=$(curl -fsSL --connect-timeout 15 --speed-limit 1 --speed-time 20 \
        "https://api.github.com/repos/$repository/releases/latest") ||
        fail "could not look up the latest stable BotSeat release on GitHub. Set BOTSEAT_UPDATE_CHANNEL=beta or BOTSEAT_VERSION=v0.1.0-beta.2 to install a beta release."
      release_tag=$(printf '%s' "$release_json" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"v[0-9]+\.[0-9]+\.[0-9]+[^"]*"' | head -n 1 | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
      [ -n "$release_tag" ] || fail "the latest GitHub release did not include a valid vX.Y.Z tag."
    fi
  else
    case "$cli_version" in
      v*) release_tag="$cli_version" ;;
      *) release_tag="v$cli_version" ;;
    esac
  fi
  release_base="https://github.com/$repository/releases/download/$release_tag"
fi

asset_name="botseat-$binary_os-$architecture"
temporary_directory=$(mktemp -d 2>/dev/null || mktemp -d -t botseat)
binary_path="$temporary_directory/$asset_name"
checksums_path="$temporary_directory/SHA256SUMS"

cleanup() {
  rm -rf "$temporary_directory"
}
trap cleanup EXIT HUP INT TERM

step "$diamond" "Downloading CLI $release_tag$ellipsis" "$cyan"
curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1 --speed-time 20 \
  "$release_base/$asset_name" -o "$binary_path" ||
  fail "could not download $asset_name from $release_base."
curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1 --speed-time 20 \
  "$release_base/SHA256SUMS" -o "$checksums_path" ||
  fail "could not download SHA256SUMS from $release_base."

expected_checksum=$(awk -v name="$asset_name" '
  {
    f = $2
    sub(/^\*/, "", f)
    sub(/^\.\//, "", f)
    if (f == name || f ~ ("/" name "$")) {
      print tolower($1)
      exit
    }
  }
' "$checksums_path")
[ -n "$expected_checksum" ] || fail "SHA256SUMS does not contain $asset_name."

if command_exists sha256sum; then
  actual_checksum=$(sha256sum "$binary_path" | awk '{print tolower($1)}')
elif command_exists shasum; then
  actual_checksum=$(shasum -a 256 "$binary_path" | awk '{print tolower($1)}')
else
  fail "sha256sum or shasum is required to verify the download."
fi

[ "$actual_checksum" = "$expected_checksum" ] || fail "the BotSeat CLI checksum did not match."
step "$checkmark" "Download verified" "$green"
chmod +x "$binary_path"

user_home=$(printenv HOME 2>/dev/null || true)
bin_directory=$(printenv BOTSEAT_BIN_DIR 2>/dev/null || true)
if [ -z "$bin_directory" ]; then
  [ -n "$user_home" ] || fail "HOME is not set. Set BOTSEAT_BIN_DIR to choose where to install the CLI."
  bin_directory="$user_home/.local/bin"
fi
mkdir -p "$bin_directory"
installed_binary="$bin_directory/botseat"
if command_exists install; then
  install -m 0755 "$binary_path" "$installed_binary"
else
  cp "$binary_path" "$installed_binary"
  chmod +x "$installed_binary"
fi

step "$checkmark" "CLI installed" "$green"
say "    $installed_binary"

path_marker="# Added by the BotSeat installer"
shell_quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}
tilde_path() {
  awk -v home="$user_home" -v path="$1" 'BEGIN { if (home != "" && index(path, home "/") == 1) print "~" substr(path, length(home) + 1); else print path }'
}
add_path_line() {
  profile=$1; line=$2
  if [ -f "$profile" ] && grep -qxF "$line" "$profile" 2>/dev/null; then
    return 0
  fi
  mkdir -p "$(dirname "$profile")" 2>/dev/null || return 1
  { [ ! -s "$profile" ] || printf '\n'; printf '%s\n%s\n' "$path_marker" "$line"; } >>"$profile" 2>/dev/null || return 1
  tilde_path "$profile"
}
setting() {
  value=$(printenv "$1" 2>/dev/null || true)
  if [ -n "$value" ]; then printf '%s' "$value"; else printf '%s' "$2"; fi
}
add_to_path() {
  [ -n "$user_home" ] || return 1
  shell_name=$(basename "$(setting SHELL sh)")
  export_line="export PATH=$(shell_quote "$bin_directory"):\"\$PATH\""
  case "$shell_name" in
    zsh)
      zsh_directory=$(setting ZDOTDIR "$user_home")
      changed=$(add_path_line "$zsh_directory/.zshrc" "$export_line") || return 1 ;;
    bash)
      changed=$(add_path_line "$user_home/.bashrc" "$export_line") || return 1
      if [ "$binary_os" = "darwin" ]; then
        login_profile="$user_home/.bash_profile"
        for candidate in "$user_home/.bash_profile" "$user_home/.bash_login" "$user_home/.profile"; do
          if [ -f "$candidate" ]; then login_profile=$candidate; break; fi
        done
        login_changed=$(add_path_line "$login_profile" "$export_line") || return 1
        if [ -n "$changed" ] && [ -n "$login_changed" ]; then changed="$changed and $login_changed"
        else changed="$changed$login_changed"; fi
      fi ;;
    fish)
      fish_directory=$(setting XDG_CONFIG_HOME "$user_home/.config")
      changed=$(add_path_line "$fish_directory/fish/conf.d/botseat.fish" "fish_add_path -g $(shell_quote "$bin_directory")") || return 1 ;;
    *)
      changed=$(add_path_line "$user_home/.profile" "$export_line") || return 1 ;;
  esac
  if [ -n "$changed" ]; then
    say "  Added $(tilde_path "$bin_directory") to your PATH in $changed. Open a new terminal to use botseat."
  else
    say "  Open a new terminal to use botseat."
  fi
}

case ":$PATH:" in
  *":$bin_directory:"*) ;;
  *)
    if [ "$(printenv BOTSEAT_NO_MODIFY_PATH 2>/dev/null || true)" = "1" ] || ! add_to_path; then
      say "  Add $bin_directory to PATH to run botseat from new terminals."
    fi ;;
esac

if [ "$(printenv BOTSEAT_SKIP_INSTALL 2>/dev/null || true)" = "1" ]; then
  exit 0
fi

printf '\n  %bSERVER SETUP%b\n\n' "$bold$cyan" "$reset"
if ( : </dev/tty ) 2>/dev/null; then
  "$installed_binary" install "$@" </dev/tty
  exit $?
fi

"$installed_binary" install "$@" </dev/null
