#!/usr/bin/env bash
# Build, Developer ID sign, Apple notarize, staple, and Gatekeeper-verify the macOS desktop app & DMG locally.
#
# Usage:
#   bash scripts/desktop/build-macos-signed.sh [--target <rust-triple>] [--notarize-only]
#
# Environment overrides (all optional when local keychain has a Developer ID cert and saved notarytool profile):
#   APPLE_SIGNING_IDENTITY   Exact codesign identity (auto-detected if keychain has a single Developer ID Application cert)
#   APPLE_NOTARY_PROFILE     notarytool keychain profile name (also reads APPLE_KEYCHAIN_PROFILE; auto-probes botseat-notary, codingns-notary)
#   APPLE_API_KEY_PATH       Path to App Store Connect .p8 key (paired with APPLE_API_KEY_ID / APPLE_API_KEY and APPLE_API_ISSUER)
#   APPLE_ID                 Apple ID (paired with APPLE_PASSWORD / APPLE_APP_SPECIFIC_PASSWORD and APPLE_TEAM_ID)
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "[ERROR] This script only runs on macOS." >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
DESKTOP_DIR="$REPO_ROOT/apps/desktop"
TAURI_DIR="$DESKTOP_DIR/src-tauri"

TARGET=""
NOTARIZE_ONLY=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      shift
      TARGET="${1:-}"
      if [[ -z "$TARGET" ]]; then
        echo "[ERROR] --target requires a Rust target triple (e.g. aarch64-apple-darwin, x86_64-apple-darwin, universal-apple-darwin)." >&2
        exit 1
      fi
      ;;
    --notarize-only)
      NOTARIZE_ONLY=1
      ;;
    -h|--help)
      sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "[ERROR] Unknown argument: $1" >&2
      exit 1
      ;;
  esac
  shift
done

for cmd in codesign security xcrun hdiutil ditto spctl pnpm node; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "[ERROR] Missing required tool: $cmd" >&2
    exit 1
  fi
done

resolve_signing_identity() {
  if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
    printf '%s\n' "$APPLE_SIGNING_IDENTITY"
    return 0
  fi

  local identities=()
  local line
  while IFS= read -r line; do
    if [[ -n "$line" ]]; then
      identities+=("$line")
    fi
  done < <(
    security find-identity -v -p codesigning 2>/dev/null \
      | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' \
      | awk '!seen[$0]++'
  )

  if [[ "${#identities[@]}" -eq 1 ]]; then
    printf '%s\n' "${identities[0]}"
    return 0
  fi

  if [[ "${#identities[@]}" -eq 0 ]]; then
    echo "[ERROR] No 'Developer ID Application' certificate found in login keychain. Set APPLE_SIGNING_IDENTITY or import your Developer ID certificate." >&2
  else
    echo "[ERROR] Multiple 'Developer ID Application' certificates found; set APPLE_SIGNING_IDENTITY explicitly:" >&2
    printf '  - %s\n' "${identities[@]}" >&2
  fi
  return 1
}

NOTARY_ARGS=()
NOTARY_DESC=""

resolve_notary_args() {
  local profile="${APPLE_NOTARY_PROFILE:-${APPLE_KEYCHAIN_PROFILE:-}}"
  if [[ -n "$profile" ]]; then
    NOTARY_ARGS=(--keychain-profile "$profile")
    NOTARY_DESC="keychain-profile:$profile"
    return 0
  fi

  local api_key_id="${APPLE_API_KEY_ID:-${APPLE_API_KEY:-}}"
  if [[ -n "${APPLE_API_KEY_PATH:-}" && -n "$api_key_id" && -n "${APPLE_API_ISSUER:-}" ]]; then
    NOTARY_ARGS=(
      --key "$APPLE_API_KEY_PATH"
      --key-id "$api_key_id"
      --issuer "$APPLE_API_ISSUER"
    )
    NOTARY_DESC="api-key:$api_key_id"
    return 0
  fi

  local apple_pass="${APPLE_PASSWORD:-${APPLE_APP_SPECIFIC_PASSWORD:-}}"
  if [[ -n "${APPLE_ID:-}" && -n "$apple_pass" && -n "${APPLE_TEAM_ID:-}" ]]; then
    NOTARY_ARGS=(
      --apple-id "$APPLE_ID"
      --password "$apple_pass"
      --team-id "$APPLE_TEAM_ID"
    )
    NOTARY_DESC="apple-id:$APPLE_ID"
    return 0
  fi

  local candidate
  for candidate in botseat-notary codingns-notary; do
    if xcrun notarytool history --keychain-profile "$candidate" >/dev/null 2>&1; then
      NOTARY_ARGS=(--keychain-profile "$candidate")
      NOTARY_DESC="keychain-profile:$candidate"
      return 0
    fi
  done

  cat >&2 <<'EOF'
[ERROR] No Apple notarization credentials found.
Configure a keychain profile once (recommended):
  xcrun notarytool store-credentials "botseat-notary" \
    --key /path/to/AuthKey_XXXXXXXXXX.p8 \
    --key-id "<APPLE_API_KEY_ID>" \
    --issuer "<APPLE_API_ISSUER>"
Or pass APPLE_NOTARY_PROFILE / APPLE_API_KEY_* / APPLE_ID environment variables.
EOF
  return 1
}

resolve_dmg_arch() {
  case "${1:-}" in
    aarch64-apple-darwin) echo "aarch64" ;;
    x86_64-apple-darwin) echo "x64" ;;
    universal-apple-darwin) echo "universal" ;;
    "")
      case "$(uname -m)" in
        arm64) echo "aarch64" ;;
        x86_64) echo "x64" ;;
        *) uname -m ;;
      esac
      ;;
    *) echo "$1" ;;
  esac
}

SIGNING_IDENTITY="$(resolve_signing_identity)"
resolve_notary_args

VERSION="$(node -p "require('$TAURI_DIR/tauri.conf.json').version")"
PRODUCT_NAME="$(node -p "require('$TAURI_DIR/tauri.conf.json').productName")"
DMG_ARCH="$(resolve_dmg_arch "$TARGET")"

if [[ -n "$TARGET" ]]; then
  BUNDLE_DIR="$TAURI_DIR/target/$TARGET/release/bundle"
else
  BUNDLE_DIR="$TAURI_DIR/target/release/bundle"
fi

APP="$BUNDLE_DIR/macos/${PRODUCT_NAME}.app"
DMG_DIR="$BUNDLE_DIR/dmg"
DMG="$DMG_DIR/${PRODUCT_NAME}_${VERSION}_${DMG_ARCH}.dmg"

echo "[INFO] Signing identity : $SIGNING_IDENTITY"
echo "[INFO] Notarization     : $NOTARY_DESC"
echo "[INFO] Target           : ${TARGET:-host ($(uname -m))}"
echo "[INFO] Output .app      : $APP"
echo "[INFO] Output .dmg      : $DMG"

if [[ "$NOTARIZE_ONLY" -eq 0 ]]; then
  echo "[STEP 1/5] Building & Developer ID signing ${PRODUCT_NAME}.app..."
  BUILD_ARGS=(--dir "$DESKTOP_DIR" exec tauri build --bundles app --config '{"bundle":{"createUpdaterArtifacts":false}}')
  if [[ -n "$TARGET" ]]; then
    BUILD_ARGS+=(--target "$TARGET")
  fi
  (
    unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD \
      APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH \
      APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID
    export APPLE_SIGNING_IDENTITY="$SIGNING_IDENTITY"
    pnpm "${BUILD_ARGS[@]}"
  )
else
  echo "[STEP 1/5] Skipping build (--notarize-only); using existing ${PRODUCT_NAME}.app..."
fi

if [[ ! -d "$APP" ]]; then
  echo "[ERROR] Missing app bundle: $APP" >&2
  exit 1
fi

echo "[STEP 2/5] Verifying ${PRODUCT_NAME}.app signature..."
codesign --verify --deep --strict --verbose=2 "$APP"

TMP_WORK="$(mktemp -d "${TMPDIR:-/tmp}/botseat-notarize.XXXXXX")"
cleanup() {
  rm -rf "$TMP_WORK"
}
trap cleanup EXIT

APP_ZIP="$TMP_WORK/${PRODUCT_NAME}.zip"
echo "[STEP 3/5] Submitting ${PRODUCT_NAME}.app for Apple notarization & stapling..."
ditto -c -k --keepParent "$APP" "$APP_ZIP"
xcrun notarytool submit "$APP_ZIP" "${NOTARY_ARGS[@]}" --wait --timeout 30m
xcrun stapler staple "$APP"
xcrun stapler validate "$APP"
spctl --assess --type execute --verbose=4 "$APP"

echo "[STEP 4/5] Packaging stapled ${PRODUCT_NAME}.app into DMG & signing..."
DMG_STAGE="$TMP_WORK/dmg-stage"
mkdir -p "$DMG_STAGE" "$DMG_DIR"
ditto "$APP" "$DMG_STAGE/${PRODUCT_NAME}.app"
ln -s /Applications "$DMG_STAGE/Applications"
rm -f "$DMG"
hdiutil create -volname "$PRODUCT_NAME" -srcfolder "$DMG_STAGE" -ov -format UDZO "$DMG"
codesign --force --timestamp --sign "$SIGNING_IDENTITY" "$DMG"
codesign --verify --verbose=2 "$DMG"

echo "[STEP 5/5] Submitting DMG for Apple notarization, stapling & Gatekeeper verification..."
xcrun notarytool submit "$DMG" "${NOTARY_ARGS[@]}" --wait --timeout 30m
xcrun stapler staple "$DMG"
xcrun stapler validate "$DMG"
spctl --assess --type open --context context:primary-signature --verbose=4 "$DMG"

echo ""
echo "[OK] Signed, notarized, stapled, and Gatekeeper-accepted:"
echo "  .app : $APP"
echo "  .dmg : $DMG"
