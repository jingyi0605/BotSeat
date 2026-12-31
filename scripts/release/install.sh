#!/bin/sh
set -eu

# Scratch directory for the download and the installer transcript; removed on exit.
staging_dir=$(mktemp -d 2>/dev/null || mktemp -d -t botseat)
installer_log="$staging_dir/installer.log"
: >"$installer_log"
remove_staging() {
  rm -rf "$staging_dir"
}
trap remove_staging EXIT HUP INT TERM

# Append a timestamped line to the installer transcript (handed to `botseat install`,
# which copies it into <install dir>/logs/install-*.log).
tlog() {
  printf '[%s] %s\n' "$(date -u '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null || printf unknown)" "$*" >>"$installer_log" 2>/dev/null || true
}

log() {
  printf '%s\n' "$*"
  tlog "$*"
}

die() {
  tlog "ERROR: $*"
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
c_warn=""
c_bold=""
c_reset=""
init_colors() {
  [ -t 1 ] || return 0
  [ "${TERM:-dumb}" != "dumb" ] || return 0
  [ "${NO_COLOR+set}" != "set" ] || return 0
  c_accent=$(printf '\033[36m')
  c_ok=$(printf '\033[32m')
  c_warn=$(printf '\033[33m')
  c_bold=$(printf '\033[1m')
  c_reset=$(printf '\033[0m')
}
init_colors

status_line() {
  printf '  %b%s%b %s\n' "$3" "$1" "$c_reset" "$2"
  tlog "$1 $2"
}

sym_pending=$(printf '\342\227\207')
sym_done=$(printf '\342\234\223')
sym_dots=$(printf '\342\200\246')
sym_sep=$(printf '\302\267')
sym_warn="!"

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

has_language_arg() {
  for _arg in "$@"; do
    case "$_arg" in
      --language|--language=*) return 0 ;;
    esac
  done
  return 1
}

if [ -z "${BOTSEAT_LANGUAGE:-}" ] && ! has_language_arg "$@" && [ "${BOTSEAT_SKIP_INSTALL:-}" != "1" ] && [ -t 1 ] && ( : </dev/tty ) 2>/dev/null; then
  log "Select language / 选择语言:"
  log "  1) English (default)"
  log "  2) 简体中文"
  printf 'Choice / 请选择 [1]: '
  if IFS= read -r _lang_choice </dev/tty; then
    case "$(printf '%s' "$_lang_choice" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')" in
      2|zh|zh-cn|zh_cn|cn|chinese) BOTSEAT_LANGUAGE="zh-CN" ;;
      *) BOTSEAT_LANGUAGE="en" ;;
    esac
  else
    BOTSEAT_LANGUAGE="en"
  fi
  export BOTSEAT_LANGUAGE
  log ""
fi

is_zh() {
  case "$(printf '%s' "${BOTSEAT_LANGUAGE:-en}" | tr '[:upper:]' '[:lower:]')" in
    zh|zh-*|zh_*) return 0 ;;
    *) return 1 ;;
  esac
}

msg() {
  if is_zh; then
    printf '%s' "$2"
  else
    printf '%s' "$1"
  fi
}

if ! has_cmd curl; then
  die "$(msg "missing dependency: install curl to fetch the BotSeat CLI." "缺少依赖：请先安装 curl 以便下载 BotSeat CLI。")"
fi

repo_slug=$(env_or BOTSEAT_REPOSITORY "jingyi0605/BotSeat")
requested_version=$(env_or BOTSEAT_VERSION "latest")
channel_explicit=${BOTSEAT_UPDATE_CHANNEL:+1}
release_channel=$(env_or BOTSEAT_UPDATE_CHANNEL "stable")
custom_base_url=${BOTSEAT_RELEASE_BASE_URL:-}
github_base=$(env_or BOTSEAT_GITHUB_BASE_URL "https://github.com")
github_base=${github_base%/}
github_api_base=$(env_or BOTSEAT_GITHUB_API_BASE_URL "https://api.github.com")
github_api_base=${github_api_base%/}
# Stamped with the release tag (e.g. v1.2.3) by the release workflow. An unstamped copy
# (straight from the repository) keeps the placeholder and resolves the version online.
bundled_release_tag="@BOTSEAT_RELEASE_TAG@"
case "$bundled_release_tag" in
  v[0-9]*) ;;
  *) bundled_release_tag="" ;;
esac

tlog "installer: os=$os_slug arch=$arch_slug repo=$repo_slug requested_version=$requested_version channel=$release_channel channel_explicit=${channel_explicit:-0} bundled_tag=${bundled_release_tag:-none} custom_base=${custom_base_url:-none}"

normalize_tag() {
  case "$1" in
    v*) printf '%s' "$1" ;;
    *) printf 'v%s' "$1" ;;
  esac
}

# Read vX.Y.Z[-pre][+build] tags (one per line) on stdin and print the highest by SemVer
# precedence. GitHub lists releases in an order that is not SemVer-aware (e.g. v0.1.0-beta.9
# before v0.1.0-beta.10), so never trust the first entry of a listing.
pick_newest_tag() {
  awk '
    function cmp_pre(a, b,    na, nb, pa, pb, i, an, bn) {
      if (a == b) return 0
      if (a == "") return 1
      if (b == "") return -1
      na = split(a, pa, "."); nb = split(b, pb, ".")
      for (i = 1; i <= na && i <= nb; i++) {
        if (pa[i] == pb[i]) continue
        an = (pa[i] ~ /^[0-9]+$/); bn = (pb[i] ~ /^[0-9]+$/)
        if (an && bn) return (pa[i] + 0 > pb[i] + 0) ? 1 : -1
        if (an) return -1
        if (bn) return 1
        return (pa[i] > pb[i]) ? 1 : -1
      }
      return (na > nb) ? 1 : (na < nb ? -1 : 0)
    }
    function cmp_tag(a, b,    va, vb, ca, cb, i) {
      split(a, va, "-"); split(b, vb, "-")
      split(substr(va[1], 2), ca, "."); split(substr(vb[1], 2), cb, ".")
      for (i = 1; i <= 3; i++) if (ca[i] + 0 != cb[i] + 0) return (ca[i] + 0 > cb[i] + 0) ? 1 : -1
      return cmp_pre(pre_of(a), pre_of(b))
    }
    function pre_of(t,    p) {
      sub(/\+.*/, "", t)
      p = index(t, "-")
      return p ? substr(t, p + 1) : ""
    }
    /^v[0-9]+\.[0-9]+\.[0-9]+/ {
      if (best == "" || cmp_tag($0, best) > 0) best = $0
    }
    END { if (best != "") print best }
  '
}

# Print the newest published vX.Y.Z* tag (including prereleases); print nothing if none is found.
lookup_beta_tag() {
  # Prefer releases.atom on github.com to avoid anonymous api.github.com 60 req/hr 403 rate limits.
  _atom=$(curl -fsSL --connect-timeout 15 --speed-limit 1 --speed-time 20 \
    "$github_base/$repo_slug/releases.atom" 2>/dev/null || true)
  _tag=$(printf '%s' "$_atom" | grep -oE '/releases/tag/v[0-9]+\.[0-9]+\.[0-9]+[^"<]*' | sed 's#^/releases/tag/##' | pick_newest_tag || true)
  if [ -n "$_tag" ]; then
    tlog "beta lookup: releases.atom -> $_tag"
    printf '%s' "$_tag"
    return 0
  fi
  tlog "beta lookup: releases.atom returned no tag, trying api.github.com"
  _payload=$(curl -fsSL --connect-timeout 15 --speed-limit 1 --speed-time 20 \
    "$github_api_base/repos/$repo_slug/releases?per_page=20" 2>/dev/null || true)
  [ -n "$_payload" ] || { tlog "beta lookup: api.github.com request failed"; return 0; }
  # Each branch prints every published (non-draft) vX.Y.Z* tag; pick_newest_tag chooses.
  if has_cmd python3; then
    _tags=$(printf '%s' "$_payload" | python3 -c '
import json, re, sys
for entry in json.load(sys.stdin):
    name = entry.get("tag_name") or ""
    if not entry.get("draft") and re.match(r"^v[0-9]+\.[0-9]+\.[0-9]+", name):
        print(name)
' 2>/dev/null || true)
  elif has_cmd jq; then
    _tags=$(printf '%s' "$_payload" | jq -r '.[] | select(.draft != true and (.tag_name | test("^v[0-9]+\\.[0-9]+\\.[0-9]+"))) | .tag_name' 2>/dev/null || true)
  elif has_cmd node; then
    _tags=$(printf '%s' "$_payload" | node -e '
const fs = require("node:fs");
const items = JSON.parse(fs.readFileSync(0, "utf8"));
for (const item of items) {
  if (!item.draft && /^v\d+\.\d+\.\d+/.test(item.tag_name || "")) console.log(item.tag_name);
}
' 2>/dev/null || true)
  else
    # Without a JSON parser drafts cannot be told apart; anonymous API listings omit drafts anyway.
    _tags=$(printf '%s' "$_payload" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"v[0-9]+\.[0-9]+\.[0-9]+[^"]*"' | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' || true)
  fi
  _tag=$(printf '%s\n' "$_tags" | pick_newest_tag || true)
  tlog "beta lookup: api.github.com -> ${_tag:-none}"
  printf '%s' "$_tag"
}

# Print the latest stable tag; print nothing when no stable release exists or the lookup fails.
lookup_stable_tag() {
  # Prefer github.com/releases/latest redirect to avoid anonymous api.github.com 403 rate limits.
  _latest_url=$(curl -fsSLI -o /dev/null -w '%{url_effective}' --connect-timeout 15 \
    "$github_base/$repo_slug/releases/latest" 2>/dev/null || true)
  tlog "stable lookup: releases/latest -> ${_latest_url:-request failed}"
  case "$_latest_url" in
    */releases/tag/v[0-9]*)
      printf '%s' "${_latest_url##*/releases/tag/}"
      return 0
      ;;
    */releases|*/releases/)
      # GitHub redirects /releases/latest to /releases when there is no stable release.
      return 0
      ;;
  esac
  _payload=$(curl -fsSL --connect-timeout 15 --speed-limit 1 --speed-time 20 \
    "$github_api_base/repos/$repo_slug/releases/latest" 2>/dev/null || true)
  _tag=$(printf '%s' "$_payload" | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"v[0-9]+\.[0-9]+\.[0-9]+[^"]*"' | head -n 1 | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' || true)
  tlog "stable lookup: api.github.com -> ${_tag:-none}"
  printf '%s' "$_tag"
}

version_source=""
if [ "$requested_version" != "latest" ]; then
  target_tag=$(normalize_tag "$requested_version")
  version_source=$(msg "set by BOTSEAT_VERSION" "由 BOTSEAT_VERSION 指定")
elif [ -n "$bundled_release_tag" ] && [ -z "$channel_explicit" ] && [ -z "$custom_base_url" ]; then
  target_tag=$bundled_release_tag
  version_source=$(msg "the release this installer was downloaded from" "与本安装脚本所属发布一致")
elif [ -n "$custom_base_url" ]; then
  target_tag="custom"
  version_source=$(msg "custom release URL" "自定义发布地址")
elif [ "$release_channel" = "beta" ]; then
  target_tag=$(lookup_beta_tag)
  [ -n "$target_tag" ] || die "$(msg "could not find a published BotSeat release on GitHub. Check connectivity to github.com or set BOTSEAT_VERSION=vX.Y.Z." "未能在 GitHub 上找到已发布的 BotSeat 版本，请检查与 github.com 的网络连接，或显式设置 BOTSEAT_VERSION=vX.Y.Z。")"
  version_source=$(msg "latest beta" "最新 beta 版")
else
  target_tag=$(lookup_stable_tag)
  if [ -n "$target_tag" ]; then
    version_source=$(msg "latest stable" "最新正式版")
  else
    status_line "$sym_warn" "$(msg "No stable release found; falling back to the latest beta." "未找到正式版（stable），自动改用最新 beta 版。")" "$c_warn"
    target_tag=$(lookup_beta_tag)
    [ -n "$target_tag" ] || die "$(msg "could not find a published BotSeat release on GitHub. Check connectivity to github.com or set BOTSEAT_VERSION=vX.Y.Z." "未能在 GitHub 上找到已发布的 BotSeat 版本，请检查与 github.com 的网络连接，或显式设置 BOTSEAT_VERSION=vX.Y.Z。")"
    version_source=$(msg "latest beta (no stable release yet)" "最新 beta 版（暂无正式版）")
  fi
fi

if [ -n "$custom_base_url" ]; then
  download_root="${custom_base_url%/}"
else
  download_root="${github_base}/${repo_slug}/releases/download/${target_tag}"
fi
status_line "$sym_done" "$(msg "Version $target_tag ($version_source)" "安装版本 ${target_tag}（${version_source}）")" "$c_ok"
tlog "download root: $download_root"

binary_asset="botseat-${os_slug}-${arch_slug}"
staged_bin="$staging_dir/$binary_asset"
staged_sums="$staging_dir/SHA256SUMS"

status_line "$sym_pending" "$(msg "Downloading CLI $target_tag$sym_dots" "正在下载 CLI $target_tag$sym_dots")" "$c_accent"
curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1 --speed-time 20 \
  "$download_root/$binary_asset" -o "$staged_bin" ||
  die "$(msg "failed downloading $binary_asset from $download_root. Check that this release has a build for $os_label $arch_slug and that github.com is reachable." "从 $download_root 下载 $binary_asset 失败。请确认该版本提供 $os_label $arch_slug 构建，且可以访问 github.com。")"
curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1 --speed-time 20 \
  "$download_root/SHA256SUMS" -o "$staged_sums" ||
  die "$(msg "failed downloading SHA256SUMS from $download_root." "从 $download_root 下载 SHA256SUMS 失败。")"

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
  die "$(msg "missing digest entry for $binary_asset in SHA256SUMS." "SHA256SUMS 中缺少 $binary_asset 的摘要。")"
fi

if has_cmd sha256sum; then
  computed_hash=$(sha256sum "$staged_bin" | awk '{print tolower($1)}')
elif has_cmd shasum; then
  computed_hash=$(shasum -a 256 "$staged_bin" | awk '{print tolower($1)}')
else
  die "$(msg "cannot verify download integrity: neither sha256sum nor shasum is installed." "无法校验下载完整性：系统中没有 sha256sum 或 shasum。")"
fi

if [ "$computed_hash" != "$manifest_hash" ]; then
  die "$(msg "SHA-256 verification failed: checksum did not match expected digest for $binary_asset." "SHA-256 校验失败：$binary_asset 与预期摘要不一致，文件可能已损坏或被篡改。")"
fi
status_line "$sym_done" "$(msg "Download verified" "下载校验通过")" "$c_ok"
tlog "sha256 $binary_asset = $computed_hash"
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

status_line "$sym_done" "$(msg "CLI installed" "CLI 已安装")" "$c_ok"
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
    log "  $(msg "Updated PATH with $(shorten_home "$install_dir") in $updated_files; restart your shell to run botseat." "已将 $(shorten_home "$install_dir") 写入 $updated_files 的 PATH；重新打开终端后即可运行 botseat。")"
  else
    log "  $(msg "Restart your shell to run botseat." "请重新打开终端后运行 botseat。")"
  fi
}

path_contains_dir() {
  case ":$PATH:" in
    *":$1:"*) return 0 ;;
    *) return 1 ;;
  esac
}

path_was_ready=1
if ! path_contains_dir "$install_dir"; then
  path_was_ready=0
  if [ "${BOTSEAT_NO_MODIFY_PATH:-}" = "1" ] || ! configure_shell_path; then
    log "  $(msg "Add $install_dir to PATH to invoke botseat from future shell sessions." "请将 $install_dir 添加到 PATH 以便后续直接运行 botseat。")"
  fi
fi

# Remind the user how to run `botseat` in the current shell, which cannot inherit rc-file edits.
print_path_hint() {
  [ "$path_was_ready" = "0" ] || return 0
  log ""
  log "  $(msg "To use botseat in this terminal right away, run:" "如需在当前终端立即使用 botseat，请执行：")"
  log "    export PATH=\"$install_dir:\$PATH\""
  log "  $(msg "New terminals pick it up automatically. You can also call $target_bin directly." "新打开的终端会自动生效；也可直接使用完整路径 ${target_bin}。")"
}

if [ "${BOTSEAT_SKIP_INSTALL:-}" = "1" ]; then
  tlog "BOTSEAT_SKIP_INSTALL=1: CLI installed, server setup skipped"
  print_path_hint
  exit 0
fi

printf '\n  %b%s%b\n\n' "$c_bold$c_accent" "$(msg "SERVER SETUP" "服务配置")" "$c_reset"
tlog "handing off to: $target_bin install $*"
BOTSEAT_INSTALLER_LOG="$installer_log"
export BOTSEAT_INSTALLER_LOG
set +e
if ( : </dev/tty ) 2>/dev/null; then
  "$target_bin" install "$@" </dev/tty
else
  "$target_bin" install "$@" </dev/null
fi
cli_status=$?
set -e

if [ "$cli_status" -ne 0 ]; then
  printf '\n  %s\n' "$(msg "Server setup did not finish (exit code $cli_status). The CLI is installed; after fixing the issue above, rerun this installer or run: botseat install" "服务配置未完成（退出码 ${cli_status}）。CLI 已安装，处理上述问题后可重新运行本安装脚本，或执行：botseat install")" >&2
  print_path_hint
  exit "$cli_status"
fi
print_path_hint
