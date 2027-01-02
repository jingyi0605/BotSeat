import 'dart:math' as math;

import 'package:flutter/physics.dart';
import 'package:flutter/widgets.dart';

import 'glass_budget_guard.dart';
import 'glass_quality_controller.dart';
import 'haptics.dart';
import 'liquid_glass_surface.dart';
import 'responsive_layout.dart';
import 'theme_tokens.dart';

/// Presents a spring-physics, multi-detent, draggable liquid glass sheet.
///
/// * [detents] are fractions of the available height, ascending
///   (default 0.45 / 0.78 / 0.94).
/// * With [scaleBackground] the page below (a [SpatialDepthPageRoute] /
///   `SymmetricDrawerPageRoute`) recedes: scale 0.955, 24dp corners.
/// * The sheet surface counts against the opener screen's glass budget.
Future<T?> showLiquidGlassSheet<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  List<double> detents = const <double>[0.45, 0.78, 0.94],
  int initialDetent = 0,
  bool scaleBackground = true,
  bool isDismissible = true,
  bool showHandle = true,
  bool useRootNavigator = false,
  double? maxTabletWidth,
  String? barrierLabel,
  RouteSettings? settings,
}) {
  assert(detents.isNotEmpty, 'At least one detent is required');
  final theme = BotSeatTheme.maybeOf(context);
  final quality = GlassQualityScope.dataOf(context);
  final registry = GlassBudgetScope.maybeOf(context);
  return Navigator.of(context, rootNavigator: useRootNavigator).push<T>(
    LiquidGlassSheetRoute<T>(
      builder: builder,
      detents: (List<double>.of(detents)..sort()),
      initialDetent: initialDetent.clamp(0, detents.length - 1),
      scaleBackground: scaleBackground,
      isDismissible: isDismissible,
      showHandle: showHandle,
      maxTabletWidth: maxTabletWidth,
      capturedTheme: theme,
      capturedQuality: quality,
      budgetRegistry: registry,
      barrierLabel: barrierLabel ?? 'Dismiss',
      settings: settings,
    ),
  );
}

/// Popup route backing [showLiquidGlassSheet].
class LiquidGlassSheetRoute<T> extends PopupRoute<T> {
  LiquidGlassSheetRoute({
    required this.builder,
    required this.detents,
    required this.initialDetent,
    required this.scaleBackground,
    required this.isDismissible,
    required this.showHandle,
    required String barrierLabel,
    this.maxTabletWidth,
    this.capturedTheme,
    this.capturedQuality,
    this.budgetRegistry,
    super.settings,
  }) : _barrierLabel = barrierLabel;

  final WidgetBuilder builder;
  final List<double> detents;
  final int initialDetent;
  final bool scaleBackground;
  final bool isDismissible;
  final bool showHandle;
  final double? maxTabletWidth;
  final BotSeatThemeData? capturedTheme;
  final GlassQualityData? capturedQuality;
  final GlassBudgetRegistry? budgetRegistry;
  final String _barrierLabel;

  @override
  Color? get barrierColor => (capturedTheme ?? BotSeatThemeData.fallback).glass.scrim;

  @override
  bool get barrierDismissible => isDismissible;

  @override
  String? get barrierLabel => _barrierLabel;

  @override
  Duration get transitionDuration =>
      (capturedQuality?.reduceMotion ?? false) ? const Duration(milliseconds: 90) : const Duration(milliseconds: 420);

  @override
  Duration get reverseTransitionDuration =>
      (capturedQuality?.reduceMotion ?? false) ? const Duration(milliseconds: 90) : const Duration(milliseconds: 300);

  @override
  Widget buildPage(BuildContext context, Animation<double> animation, Animation<double> secondaryAnimation) {
    Widget sheet = _LiquidGlassSheet<T>(route: this);
    final theme = capturedTheme;
    if (theme != null) sheet = BotSeatTheme(data: theme, child: sheet);
    return sheet;
  }

  @override
  Widget buildTransitions(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
    Widget child,
  ) =>
      child;
}

class _LiquidGlassSheet<T> extends StatefulWidget {
  const _LiquidGlassSheet({required this.route});

  final LiquidGlassSheetRoute<T> route;

  @override
  State<_LiquidGlassSheet<T>> createState() => _LiquidGlassSheetState<T>();
}

class _LiquidGlassSheetState<T> extends State<_LiquidGlassSheet<T>> with SingleTickerProviderStateMixin {
  late final AnimationController _extent =
      AnimationController.unbounded(vsync: this, value: widget.route.detents[widget.route.initialDetent]);
  late int _detentIndex = widget.route.initialDetent;
  double _rawExtent = 0;
  double _handleStretch = 0;
  double _height = 1;

  List<double> get _detents => widget.route.detents;

  @override
  void dispose() {
    _extent.dispose();
    super.dispose();
  }

  bool get _reduceMotion => widget.route.capturedQuality?.reduceMotion ?? GlassQualityScope.reduceMotionOf(context);

  void _onDragStart(DragStartDetails d) {
    _extent.stop();
    _rawExtent = _extent.value;
  }

  void _onDragUpdate(DragUpdateDetails d) {
    _rawExtent -= d.delta.dy / _height;
    final maxD = _detents.last;
    final display = _rawExtent > maxD ? maxD + (_rawExtent - maxD) * 0.35 : _rawExtent;
    _extent.value = math.max(0.0, display);
    setState(() => _handleStretch = math.min(0.4, d.delta.dy.abs() / 40));
  }

  void _onDragEnd(DragEndDetails d) {
    setState(() => _handleStretch = 0);
    final vy = d.velocity.pixelsPerSecond.dy; // positive = downward
    final current = _extent.value;
    final minD = _detents.first;
    if (widget.route.isDismissible && (vy > 900 && current <= minD + 0.02 || current < minD * 0.6)) {
      Navigator.of(context).maybePop();
      return;
    }
    var target = 0;
    if (vy.abs() > 500) {
      if (vy < 0) {
        target = _detents.indexWhere((e) => e > current + 0.01);
        if (target < 0) target = _detents.length - 1;
      } else {
        target = _detents.lastIndexWhere((e) => e < current - 0.01);
        if (target < 0) {
          if (widget.route.isDismissible) {
            Navigator.of(context).maybePop();
            return;
          }
          target = 0;
        }
      }
    } else {
      var best = double.infinity;
      for (var i = 0; i < _detents.length; i++) {
        final dist = (_detents[i] - current).abs();
        if (dist < best) {
          best = dist;
          target = i;
        }
      }
    }
    snapTo(target, velocity: -vy / _height);
  }

  void snapTo(int index, {double velocity = 0}) {
    if (index != _detentIndex) playHaptic(HapticEffect.drawerSnap);
    _detentIndex = index;
    final target = _detents[index];
    if (_reduceMotion) {
      _extent.value = target;
      return;
    }
    _extent.animateWith(SpringSimulation(BotSeatSprings.sheet, _extent.value, target, velocity));
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final route = widget.route;
    final safeBottom = MediaQuery.paddingOf(context).bottom;
    final keyboardBottom = MediaQuery.viewInsetsOf(context).bottom;
    final sheetBottomPadding = math.max(keyboardBottom, safeBottom);
    final quality = route.capturedQuality;
    return LayoutBuilder(
      builder: (context, constraints) {
        _height = math.max(1, constraints.maxHeight);
        return AnimatedBuilder(
          animation: Listenable.merge(<Listenable>[route.animation!, _extent]),
          builder: (context, _) {
            final raw = route.animation!.value;
            final reduce = _reduceMotion;
            final presentation = reduce ? 1.0 : Curves.easeOutCubic.transform(raw.clamp(0.0, 1.0));
            // Below the lowest detent the sheet slides down instead of
            // shrinking, so its content never has to re-layout at tiny sizes.
            final minD = _detents.first;
            final ext = _extent.value;
            final height = _height * ext.clamp(minD, 1.0);
            final dragDown = ext < minD ? (minD - ext) * _height : 0.0;
            final isTabletWide = constraints.maxWidth >= BotSeatLayoutMetrics.kMediumBreakpoint;
            final sheetWidth = isTabletWide
                ? math.min(constraints.maxWidth - 48, route.maxTabletWidth ?? 560.0)
                : constraints.maxWidth;
            final sheetRadius = isTabletWide
                ? BorderRadius.circular(BotSeatMetrics.overlayRadius)
                : const BorderRadius.vertical(top: Radius.circular(BotSeatMetrics.overlayRadius));
            final outerBottomGap = isTabletWide ? math.max(16.0, keyboardBottom > 0 ? keyboardBottom + 12.0 : safeBottom + 16.0) : 0.0;
            final effectiveHeight = isTabletWide
                ? math.min(height, math.max(220.0, _height - outerBottomGap - 48.0))
                : height;
            Widget sheet = Padding(
              padding: EdgeInsets.only(bottom: outerBottomGap),
              child: SizedBox(
                height: effectiveHeight,
                width: sheetWidth,
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onVerticalDragStart: _onDragStart,
                  onVerticalDragUpdate: _onDragUpdate,
                  onVerticalDragEnd: _onDragEnd,
                  child: LiquidGlassSurface(
                    key: const ValueKey<String>('liquid-glass-sheet'),
                    tier: GlassTier.overlay,
                    borderRadius: sheetRadius,
                    budgetRegistry: route.budgetRegistry,
                    qualityOverride: quality?.quality,
                    debugLabel: 'liquid-glass-sheet',
                    child: Padding(
                      padding: EdgeInsets.only(bottom: isTabletWide ? 8 : sheetBottomPadding),
                    child: Column(
                      children: <Widget>[
                        if (route.showHandle)
                          SizedBox(
                            height: 22,
                            child: Center(
                              child: Container(
                                key: const ValueKey<String>('liquid-glass-sheet-handle'),
                                width: BotSeatMetrics.sheetHandleWidth * (1 + _handleStretch),
                                height: BotSeatMetrics.sheetHandleHeight,
                                decoration: BoxDecoration(
                                  color: theme.palette.muted.withValues(alpha: 0.45),
                                  borderRadius: BorderRadius.circular(3),
                                ),
                              ),
                            ),
                          ),
                        Expanded(child: Builder(builder: route.builder)),
                      ],
                    ),
                  ),
                  ),
                ),
              ),
            );
            if (reduce) {
              sheet = Transform.translate(
                offset: Offset(0, dragDown),
                child: Opacity(opacity: raw.clamp(0.0, 1.0), child: sheet),
              );
            } else {
              sheet =
                  Transform.translate(offset: Offset(0, (1 - presentation) * (height + 24) + dragDown), child: sheet);
            }
            return Align(alignment: Alignment.bottomCenter, child: sheet);
          },
        );
      },
    );
  }
}
