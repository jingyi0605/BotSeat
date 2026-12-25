import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

import 'glass_budget_guard.dart';
import 'glass_quality_controller.dart';
import 'theme_tokens.dart';

/// Four glass material tiers (design.md §3.2.2).
enum GlassTier {
  /// Static translucent fill, zero offscreen pass (rows, inline code cards).
  subtle,

  /// Static double-layer card with hairline + soft shadow, zero offscreen pass.
  card,

  /// Live shared-backdrop blur + refraction shader (floating capsules, FABs).
  floating,

  /// Independent live blur with high-opacity tint (sheets, dialogs, menus).
  overlay,
}

extension GlassTierX on GlassTier {
  bool get isLive => this == GlassTier.floating || this == GlassTier.overlay;
}

/// Loads and caches `shaders/liquid_glass.frag`. Call [preload] once at app
/// start; surfaces paint the refraction overlay only once it is ready, so the
/// glass degrades gracefully to blur + static rim before (or without) it.
abstract final class LiquidGlassShader {
  static const String assetKey = 'shaders/liquid_glass.frag';

  static ui.FragmentProgram? _program;
  static ui.Image? _placeholder;
  static Future<bool>? _loading;
  static bool _enabled = true;

  static bool get isReady => _enabled && _program != null && _placeholder != null;

  static Future<bool> preload() => _loading ??= _load();

  static Future<bool> _load() async {
    try {
      final program = await ui.FragmentProgram.fromAsset(assetKey);
      final recorder = ui.PictureRecorder();
      Canvas(recorder);
      final picture = recorder.endRecording();
      _placeholder = picture.toImageSync(1, 1);
      picture.dispose();
      _program = program;
      return true;
    } catch (error) {
      debugPrint('[LiquidGlassShader] shader unavailable, using blur-only glass: $error');
      return false;
    }
  }

  /// Globally disables the shader overlay (diagnostics / golden tests).
  static set enabled(bool value) => _enabled = value;

  @visibleForTesting
  static void debugReset() {
    _program = null;
    _placeholder?.dispose();
    _placeholder = null;
    _loading = null;
    _enabled = true;
  }

  /// Creates a configured shader for a surface of [logicalSize].
  ///
  /// Uniform order mirrors the GLSL declaration order.
  static ui.FragmentShader? createShader({
    required Size logicalSize,
    required double dpr,
    required double logicalRadius,
    required GlassMaterialTokens tokens,
    required bool isDark,
    double pressBoost = 0,
    ui.Image? backdrop,
  }) {
    final program = _program;
    final placeholder = _placeholder;
    if (!isReady || program == null || placeholder == null) return null;
    final shader = program.fragmentShader();
    final radius = logicalRadius.clamp(0.0, logicalSize.shortestSide / 2);
    final tint = tokens.shaderTint;
    var i = 0;
    shader
      ..setFloat(i++, logicalSize.width * dpr) // uSize.x
      ..setFloat(i++, logicalSize.height * dpr) // uSize.y
      ..setFloat(i++, dpr) // uDpr
      ..setFloat(i++, radius * dpr) // uRadius
      ..setFloat(i++, tokens.rimWidthLogical * dpr) // uRimWidth
      ..setFloat(i++, tokens.refractionStrength) // uRefractionStrength
      ..setFloat(i++, tokens.chromaticAberration) // uChromaticAberration
      ..setFloat(i++, tokens.specularAngle) // uSpecularAngle
      ..setFloat(i++, tokens.rimHighlightAlpha) // uRimHighlightAlpha
      ..setFloat(i++, tint.r) // uTintColor.r
      ..setFloat(i++, tint.g) // uTintColor.g
      ..setFloat(i++, tint.b) // uTintColor.b
      ..setFloat(i++, tint.a) // uTintColor.a
      ..setFloat(i++, isDark ? 1.0 : 0.0) // uIsDark
      ..setFloat(i++, pressBoost.clamp(0.0, 1.0)) // uPressBoost
      ..setImageSampler(0, backdrop ?? placeholder); // uBackgroundTex
    return shader;
  }
}

/// Glass material primitive. `subtle` / `card` never create a
/// [BackdropFilter]; `floating` / `overlay` use a live blur (shared when inside
/// a [GlassSharedBackdrop]) and degrade per [GlassQuality].
class LiquidGlassSurface extends StatefulWidget {
  const LiquidGlassSurface({
    super.key,
    this.tier = GlassTier.floating,
    this.child,
    this.borderRadius,
    this.padding,
    this.width,
    this.height,
    this.strong = false,
    this.pressBoost = 0,
    this.tintOverride,
    this.showShadow = true,
    this.countTowardBudget = true,
    this.budgetRegistry,
    this.debugLabel,
    this.qualityOverride,
  });

  final GlassTier tier;
  final Widget? child;

  /// Defaults: subtle 14, card 18, floating capsule (999), overlay 32.
  final BorderRadius? borderRadius;
  final EdgeInsetsGeometry? padding;
  final double? width;
  final double? height;

  /// Raises tint opacity (e.g. top bar after scrolling) for legibility.
  final bool strong;

  /// 0..1 transient press highlight, forwarded to the shader `uPressBoost`.
  final double pressBoost;
  final Color? tintOverride;
  final bool showShadow;

  /// Set false only for surfaces accounted for elsewhere.
  final bool countTowardBudget;

  /// Explicit budget registry (overlays mounted outside the screen subtree).
  final GlassBudgetRegistry? budgetRegistry;
  final String? debugLabel;
  final GlassQuality? qualityOverride;

  static BorderRadius defaultRadius(GlassTier tier) {
    switch (tier) {
      case GlassTier.subtle:
        return BorderRadius.circular(BotSeatMetrics.subtleRadius);
      case GlassTier.card:
        return BorderRadius.circular(BotSeatMetrics.cardRadius);
      case GlassTier.floating:
        return BorderRadius.circular(BotSeatMetrics.floatingRadius);
      case GlassTier.overlay:
        return BorderRadius.circular(BotSeatMetrics.overlayRadius);
    }
  }

  @override
  State<LiquidGlassSurface> createState() => _LiquidGlassSurfaceState();
}

class _LiquidGlassSurfaceState extends State<LiquidGlassSurface> {
  final Object _token = Object();
  GlassBudgetRegistry? _registered;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _syncBudget();
  }

  @override
  void didUpdateWidget(LiquidGlassSurface oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.tier != widget.tier ||
        oldWidget.countTowardBudget != widget.countTowardBudget ||
        oldWidget.budgetRegistry != widget.budgetRegistry ||
        oldWidget.qualityOverride != widget.qualityOverride) {
      _syncBudget();
    }
  }

  GlassQuality _quality(BuildContext context) =>
      widget.qualityOverride ?? GlassQualityScope.of(context);

  void _syncBudget() {
    final live = widget.tier.isLive && _quality(context) != GlassQuality.solidAccessible;
    final shared = GlassSharedBackdropMarker.isInside(context);
    final target = (live && !shared && widget.countTowardBudget)
        ? (widget.budgetRegistry ?? GlassBudgetScope.maybeOf(context))
        : null;
    if (!identical(target, _registered)) {
      _registered?.unregister(_token);
      _registered = target;
      target?.register(_token, label: widget.debugLabel ?? 'LiquidGlassSurface(${widget.tier.name})');
    }
  }

  // Release the budget slot as soon as the surface leaves the tree: when a
  // subtree is swapped (e.g. Outcomes tab switch) the framework deactivates
  // the old one BEFORE inflating the new one, but disposes it only at the end
  // of the frame. Unregistering in dispose alone double-counts for a frame.
  @override
  void deactivate() {
    _registered?.unregister(_token);
    _registered = null;
    super.deactivate();
  }

  // Re-register when reinserted elsewhere (GlobalKey reparenting).
  @override
  void activate() {
    super.activate();
    _syncBudget();
  }

  @override
  void dispose() {
    _registered?.unregister(_token);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final radius = widget.borderRadius ?? LiquidGlassSurface.defaultRadius(widget.tier);
    Widget content = widget.child ?? const SizedBox.shrink();
    if (widget.padding != null) content = Padding(padding: widget.padding!, child: content);

    final Widget surface;
    switch (widget.tier) {
      case GlassTier.subtle:
        surface = DecoratedBox(
          decoration: BoxDecoration(
            color: widget.tintOverride ?? theme.palette.surface,
            borderRadius: radius,
          ),
          child: content,
        );
      case GlassTier.card:
        surface = _buildCard(context, theme, radius, content);
      case GlassTier.floating:
      case GlassTier.overlay:
        surface = _buildLive(context, theme, radius, content);
    }

    if (widget.width == null && widget.height == null) return surface;
    return SizedBox(width: widget.width, height: widget.height, child: surface);
  }

  Widget _buildCard(BuildContext context, BotSeatThemeData theme, BorderRadius radius, Widget content) {
    final p = theme.palette;
    final solid = _quality(context) == GlassQuality.solidAccessible;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: widget.tintOverride ?? p.card,
        borderRadius: radius,
        border: solid
            ? Border.all(color: p.text.withValues(alpha: 0.22), width: 1)
            : (p.isDark ? Border.all(color: p.hairline, width: 0.5) : null),
        boxShadow: (!widget.showShadow || p.isDark)
            ? null
            : <BoxShadow>[
                BoxShadow(color: p.hairline, spreadRadius: 0.5),
                const BoxShadow(color: Color(0x06000000), blurRadius: 2, offset: Offset(0, 1)),
                const BoxShadow(color: Color(0x09000000), blurRadius: 14, offset: Offset(0, 5)),
              ],
      ),
      child: content,
    );
  }

  Widget _buildLive(BuildContext context, BotSeatThemeData theme, BorderRadius radius, Widget content) {
    final g = theme.glass;
    final quality = _quality(context);
    final overlay = widget.tier == GlassTier.overlay;
    final shadows = widget.showShadow ? <BoxShadow>[g.nearShadow, g.farShadow] : const <BoxShadow>[];

    if (quality == GlassQuality.solidAccessible) {
      return CustomPaint(
        key: const ValueKey<String>('liquid-glass-solid'),
        painter: _OuterShadowPainter(radius: radius, shadows: shadows),
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: widget.tintOverride?.withValues(alpha: 0.97) ?? g.solidFill,
            borderRadius: radius,
            border: Border.all(color: g.solidOutline, width: 1.5),
          ),
          child: content,
        ),
      );
    }

    final full = quality == GlassQuality.liquidFull;
    final sigma = full ? (overlay ? g.overlaySigma : g.floatingSigma) : g.frostedSigma;
    final tint = widget.tintOverride ?? (overlay ? g.overlayTint : (widget.strong ? g.floatingTintStrong : g.floatingTint));
    final ui.ImageFilter blur = ui.ImageFilter.blur(sigmaX: sigma, sigmaY: sigma, tileMode: TileMode.mirror);
    final ui.ImageFilter filter = full
        ? ui.ImageFilter.compose(outer: _saturationFilter(g.saturation, g.brightnessScale), inner: blur)
        : blur;
    final shared = GlassSharedBackdropMarker.isInside(context);
    final dpr = MediaQuery.maybeDevicePixelRatioOf(context) ?? 3.0;
    final useShader = full && LiquidGlassShader.isReady;

    final painted = CustomPaint(
      painter: _GlassFillPainter(radius: radius, tint: tint, sheen: full ? g.sheen : null),
      foregroundPainter: _GlassRimPainter(
        radius: radius,
        top: g.rimTop,
        mid: g.rimMid,
        bottom: g.rimBottom,
        hairline: theme.isDark ? const Color(0x14FFFFFF) : const Color(0x0D000000),
        pressBoost: widget.pressBoost,
        shader: useShader
            ? _ShaderSpec(dpr: dpr, tokens: g, isDark: theme.isDark, pressBoost: widget.pressBoost)
            : null,
      ),
      child: content,
    );

    final backdrop = shared
        ? BackdropFilter.grouped(filter: filter, child: painted)
        : BackdropFilter(filter: filter, child: painted);

    return CustomPaint(
      key: ValueKey<String>(full ? 'liquid-glass-full' : 'liquid-glass-frosted'),
      painter: _OuterShadowPainter(radius: radius, shadows: shadows),
      child: ClipRRect(borderRadius: radius, child: backdrop),
    );
  }

  static ui.ColorFilter _saturationFilter(double s, double b) {
    const lr = 0.2126, lg = 0.7152, lb = 0.0722;
    final sr = (1 - s) * lr, sg = (1 - s) * lg, sb = (1 - s) * lb;
    return ui.ColorFilter.matrix(<double>[
      (sr + s) * b, sg * b, sb * b, 0, 0,
      sr * b, (sg + s) * b, sb * b, 0, 0,
      sr * b, sg * b, (sb + s) * b, 0, 0,
      0, 0, 0, 1, 0,
    ]);
  }
}

RRect _rrect(BorderRadius radius, Size size) => radius.toRRect(Offset.zero & size).scaleRadii();

/// Paints box shadows only OUTSIDE the rounded rect so translucent glass is
/// not darkened from below (CSS box-shadow semantics).
class _OuterShadowPainter extends CustomPainter {
  _OuterShadowPainter({required this.radius, required this.shadows});

  final BorderRadius radius;
  final List<BoxShadow> shadows;

  @override
  void paint(Canvas canvas, Size size) {
    if (shadows.isEmpty || size.isEmpty) return;
    final rrect = _rrect(radius, size);
    final outside = Path()
      ..fillType = PathFillType.evenOdd
      ..addRect(rrect.outerRect.inflate(80))
      ..addRRect(rrect);
    canvas.save();
    canvas.clipPath(outside);
    for (final s in shadows) {
      final paint = s.toPaint();
      canvas.drawRRect(rrect.shift(s.offset).inflate(s.spreadRadius), paint);
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_OuterShadowPainter oldDelegate) =>
      oldDelegate.radius != radius || !listEquals(oldDelegate.shadows, shadows);
}

/// Layer 3: adaptive tint + soft top sheen.
class _GlassFillPainter extends CustomPainter {
  _GlassFillPainter({required this.radius, required this.tint, this.sheen});

  final BorderRadius radius;
  final Color tint;
  final Color? sheen;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rrect = _rrect(radius, size);
    canvas.drawRRect(rrect, Paint()..color = tint);
    final s = sheen;
    if (s != null) {
      final rect = Offset.zero & size;
      final paint = Paint()
        ..shader = RadialGradient(
          center: const Alignment(-0.4, -1.0),
          radius: 1.2,
          colors: <Color>[s, s.withValues(alpha: 0)],
          stops: const <double>[0, 0.55],
        ).createShader(rect);
      canvas.drawRRect(rrect, paint);
    }
  }

  @override
  bool shouldRepaint(_GlassFillPainter oldDelegate) =>
      oldDelegate.radius != radius || oldDelegate.tint != tint || oldDelegate.sheen != sheen;
}

@immutable
class _ShaderSpec {
  const _ShaderSpec({required this.dpr, required this.tokens, required this.isDark, required this.pressBoost});
  final double dpr;
  final GlassMaterialTokens tokens;
  final bool isDark;
  final double pressBoost;

  @override
  bool operator ==(Object other) =>
      other is _ShaderSpec &&
      other.dpr == dpr &&
      other.tokens == tokens &&
      other.isDark == isDark &&
      other.pressBoost == pressBoost;

  @override
  int get hashCode => Object.hash(dpr, tokens, isDark, pressBoost);
}

/// Layers 2 + 4: optional refraction shader overlay and the 1px Fresnel
/// gradient rim (bright top-left, clear middle, ambient bottom-right).
class _GlassRimPainter extends CustomPainter {
  _GlassRimPainter({
    required this.radius,
    required this.top,
    required this.mid,
    required this.bottom,
    required this.hairline,
    required this.pressBoost,
    this.shader,
  });

  final BorderRadius radius;
  final Color top;
  final Color mid;
  final Color bottom;
  final Color hairline;
  final double pressBoost;
  final _ShaderSpec? shader;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rrect = _rrect(radius, size);
    final spec = shader;
    if (spec != null) {
      final s = LiquidGlassShader.createShader(
        logicalSize: size,
        dpr: spec.dpr,
        logicalRadius: rrect.tlRadiusX,
        tokens: spec.tokens,
        isDark: spec.isDark,
        pressBoost: spec.pressBoost,
      );
      if (s != null) {
        canvas.drawRect(Offset.zero & size, Paint()..shader = s);
        s.dispose();
      }
    }
    // Crisp 0.5px outer ceramic hairline matching mockup `--glass-inset` so light
    // capsules stay clearly defined over `#FCFCFC` canvas without heavy shadows.
    canvas.drawRRect(
      rrect.deflate(0.25),
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 0.5
        ..color = hairline,
    );
    final boost = pressBoost.clamp(0.0, 1.0);
    final topColor = Color.lerp(top, const Color(0xFFFFFFFF), boost * 0.4)!;
    final rect = Offset.zero & size;
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1
      ..shader = LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: <Color>[topColor, mid, mid, bottom],
        stops: const <double>[0, 0.38, 0.62, 1],
      ).createShader(rect);
    canvas.drawRRect(rrect.deflate(0.75), paint);
  }

  @override
  bool shouldRepaint(_GlassRimPainter oldDelegate) =>
      oldDelegate.radius != radius ||
      oldDelegate.top != top ||
      oldDelegate.mid != mid ||
      oldDelegate.bottom != bottom ||
      oldDelegate.hairline != hairline ||
      oldDelegate.pressBoost != pressBoost ||
      oldDelegate.shader != shader;
}
