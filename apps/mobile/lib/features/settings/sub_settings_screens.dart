import 'dart:async';

import 'dart:io';

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/bridge/egress.dart' as ffi_egress;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/push_settings_section.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

/// `/settings/appearance`: theme, accent, display mode, language, haptics, reduce glass.
class AppearanceSettingsScreen extends StatelessWidget {
  const AppearanceSettingsScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    return ShellPage(
      key: const ValueKey<String>('appearance-screen'),
      title: s.appearanceAndLanguage,
      children: <Widget>[
        GroupedSection(
          footer:
              s.tr('语言切换立即生效，不会中断正在进行的对话或输入。', 'Language changes apply instantly without interrupting chats or input.'),
          children: <Widget>[for (final row in AppearanceRows.build(context, controller)) row.$2],
        ),
      ],
    );
  }
}

/// `/settings/notifications`.
class NotificationSettingsScreen extends StatefulWidget {
  const NotificationSettingsScreen({super.key});

  @override
  State<NotificationSettingsScreen> createState() => _NotificationSettingsScreenState();
}

class _NotificationSettingsScreenState extends State<NotificationSettingsScreen> {
  // Preview-only mock toggles (never rendered in live mode).
  bool _needsMe = true;
  bool _routineResults = true;
  bool _mentions = true;
  bool _quietHours = false;
  bool _initialized = false;
  bool _loading = false;
  bool _saving = false;
  String? _error;
  Map<String, dynamic>? _livePrefs;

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
      final prefs = await live.fetchNotificationPreferences();
      if (!mounted) return;
      setState(() => _livePrefs = prefs);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _patchLive(LiveBackendService live, {bool? smartEnabled, String? botMessageLevel}) async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final updated = await live.patchNotificationPreferences(
        smartEnabled: smartEnabled,
        botMessageLevel: botMessageLevel,
      );
      if (!mounted) return;
      if (updated != null) setState(() => _livePrefs = updated);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final settings = controller.settings;
    final master = settings.botNotifications;
    final level = settings.botMessageNotifyLevel;

    if (controller.isLive && live != null) {
      final activeDevices = <String>[
        if (_livePrefs?['iosActiveUntil'] != null) 'iOS',
        if (_livePrefs?['androidActiveUntil'] != null) 'Android',
        if (_livePrefs?['macActiveUntil'] != null) 'macOS',
        if (_livePrefs?['windowsActiveUntil'] != null) 'Windows',
      ];
      return ShellPage(
        key: const ValueKey<String>('notifications-screen'),
        title: s.tr('通知', 'Notifications'),
        children: <Widget>[
          if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
          GroupedSection(
            footer: s.tr('开启智能通知后，服务端会结合你的在线设备状态自动投递机器人消息通知。',
                'When smart notifications are enabled, the server routes bot notifications based on active device presence.'),
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.bell,
                title: s.tr('智能通知', 'Smart notifications'),
                subtitle: _loading
                    ? s.tr('正在同步服务端设置…', 'Syncing with server…')
                    : s.tr('使用桌面端时暂停手机后台通知', 'Pause background mobile alerts while active on desktop'),
                trailing: CapsuleToggle(
                  key: const ValueKey<String>('notifications-master'),
                  value: master,
                  onChanged: _saving ? null : (v) => unawaited(_patchLive(live, smartEnabled: v)),
                ),
              ),
            ],
          ),
          GroupedSection(
            header: s.tr('机器人消息通知级别', 'Bot message notification level'),
            footer: s.tr('控制每轮对话中推送通知的频率。', 'Controls how often notifications fire during a bot turn.'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('notifications-level-every'),
                icon: BotSeatIcons.message,
                title: s.tr('每条消息', 'Every message'),
                subtitle: s.tr('机器人发出中间进度和最终回复时都通知', 'Notify on every intermediate update and final reply'),
                trailing: level == 'every_message' ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: _saving ? null : () => unawaited(_patchLive(live, botMessageLevel: 'every_message')),
              ),
              GroupedRow(
                key: const ValueKey<String>('notifications-level-final'),
                icon: BotSeatIcons.checkCircle,
                title: s.tr('仅最终回复', 'Final reply only'),
                subtitle: s.tr('仅在机器人完成整轮回复后发送通知', 'Notify only once the bot finishes its final reply'),
                trailing: level == 'final_only' ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: _saving ? null : () => unawaited(_patchLive(live, botMessageLevel: 'final_only')),
              ),
            ],
          ),
          if (live.installationId.isNotEmpty && (controller.activeSpace?.id.length ?? 0) == 64)
            PushSettingsSection(
              gateway: live.pushAndShare,
              installationId: live.installationId,
              scope: controller.activeSpace!.id,
              isAndroid: Platform.isAndroid,
            ),
          GroupedSection(
            header: s.tr('当前活跃设备', 'Active presence'),
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.cpu,
                title: s.tr('在线客户端', 'Active clients'),
                value: activeDevices.isEmpty ? s.tr('无', 'None') : activeDevices.join(' · '),
              ),
            ],
          ),
        ],
      );
    }

    return ShellPage(
      key: const ValueKey<String>('notifications-screen'),
      title: s.tr('通知', 'Notifications'),
      children: <Widget>[
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        GroupedSection(
          footer: s.tr('后台到达的消息只推送通知，不会震动。', 'Background arrivals only post a notification and never vibrate.'),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.bell,
              title: s.tr('机器人通知', 'Bot notifications'),
              subtitle: s.tr('完成任务或需要你处理时通知', 'When a task finishes or needs you'),
              trailing: CapsuleToggle(
                key: const ValueKey<String>('notifications-master'),
                value: master,
                onChanged: (v) => controller.updateSettings((c) => c.copyWith(botNotifications: v)),
              ),
            ),
          ],
        ),
        GroupedSection(
          header: s.tr('通知类型', 'Types'),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.hand,
              title: s.needsMe,
              subtitle: s.tr('待批准、待决策、待验收与待办', 'Approvals, decisions, reviews and to-dos'),
              trailing: CapsuleToggle(
                  value: master && _needsMe, onChanged: master ? (v) => setState(() => _needsMe = v) : null),
            ),
            GroupedRow(
              icon: BotSeatIcons.clock,
              title: s.tr('定时任务结果', 'Routine results'),
              trailing: CapsuleToggle(
                value: master && _routineResults,
                onChanged: master ? (v) => setState(() => _routineResults = v) : null,
              ),
            ),
            GroupedRow(
              icon: BotSeatIcons.message,
              title: s.tr('群聊中被提及', 'Mentions in groups'),
              trailing: CapsuleToggle(
                  value: master && _mentions, onChanged: master ? (v) => setState(() => _mentions = v) : null),
            ),
            if (controller.isLive)
              GroupedRow(
                icon: BotSeatIcons.phone,
                title: s.tr('设备推送令牌', 'Device Push Registration'),
                subtitle: LiveBackendService.maybeOf(controller)?.pushAndShare.lastRegistration != null
                    ? s.tr('已向服务端注册（APNs / FCM）', 'Registered with server (APNs / FCM)')
                    : s.tr('点击请求权限并同步本机推送令牌', 'Tap to request permission & sync push token'),
                onTap: () async {
                  final live = LiveBackendService.maybeOf(controller);
                  final scope = controller.activeSpace?.id ?? '';
                  if (live != null && scope.length == 64) {
                    await live.pushAndShare.requestPushPermission();
                    await live.pushAndShare.syncNativePushToken(
                      installationId: live.installationId,
                      notificationScope: scope,
                    );
                    if (mounted) setState(() {});
                  }
                },
              ),
          ],
        ),
        if (!controller.isLive) ...<Widget>[
          GroupedSection(
            header: s.tr('通知类型（预览模式）', 'Types (Preview)'),
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.hand,
                title: s.needsMe,
                subtitle: s.tr('待批准、待决策、待验收与待办', 'Approvals, decisions, reviews and to-dos'),
                trailing: CapsuleToggle(
                  value: master && _needsMe,
                  onChanged: master ? (v) => setState(() => _needsMe = v) : null,
                ),
              ),
              GroupedRow(
                icon: BotSeatIcons.clock,
                title: s.tr('定时任务结果', 'Routine results'),
                trailing: CapsuleToggle(
                  value: master && _routineResults,
                  onChanged: master ? (v) => setState(() => _routineResults = v) : null,
                ),
              ),
              GroupedRow(
                icon: BotSeatIcons.message,
                title: s.tr('群聊中被提及', 'Mentions in groups'),
                trailing: CapsuleToggle(
                  value: master && _mentions,
                  onChanged: master ? (v) => setState(() => _mentions = v) : null,
                ),
              ),
            ],
          ),
          GroupedSection(
            header: s.tr('勿扰（预览模式）', 'Do not disturb (Preview)'),
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.moon,
                title: s.tr('夜间勿扰', 'Quiet hours'),
                subtitle: s.tr('23:00 – 07:00 期间静默推送', 'Silence pushes 23:00 – 07:00'),
                trailing: CapsuleToggle(value: _quietHours, onChanged: (v) => setState(() => _quietHours = v)),
              ),
            ],
          ),
        ] else
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 4, 20, 12),
            child: Text(
              s.tr(
                '当前服务端通知策略支持智能推送总开关（smartEnabled）与机器人消息级别（every_message / final_only）。分类型筛选与夜间勿扰由系统级专注模式控制。',
                'Server notification preferences currently persist smart push (smartEnabled) and bot message level (every_message / final_only). Quiet hours follow OS Focus / DND.',
              ),
              style: BotSeatTheme.of(context).typography.caption,
            ),
          ),
      ],
    );
  }
}

/// IANA time zone option.
@immutable
class TimeZoneOption {
  const TimeZoneOption(this.id, this.label, this.offset);

  final String id;
  final LocalizedText label;
  final String offset;
}

/// `/settings/timezone`.
class TimezoneSettingsScreen extends StatefulWidget {
  const TimezoneSettingsScreen({super.key});

  static const List<TimeZoneOption> zones = <TimeZoneOption>[
    TimeZoneOption('Asia/Shanghai', LocalizedText('上海', 'Shanghai'), 'UTC+8'),
    TimeZoneOption('Asia/Hong_Kong', LocalizedText('香港', 'Hong Kong'), 'UTC+8'),
    TimeZoneOption('Asia/Taipei', LocalizedText('台北', 'Taipei'), 'UTC+8'),
    TimeZoneOption('Asia/Singapore', LocalizedText('新加坡', 'Singapore'), 'UTC+8'),
    TimeZoneOption('Asia/Tokyo', LocalizedText('东京', 'Tokyo'), 'UTC+9'),
    TimeZoneOption('Asia/Seoul', LocalizedText('首尔', 'Seoul'), 'UTC+9'),
    TimeZoneOption('Asia/Bangkok', LocalizedText('曼谷', 'Bangkok'), 'UTC+7'),
    TimeZoneOption('Asia/Dubai', LocalizedText('迪拜', 'Dubai'), 'UTC+4'),
    TimeZoneOption('Europe/London', LocalizedText('伦敦', 'London'), 'UTC+0'),
    TimeZoneOption('Europe/Paris', LocalizedText('巴黎', 'Paris'), 'UTC+1'),
    TimeZoneOption('Europe/Berlin', LocalizedText('柏林', 'Berlin'), 'UTC+1'),
    TimeZoneOption('America/New_York', LocalizedText('纽约', 'New York'), 'UTC-5'),
    TimeZoneOption('America/Chicago', LocalizedText('芝加哥', 'Chicago'), 'UTC-6'),
    TimeZoneOption('America/Los_Angeles', LocalizedText('洛杉矶', 'Los Angeles'), 'UTC-8'),
    TimeZoneOption('Australia/Sydney', LocalizedText('悉尼', 'Sydney'), 'UTC+10'),
    TimeZoneOption('Pacific/Auckland', LocalizedText('奥克兰', 'Auckland'), 'UTC+12'),
    TimeZoneOption('UTC', LocalizedText('协调世界时', 'UTC'), 'UTC+0'),
  ];

  @override
  State<TimezoneSettingsScreen> createState() => _TimezoneSettingsScreenState();
}

class _TimezoneSettingsScreenState extends State<TimezoneSettingsScreen> {
  final TextEditingController _query = TextEditingController();
  bool _saving = false;
  String? _error;

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  Future<void> _selectZone(AppController controller, LiveBackendService? live, TimeZoneOption z) async {
    if (!controller.isLive || live == null) {
      controller.updateSettings((c) => c.copyWith(timeZoneId: z.id, timeZoneLabel: z.label));
      return;
    }
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await live.patchTimeZone(z.id, z.label);
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final q = _query.text.trim().toLowerCase();
    final activeId = controller.settings.timeZoneId;
    final auto = controller.isLive && controller.automaticTimeZone;
    final allZones = <TimeZoneOption>[
      if (controller.isLive) TimeZoneOption('', LocalizedText('自动', 'Automatic'), activeId),
      if (activeId.isNotEmpty && !TimezoneSettingsScreen.zones.any((z) => z.id == activeId))
        TimeZoneOption(activeId, controller.settings.timeZoneLabel, s.tr('当前服务端时区', 'Server zone')),
      ...TimezoneSettingsScreen.zones,
    ];
    final zones = allZones
        .where((z) =>
            q.isEmpty ||
            z.id.toLowerCase().contains(q) ||
            z.label.zh.contains(q) ||
            z.label.en.toLowerCase().contains(q))
        .toList();
    return ShellPage(
      key: const ValueKey<String>('timezone-screen'),
      title: s.tr('时区', 'Time zone'),
      children: <Widget>[
        SearchPillField(
          controller: _query,
          placeholder: s.tr('搜索城市或时区', 'Search city or zone'),
          onChanged: (_) => setState(() {}),
        ),
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        GroupedSection(
          footer: s.tr('用于定时任务和时间显示。', 'Used for routines and timestamps.'),
          children: <Widget>[
            for (final z in zones)
              GroupedRow(
                key: ValueKey<String>('tz-${z.id}'),
                title: s.text(z.label),
                subtitle: z.id.isEmpty ? z.offset : '${z.id} · ${z.offset}',
                trailing: z.id == (auto ? '' : activeId) ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: _saving ? null : () => unawaited(_selectZone(controller, live, z)),
              ),
          ],
        ),
      ],
    );
  }
}

/// `/settings/network`: network sharing + cloud computer egress.
class NetworkSettingsScreen extends StatefulWidget {
  const NetworkSettingsScreen({super.key});

  @override
  State<NetworkSettingsScreen> createState() => _NetworkSettingsScreenState();
}

class _NetworkSettingsScreenState extends State<NetworkSettingsScreen> {
  bool _initialized = false;
  bool _loading = false;
  bool _saving = false;
  bool _probing = false;
  String? _error;
  Map<String, dynamic>? _liveData;
  Map<String, dynamic>? _probeResult;
  ffi_egress.EgressStatusSnapshot? _deviceEgress;
  StreamSubscription<ffi_egress.EgressStatusSnapshot>? _sub;
  bool _busy = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      unawaited(_loadLive(live));
      unawaited(_bindLiveEgress(controller));
    }
  }

  Future<void> _loadLive(LiveBackendService live) async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final data = await live.fetchBrowserNetwork();
      if (!mounted) return;
      setState(() => _liveData = data);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _setMode(LiveBackendService live, String mode) async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final rev = (_liveData?['revision'] as num?)?.toInt();
      final updated = await live.patchBrowserNetwork(mode: mode, expectedRevision: rev);
      if (!mounted) return;
      if (updated != null) setState(() => _liveData = updated);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  Future<void> _probeEgress(LiveBackendService live) async {
    setState(() {
      _probing = true;
      _error = null;
    });
    try {
      final res = await live.probeBrowserNetworkEgress();
      if (!mounted) return;
      setState(() => _probeResult = res);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _probing = false);
    }
  }

  Future<void> _bindLiveEgress(AppController controller) async {
    try {
      final snap = await ffi.egressStatus();
      if (mounted) {
        setState(() => _deviceEgress = snap);
        controller.updateSettings((c) => c.copyWith(networkSharing: snap.enabled));
      }
      await _sub?.cancel();
      _sub = ffi.subscribeNetworkEgress().listen((next) {
        if (!mounted) return;
        setState(() {
          _deviceEgress = next;
          if (next.lastError != null && next.lastError!.isNotEmpty) {
            _error = next.lastError;
          }
        });
        controller.updateSettings((c) => c.copyWith(networkSharing: next.enabled));
      });
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    }
  }

  @override
  void dispose() {
    unawaited(_sub?.cancel());
    super.dispose();
  }

  Future<void> _toggleSharing(AppController controller, bool enable) async {
    if (!controller.isLive) {
      controller.updateSettings((c) => c.copyWith(networkSharing: enable));
      return;
    }
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final label = !kIsWeb && Platform.isIOS
          ? 'BotSeat iOS'
          : (!kIsWeb && Platform.isAndroid ? 'BotSeat Android' : 'BotSeat Mobile');
      final snap = await ffi.egressSetEnabled(enabled: enable, deviceLabel: label);
      if (mounted) {
        setState(() {
          _deviceEgress = snap;
          _busy = false;
        });
        controller.updateSettings((c) => c.copyWith(networkSharing: snap.enabled));
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final policyBlocksEgress =
        controller.enterpriseEffectivePolicy?.allowHostBrowserEgress == false;

    if (controller.isLive && live != null) {
      final mode = (_liveData?['mode'] ?? (controller.settings.networkSharing ? 'auto' : 'direct')).toString().toLowerCase();
      final devices = (_liveData?['devices'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
      final egressIp = (_probeResult?['ip'] ?? _probeResult?['exitIp'] ?? _probeResult?['publicIp'])?.toString();
      final egressLoc = (_probeResult?['location'] ?? _probeResult?['country'] ?? _probeResult?['region'])?.toString();
      final egressRoute = (_probeResult?['route'] ?? _probeResult?['source'] ?? _probeResult?['mode'])?.toString();
      final egressSummary = _probeResult == null
          ? null
          : <String>[
              if (egressIp != null && egressIp.isNotEmpty) egressIp,
              if (egressLoc != null && egressLoc.isNotEmpty) egressLoc,
              if (egressRoute != null && egressRoute.isNotEmpty) egressRoute,
            ].join(' · ');

      return ShellPage(
        key: const ValueKey<String>('network-screen'),
        title: s.tr('网络共享', 'Network sharing'),
        children: <Widget>[
          if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
          if (policyBlocksEgress)
            ShellNotice(
              tone: NoticeTone.danger,
              message: s.tr(
                '企业安全策略已禁止云电脑借用员工设备作为浏览器网络出口。',
                'Enterprise policy prohibits routing cloud browser egress through employee devices.',
              ),
            ),
          GroupedSection(
            footer: s.tr('控制云电脑浏览器与沙箱是否通过已连接的共享设备访问网络。',
                'Controls whether cloud computers reach networks through connected sharing devices.'),
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.wifi,
                title: s.tr('启用网络共享', 'Network sharing'),
                subtitle: _loading
                    ? s.tr('正在加载配置…', 'Loading…')
                    : (mode == 'direct' ? s.tr('云端直连', 'Cloud direct') : s.tr('模式：$mode', 'Mode: $mode')),
                trailing: CapsuleToggle(
                  key: const ValueKey<String>('network-sharing-toggle'),
                  value: mode != 'direct',
                  onChanged: (_saving || (policyBlocksEgress && mode == 'direct'))
                      ? null
                      : (v) => unawaited(_setMode(live, v ? 'auto' : 'direct')),
                ),
              ),
            ],
          ),
          GroupedSection(
            header: s.tr('路由模式', 'Routing mode'),
            children: <Widget>[
              GroupedRow(
                title: s.tr('自动切换（Auto）', 'Automatic (Auto)'),
                subtitle: s.tr('有可用共享设备时优先走共享，否则回落直连', 'Prefer connected sharing host, fallback to direct'),
                trailing: mode == 'auto' ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: (_saving || policyBlocksEgress) ? null : () => unawaited(_setMode(live, 'auto')),
              ),
              GroupedRow(
                title: s.tr('仅通过共享设备（Host）', 'Shared host only (Host)'),
                subtitle: s.tr('强制走已启用的桌面共享设备', 'Always route via enabled desktop sharing host'),
                trailing: mode == 'host' ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: (_saving || policyBlocksEgress) ? null : () => unawaited(_setMode(live, 'host')),
              ),
              GroupedRow(
                title: s.tr('云端直连（Direct）', 'Cloud direct (Direct)'),
                subtitle: s.tr('不使用共享设备，云电脑直接访问外网', 'Bypass sharing devices and connect directly'),
                trailing: mode == 'direct' ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: _saving ? null : () => unawaited(_setMode(live, 'direct')),
              ),
            ],
          ),
          GroupedSection(
            header: s.tr('共享设备（${devices.length}）', 'Sharing devices (${devices.length})'),
            children: <Widget>[
              if (devices.isEmpty)
                GroupedRow(
                  title: s.tr('暂无已连接的桌面共享设备', 'No sharing devices connected'),
                  subtitle: s.tr('可在 BotSeat 桌面端开启网络共享', 'Enable network sharing in BotSeat Desktop'),
                )
              else
                for (final d in devices)
                  GroupedRow(
                    icon: BotSeatIcons.cpu,
                    title: (d['label'] ?? d['machineId'] ?? 'Device').toString(),
                    subtitle: d['working'] == true
                        ? s.tr('正在共享出口', 'Active egress')
                        : (d['connected'] == true ? s.tr('已在线', 'Online') : s.tr('离线', 'Offline')),
                    value: d['enabled'] == false ? s.tr('已停用', 'Disabled') : s.tr('已启用', 'Enabled'),
                  ),
            ],
          ),
          GroupedSection(
            header: s.tr('本机作为共享设备', 'Share this device'),
            footer: s.tr(
              '仅开放公共单播 TCP（拒绝私网与本机回环）。iOS 仅在前台活跃时共享，退至后台会立即断开。',
              'Public unicast TCP only (blocks LAN/loopback). iOS shares in foreground only and disconnects when backgrounded.',
            ),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('network-device-sharing-toggle-row'),
                icon: BotSeatIcons.wifi,
                title: s.tr('通过本机共享网络', 'Share network from this device'),
                subtitle: _deviceEgress?.enabled == true
                    ? (_deviceEgress?.connected == true
                        ? s.tr('● 已连接 (${_deviceEgress?.sharingState ?? "active"})',
                            '● Connected (${_deviceEgress?.sharingState ?? "active"})')
                        : s.tr('● 已启用 (${_deviceEgress?.sharingState ?? "connecting"})',
                            '● Enabled (${_deviceEgress?.sharingState ?? "connecting"})'))
                    : s.tr('已关闭', 'Off'),
                trailing: CapsuleToggle(
                  key: const ValueKey<String>('network-device-sharing-toggle'),
                  value: _deviceEgress?.enabled == true,
                  onChanged: (_busy || (policyBlocksEgress && _deviceEgress?.enabled != true))
                      ? null
                      : (v) => unawaited(_toggleSharing(controller, v)),
                ),
              ),
              if (_deviceEgress != null)
                GroupedRow(
                  title: s.tr('活跃流 / 路由代次', 'Streams / Epoch'),
                  value: '${_deviceEgress!.activeStreams} · ${_deviceEgress!.activeEpoch ?? "—"}',
                ),
            ],
          ),
          GroupedSection(
            header: s.tr('云电脑出口探测', 'Cloud computer egress probe'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('network-probe-egress'),
                icon: BotSeatIcons.globe,
                title: _probing ? s.tr('正在探测出口…', 'Probing egress…') : s.tr('探测当前出口', 'Probe current egress'),
                subtitle: egressSummary != null && egressSummary.isNotEmpty
                    ? egressSummary
                    : s.tr('点击检测服务端实际网络出口', 'Tap to probe real server egress'),
                showChevron: !_probing,
                onTap: _probing ? null : () => unawaited(_probeEgress(live)),
              ),
            ],
          ),
          if (controller.enterpriseFailClosed) ShellNotice(tone: NoticeTone.danger, message: s.enterpriseDisconnected),
          const SizedBox(height: 12),
          Center(
            child: PrimaryActionPill(
              label: s.outbox,
              icon: BotSeatIcons.outbox,
              secondary: true,
              onPressed: () => Navigator.of(context).pushNamed(AppRoutes.outbox),
            ),
          ),
        ],
      );
    }
    final eg = _deviceEgress;
    final sharing = controller.isLive ? (eg?.enabled ?? controller.settings.networkSharing) : controller.settings.networkSharing;
    final isIos = !kIsWeb && Platform.isIOS;

    return ShellPage(
      key: const ValueKey<String>('network-screen'),
      title: s.tr('网络共享', 'Network sharing'),
      children: <Widget>[
        GroupedSection(
          footer: isIos
              ? s.tr(
                  '仅开放公共单播 TCP（拒绝私网与本机回环）。iOS 仅在前台活跃时共享，退至后台会立即断开并标记不可用。',
                  'Public unicast TCP only (blocks LAN/loopback). iOS shares in foreground only and fences immediately when backgrounded.',
                )
              : s.tr(
                  '仅开放公共单播 TCP（拒绝私网与本机回环）。开启后云电脑可通过本机设备作为浏览器网络出口访问公网资源。',
                  'Public unicast TCP only (blocks LAN/loopback). Cloud computers route public browser traffic via this device.',
                ),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.wifi,
              title: s.tr('网络共享', 'Network sharing'),
              subtitle: sharing
                  ? (controller.isLive
                      ? (eg?.connected == true
                          ? s.tr('● 已连接 (${eg?.sharingState ?? "active"})', '● Connected (${eg?.sharingState ?? "active"})')
                          : s.tr('● 已启用 (${eg?.sharingState ?? "connecting"})', '● Enabled (${eg?.sharingState ?? "connecting"})'))
                      : s.tr('● 共享已开启', '● Sharing on'))
                  : s.tr('已关闭', 'Off'),
              trailing: CapsuleToggle(
                key: const ValueKey<String>('network-sharing-toggle'),
                value: sharing,
                onChanged: _busy ? null : (v) => unawaited(_toggleSharing(controller, v)),
              ),
            ),
          ],
        ),
        if (_error != null)
          ShellNotice(tone: NoticeTone.danger, message: _error!),
        GroupedSection(
          header: s.tr('云电脑出口', 'Cloud computer egress'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('路由', 'Route'),
              value: sharing ? s.tr('经本机（仅公网 TCP）', 'Via this device (public TCP)') : s.tr('云端直连', 'Cloud direct'),
            ),
            if (controller.isLive) ...<Widget>[
              GroupedRow(
                title: s.tr('设备 ID', 'Machine ID'),
                value: (eg?.machineId.isNotEmpty ?? false) ? eg!.machineId : s.unknown,
              ),
              GroupedRow(
                title: s.tr('活跃流 / 路由代次', 'Streams / Epoch'),
                value: '${eg?.activeStreams ?? 0} · ${eg?.activeEpoch ?? "—"}',
              ),
            ] else ...<Widget>[
              GroupedRow(
                title: s.tr('代理协议', 'Protocol'),
                value: sharing ? 'botseat-browser-network.v1' : s.unknown,
              ),
              GroupedRow(title: s.tr('今日流量', 'Traffic today'), value: '128 MB'),
              GroupedRow(title: s.tr('速度', 'Speed'), value: '2.4 MB/s'),
            ],
          ],
        ),
        if (controller.enterpriseFailClosed) ShellNotice(tone: NoticeTone.danger, message: s.enterpriseDisconnected),
        Padding(
          padding: const EdgeInsets.fromLTRB(26, 10, 26, 0),
          child: Text(
            s.tr('云电脑本身的状态与屏幕请在机器人详情中查看。', 'See bot details for the cloud computer screen and status.'),
            style: theme.typography.caption,
          ),
        ),
        Center(
          child: PrimaryActionPill(
            label: s.outbox,
            icon: BotSeatIcons.outbox,
            secondary: true,
            onPressed: () => Navigator.of(context).pushNamed(AppRoutes.outbox),
          ),
        ),
      ],
    );
  }
}
