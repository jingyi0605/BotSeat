import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/conversation/conversation_layout_store.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart' show showAppUpdatesSheet;
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/features/updates/update_indicator.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Directory home (`/directory`, mockup 01-directory.html).
///
/// Live glass budget: top bar group (1) + bottom bar group (1); the active
/// tasks / row action sheets add one overlay (≤ 3).
class DirectoryScreen extends StatefulWidget {
  const DirectoryScreen({super.key});

  /// Horizontal drag distance that opens Settings / Outcomes.
  static const double drawerThreshold = 72;

  @override
  State<DirectoryScreen> createState() => _DirectoryScreenState();
}

class _DirectoryScreenState extends State<DirectoryScreen> {
  final ScrollController _scroll = ScrollController();

  /// Tip key of the update bubble the user dismissed; a changed key shows it again.
  String? _dismissedUpdateTipKey;
  final Set<String> _collapsedSectionIds = <String>{};

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  void _push(String route) => Navigator.of(context).pushNamed(route);

  void _openConversation(AppController controller, ConversationSummary c) {
    controller.markConversationRead(c.id);
    _push(AppRoutes.chatPath(c.id));
  }

  void _openBot(AppController controller, BotProfile bot) {
    final dmId = bot.dmChannelId;
    if (dmId != null && dmId.isNotEmpty) {
      controller.markConversationRead(dmId);
      _push(AppRoutes.chatPath(dmId));
      return;
    }
    final conv = controller.conversationForBot(bot.id);
    if (conv != null) {
      _openConversation(controller, conv);
    } else {
      _push(AppRoutes.botDetailsPath(bot.id));
    }
  }

  @override
  Widget build(BuildContext context) {
    return ConversationLayoutBuilder(
      builder: (context, controller, store) {
        final s = S.of(context);
        final theme = BotSeatTheme.of(context);
        // viewPadding: keyboard animations on pages pushed above (e.g. chat) must not rebuild the
        // offstage directory list on every frame.
        final safe = MediaQuery.viewPaddingOf(context);
        final pinned = controller.pinnedBots;
        final children = <Widget>[
          if (controller.enterpriseFailClosed)
            ShellNotice(
              key: const ValueKey<String>('directory-fail-closed'),
              tone: NoticeTone.danger,
              message: s.enterpriseDisconnected,
            ),
          if (pinned.isNotEmpty)
            _PinnedRow(
              bots: pinned,
              controller: controller,
              onTap: (b) => _openBot(controller, b),
              onLongPress: (b) => _push(AppRoutes.botDetailsPath(b.id)),
            ),
          if (controller.hasServerSidebarLayout)
            ..._buildServerSections(context, controller, store)
          else
            for (final section in ConversationSection.values) ..._buildSection(context, controller, store, section),
          if (controller.conversations.isEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(32, 48, 32, 0),
              child: Column(
                children: <Widget>[
                  Icon(BotSeatIcons.message, size: 34, color: theme.palette.faint),
                  const SizedBox(height: 10),
                  Text(s.tr('还没有会话', 'No conversations yet'), style: theme.typography.rowTitle),
                  const SizedBox(height: 4),
                  Text(s.tr('点右上角 + 与机器人开始对话', 'Tap + to start talking to a bot'), style: theme.typography.secondary),
                ],
              ),
            ),
        ];

        return GlassBudgetScope(
          child: SymmetricDrawerHost(
            threshold: DirectoryScreen.drawerThreshold,
            onSwipeRight: () => _push(AppRoutes.settings),
            onSwipeLeft: () => _push(AppRoutes.outcomes),
            child: ColoredBox(
              color: theme.palette.background,
              child: Stack(
                children: <Widget>[
                  Positioned.fill(
                    child: ScrollEdgeFeather.underBars(
                      context,
                      child: ListView(
                        key: const ValueKey<String>('directory-list'),
                        controller: _scroll,
                        padding: EdgeInsets.only(
                          top: BotSeatMetrics.contentTop(safe) + 4,
                          bottom: BotSeatMetrics.contentBottom(safe),
                        ),
                        children: children,
                      ),
                    ),
                  ),
                  Positioned(top: 0, left: 0, right: 0, child: _buildTopBar(context, controller)),
                  Positioned(left: 0, right: 0, bottom: 0, child: _buildBottomBar(context, controller)),
                  if (controller.updateIndicator.hasAnyUpdate &&
                      _dismissedUpdateTipKey != controller.updateIndicator.tipKey)
                    Positioned(
                      left: BotSeatMetrics.barSideInset,
                      bottom: safe.bottom +
                          BotSeatMetrics.bottomBarSafeGap +
                          BotSeatMetrics.bottomBarHeight +
                          2,
                      child: _DirectoryUpdateTipBubble(
                        key: const ValueKey<String>('directory-update-tip'),
                        indicator: controller.updateIndicator,
                        onPressed: () => unawaited(showAppUpdatesSheet(context)),
                        onDismiss: () => setState(() => _dismissedUpdateTipKey = controller.updateIndicator.tipKey),
                      ),
                    ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }

  bool _isPinnedConversation(
    ConversationSummary c,
    Set<String> pinnedBotIds,
    Set<String> pinnedChannelIds,
  ) {
    if (c.isGroup) return false;
    if (pinnedChannelIds.contains(c.id)) return true;
    return c.botIds.isNotEmpty && pinnedBotIds.contains(c.botIds.first);
  }

  List<Widget> _buildServerSections(
    BuildContext context,
    AppController controller,
    ConversationLayoutStore store,
  ) {
    final s = S.of(context);
    final pinned = controller.pinnedBots;
    final pinnedBotIds = pinned.map((b) => b.id).toSet();
    final pinnedChannelIds = pinned.map((b) => b.dmChannelId).whereType<String>().toSet();
    final visible = controller.conversations
        .where((c) =>
            !c.hiddenFromSidebar && !store.isHidden(c.id) && !_isPinnedConversation(c, pinnedBotIds, pinnedChannelIds))
        .toList(growable: false);
    if (visible.isEmpty) return const <Widget>[];

    final out = <Widget>[];
    final assigned = <String>{};

    for (final sec in controller.sidebarSections) {
      final items = visible.where((c) => c.sectionId == sec.id).toList(growable: false);
      if (items.isEmpty) continue;
      for (final item in items) {
        assigned.add(item.id);
      }
      final collapsed = _collapsedSectionIds.contains(sec.id);
      out.addAll(<Widget>[
        _CollapsibleHeader(
          key: ValueKey<String>('directory-section-${sec.id}'),
          title: sec.name,
          count: items.length,
          collapsed: collapsed,
          onTap: () =>
              setState(() => collapsed ? _collapsedSectionIds.remove(sec.id) : _collapsedSectionIds.add(sec.id)),
        ),
        if (!collapsed)
          for (final c in items)
            ConversationRow(
              key: ValueKey<String>('conv-row-${c.id}'),
              conversation: c,
              controller: controller,
              onTap: () => _openConversation(controller, c),
              onLongPress: () => _showRowActions(context, controller, c),
            ),
      ]);
    }

    final ungrouped = visible.where((c) => !assigned.contains(c.id)).toList(growable: false);
    if (ungrouped.isNotEmpty) {
      const keyId = '__ungrouped__';
      final collapsed = _collapsedSectionIds.contains(keyId);
      final title = controller.sidebarSections.isEmpty ? s.tr('全部会话', 'Conversations') : s.tr('未分组', 'Other');
      out.addAll(<Widget>[
        _CollapsibleHeader(
          key: const ValueKey<String>('directory-section-ungrouped'),
          title: title,
          count: ungrouped.length,
          collapsed: collapsed,
          onTap: () => setState(() => collapsed ? _collapsedSectionIds.remove(keyId) : _collapsedSectionIds.add(keyId)),
        ),
        if (!collapsed)
          for (final c in ungrouped)
            ConversationRow(
              key: ValueKey<String>('conv-row-${c.id}'),
              conversation: c,
              controller: controller,
              onTap: () => _openConversation(controller, c),
              onLongPress: () => _showRowActions(context, controller, c),
            ),
      ]);
    }
    return out;
  }

  List<Widget> _buildSection(
    BuildContext context,
    AppController controller,
    ConversationLayoutStore store,
    ConversationSection section,
  ) {
    final s = S.of(context);
    final pinned = controller.pinnedBots;
    final pinnedBotIds = pinned.map((b) => b.id).toSet();
    final pinnedChannelIds = pinned.map((b) => b.dmChannelId).whereType<String>().toSet();
    final items = store
        .visibleIn(controller, section)
        .where((c) => !c.hiddenFromSidebar && !_isPinnedConversation(c, pinnedBotIds, pinnedChannelIds))
        .toList(growable: false);
    if (items.isEmpty) return const <Widget>[];
    final keyId = section.name;
    final collapsed = _collapsedSectionIds.contains(keyId);
    return <Widget>[
      _CollapsibleHeader(
        key: ValueKey<String>('directory-section-${section.name}'),
        title: section == ConversationSection.work ? s.work : s.life,
        count: items.length,
        collapsed: collapsed,
        onTap: () => setState(() => collapsed ? _collapsedSectionIds.remove(keyId) : _collapsedSectionIds.add(keyId)),
      ),
      if (!collapsed)
        for (final c in items)
          ConversationRow(
            key: ValueKey<String>('conv-row-${c.id}'),
            conversation: c,
            controller: controller,
            onTap: () => _openConversation(controller, c),
            onLongPress: () => _showRowActions(context, controller, c),
          ),
    ];
  }

  Widget _buildTopBar(BuildContext context, AppController controller) {
    final s = S.of(context);
    final count = controller.needsMeCount;
    return FloatingTopCapsuleBar(
      scrollController: _scroll,
      leading: count > 0
          ? PendingCountCapsule(
              key: const ValueKey<String>('directory-pending-capsule'),
              count: count,
              onPressed: () => _push(AppRoutes.outcomesPath(tab: 'needs-me')),
            )
          : null,
      trailing: <Widget>[
        GlassCapsuleGroup(
          debugLabel: 'directory-goals-search',
          children: <Widget>[
            GlassIconCapsuleButton(
              key: const ValueKey<String>('directory-goals'),
              icon: BotSeatIcons.target,
              embedded: true,
              semanticLabel: s.outcomes,
              onPressed: () => _push(AppRoutes.outcomes),
            ),
            GlassIconCapsuleButton(
              key: const ValueKey<String>('directory-search'),
              icon: BotSeatIcons.search,
              embedded: true,
              semanticLabel: s.search,
              onPressed: () => _push(AppRoutes.messageSearch),
            ),
          ],
        ),
        GlassIconCapsuleButton(
          key: const ValueKey<String>('directory-new'),
          icon: BotSeatIcons.plus,
          semanticLabel: s.newConversation,
          onPressed: () => _push(AppRoutes.conversationCreate),
        ),
      ],
    );
  }

  Widget _buildBottomBar(BuildContext context, AppController controller) {
    final s = S.of(context);
    final working = controller.bots.where((b) => b.working).toList();
    return FloatingBottomCapsuleBar(
      children: <Widget>[
        Expanded(
          child: Align(
            alignment: Alignment.centerLeft,
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Flexible(
                  child: _DirectoryAccountCapsule(
                    key: const ValueKey<String>('directory-settings'),
                    controller: controller,
                    onPressed: () => _push(AppRoutes.settings),
                  ),
                ),
              ],
            ),
          ),
        ),
        if (working.isNotEmpty)
          ActivityCapsule(
            key: const ValueKey<String>('directory-activity'),
            working: working,
            controller: controller,
            onPressed: () => _showActiveTasks(context, controller),
          ),
        GlassIconCapsuleButton(
          key: const ValueKey<String>('directory-plugins'),
          icon: BotSeatIcons.gridPlus,
          size: BotSeatMetrics.bottomBarHeight,
          semanticLabel: s.plugins,
          onPressed: () => _push(AppRoutes.plugins),
        ),
      ],
    );
  }

  Future<void> _showActiveTasks(BuildContext context, AppController controller) {
    return showLiquidGlassSheet<void>(
      context: context,
      detents: const <double>[0.5, 0.86],
      builder: (sheetContext) => ActiveTasksSheet(controller: controller),
    );
  }

  Future<void> _showRowActions(BuildContext context, AppController controller, ConversationSummary c) async {
    final s = S.of(context);
    final bot = c.isGroup ? null : controller.botById(c.botIds.first);
    final action = await showLiquidGlassSheet<String>(
      context: context,
      detents: const <double>[0.42],
      builder: (sheetContext) {
        final theme = BotSeatTheme.of(sheetContext);
        return ShellSheetBody(
          title: s.text(c.title),
          subtitle: c.isGroup ? s.text(c.subtitle ?? ConversationMutations.memberCount(c.botIds.length)) : null,
          leading: _ConversationAvatar(conversation: c, controller: controller, size: 36),
          children: <Widget>[
            GroupedSection(
              children: <Widget>[
                if (bot != null)
                  GroupedRow(
                    key: const ValueKey<String>('row-action-pin'),
                    icon: BotSeatIcons.pin,
                    title: bot.pinned ? s.tr('取消置顶', 'Unpin') : s.tr('置顶', 'Pin'),
                    onTap: () => Navigator.of(sheetContext).pop('pin'),
                  ),
                GroupedRow(
                  key: const ValueKey<String>('row-action-mute'),
                  icon: c.muted ? BotSeatIcons.bell : BotSeatIcons.bellOff,
                  title: c.muted ? s.tr('取消免打扰', 'Unmute') : s.tr('免打扰', 'Mute'),
                  onTap: () => Navigator.of(sheetContext).pop('mute'),
                ),
                GroupedRow(
                  key: const ValueKey<String>('row-action-details'),
                  icon: BotSeatIcons.info,
                  title: s.tr('详情', 'Details'),
                  showChevron: true,
                  onTap: () => Navigator.of(sheetContext).pop('details'),
                ),
                GroupedRow(
                  key: const ValueKey<String>('row-action-hide'),
                  icon: BotSeatIcons.eyeOff,
                  iconColor: theme.palette.muted,
                  title: s.tr('从列表隐藏', 'Hide from list'),
                  onTap: () => Navigator.of(sheetContext).pop('hide'),
                ),
              ],
            ),
          ],
        );
      },
    );
    if (!mounted || action == null) return;
    switch (action) {
      case 'pin':
        if (bot != null) controller.toggleBotPin(bot.id);
      case 'mute':
        controller.toggleConversationMute(c.id);
      case 'details':
        _push(c.isGroup ? AppRoutes.conversationProfilePath(c.id) : AppRoutes.botDetailsPath(c.botIds.first));
      case 'hide':
        ConversationLayoutStore.of(controller).setHidden(c.id, true);
    }
  }
}

/// "3 项待处理 ›" glass capsule (top-left, only when count > 0).
class PendingCountCapsule extends StatelessWidget {
  const PendingCountCapsule({super.key, required this.count, required this.onPressed});

  final int count;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final s = S.of(context);
    return GlassPressable(
      onPressed: onPressed,
      semanticLabel: s.pendingCount(count),
      pressedScale: 0.97,
      builder: (context, boost) => LiquidGlassSurface(
        tier: GlassTier.floating,
        height: BotSeatMetrics.topBarHeight,
        pressBoost: boost,
        debugLabel: 'pending-capsule',
        padding: const EdgeInsets.only(left: 6, right: 10),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Container(
              constraints: const BoxConstraints(minWidth: 26),
              height: 26,
              padding: const EdgeInsets.symmetric(horizontal: 7),
              alignment: Alignment.center,
              decoration: BoxDecoration(color: theme.palette.notification, borderRadius: BorderRadius.circular(13)),
              child: Text(
                count > 99 ? '99+' : '$count',
                style: theme.typography.badge.copyWith(fontSize: 12.5, fontWeight: uiWeight(FontWeight.w700)),
              ),
            ),
            const SizedBox(width: 7),
            Text(
              s.tr('项待处理', 'pending'),
              style: theme.typography.rowTitle.copyWith(fontSize: 14, fontWeight: uiWeight(FontWeight.w600)),
            ),
            const SizedBox(width: 2),
            Icon(BotSeatIcons.chevronRight, size: 15, color: theme.palette.muted),
          ],
        ),
      ),
    );
  }
}

/// "2 个正在工作 •" capsule with mini stacked avatars.
class ActivityCapsule extends StatelessWidget {
  const ActivityCapsule({super.key, required this.working, required this.onPressed, this.controller});

  final List<BotProfile> working;
  final VoidCallback onPressed;
  final AppController? controller;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final s = S.of(context);
    final shown = working.take(3).toList();
    final label = working.isEmpty ? s.tr('全部空闲', 'All idle') : s.workingCount(working.length);
    return GlassPressable(
      onPressed: onPressed,
      semanticLabel: label,
      pressedScale: 0.97,
      builder: (context, boost) => LiquidGlassSurface(
        tier: GlassTier.floating,
        height: BotSeatMetrics.bottomBarHeight,
        pressBoost: boost,
        debugLabel: 'activity-capsule',
        padding: const EdgeInsets.only(left: 8, right: 14),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            if (shown.isNotEmpty)
              SizedBox(
                width: 26 + (shown.length - 1) * 16,
                height: 26,
                child: Stack(
                  children: <Widget>[
                    for (var i = 0; i < shown.length; i++)
                      Positioned(
                        left: i * 16.0,
                        child: BotAvatar(
                          spec: shown[i].avatar,
                          size: 26,
                          imageBytes: controller?.avatarBytesFor(shown[i].avatarUrl),
                        ),
                      ),
                  ],
                ),
              ),
            if (shown.isNotEmpty) const SizedBox(width: 7),
            Text(label, style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
            const SizedBox(width: 6),
            Container(
              width: 7,
              height: 7,
              decoration: BoxDecoration(
                color: working.isEmpty ? theme.palette.faint : theme.palette.okBright,
                shape: BoxShape.circle,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Active tasks list shown from the activity capsule.
class ActiveTasksSheet extends StatelessWidget {
  const ActiveTasksSheet({super.key, required this.controller});

  final AppController controller;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final tasks = controller.tasks;
    return ShellSheetBody(
      title: s.tr('正在进行', 'In progress'),
      subtitle: s.runningTasks(tasks.where((t) => !t.queued).length),
      children: <Widget>[
        if (tasks.isEmpty)
          Padding(
            padding: const EdgeInsets.all(24),
            child: Text(s.tr('当前没有正在执行的任务', 'No tasks are running'),
                style: theme.typography.secondary, textAlign: TextAlign.center),
          ),
        if (tasks.isNotEmpty)
          GroupedSection(
            children: <Widget>[
              for (final t in tasks)
                GroupedRow(
                  key: ValueKey<String>('active-task-${t.id}'),
                  leading: _botAvatarFor(controller, t.botId, 30),
                  title: s.text(t.title),
                  subtitle: s.text(t.detail),
                  trailing: t.queued
                      ? StatusPill(label: s.tr('排队', 'Queued'))
                      : (t.step != null && t.totalSteps != null)
                          ? _MiniProgress(value: t.step! / t.totalSteps!)
                          : null,
                  onTap: () {
                    final conv = controller.conversationForBot(t.botId);
                    Navigator.of(context).pop();
                    if (conv != null) Navigator.of(context).pushNamed(AppRoutes.chatPath(conv.id));
                  },
                ),
            ],
          ),
      ],
    );
  }
}

Widget _botAvatarFor(AppController controller, String botId, double size) {
  final bot = controller.botById(botId);
  if (bot == null) return SizedBox.square(dimension: size);
  return BotAvatar(spec: bot.avatar, size: size, imageBytes: controller.avatarBytesFor(bot.avatarUrl));
}

class _MiniProgress extends StatelessWidget {
  const _MiniProgress({required this.value});

  final double value;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Container(
      width: 46,
      height: 5,
      decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(3)),
      alignment: Alignment.centerLeft,
      child: FractionallySizedBox(
        widthFactor: value.clamp(0.0, 1.0),
        child: Container(decoration: BoxDecoration(color: p.okBright, borderRadius: BorderRadius.circular(3))),
      ),
    );
  }
}

/// Dismissable tip above the bottom bar, pointing at the account capsule's update dot.
/// Mirrors OutcomeGo's `SettingsUpdateTipBubble`: icon + tip label + close button.
class _DirectoryUpdateTipBubble extends StatelessWidget {
  const _DirectoryUpdateTipBubble({
    super.key,
    required this.indicator,
    required this.onPressed,
    required this.onDismiss,
  });

  final UpdateIndicatorState indicator;
  final VoidCallback onPressed;
  final VoidCallback onDismiss;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final accent = indicator.isUpdating ? p.link : p.danger;
    final label = indicator.tipLabel(isZh: s.isZh);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        LiquidGlassSurface(
          tier: GlassTier.floating,
          height: 34,
          debugLabel: 'directory-update-tip',
          padding: const EdgeInsets.only(left: 10, right: 4),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: onPressed,
                child: Semantics(
                  button: true,
                  label: label,
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Container(
                        width: 18,
                        height: 18,
                        decoration: BoxDecoration(color: accent.withValues(alpha: 0.16), shape: BoxShape.circle),
                        child: Icon(BotSeatIcons.arrowUp, size: 12, color: accent),
                      ),
                      const SizedBox(width: 6),
                      Text(
                        label,
                        key: const ValueKey<String>('directory-update-tip-label'),
                        maxLines: 1,
                        style: theme.typography.caption.copyWith(
                          fontSize: 12,
                          height: 1.1,
                          fontWeight: FontWeight.w600,
                          color: p.text,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              GestureDetector(
                key: const ValueKey<String>('directory-update-tip-dismiss'),
                behavior: HitTestBehavior.opaque,
                onTap: onDismiss,
                child: Semantics(
                  button: true,
                  label: s.tr('关闭更新提示', 'Dismiss update tip'),
                  child: SizedBox(
                    width: 28,
                    height: 34,
                    child: Center(child: Icon(BotSeatIcons.close, size: 13, color: p.muted)),
                  ),
                ),
              ),
            ],
          ),
        ),
        // Pointer centered over the 34px avatar (6px capsule padding + 17px - half the 10px tip).
        Padding(
          padding: const EdgeInsets.only(left: 18),
          child: CustomPaint(
            size: const Size(10, 6),
            painter: _TipPointerPainter(color: p.surface),
          ),
        ),
      ],
    );
  }
}

class _TipPointerPainter extends CustomPainter {
  const _TipPointerPainter({required this.color});

  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final path = Path()
      ..moveTo(0, 0)
      ..lineTo(size.width, 0)
      ..lineTo(size.width / 2, size.height)
      ..close();
    canvas.drawPath(path, Paint()..color = color);
  }

  @override
  bool shouldRepaint(_TipPointerPainter oldDelegate) => oldDelegate.color != color;
}

/// Desktop-aligned bottom-left account capsule (avatar + status dot + username
/// + space label) replacing the standalone settings gear button.
class _DirectoryAccountCapsule extends StatelessWidget {
  const _DirectoryAccountCapsule({super.key, required this.controller, required this.onPressed});

  final AppController controller;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final indicator = controller.updateIndicator;
    final user = controller.user;
    final activeSpace = controller.activeSpace;
    final displayName = user?.displayName.trim().isNotEmpty == true
        ? user!.displayName
        : (user?.username.trim().isNotEmpty == true ? user!.username : s.tr('未登录', 'Signed out'));
    final subtitle = controller.enterpriseFailClosed
        ? s.tr('已断开', 'Disconnected')
        : (controller.isEnterprise
            ? (controller.enterpriseName ?? (activeSpace == null ? s.enterpriseSpace : s.text(activeSpace.name)))
            : (activeSpace == null ? s.personalSpace : s.text(activeSpace.name)));

    return GlassPressable(
      onPressed: onPressed,
      semanticLabel: indicator.hasAnyUpdate
          ? '${s.settings} · $displayName, ${indicator.tipLabel(isZh: s.isZh)}'
          : '${s.settings} · $displayName',
      pressedScale: 0.97,
      builder: (context, boost) => LiquidGlassSurface(
        tier: GlassTier.floating,
        height: BotSeatMetrics.bottomBarHeight,
        pressBoost: boost,
        debugLabel: 'directory-account',
        padding: const EdgeInsets.only(left: 6, right: 12),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            SizedBox(
              width: 34,
              height: 34,
              child: Stack(
                clipBehavior: Clip.none,
                children: <Widget>[
                  UserAvatarCircle(
                    initial: user?.initial ?? '?',
                    imageBytes: controller.avatarBytesFor(user?.avatarUrl),
                    size: 34,
                    fontSize: 13.5,
                  ),
                  Positioned(
                    right: -1,
                    bottom: -1,
                    child: Container(
                      width: 10,
                      height: 10,
                      decoration: BoxDecoration(
                        color: controller.enterpriseFailClosed ? p.danger : p.okBright,
                        shape: BoxShape.circle,
                        border: Border.all(color: p.background, width: 1.8),
                      ),
                    ),
                  ),
                  if (indicator.hasAnyUpdate)
                    Positioned(
                      right: -2,
                      top: -2,
                      child: Container(
                        key: const ValueKey<String>('directory-update-dot'),
                        width: 11,
                        height: 11,
                        decoration: BoxDecoration(
                          color: indicator.isUpdating ? p.link : p.danger,
                          shape: BoxShape.circle,
                          border: Border.all(color: p.background, width: 1.5),
                        ),
                      ),
                    ),
                ],
              ),
            ),
            const SizedBox(width: 8),
            Flexible(
              child: Column(
                mainAxisAlignment: MainAxisAlignment.center,
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Text(
                    displayName,
                    key: const ValueKey<String>('directory-account-name'),
                    style: theme.typography.rowTitle.copyWith(fontSize: 13.5, height: 1.15),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                  Text(
                    subtitle,
                    key: const ValueKey<String>('directory-account-space'),
                    style: theme.typography.caption.copyWith(fontSize: 11, height: 1.15),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _CollapsibleHeader extends StatelessWidget {
  const _CollapsibleHeader(
      {super.key, required this.title, required this.count, required this.collapsed, required this.onTap});

  final String title;
  final int count;
  final bool collapsed;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Semantics(
      button: true,
      expanded: !collapsed,
      label: title,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.selection);
          onTap();
        },
        child: Padding(
          padding: EdgeInsets.fromLTRB(
            BotSeatMetrics.pagePaddingX,
            theme.density.sectionHeaderTop + 3,
            BotSeatMetrics.pagePaddingX,
            theme.density.sectionHeaderBottom,
          ),
          child: Row(
            children: <Widget>[
              Text(title, style: theme.typography.sectionHeader),
              const SizedBox(width: 2),
              AnimatedRotation(
                turns: collapsed ? -0.25 : 0,
                duration: GlassQualityScope.reduceMotionOf(context) ? Duration.zero : const Duration(milliseconds: 200),
                child: Icon(BotSeatIcons.chevronDown, size: 14, color: theme.palette.muted),
              ),
              const Spacer(),
              Text('$count', style: theme.typography.caption.copyWith(color: theme.palette.faint)),
            ],
          ),
        ),
      ),
    );
  }
}

class _PinnedRow extends StatelessWidget {
  const _PinnedRow({required this.bots, required this.controller, required this.onTap, required this.onLongPress});

  final List<BotProfile> bots;
  final AppController controller;
  final ValueChanged<BotProfile> onTap;
  final ValueChanged<BotProfile> onLongPress;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final d = theme.density;
    final s = S.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 4),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final double itemWidth = d.isCompact ? 90 : 94;
          return SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: ConstrainedBox(
              constraints: BoxConstraints(minWidth: constraints.maxWidth),
              child: Row(
                mainAxisAlignment: MainAxisAlignment.center,
                children: <Widget>[
                  for (final bot in bots)
                    SizedBox(
                      width: itemWidth,
                      child: GestureDetector(
                        key: ValueKey<String>('pinned-${bot.id}'),
                        behavior: HitTestBehavior.opaque,
                        onTap: () {
                          playHaptic(HapticEffect.lightTap);
                          onTap(bot);
                        },
                        onLongPress: () {
                          playHaptic(HapticEffect.heavyImpact);
                          onLongPress(bot);
                        },
                        child: Column(
                          children: <Widget>[
                            SizedBox(
                              width: d.pinnedAvatar + 12,
                              height: d.pinnedAvatar + 8,
                              child: Stack(
                                clipBehavior: Clip.none,
                                alignment: Alignment.center,
                                children: <Widget>[
                                  BotAvatar(
                                    spec: bot.avatar,
                                    size: d.pinnedAvatar,
                                    active: bot.working,
                                    semanticLabel: s.text(bot.name),
                                    imageBytes: controller.avatarBytesFor(bot.avatarUrl),
                                  ),
                                  if ((controller.conversationForBot(bot.id)?.unread ?? 0) > 0)
                                    Positioned(
                                      top: 0,
                                      right: 2,
                                      child: CountBadge(count: controller.conversationForBot(bot.id)!.unread),
                                    ),
                                ],
                              ),
                            ),
                            const SizedBox(height: 6),
                            Text(
                              s.text(bot.name),
                              style: theme.typography.caption.copyWith(color: theme.palette.text2, fontSize: 12.5),
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              textAlign: TextAlign.center,
                            ),
                          ],
                        ),
                      ),
                    ),
                ],
              ),
            ),
          );
        },
      ),
    );
  }
}

/// One high-density conversation row (42pt avatar, tag, typing, badge).
class ConversationRow extends StatefulWidget {
  const ConversationRow({
    super.key,
    required this.conversation,
    required this.controller,
    this.onTap,
    this.onLongPress,
    this.trailing,
  });

  final ConversationSummary conversation;
  final AppController controller;
  final VoidCallback? onTap;
  final VoidCallback? onLongPress;

  /// Replaces the time label (sidebar management handles).
  final Widget? trailing;

  @override
  State<ConversationRow> createState() => _ConversationRowState();
}

class _ConversationRowState extends State<ConversationRow> {
  bool _pressed = false;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final t = theme.typography;
    final d = theme.density;
    final s = S.of(context);
    final c = widget.conversation;
    final firstBot = widget.controller.botById(c.botIds.first);
    final working = !c.isGroup && (firstBot?.working ?? false);
    final previewStyle = t.secondary.copyWith(fontSize: 13, color: c.typing ? p.text2 : p.muted);
    final row = Padding(
      padding: EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX, vertical: d.rowVerticalPadding),
      child: Row(
        children: <Widget>[
          _ConversationAvatar(conversation: c, controller: widget.controller, size: d.listAvatar, showState: working),
          const SizedBox(width: 11),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    Expanded(
                      child: Row(
                        children: <Widget>[
                          Flexible(
                            child:
                                Text(s.text(c.title), style: t.rowTitle, maxLines: 1, overflow: TextOverflow.ellipsis),
                          ),
                          if (c.tag != null) ...<Widget>[const SizedBox(width: 6), StatusPill(label: s.text(c.tag!))],
                          if (c.isGroup && c.subtitle != null) ...<Widget>[
                            const SizedBox(width: 6),
                            Text(s.text(c.subtitle!), style: t.caption.copyWith(color: p.faint)),
                          ],
                        ],
                      ),
                    ),
                    const SizedBox(width: 8),
                    widget.trailing ?? Text(s.text(c.timeLabel), style: t.caption),
                  ],
                ),
                SizedBox(height: d.rowContentGap),
                Row(
                  children: <Widget>[
                    if (c.typing) ...<Widget>[const TypingDots(), const SizedBox(width: 6)],
                    Expanded(
                      child: Text(s.text(c.lastMessage),
                          style: previewStyle, maxLines: 1, overflow: TextOverflow.ellipsis),
                    ),
                    if (c.unread > 0) ...<Widget>[const SizedBox(width: 6), CountBadge(count: c.unread)],
                    if (c.muted) ...<Widget>[
                      const SizedBox(width: 6),
                      Icon(BotSeatIcons.bellOff, size: 14, color: p.faint, semanticLabel: s.tr('免打扰', 'Muted')),
                    ],
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );
    return Semantics(
      button: true,
      label: s.text(c.title),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: (_) => setState(() => _pressed = true),
        onTapCancel: () => setState(() => _pressed = false),
        onTapUp: (_) => setState(() => _pressed = false),
        onTap: widget.onTap == null
            ? null
            : () {
                playHaptic(HapticEffect.lightTap);
                widget.onTap!();
              },
        onLongPress: widget.onLongPress == null
            ? null
            : () {
                setState(() => _pressed = false);
                playHaptic(HapticEffect.heavyImpact);
                widget.onLongPress!();
              },
        child: ColoredBox(color: _pressed ? p.text.withValues(alpha: 0.05) : const Color(0x00000000), child: row),
      ),
    );
  }
}

class _ConversationAvatar extends StatelessWidget {
  const _ConversationAvatar(
      {required this.conversation,
      required this.controller,
      this.size = BotSeatMetrics.listAvatar,
      this.showState = false});

  final ConversationSummary conversation;
  final AppController controller;
  final double size;
  final bool showState;

  @override
  Widget build(BuildContext context) {
    final convBytes = controller.avatarBytesFor(conversation.avatarUrl);
    if (convBytes != null && convBytes.isNotEmpty) {
      return BotAvatar(
        spec: const BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.round),
        size: size,
        showStateDot: showState,
        imageBytes: convBytes,
      );
    }
    final bots = <BotProfile>[
      for (final id in conversation.botIds)
        if (controller.botById(id) != null) controller.botById(id)!,
    ];
    if (bots.isEmpty) return SizedBox.square(dimension: size);
    if (conversation.isGroup) {
      return StackedGroupAvatar(members: bots.map((b) => b.avatar).toList(), size: size);
    }
    final bot = bots.first;
    return BotAvatar(
      spec: bot.avatar,
      size: size,
      showStateDot: showState,
      imageBytes: controller.avatarBytesFor(bot.avatarUrl),
    );
  }
}

/// Three-dot typing indicator ("•••"); static when motion is reduced.
class TypingDots extends StatefulWidget {
  const TypingDots({super.key});

  @override
  State<TypingDots> createState() => _TypingDotsState();
}

class _TypingDotsState extends State<TypingDots> with SingleTickerProviderStateMixin {
  late final AnimationController _c = AnimationController(vsync: this, duration: const Duration(milliseconds: 1100));

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (GlassQualityScope.reduceMotionOf(context)) {
      _c
        ..stop()
        ..value = 0;
    } else if (!_c.isAnimating) {
      _c.repeat();
    }
  }

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final color = BotSeatTheme.of(context).palette.okBright;
    return Semantics(
      label: S.of(context).typing,
      child: AnimatedBuilder(
        key: const ValueKey<String>('typing-dots'),
        animation: _c,
        builder: (context, _) => Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            for (var i = 0; i < 3; i++)
              Container(
                width: 4.5,
                height: 4.5,
                margin: const EdgeInsets.only(right: 2.5),
                decoration: BoxDecoration(
                  color: color.withValues(alpha: _alpha(i)),
                  shape: BoxShape.circle,
                ),
              ),
          ],
        ),
      ),
    );
  }

  double _alpha(int i) {
    if (!_c.isAnimating) return 0.85;
    final phase = (_c.value * 3 - i) % 3;
    return phase < 1 ? 1.0 : 0.35;
  }
}
