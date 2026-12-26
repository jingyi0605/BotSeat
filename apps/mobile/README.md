# botseat_mobile

A new Flutter project.

## Getting Started

This project is a starting point for a Flutter application.

A few resources to get you started if this is your first Flutter project:

- [Learn Flutter](https://docs.flutter.dev/get-started/learn-flutter)
- [Write your first Flutter app](https://docs.flutter.dev/get-started/codelab)
- [Flutter learning resources](https://docs.flutter.dev/reference/learning-resources)

For help getting started with Flutter development, view the
[online documentation](https://docs.flutter.dev/), which offers tutorials,
samples, guidance on mobile development, and a full API reference.

## Android debug build

```bash
bash scripts/mobile/build-android-apk.sh            # arm64-v8a only (default, ~47 MB)
bash scripts/mobile/build-android-apk.sh --ffi      # rebuild the Rust FFI .so first (release, size-optimised)
bash scripts/mobile/build-android-apk.sh --abi arm64-v8a --abi x86_64   # more ABIs = larger APK
```

- Build directory: `apps/mobile/build` only (`android/build` and `android/.gradle` are not used; Gradle's project
  cache lives in `build/.gradle-project-cache`).
- APK output: `apps/mobile/build/app/outputs/flutter-apk/app-debug.apk` only (AGP's `outputs/apk/` copy is pruned after
  every assemble, see `android/app/build.gradle.kts`).
- Debug builds enable R8/resource shrinking (`android/app/proguard-rules.pro`) and skip widget-creation tracking to
  keep the APK small.
