import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../chat/parallel_task_sheet.dart';
import '../outcomes/library_tab.dart' show openLibraryEntry;
import '../outcomes/widgets/workspace_kit.dart';
import '../settings/shell_kit.dart';
import 'bot_computer_viewer_screen.dart';
import 'bot_run_detail_screen.dart';

enum _BotInfoTab { activity, library }

enum _BotLibraryScope { all, notes, mine, fromBot, archived, trash }

enum _BotLibrarySort { recent, name, type }

/// `/bot/:id/details` — Bot Information (`06-bot-details.html`, `06b-bot-library.html`,
/// `06c-bot-run-log.html`), mirroring desktop `BotInspector.tsx` + `InspectorActivity.tsx`.
///
/// Contains three sections under a single live-glass top bar (Back + "机器人信息" +
/// combined Memory/Settings capsule):
/// 1. Minimal identity row (avatar + name + status dot)
/// 2. Pure cloud computer preview window (no title, status text, or buttons)
/// 3. Activity / Library segmented tabs (with inline collapsible Run Log in Activity)
class BotDetailsScreen extends StatefulWidget {
  const BotDetailsScreen({
    super.key,
    required this.botId,
    this.initialTab,
    this.initialRunLogOpen = false,
  });

  final String botId;
  final String? initialTab;
  final bool initialRunLogOpen;

  @override
  State<BotDetailsScreen> createState() => _BotDetailsScreenState();
}

class _BotDetailsScreenState extends State<BotDetailsScreen> {
  late _BotInfoTab _tab = widget.initialTab == 'library' ? _BotInfoTab.library : _BotInfoTab.activity;
  late bool _runLogOpen = widget.initialRunLogOpen;
  String _libraryQuery = '';
  _BotLibraryScope _libraryScope = _BotLibraryScope.all;
  _BotLibrarySort _librarySort = _BotLibrarySort.recent;
  bool _libraryGrid = true;
  VoidCallback? _stopActivity;
  Timer? _pollTimer;
  Timer? _clockTimer;
  Timer? _taskExpiryTimer;
  DateTime? _scheduledTaskExpiry;
  bool? _lastTimerIsLive;
  bool? _lastTimerRunLogOpen;
  bool? _lastTimerAnyLive;
  DateTime _now = DateTime.now();

  @override
  void initState() {
    super.initState();
    _watchActivity();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final controller = AppScope.read(context);
      final live = LiveBackendService.maybeOf(controller);
      if (live != null && controller.isLive) {
        if (_runLogOpen) unawaited(live.refreshBotActivity(widget.botId));
        if (!controller.tasksUnsupported) unawaited(live.fetchBotParallelTasks(widget.botId));
        if (!controller.sideChatsUnsupported) unawaited(live.fetchBotSideChats(widget.botId));
      }
    });
  }

  @override
  void didUpdateWidget(BotDetailsScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.botId != widget.botId) {
      _tab = widget.initialTab == 'library' ? _BotInfoTab.library : _BotInfoTab.activity;
      _runLogOpen = widget.initialRunLogOpen;
      _resetActivityTimers();
      _watchActivity();
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        final controller = AppScope.read(context);
        final live = LiveBackendService.maybeOf(controller);
        if (live != null && controller.isLive) {
          if (!controller.tasksUnsupported) unawaited(live.fetchBotParallelTasks(widget.botId));
          if (!controller.sideChatsUnsupported) unawaited(live.fetchBotSideChats(widget.botId));
        }
      });
    } else {
      if (oldWidget.initialTab != widget.initialTab && widget.initialTab != null) {
        _tab = widget.initialTab == 'library' ? _BotInfoTab.library : _BotInfoTab.activity;
      }
      if (oldWidget.initialRunLogOpen != widget.initialRunLogOpen && widget.initialRunLogOpen) {
        _runLogOpen = true;
        final live = LiveBackendService.maybeOf(AppScope.read(context));
        if (live != null) unawaited(live.refreshBotActivity(widget.botId));
      }
    }
  }

  void _watchActivity() {
    _stopActivity?.call();
    _stopActivity = LiveBackendService.maybeOf(AppScope.read(context))?.watchBotActivity(widget.botId);
  }

  void _resetActivityTimers() {
    _pollTimer?.cancel();
    _pollTimer = null;
    _clockTimer?.cancel();
    _clockTimer = null;
    _taskExpiryTimer?.cancel();
    _taskExpiryTimer = null;
    _scheduledTaskExpiry = null;
    _lastTimerIsLive = null;
    _lastTimerRunLogOpen = null;
    _lastTimerAnyLive = null;
  }

  void _syncTaskExpiryTimer(List<BotTaskSummary> visibleTasks, DateTime now) {
    final nextExpiry = nextParallelTaskExpiry(visibleTasks, now: now);
    if (nextExpiry == _scheduledTaskExpiry) return;
    _taskExpiryTimer?.cancel();
    _taskExpiryTimer = null;
    _scheduledTaskExpiry = nextExpiry;
    if (nextExpiry == null) return;
    final remaining = nextExpiry.difference(now) + const Duration(milliseconds: 250);
    final delay = remaining.isNegative ? const Duration(milliseconds: 250) : remaining;
    _taskExpiryTimer = Timer(delay, () {
      _taskExpiryTimer = null;
      _scheduledTaskExpiry = null;
      if (mounted) setState(() => _now = DateTime.now());
    });
  }

  /// Synchronizes polling (1.5s live / 6s idle when expanded / 15s collapsed) and the 1s elapsed
  /// clock whenever `(isLive, runLogOpen, anyLive)` actually changes, avoiding duplicate timers.
  void _ensureActivityTimersSynced({
    required bool isLive,
    required bool runLogOpen,
    required bool anyLive,
  }) {
    if (_lastTimerIsLive == isLive && _lastTimerRunLogOpen == runLogOpen && _lastTimerAnyLive == anyLive) {
      return;
    }
    _lastTimerIsLive = isLive;
    _lastTimerRunLogOpen = runLogOpen;
    _lastTimerAnyLive = anyLive;

    _pollTimer?.cancel();
    _pollTimer = null;
    _clockTimer?.cancel();
    _clockTimer = null;

    if (runLogOpen && anyLive) {
      _clockTimer = Timer.periodic(const Duration(seconds: 1), (_) {
        if (mounted) setState(() => _now = DateTime.now());
      });
    }

    if (isLive) {
      final live = LiveBackendService.maybeOf(AppScope.read(context));
      if (live != null) {
        final interval = runLogOpen
            ? (anyLive ? const Duration(milliseconds: 1500) : const Duration(seconds: 6))
            : const Duration(seconds: 15);
        _pollTimer = Timer.periodic(interval, (_) {
          if (mounted) unawaited(live.refreshBotActivity(widget.botId));
        });
      }
    }
  }

  @override
  void dispose() {
    _resetActivityTimers();
    _stopActivity?.call();
    super.dispose();
  }

  void _push(String route, {Object? arguments}) {
    final host = EmbeddedPaneHost.maybeOf(context);
    if (host?.onNavigate != null && host!.onNavigate!(route, arguments)) {
      return;
    }
    Navigator.of(context).pushNamed(route, arguments: arguments);
  }

  void _toggleRunLog() {
    playHaptic(HapticEffect.selection);
    setState(() => _runLogOpen = !_runLogOpen);
    if (_runLogOpen) {
      final live = LiveBackendService.maybeOf(AppScope.read(context));
      if (live != null) unawaited(live.refreshBotActivity(widget.botId));
    }
  }

  void _openLibraryEntry(LibraryEntry entry, AppLocale locale) {
    unawaited(openLibraryEntry(context, entry, fallbackBotId: widget.botId));
  }

  List<LibraryEntry> _filteredLibrary(List<LibraryEntry> raw, S s) {
    final q = _libraryQuery.trim().toLowerCase();
    final filtered = raw.where((entry) {
      switch (_libraryScope) {
        case _BotLibraryScope.all:
          if (entry.archived || entry.trashed) return false;
        case _BotLibraryScope.notes:
          if (entry.archived || entry.trashed || entry.kind != LibraryKind.note) return false;
        case _BotLibraryScope.mine:
          if (entry.archived || entry.trashed || entry.sourceKind != LibrarySourceKind.me) return false;
        case _BotLibraryScope.fromBot:
          if (entry.archived || entry.trashed || entry.sourceKind != LibrarySourceKind.bot) return false;
        case _BotLibraryScope.archived:
          if (!entry.archived || entry.trashed) return false;
        case _BotLibraryScope.trash:
          if (!entry.trashed) return false;
      }
      if (q.isEmpty) return true;
      return entry.title.zh.toLowerCase().contains(q) ||
          entry.title.en.toLowerCase().contains(q) ||
          entry.meta.zh.toLowerCase().contains(q) ||
          entry.meta.en.toLowerCase().contains(q) ||
          (entry.preview?.zh.toLowerCase().contains(q) ?? false) ||
          (entry.preview?.en.toLowerCase().contains(q) ?? false);
    }).toList();

    switch (_librarySort) {
      case _BotLibrarySort.recent:
        filtered.sort((a, b) {
          final pinCmp = (b.pinned ? 1 : 0) - (a.pinned ? 1 : 0);
          if (pinCmp != 0) return pinCmp;
          final ta = a.updatedAt;
          final tb = b.updatedAt;
          if (ta != null && tb != null) return tb.compareTo(ta);
          return 0;
        });
      case _BotLibrarySort.name:
        filtered.sort((a, b) => a.title.resolve(s.locale).compareTo(b.title.resolve(s.locale)));
      case _BotLibrarySort.type:
        filtered.sort((a, b) => a.kind.index.compareTo(b.kind.index));
    }
    return filtered;
  }

  String _scopeLabel(_BotLibraryScope scope, S s) => switch (scope) {
        _BotLibraryScope.all => s.tr('全部', 'All'),
        _BotLibraryScope.notes => s.tr('笔记', 'Notes'),
        _BotLibraryScope.mine => s.tr('我发送的', 'Sent by me'),
        _BotLibraryScope.fromBot => s.tr('机器人发送的', 'Sent by bot'),
        _BotLibraryScope.archived => s.tr('已归档', 'Archived'),
        _BotLibraryScope.trash => s.tr('回收站', 'Trash'),
      };

  String _sortLabel(_BotLibrarySort sort, S s) => switch (sort) {
        _BotLibrarySort.recent => s.tr('最近更新', 'Recently updated'),
        _BotLibrarySort.name => s.tr('名称', 'Name'),
        _BotLibrarySort.type => s.tr('类型', 'Type'),
      };

  Future<void> _chooseSort() async {
    final s = S.of(context);
    final choice = await showOptionSheet<_BotLibrarySort>(
      context,
      title: s.tr('排序', 'Sort'),
      options: <SheetOption<_BotLibrarySort>>[
        for (final sort in _BotLibrarySort.values)
          SheetOption<_BotLibrarySort>(
            value: sort,
            label: _sortLabel(sort, s),
            selected: _librarySort == sort,
          ),
      ],
    );
    if (choice != null && mounted) setState(() => _librarySort = choice);
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final bot = controller.botById(widget.botId) ?? controller.bots.firstOrNull;
    final runs = bot == null ? const <ActivityRunRecord>[] : controller.runLogsFor(bot.id);
    _ensureActivityTimersSynced(
      isLive: controller.isLive,
      runLogOpen: _runLogOpen,
      anyLive: runs.any((r) => r.isLive),
    );

    final embedded = EmbeddedPaneHost.maybeOf(context)?.embedded ?? false;
    return ShellPage(
      background: ShellBackground.plain,
      title: s.tr('机器人信息', 'Bot Info'),
      extraTopPadding: 8,
      trailing: <Widget>[
        if (embedded) ...<Widget>[
          PaneHeaderIconButton(
            key: const ValueKey<String>('bot-details-memory-btn'),
            icon: BotSeatIcons.brain,
            semanticLabel: s.tr('记忆', 'Memory'),
            onPressed: bot == null ? null : () => _push(AppRoutes.botMemoryPath(bot.id)),
          ),
          PaneHeaderIconButton(
            key: const ValueKey<String>('bot-details-settings-btn'),
            icon: BotSeatIcons.gear,
            semanticLabel: s.tr('设置', 'Settings'),
            onPressed: bot == null ? null : () => _push(AppRoutes.botSettingsPath(bot.id)),
          ),
        ] else
          GlassCapsuleGroup(
            key: const ValueKey<String>('bot-details-top-actions'),
            children: <Widget>[
              GlassIconCapsuleButton(
                key: const ValueKey<String>('bot-details-memory-btn'),
                icon: BotSeatIcons.brain,
                embedded: true,
                semanticLabel: s.tr('记忆', 'Memory'),
                onPressed: bot == null ? null : () => _push(AppRoutes.botMemoryPath(bot.id)),
              ),
              GlassIconCapsuleButton(
                key: const ValueKey<String>('bot-details-settings-btn'),
                icon: BotSeatIcons.gear,
                embedded: true,
                semanticLabel: s.tr('设置', 'Settings'),
                onPressed: bot == null ? null : () => _push(AppRoutes.botSettingsPath(bot.id)),
              ),
            ],
          ),
      ],
      children: bot == null ? <Widget>[const _LoadingPlaceholder()] : _sections(context, controller, bot),
    );
  }

  List<Widget> _sections(BuildContext context, AppController controller, BotProfile bot) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final lib = controller.libraryFor(bot.id);
    final activeLibCount = lib.where((e) => !e.archived && !e.trashed).length;
    final libraryCount =
        controller.isLive ? activeLibCount : (bot.libraryCount > activeLibCount ? bot.libraryCount : activeLibCount);

    return <Widget>[
      // 1. Minimal identity row (avatar + name + status dot) with ambient glow
      _IdentityRow(
        bot: bot,
        imageBytes: controller.avatarBytesFor(bot.avatarUrl),
      ),

      const SizedBox(height: 12),

      // 2. Pure cloud computer preview window (zero title, status text, buttons, or caption)
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
        child: BotCloudComputerPreview(
          botId: bot.id,
          active: _tab == _BotInfoTab.activity,
          onTap: () => _push(AppRoutes.botComputerPath(bot.id)),
        ),
      ),

      // 3. Activity / Library segmented tabs
      Padding(
        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 14, BotSeatMetrics.cardInset, 0),
        child: GlassSegmentedControl<_BotInfoTab>(
          key: const ValueKey<String>('bot-details-tabs'),
          segments: <GlassSegment<_BotInfoTab>>[
            GlassSegment<_BotInfoTab>(value: _BotInfoTab.activity, label: s.tr('活动', 'Activity')),
            GlassSegment<_BotInfoTab>(
              value: _BotInfoTab.library,
              label: s.tr('资料库', 'Library'),
              count: libraryCount > 0 ? libraryCount : null,
            ),
          ],
          selected: _tab,
          onChanged: (next) => setState(() => _tab = next),
        ),
      ),

      if (_tab == _BotInfoTab.activity)
        ..._activitySections(context, controller, bot, p)
      else
        ..._librarySections(context, controller, bot, lib, p),
    ];
  }

  Future<void> _createAndOpenSideChat(BotProfile bot) async {
    playHaptic(HapticEffect.lightTap);
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    try {
      final SideChatSummary created;
      if (live != null) {
        created = await live.createBotSideChat(bot.id);
      } else {
        final now = DateTime.now().toUtc();
        final idx = controller.sideChatsFor(bot.id).length + 1;
        created = SideChatSummary(
          channelId: 'side-${bot.id}-${now.microsecondsSinceEpoch}',
          botId: bot.id,
          name: S.of(context).tr('临时会话 $idx', 'Temporary session $idx'),
          isOpen: true,
          createdAt: now,
          updatedAt: now,
        );
        controller.upsertBotSideChat(created);
      }
      if (!mounted) return;
      controller.setActiveSideChat(bot.id, created.channelId);
      _push(AppRoutes.chatPath(created.channelId));
    } catch (_) {
      // Keep current screen intact on transient failure.
    }
  }

  Future<void> _openSideChat(BotProfile bot, SideChatSummary sideChat) async {
    playHaptic(HapticEffect.lightTap);
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!sideChat.isOpen) {
      try {
        if (live != null) {
          await live.updateBotSideChat(bot.id, sideChat.channelId, isOpen: true);
        } else {
          controller.upsertBotSideChat(sideChat.copyWith(isOpen: true, updatedAt: DateTime.now().toUtc()));
        }
      } catch (_) {}
    }
    if (!mounted) return;
    controller.setActiveSideChat(bot.id, sideChat.channelId);
    _push(AppRoutes.chatPath(sideChat.channelId));
  }

  List<Widget> _activitySections(
    BuildContext context,
    AppController controller,
    BotProfile bot,
    BotSeatPalette p,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final routines = controller.routinesFor(bot.id);
    final taskNow = (debugParallelTaskNowOverride?.call() ?? DateTime.now()).toUtc();
    final parallelTasks = filterVisibleParallelTasks(controller.parallelTasksFor(bot.id), now: taskNow);
    _syncTaskExpiryTimer(parallelTasks, taskNow);
    final sideChats = controller.sideChatsFor(bot.id);
    final activeParallelCount = parallelTasks.where((t) => t.isActive).length;
    final runs = controller.runLogsFor(bot.id);
    final liveCount = runs.where((r) => r.isLive).length;
    final visibleRuns = runs.take(kMaxActivityLogTasks).toList(growable: false);
    final primaryDmId = bot.dmChannelId ?? controller.conversationForBot(bot.id)?.id;

    return <Widget>[
      // When the run log is collapsed (`06-bot-details`), show scheduled tasks,
      // parallel tasks, and temporary sessions in strict Spec 023 order.
      // When expanded (`06c-bot-run-log`), all three fold away so the log sits right under the segmented tabs.
      if (!_runLogOpen) ...<Widget>[
        Padding(
          key: const ValueKey<String>('bot-details-routines-header'),
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 13, 10, 6),
          child: Row(
            children: <Widget>[
              Text(s.tr('定时任务', 'Scheduled tasks'), style: theme.typography.sectionHeader),
              const Spacer(),
              Semantics(
                button: true,
                label: s.tr('新建定时任务', 'New scheduled task'),
                child: GestureDetector(
                  key: const ValueKey<String>('bot-details-new-routine-btn'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () {
                    playHaptic(HapticEffect.lightTap);
                    _push(AppRoutes.routineEditorPath(botId: bot.id));
                  },
                  child: SizedBox(
                    width: 32,
                    height: 32,
                    child: Center(child: Icon(BotSeatIcons.plus, size: 17, color: p.text)),
                  ),
                ),
              ),
            ],
          ),
        ),
        if (routines.isEmpty)
          _EmptyRow(
            key: const ValueKey<String>('bot-details-routines-empty'),
            icon: BotSeatIcons.clock,
            label: s.tr('暂无定时任务，点此新建', 'No scheduled tasks yet — tap to create'),
            onTap: () => _push(AppRoutes.routineEditorPath(botId: bot.id)),
          )
        else
          _Card(
            key: const ValueKey<String>('bot-details-routines-card'),
            children: <Widget>[
              for (final r in routines)
                _RoutineRow(
                  key: ValueKey<String>('bot-details-routine-${r.id}'),
                  routine: r,
                  onTap: () => _push(AppRoutes.routineEditorPath(routineId: r.id, botId: r.botId)),
                ),
            ],
          ),

        // Parallel tasks section (`Spec 023`, hidden only when legacy server returns 404 on collection)
        if (!controller.tasksUnsupported) ...<Widget>[
          Padding(
            key: const ValueKey<String>('bot-details-parallel-tasks-header'),
            padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 14, 10, 6),
            child: Row(
              children: <Widget>[
                Text(s.parallelTasks, style: theme.typography.sectionHeader),
                if (parallelTasks.isNotEmpty) ...<Widget>[
                  const SizedBox(width: 6),
                  Container(
                    key: const ValueKey<String>('bot-details-parallel-tasks-count'),
                    padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
                    decoration: BoxDecoration(
                      color: activeParallelCount > 0 ? p.okBright.withValues(alpha: 0.16) : p.surface,
                      borderRadius: BorderRadius.circular(999),
                    ),
                    child: Text(
                      '${activeParallelCount > 0 ? activeParallelCount : parallelTasks.length}',
                      style: theme.typography.caption.copyWith(
                        fontSize: 10.5,
                        fontWeight: FontWeight.w600,
                        color: activeParallelCount > 0 ? p.ok : p.muted,
                        fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
                      ),
                    ),
                  ),
                ],
                const Spacer(),
                Semantics(
                  button: true,
                  label: s.newParallelTask,
                  child: GestureDetector(
                    key: const ValueKey<String>('bot-details-new-parallel-task-btn'),
                    behavior: HitTestBehavior.opaque,
                    onTap: () {
                      playHaptic(HapticEffect.lightTap);
                      unawaited(showCreateParallelTaskSheet(
                        context,
                        botId: bot.id,
                        originChannelId: primaryDmId,
                      ));
                    },
                    child: SizedBox(
                      width: 32,
                      height: 32,
                      child: Center(child: Icon(BotSeatIcons.plus, size: 17, color: p.text)),
                    ),
                  ),
                ),
              ],
            ),
          ),
          if (parallelTasks.isEmpty)
            _EmptyRow(
              key: const ValueKey<String>('bot-details-parallel-tasks-empty'),
              icon: BotSeatIcons.bolt,
              label: s.tr('暂无并行任务，点此新建', 'No parallel tasks yet — tap to create'),
              onTap: () => unawaited(showCreateParallelTaskSheet(
                context,
                botId: bot.id,
                originChannelId: primaryDmId,
              )),
            )
          else
            _Card(
              key: const ValueKey<String>('bot-details-parallel-tasks-card'),
              children: <Widget>[
                for (final task in parallelTasks)
                  _ParallelTaskRow(
                    key: ValueKey<String>('bot-details-parallel-task-${task.id}'),
                    task: task,
                    onTap: () => unawaited(showParallelTaskBottomSheet(
                      context,
                      botId: bot.id,
                      task: task,
                      onOpenOriginChannel: (channelId) => _push(AppRoutes.chatPath(channelId)),
                    )),
                  ),
              ],
            ),
        ],

        // Temporary sessions section (`Spec 023`, hidden only when legacy server returns 404 on collection)
        if (!controller.sideChatsUnsupported) ...<Widget>[
          Padding(
            key: const ValueKey<String>('bot-details-side-chats-header'),
            padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 14, 10, 6),
            child: Row(
              children: <Widget>[
                Text(s.temporarySessions, style: theme.typography.sectionHeader),
                const Spacer(),
                Semantics(
                  button: true,
                  label: s.newTemporarySession,
                  child: GestureDetector(
                    key: const ValueKey<String>('bot-details-new-side-chat-btn'),
                    behavior: HitTestBehavior.opaque,
                    onTap: () => unawaited(_createAndOpenSideChat(bot)),
                    child: SizedBox(
                      width: 32,
                      height: 32,
                      child: Center(child: Icon(BotSeatIcons.plus, size: 17, color: p.text)),
                    ),
                  ),
                ),
              ],
            ),
          ),
          if (sideChats.isEmpty)
            _EmptyRow(
              key: const ValueKey<String>('bot-details-side-chats-empty'),
              icon: BotSeatIcons.message,
              label: s.tr('暂无临时会话，点此新建', 'No temporary sessions yet — tap to create'),
              onTap: () => unawaited(_createAndOpenSideChat(bot)),
            )
          else
            _Card(
              key: const ValueKey<String>('bot-details-side-chats-card'),
              children: <Widget>[
                for (final sc in sideChats)
                  _SideChatRow(
                    key: ValueKey<String>('bot-details-side-chat-${sc.channelId}'),
                    sideChat: sc,
                    onTap: () => unawaited(_openSideChat(bot, sc)),
                    onMenuTap: () => unawaited(showSideChatActionsSheet(
                      context,
                      botId: bot.id,
                      sideChat: sc,
                    )),
                  ),
              ],
            ),
        ],
      ],

      // Run log disclosure card (collapsed `06` or expanded `06c`)
      Container(
        key: const ValueKey<String>('bot-details-run-log-card'),
        margin: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 14, BotSeatMetrics.cardInset, 0),
        clipBehavior: Clip.antiAlias,
        decoration: _cardDecoration(p),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Semantics(
              button: true,
              label: s.tr('运行日志', 'Run log'),
              child: GestureDetector(
                key: const ValueKey<String>('bot-details-run-log-toggle'),
                behavior: HitTestBehavior.opaque,
                onTap: _toggleRunLog,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 11),
                  child: Row(
                    children: <Widget>[
                      if (liveCount > 0) ...<Widget>[
                        Container(
                          key: const ValueKey<String>('bot-details-run-log-live-dot'),
                          width: 7,
                          height: 7,
                          decoration: BoxDecoration(
                            color: p.okBright,
                            shape: BoxShape.circle,
                            boxShadow: <BoxShadow>[
                              BoxShadow(color: p.okBright.withValues(alpha: 0.22), spreadRadius: 3),
                            ],
                          ),
                        ),
                        const SizedBox(width: 7),
                      ],
                      Text(
                        s.tr('运行日志', 'Run log'),
                        style: theme.typography.body.copyWith(fontSize: 13.5, fontWeight: uiWeight(FontWeight.w600)),
                      ),
                      const Spacer(),
                      if (runs.isNotEmpty) ...<Widget>[
                        Text(
                          '${runs.length}',
                          key: const ValueKey<String>('bot-details-run-log-count'),
                          style: theme.typography.caption.copyWith(
                            fontSize: 11,
                            fontWeight: FontWeight.w500,
                            color: p.faint,
                            fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
                          ),
                        ),
                        const SizedBox(width: 6),
                      ],
                      Icon(
                        _runLogOpen ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                        size: 14,
                        color: p.faint,
                      ),
                    ],
                  ),
                ),
              ),
            ),
            if (_runLogOpen) ...<Widget>[
              SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
              if (visibleRuns.isEmpty)
                Padding(
                  key: const ValueKey<String>('bot-details-run-log-empty'),
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 18),
                  child: Text(
                    s.tr('还没有运行记录', 'No runs yet'),
                    textAlign: TextAlign.center,
                    style: theme.typography.secondary,
                  ),
                )
              else
                for (var i = 0; i < visibleRuns.length; i++) ...<Widget>[
                  if (i > 0) SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
                  _RunLogRow(
                    key: ValueKey<String>('bot-details-run-${visibleRuns[i].id}'),
                    run: visibleRuns[i],
                    now: _now,
                    onTap: () => _push(
                      AppRoutes.botRunDetailPath(bot.id, visibleRuns[i].id),
                      arguments: visibleRuns[i],
                    ),
                  ),
                ],
            ],
          ],
        ),
      ),
    ];
  }

  List<Widget> _librarySections(
    BuildContext context,
    AppController controller,
    BotProfile bot,
    List<LibraryEntry> raw,
    BotSeatPalette p,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final filtered = _filteredLibrary(raw, s);

    return <Widget>[
      const SizedBox(height: 12),
      SearchPillField(
        key: const ValueKey<String>('bot-details-library-search'),
        placeholder: s.tr('搜索资料', 'Search files'),
        onChanged: (v) => setState(() => _libraryQuery = v),
      ),
      const SizedBox(height: 4),
      SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
        child: Row(
          children: <Widget>[
            for (var i = 0; i < _BotLibraryScope.values.length; i++) ...<Widget>[
              if (i > 0) const SizedBox(width: 6),
              ChipPill(
                key: ValueKey<String>('bot-details-lib-scope-${_BotLibraryScope.values[i].name}'),
                label: _scopeLabel(_BotLibraryScope.values[i], s),
                selected: _libraryScope == _BotLibraryScope.values[i],
                onTap: () => setState(() => _libraryScope = _BotLibraryScope.values[i]),
              ),
            ],
          ],
        ),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 4, BotSeatMetrics.pagePaddingX, 6),
        child: Row(
          children: <Widget>[
            GestureDetector(
              key: const ValueKey<String>('bot-details-lib-sort'),
              behavior: HitTestBehavior.opaque,
              onTap: _chooseSort,
              child: SizedBox(
                height: 32,
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Text(
                      _sortLabel(_librarySort, s),
                      style: theme.typography.secondary.copyWith(color: p.text2, fontWeight: FontWeight.w500),
                    ),
                    const SizedBox(width: 3),
                    Icon(BotSeatIcons.chevronDown, size: 14, color: p.muted),
                  ],
                ),
              ),
            ),
            const Spacer(),
            Text(
              s.tr('${filtered.length} 份', '${filtered.length} files'),
              style: theme.typography.caption.copyWith(color: p.faint),
            ),
            const SizedBox(width: 8),
            GestureDetector(
              key: const ValueKey<String>('bot-details-lib-layout-toggle'),
              behavior: HitTestBehavior.opaque,
              onTap: () => setState(() => _libraryGrid = !_libraryGrid),
              child: SizedBox(
                width: 28,
                height: 28,
                child: Center(
                  child: Icon(_libraryGrid ? BotSeatIcons.grid : BotSeatIcons.list, size: 16, color: p.text2),
                ),
              ),
            ),
          ],
        ),
      ),
      if (filtered.isEmpty)
        Padding(
          key: const ValueKey<String>('bot-details-library-empty'),
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset, vertical: 20),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 18),
            decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(14)),
            child: Text(
              s.tr('暂无符合条件的资料', 'No matching files'),
              textAlign: TextAlign.center,
              style: theme.typography.secondary,
            ),
          ),
        )
      else if (_libraryGrid)
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: Column(
            children: <Widget>[
              for (var i = 0; i < filtered.length; i += 2)
                Padding(
                  padding: EdgeInsets.only(top: i == 0 ? 0 : 10),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      for (var j = i; j < i + 2; j++) ...<Widget>[
                        if (j > i) const SizedBox(width: 10),
                        Expanded(
                          child: j < filtered.length
                              ? _BotLibraryGridCard(
                                  key: ValueKey<String>('bot-details-file-${filtered[j].id}'),
                                  entry: filtered[j],
                                  onTap: () => _openLibraryEntry(filtered[j], s.locale),
                                )
                              : const SizedBox.shrink(),
                        ),
                      ],
                    ],
                  ),
                ),
            ],
          ),
        )
      else
        _Card(
          children: <Widget>[
            for (final entry in filtered)
              GestureDetector(
                key: ValueKey<String>('bot-details-file-${entry.id}'),
                behavior: HitTestBehavior.opaque,
                onTap: () => _openLibraryEntry(entry, s.locale),
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                  child: Row(
                    children: <Widget>[
                      _KindChip(entry: entry),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            Text(
                              entry.title.resolve(s.locale),
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                            ),
                            Text(
                              entry.meta.resolve(s.locale),
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: theme.typography.caption,
                            ),
                          ],
                        ),
                      ),
                      if (entry.pinned) Icon(BotSeatIcons.pin, size: 14, color: p.muted),
                    ],
                  ),
                ),
              ),
          ],
        ),
    ];
  }
}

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

/// Minimal identity row (`.idrow` in `06-bot-details.html`): ambient glow + 44pt avatar +
/// bold name + 8pt green status dot. No description, tags, quick actions, or pills.
class _IdentityRow extends StatelessWidget {
  const _IdentityRow({required this.bot, required this.imageBytes});

  final BotProfile bot;
  final Uint8List? imageBytes;

  static const double _glowWidth = 340;
  static const double _glowHeight = 200;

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
        Positioned(
          top: -64,
          child: IgnorePointer(
            child: SizedBox(
              key: const ValueKey<String>('bot-details-glow'),
              width: _glowWidth,
              height: _glowHeight,
              child: Center(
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
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
          child: Row(
            children: <Widget>[
              BotAvatar(
                spec: bot.avatar,
                size: 44,
                imageBytes: imageBytes,
                semanticLabel: bot.name.resolve(s.locale),
              ),
              const SizedBox(width: 12),
              Flexible(
                child: Text(
                  bot.name.resolve(s.locale),
                  key: const ValueKey<String>('bot-details-name'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.largeTitle.copyWith(fontSize: 20, letterSpacing: -0.4, height: 1.2),
                ),
              ),
              const SizedBox(width: 7),
              Container(
                key: const ValueKey<String>('bot-details-status-dot'),
                width: 8,
                height: 8,
                decoration: BoxDecoration(
                  color: bot.working ? p.okBright : p.okBright.withValues(alpha: 0.85),
                  shape: BoxShape.circle,
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}

class _Card extends StatelessWidget {
  const _Card({super.key, required this.children});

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

/// Routine row (`.rt` in `06-bot-details.html`): tap to edit; paused routines are dimmed.
class _RoutineRow extends StatelessWidget {
  const _RoutineRow({super.key, required this.routine, required this.onTap});

  final RoutineItem routine;
  final VoidCallback onTap;

  static final RegExp _weeklyEn = RegExp(r'\b(weekly|monthly|(mon|tues|wednes|thurs|fri|satur|sun)days?)\b');

  static bool _isCalendarKind(RoutineItem r) {
    final zh = r.schedule.zh;
    return zh.contains('每周') || zh.contains('每月') || _weeklyEn.hasMatch(r.schedule.en.toLowerCase());
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final title = routine.title.resolve(s.locale);
    final schedule = routine.schedule.resolve(s.locale);
    final sub = routine.enabled ? schedule : '$schedule · ${s.tr('已暂停', 'Paused')}';

    return Semantics(
      button: true,
      label: title,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.lightTap);
          onTap();
        },
        child: Opacity(
          opacity: routine.enabled ? 1.0 : 0.55,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            child: Row(
              children: <Widget>[
                Icon(_isCalendarKind(routine) ? BotSeatIcons.calendar : BotSeatIcons.clock, size: 18, color: p.muted),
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
                        sub,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.caption.copyWith(fontSize: 11, height: 1.36),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// Parallel task row inside Bot Details (`Spec 023`).
class _ParallelTaskRow extends StatelessWidget {
  const _ParallelTaskRow({
    super.key,
    required this.task,
    required this.onTap,
  });

  final BotTaskSummary task;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final statusColor = parallelTaskStatusColor(task.status, p);
    final statusText = s.taskStatusLabel(task.status);
    final title = task.title.isEmpty ? s.parallelTasks : task.title;

    return Semantics(
      button: true,
      label: '$title, $statusText',
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.lightTap);
          onTap();
        },
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          child: Row(
            children: <Widget>[
              ParallelTaskStatusDot(status: task.status, size: 8),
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
                    const SizedBox(height: 1.5),
                    Text(
                      statusText,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.caption.copyWith(fontSize: 11, color: statusColor),
                    ),
                  ],
                ),
              ),
              if (task.hasUnreadResult) ...<Widget>[
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                  decoration: BoxDecoration(
                    color: p.ok.withValues(alpha: 0.14),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(
                    s.viewResult,
                    style: theme.typography.caption.copyWith(
                      fontSize: 10.5,
                      fontWeight: FontWeight.w600,
                      color: p.ok,
                    ),
                  ),
                ),
                const SizedBox(width: 6),
              ],
              Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint),
            ],
          ),
        ),
      ),
    );
  }
}

/// Temporary session row inside Bot Details (`Spec 023`).
class _SideChatRow extends StatelessWidget {
  const _SideChatRow({
    super.key,
    required this.sideChat,
    required this.onTap,
    required this.onMenuTap,
  });

  final SideChatSummary sideChat;
  final VoidCallback onTap;
  final VoidCallback onMenuTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final name = sideChat.name.isEmpty ? s.temporarySession : sideChat.name;
    final preview = sideChat.lastMessagePreview?.trim() ?? '';

    return Semantics(
      button: true,
      label: name,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 9, 6, 9),
          child: Row(
            children: <Widget>[
              Icon(
                BotSeatIcons.message,
                size: 16,
                color: sideChat.isOpen ? p.text2 : p.muted,
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Row(
                      children: <Widget>[
                        Flexible(
                          child: Text(
                            name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: theme.typography.body.copyWith(
                              fontSize: 13.5,
                              fontWeight: FontWeight.w500,
                              color: sideChat.isOpen ? p.text : p.muted,
                            ),
                          ),
                        ),
                        if (sideChat.activeTaskCount > 0) ...<Widget>[
                          const SizedBox(width: 6),
                          Container(
                            key: ValueKey<String>('bot-details-side-chat-active-${sideChat.channelId}'),
                            width: 6.5,
                            height: 6.5,
                            decoration: BoxDecoration(color: p.okBright, shape: BoxShape.circle),
                          ),
                        ],
                        if (!sideChat.isOpen) ...<Widget>[
                          const SizedBox(width: 6),
                          Container(
                            key: ValueKey<String>('bot-details-side-chat-closed-${sideChat.channelId}'),
                            padding: const EdgeInsets.symmetric(horizontal: 5.5, vertical: 1),
                            decoration: BoxDecoration(
                              color: p.surface,
                              borderRadius: BorderRadius.circular(999),
                            ),
                            child: Text(
                              s.sessionClosedBadge,
                              style: theme.typography.caption.copyWith(fontSize: 10, color: p.muted),
                            ),
                          ),
                        ],
                      ],
                    ),
                    if (preview.isNotEmpty) ...<Widget>[
                      const SizedBox(height: 1.5),
                      Text(
                        preview,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.caption.copyWith(fontSize: 11, color: p.muted),
                      ),
                    ],
                  ],
                ),
              ),
              if (sideChat.unreadCount > 0) ...<Widget>[
                const SizedBox(width: 6),
                Container(
                  key: ValueKey<String>('bot-details-side-chat-unread-${sideChat.channelId}'),
                  padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1.5),
                  decoration: BoxDecoration(
                    color: p.notification,
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(
                    sideChat.unreadCount > 99 ? '99+' : '${sideChat.unreadCount}',
                    style: theme.typography.badge.copyWith(fontSize: 10, fontWeight: FontWeight.w700),
                  ),
                ),
              ],
              GestureDetector(
                key: ValueKey<String>('bot-details-side-chat-menu-${sideChat.channelId}'),
                behavior: HitTestBehavior.opaque,
                onTap: () {
                  playHaptic(HapticEffect.lightTap);
                  onMenuTap();
                },
                child: SizedBox(
                  width: 32,
                  height: 32,
                  child: Center(child: Icon(BotSeatIcons.dots, size: 16, color: p.muted)),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Compact run log row (`.al` in `06c-bot-run-log.html`), mirroring desktop `TaskRow`.
class _RunLogRow extends StatelessWidget {
  const _RunLogRow({
    super.key,
    required this.run,
    required this.now,
    required this.onTap,
  });

  final ActivityRunRecord run;
  final DateTime now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final title = activityRunDisplayTitle(run, s.locale);
    final time = formatActivityClockTime(run.startedAt, s.locale, now: now);
    final meta = run.status != 'completed' ? '${activityStatusLabel(run.status).resolve(s.locale)} · $time' : time;
    final metaColor = run.status == 'running' ? p.ok : (run.status == 'failed' ? p.danger : p.muted);
    final elapsed = activityRunElapsedSeconds(run, now);
    final duration = (elapsed > 0 || run.isLive) ? formatActivityDuration(elapsed) : '';

    return Semantics(
      button: true,
      label: '$title, $meta',
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.lightTap);
          onTap();
        },
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 11),
          child: Row(
            children: <Widget>[
              ActivityStatusGlyph(status: run.status),
              const SizedBox(width: 11),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.body
                          .copyWith(fontSize: 14, fontWeight: uiWeight(FontWeight.w600), letterSpacing: -0.12),
                    ),
                    const SizedBox(height: 1.5),
                    Text(
                      meta,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.caption.copyWith(fontSize: 11.5, color: metaColor),
                    ),
                  ],
                ),
              ),
              if (duration.isNotEmpty) ...<Widget>[
                const SizedBox(width: 8),
                Text(
                  duration,
                  style: theme.typography.caption.copyWith(
                    fontSize: 11.5,
                    color: p.muted,
                    fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
                  ),
                ),
              ],
              const SizedBox(width: 6),
              Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint),
            ],
          ),
        ),
      ),
    );
  }
}

abstract final class _LibraryPalette {
  static const List<Color> imageGradient = <Color>[Color(0xFF9CC6FF), Color(0xFF3B6FD8), Color(0xFF1B2F6B)];
  static const List<Color> videoGradient = <Color>[Color(0xFF4B6584), Color(0xFF2C3E50), Color(0xFF141E28)];
  static const Color pdfBadge = Color(0xFFD94A3A);
  static const Color xlsxBadge = Color(0xFF1F8A4C);
  static const Color noteBadge = Color(0xFF8B6B2E);
  static const Color docxBadge = Color(0xFF2B6FD6);
  static const Color pptxBadge = Color(0xFFC4502B);
  static const Color jsonBadge = Color(0xFF6A41B8);
  static const Color mediaBadge = Color(0x73000000);
}

class _KindChip extends StatelessWidget {
  const _KindChip({required this.entry});

  final LibraryEntry entry;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final badge =
        entry.fileExtension?.toUpperCase() ?? (entry.kind == LibraryKind.note ? s.tr('笔记', 'Note') : entry.kind.badge);
    final badgeColor = switch (entry.kind) {
      LibraryKind.pdf => _LibraryPalette.pdfBadge,
      LibraryKind.xlsx => _LibraryPalette.xlsxBadge,
      LibraryKind.note => _LibraryPalette.noteBadge,
      LibraryKind.docx => _LibraryPalette.docxBadge,
      LibraryKind.pptx => _LibraryPalette.pptxBadge,
      LibraryKind.json => _LibraryPalette.jsonBadge,
      LibraryKind.image || LibraryKind.video => _LibraryPalette.mediaBadge,
    };
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1.5),
      decoration: BoxDecoration(color: badgeColor, borderRadius: BorderRadius.circular(4.5)),
      child: Text(
        badge,
        style: theme.typography.badge.copyWith(fontSize: 9.5, fontWeight: uiWeight(FontWeight.w700), height: 1.2),
      ),
    );
  }
}

/// 2-column library card matching `06b-bot-library.html` (`.fc.card`).
class _BotLibraryGridCard extends StatelessWidget {
  const _BotLibraryGridCard({super.key, required this.entry, required this.onTap});

  final LibraryEntry entry;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final title = entry.title.resolve(s.locale);
    final asset = entry.previewAsset;
    final isImage = entry.kind == LibraryKind.image;
    final isVideo = entry.kind == LibraryKind.video;
    final thumbCacheKey =
        asset == null ? null : (isVideo ? LiveBackendService.videoThumbnailCacheKey(asset.cacheKey) : asset.cacheKey);
    final bytes = controller.assetBytesFor(thumbCacheKey);
    if (asset != null && bytes == null && controller.isLive) {
      final live = LiveBackendService.maybeOf(controller);
      if (isVideo) {
        unawaited(
          live?.fetchVideoThumbnailBytes(
            cacheKey: asset.cacheKey,
            apiPath: asset.apiPath,
            fileExtension: entry.fileExtension,
          ),
        );
      } else {
        unawaited(live?.fetchAssetBytes(cacheKey: asset.cacheKey, apiPath: asset.apiPath));
      }
    }

    var excerpt = entry.preview?.resolve(s.locale).trim() ?? '';
    if (!isImage && !isVideo && bytes != null && excerpt.isEmpty) {
      excerpt = const Utf8Decoder(allowMalformed: true).convert(bytes, 0, bytes.length.clamp(0, 1024)).trim();
    }
    if (excerpt == title || excerpt.startsWith('$title\n') || excerpt.startsWith('$title\r\n')) {
      excerpt = excerpt.substring(title.length).trimLeft();
    }

    final pixelSize = (96 * MediaQuery.devicePixelRatioOf(context)).ceil();

    return GlassPressable(
      semanticLabel: title,
      onPressed: onTap,
      minSize: Size.zero,
      pressedScale: 0.98,
      builder: (context, _) => Container(
        clipBehavior: Clip.antiAlias,
        decoration: _cardDecoration(p, radius: 15),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            SizedBox(
              height: 92,
              child: Stack(
                fit: StackFit.expand,
                children: <Widget>[
                  if ((isImage || isVideo) && bytes != null)
                    Stack(
                      fit: StackFit.expand,
                      children: <Widget>[
                        Image(
                          image: ResizeImage(MemoryImage(bytes),
                              width: pixelSize, height: pixelSize, policy: ResizeImagePolicy.fit),
                          fit: BoxFit.cover,
                          errorBuilder: (_, __, ___) => _previewSurface(context, entry, title, excerpt),
                        ),
                        if (isVideo)
                          Center(
                            child: Container(
                              width: 30,
                              height: 30,
                              decoration: const BoxDecoration(color: Color(0x66000000), shape: BoxShape.circle),
                              child: const Icon(BotSeatIcons.play, size: 15, color: Color(0xFFFFFFFF)),
                            ),
                          ),
                      ],
                    )
                  else
                    _previewSurface(context, entry, title, excerpt),
                  Positioned(
                    left: 7,
                    top: 7,
                    child: _KindChip(entry: entry),
                  ),
                  if (entry.pinned)
                    Positioned(
                      right: 7,
                      top: 7,
                      child: Container(
                        width: 21,
                        height: 21,
                        decoration: const BoxDecoration(color: Color(0xD9FFFFFF), shape: BoxShape.circle),
                        child: const Icon(BotSeatIcons.pin, size: 12, color: Color(0xFF111111)),
                      ),
                    ),
                ],
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(10, 7, 10, 8),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Text(
                    title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.body
                        .copyWith(fontSize: 13, fontWeight: uiWeight(FontWeight.w600), letterSpacing: -0.15),
                  ),
                  const SizedBox(height: 1.5),
                  Text(
                    entry.meta.resolve(s.locale),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.caption.copyWith(fontSize: 11),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _previewSurface(BuildContext context, LibraryEntry entry, String title, String excerpt) {
    final theme = BotSeatTheme.of(context);
    switch (entry.kind) {
      case LibraryKind.pdf:
        return DecoratedBox(
          decoration: const BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: <Color>[Color(0xFFF1F1F3), Color(0xFFE4E4E8)],
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(15, 10, 15, 0),
            child: Container(
              padding: const EdgeInsets.all(8),
              decoration: BoxDecoration(
                color: const Color(0xFFFFFFFF),
                borderRadius: BorderRadius.circular(5),
                boxShadow: const <BoxShadow>[BoxShadow(color: Color(0x1C000000), blurRadius: 6, offset: Offset(0, 2))],
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  FractionallySizedBox(
                    widthFactor: 0.6,
                    child: Container(
                        height: 5,
                        decoration:
                            BoxDecoration(color: const Color(0xFF1C1C1C), borderRadius: BorderRadius.circular(2))),
                  ),
                  const SizedBox(height: 4),
                  Container(
                      height: 2.5,
                      decoration:
                          BoxDecoration(color: const Color(0xFFE2E2E2), borderRadius: BorderRadius.circular(2))),
                  const SizedBox(height: 3.5),
                  FractionallySizedBox(
                    widthFactor: 0.85,
                    child: Container(
                        height: 2.5,
                        decoration:
                            BoxDecoration(color: const Color(0xFFE2E2E2), borderRadius: BorderRadius.circular(2))),
                  ),
                  const SizedBox(height: 6),
                  Expanded(
                    child: Row(
                      crossAxisAlignment: CrossAxisAlignment.end,
                      children: <Widget>[
                        Expanded(
                            child: FractionallySizedBox(
                                heightFactor: 0.45,
                                child: Container(
                                    decoration: BoxDecoration(
                                        color: const Color(0xFF111111), borderRadius: BorderRadius.circular(2))))),
                        const SizedBox(width: 3),
                        Expanded(
                            child: FractionallySizedBox(
                                heightFactor: 0.72,
                                child: Container(
                                    decoration: BoxDecoration(
                                        color: const Color(0xFFBBBBBB), borderRadius: BorderRadius.circular(2))))),
                        const SizedBox(width: 3),
                        Expanded(
                            child: FractionallySizedBox(
                                heightFactor: 1.0,
                                child: Container(
                                    decoration: BoxDecoration(
                                        color: const Color(0xFFD6D6D6), borderRadius: BorderRadius.circular(2))))),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
        );
      case LibraryKind.xlsx:
        if (excerpt.isNotEmpty) {
          return ColoredBox(
            color: const Color(0xFFFFFFFF),
            child: Padding(
              padding: const EdgeInsets.fromLTRB(10, 28, 10, 8),
              child: Text(
                excerpt,
                maxLines: 4,
                overflow: TextOverflow.clip,
                style: theme.typography.mono.copyWith(fontSize: 9, color: const Color(0xFF333333)),
              ),
            ),
          );
        }
        return ColoredBox(
          color: const Color(0xFFFFFFFF),
          child: Padding(
            padding: const EdgeInsets.all(10),
            child: Column(
              children: <Widget>[
                for (var r = 0; r < 4; r++)
                  Expanded(
                    child: Row(
                      children: <Widget>[
                        for (var c = 0; c < 4; c++)
                          Expanded(
                            child: Container(
                              margin: const EdgeInsets.all(1),
                              color: r == 0 ? const Color(0xD91F8A4C) : const Color(0xFFF0F0F0),
                            ),
                          ),
                      ],
                    ),
                  ),
              ],
            ),
          ),
        );
      case LibraryKind.note:
        return DecoratedBox(
          decoration: const BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topCenter,
              end: Alignment.bottomCenter,
              colors: <Color>[Color(0xFFF7F1E3), Color(0xFFEFE4CC)],
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 28, 10, 8),
            child: Text(
              excerpt.isEmpty ? title : excerpt,
              maxLines: 3,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(fontSize: 10, color: const Color(0xFF5B4A2A), height: 1.4),
            ),
          ),
        );
      case LibraryKind.image:
        return const DecoratedBox(
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: _LibraryPalette.imageGradient,
            ),
          ),
        );
      case LibraryKind.video:
        return const DecoratedBox(
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: _LibraryPalette.videoGradient,
            ),
          ),
          child: Center(child: Icon(BotSeatIcons.play, size: 22, color: Color(0xD9FFFFFF))),
        );
      case LibraryKind.docx:
      case LibraryKind.pptx:
        return DecoratedBox(
          decoration: const BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: <Color>[Color(0xFFEEF4FF), Color(0xFFDCE8FF)],
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 28, 10, 8),
            child: Text(
              excerpt.isEmpty ? title : excerpt,
              maxLines: 3,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(fontSize: 9.5, color: const Color(0xFF1F3D7A), height: 1.4),
            ),
          ),
        );
      case LibraryKind.json:
        return DecoratedBox(
          decoration: const BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: <Color>[Color(0xFFF3EFFA), Color(0xFFE3DAF5)],
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 28, 10, 8),
            child: Text(
              excerpt.isEmpty ? '{ }' : excerpt,
              maxLines: 3,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.mono.copyWith(fontSize: 9.5, color: const Color(0xFF463473), height: 1.4),
            ),
          ),
        );
    }
  }
}
