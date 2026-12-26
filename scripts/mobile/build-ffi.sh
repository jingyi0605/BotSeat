#!/usr/bin/env bash
# Build `crates/botseat-mobile-ffi` for iOS (BotSeatMobileCore.xcframework),
# Android (arm64-v8a / armeabi-v7a / x86_64 .so via cargo-ndk), and optional macOS host.
# Usage:
#   bash scripts/mobile/build-ffi.sh [--ios] [--android] [--host] [--debug] [--abi <arm64-v8a|armeabi-v7a|x86_64>]...
#   --abi limits the Android build to the given ABI(s) (repeatable); default is all three.
#   (With no platform flags, builds both --ios and --android in release mode.)
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT_DIR"

BUILD_IOS=0
BUILD_ANDROID=0
BUILD_HOST=0
PROFILE="release"
ANDROID_ABIS=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --ios) BUILD_IOS=1 ;;
    --android) BUILD_ANDROID=1 ;;
    --host) BUILD_HOST=1 ;;
    --debug) PROFILE="debug" ;;
    --abi)
      [[ $# -ge 2 ]] || { echo "--abi needs a value" >&2; exit 1; }
      ANDROID_ABIS+=("$2")
      shift
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
  shift
done
[[ ${#ANDROID_ABIS[@]} -gt 0 ]] || ANDROID_ABIS=(arm64-v8a armeabi-v7a x86_64)

if [[ "$BUILD_IOS" -eq 0 && "$BUILD_ANDROID" -eq 0 && "$BUILD_HOST" -eq 0 ]]; then
  BUILD_IOS=1
  BUILD_ANDROID=1
fi

CARGO_PROFILE_ARGS=()
TARGET_SUBDIR="debug"
if [[ "$PROFILE" == "release" ]]; then
  CARGO_PROFILE_ARGS=(--release)
  TARGET_SUBDIR="release"
fi
TARGET_ROOT="${CARGO_TARGET_DIR:-target}"

if [[ "$BUILD_HOST" -eq 1 ]]; then
  echo "[build-ffi] Building host library (${PROFILE})..."
  cargo build -p botseat-mobile-ffi ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"}
  echo "[build-ffi] Host dylib ready at ${TARGET_ROOT}/${TARGET_SUBDIR}/libbotseat_mobile_ffi.dylib"
fi

if [[ "$BUILD_ANDROID" -eq 1 ]]; then
  if ! command -v cargo-ndk >/dev/null 2>&1; then
    echo "[build-ffi] ERROR: cargo-ndk is not installed (run: cargo install --locked cargo-ndk)" >&2
    exit 1
  fi
  if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    NDK_CANDIDATE="$(
      for d in "$HOME/Library/Android/sdk/ndk/"*; do
        [[ -f "$d/source.properties" ]] && printf '%s\n' "$d"
      done | sort -V | tail -n 1 || true
    )"
    if [[ -n "$NDK_CANDIDATE" ]]; then
      export ANDROID_NDK_HOME="$NDK_CANDIDATE"
    fi
  fi
  if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    echo "[build-ffi] ERROR: ANDROID_NDK_HOME is not set and no NDK found under ~/Library/Android/sdk/ndk" >&2
    exit 1
  fi
  echo "[build-ffi] Building Android .so (${ANDROID_ABIS[*]}) using NDK=${ANDROID_NDK_HOME}..."
  mkdir -p apps/mobile/android/app/src/main/jniLibs
  NDK_TARGET_ARGS=()
  for abi in "${ANDROID_ABIS[@]}"; do NDK_TARGET_ARGS+=(-t "$abi"); done
  cargo ndk \
    "${NDK_TARGET_ARGS[@]}" \
    -o apps/mobile/android/app/src/main/jniLibs \
    build -p botseat-mobile-ffi ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"}
  echo "[build-ffi] Android .so artifacts:"
  ls -lh apps/mobile/android/app/src/main/jniLibs/*/libbotseat_mobile_ffi.so
fi

if [[ "$BUILD_IOS" -eq 1 ]]; then
  if [[ -d "/Applications/Xcode.app/Contents/Developer" ]]; then
    export DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer"
  fi
  if ! xcodebuild -version >/dev/null 2>&1; then
    echo "[build-ffi] ERROR: Xcode is required to create BotSeatMobileCore.xcframework" >&2
    exit 1
  fi

  echo "[build-ffi] Building iOS device (aarch64-apple-ios) and simulator (aarch64-apple-ios-sim, x86_64-apple-ios)..."
  cargo build -p botseat-mobile-ffi --target aarch64-apple-ios ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"}
  cargo build -p botseat-mobile-ffi --target aarch64-apple-ios-sim ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"}
  cargo build -p botseat-mobile-ffi --target x86_64-apple-ios ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"}

  SIM_FAT_DIR="${TARGET_ROOT}/ios-sim-universal/${TARGET_SUBDIR}"
  mkdir -p "$SIM_FAT_DIR"
  lipo -create \
    "${TARGET_ROOT}/aarch64-apple-ios-sim/${TARGET_SUBDIR}/libbotseat_mobile_ffi.a" \
    "${TARGET_ROOT}/x86_64-apple-ios/${TARGET_SUBDIR}/libbotseat_mobile_ffi.a" \
    -output "${SIM_FAT_DIR}/libbotseat_mobile_ffi.a"

  OUT_XCFRAMEWORK="apps/mobile/ios/Frameworks/BotSeatMobileCore.xcframework"
  mkdir -p "apps/mobile/ios/Frameworks"
  rm -rf "$OUT_XCFRAMEWORK"
  xcodebuild -create-xcframework \
    -library "${TARGET_ROOT}/aarch64-apple-ios/${TARGET_SUBDIR}/libbotseat_mobile_ffi.a" \
    -library "${SIM_FAT_DIR}/libbotseat_mobile_ffi.a" \
    -output "$OUT_XCFRAMEWORK"
  echo "[build-ffi] iOS XCFramework ready at ${OUT_XCFRAMEWORK}"
fi
