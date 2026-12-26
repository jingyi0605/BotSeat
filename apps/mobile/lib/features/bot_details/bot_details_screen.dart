import 'dart:async';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../chat/activity_panel_sheet.dart';
import '../rich_media/media_models.dart';
import '../settings/shell_kit.dart';
import '../voice/live_voice_sheet.dart';

/// `/bot/:id/details` — Bot overview (`06-bot-details.html`, `tasks.md` 3.5).
///
/// Frameless canvas with an ambient radial glow behind the hero avatar, a
/// floating top bar (back + standalone memory button, the only live glass on
/// the page), 4 quick-action cards (Chat / Call / Computer / Settings), active
/// tasks with progress, library thumbnails and the routine toggle list. Every
/// section is an opaque static surface (zero blur) bound to live
/// [AppController] data.
class BotDetailsScreen extends StatefulWidget {
  const BotDetailsScreen({super.key, required this.botId});

  final String botId;

  @override
  State<BotDetailsScreen> createState() => _BotDetailsScreenState();
}

class _BotDetailsScreenState extends State<BotDetailsScreen> {
  String? _toast;

  void _showToast(String msg) {
    setState(() => _toast = msg);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted && _toast == msg) setState(() => _toast = null);
    });
  }

  void _push(String route, {Object? arguments}) => Navigator.of(context).pushNamed(route, arguments: arguments);

  Future<void> _toggleRoutineLive(AppController controller, RoutineItem routine) async {
    final action = routine.enabled ? 'pause' : 'resume';
    controller.toggleRoutine(routine.id);
    if (!controller.isLive) return;
    try {
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/routines/${Uri.encodeComponent(routine.id)}/$action',
      );
    } catch (err) {
      controller.toggleRoutine(routine.id);
      if (mounted) _showToast(FfiSignInDelegate.formatMobileError(err));
    }
  }

  void _openLibraryEntry(LibraryEntry entry, AppLocale locale) {
    switch (entry.kind) {
      case LibraryKind.image:
      case LibraryKind.video:
        final video = entry.kind == LibraryKind.video;
        _push(
          AppRoutes.mediaViewer,
          arguments: MediaViewerArgs(
            items: <MediaItem>[
              MediaItem(
                id: entry.id,
                title: entry.title.resolve(locale),
                kind: video ? MediaItemKind.video : MediaItemKind.image,
                colors: video ? _ThumbColors.videoGradient : _ThumbColors.imageGradient,
                caption: entry.meta,
              ),
            ],
          ),
        );
      case LibraryKind.pdf:
      case LibraryKind.xlsx:
      case LibraryKind.pptx:
      case LibraryKind.note:
      case LibraryKind.docx:
      case LibraryKind.json:
        _push(AppRoutes.documentViewer, arguments: entry);
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final bot = controller.botById(widget.botId) ?? controller.bots.firstOrNull;

    return ShellPage(
      background: ShellBackground.plain,
      extraTopPadding: -6,
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('bot-details-memory-btn'),
          icon: BotSeatIcons.brain,
          semanticLabel: s.tr('记忆', 'Memory'),
          onPressed: bot == null ? null : () => _push(AppRoutes.botMemoryPath(bot.id)),
        ),
      ],
      overlay: _toast == null ? null : _Toast(message: _toast!),
      children: bot == null ? <Widget>[const _LoadingPlaceholder()] : _sections(context, controller, bot),
    );
  }

  List<Widget> _sections(BuildContext context, AppController controller, BotProfile bot) {
    final s = S.of(context);
    final locale = s.locale;
    final conv = controller.conversationForBot(bot.id);
    final tasks = controller.tasksFor(bot.id);
    final routines = controller.routinesFor(bot.id);
    final lib = controller.libraryFor(bot.id);
    final libraryCount = bot.libraryCount > lib.length ? bot.libraryCount : lib.length;
    final showModel = !controller.isEnterprise && bot.model.trim().isNotEmpty;

    return <Widget>[
      _Hero(
        bot: bot,
        imageBytes: controller.avatarBytesFor(bot.avatarUrl),
        showModel: showModel,
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 14, BotSeatMetrics.cardInset, 2),
        child: Row(
          children: <Widget>[
            Expanded(
              child: _QuickActionCard(
                key: const ValueKey<String>('bot-details-qa-chat'),
                icon: BotSeatIcons.message,
                label: s.tr('对话', 'Chat'),
                onTap: () {
                  if (conv != null) {
                    _push(AppRoutes.chatPath(conv.id));
                  } else {
                    _showToast(s.tr('暂无与该机器人的对话', 'No conversation with this bot yet'));
                  }
                },
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: _QuickActionCard(
                key: const ValueKey<String>('bot-details-qa-call'),
                icon: BotSeatIcons.phone,
                label: s.tr('通话', 'Call'),
                onTap: () => showLiveVoiceSheet(
                  context,
                  conversationId: conv?.id ?? bot.id,
                  initialBotIds: <String>[bot.id],
                ),
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: _QuickActionCard(
                key: const ValueKey<String>('bot-details-qa-computer'),
                icon: BotSeatIcons.display,
                label: s.tr('云电脑', 'Computer'),
                onTap: () => _push(AppRoutes.botComputerPath(bot.id)),
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: _QuickActionCard(
                key: const ValueKey<String>('bot-details-settings-btn'),
                icon: BotSeatIcons.gear,
                label: s.tr('设置', 'Settings'),
                onTap: () => _push(AppRoutes.botSettingsPath(bot.id)),
              ),
            ),
          ],
        ),
      ),

      // 正在进行
      _SectionHeader(
        title: s.tr('正在进行', 'In progress'),
        moreLabel: s.tr('活动', 'Activity'),
        moreKey: 'bot-details-activity-btn',
        onMore: () => showActivityPanelSheet(context, botId: bot.id),
      ),
      if (tasks.isEmpty)
        _EmptyRow(
          key: const ValueKey<String>('bot-details-tasks-empty'),
          icon: BotSeatIcons.check,
          label: s.tr('暂无进行中的任务', 'Nothing in progress'),
          onTap: () => showActivityPanelSheet(context, botId: bot.id),
        )
      else
        _Card(
          children: <Widget>[
            for (final t in tasks)
              _TaskRow(
                key: ValueKey<String>('bot-details-task-${t.id}'),
                task: t,
                onTap: () => showActivityPanelSheet(context, botId: bot.id),
              ),
          ],
        ),

      // 资料库
      _SectionHeader(
        title: s.tr('资料库', 'Library'),
        count: s.tr('$libraryCount 份', '$libraryCount files'),
        moreLabel: s.tr('全部', 'All'),
        moreKey: 'bot-details-library-all',
        onMore: () => _push(AppRoutes.botLibraryPath(bot.id)),
      ),
      if (lib.isEmpty)
        _EmptyRow(
          key: const ValueKey<String>('bot-details-library-empty'),
          icon: BotSeatIcons.folder,
          label: s.tr('暂无资料，机器人产出的文档会出现在这里', 'No files yet — bot outputs will appear here'),
          onTap: () => _push(AppRoutes.botLibraryPath(bot.id)),
        )
      else
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: Row(
            children: <Widget>[
              for (var i = 0; i < 4; i++) ...<Widget>[
                if (i > 0) const SizedBox(width: 8),
                Expanded(
                  child: i < lib.length
                      ? _FileThumb(
                          key: ValueKey<String>('bot-details-file-${lib[i].id}'),
                          entry: lib[i],
                          onTap: () => _openLibraryEntry(lib[i], locale),
                        )
                      : const SizedBox(height: 84),
                ),
              ],
            ],
          ),
        ),

      // 定时任务
      _SectionHeader(
        title: s.tr('定时任务', 'Routines'),
        moreLabel: s.tr('管理', 'Manage'),
        moreKey: 'bot-details-routines-manage',
        onMore: () => _push(AppRoutes.routines),
      ),
      if (routines.isEmpty)
        _EmptyRow(
          key: const ValueKey<String>('bot-details-routines-empty'),
          icon: BotSeatIcons.clock,
          label: s.tr('暂无定时任务，点此创建', 'No routines yet — tap to create'),
          onTap: () => _push(AppRoutes.routines),
        )
      else
        _Card(
          children: <Widget>[
            for (final r in routines)
              _RoutineRow(
                key: ValueKey<String>('bot-details-routine-${r.id}'),
                routine: r,
                onToggle: () => unawaited(_toggleRoutineLive(controller, r)),
              ),
          ],
        ),
    ];
  }
}

/// `.card` from `glass.css`: card fill, 0.5px hairline ring and a faint lift
/// shadow in light mode (hairline only in dark). Zero blur.
BoxDecoration _cardDecoration(BotSeatPalette p, {double radius = BotSeatMetrics.cardRadius}) {
  return BoxDecoration(
    color: p.card,
    borderRadius: BorderRadius.circular(radius),
    boxShadow: <BoxShadow>[
      BoxShadow(color: p.hairline, spreadRadius: 0.5),
      if (!p.isDark) ...const <BoxShadow>[
        BoxShadow(color: Color(0x06000000), blurRadius: 2, offset: Offset(0, 1)),
        BoxShadow(color: Color(0x09000000), blurRadius: 14, offset: Offset(0, 5)),
      ],
    ],
  );
}

class _LoadingPlaceholder extends StatelessWidget {
  const _LoadingPlaceholder();

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      key: const ValueKey<String>('bot-details-loading'),
      padding: const EdgeInsets.fromLTRB(32, 120, 32, 0),
      child: Text(
        S.of(context).tr('正在加载机器人…', 'Loading bot…'),
        textAlign: TextAlign.center,
        style: theme.typography.secondary,
      ),
    );
  }
}

class _Toast extends StatelessWidget {
  const _Toast({required this.message});

  final String message;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final safe = MediaQuery.paddingOf(context);
    return IgnorePointer(
      child: Align(
        alignment: Alignment.bottomCenter,
        child: Padding(
          padding: EdgeInsets.fromLTRB(24, 0, 24, safe.bottom + 24),
          child: Container(
            key: const ValueKey<String>('bot-details-toast'),
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
            decoration: BoxDecoration(
              color: p.text.withValues(alpha: p.isDark ? 0.92 : 0.86),
              borderRadius: BorderRadius.circular(999),
            ),
            child: Text(
              message,
              textAlign: TextAlign.center,
              style: theme.typography.secondary.copyWith(color: p.background, fontWeight: FontWeight.w500),
            ),
          ),
        ),
      ),
    );
  }
}

/// Hero: ambient radial glow, 82dp avatar, name, description and pill stats.
class _Hero extends StatelessWidget {
  const _Hero({required this.bot, required this.imageBytes, required this.showModel});

  final BotProfile bot;
  final Uint8List? imageBytes;
  final bool showModel;

  static const double _glowWidth = 340;
  static const double _glowHeight = 240;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final tint = bot.avatar.color.body;
    final alpha = p.isDark ? 0.20 : 0.24;
    return Stack(
      clipBehavior: Clip.none,
      alignment: Alignment.topCenter,
      children: <Widget>[
        // Mockup: glow top at 32px, hero at content-top - 6px (≈ 66px lower).
        Positioned(
          top: -66,
          child: IgnorePointer(
            child: SizedBox(
              key: const ValueKey<String>('bot-details-glow'),
              width: _glowWidth,
              height: _glowHeight,
              child: Center(
                // A square radial gradient stretched horizontally reproduces the
                // CSS `radial-gradient(closest-side)` oval.
                child: Transform.scale(
                  scaleX: _glowWidth / _glowHeight,
                  scaleY: 1,
                  child: SizedBox.square(
                    dimension: _glowHeight,
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        gradient: RadialGradient(
                          radius: 0.5,
                          colors: <Color>[
                            tint.withValues(alpha: alpha),
                            tint.withValues(alpha: alpha * 0.5),
                            tint.withValues(alpha: 0),
                          ],
                          stops: const <double>[0, 0.5, 1],
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
        SizedBox(
          width: double.infinity,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              BotAvatar(
                spec: bot.avatar,
                size: 82,
                active: bot.working,
                imageBytes: imageBytes,
                semanticLabel: bot.name.resolve(s.locale),
              ),
              const SizedBox(height: 7),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 24),
                child: Text(
                  bot.name.resolve(s.locale),
                  key: const ValueKey<String>('bot-details-name'),
                  textAlign: TextAlign.center,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.largeTitle.copyWith(fontSize: 23, letterSpacing: -0.5, height: 1.25),
                ),
              ),
              if (bot.description.resolve(s.locale).trim().isNotEmpty) ...<Widget>[
                const SizedBox(height: 3),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 34),
                  child: Text(
                    bot.description.resolve(s.locale),
                    textAlign: TextAlign.center,
                    maxLines: 3,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.body.copyWith(fontSize: 13, color: p.muted, height: 1.4),
                  ),
                ),
              ],
              const SizedBox(height: 9),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16),
                child: Wrap(
                  alignment: WrapAlignment.center,
                  spacing: 6,
                  runSpacing: 6,
                  children: <Widget>[
                    _PillStat(
                      key: const ValueKey<String>('bot-details-status-pill'),
                      leading: Container(
                        width: 6,
                        height: 6,
                        decoration: BoxDecoration(
                          color: bot.working ? p.okBright : p.ok.withValues(alpha: 0.75),
                          shape: BoxShape.circle,
                        ),
                      ),
                      label: bot.working ? s.tr('正在工作', 'Working') : s.tr('在线', 'Online'),
                    ),
                    if (bot.privateToOwner)
                      _PillStat(
                        key: const ValueKey<String>('bot-details-private-pill'),
                        leading: Icon(BotSeatIcons.lock, size: 13, color: p.text2),
                        label: s.tr('仅你可用', 'Private'),
                      ),
                    if (showModel)
                      _PillStat(
                        key: const ValueKey<String>('bot-details-model-pill'),
                        leading: Icon(BotSeatIcons.sparkle, size: 13, color: p.text2),
                        label: bot.model.trim(),
                      ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}

/// `.pillstat`: 24dp surface capsule with a leading glyph.
class _PillStat extends StatelessWidget {
  const _PillStat({super.key, required this.leading, required this.label});

  final Widget leading;
  final String label;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Container(
      height: 24,
      padding: const EdgeInsets.symmetric(horizontal: 9),
      decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(999)),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          leading,
          const SizedBox(width: 5),
          Text(
            label,
            maxLines: 1,
            style: theme.typography.caption.copyWith(fontSize: 11.5, fontWeight: FontWeight.w500, color: p.text2, height: 1.2),
          ),
        ],
      ),
    );
  }
}

/// `.qa > .card`: 56dp quick-action card.
class _QuickActionCard extends StatelessWidget {
  const _QuickActionCard({super.key, required this.icon, required this.label, required this.onTap});

  final IconData icon;
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return GlassPressable(
      semanticLabel: label,
      onPressed: onTap,
      minSize: Size.zero,
      builder: (context, _) => Container(
        height: 56,
        decoration: _cardDecoration(p, radius: 16),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: <Widget>[
            Icon(icon, size: 18, color: p.text),
            const SizedBox(height: 4),
            Text(
              label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(fontSize: 11.5, fontWeight: FontWeight.w500, color: p.text, height: 1.2),
            ),
          ],
        ),
      ),
    );
  }
}

/// `.h-sec`: muted section title, optional faint count, trailing "more ›".
class _SectionHeader extends StatelessWidget {
  const _SectionHeader({required this.title, required this.moreLabel, required this.moreKey, required this.onMore, this.count});

  final String title;
  final String? count;
  final String moreLabel;
  final String moreKey;
  final VoidCallback onMore;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 6, 8, 0),
      child: SizedBox(
        height: 36,
        child: Row(
          children: <Widget>[
            Text(title, style: theme.typography.sectionHeader.copyWith(fontSize: 13)),
            if (count != null) ...<Widget>[
              const SizedBox(width: 5),
              Text(count!, style: theme.typography.caption.copyWith(fontSize: 11, fontWeight: FontWeight.w500, color: p.faint)),
            ],
            const Spacer(),
            Semantics(
              button: true,
              label: moreLabel,
              excludeSemantics: true,
              child: GestureDetector(
                key: ValueKey<String>(moreKey),
                behavior: HitTestBehavior.opaque,
                onTap: () {
                  playHaptic(HapticEffect.lightTap);
                  onMore();
                },
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 8),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Text(moreLabel, style: theme.typography.secondary.copyWith(fontSize: 12, fontWeight: FontWeight.w500)),
                      const SizedBox(width: 2),
                      Icon(BotSeatIcons.chevronRight, size: 14, color: p.muted),
                    ],
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Grouped `.card` with 0.5px separators between rows.
class _Card extends StatelessWidget {
  const _Card({required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Container(
      margin: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
      clipBehavior: Clip.antiAlias,
      decoration: _cardDecoration(p),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          for (var i = 0; i < children.length; i++) ...<Widget>[
            if (i > 0) SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
            children[i],
          ],
        ],
      ),
    );
  }
}

/// Compact subtle empty state row tapping through to the full page.
class _EmptyRow extends StatelessWidget {
  const _EmptyRow({super.key, required this.icon, required this.label, required this.onTap});

  final IconData icon;
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
      child: GlassPressable(
        semanticLabel: label,
        onPressed: onTap,
        pressedScale: 0.98,
        builder: (context, _) => Container(
          constraints: const BoxConstraints(minHeight: BotSeatMetrics.minTouchTarget),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(12)),
          child: Row(
            children: <Widget>[
              Icon(icon, size: 16, color: p.muted),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  label,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.body.copyWith(fontSize: 13, color: p.muted),
                ),
              ),
              Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint),
            ],
          ),
        ),
      ),
    );
  }
}

/// `.task`: icon, title, detail and an optional 4dp `.prog` bar.
class _TaskRow extends StatelessWidget {
  const _TaskRow({super.key, required this.task, required this.onTap});

  final ActiveTask task;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final locale = S.of(context).locale;
    final step = task.step;
    final total = task.totalSteps;
    final progress = (step != null && total != null && total > 0) ? (step / total).clamp(0.0, 1.0) : null;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        child: Row(
          children: <Widget>[
            Icon(task.queued ? BotSeatIcons.hourglass : BotSeatIcons.globe, size: 18, color: p.muted),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Text(
                    task.title.resolve(locale),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                  ),
                  Text(
                    task.detail.resolve(locale),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.caption.copyWith(fontSize: 11.5, height: 1.36),
                  ),
                  if (progress != null) ...<Widget>[
                    const SizedBox(height: 6),
                    ClipRRect(
                      borderRadius: BorderRadius.circular(2),
                      child: SizedBox(
                        key: ValueKey<String>('bot-details-task-progress-${task.id}'),
                        height: 4,
                        child: Stack(
                          fit: StackFit.expand,
                          children: <Widget>[
                            ColoredBox(color: p.surface),
                            FractionallySizedBox(
                              alignment: Alignment.centerLeft,
                              widthFactor: progress,
                              child: DecoratedBox(
                                decoration: BoxDecoration(color: p.primary, borderRadius: BorderRadius.circular(2)),
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// `.rt`: routine row with schedule and a live [CapsuleToggle].
class _RoutineRow extends StatelessWidget {
  const _RoutineRow({super.key, required this.routine, required this.onToggle});

  final RoutineItem routine;
  final VoidCallback onToggle;

  static final RegExp _weeklyEn = RegExp(r'\b(weekly|monthly|(mon|tues|wednes|thurs|fri|satur|sun)days?)\b');

  /// Weekly / monthly schedules get the calendar glyph, daily ones the clock.
  static bool _weekly(RoutineItem r) {
    final zh = r.schedule.zh;
    return zh.contains('每周') || zh.contains('每月') || _weeklyEn.hasMatch(r.schedule.en.toLowerCase());
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final title = routine.title.resolve(s.locale);
    final next = routine.nextRun?.resolve(s.locale);
    final schedule = routine.schedule.resolve(s.locale);
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 4, 9, 4),
      child: Row(
        children: <Widget>[
          Icon(_weekly(routine) ? BotSeatIcons.calendar : BotSeatIcons.clock, size: 18, color: p.muted),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.body.copyWith(fontSize: 13.5, fontWeight: FontWeight.w500),
                ),
                Text(
                  next == null || next.isEmpty ? schedule : '$schedule · $next',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.caption.copyWith(fontSize: 11.5, height: 1.36),
                ),
              ],
            ),
          ),
          CapsuleToggle(
            key: ValueKey<String>('bot-details-routine-toggle-${routine.id}'),
            value: routine.enabled,
            semanticLabel: title,
            onChanged: (_) => onToggle(),
          ),
        ],
      ),
    );
  }
}

/// Fixed thumbnail colors from `06-bot-details.html` (`.files .th`).
abstract final class _ThumbColors {
  static const List<Color> imageGradient = <Color>[Color(0xFF9CC6FF), Color(0xFF3B6FD8), Color(0xFF1B2F6B)];
  static const List<Color> videoGradient = <Color>[Color(0xFF4B6584), Color(0xFF2C3E50), Color(0xFF141E28)];
  static const Color pdfBadge = Color(0xFFD94A3A);
  static const Color xlsxBadge = Color(0xFF1F8A4C);
  static const Color noteBadge = Color(0xFF8B6B2E);
  static const Color docxBadge = Color(0xFF2B5797);
  static const Color pptxBadge = Color(0xFFC4502B);
  static const Color jsonBadge = Color(0xFF5E4FC2);
  static const Color mediaBadge = Color(0x73000000);
}

/// `.files .th`: 84dp mini-document preview with a colored type badge.
class _FileThumb extends StatelessWidget {
  const _FileThumb({super.key, required this.entry, required this.onTap});

  final LibraryEntry entry;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final dark = p.isDark;
    final paper = dark ? const Color(0xFF26262A) : const Color(0xFFFFFFFF);
    final line = dark ? const Color(0xFF3A3A3F) : const Color(0xFFDDDDDD);
    final ink = dark ? const Color(0xFFE5E5EA) : const Color(0xFF222222);
    final title = entry.title.resolve(s.locale);

    Decoration background = BoxDecoration(color: paper);
    Widget body;
    String badge = entry.kind.badge;
    Color badgeColor;

    Widget bar({double? widthFactor, double height = 2.5, Color? color}) {
      final child = Container(
        height: height,
        decoration: BoxDecoration(color: color ?? line, borderRadius: BorderRadius.circular(2)),
      );
      return widthFactor == null
          ? child
          : FractionallySizedBox(alignment: Alignment.centerLeft, widthFactor: widthFactor, child: child);
    }

    Widget docPreview({required Color titleColor, required Color lineColor, Widget? extra}) {
      return Padding(
        padding: const EdgeInsets.fromLTRB(7, 8, 7, 0),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Text(
              title,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(fontSize: 8.5, fontWeight: FontWeight.w700, color: titleColor, height: 1.2),
            ),
            const SizedBox(height: 5),
            bar(color: lineColor),
            const SizedBox(height: 3.5),
            bar(widthFactor: 0.8, color: lineColor),
            if (extra != null) ...<Widget>[const SizedBox(height: 4), extra],
          ],
        ),
      );
    }

    switch (entry.kind) {
      case LibraryKind.pdf:
        badgeColor = _ThumbColors.pdfBadge;
        body = Padding(
          padding: const EdgeInsets.fromLTRB(7, 8, 7, 0),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              bar(widthFactor: 0.7, height: 4.5, color: ink),
              const SizedBox(height: 3.5),
              bar(),
              const SizedBox(height: 3.5),
              bar(),
              const SizedBox(height: 5.5),
              ClipRRect(
                borderRadius: BorderRadius.circular(2.5),
                child: SizedBox(
                  height: 18,
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      Expanded(flex: 40, child: ColoredBox(color: dark ? const Color(0xFFF2F2F2) : const Color(0xFF111111))),
                      Expanded(flex: 20, child: ColoredBox(color: dark ? const Color(0xFF6A6A70) : const Color(0xFFCCCCCC))),
                      Expanded(flex: 40, child: ColoredBox(color: dark ? const Color(0xFF3A3A3F) : const Color(0xFFE5E5E5))),
                    ],
                  ),
                ),
              ),
            ],
          ),
        );
      case LibraryKind.xlsx:
        badgeColor = _ThumbColors.xlsxBadge;
        final head = dark ? const Color(0xFF1F3A2A) : const Color(0xFFE6F2EA);
        final cell = dark ? const Color(0xFF323236) : const Color(0xFFF2F2F2);
        body = Padding(
          padding: const EdgeInsets.all(7),
          child: Column(
            children: <Widget>[
              for (var r = 0; r < 3; r++) ...<Widget>[
                if (r > 0) const SizedBox(height: 1),
                Expanded(
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      for (var c = 0; c < 3; c++) ...<Widget>[
                        if (c > 0) const SizedBox(width: 1),
                        Expanded(child: ColoredBox(color: r == 0 ? head : cell)),
                      ],
                    ],
                  ),
                ),
              ],
            ],
          ),
        );
      case LibraryKind.image:
      case LibraryKind.video:
        final video = entry.kind == LibraryKind.video;
        badgeColor = _ThumbColors.mediaBadge;
        background = BoxDecoration(
          gradient: LinearGradient(
            begin: const Alignment(-0.35, -1),
            end: const Alignment(0.35, 1),
            colors: video ? _ThumbColors.videoGradient : _ThumbColors.imageGradient,
            stops: const <double>[0, 0.6, 1],
          ),
        );
        body = video
            ? Center(
                child: Container(
                  width: 26,
                  height: 26,
                  decoration: const BoxDecoration(color: Color(0x59000000), shape: BoxShape.circle),
                  child: const Icon(BotSeatIcons.play, size: 13, color: Color(0xFFFFFFFF)),
                ),
              )
            : const SizedBox.expand();
      case LibraryKind.note:
        badgeColor = _ThumbColors.noteBadge;
        badge = s.tr('笔记', 'Note');
        background = BoxDecoration(
          gradient: LinearGradient(
            begin: Alignment.topCenter,
            end: Alignment.bottomCenter,
            colors: dark
                ? const <Color>[Color(0xFF3A3326), Color(0xFF2E281E)]
                : const <Color>[Color(0xFFF7F1E3), Color(0xFFEFE4CC)],
          ),
        );
        body = docPreview(
          titleColor: dark ? const Color(0xFFE8D9B5) : const Color(0xFF5B4A2A),
          lineColor: dark ? const Color(0xFF5A4E38) : const Color(0xFFD9C9A5),
        );
      case LibraryKind.docx:
        badgeColor = _ThumbColors.docxBadge;
        body = docPreview(
          titleColor: ink,
          lineColor: line,
          extra: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[bar(), const SizedBox(height: 3.5), bar(widthFactor: 0.6)],
          ),
        );
      case LibraryKind.pptx:
        badgeColor = _ThumbColors.pptxBadge;
        body = docPreview(
          titleColor: ink,
          lineColor: line,
          extra: Container(
            height: 14,
            decoration: BoxDecoration(
              color: _ThumbColors.pptxBadge.withValues(alpha: dark ? 0.35 : 0.18),
              borderRadius: BorderRadius.circular(2.5),
            ),
          ),
        );
      case LibraryKind.json:
        badgeColor = _ThumbColors.jsonBadge;
        final code = _ThumbColors.jsonBadge.withValues(alpha: dark ? 0.55 : 0.35);
        body = docPreview(
          titleColor: ink,
          lineColor: line,
          extra: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Padding(padding: const EdgeInsets.only(left: 6), child: bar(widthFactor: 0.7, color: code)),
              const SizedBox(height: 3.5),
              Padding(padding: const EdgeInsets.only(left: 6), child: bar(widthFactor: 0.5, color: code)),
            ],
          ),
        );
    }

    return GlassPressable(
      semanticLabel: title,
      onPressed: onTap,
      minSize: Size.zero,
      builder: (context, _) => Container(
        height: 84,
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(12),
          boxShadow: <BoxShadow>[BoxShadow(color: p.hairline, spreadRadius: 0.5)],
        ),
        child: ClipRRect(
          borderRadius: BorderRadius.circular(12),
          child: DecoratedBox(
            decoration: background,
            child: Stack(
              fit: StackFit.expand,
              children: <Widget>[
                ClipRect(child: body),
                Positioned(
                  left: 5,
                  bottom: 5,
                  child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 4.5, vertical: 1),
                    decoration: BoxDecoration(color: badgeColor, borderRadius: BorderRadius.circular(4)),
                    child: Text(
                      badge,
                      style: theme.typography.badge.copyWith(fontSize: 9.5, fontWeight: FontWeight.w700, height: 1.25),
                    ),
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
