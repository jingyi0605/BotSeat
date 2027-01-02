import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../l10n/app_strings.dart';
import 'vnc_gesture_engine.dart';
import 'x11_keysyms.dart';

/// Crisp high-contrast local desktop pointer cursor drawn directly over the RFB canvas.
class VncVirtualCursor extends StatelessWidget {
  const VncVirtualCursor({
    super.key,
    required this.screenPosition,
    required this.isPressed,
    required this.isDragLocked,
  });

  final Offset screenPosition;
  final bool isPressed;
  final bool isDragLocked;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Positioned(
      left: screenPosition.dx - 4,
      top: screenPosition.dy - 2,
      child: IgnorePointer(
        child: CustomPaint(
          key: const ValueKey<String>('vnc-virtual-cursor'),
          size: const Size(26, 28),
          painter: _CursorArrowPainter(
            accent: isDragLocked ? p.warn : p.link,
            activeRing: isPressed || isDragLocked,
          ),
        ),
      ),
    );
  }
}

class _CursorArrowPainter extends CustomPainter {
  const _CursorArrowPainter({required this.accent, required this.activeRing});

  final Color accent;
  final bool activeRing;

  @override
  void paint(Canvas canvas, Size size) {
    if (activeRing) {
      canvas.drawCircle(
        const Offset(4, 2),
        9,
        Paint()..color = accent.withValues(alpha: 0.28),
      );
      canvas.drawCircle(
        const Offset(4, 2),
        9,
        Paint()
          ..color = accent
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.5,
      );
    }

    final arrow = Path()
      ..moveTo(4, 2)
      ..lineTo(4, 20)
      ..lineTo(8.5, 16)
      ..lineTo(12.2, 23)
      ..lineTo(15.0, 21.6)
      ..lineTo(11.3, 14.8)
      ..lineTo(17.5, 14.2)
      ..close();

    canvas.drawPath(
      arrow.shift(const Offset(0.8, 1.4)),
      Paint()
        ..color = const Color(0x70000000)
        ..maskFilter = const MaskFilter.blur(BlurStyle.normal, 2.2),
    );
    canvas.drawPath(
      arrow,
      Paint()
        ..color = const Color(0xFF0E1420)
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2.6
        ..strokeJoin = StrokeJoin.round,
    );
    canvas.drawPath(
      arrow,
      Paint()..color = const Color(0xFFFFFFFF),
    );
  }

  @override
  bool shouldRepaint(_CursorArrowPainter oldDelegate) =>
      oldDelegate.accent != accent || oldDelegate.activeRing != activeRing;
}

/// Draggable, edge-snapping semi-transparent floating control capsule (`Spec 014.3` 需求 5.1).
///
/// Automatically fades to subtle ghost opacity after idle in fullscreen so it never obscures desktop UI.
class VncFloatingControlCapsule extends StatefulWidget {
  const VncFloatingControlCapsule({
    super.key,
    required this.boundsSize,
    required this.safePadding,
    required this.controlling,
    required this.canTakeover,
    required this.mode,
    required this.keyboardBarVisible,
    required this.zoomScale,
    required this.fullscreen,
    required this.onToggleTakeover,
    required this.onToggleMode,
    required this.onToggleKeyboardBar,
    required this.onResetZoom,
    required this.onToggleFullscreen,
  });

  final Size boundsSize;
  final EdgeInsets safePadding;
  final bool controlling;
  final bool canTakeover;
  final VncInteractionMode mode;
  final bool keyboardBarVisible;
  final double zoomScale;
  final bool fullscreen;

  final VoidCallback onToggleTakeover;
  final VoidCallback onToggleMode;
  final VoidCallback onToggleKeyboardBar;
  final VoidCallback onResetZoom;
  final VoidCallback onToggleFullscreen;

  @override
  State<VncFloatingControlCapsule> createState() => _VncFloatingControlCapsuleState();
}

class _VncFloatingControlCapsuleState extends State<VncFloatingControlCapsule> {
  bool _expanded = false;
  bool _dockRight = true;
  double _yFraction = 0.28;
  double _dragTotalDx = 0.0;
  bool _dimmed = false;
  Timer? _dimTimer;

  @override
  void initState() {
    super.initState();
    _scheduleDim();
  }

  @override
  void didUpdateWidget(VncFloatingControlCapsule oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.fullscreen != widget.fullscreen) {
      _scheduleDim();
    }
  }

  void _wake() {
    if (_dimmed) setState(() => _dimmed = false);
    _scheduleDim();
  }

  void _scheduleDim() {
    _dimTimer?.cancel();
    if (_expanded || !widget.fullscreen) {
      if (_dimmed) setState(() => _dimmed = false);
      return;
    }
    _dimTimer = Timer(const Duration(seconds: 4), () {
      if (mounted && !_expanded && widget.fullscreen) {
        setState(() => _dimmed = true);
      }
    });
  }

  @override
  void dispose() {
    _dimTimer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (widget.boundsSize.width <= 0 || widget.boundsSize.height <= 0) {
      return const SizedBox.shrink();
    }
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    const pillSize = 42.0;
    final minY = widget.safePadding.top + 10.0;
    final maxY = math.max(minY, widget.boundsSize.height - widget.safePadding.bottom - 58.0);
    final topY = (minY + (maxY - minY) * _yFraction).clamp(minY, maxY).toDouble();

    return Positioned(
      top: topY,
      left: _dockRight ? null : widget.safePadding.left + 8.0,
      right: _dockRight ? widget.safePadding.right + 8.0 : null,
      child: Listener(
        behavior: HitTestBehavior.opaque,
        onPointerDown: (_) => _wake(),
        child: AnimatedOpacity(
          duration: const Duration(milliseconds: 220),
          opacity: _dimmed ? 0.48 : 0.96,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            textDirection: _dockRight ? TextDirection.ltr : TextDirection.rtl,
            children: <Widget>[
              if (_expanded)
                Container(
                  key: const ValueKey<String>('vnc-floating-capsule-panel'),
                  margin: const EdgeInsets.symmetric(horizontal: 6),
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
                  constraints: BoxConstraints(
                    maxWidth: math.max(180, widget.boundsSize.width - pillSize - 40),
                  ),
                  decoration: BoxDecoration(
                    color: p.isDark ? const Color(0xE6182030) : const Color(0xF2F7F9FC),
                    borderRadius: BorderRadius.circular(18),
                    border: Border.all(
                      color: p.isDark ? const Color(0x38FFFFFF) : p.hairline,
                      width: 0.8,
                    ),
                    boxShadow: const <BoxShadow>[
                      BoxShadow(color: Color(0x38000000), blurRadius: 14, offset: Offset(0, 5)),
                    ],
                  ),
                  child: SingleChildScrollView(
                    scrollDirection: Axis.horizontal,
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        _CapsuleActionBtn(
                          key: const ValueKey<String>('vnc-capsule-takeover'),
                          icon: widget.controlling ? BotSeatIcons.pause : BotSeatIcons.play,
                          label: widget.controlling ? s.tr('归还', 'Release') : s.tr('接管', 'Control'),
                          active: widget.controlling,
                          accentColor: p.warn,
                          onTap: widget.canTakeover || widget.controlling
                              ? () {
                                  _wake();
                                  widget.onToggleTakeover();
                                }
                              : null,
                        ),
                        if (widget.controlling) ...<Widget>[
                          _CapsuleActionBtn(
                            key: const ValueKey<String>('vnc-capsule-mode'),
                            icon: widget.mode == VncInteractionMode.trackpad
                                ? BotSeatIcons.target
                                : BotSeatIcons.hand,
                            label: widget.mode == VncInteractionMode.trackpad
                                ? s.tr('触控板', 'Pad')
                                : s.tr('直触', 'Touch'),
                            active: widget.mode == VncInteractionMode.trackpad,
                            onTap: () {
                              _wake();
                              widget.onToggleMode();
                            },
                          ),
                          _CapsuleActionBtn(
                            key: const ValueKey<String>('vnc-capsule-keyboard'),
                            icon: BotSeatIcons.key,
                            label: s.tr('虚拟键盘', 'Keyboard'),
                            active: widget.keyboardBarVisible,
                            onTap: () {
                              _wake();
                              widget.onToggleKeyboardBar();
                            },
                          ),
                        ],
                        _CapsuleActionBtn(
                          key: const ValueKey<String>('vnc-capsule-zoom-reset'),
                          icon: BotSeatIcons.zoom,
                          label: '${widget.zoomScale.toStringAsFixed(1)}x',
                          active: widget.zoomScale > 1.05,
                          onTap: () {
                            _wake();
                            widget.onResetZoom();
                          },
                        ),
                        _CapsuleActionBtn(
                          key: const ValueKey<String>('vnc-capsule-fullscreen'),
                          icon: BotSeatIcons.display,
                          label: widget.fullscreen ? s.tr('退出全屏', 'Exit') : s.tr('全屏', 'Full'),
                          active: widget.fullscreen,
                          onTap: () {
                            _wake();
                            widget.onToggleFullscreen();
                          },
                        ),
                      ],
                    ),
                  ),
                ),
              // Edge-docked toggle pill (draggable along Y and snaps left/right on release)
              GestureDetector(
                key: const ValueKey<String>('vnc-floating-capsule'),
                behavior: HitTestBehavior.opaque,
                onTap: () {
                  setState(() {
                    _expanded = !_expanded;
                    _dimmed = false;
                  });
                  playHaptic(HapticEffect.selection);
                  _scheduleDim();
                },
                onPanStart: (_) {
                  _dragTotalDx = 0.0;
                  _wake();
                },
                onPanUpdate: (d) {
                  _wake();
                  _dragTotalDx += d.delta.dx;
                  final span = math.max(1.0, maxY - minY);
                  setState(() {
                    _yFraction = ((topY + d.delta.dy - minY) / span).clamp(0.0, 1.0).toDouble();
                  });
                },
                onPanEnd: (d) {
                  // Snap to left or right edge on either fling velocity or dragging past screen midpoint.
                  final vx = d.velocity.pixelsPerSecond.dx;
                  final crossed = _dragTotalDx.abs() > widget.boundsSize.width * 0.3;
                  if (vx.abs() > 160) {
                    setState(() => _dockRight = vx > 0);
                  } else if (crossed) {
                    setState(() => _dockRight = _dragTotalDx > 0);
                  }
                  _dragTotalDx = 0.0;
                  _scheduleDim();
                },
                child: Container(
                  width: pillSize,
                  height: pillSize,
                  decoration: BoxDecoration(
                    color: p.isDark ? const Color(0xEB182030) : const Color(0xF2FFFFFF),
                    shape: BoxShape.circle,
                    border: Border.all(
                      color: widget.controlling ? p.warn : p.link,
                      width: 1.4,
                    ),
                    boxShadow: const <BoxShadow>[
                      BoxShadow(color: Color(0x3D000000), blurRadius: 12, offset: Offset(0, 4)),
                    ],
                  ),
                  alignment: Alignment.center,
                  child: Icon(
                    _expanded ? BotSeatIcons.close : BotSeatIcons.grid,
                    size: 19,
                    color: widget.controlling ? p.warn : p.link,
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _CapsuleActionBtn extends StatelessWidget {
  const _CapsuleActionBtn({
    super.key,
    required this.icon,
    required this.label,
    required this.active,
    required this.onTap,
    this.accentColor,
  });

  final IconData icon;
  final String label;
  final bool active;
  final VoidCallback? onTap;
  final Color? accentColor;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final tint = accentColor ?? p.link;
    final disabled = onTap == null;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Container(
        margin: const EdgeInsets.symmetric(horizontal: 2.5),
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 5),
        decoration: BoxDecoration(
          color: active ? tint.withValues(alpha: 0.2) : const Color(0x00000000),
          borderRadius: BorderRadius.circular(11),
          border: active ? Border.all(color: tint.withValues(alpha: 0.7), width: 0.8) : null,
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Icon(
              icon,
              size: 16,
              color: disabled
                  ? p.muted.withValues(alpha: 0.4)
                  : (active ? tint : p.text),
            ),
            const SizedBox(height: 2),
            Text(
              label,
              style: theme.typography.caption.copyWith(
                fontSize: 10,
                fontWeight: active ? FontWeight.w700 : FontWeight.w500,
                color: disabled
                    ? p.muted.withValues(alpha: 0.4)
                    : (active ? tint : p.text),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Expandable desktop shortcut bar + hybrid ASCII/CJK text input bar (`Spec 014.3` 需求 5.2–5.4).
class VncShortcutKeyBar extends StatelessWidget {
  const VncShortcutKeyBar({
    super.key,
    required this.modifiers,
    required this.textController,
    required this.focusNode,
    required this.clipBusy,
    required this.onSubmitText,
    required this.onCopyFromBox,
    required this.onPasteToBox,
    this.compact = false,
    this.onClose,
  });

  final StickyModifiersController modifiers;
  final TextEditingController textController;
  final FocusNode focusNode;
  final bool clipBusy;
  final VoidCallback onSubmitText;
  final VoidCallback onCopyFromBox;
  final VoidCallback onPasteToBox;
  final bool compact;
  final VoidCallback? onClose;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    return Listener(
      behavior: HitTestBehavior.opaque,
      onPointerDown: (_) {},
      child: Container(
        key: const ValueKey<String>('vnc-shortcut-key-bar'),
        padding: EdgeInsets.fromLTRB(
          compact ? 10 : BotSeatMetrics.cardInset,
          8,
          compact ? 10 : BotSeatMetrics.cardInset,
          8,
        ),
        decoration: BoxDecoration(
          color: compact
              ? (p.isDark ? const Color(0xEC161D2C) : const Color(0xF5F5F7FB))
              : const Color(0x00000000),
          border: compact ? Border(top: BorderSide(color: p.hairline, width: 0.6)) : null,
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            // Hybrid ASCII + CJK text input bar
            Row(
              children: <Widget>[
                Expanded(
                  child: Container(
                    height: 38,
                    padding: const EdgeInsets.symmetric(horizontal: 11),
                    decoration: BoxDecoration(
                      color: p.surface,
                      borderRadius: BorderRadius.circular(11),
                      border: Border.all(color: p.hairline, width: 0.6),
                    ),
                    alignment: Alignment.centerLeft,
                    child: Stack(
                      alignment: Alignment.centerLeft,
                      children: <Widget>[
                        ValueListenableBuilder<TextEditingValue>(
                          valueListenable: textController,
                          builder: (_, v, __) => v.text.isEmpty
                              ? Text(
                                  s.tr('输入文字并发送到云电脑…', 'Type text to send…'),
                                  style: theme.typography.secondary,
                                )
                              : const SizedBox.shrink(),
                        ),
                        BotSeatTextInput(
                          key: const ValueKey<String>('computer-viewer-text-input'),
                          controller: textController,
                          focusNode: focusNode,
                          onSubmitted: (_) => onSubmitText(),
                        ),
                      ],
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                PrimaryActionPill(
                  key: const ValueKey<String>('computer-viewer-send-text-btn'),
                  label: s.tr('发送', 'Send'),
                  compact: true,
                  onPressed: onSubmitText,
                ),
                if (onClose != null) ...<Widget>[
                  const SizedBox(width: 6),
                  GestureDetector(
                    key: const ValueKey<String>('vnc-shortcut-bar-close'),
                    behavior: HitTestBehavior.opaque,
                    onTap: onClose,
                    child: Padding(
                      padding: const EdgeInsets.all(6),
                      child: Icon(BotSeatIcons.close, size: 17, color: p.muted),
                    ),
                  ),
                ],
              ],
            ),
            const SizedBox(height: 8),
            // Horizontally scrollable desktop shortcuts & sticky modifiers
            ListenableBuilder(
              listenable: modifiers,
              builder: (context, _) {
                return SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: Row(
                    children: <Widget>[
                      _ModifierChip(
                        key: const ValueKey<String>('vnc-mod-ctrl'),
                        label: 'Ctrl',
                        state: modifiers.stateOf(VncModifierKey.ctrl),
                        onTap: () {
                          modifiers.toggle(VncModifierKey.ctrl);
                          playHaptic(HapticEffect.selection);
                        },
                      ),
                      const SizedBox(width: 5),
                      _ModifierChip(
                        key: const ValueKey<String>('vnc-mod-alt'),
                        label: 'Alt',
                        state: modifiers.stateOf(VncModifierKey.alt),
                        onTap: () {
                          modifiers.toggle(VncModifierKey.alt);
                          playHaptic(HapticEffect.selection);
                        },
                      ),
                      const SizedBox(width: 5),
                      _ModifierChip(
                        key: const ValueKey<String>('vnc-mod-shift'),
                        label: 'Shift',
                        state: modifiers.stateOf(VncModifierKey.shift),
                        onTap: () {
                          modifiers.toggle(VncModifierKey.shift);
                          playHaptic(HapticEffect.selection);
                        },
                      ),
                      const SizedBox(width: 5),
                      _ModifierChip(
                        key: const ValueKey<String>('vnc-mod-super'),
                        label: 'Win',
                        state: modifiers.stateOf(VncModifierKey.superKey),
                        onTap: () {
                          modifiers.toggle(VncModifierKey.superKey);
                          playHaptic(HapticEffect.selection);
                        },
                      ),
                      const SizedBox(width: 8),
                      // Core function keys (preserve legacy keys used by tests)
                      ChipPill(
                        key: const ValueKey<String>('computer-viewer-key-return'),
                        label: 'Enter',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.returnKey),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('computer-viewer-key-escape'),
                        label: 'Esc',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.escape),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-tab'),
                        label: 'Tab',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.tab),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-backspace'),
                        label: 'Bksp',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.backSpace),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-delete'),
                        label: 'Del',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.deleteKey),
                      ),
                      const SizedBox(width: 8),
                      // One-tap desktop combos
                      ChipPill(
                        key: const ValueKey<String>('vnc-combo-copy'),
                        label: 'Ctrl+C',
                        onTap: () => modifiers.sendCombo(<VncModifierKey>[VncModifierKey.ctrl], 0x63),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-combo-paste'),
                        label: 'Ctrl+V',
                        onTap: () => modifiers.sendCombo(<VncModifierKey>[VncModifierKey.ctrl], 0x76),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-combo-all'),
                        label: 'Ctrl+A',
                        onTap: () => modifiers.sendCombo(<VncModifierKey>[VncModifierKey.ctrl], 0x61),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-combo-undo'),
                        label: 'Ctrl+Z',
                        onTap: () => modifiers.sendCombo(<VncModifierKey>[VncModifierKey.ctrl], 0x7A),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-combo-alttab'),
                        label: 'Alt+Tab',
                        onTap: () => modifiers.sendCombo(<VncModifierKey>[VncModifierKey.alt], X11Keysym.tab),
                      ),
                      const SizedBox(width: 8),
                      // Arrow & nav keys
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-up'),
                        label: '↑',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.up),
                      ),
                      const SizedBox(width: 4),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-down'),
                        label: '↓',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.down),
                      ),
                      const SizedBox(width: 4),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-left'),
                        label: '←',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.left),
                      ),
                      const SizedBox(width: 4),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-right'),
                        label: '→',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.right),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-home'),
                        label: 'Home',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.home),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-end'),
                        label: 'End',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.end),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-pgup'),
                        label: 'PgUp',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.pageUp),
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('vnc-key-pgdn'),
                        label: 'PgDn',
                        onTap: () => modifiers.sendKeyTap(X11Keysym.pageDown),
                      ),
                      const SizedBox(width: 8),
                      // Bidirectional clipboard buttons (preserving legacy ValueKeys)
                      ChipPill(
                        key: const ValueKey<String>('computer-viewer-copy-btn'),
                        label: s.tr('从云电脑复制', 'Copy from box'),
                        icon: BotSeatIcons.copy,
                        onTap: clipBusy ? null : onCopyFromBox,
                      ),
                      const SizedBox(width: 5),
                      ChipPill(
                        key: const ValueKey<String>('computer-viewer-paste-btn'),
                        label: s.tr('粘贴到云电脑', 'Paste to box'),
                        onTap: clipBusy ? null : onPasteToBox,
                      ),
                    ],
                  ),
                );
              },
            ),
          ],
        ),
      ),
    );
  }
}

class _ModifierChip extends StatelessWidget {
  const _ModifierChip({
    super.key,
    required this.label,
    required this.state,
    required this.onTap,
  });

  final String label;
  final ModifierLatchState state;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final active = state != ModifierLatchState.off;
    final locked = state == ModifierLatchState.locked;
    final tint = locked ? p.warn : p.link;

    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: AnimatedContainer(
        duration: const Duration(milliseconds: 100),
        height: 30,
        padding: const EdgeInsets.symmetric(horizontal: 10),
        decoration: BoxDecoration(
          color: active ? tint.withValues(alpha: 0.22) : p.surface,
          borderRadius: BorderRadius.circular(10),
          border: Border.all(
            color: active ? tint : p.hairline,
            width: active ? 1.2 : 0.7,
          ),
        ),
        alignment: Alignment.center,
        child: Text(
          locked ? '$label•' : label,
          style: theme.typography.caption.copyWith(
            fontWeight: FontWeight.w700,
            color: active ? tint : p.text,
          ),
        ),
      ),
    );
  }
}
