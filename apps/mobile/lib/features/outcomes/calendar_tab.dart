import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'outcome_sub_screens.dart';
import 'outcomes_store.dart';
import 'outcomes_workspace_screen.dart';
import 'widgets/workspace_kit.dart';

enum CalendarViewMode { day, week, month, agenda }

/// Calendar tab (mockup `09-calendar.html`).
class CalendarTab extends StatefulWidget {
  const CalendarTab({super.key, required this.bottomBar, required this.onOpenTab, this.onAdd, this.enabled = true});

  final Widget bottomBar;
  final ValueChanged<OutcomesTab> onOpenTab;
  final VoidCallback? onAdd;

  /// False when `GET calendar/capabilities` reports the feature off.
  final bool enabled;

  @override
  State<CalendarTab> createState() => _CalendarTabState();
}

class _CalendarTabState extends State<CalendarTab> with NoticeState<CalendarTab> {
  CalendarViewMode _mode = CalendarViewMode.month;
  DateTime? _selected;
  DateTime? _visibleMonth;
  String? _botFilter;
  CalendarEventKind? _kindFilter;
  bool _mineOnly = false;
  bool _overdueOnly = false;

  DateTime _today(OutcomesStore store) {
    final n = store.now;
    return DateTime(n.year, n.month, n.day);
  }

  List<CalendarEvent> _filtered(AppController app) {
    return app.events.where((e) {
      // Hide recurring bot routines by default unless explicitly chosen via type filter.
      if (_kindFilter == null && e.kind == CalendarEventKind.routine) return false;
      if (_botFilter != null && e.botId != _botFilter) return false;
      if (_kindFilter != null && e.kind != _kindFilter) return false;
      if (_mineOnly && e.botId != null) return false;
      if (_overdueOnly && !e.overdue) return false;
      return true;
    }).toList()
      ..sort((a, b) {
        final byDay = a.date.compareTo(b.date);
        if (byDay != 0) return byDay;
        return (a.timeLabel ?? '').compareTo(b.timeLabel ?? '');
      });
  }

  void _goToday(OutcomesStore store) {
    final t = _today(store);
    setState(() {
      _selected = t;
      _visibleMonth = DateTime(t.year, t.month);
    });
  }

  Future<void> _pickMonth(OutcomesStore store) async {
    final s = S.of(context);
    final base = _visibleMonth ?? DateTime(_today(store).year, _today(store).month);
    final choice = await showOptionSheet<int>(
      context,
      title: s.tr('选择月份', 'Choose month'),
      options: <SheetOption<int>>[
        for (var i = -3; i <= 3; i++)
          SheetOption<int>(
            value: i,
            label: _monthTitle(DateTime(base.year, base.month + i), s),
            selected: i == 0,
          ),
      ],
    );
    if (choice == null || !mounted) return;
    setState(() {
      _visibleMonth = DateTime(base.year, base.month + choice);
      _selected = DateTime(base.year, base.month + choice, 1);
    });
  }

  String _monthTitle(DateTime d, S s) => s.tr('${d.year} 年 ${d.month} 月', '${monthNameEn(d.month)} ${d.year}');

  String _kindLabel(CalendarEventKind kind, S s) {
    switch (kind) {
      case CalendarEventKind.goalDue:
        return s.tr('目标截止', 'Goal due');
      case CalendarEventKind.routine:
        return s.tr('定时任务', 'Routine');
      case CalendarEventKind.humanTask:
        return s.tr('人工任务', 'Human task');
      case CalendarEventKind.todo:
        return s.todo;
      case CalendarEventKind.external:
        return s.tr('外部日历', 'External');
    }
  }

  StatusTone _kindTone(CalendarEventKind kind) {
    switch (kind) {
      case CalendarEventKind.goalDue:
        return StatusTone.overdue;
      case CalendarEventKind.routine:
        return StatusTone.pendingApproval;
      case CalendarEventKind.humanTask:
        return StatusTone.pendingDecision;
      case CalendarEventKind.todo:
        return StatusTone.todo;
      case CalendarEventKind.external:
        return StatusTone.neutral;
    }
  }

  void _openEvent(OutcomesStore store, CalendarEvent e) {
    final s = S.of(context);
    final human = store.humanActionForEvent(e.id);
    if (human != null) {
      Navigator.of(context)
          .push(SpatialDepthPageRoute<void>(builder: (_) => HumanActionScreen(humanActionId: human.id)));
      return;
    }
    if (e.workItemId != null && e.workItemId!.isNotEmpty) {
      Navigator.of(context)
          .push(SpatialDepthPageRoute<void>(builder: (_) => HumanActionScreen(humanActionId: e.workItemId!)));
      return;
    }
    if (e.outcomeId != null && e.outcomeId!.isNotEmpty) {
      Navigator.of(context)
          .push(SpatialDepthPageRoute<void>(builder: (_) => OutcomeDetailScreen(outcomeId: e.outcomeId!)));
      return;
    }
    if (e.kind == CalendarEventKind.routine) {
      Navigator.of(context).pushNamed(AppRoutes.routines);
      return;
    }
    if (e.kind == CalendarEventKind.goalDue || e.kind == CalendarEventKind.todo) {
      widget.onOpenTab(OutcomesTab.goals);
      return;
    }
    showNotice(s.tr('来自外部日历，只读', 'From an external calendar — read-only'));
  }

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    final s = S.of(context);
    final today = _today(store);
    final selected = _selected ?? today;
    final month = _visibleMonth ?? DateTime(selected.year, selected.month);

    if (!widget.enabled) {
      return FeatureScaffold(
        wrapBudget: false,
        bottomBar: widget.bottomBar,
        bottomBarHeight: BotSeatMetrics.tabCapsuleHeight,
        leading: const GlassBackButton(),
        trailing: <Widget>[
          if (widget.onAdd != null)
            GlassIconCapsuleButton(
              key: const ValueKey<String>('outcomes-intake-button'),
              icon: BotSeatIcons.plus,
              semanticLabel: s.tr('智能收集', 'Smart capture'),
              haptic: HapticEffect.mediumImpact,
              onPressed: widget.onAdd,
            ),
        ],
        children: <Widget>[
          EmptyStateCard(
            key: const ValueKey<String>('calendar-disabled'),
            icon: BotSeatIcons.calendar,
            title: s.tr('服务器未启用日历', 'Calendar is not enabled on this server'),
            message: s.tr('目标与资料库仍可正常使用；管理员开启后这里会显示日程。',
                'Goals and Library still work; the schedule appears once an admin enables it.'),
            action: PrimaryActionPill(
                label: s.tr('返回目标', 'Back to Goals'),
                compact: true,
                onPressed: () => widget.onOpenTab(OutcomesTab.goals)),
          ),
        ],
      );
    }

    final events = _filtered(app);
    final overdue = app.events
        .where((e) => e.overdue && (_kindFilter == CalendarEventKind.routine || e.kind != CalendarEventKind.routine))
        .length;
    final children = <Widget>[
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
        child: GlassSegmentedControl<CalendarViewMode>(
          key: const ValueKey<String>('calendar-modes'),
          segments: <GlassSegment<CalendarViewMode>>[
            GlassSegment<CalendarViewMode>(value: CalendarViewMode.day, label: s.tr('日', 'Day')),
            GlassSegment<CalendarViewMode>(value: CalendarViewMode.week, label: s.tr('周', 'Week')),
            GlassSegment<CalendarViewMode>(value: CalendarViewMode.month, label: s.tr('月', 'Month')),
            GlassSegment<CalendarViewMode>(value: CalendarViewMode.agenda, label: s.tr('日程', 'Agenda')),
          ],
          selected: _mode,
          onChanged: (m) => setState(() => _mode = m),
        ),
      ),
      ChipRow(
        children: <Widget>[
          ChipPill(
            key: const ValueKey<String>('calendar-bot-filter'),
            label: _botFilter == null
                ? s.tr('全部机器人', 'All bots')
                : s.text(app.botById(_botFilter!)?.name ?? const LocalizedText.same('?')),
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
          ChipPill(
            key: const ValueKey<String>('calendar-kind-filter'),
            label: _kindFilter == null ? s.tr('日程类型', 'Event type') : _kindLabel(_kindFilter!, s),
            icon: BotSeatIcons.chevronDown,
            outlined: true,
            selected: _kindFilter != null,
            onTap: () async {
              final choice = await showOptionSheet<int>(
                context,
                title: s.tr('日程类型', 'Event type'),
                options: <SheetOption<int>>[
                  SheetOption<int>(value: -1, label: s.all, selected: _kindFilter == null),
                  for (final k in CalendarEventKind.values)
                    SheetOption<int>(value: k.index, label: _kindLabel(k, s), selected: _kindFilter == k),
                ],
              );
              if (choice != null && mounted) {
                setState(() => _kindFilter = choice < 0 ? null : CalendarEventKind.values[choice]);
              }
            },
          ),
          ChipPill(
            key: const ValueKey<String>('calendar-mine-only'),
            label: s.tr('只看我的', 'Mine only'),
            outlined: true,
            selected: _mineOnly,
            onTap: () => setState(() => _mineOnly = !_mineOnly),
          ),
          if (overdue > 0)
            _OverdueChip(
              key: const ValueKey<String>('calendar-overdue'),
              label: s.tr('$overdue 项逾期', '$overdue overdue'),
              selected: _overdueOnly,
              onTap: () => setState(() => _overdueOnly = !_overdueOnly),
            ),
        ],
      ),
      noticeSlot(),
    ];

    switch (_mode) {
      case CalendarViewMode.month:
        children.add(_MonthGrid(
          month: month,
          today: today,
          selected: selected,
          events: events,
          onSelect: (d) => setState(() => _selected = d),
          onPrev: () => setState(() => _visibleMonth = DateTime(month.year, month.month - 1)),
          onNext: () => setState(() => _visibleMonth = DateTime(month.year, month.month + 1)),
        ));
        children.add(_Legend(kindLabel: (k) => _kindLabel(k, s)));
        children.addAll(_dayAgenda(store, selected, events));
      case CalendarViewMode.week:
        children.add(_WeekStrip(
            today: today, selected: selected, events: events, onSelect: (d) => setState(() => _selected = d)));
        children.addAll(_dayAgenda(store, selected, events));
      case CalendarViewMode.day:
        children.add(Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: Row(
            children: <Widget>[
              GlassIconCapsuleButton(
                key: const ValueKey<String>('calendar-day-prev'),
                icon: BotSeatIcons.chevronLeft,
                embedded: true,
                onPressed: () => setState(() => _selected = DateTime(selected.year, selected.month, selected.day - 1)),
              ),
              Expanded(
                child: Center(
                  child: Text(
                    '${shortDate(selected, s.locale)} ${weekdayLabel(selected, s.locale)}',
                    style: BotSeatTheme.of(context).typography.rowTitle,
                  ),
                ),
              ),
              GlassIconCapsuleButton(
                key: const ValueKey<String>('calendar-day-next'),
                icon: BotSeatIcons.chevronRight,
                embedded: true,
                onPressed: () => setState(() => _selected = DateTime(selected.year, selected.month, selected.day + 1)),
              ),
            ],
          ),
        ));
        children.addAll(_dayAgenda(store, selected, events, showHeader: false));
      case CalendarViewMode.agenda:
        children.addAll(_agendaList(store, today, events));
    }

    final theme = BotSeatTheme.of(context);
    final monthTitleButton = GestureDetector(
      key: const ValueKey<String>('calendar-month-title'),
      behavior: HitTestBehavior.opaque,
      onTap: () {
        playHaptic(HapticEffect.lightTap);
        _pickMonth(store);
      },
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 8),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Flexible(
              child: Text(
                _monthTitle(month, s),
                style: theme.typography.pageTitle,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            const SizedBox(width: 3),
            Icon(BotSeatIcons.chevronDown, size: 14, color: theme.palette.muted),
          ],
        ),
      ),
    );
    return FeatureScaffold(
      wrapBudget: false,
      scrollKey: const ValueKey<String>('calendar-scroll'),
      bottomBar: widget.bottomBar,
      bottomBarHeight: BotSeatMetrics.tabCapsuleHeight,
      centerTitle: false,
      leading: const GlassBackButton(),
      title: monthTitleButton,
      embeddedTitle: monthTitleButton,
      embeddedTrailing: <Widget>[
        GestureDetector(
          key: const ValueKey<String>('calendar-today'),
          behavior: HitTestBehavior.opaque,
          onTap: () {
            playHaptic(HapticEffect.lightTap);
            _goToday(store);
          },
          child: Container(
            height: 34,
            alignment: Alignment.center,
            padding: const EdgeInsets.symmetric(horizontal: 12),
            margin: const EdgeInsets.symmetric(horizontal: 4),
            decoration: BoxDecoration(
              color: theme.palette.surface,
              borderRadius: BorderRadius.circular(999),
              border: Border.all(color: theme.palette.hairline, width: 0.75),
            ),
            child: Text(s.today, style: theme.typography.caption.copyWith(fontWeight: uiWeight(FontWeight.w600))),
          ),
        ),
        PaneHeaderIconButton(
          key: const ValueKey<String>('calendar-settings-button'),
          icon: BotSeatIcons.gear,
          semanticLabel: s.tr('日历同步设置', 'Calendar sync settings'),
          onPressed: () => Navigator.of(context).pushNamed(AppRoutes.calendarSettings),
        ),
      ],
      trailing: <Widget>[
        GlassTextCapsuleButton(
            key: const ValueKey<String>('calendar-today'), label: s.today, onPressed: () => _goToday(store)),
        GlassIconCapsuleButton(
          key: const ValueKey<String>('calendar-settings-button'),
          icon: BotSeatIcons.gear,
          semanticLabel: s.tr('日历同步设置', 'Calendar sync settings'),
          onPressed: () => Navigator.of(context).pushNamed(AppRoutes.calendarSettings),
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

  List<Widget> _dayAgenda(OutcomesStore store, DateTime day, List<CalendarEvent> events, {bool showHeader = true}) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final items = events.where((e) => sameDay(e.date, day)).toList();
    return <Widget>[
      if (showHeader)
        Padding(
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX + 2, 14, BotSeatMetrics.pagePaddingX, 6),
          child: Row(
            children: <Widget>[
              Text(
                '${shortDate(day, s.locale)} ${weekdayLabel(day, s.locale)}',
                key: const ValueKey<String>('agenda-day-title'),
                style: theme.typography.rowTitle,
              ),
              const Spacer(),
              Text(s.tr('${items.length} 项安排', '${items.length} items'), style: theme.typography.caption),
            ],
          ),
        ),
      if (items.isEmpty)
        EmptyStateCard(icon: BotSeatIcons.calendar, title: s.tr('当天没有安排', 'Nothing scheduled'))
      else
        for (final e in items)
          _EventRow(
              event: e, kindLabel: _kindLabel(e.kind, s), tone: _kindTone(e.kind), onTap: () => _openEvent(store, e)),
    ];
  }

  List<Widget> _agendaList(OutcomesStore store, DateTime today, List<CalendarEvent> events) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final out = <Widget>[];
    DateTime? current;
    for (final e in events) {
      final d = DateTime(e.date.year, e.date.month, e.date.day);
      if (current == null || !sameDay(current, d)) {
        current = d;
        out.add(Padding(
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX + 2, 12, BotSeatMetrics.pagePaddingX, 4),
          child: Text(
            '${shortDate(d, s.locale)} ${weekdayLabel(d, s.locale)}${sameDay(d, today) ? ' · ${s.today}' : ''}',
            style: theme.typography.sectionHeader,
          ),
        ));
      }
      out.add(_EventRow(
          event: e, kindLabel: _kindLabel(e.kind, s), tone: _kindTone(e.kind), onTap: () => _openEvent(store, e)));
    }
    if (out.isEmpty) out.add(EmptyStateCard(icon: BotSeatIcons.calendar, title: s.tr('没有匹配的日程', 'No matching events')));
    return out;
  }
}

class _OverdueChip extends StatelessWidget {
  const _OverdueChip({super.key, required this.label, required this.selected, required this.onTap});

  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final c = theme.palette.status(StatusTone.overdue);
    return Semantics(
      button: true,
      selected: selected,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.selection);
          onTap();
        },
        child: SizedBox(
          height: BotSeatMetrics.minTouchTarget,
          child: Center(
            widthFactor: 1,
            child: Container(
              height: theme.density.chipHeight,
              padding: const EdgeInsets.symmetric(horizontal: 12),
              alignment: Alignment.center,
              decoration: BoxDecoration(
                color: selected ? c.foreground : c.background,
                borderRadius: BorderRadius.circular(999),
              ),
              child: Text(
                label,
                style: theme.typography.secondary.copyWith(
                  color: selected ? const Color(0xFFFFFFFF) : c.foreground,
                  fontWeight: uiWeight(FontWeight.w600),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _MonthGrid extends StatelessWidget {
  const _MonthGrid({
    required this.month,
    required this.today,
    required this.selected,
    required this.events,
    required this.onSelect,
    required this.onPrev,
    required this.onNext,
  });

  final DateTime month;
  final DateTime today;
  final DateTime selected;
  final List<CalendarEvent> events;
  final ValueChanged<DateTime> onSelect;
  final VoidCallback onPrev;
  final VoidCallback onNext;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final first = DateTime(month.year, month.month, 1);
    final start = DateTime(first.year, first.month, first.day - (first.weekday - 1));
    final daysInMonth = DateTime(month.year, month.month + 1, 0).day;
    final cells = ((first.weekday - 1 + daysInMonth) / 7).ceil() * 7;
    final weekdays =
        s.isZh ? const <String>['一', '二', '三', '四', '五', '六', '日'] : const <String>['M', 'T', 'W', 'T', 'F', 'S', 'S'];
    return GestureDetector(
      // Horizontal swipe on the grid flips months.
      onHorizontalDragEnd: (d) {
        final v = d.primaryVelocity ?? 0;
        if (v < -200) onNext();
        if (v > 200) onPrev();
      },
      child: FeatureCard(
        padding: const EdgeInsets.fromLTRB(6, 8, 6, 6),
        child: Column(
          key: const ValueKey<String>('month-grid'),
          children: <Widget>[
            Row(
              children: <Widget>[
                for (var i = 0; i < 7; i++)
                  Expanded(
                    child: Center(
                      child: Text(weekdays[i],
                          style: theme.typography.caption
                              .copyWith(fontWeight: uiWeight(FontWeight.w600), color: i >= 5 ? p.faint : p.muted)),
                    ),
                  ),
              ],
            ),
            const SizedBox(height: 4),
            for (var row = 0; row < cells ~/ 7; row++)
              Row(
                children: <Widget>[
                  for (var col = 0; col < 7; col++)
                    Expanded(
                      child: _DayCell(
                        day: DateTime(start.year, start.month, start.day + row * 7 + col),
                        inMonth: DateTime(start.year, start.month, start.day + row * 7 + col).month == month.month,
                        weekend: col >= 5,
                        today: sameDay(DateTime(start.year, start.month, start.day + row * 7 + col), today),
                        selected: sameDay(DateTime(start.year, start.month, start.day + row * 7 + col), selected),
                        kinds: events
                            .where((e) => sameDay(e.date, DateTime(start.year, start.month, start.day + row * 7 + col)))
                            .map((e) => e.kind)
                            .toList(),
                        onTap: onSelect,
                      ),
                    ),
                ],
              ),
          ],
        ),
      ),
    );
  }
}

class _DayCell extends StatelessWidget {
  const _DayCell({
    required this.day,
    required this.inMonth,
    required this.weekend,
    required this.today,
    required this.selected,
    required this.kinds,
    required this.onTap,
  });

  final DateTime day;
  final bool inMonth;
  final bool weekend;
  final bool today;
  final bool selected;
  final List<CalendarEventKind> kinds;
  final ValueChanged<DateTime> onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final color = selected ? p.onPrimary : (!inMonth ? p.faint : (weekend ? p.muted : p.text));
    return Semantics(
      button: true,
      selected: selected,
      label: '${day.month}/${day.day}',
      child: GestureDetector(
        key: ValueKey<String>('day-${day.year}-${day.month}-${day.day}'),
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.selection);
          onTap(day);
        },
        child: SizedBox(
          height: 46,
          child: Column(
            mainAxisAlignment: MainAxisAlignment.center,
            children: <Widget>[
              Container(
                width: 30,
                height: 30,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: selected ? p.primary : null,
                  shape: BoxShape.circle,
                  border: today && !selected ? Border.all(color: p.text, width: 1.2) : null,
                ),
                child: Text(
                  '${day.day}',
                  style: theme.typography.body.copyWith(
                      fontSize: 14,
                      color: color,
                      fontWeight: selected || today ? uiWeight(FontWeight.w700) : FontWeight.w500),
                ),
              ),
              const SizedBox(height: 3),
              SizedBox(
                height: 5,
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.center,
                  children: <Widget>[
                    for (final k in kinds.take(3)) ...<Widget>[
                      Container(
                          width: 5,
                          height: 5,
                          decoration: BoxDecoration(color: p.calendarKind(k), shape: BoxShape.circle)),
                      const SizedBox(width: 2),
                    ],
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _WeekStrip extends StatelessWidget {
  const _WeekStrip({required this.today, required this.selected, required this.events, required this.onSelect});

  final DateTime today;
  final DateTime selected;
  final List<CalendarEvent> events;
  final ValueChanged<DateTime> onSelect;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final monday = DateTime(selected.year, selected.month, selected.day - (selected.weekday - 1));
    return FeatureCard(
      key: const ValueKey<String>('week-strip'),
      padding: const EdgeInsets.fromLTRB(6, 8, 6, 4),
      child: Row(
        children: <Widget>[
          for (var i = 0; i < 7; i++)
            Expanded(
              child: Column(
                children: <Widget>[
                  Text(weekdayLabel(DateTime(monday.year, monday.month, monday.day + i), s.locale),
                      style: theme.typography.caption),
                  _DayCell(
                    day: DateTime(monday.year, monday.month, monday.day + i),
                    inMonth: true,
                    weekend: i >= 5,
                    today: sameDay(DateTime(monday.year, monday.month, monday.day + i), today),
                    selected: sameDay(DateTime(monday.year, monday.month, monday.day + i), selected),
                    kinds: events
                        .where((e) => sameDay(e.date, DateTime(monday.year, monday.month, monday.day + i)))
                        .map((e) => e.kind)
                        .toList(),
                    onTap: onSelect,
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

class _Legend extends StatelessWidget {
  const _Legend({required this.kindLabel});

  final String Function(CalendarEventKind) kindLabel;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX + 2, 8, BotSeatMetrics.pagePaddingX, 0),
      child: Wrap(
        spacing: 12,
        runSpacing: 4,
        children: <Widget>[
          for (final k in CalendarEventKind.values)
            Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Container(
                    width: 7,
                    height: 7,
                    decoration: BoxDecoration(color: theme.palette.calendarKind(k), shape: BoxShape.circle)),
                const SizedBox(width: 4),
                Text(kindLabel(k), style: theme.typography.caption),
              ],
            ),
        ],
      ),
    );
  }
}

class _EventRow extends StatelessWidget {
  const _EventRow({required this.event, required this.kindLabel, required this.tone, required this.onTap});

  final CalendarEvent event;
  final String kindLabel;
  final StatusTone tone;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return GestureDetector(
      key: ValueKey<String>('event-${event.id}'),
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 3, BotSeatMetrics.cardInset, 3),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            SizedBox(
              width: 44,
              child: Padding(
                padding: const EdgeInsets.only(top: 9),
                child: Text(event.timeLabel ?? s.tr('全天', 'All day'),
                    style: theme.typography.caption
                        .copyWith(fontWeight: uiWeight(FontWeight.w600), color: event.overdue ? p.danger : p.muted)),
              ),
            ),
            Expanded(
              child: Container(
                padding: const EdgeInsets.fromLTRB(11, 8, 10, 8),
                decoration: BoxDecoration(
                  color: p.surface,
                  borderRadius: BorderRadius.circular(12),
                  border: Border(left: BorderSide(color: p.calendarKind(event.kind), width: 3)),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(s.text(event.title),
                        style: theme.typography.body.copyWith(fontSize: 13.5, fontWeight: uiWeight(FontWeight.w600))),
                    const SizedBox(height: 3),
                    Row(
                      children: <Widget>[
                        StatusPill(label: kindLabel, tone: tone),
                        const SizedBox(width: 6),
                        if (event.overdue) ...<Widget>[
                          StatusPill(label: s.overdue, tone: StatusTone.overdue),
                          const SizedBox(width: 6)
                        ],
                        Expanded(
                            child: Text(s.text(event.meta),
                                style: theme.typography.caption, maxLines: 1, overflow: TextOverflow.ellipsis)),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
