import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:flutter/physics.dart';
import 'package:flutter/widgets.dart';

import 'glass_quality_controller.dart';
import 'haptics.dart';
import 'liquid_glass_sheet.dart';
import 'theme_tokens.dart';

/// Direction a page enters from.
enum SpatialEntrySide { right, left }

/// Shared push / pop + depth transition used by every BotSeat page route:
/// the new page slides in from [side]; the page below recedes (scale 0.96,
/// 24dp corners, slight dim). Reduced motion collapses to a short fade;
/// `frostedLite` drops the depth scale.
class SpatialDepthTransition extends StatelessWidget {
  const SpatialDepthTransition({
    super.key,
    required this.primary,
    required this.secondary,
    required this.child,
    this.side = SpatialEntrySide.right,
    this.linear = false,
  });

  final Animation<double> primary;
  final Animation<double> secondary;
  final Widget child;
  final SpatialEntrySide side;

  /// True while a user gesture drives the route (no easing).
  final bool linear;

  static const double recededScale = 0.96;

  @override
  Widget build(BuildContext context) {
    final data = GlassQualityScope.dataOf(context);
    final theme = BotSeatTheme.of(context);
    if (data.reduceMotion) {
      return FadeTransition(opacity: primary, child: child);
    }
    final begin = side == SpatialEntrySide.right ? const Offset(1, 0) : const Offset(-1, 0);
    final slide = linear
        ? primary
        : CurvedAnimation(parent: primary, curve: Curves.easeOutCubic, reverseCurve: Curves.easeInCubic);
    final depthScale = data.usesDepthScale;
    return AnimatedBuilder(
      animation: secondary,
      child: SlideTransition(
        position: Tween<Offset>(begin: begin, end: Offset.zero).animate(slide),
        child: child,
      ),
      builder: (context, child) {
        final t = Curves.easeOut.transform(secondary.value.clamp(0.0, 1.0));
        if (t == 0) return child!;
        final scale = depthScale ? 1 - (1 - recededScale) * t : 1.0;
        final radius = depthScale ? 24.0 * t : 0.0;
        return Transform.scale(
          key: const ValueKey<String>('spatial-depth-recede'),
          scale: scale,
          child: ClipRRect(
            borderRadius: BorderRadius.circular(radius),
            child: Stack(
              fit: StackFit.passthrough,
              children: <Widget>[
                // While the recede animates, paint the page from a raster snapshot: scaling live text
                // makes Impeller rasterize every glyph again at each intermediate scale.
                if (depthScale) _RecedeSnapshot(animation: secondary, child: child!) else child!,
                Positioned.fill(
                  child: IgnorePointer(
                    child: ColoredBox(color: Color.fromRGBO(0, 0, 0, (theme.isDark ? 0.28 : 0.14) * t)),
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

/// Snapshots [child] into an image while [animation] is running, so the depth recede scales a
/// bitmap instead of re-rendering the live page (and its text) at every frame. When the animation
/// settles (e.g. a sheet stays open over a receded page) the live page is painted again.
class _RecedeSnapshot extends StatefulWidget {
  const _RecedeSnapshot({required this.animation, required this.child});

  final Animation<double> animation;
  final Widget child;

  @override
  State<_RecedeSnapshot> createState() => _RecedeSnapshotState();
}

class _RecedeSnapshotState extends State<_RecedeSnapshot> {
  final SnapshotController _snapshot = SnapshotController();

  @override
  void initState() {
    super.initState();
    widget.animation.addStatusListener(_onStatus);
    _onStatus(widget.animation.status);
  }

  @override
  void didUpdateWidget(_RecedeSnapshot oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.animation != widget.animation) {
      oldWidget.animation.removeStatusListener(_onStatus);
      widget.animation.addStatusListener(_onStatus);
      _onStatus(widget.animation.status);
    }
  }

  void _onStatus(AnimationStatus status) {
    _snapshot.allowSnapshotting = status.isAnimating;
  }

  @override
  void dispose() {
    widget.animation.removeStatusListener(_onStatus);
    _snapshot.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return SnapshotWidget(controller: _snapshot, mode: SnapshotMode.permissive, child: widget.child);
  }
}

/// Base class: page route with the spatial depth transition, edge swipe back
/// (iOS style, from the leading edge) and depth recession under sheets.
abstract class _SpatialRouteBase<T> extends PageRoute<T> {
  _SpatialRouteBase({super.settings, super.fullscreenDialog});

  SpatialEntrySide get entrySide;

  @override
  Color? get barrierColor => null;

  @override
  String? get barrierLabel => null;

  @override
  bool get maintainState => true;

  @override
  Duration get transitionDuration => const Duration(milliseconds: 420);

  @override
  Duration get reverseTransitionDuration => const Duration(milliseconds: 320);

  @override
  bool canTransitionTo(TransitionRoute<dynamic> nextRoute) {
    if (nextRoute is LiquidGlassSheetRoute) return nextRoute.scaleBackground;
    return nextRoute is PageRoute && !nextRoute.fullscreenDialog;
  }

  bool get _gestureEnabled =>
      !isFirst && !willHandlePopInternally && !fullscreenDialog && !(navigator?.userGestureInProgress ?? true);

  AnimationController get _controller => controller!;

  void _gestureStart() => navigator?.didStartUserGesture();

  /// [delta] is the progress change (positive = towards closing).
  void _gestureUpdate(double delta) {
    _controller.value = (_controller.value - delta).clamp(0.0, 1.0);
  }

  void _gestureEnd(double velocity) {
    final nav = navigator;
    if (nav == null) return;
    final close = velocity > 1.0 || (velocity.abs() <= 1.0 && _controller.value < 0.5);
    if (close) {
      nav.pop();
      if (_controller.isAnimating) {
        _controller.animateBack(0, duration: const Duration(milliseconds: 260), curve: Curves.easeOut);
      }
    } else {
      _controller.animateTo(1, duration: const Duration(milliseconds: 260), curve: Curves.easeOut);
    }
    if (_controller.isAnimating) {
      late AnimationStatusListener listener;
      listener = (status) {
        nav.didStopUserGesture();
        _controller.removeStatusListener(listener);
      };
      _controller.addStatusListener(listener);
    } else {
      nav.didStopUserGesture();
    }
  }

  Widget buildContent(BuildContext context);

  /// Wraps the page with any page-level gesture (drawer return swipe).
  Widget decoratePage(BuildContext context, Widget page) => page;

  @override
  Widget buildPage(BuildContext context, Animation<double> animation, Animation<double> secondaryAnimation) {
    return Semantics(
      scopesRoute: true,
      explicitChildNodes: true,
      child: decoratePage(context, buildContent(context)),
    );
  }

  @override
  Widget buildTransitions(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
    Widget child,
  ) {
    final linear = navigator?.userGestureInProgress ?? false;
    final transitioned = SpatialDepthTransition(
      primary: animation,
      secondary: secondaryAnimation,
      side: entrySide,
      linear: linear,
      child: child,
    );
    if (entrySide != SpatialEntrySide.right) return transitioned;
    return _EdgeBackSwipe(
      enabledCallback: () => _gestureEnabled,
      onStart: _gestureStart,
      onUpdate: _gestureUpdate,
      onEnd: _gestureEnd,
      child: transitioned,
    );
  }
}

/// Standard push route for every BotSeat page.
class SpatialDepthPageRoute<T> extends _SpatialRouteBase<T> {
  SpatialDepthPageRoute({required this.builder, super.settings, super.fullscreenDialog});

  final WidgetBuilder builder;

  @override
  SpatialEntrySide get entrySide => SpatialEntrySide.right;

  @override
  Widget buildContent(BuildContext context) => builder(context);
}

/// Which symmetric drawer a route represents.
enum DrawerSide {
  /// Settings: enters from the left; swipe left at its root to return.
  settings,

  /// Outcomes workspace: enters from the right; swipe right to return.
  outcomes,
}

/// Route used by [SymmetricDrawerHost] callbacks (directory ⇄ settings /
/// outcomes). The page root accepts the reverse horizontal swipe to return.
class SymmetricDrawerPageRoute<T> extends _SpatialRouteBase<T> {
  SymmetricDrawerPageRoute({required this.builder, required this.side, super.settings});

  final WidgetBuilder builder;
  final DrawerSide side;

  @override
  SpatialEntrySide get entrySide => side == DrawerSide.settings ? SpatialEntrySide.left : SpatialEntrySide.right;

  @override
  Widget buildContent(BuildContext context) => builder(context);

  @override
  Widget decoratePage(BuildContext context, Widget page) {
    return SymmetricDrawerHost(
      onSwipeRight: side == DrawerSide.outcomes ? () => navigator?.maybePop() : null,
      onSwipeLeft: side == DrawerSide.settings ? () => navigator?.maybePop() : null,
      child: page,
    );
  }
}

/// Symmetric horizontal drawer gesture (design.md §3.2.4). Drag right
/// ≥ 72dp (or fling > 600dp/s) → [onSwipeRight] (Settings); drag left →
/// [onSwipeLeft] (Outcomes). Vertical scrolling in [child] wins the gesture
/// arena for vertical moves, so the two never conflict. Crossing the
/// threshold plays one `selection` haptic.
class SymmetricDrawerHost extends StatefulWidget {
  const SymmetricDrawerHost({
    super.key,
    required this.child,
    this.onSwipeRight,
    this.onSwipeLeft,
    this.enabled = true,
    this.threshold = 72,
    this.velocityThreshold = 600,
  });

  /// Directory: open Settings.
  final VoidCallback? onSwipeRight;

  /// Directory: open Outcomes.
  final VoidCallback? onSwipeLeft;
  final Widget child;

  /// Disable while the directory is in search mode.
  final bool enabled;
  final double threshold;
  final double velocityThreshold;

  @override
  State<SymmetricDrawerHost> createState() => _SymmetricDrawerHostState();
}

class _SymmetricDrawerHostState extends State<SymmetricDrawerHost> with SingleTickerProviderStateMixin {
  late final AnimationController _offset = AnimationController.unbounded(vsync: this);
  double _dx = 0;
  bool _crossed = false;

  bool get _active => widget.enabled && (widget.onSwipeLeft != null || widget.onSwipeRight != null);

  @override
  void dispose() {
    _offset.dispose();
    super.dispose();
  }

  void _start(DragStartDetails d) {
    _offset.stop();
    _dx = 0;
    _crossed = false;
  }

  void _update(DragUpdateDetails d) {
    _dx += d.delta.dx;
    final allowed = (_dx > 0 && widget.onSwipeRight != null) || (_dx < 0 && widget.onSwipeLeft != null);
    final crossed = allowed && _dx.abs() >= widget.threshold;
    if (crossed && !_crossed) playHaptic(HapticEffect.selection);
    _crossed = crossed;
    if (!GlassQualityScope.reduceMotionOf(context)) {
      // Rubber-banded follow so the page hints at the drawer behind it.
      final follow = allowed ? _dx.sign * math.min(_dx.abs(), 160) * 0.22 : 0.0;
      _offset.value = follow;
    }
  }

  void _end(DragEndDetails d) {
    final v = d.velocity.pixelsPerSecond.dx;
    final fling = v.abs() > widget.velocityThreshold;
    final direction = fling ? v.sign : _dx.sign;
    final passed = _dx.abs() >= widget.threshold || (fling && direction == _dx.sign);
    if (passed) {
      if (direction > 0) {
        widget.onSwipeRight?.call();
      } else if (direction < 0) {
        widget.onSwipeLeft?.call();
      }
    }
    _dx = 0;
    _crossed = false;
    if (GlassQualityScope.reduceMotionOf(context)) {
      _offset.value = 0;
    } else {
      _offset.animateWith(SpringSimulation(BotSeatSprings.drawer, _offset.value, 0, 0));
    }
  }

  @override
  Widget build(BuildContext context) {
    if (!_active) return widget.child;
    return GestureDetector(
      behavior: HitTestBehavior.translucent,
      dragStartBehavior: DragStartBehavior.down,
      onHorizontalDragStart: _start,
      onHorizontalDragUpdate: _update,
      onHorizontalDragEnd: _end,
      onHorizontalDragCancel: () => _end(DragEndDetails(primaryVelocity: 0)),
      child: AnimatedBuilder(
        animation: _offset,
        child: widget.child,
        builder: (context, child) => Transform.translate(
          key: const ValueKey<String>('symmetric-drawer-offset'),
          offset: Offset(_offset.value, 0),
          child: child,
        ),
      ),
    );
  }
}

/// Leading-edge (20dp) swipe-back gesture for pushed pages.
class _EdgeBackSwipe extends StatefulWidget {
  const _EdgeBackSwipe({
    required this.child,
    required this.enabledCallback,
    required this.onStart,
    required this.onUpdate,
    required this.onEnd,
  });

  final Widget child;
  final bool Function() enabledCallback;
  final VoidCallback onStart;
  final ValueChanged<double> onUpdate;
  final ValueChanged<double> onEnd;

  @override
  State<_EdgeBackSwipe> createState() => _EdgeBackSwipeState();
}

class _EdgeBackSwipeState extends State<_EdgeBackSwipe> {
  bool _tracking = false;

  double _width(BuildContext context) => math.max(1, MediaQuery.sizeOf(context).width);

  @override
  Widget build(BuildContext context) {
    final isRtl = Directionality.maybeOf(context) == TextDirection.rtl;
    final sign = isRtl ? -1.0 : 1.0;
    return Stack(
      fit: StackFit.passthrough,
      children: <Widget>[
        widget.child,
        PositionedDirectional(
          start: 0,
          top: 0,
          bottom: 0,
          width: math.max(20, MediaQuery.viewPaddingOf(context).left + 20),
          child: GestureDetector(
            behavior: HitTestBehavior.translucent,
            onHorizontalDragStart: (_) {
              _tracking = widget.enabledCallback();
              if (_tracking) widget.onStart();
            },
            onHorizontalDragUpdate: (d) {
              if (_tracking) widget.onUpdate(sign * d.delta.dx / _width(context));
            },
            onHorizontalDragEnd: (d) {
              if (!_tracking) return;
              _tracking = false;
              widget.onEnd(sign * d.velocity.pixelsPerSecond.dx / _width(context));
            },
            onHorizontalDragCancel: () {
              if (!_tracking) return;
              _tracking = false;
              widget.onEnd(0);
            },
          ),
        ),
      ],
    );
  }
}
