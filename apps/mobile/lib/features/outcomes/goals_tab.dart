import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'goal_model.dart';
import 'outcome_sub_screens.dart';
import 'outcomes_store.dart';
import 'outcomes_workspace_screen.dart';
import 'widgets/workspace_kit.dart';

enum GoalsSegment { overview, all, needsMe, notes }

enum _RecordsScope { all, goals, accepted, inProgress }

enum _RecordCategory { all, goals, scheduledOnce, todo, exploreIdea, note }

extension _RecordCategoryX on _RecordCategory {
  LocalizedText get label => switch (this) {
        _RecordCategory.all => const LocalizedText('全部', 'All'),
        _RecordCategory.goals => const LocalizedText('目标', 'Goals'),
        _RecordCategory.scheduledOnce => const LocalizedText('定时任务', 'Scheduled'),
        _RecordCategory.todo => const LocalizedText('待办', 'To-dos'),
        _RecordCategory.exploreIdea => const LocalizedText('想法', 'Ideas'),
        _RecordCategory.note => const LocalizedText('笔记', 'Notes'),
      };

  bool matches(String kind) => switch (this) {
        _RecordCategory.all => true,
        _RecordCategory.goals => kind == 'standard' || kind == 'tracked',
        _RecordCategory.scheduledOnce => kind == 'scheduled_once',
        _RecordCategory.todo => kind == 'todo',
        _RecordCategory.exploreIdea => kind == 'explore_idea',
        _RecordCategory.note => kind == 'note',
      };
}

/// Goals tab: overview / all records / needs-me.
class GoalsTab extends StatefulWidget {
  const GoalsTab({
    super.key,
    required this.bottomBar,
    required this.onOpenTab,
    this.onAdd,
    this.initialSegment = GoalsSegment.overview,
  });

  final Widget bottomBar;
  final ValueChanged<OutcomesTab> onOpenTab;
  final VoidCallback? onAdd;
  final GoalsSegment initialSegment;

  @override
  State<GoalsTab> createState() => _GoalsTabState();
}

class _GoalsTabState extends State<GoalsTab> with NoticeState<GoalsTab> {
  late GoalsSegment _segment = widget.initialSegment;
  bool _searching = false;
  String _query = '';
  OutcomePhase? _phaseFilter;
  _RecordCategory _categoryFilter = _RecordCategory.all;
  _RecordsScope _recordsScope = _RecordsScope.all;
  String? _botFilter;
  bool _pluginWorkExpanded = false;
  bool _recentExpanded = false;
  bool _showHistory = false;
  bool _syncedOnMount = false;
  final Set<String> _historyOpen = <String>{};

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_syncedOnMount) {
      _syncedOnMount = true;
      final app = AppScope.read(context);
      if (app.isLive) {
        final live = LiveBackendService.maybeOf(app);
        if (live != null) {
          unawaited(live.refreshOutcomes());
        }
      }
    }
  }

  void _push(Widget screen) => Navigator.of(context).push(SpatialDepthPageRoute<void>(builder: (_) => screen));

  void _openRecordsScope(_RecordsScope scope) {
    setState(() {
      _segment = GoalsSegment.all;
      _categoryFilter = _RecordCategory.all;
      _recordsScope = scope;
    });
  }

  void _openNeedsMe(OutcomesStore store, NeedsMeItem item) {
    final s = S.of(context);
    switch (item.kind) {
      case NeedsMeKind.approval:
      case NeedsMeKind.acceptance:
        final o = store.outcomeForNeedsMe(item.id);
        if (o != null) {
          _push(OutcomeDetailScreen(outcomeId: o.id));
          return;
        }
      case NeedsMeKind.decision:
        final d = store.decisionForNeedsMe(item.id);
        if (d != null) {
          _push(DecisionDetailScreen(decisionId: d.id));
          return;
        }
      case NeedsMeKind.todo:
        if (item.id.startsWith('inbox-ha-')) {
          final wid = item.id.substring('inbox-ha-'.length);
          if (store.humanActionById(wid) != null) {
            _push(HumanActionScreen(humanActionId: wid));
            return;
          }
        }
        break;
    }
    showNotice(s.tr('该事项正在同步，请稍后再试', 'This item is still syncing — try again shortly'), error: true);
  }

  Future<void> _postpone(OutcomesStore store, TodoEntry todo, PostponeOption option) async {
    final s = S.of(context);
    final app = AppScope.of(context);
    final live = LiveBackendService.maybeOf(app);
    final before = todo.due;
    final after = store.postponeTodo(todo.id, option);
    if (after == before) {
      showNotice(s.tr('原期限更晚，已保持不变', 'The current due date is later — kept unchanged'));
      return;
    }
    if (app.isLive && live != null) {
      try {
        await live.outcomes.postponeTodo(store, todo, after);
        if (mounted) {
          showNotice(s.tr('已延期到 ${_dueLabel(after, store.now, s)}', 'Postponed to ${_dueLabel(after, store.now, s)}'));
        }
      } catch (err) {
        // Roll back optimistic due-date change when the server rejects the write.
        store.setTodoDue(todo.id, before);
        if (mounted) showNotice(FfiSignInDelegate.formatMobileError(err), error: true);
      }
      return;
    }
    showNotice(s.tr('已延期到 ${_dueLabel(after, store.now, s)}', 'Postponed to ${_dueLabel(after, store.now, s)}'));
  }

  Future<void> _todoMore(OutcomesStore store, TodoEntry todo) async {
    final s = S.of(context);
    final app = AppScope.of(context);
    final live = LiveBackendService.maybeOf(app);
    final choice = await showOptionSheet<String>(
      context,
      title: s.text(todo.title),
      options: <SheetOption<String>>[
        SheetOption<String>(
            value: 'convert',
            label: s.tr('转为目标', 'Convert to goal'),
            icon: BotSeatIcons.target,
            subtitle: s.tr('由机器人规划并执行', 'Let a bot plan and run it')),
        SheetOption<String>(value: 'done', label: s.tr('标记完成', 'Mark done'), icon: BotSeatIcons.checkCircle),
      ],
    );
    if (!mounted || choice == null) return;
    if (choice == 'convert') {
      if (app.isLive && live != null) {
        try {
          await live.outcomes.convertTodo(store, todo);
          if (mounted) showNotice(s.tr('已转为目标「${s.text(todo.title)}」', 'Converted to goal "${s.text(todo.title)}"'));
        } catch (err) {
          if (mounted) showNotice(FfiSignInDelegate.formatMobileError(err), error: true);
        }
        return;
      }
      final record = store.convertTodo(todo.id);
      showNotice(s.tr('已转为目标「${s.text(record.title)}」', 'Converted to goal "${s.text(record.title)}"'));
    } else {
      if (app.isLive && live != null) {
        try {
          await live.outcomes.completeTodo(store, todo);
          if (mounted) showNotice(s.tr('已完成', 'Done'));
        } catch (err) {
          if (mounted) showNotice(FfiSignInDelegate.formatMobileError(err), error: true);
        }
        return;
      }
      store.completeTodo(todo.id);
      if (mounted) showNotice(s.tr('已完成', 'Done'));
    }
  }

  Future<void> _completeLiveTodo(AppController app, OutcomeRecord item) async {
    final s = S.of(context);
    final live = LiveBackendService.maybeOf(app);
    if (live == null) return;
    try {
      await live.completeOutcomeTodo(item.id);
      showNotice(s.tr('已完成「${s.text(item.title)}」', 'Completed "${s.text(item.title)}"'));
    } catch (err) {
      showNotice(err.toString(), error: true);
    }
  }

  Future<void> _acknowledgeLivePluginWork(AppController app, OutcomesStore store, PluginWorkItem w) async {
    final s = S.of(context);
    final live = LiveBackendService.maybeOf(app);
    if (live != null && app.isLive) {
      try {
        await live.acknowledgePluginWork(w.id, w.revision);
        showNotice(s.tr('已确认 ${s.text(w.plugin)} r${w.revision}', 'Acknowledged ${s.text(w.plugin)} r${w.revision}'));
      } catch (err) {
        showNotice(err.toString(), error: true);
      }
      return;
    }
    store.acknowledgePluginWork(w.id);
    showNotice(s.tr('已确认 ${s.text(w.plugin)} r${w.revision}', 'Acknowledged ${s.text(w.plugin)} r${w.revision}'));
  }

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) => _build(context, app, store),
    );
  }

  Widget _build(BuildContext context, AppController app, OutcomesStore store) {
    final s = S.of(context);
    final desktopMode = app.isLive || store.hasLiveOutcomes;
    final grouped = desktopMode ? groupOutcomesLikeDesktop(store.outcomes, store.now) : null;
    final pluginAttention =
        desktopMode ? store.pluginWork.where((w) => w.needsAttention).toList(growable: false) : const <PluginWorkItem>[];
    final needsCount =
        desktopMode ? (grouped!.needsMe.length + pluginAttention.length) : (app.needsMe.length + store.todos.length);

    final liveSyncError = app.isLive
        ? (store.syncError ?? LiveBackendService.maybeOf(app)?.outcomes.lastSyncError)
        : null;
    final children = <Widget>[
      if (liveSyncError != null && liveSyncError.isNotEmpty)
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 0, 16, 6),
          child: ShellNotice(tone: NoticeTone.danger, message: liveSyncError),
        ),
      if (_searching)
        Padding(
          padding: const EdgeInsets.only(bottom: 4),
          child: SearchPillField(
            key: const ValueKey<String>('goals-search'),
            placeholder: s.tr('搜索目标、待办与决策', 'Search goals, to-dos and decisions'),
            autofocus: true,
            onChanged: (v) => setState(() => _query = v),
          ),
        ),
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
        child: GlassSegmentedControl<GoalsSegment>(
          key: const ValueKey<String>('goals-segments'),
          segments: <GlassSegment<GoalsSegment>>[
            GlassSegment<GoalsSegment>(value: GoalsSegment.overview, label: s.tr('总览', 'Overview')),
            GlassSegment<GoalsSegment>(value: GoalsSegment.all, label: s.tr('全部记录', 'All records')),
            GlassSegment<GoalsSegment>(value: GoalsSegment.needsMe, label: s.tr('待我处理', 'Needs me'), count: needsCount),
            GlassSegment<GoalsSegment>(value: GoalsSegment.notes, label: s.tr('笔记', 'Notes')),
          ],
          selected: _segment,
          onChanged: (v) => setState(() => _segment = v),
        ),
      ),
      noticeSlot(),
      if (app.isEnterprise) _enterprisePill(app, store),
    ];

    if (desktopMode) {
      switch (_segment) {
        case GoalsSegment.overview:
          children.addAll(_desktopOverview(app, store, grouped!, pluginAttention));
        case GoalsSegment.all:
          children.addAll(_desktopAllRecords(app, store, grouped!));
        case GoalsSegment.needsMe:
          children.addAll(_desktopNeedsMeSection(app, store, grouped!.needsMe, pluginAttention, header: false));
        case GoalsSegment.notes:
          children.addAll(_notesSection(app, store, desktopMode: true));
      }
    } else {
      switch (_segment) {
        case GoalsSegment.overview:
          children.addAll(_previewOverview(app, store));
        case GoalsSegment.all:
          children.addAll(_previewAllRecords(app, store));
        case GoalsSegment.needsMe:
          children.addAll(_previewNeedsMeSection(app, store, header: false));
        case GoalsSegment.notes:
          children.addAll(_notesSection(app, store, desktopMode: false));
      }
    }

    return FeatureScaffold(
      wrapBudget: false,
      scrollKey: const ValueKey<String>('goals-scroll'),
      bottomBar: widget.bottomBar,
      bottomBarHeight: BotSeatMetrics.tabCapsuleHeight,
      leading: const GlassBackButton(),
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('goals-search-button'),
          icon: _searching ? BotSeatIcons.close : BotSeatIcons.search,
          semanticLabel: s.search,
          onPressed: () => setState(() {
            _searching = !_searching;
            _query = '';
            if (_searching) _segment = GoalsSegment.all;
          }),
        ),
        if (widget.onAdd != null)
          GlassIconCapsuleButton(
            key: const ValueKey<String>('outcomes-intake-button'),
            icon: BotSeatIcons.plus,
            semanticLabel: s.tr('智能收集', 'Smart capture'),
            haptic: HapticEffect.mediumImpact,
            onPressed: widget.onAdd,
          ),
      ],
      children: children,
    );
  }

  // ---------------------------------------------------------------------------
  // Desktop-aligned live mode (matches GoalDashboard.tsx & AllRecords.tsx)
  // ---------------------------------------------------------------------------

  List<Widget> _desktopOverview(
    AppController app,
    OutcomesStore store,
    GroupedOutcomes grouped,
    List<PluginWorkItem> pluginAttention,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final pluginRunning = store.pluginWork.where((w) => w.isRunning).toList(growable: false);
    final pluginCompleted = store.pluginWork
        .where((w) => w.isCompleted && (_showHistory || !w.updatedAt.isBefore(shiftGoalDays(store.now, -7))))
        .toList(growable: false);
    final attentionCount = grouped.needsMe.length + pluginAttention.length;
    final workCount = grouped.inProgress.length + pluginRunning.length;
    final recentOutcomes = _showHistory ? grouped.done : grouped.recentDone;
    final recentTotal = recentOutcomes.length + pluginCompleted.length;

    return <Widget>[
      Padding(
        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 4, BotSeatMetrics.cardInset, 0),
        child: Row(
          children: <Widget>[
            Expanded(
              child: StatTile(
                key: const ValueKey<String>('stat-needs-me'),
                value: '$attentionCount',
                label: s.needsMe,
                hot: attentionCount > 0,
                onTap: () => setState(() => _segment = GoalsSegment.needsMe),
              ),
            ),
            const SizedBox(width: 7),
            Expanded(
              child: StatTile(
                key: const ValueKey<String>('stat-in-progress'),
                value: '$workCount',
                label: s.inProgress,
                onTap: () => _openRecordsScope(_RecordsScope.inProgress),
              ),
            ),
            const SizedBox(width: 7),
            Expanded(
              child: StatTile(
                key: const ValueKey<String>('stat-accepted'),
                value: '${grouped.acceptedGoalsCount}',
                label: s.tr('已验收', 'Accepted'),
                onTap: () => _openRecordsScope(_RecordsScope.accepted),
              ),
            ),
            const SizedBox(width: 7),
            Expanded(
              child: StatTile(
                key: const ValueKey<String>('stat-all-goals'),
                value: '${grouped.goals.length}',
                label: s.tr('全部目标', 'All goals'),
                onTap: () => _openRecordsScope(_RecordsScope.goals),
              ),
            ),
          ],
        ),
      ),
      ..._desktopNeedsMeSection(app, store, grouped.needsMe, pluginAttention, header: true, limit: 5),
      FeatureSectionHeader(
        title: s.inProgress,
        count: '$workCount',
        more: workCount > 0 ? s.tr('全部 $workCount', 'All $workCount') : null,
        onMore: () => _openRecordsScope(_RecordsScope.inProgress),
      ),
      if (workCount == 0)
        EmptyStateCard(
          key: const ValueKey<String>('goals-in-progress-empty'),
          icon: BotSeatIcons.target,
          title: s.tr('当前没有进行中的目标', 'Nothing in progress'),
          message: s.tr('机器人推进中的目标会显示在这里', 'Active goals bots are working on will appear here'),
        )
      else
        FeatureCard(
          child: DividedColumn(
            children: <Widget>[
              for (final o in grouped.inProgress.take(5))
                _DesktopOutcomeRow(
                  record: o,
                  bot: o.botId.isEmpty ? null : app.botById(o.botId),
                  now: store.now,
                  showProgress: o.stepsTotal > 0,
                  onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                ),
              for (final w in pluginRunning.take((5 - grouped.inProgress.length).clamp(0, 5)))
                _PluginActivityRow(
                  item: w,
                  onAcknowledge: null,
                ),
            ],
          ),
        ),
      FeatureSectionHeader(
        title: s.tr('近期安排', 'Upcoming'),
        count: '${grouped.upcoming.length}',
        more: s.calendar,
        onMore: () => widget.onOpenTab(OutcomesTab.calendar),
      ),
      if (grouped.upcoming.isEmpty)
        EmptyStateCard(
          key: const ValueKey<String>('goals-upcoming-empty'),
          icon: BotSeatIcons.calendar,
          title: s.tr('暂无近期安排', 'Nothing upcoming'),
        )
      else
        FeatureCard(
          child: DividedColumn(
            children: <Widget>[
              for (final o in grouped.upcoming.take(5))
                _DesktopOutcomeRow(
                  record: o,
                  bot: o.botId.isEmpty ? null : app.botById(o.botId),
                  now: store.now,
                  upcoming: true,
                  onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                ),
            ],
          ),
        ),
      Padding(
        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX + 2, 14, BotSeatMetrics.pagePaddingX, 6),
        child: Row(
          children: <Widget>[
            Text(
              s.tr('最近完成', 'Recently completed'),
              style: theme.typography.sectionHeader.copyWith(color: p.text, fontSize: 13),
            ),
            const SizedBox(width: 6),
            Text('$recentTotal', style: theme.typography.caption.copyWith(color: p.faint, fontWeight: FontWeight.w500)),
            const Spacer(),
            InlinePill(
              key: const ValueKey<String>('goals-recent-history'),
              label: s.tr('全部历史', 'All history'),
              outlined: !_showHistory,
              primary: _showHistory,
              onTap: () => setState(() {
                _showHistory = !_showHistory;
                _recentExpanded = true;
              }),
            ),
            const SizedBox(width: 6),
            InlinePill(
              key: const ValueKey<String>('goals-recent-toggle'),
              label: _recentExpanded ? s.tr('收起', 'Collapse') : s.tr('展开', 'Expand'),
              outlined: true,
              onTap: () => setState(() => _recentExpanded = !_recentExpanded),
            ),
          ],
        ),
      ),
      if (_recentExpanded)
        if (recentTotal == 0)
          EmptyStateCard(
            icon: BotSeatIcons.checkCircle,
            title: s.tr('近期暂无已完成记录', 'Nothing completed recently'),
          )
        else
          FeatureCard(
            child: DividedColumn(
              children: <Widget>[
                for (final o in recentOutcomes)
                  _DesktopOutcomeRow(
                    record: o,
                    bot: o.botId.isEmpty ? null : app.botById(o.botId),
                    now: store.now,
                    recordView: true,
                    onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                  ),
                for (final w in pluginCompleted)
                  _PluginActivityRow(
                    item: w,
                    onAcknowledge: null,
                  ),
              ],
            ),
          ),
    ];
  }

  List<Widget> _desktopNeedsMeSection(
    AppController app,
    OutcomesStore store,
    List<OutcomeRecord> items,
    List<PluginWorkItem> pluginAttention, {
    required bool header,
    int? limit,
  }) {
    final s = S.of(context);
    final filteredItems = items.where((o) => _matchesOutcome(o, s)).toList(growable: false);
    final filteredPlugins = pluginAttention
        .where((w) => _matches('${s.text(w.plugin)} ${s.text(w.title)} ${w.detail ?? ''}'))
        .toList(growable: false);
    final total = filteredItems.length + filteredPlugins.length;
    if (total == 0) {
      return <Widget>[
        if (header) FeatureSectionHeader(title: s.needsMe, count: '0'),
        EmptyStateCard(
          key: const ValueKey<String>('goals-needs-me-empty'),
          icon: BotSeatIcons.checkCircle,
          title: s.tr('全部处理完了', 'All caught up'),
          message: s.tr('需要你处理的事项会出现在这里', 'Items that need you will show up here'),
        ),
      ];
    }

    final shownItems = limit == null ? filteredItems : filteredItems.take(limit).toList(growable: false);
    final pluginLimit = limit == null ? filteredPlugins.length : (limit - shownItems.length).clamp(0, filteredPlugins.length);
    final shownPlugins = filteredPlugins.take(pluginLimit).toList(growable: false);

    return <Widget>[
      if (header)
        FeatureSectionHeader(
          title: s.needsMe,
          count: '$total',
          more: limit != null && total > limit ? s.tr('全部 $total', 'All $total') : null,
          onMore: () => setState(() => _segment = GoalsSegment.needsMe),
        )
      else
        const SizedBox(height: 6),
      FeatureCard(
        child: DividedColumn(
          children: <Widget>[
            for (final o in shownItems)
              _DesktopOutcomeRow(
                record: o,
                bot: o.botId.isEmpty ? null : app.botById(o.botId),
                now: store.now,
                onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                onCompleteTodo: o.kind == 'todo' && (o.rawStatus == 'open' || o.rawStatus == 'waiting')
                    ? () => _completeLiveTodo(app, o)
                    : null,
              ),
            for (final w in shownPlugins)
              _PluginActivityRow(
                item: w,
                onAcknowledge: () => _acknowledgeLivePluginWork(app, store, w),
              ),
          ],
        ),
      ),
    ];
  }

  List<Widget> _desktopAllRecords(AppController app, OutcomesStore store, GroupedOutcomes grouped) {
    final s = S.of(context);
    final List<OutcomeRecord> base;
    switch (_recordsScope) {
      case _RecordsScope.all:
        base = store.outcomes;
      case _RecordsScope.inProgress:
        base = grouped.inProgress;
      case _RecordsScope.goals:
        base = grouped.goals;
      case _RecordsScope.accepted:
        base = grouped.goals.where((o) => o.rawStatus == 'accepted').toList(growable: false);
    }

    final records = base.where((o) {
      if (!_categoryFilter.matches(o.kind)) return false;
      if (_botFilter != null && o.botId != _botFilter) return false;
      return _matchesOutcome(o, s);
    }).toList(growable: false);

    final botName = _botFilter == null
        ? s.tr('全部机器人', 'All bots')
        : s.text(app.botById(_botFilter!)?.name ?? const LocalizedText.same('?'));

    String? scopeLabel;
    switch (_recordsScope) {
      case _RecordsScope.all:
        scopeLabel = null;
      case _RecordsScope.inProgress:
        scopeLabel = s.inProgress;
      case _RecordsScope.goals:
        scopeLabel = s.tr('全部目标', 'All goals');
      case _RecordsScope.accepted:
        scopeLabel = s.tr('已验收', 'Accepted');
    }

    return <Widget>[
      ChipRow(
        children: <Widget>[
          ChipPill(
            key: const ValueKey<String>('records-bot-filter'),
            label: botName,
            icon: BotSeatIcons.chevronDown,
            outlined: true,
            selected: _botFilter != null,
            onTap: () async {
              final choice = await showOptionSheet<String>(
                context,
                title: s.tr('按机器人筛选', 'Filter by bot'),
                options: <SheetOption<String>>[
                  SheetOption<String>(value: '', label: s.tr('全部机器人', 'All bots'), selected: _botFilter == null),
                  for (final b in app.bots)
                    SheetOption<String>(value: b.id, label: s.text(b.name), selected: _botFilter == b.id),
                ],
              );
              if (choice != null && mounted) setState(() => _botFilter = choice.isEmpty ? null : choice);
            },
          ),
          if (scopeLabel != null)
            ChipPill(
              key: const ValueKey<String>('records-scope-chip'),
              label: '$scopeLabel ×',
              selected: true,
              onTap: () => setState(() => _recordsScope = _RecordsScope.all),
            ),
          for (final cat in _RecordCategory.values)
            ChipPill(
              key: ValueKey<String>('records-cat-${cat.name}'),
              label: s.text(cat.label),
              selected: _categoryFilter == cat && _recordsScope == _RecordsScope.all,
              onTap: () => setState(() {
                _recordsScope = _RecordsScope.all;
                _categoryFilter = cat;
              }),
            ),
        ],
      ),
      const SizedBox(height: 4),
      if (records.isEmpty)
        EmptyStateCard(icon: BotSeatIcons.filter, title: s.tr('没有匹配的记录', 'No matching records'))
      else
        FeatureCard(
          child: DividedColumn(
            children: <Widget>[
              for (final o in records)
                _DesktopRecordRow(
                  record: o,
                  bot: o.botId.isEmpty ? null : app.botById(o.botId),
                  now: store.now,
                  onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                ),
            ],
          ),
        ),
    ];
  }

  /// Records of kind `note` (quick captures), with the same bot filter and
  /// search as All records but without the category / scope chips.
  List<Widget> _notesSection(AppController app, OutcomesStore store, {required bool desktopMode}) {
    final s = S.of(context);
    final records = store.outcomes.where((o) {
      if (o.kind != 'note') return false;
      if (_botFilter != null && o.botId != _botFilter) return false;
      return desktopMode ? _matchesOutcome(o, s) : _matches(s.text(o.title));
    }).toList(growable: false);
    final botName = _botFilter == null
        ? s.tr('全部机器人', 'All bots')
        : s.text(app.botById(_botFilter!)?.name ?? const LocalizedText.same('?'));
    return <Widget>[
      ChipRow(
        children: <Widget>[
          ChipPill(
            key: const ValueKey<String>('notes-bot-filter'),
            label: botName,
            icon: BotSeatIcons.chevronDown,
            outlined: true,
            selected: _botFilter != null,
            onTap: () async {
              final choice = await showOptionSheet<String>(
                context,
                title: s.tr('按机器人筛选', 'Filter by bot'),
                options: <SheetOption<String>>[
                  SheetOption<String>(value: '', label: s.tr('全部机器人', 'All bots'), selected: _botFilter == null),
                  for (final b in app.bots)
                    SheetOption<String>(value: b.id, label: s.text(b.name), selected: _botFilter == b.id),
                ],
              );
              if (choice != null && mounted) setState(() => _botFilter = choice.isEmpty ? null : choice);
            },
          ),
        ],
      ),
      const SizedBox(height: 4),
      if (records.isEmpty)
        EmptyStateCard(
          key: const ValueKey<String>('notes-empty'),
          icon: BotSeatIcons.filter,
          title: s.tr('暂无笔记', 'No notes yet'),
        )
      else
        FeatureCard(
          key: const ValueKey<String>('notes-list'),
          child: DividedColumn(
            children: <Widget>[
              for (final o in records)
                if (desktopMode)
                  _DesktopRecordRow(
                    record: o,
                    bot: o.botId.isEmpty ? null : app.botById(o.botId),
                    now: store.now,
                    onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                  )
                else
                  _RecordRow(
                    record: o,
                    bot: app.botById(o.botId),
                    onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                  ),
            ],
          ),
        ),
    ];
  }

  bool _matchesOutcome(OutcomeRecord o, S s) {
    final q = _query.trim().toLowerCase();
    if (q.isEmpty) return true;
    final haystack = <String>[
      s.text(o.title),
      o.summary ?? '',
      ...o.tags,
    ].join(' ').toLowerCase();
    return haystack.contains(q);
  }

  // ---------------------------------------------------------------------------
  // Preview mode (preserves design preview / existing widget test flows)
  // ---------------------------------------------------------------------------

  List<Widget> _previewOverview(AppController app, OutcomesStore store) {
    final s = S.of(context);
    final stats = app.outcomeStats;
    final needs = app.needsMe.length + store.todos.length;
    return <Widget>[
      Padding(
        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 4, BotSeatMetrics.cardInset, 0),
        child: Row(
          children: <Widget>[
            Expanded(
                child: StatTile(
                    key: const ValueKey<String>('stat-needs-me'),
                    value: '$needs',
                    label: s.needsMe,
                    hot: true,
                    onTap: () => setState(() => _segment = GoalsSegment.needsMe))),
            const SizedBox(width: 7),
            Expanded(
                child: StatTile(
                    value: '${stats.inProgress}',
                    label: s.inProgress,
                    onTap: () => setState(() => _segment = GoalsSegment.all))),
            const SizedBox(width: 7),
            Expanded(child: StatTile(value: '${stats.dueThisWeek}', label: s.tr('本周到期', 'Due this week'))),
            const SizedBox(width: 7),
            Expanded(child: StatTile(value: '${stats.doneThisWeek}', label: s.tr('本周完成', 'Done this week'))),
          ],
        ),
      ),
      ..._previewNeedsMeSection(app, store, header: true),
      FeatureSectionHeader(
        title: s.inProgress,
        more: s.tr('全部 ${stats.inProgress}', 'All ${stats.inProgress}'),
        onMore: () => setState(() => _segment = GoalsSegment.all),
      ),
      FeatureCard(
        child: DividedColumn(
          children: <Widget>[
            for (final o in app.outcomes)
              _ActiveOutcomeRow(summary: o, onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id))),
          ],
        ),
      ),
      if (store.pluginWork.isNotEmpty) _pluginWorkCard(app, store),
      ..._upcomingRoutines(app),
    ];
  }

  List<Widget> _previewNeedsMeSection(AppController app, OutcomesStore store, {required bool header}) {
    final s = S.of(context);
    final items = app.needsMe.where((n) => _matches(s.text(n.title))).toList();
    final todos = store.todos.where((t) => _matches(s.text(t.title))).toList();
    if (items.isEmpty && todos.isEmpty) {
      return <Widget>[
        if (header) FeatureSectionHeader(title: s.needsMe),
        EmptyStateCard(
            icon: BotSeatIcons.checkCircle,
            title: s.tr('全部处理完了', 'All caught up'),
            message: s.tr('需要你处理的事项会出现在这里', 'Items that need you will show up here')),
      ];
    }
    return <Widget>[
      if (header) FeatureSectionHeader(title: s.needsMe) else const SizedBox(height: 6),
      FeatureCard(
        child: DividedColumn(
          children: <Widget>[
            for (final n in items)
              _NeedsMeRow(
                  item: n, bot: n.botId == null ? null : app.botById(n.botId!), onAction: () => _openNeedsMe(store, n)),
            for (final t in todos)
              _TodoRow(
                todo: t,
                dueLabel: _dueLabel(t.due, store.now, s),
                dueSoon: !t.due.isAfter(DateTime(store.now.year, store.now.month, store.now.day, 23, 59)),
                onComplete: () async {
                  final live = LiveBackendService.maybeOf(app);
                  if (app.isLive && live != null) {
                    try {
                      await live.outcomes.completeTodo(store, t);
                      if (mounted) {
                        showNotice(s.tr('已完成「${s.text(t.title)}」', 'Completed "${s.text(t.title)}"'));
                      }
                    } catch (err) {
                      if (mounted) showNotice(FfiSignInDelegate.formatMobileError(err), error: true);
                    }
                  } else {
                    store.completeTodo(t.id);
                    showNotice(s.tr('已完成「${s.text(t.title)}」', 'Completed "${s.text(t.title)}"'));
                  }
                },
                onPostpone: (o) => unawaited(_postpone(store, t, o)),
                onMore: () => _todoMore(store, t),
              ),
          ],
        ),
      ),
    ];
  }

  bool _matches(String text) => _query.trim().isEmpty || text.toLowerCase().contains(_query.trim().toLowerCase());

  List<Widget> _previewAllRecords(AppController app, OutcomesStore store) {
    final s = S.of(context);
    final records = store.outcomes.where((o) {
      if (_phaseFilter != null && o.phase != _phaseFilter) return false;
      if (_botFilter != null && o.botId != _botFilter) return false;
      return _matches(s.text(o.title));
    }).toList();
    final botName = _botFilter == null
        ? s.tr('全部机器人', 'All bots')
        : s.text(app.botById(_botFilter!)?.name ?? const LocalizedText.same('?'));
    return <Widget>[
      ChipRow(
        children: <Widget>[
          ChipPill(
            key: const ValueKey<String>('records-bot-filter'),
            label: botName,
            icon: BotSeatIcons.chevronDown,
            outlined: true,
            selected: _botFilter != null,
            onTap: () async {
              final choice = await showOptionSheet<String>(
                context,
                title: s.tr('按机器人筛选', 'Filter by bot'),
                options: <SheetOption<String>>[
                  SheetOption<String>(value: '', label: s.tr('全部机器人', 'All bots'), selected: _botFilter == null),
                  for (final b in app.bots)
                    SheetOption<String>(value: b.id, label: s.text(b.name), selected: _botFilter == b.id),
                ],
              );
              if (choice != null && mounted) setState(() => _botFilter = choice.isEmpty ? null : choice);
            },
          ),
          for (final phase in <OutcomePhase?>[
            null,
            OutcomePhase.running,
            OutcomePhase.awaitingApproval,
            OutcomePhase.awaitingAcceptance,
            OutcomePhase.planning,
            OutcomePhase.accepted
          ])
            ChipPill(
              label: phase == null ? s.all : s.text(phase.label),
              selected: _phaseFilter == phase,
              onTap: () => setState(() => _phaseFilter = phase),
            ),
        ],
      ),
      const SizedBox(height: 4),
      if (records.isEmpty)
        EmptyStateCard(icon: BotSeatIcons.filter, title: s.tr('没有匹配的记录', 'No matching records'))
      else
        FeatureCard(
          child: DividedColumn(
            children: <Widget>[
              for (final o in records)
                _RecordRow(
                  record: o,
                  bot: app.botById(o.botId),
                  onTap: () => _push(OutcomeDetailScreen(outcomeId: o.id)),
                ),
            ],
          ),
        ),
    ];
  }

  Widget _pluginWorkCard(AppController app, OutcomesStore store) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final pending = store.unacknowledgedPluginWork;
    return Padding(
      padding: const EdgeInsets.only(top: 14),
      child: FeatureCard(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            GestureDetector(
              key: const ValueKey<String>('plugin-work-toggle'),
              behavior: HitTestBehavior.opaque,
              onTap: () => setState(() => _pluginWorkExpanded = !_pluginWorkExpanded),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 11, 10, 11),
                child: Row(
                  children: <Widget>[
                    Icon(BotSeatIcons.puzzle, size: 18, color: p.muted),
                    const SizedBox(width: 9),
                    Expanded(
                        child: Text(s.tr('关联插件会话', 'Linked plugin work'),
                            style: theme.typography.rowTitle.copyWith(fontSize: 13.5))),
                    if (pending > 0) ...<Widget>[CountBadge(count: pending), const SizedBox(width: 6)],
                    Icon(_pluginWorkExpanded ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                        size: 16, color: p.muted),
                  ],
                ),
              ),
            ),
            if (_pluginWorkExpanded)
              for (final w in store.pluginWork) ...<Widget>[
                SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
                Padding(
                  padding: const EdgeInsets.fromLTRB(12, 9, 10, 9),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          StatusPill(label: s.text(w.plugin), tone: StatusTone.neutral),
                          const SizedBox(width: 6),
                          Expanded(
                              child: Text(s.text(w.title),
                                  style: theme.typography.body.copyWith(fontSize: 13.5, fontWeight: FontWeight.w500),
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis)),
                        ],
                      ),
                      const SizedBox(height: 4),
                      Row(
                        children: <Widget>[
                          Text('r${w.revision} · ${hhmm(w.updatedAt)}', style: theme.typography.caption),
                          const Spacer(),
                          InlinePill(
                            key: ValueKey<String>('plugin-history-${w.id}'),
                            label: _historyOpen.contains(w.id) ? s.tr('收起历史', 'Hide history') : s.tr('历史', 'History'),
                            outlined: true,
                            onTap: () => setState(
                                () => _historyOpen.contains(w.id) ? _historyOpen.remove(w.id) : _historyOpen.add(w.id)),
                          ),
                          const SizedBox(width: 6),
                          if (w.acknowledged)
                            StatusPill(
                                label: s.tr('已确认 r${w.revision}', 'Acknowledged r${w.revision}'),
                                tone: StatusTone.success)
                          else
                            InlinePill(
                              key: ValueKey<String>('plugin-ack-${w.id}'),
                              label: s.tr('确认处理 r${w.revision}', 'Acknowledge r${w.revision}'),
                              primary: true,
                              onTap: () => _acknowledgeLivePluginWork(app, store, w),
                            ),
                        ],
                      ),
                      if (_historyOpen.contains(w.id))
                        Padding(
                          padding: const EdgeInsets.only(top: 4),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              for (final h in w.history)
                                Padding(
                                  padding: const EdgeInsets.symmetric(vertical: 2),
                                  child: Text(s.text(h), style: theme.typography.caption),
                                ),
                            ],
                          ),
                        ),
                    ],
                  ),
                ),
              ],
          ],
        ),
      ),
    );
  }

  List<Widget> _upcomingRoutines(AppController app) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final routines = app.routines.where((r) => r.enabled && r.nextRun != null).take(3).toList();
    if (routines.isEmpty) return const <Widget>[];
    return <Widget>[
      FeatureSectionHeader(
          title: s.tr('近期安排', 'Coming up'),
          more: s.routines,
          onMore: () => Navigator.of(context).pushNamed(AppRoutes.routines)),
      FeatureCard(
        child: DividedColumn(
          children: <Widget>[
            for (final r in routines)
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
                child: Row(
                  children: <Widget>[
                    Icon(BotSeatIcons.clock, size: 18, color: theme.palette.muted),
                    const SizedBox(width: 9),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Text(s.text(r.title),
                              style: theme.typography.body.copyWith(fontSize: 13.5, fontWeight: FontWeight.w500)),
                          Text(
                            '${s.text(r.nextRun!)} · ${s.text(app.botById(r.botId)?.name ?? const LocalizedText.same(''))} · ${s.routines}',
                            style: theme.typography.caption,
                          ),
                        ],
                      ),
                    ),
                    StatusPill(label: s.tr('自动', 'Auto')),
                  ],
                ),
              ),
          ],
        ),
      ),
    ];
  }

  Widget _enterprisePill(AppController app, OutcomesStore store) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final pending = store.delegations.where((d) => d.status == DelegationStatus.pending).length;
    return Padding(
      padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 2, BotSeatMetrics.cardInset, 4),
      child: GestureDetector(
        key: const ValueKey<String>('enterprise-collab-entry'),
        behavior: HitTestBehavior.opaque,
        onTap: () => _push(const EnterpriseCollabScreen()),
        child: Container(
          height: 40,
          padding: const EdgeInsets.symmetric(horizontal: 12),
          decoration: BoxDecoration(color: theme.palette.surface, borderRadius: BorderRadius.circular(999)),
          child: Row(
            children: <Widget>[
              Icon(BotSeatIcons.network, size: 16, color: theme.palette.text),
              const SizedBox(width: 7),
              Expanded(
                child: Text(
                  s.tr('企业协作 · ${app.enterpriseName ?? ''}', 'Enterprise collaboration · ${app.enterpriseName ?? ''}'),
                  style: theme.typography.secondary
                      .copyWith(color: theme.palette.text, fontWeight: uiWeight(FontWeight.w600)),
                ),
              ),
              if (pending > 0) ...<Widget>[CountBadge(count: pending), const SizedBox(width: 4)],
              Icon(BotSeatIcons.chevronRight, size: 14, color: theme.palette.muted),
            ],
          ),
        ),
      ),
    );
  }
}

class _DesktopOutcomeRow extends StatelessWidget {
  const _DesktopOutcomeRow({
    required this.record,
    required this.bot,
    required this.now,
    required this.onTap,
    this.upcoming = false,
    this.recordView = false,
    this.showProgress = false,
    this.onCompleteTodo,
  });

  final OutcomeRecord record;
  final BotProfile? bot;
  final DateTime now;
  final VoidCallback onTap;
  final bool upcoming;
  final bool recordView;
  final bool showProgress;
  final VoidCallback? onCompleteTodo;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final statusLabel = outcomeStatusLabel(record, recordView: recordView, now: now, upcoming: upcoming);
    final tone = outcomeStatusTone(record, now: now);
    final date = recordView
        ? (record.acceptedAt ?? record.updatedAt ?? outcomeWhenDate(record))
        : (outcomeWhenDate(record) ?? record.updatedAt);
    final dateRaw = recordView ? null : outcomeWhenRaw(record);
    final dateLabel = formatOutcomeDateLabel(date, now, s, raw: dateRaw);
    final metaParts = <String>[
      if (bot != null) s.text(bot!.name),
      if (record.summary != null && record.summary!.trim().isNotEmpty && record.summary!.trim() != s.text(record.title))
        record.summary!.trim(),
    ];

    return GestureDetector(
      key: ValueKey<String>('outcome-row-${record.id}'),
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Row(
              children: <Widget>[
                if (bot != null) ...<Widget>[BotAvatar(spec: bot!.avatar, size: 28), const SizedBox(width: 9)],
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          StatusPill(label: s.text(statusLabel), tone: tone),
                          const SizedBox(width: 6),
                          Expanded(
                            child: Text(
                              s.text(record.title),
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                            ),
                          ),
                        ],
                      ),
                      if (metaParts.isNotEmpty) ...<Widget>[
                        const SizedBox(height: 2),
                        Text(
                          metaParts.join(' · '),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.caption,
                        ),
                      ],
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                if (onCompleteTodo != null)
                  InlinePill(
                    key: ValueKey<String>('complete-todo-${record.id}'),
                    label: s.tr('完成', 'Done'),
                    primary: true,
                    onTap: onCompleteTodo,
                  )
                else if (dateLabel != null)
                  Text(
                    dateLabel,
                    style: theme.typography.caption.copyWith(
                      color: isOutcomeLate(record, now) ? theme.palette.danger : theme.palette.muted,
                    ),
                  )
                else
                  Icon(BotSeatIcons.chevronRight, size: 15, color: theme.palette.faint),
              ],
            ),
            if (showProgress && record.stepsTotal > 0) ...<Widget>[
              const SizedBox(height: 7),
              StepSegmentsBar(done: record.stepsDone, total: record.stepsTotal),
            ],
          ],
        ),
      ),
    );
  }
}

class _DesktopRecordRow extends StatelessWidget {
  const _DesktopRecordRow({
    required this.record,
    required this.bot,
    required this.now,
    required this.onTap,
  });

  final OutcomeRecord record;
  final BotProfile? bot;
  final DateTime now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final kindLabel = s.text(outcomeKindLabel(record.kind));
    final date = record.kind == 'todo'
        ? record.due
        : (record.kind == 'scheduled_once' && record.scheduledAt != null ? record.scheduledAt : record.updatedAt);
    final dateLabel = formatOutcomeDateLabel(date, now, s, raw: record.kind == 'todo' ? record.dueAtRaw : null);
    final meta = <String>[
      kindLabel,
      if (bot != null) s.text(bot!.name),
      if ((record.kind == 'standard' || record.kind == 'tracked') && record.currentContractRevision > 0)
        'v${record.currentContractRevision}',
      if (dateLabel != null) dateLabel,
    ].join(' · ');

    return GestureDetector(
      key: ValueKey<String>('record-${record.id}'),
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        child: Row(
          children: <Widget>[
            if (bot != null) ...<Widget>[BotAvatar(spec: bot!.avatar, size: 28), const SizedBox(width: 9)],
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(
                    s.text(record.title),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                  ),
                  const SizedBox(height: 2),
                  Text(meta, maxLines: 1, overflow: TextOverflow.ellipsis, style: theme.typography.caption),
                ],
              ),
            ),
            const SizedBox(width: 8),
            StatusPill(
              label: s.text(outcomeStatusLabel(record, recordView: true, now: now)),
              tone: outcomeStatusTone(record, now: now),
            ),
            const SizedBox(width: 2),
            Icon(BotSeatIcons.chevronRight, size: 15, color: theme.palette.faint),
          ],
        ),
      ),
    );
  }
}

class _PluginActivityRow extends StatelessWidget {
  const _PluginActivityRow({required this.item, required this.onAcknowledge});

  final PluginWorkItem item;
  final VoidCallback? onAcknowledge;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final label = item.attention == 'permission'
        ? s.tr('待授权', 'Permission')
        : item.attention == 'question'
            ? s.tr('待回复', 'Question')
            : (item.attention == 'error' || item.state == 'failed')
                ? s.tr('异常', 'Failed')
                : item.state == 'completed'
                    ? s.tr('已完成', 'Done')
                    : s.inProgress;
    final tone = item.needsAttention
        ? StatusTone.pendingApproval
        : item.isRunning
            ? StatusTone.neutral
            : StatusTone.success;

    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      child: Row(
        children: <Widget>[
          Icon(BotSeatIcons.puzzle, size: 20, color: theme.palette.muted),
          const SizedBox(width: 9),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    StatusPill(label: label, tone: tone),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(
                        s.text(item.title),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 2),
                Text(
                  <String>[
                    s.text(item.plugin),
                    if (item.workspace != null && item.workspace!.isNotEmpty) item.workspace!,
                    if (item.detail != null && item.detail!.isNotEmpty) item.detail!,
                  ].join(' · '),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.caption,
                ),
              ],
            ),
          ),
          if (onAcknowledge != null) ...<Widget>[
            const SizedBox(width: 8),
            InlinePill(
              key: ValueKey<String>('plugin-ack-${item.id}'),
              label: s.tr('确认', 'Ack'),
              primary: true,
              onTap: onAcknowledge,
            ),
          ],
        ],
      ),
    );
  }
}

String _dueLabel(DateTime due, DateTime now, S s) {
  final today = DateTime(now.year, now.month, now.day);
  final dueDay = DateTime(due.year, due.month, due.day);
  final diff = dueDay.difference(today).inDays;
  final time = hhmm(due);
  if (diff == 0) return s.tr('截止 今天 $time', 'Due today $time');
  if (diff == 1) return s.tr('截止 明天 $time', 'Due tomorrow $time');
  return s.tr('截止 ${shortDate(due, AppLocale.zh)} $time', 'Due ${shortDate(due, AppLocale.en)} $time');
}

class _NeedsMeRow extends StatelessWidget {
  const _NeedsMeRow({required this.item, required this.bot, required this.onAction});

  final NeedsMeItem item;
  final BotProfile? bot;
  final VoidCallback onAction;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onAction,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
        child: Row(
          children: <Widget>[
            if (bot != null) BotAvatar(spec: bot!.avatar, size: 30) else const SizedBox(width: 30),
            const SizedBox(width: 9),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Row(
                    children: <Widget>[
                      StatusPill(label: s.text(item.kind.label), tone: item.kind.tone),
                      const SizedBox(width: 6),
                      Expanded(
                        child: Text(
                          s.text(item.title),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 2),
                  Text(s.text(item.meta),
                      style: theme.typography.caption, maxLines: 1, overflow: TextOverflow.ellipsis),
                ],
              ),
            ),
            const SizedBox(width: 8),
            InlinePill(
              key: ValueKey<String>('needs-action-${item.id}'),
              label: s.text(item.actionLabel ?? item.kind.label),
              primary: item.kind == NeedsMeKind.approval,
              onTap: onAction,
            ),
          ],
        ),
      ),
    );
  }
}

class _TodoRow extends StatelessWidget {
  const _TodoRow({
    required this.todo,
    required this.dueLabel,
    required this.dueSoon,
    required this.onComplete,
    required this.onPostpone,
    required this.onMore,
  });

  final TodoEntry todo;
  final String dueLabel;
  final bool dueSoon;
  final VoidCallback onComplete;
  final ValueChanged<PostponeOption> onPostpone;
  final VoidCallback onMore;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Semantics(
            button: true,
            label: s.tr('完成', 'Complete'),
            child: GestureDetector(
              key: ValueKey<String>('todo-check-${todo.id}'),
              behavior: HitTestBehavior.opaque,
              onTap: () {
                playHaptic(HapticEffect.success);
                onComplete();
              },
              child: SizedBox(
                width: 30,
                height: 30,
                child: Align(
                  alignment: const Alignment(0, -0.6),
                  child: Container(
                    width: 19,
                    height: 19,
                    decoration: BoxDecoration(shape: BoxShape.circle, border: Border.all(color: p.faint, width: 1.5)),
                  ),
                ),
              ),
            ),
          ),
          const SizedBox(width: 9),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    StatusPill(label: s.todo, tone: StatusTone.todo),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Text(s.text(todo.title),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
                    ),
                  ],
                ),
                const SizedBox(height: 2),
                Text(
                  dueLabel,
                  key: ValueKey<String>('todo-due-${todo.id}'),
                  style: theme.typography.caption.copyWith(color: dueSoon ? p.danger : p.muted),
                ),
                const SizedBox(height: 4),
                Wrap(
                  spacing: 5,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: <Widget>[
                    InlinePill(label: s.tr('延期', 'Snooze'), outlined: true),
                    for (final o in PostponeOption.values)
                      InlinePill(
                        key: ValueKey<String>('todo-postpone-${o.name}'),
                        label: s.text(o.label),
                        onTap: () => onPostpone(o),
                      ),
                    InlinePill(key: ValueKey<String>('todo-more-${todo.id}'), label: '…', onTap: onMore),
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _ActiveOutcomeRow extends StatelessWidget {
  const _ActiveOutcomeRow({required this.summary, required this.onTap});

  final OutcomeSummary summary;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final app = AppScope.of(context);
    final bot = summary.botId == null ? null : app.botById(summary.botId!);
    return GestureDetector(
      key: ValueKey<String>('active-outcome-${summary.id}'),
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Row(
              children: <Widget>[
                if (bot != null) ...<Widget>[BotAvatar(spec: bot.avatar, size: 26), const SizedBox(width: 8)],
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(s.text(summary.title),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
                      Text(s.text(summary.status),
                          maxLines: 1, overflow: TextOverflow.ellipsis, style: theme.typography.caption),
                    ],
                  ),
                ),
                Text(s.text(summary.due), style: theme.typography.caption),
              ],
            ),
            if (summary.stepsTotal > 0) ...<Widget>[
              const SizedBox(height: 7),
              StepSegmentsBar(done: summary.stepsDone, total: summary.stepsTotal),
            ],
          ],
        ),
      ),
    );
  }
}

class _RecordRow extends StatelessWidget {
  const _RecordRow({required this.record, required this.bot, required this.onTap});

  final OutcomeRecord record;
  final BotProfile? bot;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final parts = <String>[
      if (bot != null) s.text(bot!.name),
      if (record.stepsTotal > 0) '${record.stepsDone}/${record.stepsTotal}',
      if (record.due != null) shortDate(record.due!, s.locale),
    ];
    return GestureDetector(
      key: ValueKey<String>('record-${record.id}'),
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        child: Row(
          children: <Widget>[
            if (bot != null) ...<Widget>[BotAvatar(spec: bot!.avatar, size: 28), const SizedBox(width: 9)],
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(s.text(record.title),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
                  if (parts.isNotEmpty) ...<Widget>[
                    const SizedBox(height: 2),
                    Text(parts.join(' · '), style: theme.typography.caption),
                  ],
                ],
              ),
            ),
            StatusPill(label: s.text(record.phase.label), tone: record.phase.tone),
            const SizedBox(width: 2),
            Icon(BotSeatIcons.chevronRight, size: 15, color: theme.palette.faint),
          ],
        ),
      ),
    );
  }
}
