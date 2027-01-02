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
  static const List<String> _eventSources = <String>[
    'webhook',
    'email',
    'plugin',
    'github',
    'slack',
    'linear',
    'sentry',
    'pagerduty',
    'microsoftTeams',
  ];

  static const List<String> _slackMatchKinds = <String>['mention', 'message', 'keyword', 'reaction'];
  static const List<String> _linearCases = <String>['issueCreated', 'statusChanged', 'endOfCycle'];
  static const List<String> _sentryCases = <String>[
    'issueAny',
    'issueCreated',
    'issueResolved',
    'issueAssigned',
    'issueArchived',
    'issueUnresolved',
  ];
  static const List<String> _pagerdutyCases = <String>[
    'incidentAny',
    'incidentTriggered',
    'incidentAcknowledged',
    'incidentResolved',
    'incidentEscalated',
  ];

  final TextEditingController _title = TextEditingController();
  final TextEditingController _expr = TextEditingController(text: '0 9 * * 1-5');
  final TextEditingController _prompt = TextEditingController();

  // Event trigger fields
  String _eventSource = 'webhook';
  bool _attachWebhookToSchedule = false;
  Map<String, dynamic>? _existingTriggerConfig;

  // Email
  final TextEditingController _emailInbox = TextEditingController();
  final TextEditingController _emailFrom = TextEditingController();
  bool _emailRequireAuth = true;

  // Plugin
  final TextEditingController _pluginKey = TextEditingController();
  final TextEditingController _pluginAccountKey = TextEditingController();
  final TextEditingController _pluginEvents = TextEditingController();
  final TextEditingController _pluginResources = TextEditingController();
  final TextEditingController _pluginActors = TextEditingController();
  bool _pluginAllMessages = false;

  // GitHub
  final TextEditingController _githubRepo = TextEditingController();
  final TextEditingController _githubEvents = TextEditingController(text: 'pr-opened, review-requested');
  final TextEditingController _githubPr = TextEditingController();
  final TextEditingController _githubBranch = TextEditingController();
  final TextEditingController _githubAllowlist = TextEditingController();

  // Slack
  final TextEditingController _slackChannel = TextEditingController(text: '*');
  String _slackMatchKind = 'mention';
  final TextEditingController _slackKeyword = TextEditingController();
  final TextEditingController _slackEmoji = TextEditingController();
  bool _slackBySelf = false;

  // Linear / Sentry / PagerDuty
  String _linearCase = 'issueCreated';
  final TextEditingController _linearTeamIds = TextEditingController();
  final TextEditingController _linearProjectIds = TextEditingController();
  final TextEditingController _linearStatusIds = TextEditingController();
  final TextEditingController _linearCycleIds = TextEditingController();

  String _sentryCase = 'issueCreated';
  final TextEditingController _sentryProjectIds = TextEditingController();

  String _pagerdutyCase = 'incidentTriggered';
  final TextEditingController _pagerdutyServiceIds = TextEditingController();

  // Microsoft Teams
  final TextEditingController _teamsTenantId = TextEditingController();
  final TextEditingController _teamsTeamIds = TextEditingController();
  final TextEditingController _teamsChannelIds = TextEditingController();
  final TextEditingController _teamsContains = TextEditingController();
  bool _teamsIsRegex = false;
  bool _teamsBlockUnauth = false;

  String _trigger = 'cron';
  String? _selectedBotId;
  String? _activeRoutineId;
  RoutineWebhookDetail? _webhookDetail;
  bool _loadingWebhook = false;
  bool _revealSecret = false;
  bool _rotating = false;
  String? _copiedNotice;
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
    _activeRoutineId = widget.routineId;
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

  static List<String> _splitCsv(String raw) =>
      raw.split(RegExp(r'[\r\n,]+')).map((e) => e.trim()).where((e) => e.isNotEmpty).toList(growable: false);

  static String _joinList(Object? value) {
    if (value is! List) return '';
    return value.map((e) => e.toString().trim()).where((e) => e.isNotEmpty).join(', ');
  }

  void _applyEventTrigger(Map<String, dynamic>? cfg) {
    _existingTriggerConfig = cfg;
    final listeners = LiveBackendService.extractEventListeners(cfg);
    final hasWebhook = LiveBackendService.routineTriggerHasWebhook(cfg);
    _attachWebhookToSchedule = _trigger != 'event' && hasWebhook;
    if (listeners.isEmpty) {
      _eventSource = 'webhook';
      return;
    }
    final primary = listeners.first;
    final t = (primary['type'] ?? 'webhook').toString();
    _eventSource = _eventSources.contains(t) ? t : (t == 'origin' ? 'github' : 'webhook');
    switch (_eventSource) {
      case 'email':
        _emailInbox.text = (primary['inbox'] ?? '').toString();
        _emailFrom.text = _joinList(primary['from']);
        _emailRequireAuth = primary['requireAuthPass'] != false;
      case 'plugin':
        _pluginKey.text = (primary['plugin'] ?? '').toString();
        _pluginAccountKey.text = (primary['accountKey'] ?? '').toString();
        _pluginEvents.text = _joinList(primary['events']);
        _pluginResources.text = _joinList(primary['resourceIds']);
        _pluginActors.text = _joinList(primary['actors']);
        _pluginAllMessages = primary['allMessages'] == true;
      case 'github':
        _githubRepo.text = (primary['repo'] ?? '').toString();
        final evs = _joinList(primary['events']);
        _githubEvents.text = evs.isNotEmpty ? evs : 'pr-opened, review-requested';
        _githubPr.text = primary['pr'] != null ? '${primary['pr']}' : '';
        _githubBranch.text = (primary['ciBranch'] ?? '').toString();
        _githubAllowlist.text = _joinList(primary['userAllowlist']);
      case 'slack':
        _slackChannel.text = (primary['channel'] ?? '*').toString();
        final match = primary['match'] is Map ? primary['match'] as Map : const <dynamic, dynamic>{};
        final kind = (match['kind'] ?? 'mention').toString();
        _slackMatchKind = _slackMatchKinds.contains(kind) ? kind : 'mention';
        _slackKeyword.text = (match['keyword'] ?? '').toString();
        _slackEmoji.text = _joinList(match['emoji']);
        _slackBySelf = match['bySelf'] == true;
      case 'linear':
        final ev = primary['event'] is Map ? primary['event'] as Map : const <dynamic, dynamic>{};
        final c = (ev['case'] ?? 'issueCreated').toString();
        _linearCase = _linearCases.contains(c) ? c : 'issueCreated';
        _linearTeamIds.text = _joinList(primary['teamIds']);
        _linearProjectIds.text = _joinList(primary['projectIds']);
        _linearStatusIds.text = _joinList(ev['statusIds']);
        _linearCycleIds.text = _joinList(ev['cycleIds']);
      case 'sentry':
        final ev = primary['event'] is Map ? primary['event'] as Map : const <dynamic, dynamic>{};
        final c = (ev['case'] ?? 'issueCreated').toString();
        _sentryCase = _sentryCases.contains(c) ? c : 'issueCreated';
        _sentryProjectIds.text = _joinList(primary['projectIds']);
      case 'pagerduty':
        final ev = primary['event'] is Map ? primary['event'] as Map : const <dynamic, dynamic>{};
        final c = (ev['case'] ?? 'incidentTriggered').toString();
        _pagerdutyCase = _pagerdutyCases.contains(c) ? c : 'incidentTriggered';
        _pagerdutyServiceIds.text = _joinList(primary['serviceIds']);
      case 'microsoftTeams':
        _teamsTenantId.text = (primary['tenantId'] ?? '').toString();
        _teamsTeamIds.text = _joinList(primary['teamIds']);
        _teamsChannelIds.text = _joinList(primary['channelIds']);
        _teamsContains.text = (primary['messageContains'] ?? '').toString();
        _teamsIsRegex = primary['messageContainsIsRegex'] == true;
        _teamsBlockUnauth = primary['blockUnauthenticatedTeamsUsers'] == true;
    }
  }

  void _applyRoutine(RoutineItem item) {
    _title.text = item.title.en;
    _trigger = item.scheduleKind;
    if (item.scheduleKind == 'cron' && item.cronExpression != null && item.cronExpression!.isNotEmpty) {
      _expr.text = item.cronExpression!;
    } else if (item.scheduleKind == 'interval' && item.intervalSeconds != null) {
      _expr.text = '${item.intervalSeconds}';
    } else if (item.scheduleKind != 'event' && item.schedule.en.isNotEmpty) {
      _expr.text = item.schedule.en;
    }
    if (item.prompt.isNotEmpty) {
      _prompt.text = item.prompt;
    }
    if (item.botId.isNotEmpty) {
      _selectedBotId = item.botId;
    }
    _applyEventTrigger(item.triggerConfig);
  }

  Future<void> _loadWebhook(LiveBackendService live, String routineId) async {
    setState(() => _loadingWebhook = true);
    try {
      final wh = await live.fetchRoutineWebhook(routineId);
      if (mounted) setState(() => _webhookDetail = wh);
    } finally {
      if (mounted) setState(() => _loadingWebhook = false);
    }
  }

  Future<void> _loadDetail(LiveBackendService live, String routineId) async {
    try {
      final detail = await live.fetchRoutineDetail(routineId);
      if (!mounted || detail == null) return;
      setState(() => _applyRoutine(detail));
      if (detail.scheduleKind == 'event' || LiveBackendService.routineTriggerHasWebhook(detail.triggerConfig)) {
        await _loadWebhook(live, routineId);
      }
    } catch (_) {}
  }

  Map<String, dynamic> _buildEventTriggerPayload() {
    switch (_eventSource) {
      case 'webhook':
        return <String, dynamic>{'type': 'webhook'};
      case 'email':
        final from = _splitCsv(_emailFrom.text);
        return <String, dynamic>{
          'type': 'email',
          'inbox': _emailInbox.text.trim().toLowerCase(),
          if (from.isNotEmpty) 'from': from,
          'requireAuthPass': _emailRequireAuth,
        };
      case 'plugin':
        final events = _splitCsv(_pluginEvents.text);
        final resources = _splitCsv(_pluginResources.text);
        final actors = _splitCsv(_pluginActors.text);
        final ak = _pluginAccountKey.text.trim();
        return <String, dynamic>{
          'type': 'plugin',
          'plugin': _pluginKey.text.trim(),
          if (ak.isNotEmpty) 'accountKey': ak,
          if (events.isNotEmpty) 'events': events,
          if (_pluginAllMessages)
            'allMessages': true
          else ...<String, dynamic>{
            if (resources.isNotEmpty) 'resourceIds': resources,
            if (actors.isNotEmpty) 'actors': actors,
          },
        };
      case 'github':
        final events = _splitCsv(_githubEvents.text);
        final pr = int.tryParse(_githubPr.text.trim());
        final branch = _githubBranch.text.trim();
        final allowlist = _splitCsv(_githubAllowlist.text);
        return <String, dynamic>{
          'type': 'github',
          'repo': _githubRepo.text.trim(),
          'events': events.isNotEmpty ? events : <String>['pr-opened'],
          if (pr != null && pr > 0) 'pr': pr,
          if (branch.isNotEmpty) 'ciBranch': branch,
          if (allowlist.isNotEmpty) 'userAllowlist': allowlist,
        };
      case 'slack':
        final match = <String, dynamic>{'kind': _slackMatchKind};
        if (_slackMatchKind == 'keyword') {
          match['keyword'] = _slackKeyword.text.trim();
        } else if (_slackMatchKind == 'reaction') {
          final emoji = _splitCsv(_slackEmoji.text);
          if (emoji.isNotEmpty) match['emoji'] = emoji;
          if (_slackBySelf) match['bySelf'] = true;
        }
        return <String, dynamic>{
          'type': 'slack',
          'channel': _slackChannel.text.trim().isEmpty ? '*' : _slackChannel.text.trim(),
          'match': match,
        };
      case 'linear':
        final ev = <String, dynamic>{'case': _linearCase};
        if (_linearCase == 'statusChanged') {
          ev['statusIds'] = _splitCsv(_linearStatusIds.text);
        } else if (_linearCase == 'endOfCycle') {
          ev['cycleIds'] = _splitCsv(_linearCycleIds.text);
        }
        return <String, dynamic>{
          'type': 'linear',
          'event': ev,
          'teamIds': _splitCsv(_linearTeamIds.text),
          'projectIds': _splitCsv(_linearProjectIds.text),
        };
      case 'sentry':
        return <String, dynamic>{
          'type': 'sentry',
          'event': <String, dynamic>{'case': _sentryCase},
          'projectIds': _splitCsv(_sentryProjectIds.text),
        };
      case 'pagerduty':
        return <String, dynamic>{
          'type': 'pagerduty',
          'event': <String, dynamic>{'case': _pagerdutyCase},
          'serviceIds': _splitCsv(_pagerdutyServiceIds.text),
        };
      case 'microsoftTeams':
        return <String, dynamic>{
          'type': 'microsoftTeams',
          'tenantId': _teamsTenantId.text.trim(),
          'teamIds': _splitCsv(_teamsTeamIds.text),
          'channelIds': _splitCsv(_teamsChannelIds.text),
          'messageContains': _teamsContains.text,
          'messageContainsIsRegex': _teamsIsRegex,
          'blockUnauthenticatedTeamsUsers': _teamsBlockUnauth,
        };
      default:
        return <String, dynamic>{'type': 'webhook'};
    }
  }

  Map<String, dynamic> _buildTriggerConfigPayload() {
    if (_trigger == 'event') {
      return _buildEventTriggerPayload();
    }
    final nonWebhook = LiveBackendService.extractEventListeners(_existingTriggerConfig)
        .where((l) => (l['type'] ?? '').toString() != 'webhook')
        .toList();
    if (!_attachWebhookToSchedule && nonWebhook.isEmpty) {
      return <String, dynamic>{};
    }
    final listeners = <Map<String, dynamic>>[
      if (_trigger == 'cron')
        for (final c in _expr.text.split(RegExp(r'[\r\n]+')).map((e) => e.trim()).where((e) => e.isNotEmpty))
          <String, dynamic>{'type': 'cron', 'schedule': c},
      ...nonWebhook,
      if (_attachWebhookToSchedule) <String, dynamic>{'type': 'webhook'},
    ];
    return listeners.length == 1 ? listeners.first : <String, dynamic>{'type': 'group', 'listeners': listeners};
  }

  bool get _wantsWebhook =>
      (_trigger == 'event' && _eventSource == 'webhook') || (_trigger != 'event' && _attachWebhookToSchedule);

  String _maskSecret(String raw) {
    if (raw.length <= 10) return '••••••••';
    return '${raw.substring(0, 6)}••••••••${raw.substring(raw.length - 4)}';
  }

  Future<void> _copyText(String value, String notice) async {
    await Clipboard.setData(ClipboardData(text: value));
    playHaptic(HapticEffect.success);
    if (!mounted) return;
    setState(() => _copiedNotice = notice);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted && _copiedNotice == notice) {
        setState(() => _copiedNotice = null);
      }
    });
  }

  Future<void> _rotateWebhook(LiveBackendService live) async {
    final rid = _activeRoutineId;
    if (rid == null || _rotating) return;
    final s = S.of(context);
    final ok = await showShellConfirmSheet(
      context,
      title: s.tr('轮换 Webhook 密钥？', 'Rotate Webhook Secret?'),
      message: s.tr(
        '旧密钥将立即失效，已配置的外部服务或本地脚本需要更新为新密钥。',
        'The current Bearer key will stop working immediately. Update external services or scripts with the new key.',
      ),
      confirmLabel: s.tr('确认轮换', 'Rotate'),
      destructive: true,
    );
    if (!ok || !mounted) return;
    setState(() {
      _rotating = true;
      _error = null;
    });
    try {
      final rotated = await live.rotateRoutineWebhook(rid);
      if (mounted) {
        setState(() {
          _webhookDetail = rotated;
          _revealSecret = true;
          _copiedNotice = s.tr('已生成新的 Webhook 密钥', 'Generated new webhook secret');
        });
      }
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _rotating = false);
    }
  }

  Future<void> _deleteRoutine(AppController controller, LiveBackendService? live) async {
    final rid = _activeRoutineId;
    if (rid == null) return;
    final s = S.of(context);
    final ok = await showShellConfirmSheet(
      context,
      title: s.tr('删除此例行任务？', 'Delete this routine?'),
      message: s.tr('删除后将不再自动运行，且无法撤销。', 'This routine will stop running and cannot be undone.'),
      confirmLabel: s.tr('删除', 'Delete'),
      destructive: true,
    );
    if (!ok || !mounted) return;
    try {
      if (controller.isLive && live != null) {
        await live.deleteRoutine(rid);
      }
      if (mounted) await Navigator.of(context).maybePop();
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    }
  }

  Future<void> _save(AppController controller, LiveBackendService? live) async {
    final s = S.of(context);
    final name = _title.text.trim();
    final expr = _expr.text.trim();
    final prompt = _prompt.text.trim();
    final botId = _selectedBotId ?? widget.botId ?? controller.bots.firstOrNull?.id ?? '';
    final triggerConfig = _buildTriggerConfigPayload();

    if (!controller.isLive || live == null) {
      if (name.isNotEmpty && botId.isNotEmpty) {
        final existing =
            _activeRoutineId == null ? null : controller.routines.where((r) => r.id == _activeRoutineId).firstOrNull;
        final intervalSecs = _trigger == 'interval' ? int.tryParse(expr) : null;
        final eventSummary = LiveBackendService.describeRoutineEventTriggers(triggerConfig);
        final scheduleLabel = _trigger == 'event'
            ? (eventSummary ?? const LocalizedText('事件触发', 'Event trigger'))
            : (_trigger == 'interval' && intervalSecs != null && intervalSecs > 0
                ? LiveBackendService.formatRoutineInterval(intervalSecs)
                : LocalizedText.same(expr.isNotEmpty ? expr : '—'));
        controller.upsertRoutine(
          RoutineItem(
            id: _activeRoutineId ?? 'rt-local-${DateTime.now().microsecondsSinceEpoch}',
            botId: botId,
            botName: controller.botById(botId)?.name,
            title: LocalizedText.same(name),
            schedule: scheduleLabel,
            scheduleKind: _trigger,
            cronExpression: _trigger == 'cron' ? expr : null,
            intervalSeconds: intervalSecs,
            triggerConfig: triggerConfig.isEmpty ? null : triggerConfig,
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
    if (_trigger == 'interval' && (intervalSecs == null || intervalSecs < 300)) {
      setState(() => _error = s.tr('请输入至少 300 秒的有效间隔', 'Please enter a valid interval (at least 300 seconds)'));
      return;
    }

    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final isNew = _activeRoutineId == null;
      final saved = await live.saveRoutine(
        routineId: _activeRoutineId,
        botId: botId,
        name: name,
        prompt: prompt,
        scheduleKind: _trigger,
        cronExpression: _trigger == 'cron' ? expr : null,
        intervalSeconds: intervalSecs,
        triggerConfig: triggerConfig,
      );
      if (saved != null) {
        _activeRoutineId = saved.id;
        _existingTriggerConfig = saved.triggerConfig;
      }
      if (isNew && _wantsWebhook && _activeRoutineId != null && mounted) {
        await _loadWebhook(live, _activeRoutineId!);
        if (mounted) {
          setState(() {
            _copiedNotice = s.tr('已保存并生成 Webhook 凭据，可在下方复制', 'Saved and generated Webhook credentials below');
          });
        }
        return;
      }
      if (mounted) await Navigator.of(context).maybePop();
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  String _eventSourceLabel(String source, S s) => switch (source) {
        'webhook' => 'Webhook',
        'email' => s.tr('邮件触发', 'Email'),
        'plugin' => s.tr('插件事件', 'Plugin'),
        'github' => 'GitHub',
        'slack' => 'Slack',
        'linear' => 'Linear',
        'sentry' => 'Sentry',
        'pagerduty' => 'PagerDuty',
        'microsoftTeams' => 'Teams',
        _ => source,
      };

  @override
  void dispose() {
    _title.dispose();
    _expr.dispose();
    _prompt.dispose();
    _emailInbox.dispose();
    _emailFrom.dispose();
    _pluginKey.dispose();
    _pluginAccountKey.dispose();
    _pluginEvents.dispose();
    _pluginResources.dispose();
    _pluginActors.dispose();
    _githubRepo.dispose();
    _githubEvents.dispose();
    _githubPr.dispose();
    _githubBranch.dispose();
    _githubAllowlist.dispose();
    _slackChannel.dispose();
    _slackKeyword.dispose();
    _slackEmoji.dispose();
    _linearTeamIds.dispose();
    _linearProjectIds.dispose();
    _linearStatusIds.dispose();
    _linearCycleIds.dispose();
    _sentryProjectIds.dispose();
    _pagerdutyServiceIds.dispose();
    _teamsTenantId.dispose();
    _teamsTeamIds.dispose();
    _teamsChannelIds.dispose();
    _teamsContains.dispose();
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
    final bearerToken = _webhookDetail?.bearerToken ?? '';
    final authHeader = _webhookDetail?.authorizationHeader ?? (bearerToken.isNotEmpty ? 'Bearer $bearerToken' : '');

    return ShellPage(
      title: _activeRoutineId == null ? s.tr('新建例行任务', 'New Routine') : s.tr('编辑例行任务', 'Edit Routine'),
      trailing: <Widget>[
        GlassTextCapsuleButton(
          key: const ValueKey<String>('routine-editor-save'),
          label: _saving ? s.tr('保存中…', 'Saving…') : s.save,
          onPressed: _saving ? null : () => unawaited(_save(controller, live)),
        ),
      ],
      children: <Widget>[
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        if (_copiedNotice != null) ShellNotice(tone: NoticeTone.info, message: _copiedNotice!),
        if (_activeRoutineId == null && bots.isNotEmpty)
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
        ShellTextField(
          label: s.tr('例行任务名称', 'ROUTINE NAME'),
          controller: _title,
          placeholder: s.tr('例如：邮件实时提醒', 'e.g. Realtime email alert'),
        ),
        ShellTextField(
          label: s.tr('执行指令', 'PROMPT'),
          controller: _prompt,
          placeholder: s.tr('描述每次触发时机器人需要执行的内容', 'Describe what the bot should do when triggered'),
          maxLines: 4,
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
        if (_trigger == 'cron' || _trigger == 'interval') ...<Widget>[
          ShellTextField(
            label: _trigger == 'cron' ? s.tr('Cron 表达式', 'CRON EXPRESSION') : s.tr('间隔（秒，至少 300）', 'INTERVAL (SECONDS, >= 300)'),
            controller: _expr,
            placeholder: _trigger == 'interval' ? '3600' : '0 9 * * 1-5',
            mono: true,
          ),
          GroupedSection(
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.globe,
                title: s.tr('同时允许 Webhook 触发', 'Also trigger via Webhook'),
                subtitle: s.tr('既按计划执行，也可由专属 Webhook 立即触发', 'Run on schedule and on Webhook POST'),
                trailing: CapsuleToggle(
                  value: _attachWebhookToSchedule,
                  onChanged: (v) => setState(() => _attachWebhookToSchedule = v),
                ),
              ),
            ],
          ),
        ],
        if (_trigger == 'event') ...<Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(s.tr('事件来源', 'EVENT SOURCE'), style: theme.typography.sectionHeader),
                const SizedBox(height: 6),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: <Widget>[
                    for (final source in _eventSources)
                      ChipPill(
                        key: ValueKey<String>('routine-event-source-$source'),
                        label: _eventSourceLabel(source, s),
                        selected: _eventSource == source,
                        onTap: () => setState(() => _eventSource = source),
                      ),
                  ],
                ),
              ],
            ),
          ),
          if (_eventSource == 'email') ...<Widget>[
            ShellTextField(
              label: s.tr('监听收件箱地址', 'INBOX EMAIL ADDRESS'),
              controller: _emailInbox,
              placeholder: 'alerts@example.com',
            ),
            ShellTextField(
              label: s.tr('仅匹配指定发件人（可选，支持 @域名）', 'FROM FILTER (OPTIONAL, @DOMAIN SUPPORTED)'),
              controller: _emailFrom,
              placeholder: 'boss@corp.com, @alerts.vendor.io',
            ),
            GroupedSection(
              children: <Widget>[
                GroupedRow(
                  title: s.tr('要求通过 DMARC / DKIM 校验', 'Require DMARC / DKIM pass'),
                  subtitle: s.tr('关闭后也接收未通过域鉴权的转发邮件', 'Turn off to accept unauthenticated forwards'),
                  trailing: CapsuleToggle(
                    value: _emailRequireAuth,
                    onChanged: (v) => setState(() => _emailRequireAuth = v),
                  ),
                ),
              ],
            ),
          ],
          if (_eventSource == 'plugin') ...<Widget>[
            ShellTextField(
              label: s.tr('插件标识（plugin）', 'PLUGIN KEY'),
              controller: _pluginKey,
              placeholder: 'whatsapp / signal / slack-stealth / dsh-web',
              mono: true,
            ),
            ShellTextField(
              label: s.tr('账号绑定键（accountKey，个人账号插件必填）', 'ACCOUNT KEY'),
              controller: _pluginAccountKey,
              placeholder: '24-char hex accountKey',
              mono: true,
            ),
            ShellTextField(
              label: s.tr('事件类型（逗号分隔）', 'EVENTS (COMMA SEPARATED)'),
              controller: _pluginEvents,
              placeholder: 'message.received',
              mono: true,
            ),
            GroupedSection(
              children: <Widget>[
                GroupedRow(
                  title: s.tr('监听该账号全部入站消息', 'Watch all incoming messages'),
                  trailing: CapsuleToggle(
                    value: _pluginAllMessages,
                    onChanged: (v) => setState(() => _pluginAllMessages = v),
                  ),
                ),
              ],
            ),
            if (!_pluginAllMessages) ...<Widget>[
              ShellTextField(
                label: s.tr('资源 ID（resourceIds，逗号分隔）', 'RESOURCE IDS'),
                controller: _pluginResources,
                placeholder: 'session-1, C01234567',
                mono: true,
              ),
              ShellTextField(
                label: s.tr('发送者 / 触发者（actors，逗号分隔）', 'ACTORS'),
                controller: _pluginActors,
                placeholder: 'U01234567',
                mono: true,
              ),
            ],
          ],
          if (_eventSource == 'github') ...<Widget>[
            ShellTextField(
              label: s.tr('GitHub 仓库（owner/repo）', 'GITHUB REPOSITORY'),
              controller: _githubRepo,
              placeholder: 'owner/repository',
              mono: true,
            ),
            ShellTextField(
              label: s.tr('监听事件（逗号分隔）', 'EVENTS (COMMA SEPARATED)'),
              controller: _githubEvents,
              placeholder: 'pr-opened, review-requested, ci-failed',
              mono: true,
            ),
            ShellTextField(
              label: s.tr('限定 PR 编号（可选）', 'PR NUMBER (OPTIONAL)'),
              controller: _githubPr,
              placeholder: '42',
              mono: true,
            ),
            ShellTextField(
              label: s.tr('CI 分支（ciBranch，监听 CI 时必填）', 'CI BRANCH'),
              controller: _githubBranch,
              placeholder: 'main',
              mono: true,
            ),
            ShellTextField(
              label: s.tr('允许的用户白名单（可选）', 'USER ALLOWLIST (OPTIONAL)'),
              controller: _githubAllowlist,
              placeholder: 'alice, bob',
            ),
          ],
          if (_eventSource == 'slack') ...<Widget>[
            ShellTextField(
              label: s.tr('Slack 频道（*、#channel 或 @dm）', 'SLACK CHANNEL'),
              controller: _slackChannel,
              placeholder: '*',
              mono: true,
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
              child: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: <Widget>[
                  for (final k in _slackMatchKinds)
                    ChipPill(
                      label: k,
                      selected: _slackMatchKind == k,
                      onTap: () => setState(() => _slackMatchKind = k),
                    ),
                ],
              ),
            ),
            if (_slackMatchKind == 'keyword')
              ShellTextField(
                label: s.tr('匹配关键词', 'KEYWORD'),
                controller: _slackKeyword,
                placeholder: 'incident',
              ),
            if (_slackMatchKind == 'reaction') ...<Widget>[
              ShellTextField(
                label: s.tr('表情名称（可选，逗号分隔）', 'EMOJI (OPTIONAL)'),
                controller: _slackEmoji,
                placeholder: 'eyes, rocket',
              ),
              GroupedSection(
                children: <Widget>[
                  GroupedRow(
                    title: s.tr('仅限本人触发（bySelf）', 'Only by self'),
                    trailing: CapsuleToggle(
                      value: _slackBySelf,
                      onChanged: (v) => setState(() => _slackBySelf = v),
                    ),
                  ),
                ],
              ),
            ],
          ],
          if (_eventSource == 'linear') ...<Widget>[
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
              child: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: <Widget>[
                  for (final c in _linearCases)
                    ChipPill(
                      label: c,
                      selected: _linearCase == c,
                      onTap: () => setState(() => _linearCase = c),
                    ),
                ],
              ),
            ),
            ShellTextField(
              label: 'Team IDs',
              controller: _linearTeamIds,
              placeholder: s.tr('可选，逗号分隔', 'Optional, comma separated'),
              mono: true,
            ),
            ShellTextField(
              label: 'Project IDs',
              controller: _linearProjectIds,
              placeholder: s.tr('可选，逗号分隔', 'Optional, comma separated'),
              mono: true,
            ),
            if (_linearCase == 'statusChanged')
              ShellTextField(
                label: 'Status IDs',
                controller: _linearStatusIds,
                placeholder: s.tr('可选，逗号分隔', 'Optional, comma separated'),
                mono: true,
              ),
            if (_linearCase == 'endOfCycle')
              ShellTextField(
                label: 'Cycle IDs',
                controller: _linearCycleIds,
                placeholder: s.tr('可选，逗号分隔', 'Optional, comma separated'),
                mono: true,
              ),
          ],
          if (_eventSource == 'sentry') ...<Widget>[
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
              child: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: <Widget>[
                  for (final c in _sentryCases)
                    ChipPill(
                      label: c,
                      selected: _sentryCase == c,
                      onTap: () => setState(() => _sentryCase = c),
                    ),
                ],
              ),
            ),
            ShellTextField(
              label: 'Sentry Project IDs',
              controller: _sentryProjectIds,
              placeholder: s.tr('可选，逗号分隔', 'Optional, comma separated'),
              mono: true,
            ),
          ],
          if (_eventSource == 'pagerduty') ...<Widget>[
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
              child: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: <Widget>[
                  for (final c in _pagerdutyCases)
                    ChipPill(
                      label: c,
                      selected: _pagerdutyCase == c,
                      onTap: () => setState(() => _pagerdutyCase = c),
                    ),
                ],
              ),
            ),
            ShellTextField(
              label: 'PagerDuty Service IDs',
              controller: _pagerdutyServiceIds,
              placeholder: s.tr('可选，逗号分隔', 'Optional, comma separated'),
              mono: true,
            ),
          ],
          if (_eventSource == 'microsoftTeams') ...<Widget>[
            ShellTextField(
              label: 'Tenant ID',
              controller: _teamsTenantId,
              placeholder: 'tenant-id',
              mono: true,
            ),
            ShellTextField(
              label: 'Team IDs',
              controller: _teamsTeamIds,
              placeholder: s.tr('必填，逗号分隔', 'Required, comma separated'),
              mono: true,
            ),
            ShellTextField(
              label: 'Channel IDs',
              controller: _teamsChannelIds,
              placeholder: s.tr('可选，逗号分隔', 'Optional, comma separated'),
              mono: true,
            ),
            ShellTextField(
              label: s.tr('消息包含内容（可选）', 'MESSAGE CONTAINS (OPTIONAL)'),
              controller: _teamsContains,
              placeholder: s.tr('留空匹配全部消息', 'Leave empty to match all messages'),
            ),
            GroupedSection(
              children: <Widget>[
                GroupedRow(
                  title: s.tr('按正则表达式匹配', 'Regex match'),
                  trailing: CapsuleToggle(
                    value: _teamsIsRegex,
                    onChanged: (v) => setState(() => _teamsIsRegex = v),
                  ),
                ),
                GroupedRow(
                  title: s.tr('拦截未认证 Teams 用户', 'Block unauthenticated users'),
                  trailing: CapsuleToggle(
                    value: _teamsBlockUnauth,
                    onChanged: (v) => setState(() => _teamsBlockUnauth = v),
                  ),
                ),
              ],
            ),
          ],
        ],
        if (_wantsWebhook || _webhookDetail != null)
          GroupedSection(
            header: s.tr('WEBHOOK 接入凭据', 'WEBHOOK CREDENTIALS'),
            children: <Widget>[
              if (_activeRoutineId == null)
                GroupedRow(
                  icon: BotSeatIcons.lock,
                  title: s.tr('保存后自动生成专属 Webhook 与密钥', 'Save to generate Webhook URL & Bearer key'),
                  subtitle: s.tr(
                    '点击右上角保存后即可在此复制回调地址与 Authorization 请求头',
                    'Tap Save above to create and copy credentials here',
                  ),
                )
              else if (_loadingWebhook)
                GroupedRow(title: s.tr('正在加载 Webhook 凭据…', 'Loading webhook credentials…'))
              else if (_webhookDetail != null) ...<Widget>[
                GroupedRow(
                  key: const ValueKey<String>('routine-webhook-url-row'),
                  icon: BotSeatIcons.globe,
                  title: s.tr('Webhook 回调地址（点击复制）', 'Webhook URL (tap to copy)'),
                  subtitle: _webhookDetail!.callbackUrl,
                  onTap: () => unawaited(_copyText(
                    _webhookDetail!.callbackUrl,
                    s.tr('已复制 Webhook 地址', 'Copied Webhook URL'),
                  )),
                ),
                if (bearerToken.isNotEmpty)
                  GroupedRow(
                    key: const ValueKey<String>('routine-webhook-key-row'),
                    icon: BotSeatIcons.lock,
                    title: s.tr('Bearer 密钥（点击复制）', 'Bearer key (tap to copy)'),
                    subtitle: _revealSecret ? bearerToken : _maskSecret(bearerToken),
                    trailing: InlineCapsuleButton(
                      label: _revealSecret ? s.tr('隐藏', 'Hide') : s.tr('显示', 'Show'),
                      outlined: true,
                      onPressed: () => setState(() => _revealSecret = !_revealSecret),
                    ),
                    onTap: () => unawaited(_copyText(
                      bearerToken,
                      s.tr('已复制 Bearer 密钥', 'Copied Bearer key'),
                    )),
                  ),
                if (authHeader.isNotEmpty)
                  GroupedRow(
                    key: const ValueKey<String>('routine-webhook-header-row'),
                    icon: BotSeatIcons.copy,
                    title: s.tr('Authorization 请求头（点击复制）', 'Authorization header (tap to copy)'),
                    subtitle: _revealSecret ? authHeader : 'Bearer ${_maskSecret(bearerToken)}',
                    onTap: () => unawaited(_copyText(
                      authHeader,
                      s.tr('已复制 Authorization 请求头', 'Copied Authorization header'),
                    )),
                  ),
                if (controller.isLive && live != null)
                  GroupedRow(
                    key: const ValueKey<String>('routine-webhook-rotate-row'),
                    title: s.tr('轮换 Webhook 密钥', 'Rotate Webhook Secret'),
                    subtitle: s.tr('状态：${_webhookDetail!.status}', 'Status: ${_webhookDetail!.status}'),
                    trailing: InlineCapsuleButton(
                      label: _rotating ? s.tr('轮换中…', 'Rotating…') : s.tr('轮换', 'Rotate'),
                      outlined: true,
                      onPressed: _rotating ? null : () => unawaited(_rotateWebhook(live)),
                    ),
                  ),
              ] else
                GroupedRow(
                  icon: BotSeatIcons.lock,
                  title: s.tr('保存后生成 Webhook 凭据', 'Save to provision Webhook credentials'),
                ),
            ],
          ),
        if (_activeRoutineId != null)
          GroupedSection(
            children: <Widget>[
              if (controller.isLive && live != null)
                GroupedRow(
                  title: s.tr('立即试跑', 'Test Run'),
                  onTap: () async {
                    try {
                      await live.testRunRoutine(_activeRoutineId!);
                      if (mounted) {
                        setState(() => _copiedNotice = s.tr('已触发测试运行', 'Triggered test run'));
                      }
                    } catch (err) {
                      if (mounted) setState(() => _error = err.toString());
                    }
                  },
                ),
              GroupedRow(
                title: s.tr('删除例行任务', 'Delete Routine'),
                destructive: true,
                onTap: () => unawaited(_deleteRoutine(controller, live)),
              ),
            ],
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
