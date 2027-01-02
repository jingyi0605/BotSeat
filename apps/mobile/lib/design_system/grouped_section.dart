import 'package:flutter/gestures.dart' show kTouchSlop;
import 'package:flutter/physics.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import 'glass_quality_controller.dart';
import 'haptics.dart';
import 'theme_tokens.dart';

/// iOS-style grouped list card (glass.css `.group`): 14dp outer inset,
/// 16dp corners, hairline separators inset past the icon column.
class GroupedSection extends StatelessWidget {
  const GroupedSection({super.key, required this.children, this.header, this.footer, this.margin});

  final List<Widget> children;
  final String? header;
  final String? footer;
  final EdgeInsetsGeometry? margin;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final d = theme.density;
    final solid = GlassQualityScope.of(context) == GlassQuality.solidAccessible;
    final rows = <Widget>[];
    for (var i = 0; i < children.length; i++) {
      if (i > 0) {
        final prev = children[i - 1];
        final inset = prev is GroupedRow && prev.hasLeadingIcon ? (14.0 + d.groupedIconBox + 11.0) : 14.0;
        rows.add(Padding(
          padding: EdgeInsets.only(left: inset),
          child: SizedBox(height: 0.5, child: ColoredBox(color: p.settingsBorder)),
        ));
      }
      rows.add(children[i]);
    }
    return Padding(
      padding: margin ?? EdgeInsets.zero,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          if (header != null)
            Padding(
              padding: EdgeInsets.fromLTRB(26, d.groupHeaderTop, 26, d.groupHeaderBottom),
              child: Text(header!, style: theme.typography.groupHeader),
            ),
          Container(
            margin: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
            clipBehavior: Clip.antiAlias,
            decoration: BoxDecoration(
              color: p.settingsSurface,
              borderRadius: BorderRadius.circular(BotSeatMetrics.groupRadius),
              border: Border.all(
                color: solid ? p.text.withValues(alpha: 0.3) : p.settingsBorder,
                width: solid ? 1 : 0.5,
              ),
            ),
            child: Column(mainAxisSize: MainAxisSize.min, children: rows),
          ),
          if (footer != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(26, 6, 26, 0),
              child: Text(footer!, style: theme.typography.caption),
            ),
        ],
      ),
    );
  }
}

/// One row of a [GroupedSection] (min height 44, 28dp icon tile).
class GroupedRow extends StatefulWidget {
  const GroupedRow({
    super.key,
    required this.title,
    this.subtitle,
    this.icon,
    this.leading,
    this.value,
    this.trailing,
    this.showChevron = false,
    this.destructive = false,
    this.onTap,
    this.iconColor,
    this.iconBackground,
    this.titleWidget,
  });

  final String title;
  final String? subtitle;
  final IconData? icon;

  /// Custom leading widget (e.g. avatar) instead of [icon].
  final Widget? leading;

  /// Muted value text on the right ("简体中文").
  final String? value;
  final Widget? trailing;
  final bool showChevron;
  final bool destructive;
  final VoidCallback? onTap;
  final Color? iconColor;
  final Color? iconBackground;
  final Widget? titleWidget;

  bool get hasLeadingIcon => icon != null || leading != null;

  @override
  State<GroupedRow> createState() => _GroupedRowState();
}

class _GroupedRowState extends State<GroupedRow> {
  bool _pressed = false;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final t = theme.typography;
    final d = theme.density;
    final titleColor = widget.destructive ? p.danger : p.text;
    Widget? leading = widget.leading;
    if (leading == null && widget.icon != null) {
      leading = Container(
        width: d.groupedIconBox,
        height: d.groupedIconBox,
        decoration: BoxDecoration(
          color: widget.iconBackground ?? p.surface,
          borderRadius: BorderRadius.circular(7),
        ),
        child: Icon(widget.icon, size: d.groupedIconSize, color: widget.iconColor ?? p.text),
      );
    }
    final row = ConstrainedBox(
      constraints: BoxConstraints(minHeight: d.groupedRowMinHeight),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14),
        child: Row(
          children: <Widget>[
            if (leading != null) ...<Widget>[leading, const SizedBox(width: 11)],
            Expanded(
              child: Padding(
                padding: EdgeInsets.symmetric(vertical: d.groupedRowVerticalPadding),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    widget.titleWidget ??
                        Text(
                          widget.title,
                          style: t.rowTitle.copyWith(fontWeight: FontWeight.w400, color: titleColor),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                    if (widget.subtitle != null) ...<Widget>[
                      SizedBox(height: d.groupedRowSubtitleGap),
                      Text(widget.subtitle!, style: t.caption, maxLines: 2, overflow: TextOverflow.ellipsis),
                    ],
                  ],
                ),
              ),
            ),
            if (widget.value != null) ...<Widget>[
              const SizedBox(width: 6),
              // Tight fit so the value fills its column and right-aligns, keeping
              // values and chevrons flush with the row's trailing edge.
              Flexible(
                fit: FlexFit.tight,
                child: Text(
                  widget.value!,
                  style: t.body.copyWith(fontSize: 13.5, color: p.muted),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.end,
                ),
              ),
            ],
            if (widget.trailing != null) ...<Widget>[const SizedBox(width: 8), widget.trailing!],
            if (widget.showChevron) ...<Widget>[
              const SizedBox(width: 4),
              Icon(BotSeatIcons.chevronRight, size: 17, color: p.faint),
            ],
          ],
        ),
      ),
    );
    if (widget.onTap == null) return Semantics(container: true, child: row);
    return Semantics(
      button: true,
      label: widget.title,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: (_) => setState(() => _pressed = true),
        onTapCancel: () => setState(() => _pressed = false),
        onTapUp: (_) => setState(() => _pressed = false),
        onTap: () {
          playHaptic(HapticEffect.lightTap);
          widget.onTap!();
        },
        child: ColoredBox(
          color: _pressed ? p.text.withValues(alpha: 0.06) : const Color(0x00000000),
          child: row,
        ),
      ),
    );
  }
}

/// Small rounded status tag ("待批准", "逾期").
class StatusPill extends StatelessWidget {
  const StatusPill({super.key, required this.label, this.tone = StatusTone.neutral});

  final String label;
  final StatusTone tone;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final d = theme.density;
    final colors = theme.palette.status(tone);
    return Container(
      height: d.tagHeight,
      padding: EdgeInsets.symmetric(horizontal: d.tagPaddingX),
      alignment: Alignment.center,
      decoration: BoxDecoration(color: colors.background, borderRadius: BorderRadius.circular(5)),
      child: Text(label, style: theme.typography.tag.copyWith(color: colors.foreground), maxLines: 1),
    );
  }
}

/// Unread / count badge (blue by default, `dark` = primary fill).
class CountBadge extends StatelessWidget {
  const CountBadge({super.key, required this.count, this.dark = false});

  final int count;
  final bool dark;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final h = theme.density.badgeHeight;
    return Container(
      constraints: BoxConstraints(minWidth: h),
      height: h,
      padding: const EdgeInsets.symmetric(horizontal: 5),
      alignment: Alignment.center,
      decoration: BoxDecoration(color: dark ? p.primary : p.unread, borderRadius: BorderRadius.circular(h / 2)),
      child: Text(
        count > 99 ? '99+' : '$count',
        style: theme.typography.badge.copyWith(color: dark ? p.onPrimary : const Color(0xFFFFFFFF)),
      ),
    );
  }
}

/// Segment definition for [GlassSegmentedControl].
@immutable
class GlassSegment<T> {
  const GlassSegment({this.key, required this.value, required this.label, this.count});

  final Key? key;
  final T value;
  final String label;
  final int? count;
}

/// Capsule segmented control with a sliding thumb (glass.css `.seg`). The
/// visual track is 34dp tall; the hit area is 44dp.
///
/// When [selected] is `null` (or not present in [segments]), no thumb is shown,
/// allowing callers to represent a mixed batch state.
class GlassSegmentedControl<T> extends StatefulWidget {
  const GlassSegmentedControl({
    super.key,
    required this.segments,
    required this.selected,
    required this.onChanged,
    this.enabled = true,
  });

  final List<GlassSegment<T>> segments;
  final T? selected;
  final ValueChanged<T> onChanged;
  final bool enabled;

  @override
  State<GlassSegmentedControl<T>> createState() => _GlassSegmentedControlState<T>();
}

class _GlassSegmentedControlState<T> extends State<GlassSegmentedControl<T>> with SingleTickerProviderStateMixin {
  late final AnimationController _thumb = AnimationController.unbounded(
    vsync: this,
    value: (_rawIndex >= 0 ? _rawIndex : 0).toDouble(),
  );

  int get _rawIndex =>
      widget.selected == null ? -1 : widget.segments.indexWhere((s) => s.value == widget.selected);

  bool get _hasSelection => _rawIndex >= 0;

  @override
  void didUpdateWidget(GlassSegmentedControl<T> oldWidget) {
    super.didUpdateWidget(oldWidget);
    final oldIdx = oldWidget.selected == null
        ? -1
        : oldWidget.segments.indexWhere((s) => s.value == oldWidget.selected);
    final newIdx = _rawIndex;
    if (newIdx < 0) return;
    final target = newIdx.toDouble();
    if (oldIdx < 0 || GlassQualityScope.reduceMotionOf(context)) {
      _thumb.value = target;
    } else if (_thumb.value != target) {
      _thumb.animateWith(SpringSimulation(BotSeatSprings.capsule, _thumb.value, target, _thumb.velocity));
    }
  }

  @override
  void dispose() {
    _thumb.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final d = theme.density;
    const pad = 2.5;
    return Opacity(
      opacity: widget.enabled ? 1.0 : 0.55,
      child: SizedBox(
        height: BotSeatMetrics.minTouchTarget,
        child: Center(
          child: Container(
            height: d.segmentHeight + pad * 2,
            padding: const EdgeInsets.all(pad),
            decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(999)),
            child: LayoutBuilder(
              builder: (context, constraints) {
                final w = constraints.maxWidth / widget.segments.length;
                return Stack(
                  children: <Widget>[
                    if (_hasSelection)
                      AnimatedBuilder(
                        animation: _thumb,
                        builder: (context, _) => Positioned(
                          key: const ValueKey<String>('segment-thumb'),
                          left: _thumb.value * w,
                          top: 0,
                          bottom: 0,
                          width: w,
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              color: p.segmentThumb,
                              borderRadius: BorderRadius.circular(999),
                              boxShadow: p.isDark
                                  ? null
                                  : <BoxShadow>[
                                      const BoxShadow(color: Color(0x17000000), blurRadius: 3, offset: Offset(0, 1)),
                                      BoxShadow(color: p.hairline, spreadRadius: 0.5),
                                    ],
                            ),
                          ),
                        ),
                      ),
                    Row(
                      children: <Widget>[
                        for (final s in widget.segments)
                          Expanded(
                            child: Semantics(
                              button: true,
                              enabled: widget.enabled,
                              selected: widget.selected != null && s.value == widget.selected,
                              label: s.label,
                              child: GestureDetector(
                                key: s.key,
                                behavior: HitTestBehavior.opaque,
                                onTap: !widget.enabled
                                    ? null
                                    : () {
                                        if (widget.selected == null || s.value != widget.selected) {
                                          playHaptic(HapticEffect.selection);
                                          widget.onChanged(s.value);
                                        }
                                      },
                                child: Center(
                                  child: Text.rich(
                                    TextSpan(
                                      text: s.label,
                                      children: <InlineSpan>[
                                        if (s.count != null)
                                          TextSpan(
                                            text: ' ${s.count}',
                                            style: TextStyle(color: p.muted, fontWeight: FontWeight.w500),
                                          ),
                                      ],
                                    ),
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: theme.typography.secondary.copyWith(
                                      color: widget.selected != null && s.value == widget.selected ? p.text : p.text2,
                                      fontWeight: widget.selected != null && s.value == widget.selected
                                          ? uiWeight(FontWeight.w600)
                                          : FontWeight.w500,
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ],
                );
              },
            ),
          ),
        ),
      ),
    );
  }
}

/// Search field capsule (36dp visual, 44dp hit target) built on
/// [EditableText] so it needs no Material ancestor.
class SearchPillField extends StatefulWidget {
  const SearchPillField({
    super.key,
    this.controller,
    this.focusNode,
    required this.placeholder,
    this.onChanged,
    this.onSubmitted,
    this.autofocus = false,
    this.margin = const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
  });

  final TextEditingController? controller;
  final FocusNode? focusNode;
  final String placeholder;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;
  final bool autofocus;
  final EdgeInsetsGeometry margin;

  @override
  State<SearchPillField> createState() => _SearchPillFieldState();
}

class _SearchPillFieldState extends State<SearchPillField> {
  TextEditingController? _ownedController;
  FocusNode? _ownedFocus;

  TextEditingController get _controller => widget.controller ?? (_ownedController ??= TextEditingController());
  FocusNode get _focus => widget.focusNode ?? (_ownedFocus ??= FocusNode());

  @override
  void dispose() {
    _ownedController?.dispose();
    _ownedFocus?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final style = theme.typography.body.copyWith(color: p.text);
    return Padding(
      padding: widget.margin,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () => _focus.requestFocus(),
        child: SizedBox(
          height: BotSeatMetrics.minTouchTarget,
          child: Center(
            child: Container(
              height: theme.density.searchHeight,
              padding: const EdgeInsets.symmetric(horizontal: 11),
              decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(11)),
              child: Row(
                children: <Widget>[
                  Icon(BotSeatIcons.search, size: 17, color: p.muted),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Stack(
                      alignment: Alignment.centerLeft,
                      children: <Widget>[
                        ValueListenableBuilder<TextEditingValue>(
                          valueListenable: _controller,
                          builder: (context, value, _) => value.text.isEmpty
                              ? Text(widget.placeholder, style: style.copyWith(color: p.muted), maxLines: 1)
                              : const SizedBox.shrink(),
                        ),
                        BotSeatTextInput(
                          controller: _controller,
                          focusNode: _focus,
                          style: style,
                          autofocus: widget.autofocus,
                          onChanged: widget.onChanged,
                          onSubmitted: widget.onSubmitted,
                          textInputAction: TextInputAction.search,
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Bare themed single/multi-line text input (no Material dependency).
///
/// A bare [EditableText] only asks for the soft keyboard when a tap changes the selection, so after
/// the keyboard is dismissed (e.g. Android back) a tap that lands on the current caret position
/// (always the case for an empty field) would never bring it back. Like Material's `TextField`,
/// every tap on a focused input re-requests the keyboard.
class BotSeatTextInput extends StatefulWidget {
  const BotSeatTextInput({
    super.key,
    required this.controller,
    required this.focusNode,
    this.style,
    this.autofocus = false,
    this.readOnly = false,
    this.onChanged,
    this.onSubmitted,
    this.maxLines = 1,
    this.minLines,
    this.textInputAction,
    this.keyboardType,
    this.obscureText = false,
  });

  final TextEditingController controller;
  final FocusNode focusNode;
  final TextStyle? style;
  final bool autofocus;
  final bool readOnly;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;
  final int? maxLines;
  final int? minLines;
  final TextInputAction? textInputAction;
  final TextInputType? keyboardType;
  final bool obscureText;

  /// Focuses the input driven by [focusNode] and shows the soft keyboard, also when the input is
  /// already focused but the keyboard was dismissed. Use for taps on the area around an input.
  static void requestKeyboard(FocusNode focusNode) {
    final editable = focusNode.context?.findAncestorStateOfType<EditableTextState>();
    if (editable != null) {
      editable.requestKeyboard();
    } else {
      focusNode.requestFocus();
    }
  }

  @override
  State<BotSeatTextInput> createState() => _BotSeatTextInputState();
}

class _BotSeatTextInputState extends State<BotSeatTextInput> {
  final GlobalKey<EditableTextState> _editableKey = GlobalKey<EditableTextState>();
  int? _tapPointer;
  Offset? _tapDownPosition;

  void _handlePointerDown(PointerDownEvent event) {
    _tapPointer = event.pointer;
    _tapDownPosition = event.position;
  }

  void _handlePointerUp(PointerUpEvent event) {
    if (event.pointer != _tapPointer) return;
    final down = _tapDownPosition!;
    _tapPointer = null;
    if ((event.position - down).distance > kTouchSlop) return;
    if (widget.readOnly || !widget.focusNode.hasFocus) return;
    _editableKey.currentState?.requestKeyboard();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Listener(
      onPointerDown: _handlePointerDown,
      onPointerUp: _handlePointerUp,
      onPointerCancel: (event) {
        if (event.pointer == _tapPointer) _tapPointer = null;
      },
      child: EditableText(
        key: _editableKey,
        controller: widget.controller,
        focusNode: widget.focusNode,
        style: widget.style ?? theme.typography.body,
        cursorColor: theme.palette.chatInsertion,
        backgroundCursorColor: theme.palette.muted,
        selectionColor: theme.palette.link.withValues(alpha: 0.25),
        autofocus: widget.autofocus,
        readOnly: widget.readOnly,
        onChanged: widget.onChanged,
        onSubmitted: widget.onSubmitted,
        maxLines: widget.obscureText ? 1 : widget.maxLines,
        minLines: widget.minLines,
        textInputAction: widget.textInputAction,
        keyboardType: widget.keyboardType,
        obscureText: widget.obscureText,
        cursorWidth: 2,
        cursorRadius: const Radius.circular(1),
      ),
    );
  }
}

/// Solid primary capsule (black on light, white on dark) — large buttons
/// never use accent colors. `secondary` renders the surface variant.
class PrimaryActionPill extends StatelessWidget {
  const PrimaryActionPill({
    super.key,
    required this.label,
    this.onPressed,
    this.icon,
    this.secondary = false,
    this.compact = false,
    this.expand = false,
    this.haptic = HapticEffect.mediumImpact,
  });

  final String label;
  final VoidCallback? onPressed;
  final IconData? icon;
  final bool secondary;

  /// 30dp visual height (inline row actions); the hit area stays 44dp.
  final bool compact;
  final bool expand;
  final HapticEffect? haptic;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final bg = secondary ? p.surface : p.primary;
    final fg = secondary ? p.text : p.onPrimary;
    final enabled = onPressed != null;
    final height = compact ? theme.density.compactButtonHeight : BotSeatMetrics.minTouchTarget;
    final textStyle = compact
        ? theme.typography.secondary.copyWith(color: fg, fontWeight: uiWeight(FontWeight.w600))
        : theme.typography.button.copyWith(color: fg);
    final pill = Opacity(
      opacity: enabled ? 1 : 0.4,
      child: Container(
        height: height,
        padding: EdgeInsets.symmetric(horizontal: compact ? 12 : 18),
        decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(999)),
        child: Row(
          mainAxisSize: expand ? MainAxisSize.max : MainAxisSize.min,
          mainAxisAlignment: MainAxisAlignment.center,
          children: <Widget>[
            if (icon != null) ...<Widget>[Icon(icon, size: compact ? 15 : 18, color: fg), const SizedBox(width: 4)],
            Flexible(child: Text(label, style: textStyle, maxLines: 1, overflow: TextOverflow.ellipsis)),
          ],
        ),
      ),
    );
    return Semantics(
      button: true,
      enabled: enabled,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: !enabled
            ? null
            : () {
                final h = haptic;
                if (h != null) playHaptic(h);
                onPressed!();
              },
        child: ConstrainedBox(
          constraints:
              const BoxConstraints(minHeight: BotSeatMetrics.minTouchTarget, minWidth: BotSeatMetrics.minTouchTarget),
          child: Center(widthFactor: expand ? null : 1, child: pill),
        ),
      ),
    );
  }
}

/// Filter chip capsule (glass.css `.chip`).
class ChipPill extends StatelessWidget {
  const ChipPill({super.key, required this.label, this.selected = false, this.onTap, this.icon, this.outlined = false});

  final String label;
  final bool selected;
  final VoidCallback? onTap;
  final IconData? icon;
  final bool outlined;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final bg = selected ? p.primary : (outlined ? const Color(0x00000000) : p.surface);
    final fg = selected ? p.onPrimary : p.text2;
    return Semantics(
      button: true,
      selected: selected,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap == null
            ? null
            : () {
                playHaptic(HapticEffect.selection);
                onTap!();
              },
        child: SizedBox(
          height: BotSeatMetrics.minTouchTarget,
          child: Center(
            widthFactor: 1,
            child: Container(
              height: theme.density.chipHeight,
              padding: const EdgeInsets.symmetric(horizontal: 12),
              decoration: BoxDecoration(
                color: bg,
                borderRadius: BorderRadius.circular(999),
                border: outlined && !selected ? Border.all(color: p.separator) : null,
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  if (icon != null) ...<Widget>[Icon(icon, size: 14, color: fg), const SizedBox(width: 4)],
                  Text(label, style: theme.typography.secondary.copyWith(color: fg, fontWeight: FontWeight.w500)),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Compact iOS 26 capsule toggle (46×28 visual, 44dp hit target).
class CapsuleToggle extends StatelessWidget {
  const CapsuleToggle({super.key, required this.value, required this.onChanged, this.semanticLabel});

  final bool value;
  final ValueChanged<bool>? onChanged;
  final String? semanticLabel;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final duration = reduce ? Duration.zero : const Duration(milliseconds: 220);
    final onColor = theme.accentColor == AccentColor.black ? p.okBright : theme.accent.color;
    return Semantics(
      toggled: value,
      label: semanticLabel,
      enabled: onChanged != null,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onChanged == null
            ? null
            : () {
                playHaptic(HapticEffect.selection);
                onChanged!(!value);
              },
        child: SizedBox(
          width: 52,
          height: BotSeatMetrics.minTouchTarget,
          child: Center(
            child: AnimatedContainer(
              duration: duration,
              curve: Curves.easeOutCubic,
              width: 46,
              height: 28,
              padding: const EdgeInsets.all(2),
              decoration: BoxDecoration(color: value ? onColor : p.toggleOff, borderRadius: BorderRadius.circular(14)),
              child: AnimatedAlign(
                duration: duration,
                curve: Curves.easeOutBack,
                alignment: value ? Alignment.centerRight : Alignment.centerLeft,
                child: Container(
                  width: 24,
                  height: 24,
                  decoration: const BoxDecoration(
                    color: Color(0xFFFFFFFF),
                    shape: BoxShape.circle,
                    boxShadow: <BoxShadow>[BoxShadow(color: Color(0x24000000), blurRadius: 5, offset: Offset(0, 2))],
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Section header row ("工作 ⌄ 6", "需要我处理") with optional trailing action.
class SectionHeader extends StatelessWidget {
  const SectionHeader({super.key, required this.title, this.trailing, this.onTrailingTap});

  final String title;
  final String? trailing;
  final VoidCallback? onTrailingTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final d = theme.density;
    return Padding(
      padding: EdgeInsets.fromLTRB(
        BotSeatMetrics.pagePaddingX,
        d.sectionHeaderTop,
        BotSeatMetrics.pagePaddingX,
        d.sectionHeaderBottom,
      ),
      child: Row(
        children: <Widget>[
          Expanded(child: Text(title, style: theme.typography.sectionHeader)),
          if (trailing != null)
            GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: onTrailingTap,
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Text(trailing!,
                      style: theme.typography.secondary.copyWith(fontSize: 12, fontWeight: FontWeight.w500)),
                  Icon(BotSeatIcons.chevronRight, size: 14, color: theme.palette.muted),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
