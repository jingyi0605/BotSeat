import 'package:flutter/widgets.dart';

/// Runtime glass rendering level (design.md §3.2.6).
enum GlassQuality {
  /// Shared backdrop blur + refraction shader + full spring motion.
  liquidFull,

  /// Single low-sigma blur + static 1px highlight; no shader, no depth scale.
  frostedLite,

  /// No live blur at all: near-opaque solid panels with a 1.5px outline.
  solidAccessible,
}

/// Pure decision function combining system accessibility traits, the in-app
/// "Reduce glass transparency & motion" switch and device capability.
GlassQuality resolveGlassQuality({
  bool systemHighContrast = false,
  bool systemDisableAnimations = false,
  bool userReduceTransparencyAndMotion = false,
  bool lowEndDevice = false,
}) {
  if (userReduceTransparencyAndMotion || systemHighContrast) {
    return GlassQuality.solidAccessible;
  }
  if (lowEndDevice || systemDisableAnimations) {
    return GlassQuality.frostedLite;
  }
  return GlassQuality.liquidFull;
}

/// Holds the user-controlled inputs of the glass quality decision. The
/// system-provided inputs are read from [MediaQuery] by [GlassQualityScope].
class GlassQualityController extends ChangeNotifier {
  GlassQualityController({
    bool reduceTransparencyAndMotion = false,
    bool lowEndDevice = false,
    GlassQuality? forcedQuality,
  })  : _reduce = reduceTransparencyAndMotion,
        _lowEnd = lowEndDevice,
        _forced = forcedQuality;

  bool _reduce;
  bool _lowEnd;
  GlassQuality? _forced;

  /// In-app "降低液态玻璃透明与动效" switch.
  bool get reduceTransparencyAndMotion => _reduce;
  set reduceTransparencyAndMotion(bool value) {
    if (_reduce == value) return;
    _reduce = value;
    notifyListeners();
  }

  /// Device capability probe result (old GPU / GLES fallback / low power).
  bool get lowEndDevice => _lowEnd;
  set lowEndDevice(bool value) {
    if (_lowEnd == value) return;
    _lowEnd = value;
    notifyListeners();
  }

  /// Debug / test override that bypasses every other input.
  GlassQuality? get forcedQuality => _forced;
  set forcedQuality(GlassQuality? value) {
    if (_forced == value) return;
    _forced = value;
    notifyListeners();
  }

  GlassQuality resolve({bool systemHighContrast = false, bool systemDisableAnimations = false}) {
    return _forced ??
        resolveGlassQuality(
          systemHighContrast: systemHighContrast,
          systemDisableAnimations: systemDisableAnimations,
          userReduceTransparencyAndMotion: _reduce,
          lowEndDevice: _lowEnd,
        );
  }
}

/// Resolved quality + motion preference for a subtree.
@immutable
class GlassQualityData {
  const GlassQualityData({required this.quality, required this.reduceMotion});

  final GlassQuality quality;

  /// True when springs / depth scaling should collapse to short fades.
  final bool reduceMotion;

  bool get usesLiveBlur => quality != GlassQuality.solidAccessible;
  bool get usesShader => quality == GlassQuality.liquidFull;
  bool get usesDepthScale => quality == GlassQuality.liquidFull && !reduceMotion;

  @override
  bool operator ==(Object other) =>
      other is GlassQualityData && other.quality == quality && other.reduceMotion == reduceMotion;

  @override
  int get hashCode => Object.hash(quality, reduceMotion);
}

/// Resolves [GlassQualityData] from [MediaQuery] + an optional controller and
/// publishes it to descendants. Without any scope, descendants fall back to
/// the MediaQuery-only decision.
class GlassQualityScope extends StatelessWidget {
  const GlassQualityScope({super.key, this.controller, this.forcedQuality, required this.child});

  final GlassQualityController? controller;
  final GlassQuality? forcedQuality;
  final Widget child;

  static GlassQualityData dataOf(BuildContext context) {
    final inherited = context.dependOnInheritedWidgetOfExactType<_GlassQualityInherited>();
    if (inherited != null) return inherited.data;
    return _fromMediaQuery(context, null, null);
  }

  static GlassQuality of(BuildContext context) => dataOf(context).quality;

  static bool reduceMotionOf(BuildContext context) => dataOf(context).reduceMotion;

  static GlassQualityData _fromMediaQuery(
    BuildContext context,
    GlassQualityController? controller,
    GlassQuality? forced,
  ) {
    final highContrast = MediaQuery.maybeHighContrastOf(context) ?? false;
    final disableAnimations = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
    final quality = forced ??
        controller?.resolve(systemHighContrast: highContrast, systemDisableAnimations: disableAnimations) ??
        resolveGlassQuality(systemHighContrast: highContrast, systemDisableAnimations: disableAnimations);
    final reduceMotion = disableAnimations || (controller?.reduceTransparencyAndMotion ?? false);
    return GlassQualityData(quality: quality, reduceMotion: reduceMotion);
  }

  @override
  Widget build(BuildContext context) {
    final c = controller;
    if (c == null) {
      return _GlassQualityInherited(data: _fromMediaQuery(context, null, forcedQuality), child: child);
    }
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) =>
          _GlassQualityInherited(data: _fromMediaQuery(context, c, forcedQuality), child: child),
    );
  }
}

class _GlassQualityInherited extends InheritedWidget {
  const _GlassQualityInherited({required this.data, required super.child});

  final GlassQualityData data;

  @override
  bool updateShouldNotify(_GlassQualityInherited oldWidget) => oldWidget.data != data;
}
