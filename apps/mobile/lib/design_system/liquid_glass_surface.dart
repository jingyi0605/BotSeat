import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/rendering.dart';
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
/// start. The shader runs as a real backdrop filter (`ImageFilter.shader`)
/// composed over a light blur, so the engine binds the actual blurred
/// backdrop to `uBackgroundTex`. Surfaces degrade gracefully to blur + colour
/// matrix + tint + gradient rim before (or without) it.
abstract final class LiquidGlassShader {
  static const String assetKey = 'shaders/liquid_glass.frag';

  /// Index of the first app-owned float uniform; `uSize` (0..1) is bound by
  /// the engine when used through [ui.ImageFilter.shader].
  static const int firstAppUniform = 2;

  static ui.FragmentProgram? _program;
  static Future<bool>? _loading;
  static bool _enabled = true;

  static bool get isReady => _enabled && _program != null;

  /// Whether the real refraction backdrop path can run (Impeller only).
  static bool get backdropSupported => isReady && ui.ImageFilter.isShaderFilterSupported;

  static Future<bool> preload() => _loading ??= _load();

  static Future<bool> _load() async {
    try {
      _program = await ui.FragmentProgram.fromAsset(assetKey);
      return true;
    } catch (error) {
      debugPrint('[LiquidGlassShader] shader unavailable, using blur-only glass: $error');
      return false;
    }
  }

  /// Globally disables the shader (diagnostics / golden tests).
  static set enabled(bool value) => _enabled = value;

  @visibleForTesting
  static void debugReset() {
    _program = null;
    _loading = null;
    _enabled = true;
  }

  /// Creates a configured backdrop shader for a glass rect in PHYSICAL px.
  ///
  /// Floats start at [firstAppUniform] (engine binds `uSize`); the sampler is
  /// bound by the engine to the blurred backdrop, so it is NOT set here.
  static ui.FragmentShader? createBackdropShader({
    required Rect physicalRect,
    required double dpr,
    required double physicalRadius,
    required GlassMaterialTokens tokens,
    required bool isDark,
    required Color tint,
    double pressBoost = 0,
  }) {
    final program = _program;
    if (!isReady || program == null) return null;
    final shader = program.fragmentShader();
    final radius = physicalRadius.clamp(0.0, physicalRect.shortestSide / 2);
    var i = firstAppUniform;
    shader
      ..setFloat(i++, dpr) // uDpr
      ..setFloat(i++, physicalRect.left) // uRectOrigin.x
      ..setFloat(i++, physicalRect.top) // uRectOrigin.y
      ..setFloat(i++, physicalRect.width) // uRectSize.x
      ..setFloat(i++, physicalRect.height) // uRectSize.y
      ..setFloat(i++, radius) // uRadius
      ..setFloat(i++, tokens.rimWidthLogical * dpr) // uRimWidth
      ..setFloat(i++, tokens.refractionStrength) // uRefractionStrength
      ..setFloat(i++, tokens.chromaticAberration) // uChromaticAberration
      ..setFloat(i++, tokens.specularAngle) // uSpecularAngle
      ..setFloat(i++, tokens.rimHighlightAlpha) // uRimHighlightAlpha
      ..setFloat(i++, tint.r) // uTintColor.r
      ..setFloat(i++, tint.g) // uTintColor.g
      ..setFloat(i++, tint.b) // uTintColor.b
      ..setFloat(i++, tint.a) // uTintColor.a
      ..setFloat(i++, tokens.saturation) // uSaturation
      ..setFloat(i++, tokens.brightnessScale) // uBrightness
      ..setFloat(i++, isDark ? 1.0 : 0.0) // uIsDark
      ..setFloat(i++, pressBoost.clamp(0.0, 1.0)); // uPressBoost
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
  final _GlassGeometryHandle _geometry = _GlassGeometryHandle();
  GlassBudgetRegistry? _registered;
  Animation<double>? _routeAnim;
  Animation<double>? _routeSecondary;
  ScrollPosition? _scrollPosition;
  Listenable? _routeListenable;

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
    _geometry.dispose();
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
    final shared = GlassSharedBackdropMarker.isInside(context);
    final hairline = theme.isDark ? const Color(0x14FFFFFF) : const Color(0x0D000000);
    // Real refraction: the shader IS the backdrop filter (floating tier only).
    final liquid = full && !overlay && LiquidGlassShader.backdropSupported;

    final Widget painted;
    final ImageFilterConfig filterConfig;
    if (liquid) {
      painted = CustomPaint(
        // The shader already tints/grades the backdrop: paint only the sheen.
        painter: _GlassFillPainter(radius: radius, sheen: g.sheen),
        foregroundPainter: _GlassRimPainter(radius: radius, hairline: hairline),
        child: content,
      );
      filterConfig = _LiquidGlassFilterConfig(
        geometry: _geometry,
        tokens: g,
        isDark: theme.isDark,
        tint: widget.tintOverride ?? (widget.strong ? g.shaderTintStrong : g.shaderTint),
        dpr: MediaQuery.maybeDevicePixelRatioOf(context) ?? 3.0,
        pressBoost: widget.pressBoost,
        logicalRadius: radius.topLeft.x,
        fallback: _fallbackFilter(g, full: full, overlay: overlay),
      );
    } else {
      painted = CustomPaint(
        painter: _GlassFillPainter(
          radius: radius,
          tint: widget.tintOverride ??
              (overlay ? g.overlayTint : (widget.strong ? g.floatingTintStrong : g.floatingTint)),
          sheen: full ? g.sheen : null,
        ),
        foregroundPainter: _GlassRimPainter(
          radius: radius,
          hairline: hairline,
          gradient: _RimGradient(top: g.rimTop, mid: g.rimMid, bottom: g.rimBottom, pressBoost: widget.pressBoost),
        ),
        child: content,
      );
      filterConfig = ImageFilterConfig(_fallbackFilter(g, full: full, overlay: overlay));
    }

    final Widget probed =
        liquid ? _GlassGeometry(handle: _geometry, repaint: _routeAnimation(context), child: painted) : painted;
    final backdrop = shared
        ? BackdropFilter.grouped(filterConfig: filterConfig, child: probed)
        : BackdropFilter(filterConfig: filterConfig, child: probed);

    return CustomPaint(
      key: ValueKey<String>(full ? 'liquid-glass-full' : 'liquid-glass-frosted'),
      painter: _OuterShadowPainter(radius: radius, shadows: shadows),
      child: ClipRRect(borderRadius: radius, child: backdrop),
    );
  }

  /// Blur + saturation/brightness matrix used when the shader path is off.
  static ui.ImageFilter _fallbackFilter(GlassMaterialTokens g, {required bool full, required bool overlay}) {
    final sigma = full ? (overlay ? g.overlaySigma : g.floatingSigma) : g.frostedSigma;
    final blur = ui.ImageFilter.blur(sigmaX: sigma, sigmaY: sigma, tileMode: TileMode.mirror);
    return full ? ui.ImageFilter.compose(outer: _saturationFilter(g.saturation, g.brightnessScale), inner: blur) : blur;
  }

  /// Repaints the geometry probe while the enclosing route transitions (and
  /// while an enclosing scrollable moves, whose repaint boundaries would
  /// otherwise shift the surface without repainting it) so the refracted rect
  /// stays locked to the surface's on-screen position.
  Listenable? _routeAnimation(BuildContext context) {
    final route = ModalRoute.of(context);
    final animation = route?.animation;
    final secondary = route?.secondaryAnimation;
    final scroll = Scrollable.maybeOf(context)?.position;
    if (identical(animation, _routeAnim) &&
        identical(secondary, _routeSecondary) &&
        identical(scroll, _scrollPosition)) {
      return _routeListenable;
    }
    _routeAnim = animation;
    _routeSecondary = secondary;
    _scrollPosition = scroll;
    final parts = <Listenable>[
      if (animation != null) animation,
      if (secondary != null) secondary,
      if (scroll != null) scroll,
    ];
    _routeListenable = parts.isEmpty ? null : Listenable.merge(parts);
    return _routeListenable;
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

/// Layer 3: adaptive tint (fallback path only) + soft top sheen.
class _GlassFillPainter extends CustomPainter {
  _GlassFillPainter({required this.radius, this.tint, this.sheen});

  final BorderRadius radius;
  final Color? tint;
  final Color? sheen;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rrect = _rrect(radius, size);
    final t = tint;
    if (t != null) canvas.drawRRect(rrect, Paint()..color = t);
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

/// Fallback 1px Fresnel gradient rim (bright top-left, clear middle, ambient
/// bottom-right).
@immutable
class _RimGradient {
  const _RimGradient({required this.top, required this.mid, required this.bottom, required this.pressBoost});
  final Color top;
  final Color mid;
  final Color bottom;
  final double pressBoost;

  @override
  bool operator ==(Object other) =>
      other is _RimGradient &&
      other.top == top &&
      other.mid == mid &&
      other.bottom == bottom &&
      other.pressBoost == pressBoost;

  @override
  int get hashCode => Object.hash(top, mid, bottom, pressBoost);
}

/// Layer 4: crisp 0.5px hairline, plus the gradient rim on the fallback path
/// (the backdrop shader draws its own specular rim).
class _GlassRimPainter extends CustomPainter {
  _GlassRimPainter({required this.radius, required this.hairline, this.gradient});

  final BorderRadius radius;
  final Color hairline;
  final _RimGradient? gradient;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rrect = _rrect(radius, size);
    // Crisp 0.5px outer ceramic hairline matching mockup `--glass-inset` so light
    // capsules stay clearly defined over `#FCFCFC` canvas without heavy shadows.
    canvas.drawRRect(
      rrect.deflate(0.25),
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 0.5
        ..color = hairline,
    );
    final g = gradient;
    if (g == null) return;
    final boost = g.pressBoost.clamp(0.0, 1.0);
    final topColor = Color.lerp(g.top, const Color(0xFFFFFFFF), boost * 0.4)!;
    final rect = Offset.zero & size;
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1
      ..shader = LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: <Color>[topColor, g.mid, g.mid, g.bottom],
        stops: const <double>[0, 0.38, 0.62, 1],
      ).createShader(rect);
    canvas.drawRRect(rrect.deflate(0.75), paint);
  }

  @override
  bool shouldRepaint(_GlassRimPainter oldDelegate) =>
      oldDelegate.radius != radius || oldDelegate.hairline != hairline || oldDelegate.gradient != gradient;
}

/// Mutable link between a surface's [_GlassGeometry] probe and its
/// [_LiquidGlassFilterConfig]; the probe registers its render box here.
class _GlassGeometryHandle {
  RenderBox? box;

  /// Last resolved inputs + filter, reused when nothing moved so the
  /// BackdropFilterLayer is not needlessly re-uploaded.
  Object? cacheKey;
  ui.ImageFilter? cachedFilter;

  /// Shader backing [cachedFilter]; owned by this handle.
  ui.FragmentShader? shader;

  /// Installs a freshly resolved filter. The replaced shader may still be
  /// referenced by the frame being built, so it is disposed after the frame.
  void install(Object key, ui.ImageFilter filter, ui.FragmentShader newShader) {
    final previous = shader;
    cacheKey = key;
    cachedFilter = filter;
    shader = newShader;
    if (previous != null && !identical(previous, newShader)) {
      WidgetsBinding.instance.addPostFrameCallback((_) => previous.dispose());
    }
  }

  /// Releases the current shader when the owning surface is disposed.
  void dispose() {
    shader?.dispose();
    shader = null;
    cachedFilter = null;
    cacheKey = null;
  }
}

/// Resolves the real refraction backdrop filter at paint time from the
/// surface's on-screen geometry (preserving press scale / transitions).
@immutable
class _LiquidGlassFilterConfig implements ImageFilterConfig {
  const _LiquidGlassFilterConfig({
    required this.geometry,
    required this.tokens,
    required this.isDark,
    required this.tint,
    required this.dpr,
    required this.pressBoost,
    required this.logicalRadius,
    required this.fallback,
  });

  final _GlassGeometryHandle geometry;
  final GlassMaterialTokens tokens;
  final bool isDark;
  final Color tint;
  final double dpr;
  final double pressBoost;
  final double logicalRadius;
  final ui.ImageFilter fallback;

  @override
  ui.ImageFilter resolve(ImageFilterContext context) {
    final box = geometry.box;
    if (!LiquidGlassShader.backdropSupported || box == null || !box.attached || !box.hasSize || box.size.isEmpty) {
      return fallback;
    }
    final transform = box.getTransformTo(null);
    final logical = MatrixUtils.transformRect(transform, Offset.zero & box.size);
    final scale = box.size.width > 0 ? logical.width / box.size.width : 1.0;
    final physical = Rect.fromLTRB(logical.left * dpr, logical.top * dpr, logical.right * dpr, logical.bottom * dpr);
    // Capsules use a huge radius; clamp to the half-height like the RRect does.
    final radius = math.min(box.size.shortestSide / 2, logicalRadius) * scale * dpr;
    final key = (physical, radius, tokens, isDark, tint, dpr, pressBoost);
    final cached = geometry.cachedFilter;
    if (cached != null && geometry.cacheKey == key) return cached;
    final shader = LiquidGlassShader.createBackdropShader(
      physicalRect: physical,
      dpr: dpr,
      physicalRadius: radius,
      tokens: tokens,
      isDark: isDark,
      tint: tint,
      pressBoost: pressBoost,
    );
    if (shader == null) return fallback;
    final filter = ui.ImageFilter.compose(
      outer: ui.ImageFilter.shader(shader),
      inner: ui.ImageFilter.blur(sigmaX: tokens.liquidSigma, sigmaY: tokens.liquidSigma, tileMode: TileMode.mirror),
    );
    geometry.install(key, filter, shader);
    return filter;
  }

  @override
  ui.ImageFilter? get filter => null;

  @override
  String get debugShortDescription => 'liquidGlass';

  @override
  bool operator ==(Object other) =>
      other is _LiquidGlassFilterConfig &&
      identical(other.geometry, geometry) &&
      other.tokens == tokens &&
      other.isDark == isDark &&
      other.tint == tint &&
      other.dpr == dpr &&
      other.pressBoost == pressBoost &&
      other.logicalRadius == logicalRadius;

  @override
  int get hashCode => Object.hash(geometry, tokens, isDark, tint, dpr, pressBoost, logicalRadius);

  @override
  String toString() => 'ImageFilterConfig.$debugShortDescription';
}

/// Zero-cost render probe placed inside the BackdropFilter: exposes its box
/// to the filter config and repaints (re-resolving the filter) whenever the
/// optional [repaint] listenable ticks, e.g. during route transitions.
class _GlassGeometry extends SingleChildRenderObjectWidget {
  const _GlassGeometry({required this.handle, this.repaint, super.child});

  final _GlassGeometryHandle handle;
  final Listenable? repaint;

  @override
  _RenderGlassGeometry createRenderObject(BuildContext context) =>
      _RenderGlassGeometry(handle: handle, repaint: repaint);

  @override
  void updateRenderObject(BuildContext context, _RenderGlassGeometry renderObject) {
    renderObject
      ..handle = handle
      ..repaint = repaint;
  }
}

class _RenderGlassGeometry extends RenderProxyBox {
  _RenderGlassGeometry({required _GlassGeometryHandle handle, Listenable? repaint})
      : _handle = handle,
        _repaint = repaint;

  _GlassGeometryHandle _handle;
  set handle(_GlassGeometryHandle value) {
    if (identical(value, _handle)) return;
    if (identical(_handle.box, this)) _handle.box = null;
    _handle = value;
    if (attached) _handle.box = this;
    markNeedsPaint();
  }

  Listenable? _repaint;
  set repaint(Listenable? value) {
    if (identical(value, _repaint)) return;
    if (attached) _repaint?.removeListener(markNeedsPaint);
    _repaint = value;
    if (attached) _repaint?.addListener(markNeedsPaint);
  }

  @override
  void attach(PipelineOwner owner) {
    super.attach(owner);
    _handle.box = this;
    _repaint?.addListener(markNeedsPaint);
  }

  @override
  void detach() {
    _repaint?.removeListener(markNeedsPaint);
    if (identical(_handle.box, this)) _handle.box = null;
    super.detach();
  }
}
