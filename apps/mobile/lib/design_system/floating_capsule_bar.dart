import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:flutter/physics.dart';
import 'package:flutter/widgets.dart';

import 'glass_budget_guard.dart';
import 'glass_quality_controller.dart';
import 'haptics.dart';
import 'liquid_glass_surface.dart';
import 'theme_tokens.dart';

/// Tap target with a crisp spring press (scale 1.0 → 0.965) that also feeds
/// a 0..1 press boost to glass surfaces for the specular flash.
class GlassPressable extends StatefulWidget {
  const GlassPressable({
    super.key,
    required this.builder,
    this.onPressed,
    this.onLongPress,
    this.haptic = HapticEffect.lightTap,
    this.semanticLabel,
    this.pressedScale = 0.965,
    this.minSize = const Size.square(BotSeatMetrics.minTouchTarget),
  });

  final Widget Function(BuildContext context, double pressBoost) builder;
  final VoidCallback? onPressed;
  final VoidCallback? onLongPress;
  final HapticEffect? haptic;
  final String? semanticLabel;
  final double pressedScale;
  final Size minSize;

  @override
  State<GlassPressable> createState() => _GlassPressableState();
}

class _GlassPressableState extends State<GlassPressable> with SingleTickerProviderStateMixin {
  late final AnimationController _press = AnimationController.unbounded(vsync: this);

  void _animateTo(double target) {
    if (GlassQualityScope.reduceMotionOf(context)) {
      _press.value = target;
      return;
    }
    _press.animateWith(SpringSimulation(BotSeatSprings.press, _press.value, target, _press.velocity));
  }

  @override
  void dispose() {
    _press.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final enabled = widget.onPressed != null || widget.onLongPress != null;
    return Semantics(
      button: true,
      enabled: enabled,
      label: widget.semanticLabel,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: enabled ? (_) => _animateTo(1) : null,
        onTapCancel: enabled ? () => _animateTo(0) : null,
        onTapUp: enabled ? (_) => _animateTo(0) : null,
        onTap: widget.onPressed == null
            ? null
            : () {
                final effect = widget.haptic;
                if (effect != null) playHaptic(effect);
                widget.onPressed!();
              },
        onLongPress: widget.onLongPress == null
            ? null
            : () {
                playHaptic(HapticEffect.heavyImpact);
                widget.onLongPress!();
              },
        child: ConstrainedBox(
          constraints: BoxConstraints(minWidth: widget.minSize.width, minHeight: widget.minSize.height),
          child: AnimatedBuilder(
            animation: _press,
            builder: (context, _) {
              final t = _press.value.clamp(0.0, 1.2);
              final scale = 1 - (1 - widget.pressedScale) * t;
              return Transform.scale(scale: scale, child: widget.builder(context, t.clamp(0.0, 1.0)));
            },
          ),
        ),
      ),
    );
  }
}

/// Circular glass icon button (44×44). With `embedded: true` it renders as a
/// 40×40 plain icon inside a [GlassCapsuleGroup] and creates no glass itself.
class GlassIconCapsuleButton extends StatelessWidget {
  const GlassIconCapsuleButton({
    super.key,
    this.icon,
    this.child,
    this.onPressed,
    this.semanticLabel,
    this.badgeCount = 0,
    this.embedded = false,
    this.size,
    this.iconSize = 20,
    this.color,
    this.haptic = HapticEffect.lightTap,
  }) : assert(icon != null || child != null, 'Provide icon or child');

  final IconData? icon;
  final Widget? child;
  final VoidCallback? onPressed;
  final String? semanticLabel;
  final int badgeCount;
  final bool embedded;
  final double? size;
  final double iconSize;
  final Color? color;
  final HapticEffect? haptic;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final dimension = size ?? (embedded ? BotSeatMetrics.capsuleInnerButton : BotSeatMetrics.glassButton);
    final glyph = child ?? Icon(icon, size: iconSize, color: color ?? theme.palette.text);
    return GlassPressable(
      onPressed: onPressed,
      semanticLabel: semanticLabel,
      haptic: haptic,
      minSize:
          embedded ? Size(dimension, BotSeatMetrics.minTouchTarget) : const Size.square(BotSeatMetrics.minTouchTarget),
      builder: (context, boost) {
        Widget inner = SizedBox.square(dimension: dimension, child: Center(child: glyph));
        if (!embedded) {
          inner = LiquidGlassSurface(
            tier: GlassTier.floating,
            pressBoost: boost,
            width: dimension,
            height: dimension,
            debugLabel: 'icon-button',
            child: Center(child: glyph),
          );
        }
        if (badgeCount <= 0) return Center(child: inner);
        return Center(
          child: Stack(
            clipBehavior: Clip.none,
            children: <Widget>[
              inner,
              Positioned(top: 2, right: 2, child: NotificationBadge(count: badgeCount)),
            ],
          ),
        );
      },
    );
  }
}

/// Small red notification counter used on glass buttons.
class NotificationBadge extends StatelessWidget {
  const NotificationBadge({super.key, required this.count});

  final int count;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Container(
      constraints: const BoxConstraints(minWidth: 16),
      height: 16,
      padding: const EdgeInsets.symmetric(horizontal: 4.5),
      alignment: Alignment.center,
      decoration: BoxDecoration(
        color: theme.palette.notification,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(
          color: theme.isDark ? const Color(0xD91E1E1E) : const Color(0xBFFFFFFF),
          width: 2,
          strokeAlign: BorderSide.strokeAlignOutside,
        ),
      ),
      child: Text(
        count > 99 ? '99+' : '$count',
        style: theme.typography.badge.copyWith(fontSize: 10, fontWeight: uiWeight(FontWeight.w700)),
      ),
    );
  }
}

/// One glass capsule hosting several embedded buttons that share a single
/// backdrop sample (counts as ONE live blur surface).
class GlassCapsuleGroup extends StatelessWidget {
  const GlassCapsuleGroup(
      {super.key,
      required this.children,
      this.height = BotSeatMetrics.topBarHeight,
      this.debugLabel = 'capsule-group'});

  final List<Widget> children;
  final double height;
  final String debugLabel;

  @override
  Widget build(BuildContext context) {
    final quality = GlassQualityScope.of(context);
    return GlassSharedBackdrop(
      debugLabel: debugLabel,
      enabled: quality != GlassQuality.solidAccessible,
      child: LiquidGlassSurface(
        tier: GlassTier.floating,
        height: height,
        padding: const EdgeInsets.symmetric(horizontal: 3),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            for (var i = 0; i < children.length; i++) ...<Widget>[
              if (i > 0) const SizedBox(width: 1),
              children[i],
            ],
          ],
        ),
      ),
    );
  }
}

/// Glass title capsule: optional leading avatar, title and small subtitle.
class GlassTitlePill extends StatelessWidget {
  const GlassTitlePill({
    super.key,
    required this.title,
    this.subtitle,
    this.leading,
    this.onPressed,
    this.strong = false,
    this.centerSubtitle = false,
  });

  final String title;
  final Widget? subtitle;
  final Widget? leading;
  final VoidCallback? onPressed;
  final bool strong;
  final bool centerSubtitle;

  @override
  Widget build(BuildContext context) {
    final t = BotSeatTheme.of(context).typography;
    Widget text = Text(title, style: t.pageTitle, maxLines: 1, overflow: TextOverflow.ellipsis);
    if (subtitle != null) {
      text = Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: centerSubtitle ? CrossAxisAlignment.center : CrossAxisAlignment.start,
        children: <Widget>[
          text,
          const SizedBox(height: 1),
          DefaultTextStyle(style: t.pageSubtitle, maxLines: 1, overflow: TextOverflow.ellipsis, child: subtitle!),
        ],
      );
    }
    final pill = Padding(
      padding: EdgeInsets.only(left: leading == null ? 17 : 7, right: leading == null ? 17 : 15),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          if (leading != null) ...<Widget>[leading!, const SizedBox(width: 7)],
          Flexible(child: text),
        ],
      ),
    );
    return GlassPressable(
      onPressed: onPressed,
      semanticLabel: title,
      pressedScale: 0.98,
      builder: (context, boost) => LiquidGlassSurface(
        tier: GlassTier.floating,
        height: BotSeatMetrics.topBarHeight,
        strong: strong || floatingTopBarIsShrunk(context),
        pressBoost: boost,
        debugLabel: 'title-pill',
        child: Align(alignment: Alignment.centerLeft, widthFactor: 1, child: pill),
      ),
    );
  }
}

/// Text capsule button ("取消" / "保存"); `prominent` renders the solid
/// black / white primary capsule instead of glass.
class GlassTextCapsuleButton extends StatelessWidget {
  const GlassTextCapsuleButton(
      {super.key, required this.label, this.onPressed, this.prominent = false, this.leadingIcon});

  final String label;
  final VoidCallback? onPressed;
  final bool prominent;
  final IconData? leadingIcon;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final fg = prominent ? theme.palette.onPrimary : theme.palette.text;
    final content = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 15),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          if (leadingIcon != null) ...<Widget>[Icon(leadingIcon, size: 17, color: fg), const SizedBox(width: 5)],
          Text(label, style: theme.typography.button.copyWith(color: fg)),
        ],
      ),
    );
    return GlassPressable(
      onPressed: onPressed,
      semanticLabel: label,
      builder: (context, boost) {
        if (prominent) {
          return Container(
            height: BotSeatMetrics.topBarHeight,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: theme.palette.primary,
              borderRadius: BorderRadius.circular(999),
              boxShadow: const <BoxShadow>[BoxShadow(color: Color(0x29000000), blurRadius: 15, offset: Offset(0, 5))],
            ),
            child: content,
          );
        }
        return LiquidGlassSurface(
          tier: GlassTier.floating,
          height: BotSeatMetrics.topBarHeight,
          pressBoost: boost,
          debugLabel: 'text-capsule',
          child: Center(widthFactor: 1, child: content),
        );
      },
    );
  }
}

/// Floating top capsule bar (height 44, 14dp side insets, 6dp below the
/// status bar). All capsules in the row share ONE backdrop sample. The title
/// spring-shrinks (scale 1.0 → 0.94) and its tint strengthens after the
/// attached scroll view passes [shrinkThreshold].
class FloatingTopCapsuleBar extends StatefulWidget {
  const FloatingTopCapsuleBar({
    super.key,
    this.leading,
    this.title,
    this.trailing = const <Widget>[],
    this.centerTitle = false,
    this.scrollController,
    this.shrinkThreshold = 16,
    this.includeSafeArea = true,
  });

  final Widget? leading;

  /// Typically a [GlassTitlePill]. Receives the shrink animation via scale.
  final Widget? title;
  final List<Widget> trailing;
  final bool centerTitle;
  final ScrollController? scrollController;
  final double shrinkThreshold;
  final bool includeSafeArea;

  /// Scale applied to the title when fully shrunk.
  static const double shrunkScale = 0.94;

  @override
  State<FloatingTopCapsuleBar> createState() => FloatingTopCapsuleBarState();
}

class FloatingTopCapsuleBarState extends State<FloatingTopCapsuleBar> with SingleTickerProviderStateMixin {
  late final AnimationController _shrink = AnimationController.unbounded(vsync: this);
  bool _shrunk = false;

  /// Whether the bar is in its compact (scrolled) state.
  bool get isShrunk => _shrunk;

  @override
  void initState() {
    super.initState();
    widget.scrollController?.addListener(_onScroll);
  }

  @override
  void didUpdateWidget(FloatingTopCapsuleBar oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.scrollController != widget.scrollController) {
      oldWidget.scrollController?.removeListener(_onScroll);
      widget.scrollController?.addListener(_onScroll);
    }
  }

  @override
  void dispose() {
    widget.scrollController?.removeListener(_onScroll);
    _shrink.dispose();
    super.dispose();
  }

  void _onScroll() {
    final c = widget.scrollController;
    if (c == null || !c.hasClients) return;
    final offset = c.positions.isEmpty ? 0.0 : c.positions.first.pixels;
    setShrunk(offset > widget.shrinkThreshold);
  }

  /// Drives the shrink spring (also usable without a scroll controller).
  void setShrunk(bool value) {
    if (_shrunk == value) return;
    setState(() => _shrunk = value);
    final target = value ? 1.0 : 0.0;
    if (GlassQualityScope.reduceMotionOf(context)) {
      _shrink.value = target;
    } else {
      _shrink.animateWith(SpringSimulation(BotSeatSprings.capsule, _shrink.value, target, _shrink.velocity));
    }
  }

  @override
  Widget build(BuildContext context) {
    // viewPadding: unaffected by keyboard insets, so keyboard animation frames do not rebuild the bar.
    final safeTop = widget.includeSafeArea ? MediaQuery.viewPaddingOf(context).top : 0.0;
    final quality = GlassQualityScope.of(context);
    Widget? title = widget.title;
    if (title != null) {
      title = AnimatedBuilder(
        animation: _shrink,
        child: title,
        builder: (context, child) {
          final t = _shrink.value;
          final scale = 1 - (1 - FloatingTopCapsuleBar.shrunkScale) * t;
          return Transform.scale(
            key: const ValueKey<String>('floating-top-bar-title'),
            scale: scale,
            alignment: widget.centerTitle ? Alignment.center : Alignment.centerLeft,
            child: _ShrinkStrength(strong: t > 0.5, child: child!),
          );
        },
      );
    }

    final trailing = Row(
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        for (var i = 0; i < widget.trailing.length; i++) ...<Widget>[
          if (i > 0) const SizedBox(width: BotSeatMetrics.barGap),
          widget.trailing[i],
        ],
      ],
    );

    final Widget row;
    if (widget.centerTitle) {
      row = Stack(
        alignment: Alignment.center,
        children: <Widget>[
          if (title != null) Padding(padding: const EdgeInsets.symmetric(horizontal: 100), child: title),
          Row(
            children: <Widget>[
              if (widget.leading != null) widget.leading!,
              const Spacer(),
              trailing,
            ],
          ),
        ],
      );
    } else {
      row = Row(
        children: <Widget>[
          if (widget.leading != null) ...<Widget>[widget.leading!, const SizedBox(width: BotSeatMetrics.barGap)],
          Expanded(
            child: Align(alignment: Alignment.centerLeft, child: title ?? const SizedBox.shrink()),
          ),
          if (widget.trailing.isNotEmpty) ...<Widget>[const SizedBox(width: BotSeatMetrics.barGap), trailing],
        ],
      );
    }

    return GlassSharedBackdrop(
      debugLabel: 'top-capsule-bar',
      enabled: quality != GlassQuality.solidAccessible,
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          BotSeatMetrics.barSideInset,
          safeTop + BotSeatMetrics.topBarSafeGap,
          BotSeatMetrics.barSideInset,
          0,
        ),
        child: SizedBox(height: BotSeatMetrics.topBarHeight, child: row),
      ),
    );
  }
}

/// Lets a [GlassTitlePill] (or any descendant) know the bar is shrunk.
class _ShrinkStrength extends InheritedWidget {
  const _ShrinkStrength({required this.strong, required super.child});

  final bool strong;

  @override
  bool updateShouldNotify(_ShrinkStrength oldWidget) => oldWidget.strong != strong;
}

/// True when inside a shrunk [FloatingTopCapsuleBar] title slot.
bool floatingTopBarIsShrunk(BuildContext context) =>
    context.dependOnInheritedWidgetOfExactType<_ShrinkStrength>()?.strong ?? false;

/// Floating bottom row (height 48) with 14dp insets; children share ONE
/// backdrop sample (e.g. settings button + activity pill + compose button).
class FloatingBottomCapsuleBar extends StatelessWidget {
  const FloatingBottomCapsuleBar({
    super.key,
    required this.children,
    this.height = BotSeatMetrics.bottomBarHeight,
    this.includeSafeArea = true,
  });

  final List<Widget> children;
  final double height;
  final bool includeSafeArea;

  @override
  Widget build(BuildContext context) {
    // viewPadding: the bar stays behind the keyboard and does not rebuild on keyboard animation frames.
    final safeBottom = includeSafeArea ? MediaQuery.viewPaddingOf(context).bottom : 0.0;
    final quality = GlassQualityScope.of(context);
    return GlassSharedBackdrop(
      debugLabel: 'bottom-capsule-bar',
      enabled: quality != GlassQuality.solidAccessible,
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          BotSeatMetrics.barSideInset,
          0,
          BotSeatMetrics.barSideInset,
          safeBottom + BotSeatMetrics.bottomBarSafeGap,
        ),
        child: SizedBox(
          height: height,
          child: Row(
            children: <Widget>[
              for (var i = 0; i < children.length; i++) ...<Widget>[
                if (i > 0) const SizedBox(width: BotSeatMetrics.bottomBarGap),
                children[i],
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// Tab entry for [FloatingBottomTabCapsule].
@immutable
class GlassTabItem {
  const GlassTabItem({required this.icon, required this.label, this.semanticLabel});

  final IconData icon;
  final String label;
  final String? semanticLabel;
}

/// Floating bottom tab capsule (height 54) with a spring-driven liquid-drop
/// indicator that stretches while moving and follows horizontal drags.
class FloatingBottomTabCapsule extends StatefulWidget {
  const FloatingBottomTabCapsule({
    super.key,
    required this.items,
    required this.selectedIndex,
    required this.onChanged,
  }) : assert(items.length >= 2);

  final List<GlassTabItem> items;
  final int selectedIndex;
  final ValueChanged<int> onChanged;

  @override
  State<FloatingBottomTabCapsule> createState() => _FloatingBottomTabCapsuleState();
}

class _FloatingBottomTabCapsuleState extends State<FloatingBottomTabCapsule> with SingleTickerProviderStateMixin {
  late final AnimationController _position =
      AnimationController.unbounded(vsync: this, value: widget.selectedIndex.toDouble());
  double _itemWidth = 1;
  bool _dragging = false;

  @override
  void didUpdateWidget(FloatingBottomTabCapsule oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!_dragging && oldWidget.selectedIndex != widget.selectedIndex) {
      _springTo(widget.selectedIndex.toDouble());
    }
  }

  @override
  void dispose() {
    _position.dispose();
    super.dispose();
  }

  void _springTo(double target, [double velocity = 0]) {
    if (GlassQualityScope.reduceMotionOf(context)) {
      _position.value = target;
      return;
    }
    _position.animateWith(SpringSimulation(BotSeatSprings.capsule, _position.value, target, velocity));
  }

  void _select(int index) {
    if (index != widget.selectedIndex) {
      playHaptic(HapticEffect.selection);
      widget.onChanged(index);
    }
    _springTo(index.toDouble());
  }

  void _onDragStart(DragStartDetails d) {
    _dragging = true;
    _position.stop();
  }

  void _onDragUpdate(DragUpdateDetails d) {
    final max = (widget.items.length - 1).toDouble();
    _position.value = (_position.value + d.delta.dx / _itemWidth).clamp(-0.15, max + 0.15);
  }

  void _onDragEnd(DragEndDetails d) {
    _dragging = false;
    final velocity = d.velocity.pixelsPerSecond.dx / _itemWidth;
    final projected = _position.value + velocity * 0.12;
    final index = projected.round().clamp(0, widget.items.length - 1);
    if (index != widget.selectedIndex) {
      playHaptic(HapticEffect.selection);
      widget.onChanged(index);
    }
    _springTo(index.toDouble(), velocity);
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    const pad = 3.5;
    return LiquidGlassSurface(
      tier: GlassTier.floating,
      height: BotSeatMetrics.tabCapsuleHeight,
      debugLabel: 'bottom-tab-capsule',
      child: LayoutBuilder(
        builder: (context, constraints) {
          final count = widget.items.length;
          _itemWidth = math.max(1, (constraints.maxWidth - pad * 2) / count);
          return GestureDetector(
            behavior: HitTestBehavior.opaque,
            dragStartBehavior: DragStartBehavior.down,
            onHorizontalDragStart: _onDragStart,
            onHorizontalDragUpdate: _onDragUpdate,
            onHorizontalDragEnd: _onDragEnd,
            child: Stack(
              children: <Widget>[
                AnimatedBuilder(
                  animation: _position,
                  builder: (context, _) {
                    final v = _position.velocity.abs();
                    final stretch = 1 + math.min(0.35, v * 0.06);
                    final w = _itemWidth * stretch;
                    final left = pad + _position.value * _itemWidth - (w - _itemWidth) / 2;
                    return Positioned(
                      key: const ValueKey<String>('liquid-drop-indicator'),
                      left: left,
                      top: pad,
                      width: w,
                      height: BotSeatMetrics.tabItemHeight,
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: theme.accent.dropIndicator,
                          borderRadius: BorderRadius.circular(999),
                          border: Border(
                            top: BorderSide(
                              color: theme.isDark ? const Color(0x2EFFFFFF) : const Color(0xCCFFFFFF),
                              width: 0.5,
                            ),
                          ),
                        ),
                      ),
                    );
                  },
                ),
                Padding(
                  padding: const EdgeInsets.all(pad),
                  child: Row(
                    children: <Widget>[
                      for (var i = 0; i < count; i++)
                        Expanded(
                          child: _TabButton(
                            item: widget.items[i],
                            selected: i == widget.selectedIndex,
                            onTap: () => _select(i),
                          ),
                        ),
                    ],
                  ),
                ),
              ],
            ),
          );
        },
      ),
    );
  }
}

class _TabButton extends StatelessWidget {
  const _TabButton({required this.item, required this.selected, required this.onTap});

  final GlassTabItem item;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final color = selected ? theme.palette.text : theme.palette.text2;
    return Semantics(
      button: true,
      selected: selected,
      label: item.semanticLabel ?? item.label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: SizedBox(
          height: BotSeatMetrics.tabItemHeight,
          child: Column(
            mainAxisAlignment: MainAxisAlignment.center,
            children: <Widget>[
              Icon(item.icon, size: 19, color: color),
              const SizedBox(height: 2),
              Text(item.label, style: theme.typography.tabLabel.copyWith(color: color), maxLines: 1),
            ],
          ),
        ),
      ),
    );
  }
}

/// Soft alpha fade at the top / bottom edges of a scroll view so content
/// "dives" under floating glass bars without any hard divider line.
class ScrollEdgeFeather extends StatelessWidget {
  const ScrollEdgeFeather({
    super.key,
    required this.child,
    this.top = BotSeatMetrics.topEdgeFeather,
    this.bottom = BotSeatMetrics.bottomEdgeFeather,
    this.topInset = 0,
    this.bottomInset = 0,
  });

  /// Feathers sized to sit under the floating top / bottom bars (matching `glass.css` `.edge-top` / `.edge-bottom`).
  factory ScrollEdgeFeather.underBars(BuildContext context,
      {Key? key, required Widget child, bool hasBottomBar = true}) {
    // viewPadding: the feathers sit at the screen edges (behind any keyboard); reading it keeps keyboard
    // animation frames from rebuilding the whole scroll view, including on offstage routes.
    final safe = MediaQuery.viewPaddingOf(context);
    return ScrollEdgeFeather(
      key: key,
      topInset: 0,
      top: safe.top + 10,
      bottomInset: 0,
      bottom: hasBottomBar ? safe.bottom + 8 : BotSeatMetrics.bottomEdgeFeather,
      child: child,
    );
  }

  final Widget child;

  /// Fade length at the top edge (logical px).
  final double top;

  /// Fade length at the bottom edge (logical px).
  final double bottom;

  /// Fully transparent band before the top fade starts (status bar area).
  final double topInset;
  final double bottomInset;

  @override
  Widget build(BuildContext context) {
    return ShaderMask(
      key: const ValueKey<String>('scroll-edge-feather'),
      blendMode: BlendMode.dstIn,
      shaderCallback: (rect) {
        final h = math.max(1.0, rect.height);
        final s0 = (topInset / h).clamp(0.0, 1.0);
        final s1 = ((topInset + top) / h).clamp(s0, 1.0);
        final s3 = (1 - bottomInset / h).clamp(s1, 1.0);
        final s2 = (1 - (bottomInset + bottom) / h).clamp(s1, s3);
        return LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: const <Color>[
            Color(0x00000000),
            Color(0x00000000),
            Color(0xFF000000),
            Color(0xFF000000),
            Color(0x00000000),
            Color(0x00000000),
          ],
          stops: <double>[0, s0, s1, s2, s3, 1],
        ).createShader(rect);
      },
      child: child,
    );
  }
}
