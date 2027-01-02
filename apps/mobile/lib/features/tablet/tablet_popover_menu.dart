import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:flutter/widgets.dart';

/// Action item inside an iPad anchored glass popover menu.
@immutable
class AnchoredMenuItem<T> {
  const AnchoredMenuItem({
    required this.value,
    required this.label,
    this.icon,
    this.destructive = false,
  });

  final T value;
  final String label;
  final IconData? icon;
  final bool destructive;
}

/// Shows a compact Liquid Glass popover menu anchored near [anchor] (touch point
/// or pointer click), automatically staying within the viewport safe area.
Future<T?> showAnchoredGlassMenu<T>({
  required BuildContext context,
  required Offset anchor,
  required List<AnchoredMenuItem<T>> items,
  double width = 228,
}) {
  if (items.isEmpty) return Future<T?>.value(null);
  final registry = GlassBudgetScope.maybeOf(context);
  return Navigator.of(context, rootNavigator: true).push<T>(
    _AnchoredGlassMenuRoute<T>(
      anchor: anchor,
      items: items,
      width: width,
      budgetRegistry: registry,
    ),
  );
}

class _AnchoredGlassMenuRoute<T> extends PopupRoute<T> {
  _AnchoredGlassMenuRoute({
    required this.anchor,
    required this.items,
    required this.width,
    required this.budgetRegistry,
  });

  final Offset anchor;
  final List<AnchoredMenuItem<T>> items;
  final double width;
  final GlassBudgetRegistry? budgetRegistry;

  @override
  Color? get barrierColor => const Color(0x14000000);

  @override
  bool get barrierDismissible => true;

  @override
  String? get barrierLabel => 'Dismiss menu';

  @override
  Duration get transitionDuration => const Duration(milliseconds: 160);

  @override
  Duration get reverseTransitionDuration => const Duration(milliseconds: 120);

  @override
  Widget buildPage(BuildContext context, Animation<double> animation, Animation<double> secondaryAnimation) {
    final safe = MediaQuery.paddingOf(context);
    final size = MediaQuery.sizeOf(context);
    final menuHeight = items.length * 44.0 + 12.0;
    const edgeMargin = 12.0;
    final minX = safe.left + edgeMargin;
    final maxX = math.max(minX, size.width - safe.right - edgeMargin - width);
    final minY = safe.top + edgeMargin;
    final maxY = math.max(minY, size.height - safe.bottom - edgeMargin - menuHeight);
    final left = anchor.dx.clamp(minX, maxX);
    final double rawTop = anchor.dy + 6 + menuHeight > size.height - safe.bottom - edgeMargin
        ? anchor.dy - menuHeight - 6
        : anchor.dy + 6;
    final top = rawTop.clamp(minY, maxY);

    final curve = CurvedAnimation(parent: animation, curve: Curves.easeOutCubic);
    return Stack(
      children: <Widget>[
        Positioned(
          left: left,
          top: top,
          width: width,
          child: FadeTransition(
            opacity: curve,
            child: ScaleTransition(
              scale: Tween<double>(begin: 0.94, end: 1.0).animate(curve),
              alignment: Alignment.topLeft,
              child: LiquidGlassSurface(
                key: const ValueKey<String>('anchored-glass-menu'),
                tier: GlassTier.overlay,
                borderRadius: BorderRadius.circular(16),
                padding: const EdgeInsets.symmetric(vertical: 6, horizontal: 6),
                budgetRegistry: budgetRegistry,
                debugLabel: 'anchored-glass-menu',
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    for (final item in items)
                      _AnchoredMenuRow<T>(
                        item: item,
                        onTap: () {
                          playHaptic(HapticEffect.selection);
                          Navigator.of(context).pop(item.value);
                        },
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

class _AnchoredMenuRow<T> extends StatefulWidget {
  const _AnchoredMenuRow({required this.item, required this.onTap});

  final AnchoredMenuItem<T> item;
  final VoidCallback onTap;

  @override
  State<_AnchoredMenuRow<T>> createState() => _AnchoredMenuRowState<T>();
}

class _AnchoredMenuRowState<T> extends State<_AnchoredMenuRow<T>> {
  bool _hovered = false;
  bool _pressed = false;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final fg = widget.item.destructive ? p.danger : p.text;
    final bg = _pressed
        ? p.text.withValues(alpha: p.isDark ? 0.14 : 0.08)
        : _hovered
            ? p.text.withValues(alpha: p.isDark ? 0.08 : 0.05)
            : const Color(0x00000000);
    return Semantics(
      button: true,
      label: widget.item.label,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTapDown: (_) => setState(() => _pressed = true),
          onTapCancel: () => setState(() => _pressed = false),
          onTapUp: (_) => setState(() => _pressed = false),
          onTap: widget.onTap,
          child: Container(
            height: 44,
            padding: const EdgeInsets.symmetric(horizontal: 10),
            decoration: BoxDecoration(
              color: bg,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Row(
              children: <Widget>[
                if (widget.item.icon != null) ...<Widget>[
                  Icon(widget.item.icon, size: 17, color: widget.item.destructive ? p.danger : p.text2),
                  const SizedBox(width: 10),
                ],
                Expanded(
                  child: Text(
                    widget.item.label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.body.copyWith(fontSize: 14, color: fg),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
