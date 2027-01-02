import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/native_calendar_bridge.dart';
import 'package:botseat_mobile/live/native_calendar_sync_service.dart';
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
  bool _initialized = false;
  bool _loading = false;
  String? _statusNote;
  bool _statusIsError = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      unawaited(_refreshLive(live));
    }
  }

  Future<void> _refreshLive(LiveBackendService live) async {
    setState(() => _loading = true);
    try {
      await live.refreshRoutines();
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _toggleRoutine(AppController controller, LiveBackendService? live, RoutineItem r, bool next) async {
    final s = S.of(context);
    if (!controller.isLive || live == null) {
      controller.toggleRoutine(r.id);
      return;
    }
    setState(() {
      _statusNote = null;
      _statusIsError = false;
    });
    try {
      await live.setRoutineEnabled(r.id, next);
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusNote = s.tr('切换状态失败：$err', 'Failed to update routine: $err');
        _statusIsError = true;
      });
    }
  }

  Future<void> _testRunRoutine(AppController controller, LiveBackendService? live, RoutineItem r) async {
    final s = S.of(context);
    if (!controller.isLive || live == null) {
      setState(() {
        _statusNote = s.tr('已触发试跑：${r.title.zh}', 'Triggered test run: ${r.title.en}');
        _statusIsError = false;
      });
      return;
    }
    try {
      await live.testRunRoutine(r.id);
      if (!mounted) return;
      setState(() {
        _statusNote = s.tr('已触发试跑：${r.title.zh}', 'Triggered test run: ${r.title.en}');
        _statusIsError = false;
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusNote = s.tr('触发试跑失败：$err', 'Failed to test run: $err');
        _statusIsError = true;
      });
    }
  }

  String? _resolveBotLabel(AppController controller, RoutineItem r, AppLocale locale) {
    final bot = controller.botById(r.botId);
    final label = bot?.name.resolve(locale) ?? r.botName?.resolve(locale);
    if (label != null && label.trim().isNotEmpty) return label.trim();
    return null;
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);

    final embedded = EmbeddedPaneHost.maybeOf(context)?.embedded ?? false;
    return ShellPage(
      title: s.tr('定时例行任务', 'Routines'),
      trailing: <Widget>[
        if (embedded)
          PaneHeaderIconButton(
            key: const ValueKey<String>('routines-add-btn'),
            icon: BotSeatIcons.plus,
            semanticLabel: s.tr('新建例行任务', 'New routine'),
            onPressed: () => Navigator.of(context).pushNamed(AppRoutes.routineEditor),
          )
        else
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
            child: Text(
              _statusNote!,
              style: theme.typography.caption.copyWith(
                color: _statusIsError ? theme.palette.danger : theme.palette.link,
              ),
            ),
          ),
        if (controller.routines.isEmpty)
          GroupedSection(
            header: s.tr('全部例行任务（0）', 'ALL ROUTINES (0)'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('routines-empty-row'),
                icon: BotSeatIcons.clock,
                title:
                    _loading ? s.tr('正在加载定时任务…', 'Loading scheduled tasks…') : s.tr('暂无定时任务', 'No scheduled tasks yet'),
                subtitle: _loading
                    ? null
                    : s.tr('点击右上角 + 为任意机器人创建定时任务', 'Tap + in the top right to create a scheduled task for any bot'),
              ),
            ],
          )
        else
          GroupedSection(
            header: s.tr('全部例行任务（${controller.routines.length}）', 'ALL ROUTINES (${controller.routines.length})'),
            children: <Widget>[
              for (final r in controller.routines)
                Builder(
                  builder: (context) {
                    final botLabel = _resolveBotLabel(controller, r, s.locale);
                    return Padding(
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
                                    if (botLabel != null) ...<Widget>[
                                      const SizedBox(height: 2),
                                      Text(
                                        s.tr('所属机器人：$botLabel', 'Bot: $botLabel'),
                                        key: ValueKey<String>('routine-bot-${r.id}'),
                                        style: theme.typography.caption.copyWith(color: theme.palette.muted),
                                      ),
                                    ],
                                    const SizedBox(height: 2),
                                    Text(r.schedule.resolve(s.locale), style: theme.typography.caption),
                                  ],
                                ),
                              ),
                              CapsuleToggle(
                                key: ValueKey<String>('routine-toggle-${r.id}'),
                                value: r.enabled,
                                onChanged: (v) => unawaited(_toggleRoutine(controller, live, r, v)),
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
                                onTap: () => unawaited(_testRunRoutine(controller, live, r)),
                              ),
                              const SizedBox(width: 8),
                              ChipPill(
                                key: ValueKey<String>('routine-edit-${r.id}'),
                                label: s.tr('编辑', 'Edit'),
                                selected: false,
                                onTap: () => Navigator.of(context)
                                    .pushNamed(AppRoutes.routineEditorPath(routineId: r.id, botId: r.botId)),
                              ),
                            ],
                          ),
                        ],
                      ),
                    );
                  },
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
  final TextEditingController _prompt = TextEditingController();
  String _trigger = 'cron';
  String? _selectedBotId;
  bool _initialized = false;
  bool _saving = false;
  String? _error;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    _selectedBotId = widget.botId ?? controller.bots.firstOrNull?.id;
    final existing =
        widget.routineId == null ? null : controller.routines.where((r) => r.id == widget.routineId).firstOrNull;
    if (existing != null) {
      _applyRoutine(existing);
    }
    if (widget.routineId != null && controller.isLive && live != null) {
      unawaited(_loadDetail(live, widget.routineId!));
    }
  }

  void _applyRoutine(RoutineItem item) {
    _title.text = item.title.en;
    _trigger = item.scheduleKind;
    if (item.scheduleKind == 'cron' && item.cronExpression != null && item.cronExpression!.isNotEmpty) {
      _expr.text = item.cronExpression!;
    } else if (item.scheduleKind == 'interval' && item.intervalSeconds != null) {
      _expr.text = '${item.intervalSeconds}';
    } else if (item.schedule.en.isNotEmpty) {
      _expr.text = item.schedule.en;
    }
    if (item.prompt.isNotEmpty) {
      _prompt.text = item.prompt;
    }
    if (item.botId.isNotEmpty) {
      _selectedBotId = item.botId;
    }
  }

  Future<void> _loadDetail(LiveBackendService live, String routineId) async {
    try {
      final detail = await live.fetchRoutineDetail(routineId);
      if (!mounted || detail == null) return;
      setState(() => _applyRoutine(detail));
    } catch (_) {}
  }

  Future<void> _save(AppController controller, LiveBackendService? live) async {
    final s = S.of(context);
    final name = _title.text.trim();
    final expr = _expr.text.trim();
    final prompt = _prompt.text.trim();
    final botId = _selectedBotId ?? widget.botId ?? controller.bots.firstOrNull?.id ?? '';

    if (!controller.isLive || live == null) {
      if (name.isNotEmpty && botId.isNotEmpty) {
        final existing =
            widget.routineId == null ? null : controller.routines.where((r) => r.id == widget.routineId).firstOrNull;
        final intervalSecs = _trigger == 'interval' ? int.tryParse(expr) : null;
        final scheduleLabel = _trigger == 'interval' && intervalSecs != null && intervalSecs > 0
            ? LiveBackendService.formatRoutineInterval(intervalSecs)
            : LocalizedText.same(expr.isNotEmpty ? expr : '—');
        controller.upsertRoutine(
          RoutineItem(
            id: widget.routineId ?? 'rt-local-${DateTime.now().microsecondsSinceEpoch}',
            botId: botId,
            botName: controller.botById(botId)?.name,
            title: LocalizedText.same(name),
            schedule: scheduleLabel,
            scheduleKind: _trigger,
            cronExpression: _trigger == 'cron' ? expr : null,
            intervalSeconds: intervalSecs,
            prompt: prompt,
            enabled: existing?.enabled ?? true,
          ),
        );
      }
      if (mounted) await Navigator.of(context).maybePop();
      return;
    }

    if (name.isEmpty) {
      setState(() => _error = s.tr('请输入例行任务名称', 'Please enter a routine name'));
      return;
    }
    if (prompt.isEmpty) {
      setState(() => _error = s.tr('请输入任务执行提示词', 'Please enter a prompt for this routine'));
      return;
    }
    if (botId.isEmpty) {
      setState(() => _error = s.tr('请选择所属机器人', 'Please select a bot'));
      return;
    }
    final intervalSecs = _trigger == 'interval' ? int.tryParse(expr) : null;
    if (_trigger == 'interval' && (intervalSecs == null || intervalSecs <= 0)) {
      setState(() => _error = s.tr('请输入有效的间隔秒数', 'Please enter a valid interval in seconds'));
      return;
    }

    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await live.saveRoutine(
        routineId: widget.routineId,
        botId: botId,
        name: name,
        prompt: prompt,
        scheduleKind: _trigger,
        cronExpression: _trigger == 'cron' ? expr : null,
        intervalSeconds: intervalSecs,
      );
      if (mounted) await Navigator.of(context).maybePop();
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  void dispose() {
    _title.dispose();
    _expr.dispose();
    _prompt.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final bots = controller.bots;
    final activeBotId = _selectedBotId ?? widget.botId ?? bots.firstOrNull?.id;
    final activeBot = activeBotId == null ? null : controller.botById(activeBotId);

    return ShellPage(
      title: widget.routineId == null ? s.tr('新建例行任务', 'New Routine') : s.tr('编辑例行任务', 'Edit Routine'),
      trailing: <Widget>[
        GlassTextCapsuleButton(
          key: const ValueKey<String>('routine-editor-save'),
          label: _saving ? s.tr('保存中…', 'Saving…') : s.save,
          onPressed: _saving ? null : () => unawaited(_save(controller, live)),
        ),
      ],
      children: <Widget>[
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        if (widget.routineId == null && bots.isNotEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(s.tr('所属机器人', 'BOT'), style: theme.typography.sectionHeader),
                const SizedBox(height: 6),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: <Widget>[
                    for (final bot in bots)
                      ChipPill(
                        key: ValueKey<String>('routine-editor-bot-${bot.id}'),
                        label: bot.name.resolve(s.locale),
                        selected: bot.id == activeBotId,
                        onTap: () => setState(() => _selectedBotId = bot.id),
                      ),
                  ],
                ),
              ],
            ),
          )
        else if (activeBot != null)
          GroupedSection(
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.sparkle,
                title: s.tr('所属机器人', 'Bot'),
                value: activeBot.name.resolve(s.locale),
              ),
            ],
          ),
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
              : (_trigger == 'interval' ? s.tr('间隔（秒）', 'INTERVAL (SECONDS)') : s.tr('事件', 'EVENT')),
          controller: _expr,
          placeholder: _trigger == 'interval' ? '3600' : '0 9 * * 1-5',
          mono: true,
        ),
        ShellTextField(
          label: s.tr('执行指令', 'PROMPT'),
          controller: _prompt,
          placeholder: s.tr('描述每次触发时机器人需要执行的内容', 'Describe what the bot should do when triggered'),
          maxLines: 4,
        ),
      ],
    );
  }
}

/// `/calendar-settings` — one-step bidirectional device calendar sync, with
/// legacy multi-device manual sync options collapsed at the bottom.
class CalendarSettingsScreen extends StatefulWidget {
  const CalendarSettingsScreen({super.key});

  @override
  State<CalendarSettingsScreen> createState() => _CalendarSettingsScreenState();
}

class _CalendarSettingsScreenState extends State<CalendarSettingsScreen> {
  // Preview-only local state (never used when live backend is attached).
  bool _previewEnabled = false;
  bool _previewIncludeRoutines = false;

  bool _initialized = false;
  bool _showOtherDevices = false;
  bool _loadingLegacy = false;
  String? _legacyError;
  String? _statusBanner;
  bool _statusBannerIsError = false;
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
      unawaited(live.nativeCalendarSync.loadForActiveSpace(syncIfDue: true));
    }
  }

  Future<void> _loadLegacyLists(LiveBackendService live) async {
    setState(() {
      _loadingLegacy = true;
      _legacyError = null;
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
      setState(() => _legacyError = err.toString());
    } finally {
      if (mounted) setState(() => _loadingLegacy = false);
    }
  }

  void _toggleOtherDevices(LiveBackendService? live) {
    final next = !_showOtherDevices;
    setState(() => _showOtherDevices = next);
    if (next && live != null && _feeds.isEmpty && _accounts.isEmpty && !_loadingLegacy) {
      unawaited(_loadLegacyLists(live));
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
    if (mounted) {
      setState(() {
        _statusBanner = label;
        _statusBannerIsError = false;
      });
    }
  }

  Future<void> _handleEnableOneStep(NativeCalendarSyncService sync, S s) async {
    setState(() {
      _statusBanner = null;
      _statusBannerIsError = false;
    });
    final ok = await sync.enableOneStep();
    if (!mounted) return;
    if (ok) {
      playHaptic(HapticEffect.success);
      setState(() {
        _statusBanner = s.tr(
          '已在系统日历中创建「${sync.calendarTitle}」并完成同步',
          'Created "${sync.calendarTitle}" in your device calendar and synced',
        );
        _statusBannerIsError = false;
      });
    } else {
      playHaptic(HapticEffect.warning);
    }
  }

  Future<void> _handleSyncNow(NativeCalendarSyncService sync, S s) async {
    setState(() {
      _statusBanner = null;
      _statusBannerIsError = false;
    });
    final ok = await sync.syncNow(silent: false);
    if (!mounted) return;
    if (ok) {
      playHaptic(HapticEffect.success);
      setState(() {
        _statusBanner = s.tr('双向同步已完成', 'Two-way sync completed');
        _statusBannerIsError = false;
      });
    }
  }

  Future<void> _handleDisable(BuildContext context, NativeCalendarSyncService sync, S s) async {
    final confirmed = await showLiquidGlassSheet<bool>(
      context: context,
      detents: const <double>[0.36],
      builder: (sheetContext) => ShellSheetBody(
        title: s.tr('停用系统日历同步？', 'Turn off calendar sync?'),
        actions: <Widget>[
          PrimaryActionPill(
            label: s.tr('取消', 'Cancel'),
            secondary: true,
            expand: true,
            onPressed: () => Navigator.of(sheetContext).pop(false),
          ),
          PrimaryActionPill(
            label: s.tr('停用并移除', 'Turn off & remove'),
            expand: true,
            onPressed: () => Navigator.of(sheetContext).pop(true),
          ),
        ],
        children: <Widget>[
          Text(
            s.tr(
              '将会从手机系统日历中移除「${sync.calendarTitle}」日历并停止双向同步。BotSeat 中的日程数据不会受到影响。',
              'This removes the "${sync.calendarTitle}" calendar from your device and stops syncing. Your schedules inside BotSeat will stay intact.',
            ),
            style: BotSeatTheme.of(sheetContext).typography.secondary,
          ),
        ],
      ),
    );
    if (confirmed != true || !mounted) return;
    final ok = await sync.disableAndCleanup();
    if (!mounted) return;
    if (ok) {
      playHaptic(HapticEffect.success);
      setState(() {
        _statusBanner = s.tr('已停用并移除系统同步日历', 'Device calendar sync turned off');
        _statusBannerIsError = false;
      });
    }
  }

  String _friendlyErrorMessage(NativeCalendarSyncErrorCode code, S s) {
    return switch (code) {
      NativeCalendarSyncErrorCode.permissionDenied => s.tr(
          '需要系统日历访问权限才能创建双向同步日历，请在系统设置中开启权限。',
          'Calendar permission is required for two-way sync. Please allow access in system settings.',
        ),
      NativeCalendarSyncErrorCode.enterpriseDisabled => s.tr(
          '当前企业空间未开放系统日历同步功能。',
          'Calendar sync is disabled by your organization.',
        ),
      NativeCalendarSyncErrorCode.noCalendarSource => s.tr(
          '未在手机上找到可用的系统日历账户，请先在系统日历中启用本地或云端账户。',
          'No writable calendar account found on this device. Enable a calendar account in system settings first.',
        ),
      NativeCalendarSyncErrorCode.networkError => s.tr(
          '网络连接异常，请稍后点击「立即同步」重试。',
          'Network error. Please try syncing again later.',
        ),
      NativeCalendarSyncErrorCode.syncFailed => s.tr(
          '同步暂时未完成，请稍后重试。',
          'Sync could not be completed right now. Please try again.',
        ),
    };
  }

  String _formatLastSynced(DateTime? dt, S s) {
    if (dt == null) return s.tr('尚未同步', 'Not synced yet');
    final diff = DateTime.now().difference(dt.toLocal());
    if (diff.inSeconds < 60) return s.tr('刚刚同步', 'Just now');
    if (diff.inMinutes < 60) return s.tr('${diff.inMinutes} 分钟前', '${diff.inMinutes}m ago');
    if (diff.inHours < 24) return s.tr('${diff.inHours} 小时前', '${diff.inHours}h ago');
    final local = dt.toLocal();
    return '${local.month}/${local.day} ${local.hour.toString().padLeft(2, '0')}:${local.minute.toString().padLeft(2, '0')}';
  }

  Future<void> _createFeed(BuildContext context, LiveBackendService live) async {
    final s = S.of(context);
    final ctrl = TextEditingController(text: s.tr('个人日历订阅', 'Personal Calendar Feed'));
    final name = await showLiquidGlassSheet<String>(
      context: context,
      detents: const <double>[0.45],
      builder: (sheetContext) => ShellSheetBody(
        title: s.tr('创建只读订阅链接', 'Create Read-Only Feed'),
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
            placeholder: s.tr('例如：电脑日历订阅', 'e.g. Desktop Calendar Feed'),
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
        _legacyError = null;
      });
      await _loadLegacyLists(live);
    } catch (err) {
      if (mounted) setState(() => _legacyError = err.toString());
    }
  }

  Future<void> _deleteFeed(LiveBackendService live, String id) async {
    try {
      await live.deleteCalendarFeed(id);
      if (!mounted) return;
      await _loadLegacyLists(live);
    } catch (err) {
      if (mounted) setState(() => _legacyError = err.toString());
    }
  }

  Future<void> _createSyncAccount(BuildContext context, LiveBackendService live) async {
    final s = S.of(context);
    final ctrl = TextEditingController(text: s.tr('桌面日历', 'Desktop Calendar'));
    var writable = true;
    final payload = await showLiquidGlassSheet<({String label, bool writable})>(
      context: context,
      detents: const <double>[0.52],
      builder: (sheetContext) => StatefulBuilder(
        builder: (sheetContext, setSheetState) => ShellSheetBody(
          title: s.tr('创建其他设备同步账号', 'Add Other Device Account'),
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
              label: s.tr('设备备注', 'Device label'),
              placeholder: s.tr('例如：Mac 日历', 'e.g. Mac Calendar'),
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
        _legacyError = null;
      });
      await _loadLegacyLists(live);
    } catch (err) {
      if (mounted) setState(() => _legacyError = err.toString());
    }
  }

  Future<void> _deleteSyncAccount(LiveBackendService live, String id) async {
    try {
      await live.deleteCalendarSyncAccount(id);
      if (!mounted) return;
      await _loadLegacyLists(live);
    } catch (err) {
      if (mounted) setState(() => _legacyError = err.toString());
    }
  }

  Widget _buildOneStepHeroCard(
    BuildContext context, {
    required S s,
    required bool busy,
    required bool permissionDenied,
    required VoidCallback onEnable,
    required VoidCallback onOpenSettings,
  }) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Container(
      padding: const EdgeInsets.all(20),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(BotSeatMetrics.cardRadius),
        border: Border.all(color: p.hairline, width: 0.75),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            children: <Widget>[
              Container(
                width: 44,
                height: 44,
                decoration: BoxDecoration(
                  color: p.text.withValues(alpha: p.isDark ? 0.12 : 0.06),
                  borderRadius: BorderRadius.circular(12),
                ),
                child: Icon(BotSeatIcons.calendar, size: 22, color: p.text),
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      s.tr('与手机日历双向同步', 'Sync with Device Calendar'),
                      style: theme.typography.rowTitle.copyWith(fontSize: 17),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      s.tr('一步授权，自动建历并双向回写', 'One tap to create & sync two-way'),
                      style: theme.typography.caption,
                    ),
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          Text(
            s.tr(
              '开启后将在手机自带日历中自动创建「BotSeat」专属日历，待办与日程自动同步；在系统日历中直接新建、修改时间或删除，也会自动回写到 BotSeat。',
              'Creates a dedicated "BotSeat" calendar in your phone\'s Calendar app. New events, edits, and deletions made there automatically sync back to BotSeat.',
            ),
            style: theme.typography.secondary,
          ),
          const SizedBox(height: 14),
          _BenefitLine(
            icon: BotSeatIcons.checkCircle,
            text: s.tr('无需手动复制链接或配置账号密码', 'No manual URLs, passwords, or setup steps'),
          ),
          const SizedBox(height: 8),
          _BenefitLine(
            icon: BotSeatIcons.swapHoriz,
            text: s.tr('系统日历修改自动回写，随时可一键停用清理', 'Two-way write-back, removable in one tap anytime'),
          ),
          const SizedBox(height: 18),
          PrimaryActionPill(
            key: const ValueKey<String>('calendar-enable-one-step'),
            icon: BotSeatIcons.calendar,
            label: busy
                ? s.tr('正在创建双向日历…', 'Setting up calendar…')
                : s.tr('一键创建双向日历', 'Enable Two-Way Calendar'),
            expand: true,
            onPressed: busy ? null : onEnable,
          ),
          if (permissionDenied) ...<Widget>[
            const SizedBox(height: 10),
            PrimaryActionPill(
              key: const ValueKey<String>('calendar-open-app-settings'),
              icon: BotSeatIcons.gear,
              label: s.tr('前往系统设置开启日历权限', 'Open System Settings'),
              secondary: true,
              expand: true,
              onPressed: onOpenSettings,
            ),
          ],
        ],
      ),
    );
  }

  List<Widget> _buildOtherDevicesExpanded(BuildContext context, AppController controller, LiveBackendService live, S s) {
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

    final managedId = live.nativeCalendarSync.managedSyncAccountId;
    final otherDeviceAccounts = _accounts
        .where((a) => managedId == null || (a['id'] ?? '').toString() != managedId)
        .toList(growable: false);

    return <Widget>[
      if (_legacyError != null) ShellNotice(tone: NoticeTone.danger, message: _legacyError!),
      if (createdFeedUrl.isNotEmpty)
        GroupedSection(
          header: s.tr('新建的订阅链接（仅展示一次）', 'New Feed URL (shown once)'),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.copy,
              title: s.tr('复制订阅链接', 'Copy subscription URL'),
              subtitle: createdFeedUrl,
              onTap: () => unawaited(_copy(createdFeedUrl, s.tr('已复制订阅链接', 'Copied feed URL'))),
            ),
          ],
        ),
      if (createdPassword.isNotEmpty)
        GroupedSection(
          header: s.tr('新建的同步凭据（仅展示一次）', 'New Sync Credentials (shown once)'),
          children: <Widget>[
            if (createdCaldavUrl.isNotEmpty)
              GroupedRow(
                icon: BotSeatIcons.globe,
                title: s.tr('服务器地址', 'Server URL'),
                subtitle: createdCaldavUrl,
                onTap: () => unawaited(_copy(createdCaldavUrl, s.tr('已复制服务器地址', 'Copied server URL'))),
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
              onTap: () => unawaited(_copy(createdPassword, s.tr('已复制密码', 'Copied password'))),
            ),
          ],
        ),
      GroupedSection(
        header: s.tr('只读日历订阅（${_feeds.length}）', 'READ-ONLY FEEDS (${_feeds.length})'),
        children: <Widget>[
          if (_loadingLegacy && _feeds.isEmpty)
            GroupedRow(title: s.tr('正在加载…', 'Loading…'))
          else if (_feeds.isEmpty)
            GroupedRow(
              title: s.tr('暂无订阅链接', 'No feeds yet'),
              subtitle: s.tr('适用于在其他电脑或网页日历中只读查看', 'For read-only viewing in web or desktop calendars'),
            )
          else
            for (final f in _feeds)
              GroupedRow(
                title: (f['name'] ?? s.tr('未命名订阅', 'Untitled feed')).toString(),
                subtitle: s.tr('只读订阅', 'Read-only feed'),
                trailing: InlineCapsuleButton(
                  label: s.tr('撤销', 'Revoke'),
                  outlined: true,
                  onPressed: () => unawaited(_deleteFeed(live, (f['id'] ?? '').toString())),
                ),
              ),
          GroupedRow(
            key: const ValueKey<String>('calendar-create-feed'),
            icon: BotSeatIcons.plus,
            title: s.tr('创建只读订阅链接', 'Create Read-Only Feed'),
            showChevron: true,
            onTap: () => unawaited(_createFeed(context, live)),
          ),
        ],
      ),
      GroupedSection(
        header: s.tr('其他设备双向账号（${otherDeviceAccounts.length}）', 'OTHER DEVICE ACCOUNTS (${otherDeviceAccounts.length})'),
        children: <Widget>[
          if (_loadingLegacy && otherDeviceAccounts.isEmpty)
            GroupedRow(title: s.tr('正在加载…', 'Loading…'))
          else if (otherDeviceAccounts.isEmpty)
            GroupedRow(
              title: s.tr('暂无其他设备账号', 'No other device accounts yet'),
              subtitle: s.tr('用于在电脑端第三方日历软件中手动配置同步', 'For manual setup in third-party desktop calendar apps'),
            )
          else
            for (final a in otherDeviceAccounts)
              GroupedRow(
                title: (a['label'] ?? a['username'] ?? s.tr('同步设备', 'Synced device')).toString(),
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
            title: s.tr('添加其他设备同步账号', 'Add Other Device Account'),
            showChevron: true,
            onTap: () => unawaited(_createSyncAccount(context, live)),
          ),
        ],
      ),
    ];
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);

    if (controller.isLive && live != null) {
      final sync = live.nativeCalendarSync;
      return AnimatedBuilder(
        animation: sync,
        builder: (context, _) {
          final errCode = sync.errorCode;
          final permissionDenied = sync.permissionStatus == NativeCalendarPermissionStatus.denied ||
              errCode == NativeCalendarSyncErrorCode.permissionDenied;

          return ShellPage(
            key: const ValueKey<String>('calendar-settings-screen'),
            title: s.tr('日历同步', 'Calendar Sync'),
            children: <Widget>[
              if (errCode != null)
                ShellNotice(
                  tone: NoticeTone.danger,
                  message: _friendlyErrorMessage(errCode, s),
                )
              else if (_statusBanner != null)
                ShellNotice(
                  tone: _statusBannerIsError ? NoticeTone.danger : NoticeTone.info,
                  message: _statusBanner!,
                ),
              if (!sync.enabled)
                _buildOneStepHeroCard(
                  context,
                  s: s,
                  busy: sync.busy,
                  permissionDenied: permissionDenied,
                  onEnable: () => unawaited(_handleEnableOneStep(sync, s)),
                  onOpenSettings: () => unawaited(sync.openAppSettings()),
                )
              else ...<Widget>[
                GroupedSection(
                  header: s.tr('本机系统日历', 'DEVICE CALENDAR'),
                  children: <Widget>[
                    GroupedRow(
                      key: const ValueKey<String>('calendar-active-status'),
                      icon: BotSeatIcons.checkCircle,
                      title: sync.calendarTitle,
                      subtitle: sync.syncing
                          ? s.tr('正在与系统日历双向同步…', 'Syncing with device calendar…')
                          : s.tr(
                              '已同步 ${sync.syncedEventCount} 项日程 · ${_formatLastSynced(sync.lastSyncedAt, s)}',
                              '${sync.syncedEventCount} events synced · ${_formatLastSynced(sync.lastSyncedAt, s)}',
                            ),
                      trailing: StatusPill(
                        label: s.tr('双向同步', 'Two-way'),
                        tone: StatusTone.success,
                      ),
                    ),
                    GroupedRow(
                      key: const ValueKey<String>('calendar-sync-now'),
                      icon: BotSeatIcons.refresh,
                      title: sync.syncing ? s.tr('正在同步…', 'Syncing…') : s.tr('立即同步', 'Sync Now'),
                      subtitle: s.tr('立刻拉取最新日程并回写系统日历中的修改', 'Pull latest schedules and push local edits'),
                      onTap: (sync.syncing || sync.busy) ? null : () => unawaited(_handleSyncNow(sync, s)),
                    ),
                    GroupedRow(
                      key: const ValueKey<String>('calendar-open-system'),
                      icon: BotSeatIcons.calendar,
                      title: s.tr('打开系统日历', 'Open System Calendar'),
                      subtitle: s.tr('直接查看或编辑「${sync.calendarTitle}」中的日程', 'View or edit "${sync.calendarTitle}" events'),
                      showChevron: true,
                      onTap: () => unawaited(sync.openSystemCalendar()),
                    ),
                    if (permissionDenied)
                      GroupedRow(
                        key: const ValueKey<String>('calendar-open-app-settings'),
                        icon: BotSeatIcons.gear,
                        title: s.tr('前往系统设置开启日历权限', 'Open System Settings'),
                        showChevron: true,
                        onTap: () => unawaited(sync.openAppSettings()),
                      ),
                  ],
                ),
                GroupedSection(
                  header: s.tr('同步范围', 'SYNC OPTIONS'),
                  children: <Widget>[
                    GroupedRow(
                      key: const ValueKey<String>('calendar-include-routines'),
                      icon: BotSeatIcons.clock,
                      title: s.tr('包含定时任务', 'Include Routines'),
                      subtitle: s.tr('将机器人周期性执行的定时任务也同步到系统日历', 'Also show recurring bot routines in system calendar'),
                      trailing: CapsuleToggle(
                        value: sync.includeRoutines,
                        onChanged: sync.busy ? null : (v) => unawaited(sync.setIncludeRoutines(v)),
                      ),
                    ),
                  ],
                ),
                GroupedSection(
                  children: <Widget>[
                    GroupedRow(
                      key: const ValueKey<String>('calendar-disable-sync'),
                      icon: BotSeatIcons.trash,
                      title: sync.busy ? s.tr('正在停用…', 'Turning off…') : s.tr('停用并移除同步日历', 'Turn Off & Remove Calendar'),
                      subtitle: s.tr('移除手机系统中的「${sync.calendarTitle}」日历并停止同步', 'Remove "${sync.calendarTitle}" from your phone'),
                      destructive: true,
                      onTap: sync.busy ? null : () => unawaited(_handleDisable(context, sync, s)),
                    ),
                  ],
                ),
              ],
              GroupedSection(
                children: <Widget>[
                  GroupedRow(
                    key: const ValueKey<String>('calendar-other-devices-toggle'),
                    icon: BotSeatIcons.display,
                    title: s.tr('其他设备同步', 'Sync on Other Devices'),
                    subtitle: s.tr('在电脑或第三方日历应用中手动连接', 'Connect manually on desktop or other calendar apps'),
                    trailing: Icon(
                      _showOtherDevices ? BotSeatIcons.chevronUp : BotSeatIcons.chevronDown,
                      size: 16,
                      color: BotSeatTheme.of(context).palette.muted,
                    ),
                    onTap: () => _toggleOtherDevices(live),
                  ),
                ],
              ),
              if (_showOtherDevices) ..._buildOtherDevicesExpanded(context, controller, live, s),
            ],
          );
        },
      );
    }

    // Preview / offline mode: same clean one-step UI without protocol jargon.
    return ShellPage(
      key: const ValueKey<String>('calendar-settings-screen'),
      title: s.tr('日历同步', 'Calendar Sync'),
      children: <Widget>[
        if (!_previewEnabled)
          _buildOneStepHeroCard(
            context,
            s: s,
            busy: false,
            permissionDenied: false,
            onEnable: () {
              playHaptic(HapticEffect.success);
              setState(() => _previewEnabled = true);
            },
            onOpenSettings: () {},
          )
        else ...<Widget>[
          GroupedSection(
            header: s.tr('本机系统日历', 'DEVICE CALENDAR'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('calendar-active-status'),
                icon: BotSeatIcons.checkCircle,
                title: 'BotSeat',
                subtitle: s.tr('已同步 8 项日程 · 刚刚同步', '8 events synced · Just now'),
                trailing: StatusPill(
                  label: s.tr('双向同步', 'Two-way'),
                  tone: StatusTone.success,
                ),
              ),
              GroupedRow(
                key: const ValueKey<String>('calendar-sync-now'),
                icon: BotSeatIcons.refresh,
                title: s.tr('立即同步', 'Sync Now'),
                subtitle: s.tr('立刻拉取最新日程并回写系统日历中的修改', 'Pull latest schedules and push local edits'),
                onTap: () => playHaptic(HapticEffect.success),
              ),
              GroupedRow(
                key: const ValueKey<String>('calendar-open-system'),
                icon: BotSeatIcons.calendar,
                title: s.tr('打开系统日历', 'Open System Calendar'),
                showChevron: true,
                onTap: () {},
              ),
            ],
          ),
          GroupedSection(
            header: s.tr('同步范围', 'SYNC OPTIONS'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('calendar-include-routines'),
                icon: BotSeatIcons.clock,
                title: s.tr('包含定时任务', 'Include Routines'),
                trailing: CapsuleToggle(
                  value: _previewIncludeRoutines,
                  onChanged: (v) => setState(() => _previewIncludeRoutines = v),
                ),
              ),
            ],
          ),
          GroupedSection(
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('calendar-disable-sync'),
                icon: BotSeatIcons.trash,
                title: s.tr('停用并移除同步日历', 'Turn Off & Remove Calendar'),
                destructive: true,
                onTap: () => setState(() => _previewEnabled = false),
              ),
            ],
          ),
        ],
        GroupedSection(
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('calendar-other-devices-toggle'),
              icon: BotSeatIcons.display,
              title: s.tr('其他设备同步', 'Sync on Other Devices'),
              subtitle: s.tr('在电脑或第三方日历应用中手动连接', 'Connect manually on desktop or other calendar apps'),
              trailing: Icon(
                _showOtherDevices ? BotSeatIcons.chevronUp : BotSeatIcons.chevronDown,
                size: 16,
                color: BotSeatTheme.of(context).palette.muted,
              ),
              onTap: () => _toggleOtherDevices(null),
            ),
          ],
        ),
        if (_showOtherDevices)
          GroupedSection(
            header: s.tr('其他设备连接方式', 'OTHER DEVICES'),
            children: <Widget>[
              GroupedRow(
                title: s.tr('只读订阅链接', 'Read-only subscription link'),
                subtitle: s.tr('登录后可创建供电脑或网页日历使用的订阅链接', 'Sign in to create subscription links for desktop or web calendars'),
              ),
              GroupedRow(
                title: s.tr('其他设备双向账号', 'Other device two-way account'),
                subtitle: s.tr('登录后可为第三方日历软件生成独立同步凭据', 'Sign in to generate credentials for third-party calendar apps'),
              ),
            ],
          ),
      ],
    );
  }
}

class _BenefitLine extends StatelessWidget {
  const _BenefitLine({required this.icon, required this.text});

  final IconData icon;
  final String text;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: Icon(icon, size: 15, color: theme.palette.muted),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: Text(text, style: theme.typography.caption),
        ),
      ],
    );
  }
}
