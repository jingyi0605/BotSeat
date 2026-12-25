import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

/// 9-level semantic haptic vocabulary (design.md §3.2.7).
///
/// Mapping to the design table: `lightTap` = Light, `mediumImpact` = Medium,
/// `heavyImpact` = Heavy, `drawerSnap` = Soft (sheet / drawer snaps),
/// `voicePulse` = Rigid (voice push-to-talk ticks, stop generation).
enum HapticEffect {
  selection,
  lightTap,
  mediumImpact,
  heavyImpact,
  success,
  warning,
  error,
  drawerSnap,
  voicePulse,
}

/// Single gate: play only when the user preference is on AND the app is in
/// the foreground (asynchronous background arrivals never vibrate).
abstract final class HapticPolicy {
  static bool allows({required bool userPrefEnabled, required bool appLifecycleResumed}) =>
      userPrefEnabled && appLifecycleResumed;
}

/// Plays [HapticEffect]s through the `com.botseat.mobile/haptics` native
/// channel on iOS / Android, falling back to Flutter's [HapticFeedback].
class Haptics with WidgetsBindingObserver {
  Haptics._();

  static const String channelName = 'com.botseat.mobile/haptics';
  static const MethodChannel channel = MethodChannel(channelName);

  static final Haptics instance = Haptics._();

  /// User preference ("触感反馈"); mirrored from app settings.
  bool enabled = true;
  bool? _foregroundOverride;
  bool _observing = false;
  AppLifecycleState? _lifecycle;
  final List<HapticEffect> _played = <HapticEffect>[];

  /// Effects actually dispatched (newest last); for tests and diagnostics.
  List<HapticEffect> get debugPlayed => List<HapticEffect>.unmodifiable(_played);

  /// Starts observing app lifecycle; safe to call repeatedly.
  void attach() {
    if (_observing) return;
    final binding = WidgetsBinding.instance;
    binding.addObserver(this);
    _lifecycle = binding.lifecycleState;
    _observing = true;
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _lifecycle = state;
  }

  bool get isForeground {
    final override = _foregroundOverride;
    if (override != null) return override;
    final state = _lifecycle ?? WidgetsBinding.instance.lifecycleState;
    // A null state means the engine has not reported yet (tests, cold start).
    return state == null || state == AppLifecycleState.resumed;
  }

  @visibleForTesting
  set debugForegroundOverride(bool? value) => _foregroundOverride = value;

  @visibleForTesting
  void debugReset() {
    enabled = true;
    _foregroundOverride = null;
    _played.clear();
  }

  bool get allows => HapticPolicy.allows(userPrefEnabled: enabled, appLifecycleResumed: isForeground);

  /// Plays [effect]; returns true when a haptic was dispatched.
  Future<bool> play(HapticEffect effect) async {
    if (!allows) return false;
    _played.add(effect);
    if (_played.length > 64) _played.removeAt(0);
    final native = !kIsWeb &&
        (defaultTargetPlatform == TargetPlatform.iOS || defaultTargetPlatform == TargetPlatform.android);
    if (native) {
      try {
        await channel.invokeMethod<void>('play', <String, Object>{'effect': effect.name});
        return true;
      } on MissingPluginException {
        // Fall through to the framework fallback.
      } on PlatformException {
        // Fall through to the framework fallback.
      }
    }
    await _fallback(effect);
    return true;
  }

  static Future<void> _fallback(HapticEffect effect) {
    switch (effect) {
      case HapticEffect.selection:
        return HapticFeedback.selectionClick();
      case HapticEffect.lightTap:
      case HapticEffect.drawerSnap:
        return HapticFeedback.lightImpact();
      case HapticEffect.mediumImpact:
      case HapticEffect.success:
      case HapticEffect.voicePulse:
        return HapticFeedback.mediumImpact();
      case HapticEffect.heavyImpact:
      case HapticEffect.warning:
      case HapticEffect.error:
        return HapticFeedback.heavyImpact();
    }
  }
}

/// Convenience: `playHaptic(HapticEffect.selection)` (fire and forget).
void playHaptic(HapticEffect effect) {
  Haptics.instance.play(effect);
}
