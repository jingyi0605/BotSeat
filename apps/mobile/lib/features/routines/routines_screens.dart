import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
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
                          onTap: () => setState(
                              () => _statusNote = s.tr('已触发试跑：${r.title.zh}', 'Triggered test run: ${r.title.en}')),
                        ),
                        const SizedBox(width: 8),
                        ChipPill(
                          label: s.tr('编辑', 'Edit'),
                          selected: false,
                          onTap: () => Navigator.of(context)
                              .pushNamed(AppRoutes.routineEditorPath(routineId: r.id, botId: r.botId)),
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
          label: _trigger == 'cron'
              ? s.tr('Cron 表达式', 'CRON EXPRESSION')
              : (_trigger == 'interval' ? s.tr('间隔', 'INTERVAL') : s.tr('事件', 'EVENT')),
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
  // Preview-only toggles (never rendered in live mode).
  bool _calDavEnabled = true;
  bool _iCalFeedEnabled = true;

  bool _initialized = false;
  bool _loading = false;
  String? _error;
  String? _copiedNotice;
  List<Map<String, dynamic>> _feeds = const <Map<String, dynamic>>[];
  List<Map<String, dynamic>> _accounts = const <Map<String, dynamic>>[];
  Map<String, dynamic>? _lastCreatedFeed;
  Map<String, dynamic>? _lastCreatedAccount;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      unawaited(_loadLive(live));
    }
  }

  Future<void> _loadLive(LiveBackendService live) async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final results = await Future.wait<List<Map<String, dynamic>>>(<Future<List<Map<String, dynamic>>>>[
        live.listCalendarFeeds(),
        live.listCalendarSyncAccounts(),
      ]);
      if (!mounted) return;
      setState(() {
        _feeds = results[0];
        _accounts = results[1];
      });
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  String _fullUrl(AppController controller, String? pathOrUrl) {
    final raw = (pathOrUrl ?? '').trim();
    if (raw.isEmpty) return '';
    if (raw.startsWith('http://') || raw.startsWith('https://')) return raw;
    final base = controller.serverUrl.trim().replaceAll(RegExp(r'/$'), '');
    if (base.isEmpty) return raw;
    return raw.startsWith('/') ? '$base$raw' : '$base/$raw';
  }

  Future<void> _copy(String value, String label) async {
    await Clipboard.setData(ClipboardData(text: value));
    playHaptic(HapticEffect.success);
    if (mounted) setState(() => _copiedNotice = label);
  }

  Future<void> _createFeed(BuildContext context, LiveBackendService live) async {
    final s = S.of(context);
    final ctrl = TextEditingController(text: s.tr('个人日历订阅', 'Personal Calendar Feed'));
    final name = await showLiquidGlassSheet<String>(
      context: context,
      detents: const <double>[0.45],
      builder: (sheetContext) => ShellSheetBody(
        title: s.tr('创建 iCal 订阅链接', 'Create iCal Feed'),
        actions: <Widget>[
          PrimaryActionPill(
            label: s.tr('创建', 'Create'),
            expand: true,
            onPressed: () => Navigator.of(sheetContext).pop(ctrl.text.trim()),
          ),
        ],
        children: <Widget>[
          ShellTextField(
            controller: ctrl,
            label: s.tr('订阅名称', 'Feed name'),
            placeholder: s.tr('例如：个人日历订阅', 'e.g. Personal Calendar Feed'),
          ),
        ],
      ),
    );
    ctrl.dispose();
    if (name == null || name.isEmpty || !mounted) return;
    try {
      final created = await live.createCalendarFeed(name);
      if (!mounted) return;
      setState(() {
        _lastCreatedFeed = created;
        _error = null;
      });
      await _loadLive(live);
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    }
  }

  Future<void> _deleteFeed(LiveBackendService live, String id) async {
    try {
      await live.deleteCalendarFeed(id);
      if (!mounted) return;
      await _loadLive(live);
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    }
  }

  Future<void> _createSyncAccount(BuildContext context, LiveBackendService live) async {
    final s = S.of(context);
    final ctrl = TextEditingController(text: s.tr('手机日历', 'Mobile Calendar'));
    var writable = true;
    final payload = await showLiquidGlassSheet<({String label, bool writable})>(
      context: context,
      detents: const <double>[0.52],
      builder: (sheetContext) => StatefulBuilder(
        builder: (sheetContext, setSheetState) => ShellSheetBody(
          title: s.tr('添加 CalDAV 同步账号', 'Add CalDAV Account'),
          actions: <Widget>[
            PrimaryActionPill(
              label: s.tr('创建', 'Create'),
              expand: true,
              onPressed: () => Navigator.of(sheetContext).pop((label: ctrl.text.trim(), writable: writable)),
            ),
          ],
          children: <Widget>[
            ShellTextField(
              controller: ctrl,
              label: s.tr('账号备注', 'Account label'),
              placeholder: s.tr('例如：iPhone 日历', 'e.g. iPhone Calendar'),
            ),
            GroupedSection(children: <Widget>[
              GroupedRow(
                title: s.tr('允许双向写入', 'Allow two-way write'),
                subtitle: s.tr('关闭后仅同步读取，不回写日程', 'Read-only when disabled'),
                trailing: CapsuleToggle(
                  value: writable,
                  onChanged: (v) => setSheetState(() => writable = v),
                ),
              ),
            ]),
          ],
        ),
      ),
    );
    ctrl.dispose();
    if (payload == null || payload.label.isEmpty || !mounted) return;
    try {
      final created = await live.createCalendarSyncAccount(label: payload.label, writable: payload.writable);
      if (!mounted) return;
      setState(() {
        _lastCreatedAccount = created;
        _error = null;
      });
      await _loadLive(live);
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    }
  }

  Future<void> _deleteSyncAccount(LiveBackendService live, String id) async {
    try {
      await live.deleteCalendarSyncAccount(id);
      if (!mounted) return;
      await _loadLive(live);
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);

    if (controller.isLive && live != null) {
      final createdFeedUrl = _fullUrl(
        controller,
        (_lastCreatedFeed?['feedUrl'] ?? _lastCreatedFeed?['feedPath'] ?? _lastCreatedFeed?['url'])?.toString(),
      );
      final createdCaldavUrl = _fullUrl(
        controller,
        (_lastCreatedAccount?['caldavUrl'] ?? _lastCreatedAccount?['caldavPath'] ?? '/caldav/')?.toString(),
      );
      final createdUsername = _lastCreatedAccount?['username']?.toString() ?? '';
      final createdPassword = _lastCreatedAccount?['password']?.toString() ?? '';

      return ShellPage(
        key: const ValueKey<String>('calendar-settings-screen'),
        title: s.tr('日历同步设置', 'Calendar Sync'),
        children: <Widget>[
          if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
          if (_copiedNotice != null) ShellNotice(tone: NoticeTone.info, message: _copiedNotice!),
          if (createdFeedUrl.isNotEmpty)
            GroupedSection(
              header: s.tr('新建的 iCal 链接（仅展示一次）', 'New iCal URL (shown once)'),
              children: <Widget>[
                GroupedRow(
                  icon: BotSeatIcons.copy,
                  title: s.tr('复制订阅链接', 'Copy subscription URL'),
                  subtitle: createdFeedUrl,
                  onTap: () => unawaited(_copy(createdFeedUrl, s.tr('已复制 iCal 订阅链接', 'Copied iCal URL'))),
                ),
              ],
            ),
          if (createdPassword.isNotEmpty)
            GroupedSection(
              header: s.tr('新建的 CalDAV 凭据（仅展示一次）', 'New CalDAV credentials (shown once)'),
              children: <Widget>[
                if (createdCaldavUrl.isNotEmpty)
                  GroupedRow(
                    icon: BotSeatIcons.globe,
                    title: 'CalDAV URL',
                    subtitle: createdCaldavUrl,
                    onTap: () => unawaited(_copy(createdCaldavUrl, s.tr('已复制 CalDAV 地址', 'Copied CalDAV URL'))),
                  ),
                if (createdUsername.isNotEmpty)
                  GroupedRow(
                    icon: BotSeatIcons.person,
                    title: s.tr('用户名', 'Username'),
                    subtitle: createdUsername,
                    onTap: () => unawaited(_copy(createdUsername, s.tr('已复制用户名', 'Copied username'))),
                  ),
                GroupedRow(
                  icon: BotSeatIcons.lock,
                  title: s.tr('密码（点击复制）', 'Password (tap to copy)'),
                  subtitle: createdPassword,
                  onTap: () => unawaited(_copy(createdPassword, s.tr('已复制 CalDAV 密码', 'Copied CalDAV password'))),
                ),
              ],
            ),
          GroupedSection(
            header: s.tr('iCal 订阅流（${_feeds.length}）', 'ICAL SUBSCRIPTION FEEDS (${_feeds.length})'),
            children: <Widget>[
              if (_loading && _feeds.isEmpty)
                GroupedRow(title: s.tr('正在加载订阅流…', 'Loading feeds…'))
              else if (_feeds.isEmpty)
                GroupedRow(
                  title: s.tr('暂无 iCal 订阅链接', 'No iCal feeds yet'),
                  subtitle: s.tr('创建后可在苹果/谷歌日历中订阅', 'Create one to subscribe from Apple/Google Calendar'),
                )
              else
                for (final f in _feeds)
                  GroupedRow(
                    title: (f['name'] ?? s.tr('未命名订阅', 'Untitled feed')).toString(),
                    subtitle: f['includeLinks'] == false
                        ? s.tr('只读订阅 · 不含链接', 'Read-only · without links')
                        : s.tr('只读订阅', 'Read-only feed'),
                    trailing: InlineCapsuleButton(
                      label: s.tr('撤销', 'Revoke'),
                      outlined: true,
                      onPressed: () => unawaited(_deleteFeed(live, (f['id'] ?? '').toString())),
                    ),
                  ),
              GroupedRow(
                key: const ValueKey<String>('calendar-create-feed'),
                icon: BotSeatIcons.plus,
                title: s.tr('创建 iCal 订阅链接', 'Create iCal Feed'),
                showChevron: true,
                onTap: () => unawaited(_createFeed(context, live)),
              ),
            ],
          ),
          GroupedSection(
            header: s.tr('CalDAV 同步账号（${_accounts.length}）', 'CALDAV SYNC ACCOUNTS (${_accounts.length})'),
            children: <Widget>[
              if (_loading && _accounts.isEmpty)
                GroupedRow(title: s.tr('正在加载同步账号…', 'Loading sync accounts…'))
              else if (_accounts.isEmpty)
                GroupedRow(
                  title: s.tr('暂无 CalDAV 同步账号', 'No CalDAV sync accounts yet'),
                  subtitle: s.tr('用于系统日历双向同步 BotSeat 日程', 'Connect system calendar apps for two-way sync'),
                )
              else
                for (final a in _accounts)
                  GroupedRow(
                    title: (a['label'] ?? a['username'] ?? 'CalDAV').toString(),
                    subtitle:
                        '${a['username'] ?? ''} · ${a['writable'] == false ? s.tr('只读', 'Read-only') : s.tr('可写', 'Writable')}',
                    trailing: InlineCapsuleButton(
                      label: s.tr('删除', 'Delete'),
                      outlined: true,
                      onPressed: () => unawaited(_deleteSyncAccount(live, (a['id'] ?? '').toString())),
                    ),
                  ),
              GroupedRow(
                key: const ValueKey<String>('calendar-create-caldav'),
                icon: BotSeatIcons.plus,
                title: s.tr('添加 CalDAV 账号', 'Add CalDAV Account'),
                showChevron: true,
                onTap: () => unawaited(_createSyncAccount(context, live)),
              ),
            ],
          ),
        ],
      );
    }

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
