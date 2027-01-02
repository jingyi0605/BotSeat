import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/widgets.dart';

/// Host metadata injected by multi-pane tablet containers (right inspector,
/// master-detail settings) so existing [ShellPage]-based screens embed cleanly
/// without duplicating code or consuming extra live glass blur slots.
class EmbeddedPaneHost extends InheritedWidget {
  const EmbeddedPaneHost({
    super.key,
    required super.child,
    this.embedded = true,
    this.showBack,
    this.onBack,
    this.onClose,
    this.leadingAccessory,
    this.applyTopSafeArea = false,
    this.maxContentWidth,
    this.onNavigate,
  });

  final bool embedded;
  final bool? showBack;
  final VoidCallback? onBack;
  final VoidCallback? onClose;
  final Widget? leadingAccessory;
  final bool applyTopSafeArea;
  final double? maxContentWidth;

  /// Optional route interceptor. Returning `true` consumes the navigation inside
  /// the host pane (e.g. pushing a sub-route into the right inspector stack).
  final bool Function(String route, Object? arguments)? onNavigate;

  static EmbeddedPaneHost? maybeOf(BuildContext context) {
    return context.dependOnInheritedWidgetOfExactType<EmbeddedPaneHost>();
  }

  @override
  bool updateShouldNotify(EmbeddedPaneHost oldWidget) =>
      embedded != oldWidget.embedded ||
      showBack != oldWidget.showBack ||
      onBack != oldWidget.onBack ||
      onClose != oldWidget.onClose ||
      leadingAccessory != oldWidget.leadingAccessory ||
      applyTopSafeArea != oldWidget.applyTopSafeArea ||
      maxContentWidth != oldWidget.maxContentWidth ||
      onNavigate != oldWidget.onNavigate;
}

/// Touch-friendly 44x44 non-blur icon button for embedded tablet pane headers.
class PaneHeaderIconButton extends StatefulWidget {
  const PaneHeaderIconButton({
    super.key,
    required this.icon,
    required this.semanticLabel,
    required this.onPressed,
    this.active = false,
  });

  final IconData icon;
  final String semanticLabel;
  final VoidCallback? onPressed;
  final bool active;

  @override
  State<PaneHeaderIconButton> createState() => _PaneHeaderIconButtonState();
}

class _PaneHeaderIconButtonState extends State<PaneHeaderIconButton> {
  bool _hovered = false;
  bool _pressed = false;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final enabled = widget.onPressed != null;
    final bg = _pressed
        ? p.text.withValues(alpha: p.isDark ? 0.16 : 0.10)
        : (widget.active || _hovered)
            ? p.text.withValues(alpha: p.isDark ? 0.10 : 0.06)
            : const Color(0x00000000);
    return Semantics(
      button: true,
      enabled: enabled,
      label: widget.semanticLabel,
      child: MouseRegion(
        cursor: enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTapDown: enabled ? (_) => setState(() => _pressed = true) : null,
          onTapCancel: () => setState(() => _pressed = false),
          onTapUp: (_) => setState(() => _pressed = false),
          onTap: enabled
              ? () {
                  playHaptic(HapticEffect.lightTap);
                  widget.onPressed!();
                }
              : null,
          child: SizedBox(
            width: 44,
            height: 44,
            child: Center(
              child: Container(
                width: 34,
                height: 34,
                decoration: BoxDecoration(
                  color: bg,
                  borderRadius: BorderRadius.circular(10),
                ),
                child: Icon(
                  widget.icon,
                  size: 18,
                  color: enabled ? (widget.active ? p.text : p.text2) : p.faint,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Shared building blocks for the Step 2 shell screens (auth, account,
/// directory, sidebar, search, conversation, settings, plugins): a floating
/// capsule top bar + feathered scroll body + optional floating bottom bar,
/// all inside one [GlassBudgetScope] (≤ 3 live blur surfaces per screen).

/// Page canvas color.
enum ShellBackground {
  /// `palette.background` (directory, plugins, search).
  plain,

  /// `palette.settingsBackground` (settings-style grouped pages).
  grouped,
}

/// Back chevron glass button that pops the current route.
class ShellBackButton extends StatelessWidget {
  const ShellBackButton({super.key, this.onPressed});

  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    return GlassIconCapsuleButton(
      key: const ValueKey<String>('shell-back'),
      icon: BotSeatIcons.chevronLeft,
      semanticLabel: S.of(context).back,
      onPressed: onPressed ?? () => Navigator.of(context).maybePop(),
    );
  }
}

/// Standard page: floating top capsule bar, feathered list body and an
/// optional floating bottom bar. Live glass: top bar (1) + bottom bar (1) +
/// at most one sheet opened from the page (1) = 3.
class ShellPage extends StatefulWidget {
  const ShellPage({
    super.key,
    required this.children,
    this.title,
    this.titleWidget,
    this.trailing = const <Widget>[],
    this.leading,
    this.showBack = true,
    this.centerTitle = true,
    this.background = ShellBackground.grouped,
    this.bottomBar,
    this.bottomBarHeight = BotSeatMetrics.bottomBarHeight,
    this.scrollController,
    this.extraTopPadding = 0,
    this.overlay,
  });

  final List<Widget> children;
  final String? title;
  final Widget? titleWidget;
  final List<Widget> trailing;
  final Widget? leading;
  final bool showBack;
  final bool centerTitle;
  final ShellBackground background;

  /// Usually a [FloatingBottomCapsuleBar].
  final Widget? bottomBar;
  final double bottomBarHeight;
  final ScrollController? scrollController;
  final double extraTopPadding;

  /// Extra non-glass layer above the body (empty states, toasts).
  final Widget? overlay;

  @override
  State<ShellPage> createState() => _ShellPageState();
}

class _ShellPageState extends State<ShellPage> {
  ScrollController? _owned;

  ScrollController get _controller => widget.scrollController ?? (_owned ??= ScrollController());

  @override
  void dispose() {
    _owned?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final layout = ResponsiveScope.of(context);
    final host = EmbeddedPaneHost.maybeOf(context);
    final embedded = host?.embedded ?? false;
    final safe = MediaQuery.paddingOf(context);
    final bg =
        widget.background == ShellBackground.grouped ? theme.palette.settingsBackground : theme.palette.background;
    final hasBottom = widget.bottomBar != null;
    final double? maxBodyWidth = host?.maxContentWidth ?? (layout.isTablet && !embedded ? layout.modalMaxWidth : null);

    Widget wrapBodyWidth(Widget list) {
      if (maxBodyWidth == null || !maxBodyWidth.isFinite) return list;
      return LayoutBuilder(
        builder: (context, constraints) {
          if (constraints.maxWidth <= maxBodyWidth) return list;
          return Center(
            child: ConstrainedBox(
              constraints: BoxConstraints(maxWidth: maxBodyWidth),
              child: list,
            ),
          );
        },
      );
    }

    if (embedded) {
      final showBack = host?.showBack ?? false;
      final onBack = host?.onBack ?? () => Navigator.of(context).maybePop();
      final onClose = host?.onClose;
      final s = S.of(context);
      final topSafe = (host?.applyTopSafeArea ?? false) ? MediaQuery.viewPaddingOf(context).top : 0.0;
      final bottomPad = hasBottom ? widget.bottomBarHeight + 24 : math.max(safe.bottom, 20.0);
      return ColoredBox(
        color: bg,
        child: Column(
          children: <Widget>[
            Container(
              height: 52 + topSafe,
              padding: EdgeInsets.fromLTRB(6, topSafe, 6, 0),
              decoration: BoxDecoration(
                color: bg,
                border: Border(bottom: BorderSide(color: p.hairline, width: 0.75)),
              ),
              child: Row(
                children: <Widget>[
                  if (showBack)
                    PaneHeaderIconButton(
                      key: const ValueKey<String>('embedded-pane-back'),
                      icon: BotSeatIcons.chevronLeft,
                      semanticLabel: s.back,
                      onPressed: onBack,
                    )
                  else if (host?.leadingAccessory != null)
                    host!.leadingAccessory!
                  else
                    const SizedBox(width: 10),
                  Expanded(
                    child: widget.titleWidget ??
                        Text(
                          widget.title ?? '',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.rowTitle.copyWith(fontSize: 15.5),
                        ),
                  ),
                  for (final item in widget.trailing) item,
                  if (onClose != null)
                    PaneHeaderIconButton(
                      key: const ValueKey<String>('embedded-pane-close'),
                      icon: BotSeatIcons.close,
                      semanticLabel: s.close,
                      onPressed: onClose,
                    ),
                ],
              ),
            ),
            Expanded(
              child: Stack(
                children: <Widget>[
                  Positioned.fill(
                    child: wrapBodyWidth(
                      ListView(
                        controller: _controller,
                        padding: EdgeInsets.only(
                          top: 8 + widget.extraTopPadding,
                          bottom: bottomPad,
                        ),
                        children: widget.children,
                      ),
                    ),
                  ),
                  if (widget.overlay != null) Positioned.fill(child: widget.overlay!),
                  if (hasBottom) Positioned(left: 0, right: 0, bottom: 0, child: widget.bottomBar!),
                ],
              ),
            ),
          ],
        ),
      );
    }

    final bottomPad =
        hasBottom ? BotSeatMetrics.contentBottom(safe, barHeight: widget.bottomBarHeight) : safe.bottom + 28;
    Widget? leading = widget.leading;
    if (leading == null && widget.showBack) leading = const ShellBackButton();
    return GlassBudgetScope(
      child: ColoredBox(
        color: bg,
        child: Stack(
          children: <Widget>[
            Positioned.fill(
              child: ScrollEdgeFeather.underBars(
                context,
                hasBottomBar: hasBottom,
                child: wrapBodyWidth(
                  ListView(
                    controller: _controller,
                    padding: EdgeInsets.only(
                      top: BotSeatMetrics.contentTop(safe) + widget.extraTopPadding,
                      bottom: bottomPad,
                    ),
                    children: widget.children,
                  ),
                ),
              ),
            ),
            if (widget.overlay != null) Positioned.fill(child: widget.overlay!),
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              child: FloatingTopCapsuleBar(
                leading: leading,
                centerTitle: widget.centerTitle,
                scrollController: _controller,
                title: widget.titleWidget ?? (widget.title == null ? null : GlassTitlePill(title: widget.title!)),
                trailing: widget.trailing,
              ),
            ),
            if (hasBottom) Positioned(left: 0, right: 0, bottom: 0, child: widget.bottomBar!),
          ],
        ),
      ),
    );
  }
}

/// Large page title ("设置").
class ShellLargeTitle extends StatelessWidget {
  const ShellLargeTitle(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
      child: Text(text, style: BotSeatTheme.of(context).typography.largeTitle),
    );
  }
}

/// Tinted notice banner (info / warning / danger), static (no blur).
enum NoticeTone { info, warning, danger, success }

class ShellNotice extends StatelessWidget {
  const ShellNotice({
    super.key,
    required this.message,
    this.title,
    this.tone = NoticeTone.info,
    this.icon,
    this.action,
    this.margin = const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset, vertical: 6),
  });

  final String message;
  final String? title;
  final NoticeTone tone;
  final IconData? icon;
  final Widget? action;
  final EdgeInsetsGeometry margin;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final Color fg;
    switch (tone) {
      case NoticeTone.info:
        fg = p.link;
      case NoticeTone.warning:
        fg = p.warn;
      case NoticeTone.danger:
        fg = p.danger;
      case NoticeTone.success:
        fg = p.ok;
    }
    return Container(
      margin: margin,
      padding: const EdgeInsets.fromLTRB(12, 11, 12, 11),
      decoration: BoxDecoration(
        color: fg.withValues(alpha: p.isDark ? 0.16 : 0.09),
        borderRadius: BorderRadius.circular(BotSeatMetrics.subtleRadius),
        border: Border.all(color: fg.withValues(alpha: 0.22), width: 0.5),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.only(top: 1),
            child:
                Icon(icon ?? (tone == NoticeTone.info ? BotSeatIcons.info : BotSeatIcons.shield), size: 16, color: fg),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                if (title != null) ...<Widget>[
                  Text(title!, style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
                  const SizedBox(height: 2),
                ],
                Text(message, style: theme.typography.secondary.copyWith(color: p.text2)),
                if (action != null) ...<Widget>[const SizedBox(height: 6), action!],
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// Static card container (GlassTier.card, zero blur).
class ShellCard extends StatelessWidget {
  const ShellCard({
    super.key,
    required this.child,
    this.padding,
    this.margin = const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
    this.grouped = true,
  });

  final Widget child;
  final EdgeInsetsGeometry? padding;
  final EdgeInsetsGeometry margin;

  /// Uses the grouped surface color (settings pages) instead of `card`.
  final bool grouped;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: margin,
      child: Container(
        padding: padding ?? EdgeInsets.all(theme.density.cardPadding),
        decoration: BoxDecoration(
          color: grouped ? p.settingsSurface : p.card,
          borderRadius: BorderRadius.circular(BotSeatMetrics.cardRadius),
          border: Border.all(color: p.settingsBorder, width: 0.5),
        ),
        child: child,
      ),
    );
  }
}

/// Labelled single-line text field on a grouped surface (no Material).
class ShellTextField extends StatefulWidget {
  const ShellTextField({
    super.key,
    required this.controller,
    required this.placeholder,
    this.label,
    this.obscureText = false,
    this.keyboardType,
    this.maxLines = 1,
    this.minLines,
    this.onChanged,
    this.onSubmitted,
    this.mono = false,
    this.fieldKey,
  });

  final TextEditingController controller;
  final String placeholder;
  final String? label;
  final bool obscureText;
  final TextInputType? keyboardType;
  final int? maxLines;
  final int? minLines;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;
  final bool mono;

  /// Key applied to the inner [EditableText] (tests: `enterText`).
  final Key? fieldKey;

  @override
  State<ShellTextField> createState() => _ShellTextFieldState();
}

class _ShellTextFieldState extends State<ShellTextField> {
  final FocusNode _focus = FocusNode();

  @override
  void dispose() {
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final style = (widget.mono ? theme.typography.mono : theme.typography.body).copyWith(color: p.text);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset, vertical: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          if (widget.label != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 4, 12, 5),
              child: Text(widget.label!, style: theme.typography.groupHeader),
            ),
          GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: _focus.requestFocus,
            child: Container(
              constraints: const BoxConstraints(minHeight: BotSeatMetrics.minTouchTarget),
              padding: const EdgeInsets.symmetric(horizontal: 13, vertical: 12),
              decoration: BoxDecoration(
                color: p.settingsSurface,
                borderRadius: BorderRadius.circular(12),
                border: Border.all(color: p.settingsBorder, width: 0.5),
              ),
              child: Stack(
                children: <Widget>[
                  ValueListenableBuilder<TextEditingValue>(
                    valueListenable: widget.controller,
                    builder: (context, value, _) => value.text.isEmpty
                        ? Text(widget.placeholder, style: style.copyWith(color: p.muted), maxLines: 1)
                        : const SizedBox.shrink(),
                  ),
                  KeyedSubtree(
                    key: widget.fieldKey,
                    child: BotSeatTextInput(
                      controller: widget.controller,
                      focusNode: _focus,
                      style: style,
                      obscureText: widget.obscureText,
                      keyboardType: widget.keyboardType,
                      maxLines: widget.maxLines,
                      minLines: widget.minLines,
                      onChanged: widget.onChanged,
                      onSubmitted: widget.onSubmitted,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// Common sheet layout: title row (with close) + scrollable body + optional
/// pinned bottom actions.
class ShellSheetBody extends StatelessWidget {
  const ShellSheetBody(
      {super.key, required this.title, required this.children, this.subtitle, this.actions, this.leading});

  final String title;
  final String? subtitle;
  final Widget? leading;
  final List<Widget> children;
  final List<Widget>? actions;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(18, 2, 10, 6),
          child: Row(
            children: <Widget>[
              if (leading != null) ...<Widget>[leading!, const SizedBox(width: 10)],
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Text(title, style: theme.typography.pageTitle.copyWith(fontSize: 17)),
                    if (subtitle != null) ...<Widget>[
                      const SizedBox(height: 2),
                      Text(subtitle!, style: theme.typography.caption),
                    ],
                  ],
                ),
              ),
              GlassIconCapsuleButton(
                key: const ValueKey<String>('sheet-close'),
                icon: BotSeatIcons.close,
                embedded: true,
                iconSize: 18,
                semanticLabel: S.of(context).close,
                onPressed: () => Navigator.of(context).maybePop(),
              ),
            ],
          ),
        ),
        Expanded(
          child: ListView(
            padding: const EdgeInsets.only(bottom: 16),
            children: children,
          ),
        ),
        if (actions != null && actions!.isNotEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 6, 16, 10),
            child: Row(
              children: <Widget>[
                for (var i = 0; i < actions!.length; i++) ...<Widget>[
                  if (i > 0) const SizedBox(width: 10),
                  Expanded(child: actions![i]),
                ],
              ],
            ),
          ),
      ],
    );
  }
}

/// Destructive / neutral confirmation sheet. Resolves to `true` on confirm.
Future<bool> showShellConfirmSheet(
  BuildContext context, {
  required String title,
  required String message,
  required String confirmLabel,
  bool destructive = true,
  String? cancelLabel,
}) async {
  final result = await showLiquidGlassSheet<bool>(
    context: context,
    detents: const <double>[0.36],
    builder: (sheetContext) {
      final theme = BotSeatTheme.of(sheetContext);
      final s = S.of(sheetContext);
      return Padding(
        padding: const EdgeInsets.fromLTRB(20, 4, 20, 12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Text(title, style: theme.typography.pageTitle.copyWith(fontSize: 17), textAlign: TextAlign.center),
            const SizedBox(height: 8),
            Text(message,
                style: theme.typography.secondary.copyWith(color: theme.palette.text2), textAlign: TextAlign.center),
            const Spacer(),
            _DestructivePill(
              key: const ValueKey<String>('confirm-sheet-confirm'),
              label: confirmLabel,
              destructive: destructive,
              onPressed: () => Navigator.of(sheetContext).pop(true),
            ),
            const SizedBox(height: 4),
            PrimaryActionPill(
              key: const ValueKey<String>('confirm-sheet-cancel'),
              label: cancelLabel ?? s.cancel,
              secondary: true,
              expand: true,
              onPressed: () => Navigator.of(sheetContext).pop(false),
            ),
          ],
        ),
      );
    },
  );
  return result ?? false;
}

class _DestructivePill extends StatelessWidget {
  const _DestructivePill({super.key, required this.label, required this.onPressed, this.destructive = true});

  final String label;
  final VoidCallback onPressed;
  final bool destructive;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    if (!destructive) return PrimaryActionPill(label: label, expand: true, onPressed: onPressed);
    return Semantics(
      button: true,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.warning);
          onPressed();
        },
        child: Container(
          height: BotSeatMetrics.minTouchTarget,
          alignment: Alignment.center,
          decoration: BoxDecoration(color: p.danger.withValues(alpha: 0.12), borderRadius: BorderRadius.circular(999)),
          child: Text(label, style: theme.typography.button.copyWith(color: p.danger)),
        ),
      ),
    );
  }
}

/// Small solid capsule used inline in rows ("安装", "扫码", "更换").
class InlineCapsuleButton extends StatelessWidget {
  const InlineCapsuleButton(
      {super.key, required this.label, this.onPressed, this.outlined = false, this.onDark = false});

  final String label;
  final VoidCallback? onPressed;
  final bool outlined;

  /// Light capsule for gradient hero cards.
  final bool onDark;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final Color bg;
    final Color fg;
    if (onDark) {
      bg = const Color(0xEBFFFFFF);
      fg = const Color(0xFF111111);
    } else if (outlined) {
      bg = const Color(0x00000000);
      fg = p.text;
    } else {
      bg = p.surface;
      fg = p.link;
    }
    return Semantics(
      button: true,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onPressed == null
            ? null
            : () {
                playHaptic(HapticEffect.lightTap);
                onPressed!();
              },
        child: SizedBox(
          height: BotSeatMetrics.minTouchTarget,
          child: Center(
            widthFactor: 1,
            child: Container(
              height: 28,
              padding: const EdgeInsets.symmetric(horizontal: 13),
              alignment: Alignment.center,
              decoration: BoxDecoration(
                color: bg,
                borderRadius: BorderRadius.circular(999),
                border: outlined ? Border.all(color: p.separator) : null,
              ),
              child: Text(label,
                  style: theme.typography.secondary.copyWith(color: fg, fontWeight: uiWeight(FontWeight.w600))),
            ),
          ),
        ),
      ),
    );
  }
}

/// Formats an integer with thousands separators ("1,284,530").
String formatThousands(int value) {
  final digits = value.abs().toString();
  final buffer = StringBuffer(value < 0 ? '-' : '');
  for (var i = 0; i < digits.length; i++) {
    if (i > 0 && (digits.length - i) % 3 == 0) buffer.write(',');
    buffer.write(digits[i]);
  }
  return buffer.toString();
}

/// Strips the scheme from a server URL for compact display.
String displayHost(String url) {
  final uri = Uri.tryParse(url);
  if (uri == null || uri.host.isEmpty) return url;
  return uri.hasPort ? '${uri.host}:${uri.port}' : uri.host;
}
