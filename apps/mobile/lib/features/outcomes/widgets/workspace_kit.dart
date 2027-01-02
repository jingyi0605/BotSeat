import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/widgets.dart';

/// Shared building blocks for the Step 4 feature screens (outcomes, bot
/// details, routines, marketplace). Everything here is static (zero live
/// blur) except the floating bars, which each share one backdrop.

/// Standard screen shell: [GlassBudgetScope] + scrollable content that dives
/// under a floating top capsule bar (and optional bottom bar).
class FeatureScaffold extends StatefulWidget {
  const FeatureScaffold({
    super.key,
    required this.children,
    this.leading,
    this.title,
    this.trailing = const <Widget>[],
    this.embeddedTitle,
    this.embeddedTrailing = const <Widget>[],
    this.centerTitle = true,
    this.bottomBar,
    this.bottomBarHeight = BotSeatMetrics.bottomBarHeight,
    this.grouped = false,
    this.background,
    this.contentTopOffset = 0,
    this.wrapBudget = true,
    this.scrollKey,
  });

  final List<Widget> children;
  final Widget? leading;
  final Widget? title;
  final List<Widget> trailing;

  /// Non-blur header title shown when embedded inside a tablet workspace pane.
  final Widget? embeddedTitle;

  /// Non-blur header actions shown when embedded inside a tablet workspace pane.
  final List<Widget> embeddedTrailing;
  final bool centerTitle;
  final Widget? bottomBar;
  final double bottomBarHeight;

  /// Settings-style grouped background (`#F2F2F7` / `#1C1C1C`).
  final bool grouped;

  /// Decorative layer painted behind the content (e.g. the hero glow).
  final Widget? background;
  final double contentTopOffset;

  /// False when the caller already owns a [GlassBudgetScope].
  final bool wrapBudget;
  final Key? scrollKey;

  @override
  State<FeatureScaffold> createState() => _FeatureScaffoldState();
}

class _FeatureScaffoldState extends State<FeatureScaffold> {
  final ScrollController _scroll = ScrollController();

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final layout = ResponsiveScope.of(context);
    final embedded = EmbeddedPaneHost.maybeOf(context)?.embedded ?? false;
    final safe = MediaQuery.paddingOf(context);
    final hasBottom = widget.bottomBar != null && !embedded;
    final top = embedded
        ? 12.0 + widget.contentTopOffset
        : BotSeatMetrics.contentTop(safe) + widget.contentTopOffset;
    final bottom = hasBottom
        ? BotSeatMetrics.contentBottom(safe, barHeight: widget.bottomBarHeight)
        : safe.bottom + 28;
    final Widget rawList = ListView(
      key: widget.scrollKey,
      controller: _scroll,
      padding: EdgeInsets.only(top: top, bottom: bottom),
      children: widget.children,
    );
    final Widget list = layout.isTablet
        ? LayoutBuilder(
            builder: (context, constraints) {
              const maxW = 1020.0;
              if (constraints.maxWidth <= maxW) return rawList;
              return Center(
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: maxW),
                  child: rawList,
                ),
              );
            },
          )
        : rawList;
    final hasEmbeddedSubHeader =
        embedded && (widget.embeddedTitle != null || widget.embeddedTrailing.isNotEmpty);
    final Widget bodyContent = Stack(
      children: <Widget>[
        Positioned.fill(child: ColoredBox(color: widget.grouped ? p.settingsBackground : p.background)),
        if (widget.background != null) widget.background!,
        Positioned.fill(
          child: ScrollEdgeFeather.underBars(
            context,
            hasBottomBar: hasBottom,
            child: list,
          ),
        ),
        if (!embedded)
          Positioned(
            left: 0,
            right: 0,
            top: 0,
            child: FloatingTopCapsuleBar(
              scrollController: _scroll,
              centerTitle: widget.centerTitle,
              leading: widget.leading,
              title: widget.title,
              trailing: widget.trailing,
            ),
          ),
        if (hasBottom) Positioned(left: 0, right: 0, bottom: 0, child: widget.bottomBar!),
      ],
    );
    Widget body = hasEmbeddedSubHeader
        ? ColoredBox(
            color: widget.grouped ? p.settingsBackground : p.background,
            child: Column(
              children: <Widget>[
                Container(
                  height: 46,
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  decoration: BoxDecoration(
                    color: widget.grouped ? p.settingsBackground : p.background,
                    border: Border(bottom: BorderSide(color: p.hairline, width: 0.75)),
                  ),
                  child: Row(
                    children: <Widget>[
                      if (widget.embeddedTitle != null) Expanded(child: widget.embeddedTitle!) else const Spacer(),
                      for (final action in widget.embeddedTrailing) action,
                    ],
                  ),
                ),
                Expanded(child: bodyContent),
              ],
            ),
          )
        : bodyContent;
    if (widget.wrapBudget && !embedded) body = GlassBudgetScope(child: body);
    return body;
  }
}

/// Glass back button (`chev-l`).
class GlassBackButton extends StatelessWidget {
  const GlassBackButton({super.key, this.onPressed});

  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    return GlassIconCapsuleButton(
      key: const ValueKey<String>('glass-back'),
      icon: BotSeatIcons.chevronLeft,
      semanticLabel: context.strings.back,
      onPressed: onPressed ?? () => Navigator.of(context).maybePop(),
    );
  }
}

/// Text-only glass title pill used as the page title.
class PageTitlePill extends StatelessWidget {
  const PageTitlePill(this.title, {super.key, this.trailingIcon, this.onPressed, this.subtitle});

  final String title;
  final IconData? trailingIcon;
  final VoidCallback? onPressed;
  final String? subtitle;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    if (trailingIcon == null) {
      return GlassTitlePill(title: title, onPressed: onPressed, subtitle: subtitle == null ? null : Text(subtitle!));
    }
    final t = BotSeatTheme.of(context).typography;
    return GlassPressable(
      onPressed: onPressed,
      semanticLabel: title,
      pressedScale: 0.98,
      builder: (context, boost) => LiquidGlassSurface(
        tier: GlassTier.floating,
        height: BotSeatMetrics.topBarHeight,
        pressBoost: boost,
        debugLabel: 'title-pill',
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Flexible(child: Text(title, style: t.pageTitle, maxLines: 1, overflow: TextOverflow.ellipsis)),
              const SizedBox(width: 3),
              Icon(trailingIcon, size: 14, color: p.muted),
            ],
          ),
        ),
      ),
    );
  }
}

/// Static content card (glass.css `.card`): white / `#1C1C1E`, 16dp corners.
class FeatureCard extends StatelessWidget {
  const FeatureCard({super.key, required this.child, this.padding, this.margin, this.radius = 16, this.color});

  final Widget child;
  final EdgeInsetsGeometry? padding;
  final EdgeInsetsGeometry? margin;
  final double radius;
  final Color? color;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: margin ?? const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
      child: LiquidGlassSurface(
        tier: GlassTier.card,
        borderRadius: BorderRadius.circular(radius),
        tintOverride: color,
        padding: padding,
        child: ClipRRect(borderRadius: BorderRadius.circular(radius), child: child),
      ),
    );
  }
}

/// Column of rows separated by inset hairlines (inside a [FeatureCard]).
class DividedColumn extends StatelessWidget {
  const DividedColumn({super.key, required this.children, this.inset = 0});

  final List<Widget> children;
  final double inset;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        for (var i = 0; i < children.length; i++) ...<Widget>[
          if (i > 0)
            Padding(
              padding: EdgeInsets.only(left: inset),
              child: SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
            ),
          children[i],
        ],
      ],
    );
  }
}

/// Section header (glass.css `.h-sec`) with optional count and "more" link.
class FeatureSectionHeader extends StatelessWidget {
  const FeatureSectionHeader(
      {super.key, required this.title, this.count, this.more, this.onMore, this.topPadding = 14});

  final String title;
  final String? count;
  final String? more;
  final VoidCallback? onMore;
  final double topPadding;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final t = theme.typography;
    return Padding(
      padding: EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX + 2, topPadding, BotSeatMetrics.pagePaddingX, 6),
      child: Row(
        children: <Widget>[
          Text(title, style: t.sectionHeader.copyWith(color: p.text, fontSize: 13)),
          if (count != null) ...<Widget>[
            const SizedBox(width: 6),
            Text(count!, style: t.caption.copyWith(color: p.faint, fontWeight: FontWeight.w500)),
          ],
          const Spacer(),
          if (more != null)
            GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: onMore == null
                  ? null
                  : () {
                      playHaptic(HapticEffect.lightTap);
                      onMore!();
                    },
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 28),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Text(more!, style: t.secondary.copyWith(fontSize: 12, fontWeight: FontWeight.w500)),
                    Icon(BotSeatIcons.chevronRight, size: 14, color: p.muted),
                  ],
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// Small rounded capsule button used inline in rows (glass.css `.btn.sm`).
class InlinePill extends StatelessWidget {
  const InlinePill(
      {super.key,
      required this.label,
      this.onTap,
      this.primary = false,
      this.outlined = false,
      this.icon,
      this.danger = false});

  final String label;
  final VoidCallback? onTap;
  final bool primary;
  final bool outlined;
  final bool danger;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final bg = primary ? p.primary : (outlined ? const Color(0x00000000) : p.surface);
    final fg = primary ? p.onPrimary : (danger ? p.danger : p.text);
    final enabled = onTap != null;
    return Semantics(
      button: true,
      enabled: enabled,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: !enabled
            ? null
            : () {
                playHaptic(HapticEffect.lightTap);
                onTap!();
              },
        child: ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 32, minWidth: 32),
          child: Center(
            widthFactor: 1,
            child: Opacity(
              opacity: enabled ? 1 : 0.4,
              child: Container(
                height: 26,
                padding: const EdgeInsets.symmetric(horizontal: 10),
                decoration: BoxDecoration(
                  color: bg,
                  borderRadius: BorderRadius.circular(999),
                  border: outlined ? Border.all(color: p.separator) : null,
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    if (icon != null) ...<Widget>[Icon(icon, size: 13, color: fg), const SizedBox(width: 3)],
                    Text(label,
                        style: theme.typography.caption
                            .copyWith(color: fg, fontWeight: uiWeight(FontWeight.w600), height: 1.1)),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Horizontally scrolling chip row.
class ChipRow extends StatelessWidget {
  const ChipRow({super.key, required this.children, this.padding});

  final List<Widget> children;
  final EdgeInsetsGeometry? padding;

  @override
  Widget build(BuildContext context) {
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      padding: padding ?? const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
      child: Row(
        children: <Widget>[
          for (var i = 0; i < children.length; i++) ...<Widget>[
            if (i > 0) const SizedBox(width: 6),
            children[i],
          ],
        ],
      ),
    );
  }
}

/// 4dp rounded progress bar (glass.css `.prog`).
class ThinProgressBar extends StatelessWidget {
  const ThinProgressBar({super.key, required this.value});

  final double value;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return ClipRRect(
      borderRadius: BorderRadius.circular(2),
      child: SizedBox(
        height: 4,
        child: Stack(
          children: <Widget>[
            Positioned.fill(child: ColoredBox(color: p.surface)),
            FractionallySizedBox(
              widthFactor: value.clamp(0.0, 1.0),
              child: DecoratedBox(
                decoration: BoxDecoration(color: p.primary, borderRadius: BorderRadius.circular(2)),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Segmented step progress (glass.css `.steps`): done / active / pending.
class StepSegmentsBar extends StatelessWidget {
  const StepSegmentsBar({super.key, required this.done, required this.total, this.active = true});

  final int done;
  final int total;
  final bool active;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Row(
      children: <Widget>[
        for (var i = 0; i < total; i++) ...<Widget>[
          if (i > 0) const SizedBox(width: 3),
          Expanded(
            child: Container(
              height: 4,
              decoration: BoxDecoration(
                borderRadius: BorderRadius.circular(2),
                color: i < done ? p.primary : (i == done && active ? null : p.surface),
                gradient: i == done && active ? LinearGradient(colors: <Color>[p.primary, p.faint]) : null,
              ),
            ),
          ),
        ],
      ],
    );
  }
}

/// Compact stat tile (glass.css `.st`); `hot` = solid primary.
class StatTile extends StatelessWidget {
  const StatTile({super.key, required this.value, required this.label, this.hot = false, this.onTap});

  final String value;
  final String label;
  final bool hot;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final fg = hot ? p.onPrimary : p.text;
    return Semantics(
      button: onTap != null,
      label: '$value $label',
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.fromLTRB(10, 9, 8, 8),
          decoration: BoxDecoration(color: hot ? p.primary : p.surface, borderRadius: BorderRadius.circular(15)),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Text(value, style: theme.typography.statNumber.copyWith(fontSize: 21, color: fg)),
              const SizedBox(height: 2),
              Text(
                label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: theme.typography.caption.copyWith(
                  fontSize: 11,
                  color: hot ? p.onPrimary.withValues(alpha: 0.72) : p.muted,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Inline notice banner (success / error) shown at the top of a screen's
/// content. Screens keep the message in state, so nothing relies on timers.
class NoticeBanner extends StatelessWidget {
  const NoticeBanner({super.key, required this.message, this.error = false, this.onClose});

  final String message;
  final bool error;
  final VoidCallback? onClose;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final colors = theme.palette.status(error ? StatusTone.overdue : StatusTone.success);
    return Padding(
      padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 4, BotSeatMetrics.cardInset, 6),
      child: Container(
        key: ValueKey<String>(error ? 'notice-error' : 'notice-ok'),
        padding: const EdgeInsets.fromLTRB(12, 8, 6, 8),
        decoration: BoxDecoration(color: colors.background, borderRadius: BorderRadius.circular(12)),
        child: Row(
          children: <Widget>[
            Icon(error ? BotSeatIcons.info : BotSeatIcons.checkCircle, size: 16, color: colors.foreground),
            const SizedBox(width: 8),
            Expanded(
              child: Text(message,
                  style: theme.typography.secondary.copyWith(color: colors.foreground, fontWeight: FontWeight.w500)),
            ),
            if (onClose != null)
              GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: onClose,
                child:
                    SizedBox.square(dimension: 28, child: Icon(BotSeatIcons.close, size: 14, color: colors.foreground)),
              ),
          ],
        ),
      ),
    );
  }
}

/// Mixin for screens that show [NoticeBanner] feedback.
mixin NoticeState<T extends StatefulWidget> on State<T> {
  String? notice;
  bool noticeIsError = false;

  void showNotice(String message, {bool error = false}) {
    if (!mounted) return;
    playHaptic(error ? HapticEffect.error : HapticEffect.success);
    setState(() {
      notice = message;
      noticeIsError = error;
    });
  }

  void clearNotice() {
    if (notice == null) return;
    setState(() => notice = null);
  }

  Widget noticeSlot() {
    final message = notice;
    if (message == null) return const SizedBox.shrink();
    return NoticeBanner(message: message, error: noticeIsError, onClose: clearNotice);
  }
}

/// Labeled text field row for grouped forms (glass.css `.field`).
class LabeledField extends StatefulWidget {
  const LabeledField({
    super.key,
    required this.label,
    required this.controller,
    this.placeholder,
    this.maxLines = 1,
    this.minLines,
    this.fieldKey,
    this.keyboardType,
  });

  final String label;
  final TextEditingController controller;
  final String? placeholder;
  final int? maxLines;
  final int? minLines;
  final Key? fieldKey;
  final TextInputType? keyboardType;

  @override
  State<LabeledField> createState() => _LabeledFieldState();
}

class _LabeledFieldState extends State<LabeledField> {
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
    final style = theme.typography.body.copyWith(fontSize: 14.5);
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () => _focus.requestFocus(),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(14, 9, 14, 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Text(widget.label, style: theme.typography.caption),
            const SizedBox(height: 2),
            Stack(
              children: <Widget>[
                if (widget.placeholder != null)
                  ValueListenableBuilder<TextEditingValue>(
                    valueListenable: widget.controller,
                    builder: (context, value, _) => value.text.isEmpty
                        ? Text(widget.placeholder!, style: style.copyWith(color: p.faint))
                        : const SizedBox.shrink(),
                  ),
                BotSeatTextInput(
                  key: widget.fieldKey,
                  controller: widget.controller,
                  focusNode: _focus,
                  style: style,
                  maxLines: widget.maxLines,
                  minLines: widget.minLines,
                  keyboardType: widget.keyboardType,
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

/// Bordered multi-line text area (composer-style).
class TextAreaBox extends StatefulWidget {
  const TextAreaBox({
    super.key,
    required this.controller,
    this.placeholder,
    this.minLines = 3,
    this.fieldKey,
    this.readOnly = false,
  });

  final TextEditingController controller;
  final String? placeholder;
  final int minLines;
  final Key? fieldKey;
  final bool readOnly;

  @override
  State<TextAreaBox> createState() => _TextAreaBoxState();
}

class _TextAreaBoxState extends State<TextAreaBox> {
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
    final style = theme.typography.body;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: widget.readOnly ? null : () => _focus.requestFocus(),
      child: Container(
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(14)),
        child: Stack(
          children: <Widget>[
            if (widget.placeholder != null)
              ValueListenableBuilder<TextEditingValue>(
                valueListenable: widget.controller,
                builder: (context, value, _) => value.text.isEmpty
                    ? Text(widget.placeholder!, style: style.copyWith(color: p.muted))
                    : const SizedBox.shrink(),
              ),
            BotSeatTextInput(
              key: widget.fieldKey,
              controller: widget.controller,
              focusNode: _focus,
              style: style,
              readOnly: widget.readOnly,
              maxLines: null,
              minLines: widget.minLines,
              keyboardType: TextInputType.multiline,
            ),
          ],
        ),
      ),
    );
  }
}

/// Option entry for [showOptionSheet].
@immutable
class SheetOption<T> {
  const SheetOption(
      {required this.value,
      required this.label,
      this.subtitle,
      this.icon,
      this.destructive = false,
      this.selected = false});

  final T value;
  final String label;
  final String? subtitle;
  final IconData? icon;
  final bool destructive;
  final bool selected;
}

/// Liquid glass action sheet returning the chosen option value.
Future<T?> showOptionSheet<T>(
  BuildContext context, {
  required String title,
  required List<SheetOption<T>> options,
  String? message,
}) {
  return showLiquidGlassSheet<T>(
    context: context,
    detents: <double>[options.length > 5 ? 0.7 : 0.5, 0.9],
    builder: (sheetContext) {
      final theme = BotSeatTheme.of(sheetContext);
      final p = theme.palette;
      return ListView(
        padding: const EdgeInsets.only(bottom: 16),
        children: <Widget>[
          SheetTitle(title: title, message: message),
          GroupedSection(
            children: <Widget>[
              for (final o in options)
                GroupedRow(
                  key: ValueKey<String>('sheet-option-${o.label}'),
                  title: o.label,
                  subtitle: o.subtitle,
                  icon: o.icon,
                  destructive: o.destructive,
                  iconColor: o.destructive ? p.danger : null,
                  trailing: o.selected ? Icon(BotSeatIcons.check, size: 18, color: p.text) : null,
                  onTap: () => Navigator.of(sheetContext).pop(o.value),
                ),
            ],
          ),
        ],
      );
    },
  );
}

/// Confirmation sheet; resolves true only when the user confirms.
Future<bool> showConfirmSheet(
  BuildContext context, {
  required String title,
  required String message,
  required String confirmLabel,
  bool destructive = false,
}) async {
  final result = await showLiquidGlassSheet<bool>(
    context: context,
    detents: const <double>[0.4],
    builder: (sheetContext) {
      final theme = BotSeatTheme.of(sheetContext);
      final s = S.of(sheetContext);
      return Padding(
        padding: const EdgeInsets.fromLTRB(20, 4, 20, 12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Text(title, style: theme.typography.rowTitle.copyWith(fontSize: 17), textAlign: TextAlign.center),
            const SizedBox(height: 8),
            Text(message, style: theme.typography.secondary, textAlign: TextAlign.center),
            const Spacer(),
            DecoratedBox(
              decoration: BoxDecoration(
                color: destructive ? theme.palette.danger : theme.palette.primary,
                borderRadius: BorderRadius.circular(999),
              ),
              child: GestureDetector(
                key: const ValueKey<String>('confirm-sheet-ok'),
                behavior: HitTestBehavior.opaque,
                onTap: () {
                  playHaptic(destructive ? HapticEffect.warning : HapticEffect.mediumImpact);
                  Navigator.of(sheetContext).pop(true);
                },
                child: SizedBox(
                  height: 46,
                  child: Center(
                    child: Text(
                      confirmLabel,
                      style: theme.typography.button.copyWith(
                        color: destructive ? const Color(0xFFFFFFFF) : theme.palette.onPrimary,
                      ),
                    ),
                  ),
                ),
              ),
            ),
            const SizedBox(height: 6),
            PrimaryActionPill(
                label: s.cancel, secondary: true, expand: true, onPressed: () => Navigator.of(sheetContext).pop(false)),
          ],
        ),
      );
    },
  );
  return result ?? false;
}

/// Title block for sheets.
class SheetTitle extends StatelessWidget {
  const SheetTitle({super.key, required this.title, this.message, this.trailing});

  final String title;
  final String? message;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 2, 14, 8),
      child: Row(
        children: <Widget>[
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(title,
                    style: theme.typography.rowTitle.copyWith(fontSize: 17, fontWeight: uiWeight(FontWeight.w700))),
                if (message != null) ...<Widget>[
                  const SizedBox(height: 3),
                  Text(message!, style: theme.typography.secondary),
                ],
              ],
            ),
          ),
          if (trailing != null) trailing!,
        ],
      ),
    );
  }
}

/// Friendly empty / disabled state card.
class EmptyStateCard extends StatelessWidget {
  const EmptyStateCard({super.key, required this.icon, required this.title, this.message, this.action});

  final IconData icon;
  final String title;
  final String? message;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: const EdgeInsets.fromLTRB(24, 36, 24, 24),
      child: Column(
        children: <Widget>[
          Container(
            width: 52,
            height: 52,
            decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(16)),
            child: Icon(icon, size: 24, color: p.muted),
          ),
          const SizedBox(height: 12),
          Text(title, style: theme.typography.rowTitle, textAlign: TextAlign.center),
          if (message != null) ...<Widget>[
            const SizedBox(height: 4),
            Text(message!, style: theme.typography.secondary, textAlign: TextAlign.center),
          ],
          if (action != null) ...<Widget>[const SizedBox(height: 12), action!],
        ],
      ),
    );
  }
}

/// Key / value line used in detail screens.
class KeyValueLine extends StatelessWidget {
  const KeyValueLine({super.key, required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 7),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          SizedBox(width: 86, child: Text(label, style: theme.typography.secondary)),
          Expanded(child: Text(value, style: theme.typography.body.copyWith(fontSize: 13.5))),
        ],
      ),
    );
  }
}

/// Formats `M/d` (zh `12 月 25 日`).
String shortDate(DateTime d, AppLocale locale) =>
    locale == AppLocale.zh ? '${d.month} 月 ${d.day} 日' : '${_monthsEn[d.month - 1]} ${d.day}';

String weekdayLabel(DateTime d, AppLocale locale) {
  const zh = <String>['周一', '周二', '周三', '周四', '周五', '周六', '周日'];
  const en = <String>['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
  return (locale == AppLocale.zh ? zh : en)[d.weekday - 1];
}

String hhmm(DateTime d) => '${d.hour.toString().padLeft(2, '0')}:${d.minute.toString().padLeft(2, '0')}';

const List<String> _monthsEn = <String>[
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec'
];

String monthNameEn(int month) => _monthsEn[month - 1];

bool sameDay(DateTime a, DateTime b) => a.year == b.year && a.month == b.month && a.day == b.day;
