#!/usr/bin/env bash
# Build the Android debug APK (arm64-v8a by default) with a single build directory and a single APK output.
#
#   build directory : apps/mobile/build            (Flutter + Gradle; android/build and android/.gradle are unused)
#   APK output      : apps/mobile/build/app/outputs/flutter-apk/app-debug.apk
#
# Usage:
#   bash scripts/mobile/build-android-apk.sh [--ffi] [--abi arm64-v8a|armeabi-v7a|x86_64]... [--clean]
#     --ffi    rebuild the Rust FFI .so (release, size-optimised) for the selected ABI(s) first
#     --abi    ABI(s) to package; default arm64-v8a (repeat for more, which makes the APK larger)
#     --clean  remove apps/mobile/build before building
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
MOBILE_DIR="$ROOT_DIR/apps/mobile"
APK="$MOBILE_DIR/build/app/outputs/flutter-apk/app-debug.apk"

REBUILD_FFI=0
CLEAN=0
ABIS=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --ffi) REBUILD_FFI=1 ;;
    --clean) CLEAN=1 ;;
    --abi)
      [[ $# -ge 2 ]] || { echo "--abi needs a value" >&2; exit 1; }
      ABIS+=("$2")
      shift
      ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
  shift
done
[[ ${#ABIS[@]} -gt 0 ]] || ABIS=(arm64-v8a)

PLATFORMS=()
FFI_ARGS=(--android)
for abi in "${ABIS[@]}"; do
  case "$abi" in
    arm64-v8a) PLATFORMS+=(android-arm64) ;;
    armeabi-v7a) PLATFORMS+=(android-arm) ;;
    x86_64) PLATFORMS+=(android-x64) ;;
    *) echo "Unsupported ABI: $abi" >&2; exit 1 ;;
  esac
  FFI_ARGS+=(--abi "$abi")
  [[ -f "$MOBILE_DIR/android/app/src/main/jniLibs/$abi/libbotseat_mobile_ffi.so" ]] || REBUILD_FFI=1
done

if [[ "$REBUILD_FFI" -eq 1 ]]; then
  bash "$ROOT_DIR/scripts/mobile/build-ffi.sh" "${FFI_ARGS[@]}"
fi

cd "$MOBILE_DIR"
if [[ "$CLEAN" -eq 1 ]]; then
  rm -rf build
fi

# Optional FCM: copy google-services.json from $BOTSEAT_GOOGLE_SERVICES_JSON for this build only and
# remove it afterwards (never committed). Without it the APK still builds, FCM is simply unavailable.
GOOGLE_SERVICES_DST="$MOBILE_DIR/android/app/google-services.json"
if [[ -n "${BOTSEAT_GOOGLE_SERVICES_JSON:-}" ]]; then
  [[ -f "$BOTSEAT_GOOGLE_SERVICES_JSON" ]] || { echo "BOTSEAT_GOOGLE_SERVICES_JSON not found: $BOTSEAT_GOOGLE_SERVICES_JSON" >&2; exit 1; }
  cp "$BOTSEAT_GOOGLE_SERVICES_JSON" "$GOOGLE_SERVICES_DST"
  trap 'rm -f "$GOOGLE_SERVICES_DST"' EXIT
else
  echo "[build-android-apk] BOTSEAT_GOOGLE_SERVICES_JSON not set: building without FCM"
fi
PLATFORM_CSV="$(IFS=,; echo "${PLATFORMS[*]}")"
flutter build apk --debug --target-platform "$PLATFORM_CSV" --no-track-widget-creation

echo
echo "[build-android-apk] APK: $APK"
ls -lh "$APK"
