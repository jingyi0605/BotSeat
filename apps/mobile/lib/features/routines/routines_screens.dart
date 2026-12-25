import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

/// `/routines` — automated scheduled routines list with pause/resume toggles,
/// instant test-run feedback, and editor shortcut (`tasks.md` 3.5).
class RoutinesScreen extends StatefulWidget {
  const RoutinesScreen({super.key});

  @override
  State<RoutinesScreen> createState() => _RoutinesScreenState();
}

class _RoutinesScreenState extends State<RoutinesScreen> {
  String? _statusNote;

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);

    return ShellPage(
      title: s.tr('定时例行任务', 'Routines'),
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('routines-add-btn'),
          icon: BotSeatIcons.plus,
          semanticLabel: s.tr('新建例行任务', 'New routine'),
          onPressed: () => Navigator.of(context).pushNamed(AppRoutes.routineEditor),
        ),
      ],
      children: <Widget>[
        if (_statusNote != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 4, 18, 8),
            child: Text(_statusNote!, style: theme.typography.caption.copyWith(color: theme.palette.link)),
          ),
        GroupedSection(
          header: s.tr('全部例行任务（${controller.routines.length}）', 'ALL ROUTINES (${controller.routines.length})'),
          children: <Widget>[
            for (final r in controller.routines)
              Padding(
                key: ValueKey<String>('routine-${r.id}'),
                padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Row(
                      children: <Widget>[
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(r.title.resolve(s.locale), style: theme.typography.rowTitle),
                              const SizedBox(height: 2),
                              Text(r.schedule.resolve(s.locale), style: theme.typography.caption),
                            ],
                          ),
                        ),
                        CapsuleToggle(
                          key: ValueKey<String>('routine-toggle-${r.id}'),
                          value: r.enabled,
                          onChanged: (_) => controller.toggleRoutine(r.id),
                        ),
                      ],
                    ),
                    const SizedBox(height: 8),
                    Row(
                      children: <Widget>[
                        ChipPill(
                          key: ValueKey<String>('routine-test-run-${r.id}'),
                          label: s.tr('立即试跑', 'Test Run'),
                          selected: false,
                          onTap: () => setState(() => _statusNote = s.tr('已触发试跑：${r.title.zh}', 'Triggered test run: ${r.title.en}')),
                        ),
                        const SizedBox(width: 8),
                        ChipPill(
                          label: s.tr('编辑', 'Edit'),
                          selected: false,
                          onTap: () => Navigator.of(context).pushNamed(AppRoutes.routineEditorPath(routineId: r.id, botId: r.botId)),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
          ],
        ),
      ],
    );
  }
}

/// `/routines/editor` — Cron / Interval / Event routine editor.
class RoutineEditorScreen extends StatefulWidget {
  const RoutineEditorScreen({super.key, this.routineId, this.botId});

  final String? routineId;
  final String? botId;

  @override
  State<RoutineEditorScreen> createState() => _RoutineEditorScreenState();
}

class _RoutineEditorScreenState extends State<RoutineEditorScreen> {
  final TextEditingController _title = TextEditingController();
  final TextEditingController _expr = TextEditingController(text: '0 9 * * 1-5');
  String _trigger = 'cron';

  @override
  void dispose() {
    _title.dispose();
    _expr.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ShellPage(
      title: widget.routineId == null ? s.tr('新建例行任务', 'New Routine') : s.tr('编辑例行任务', 'Edit Routine'),
      trailing: <Widget>[
        GlassTextCapsuleButton(
          label: s.save,
          onPressed: () => Navigator.of(context).maybePop(),
        ),
      ],
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
          child: GlassSegmentedControl<String>(
            segments: <GlassSegment<String>>[
              const GlassSegment<String>(value: 'cron', label: 'Cron'),
              GlassSegment<String>(value: 'interval', label: s.tr('间隔', 'Interval')),
              GlassSegment<String>(value: 'event', label: s.tr('事件', 'Event')),
            ],
            selected: _trigger,
            onChanged: (v) => setState(() => _trigger = v),
          ),
        ),
        ShellTextField(
          label: s.tr('任务配置', 'ROUTINE CONFIGURATION'),
          controller: _title,
          placeholder: s.tr('例行任务名称', 'Routine name'),
        ),
        ShellTextField(
          label: _trigger == 'cron' ? s.tr('Cron 表达式', 'CRON EXPRESSION') : (_trigger == 'interval' ? s.tr('间隔', 'INTERVAL') : s.tr('事件', 'EVENT')),
          controller: _expr,
          placeholder: '0 9 * * 1-5',
          mono: true,
        ),
      ],
    );
  }
}

/// `/calendar-settings` — iCal subscription feeds & CalDAV sync accounts (`tasks.md` 3.5).
class CalendarSettingsScreen extends StatefulWidget {
  const CalendarSettingsScreen({super.key});

  @override
  State<CalendarSettingsScreen> createState() => _CalendarSettingsScreenState();
}

class _CalendarSettingsScreenState extends State<CalendarSettingsScreen> {
  bool _calDavEnabled = true;
  bool _iCalFeedEnabled = true;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ShellPage(
      title: s.tr('日历同步设置', 'Calendar Sync'),
      children: <Widget>[
        GroupedSection(
          header: s.tr('iCal 订阅流', 'ICAL SUBSCRIPTION FEEDS'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('启用只读 iCal 订阅链接', 'Enable iCal Feed'),
              subtitle: 'https://home.botseat.dev/api/calendar/feeds/personal.ics',
              trailing: CapsuleToggle(
                value: _iCalFeedEnabled,
                onChanged: (v) => setState(() => _iCalFeedEnabled = v),
              ),
            ),
          ],
        ),
        GroupedSection(
          header: s.tr('CalDAV 双向同步账号', 'CALDAV SYNC ACCOUNTS'),
          children: <Widget>[
            GroupedRow(
              title: 'iCloud Calendar (CalDAV)',
              subtitle: s.tr('已同步 · 5 分钟前', 'Synced · 5m ago'),
              trailing: CapsuleToggle(
                value: _calDavEnabled,
                onChanged: (v) => setState(() => _calDavEnabled = v),
              ),
            ),
            GroupedRow(
              title: s.tr('添加 CalDAV 账号', 'Add CalDAV Account'),
              icon: BotSeatIcons.plus,
              showChevron: true,
              onTap: () {},
            ),
          ],
        ),
      ],
    );
  }
}
