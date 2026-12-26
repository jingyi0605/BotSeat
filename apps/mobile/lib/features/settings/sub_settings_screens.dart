import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/bridge/egress.dart' as ffi_egress;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

/// `/settings/appearance`: theme, accent, language, haptics, reduce glass.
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
          footer: s.tr('语言切换立即生效，不会中断正在进行的对话或输入。', 'Language changes apply instantly without interrupting chats or input.'),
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
  // Server-backed `botMessageLevel` ("final_only" vs "every_message").
  bool _finalOnly = false;
  // Preview-only local switches (hidden in live mode because server DTO only
  // exposes `smartEnabled` and `botMessageLevel`).
  bool _needsMe = true;
  bool _routineResults = true;
  bool _mentions = true;
  bool _quietHours = false;
  bool _busy = false;
  String? _error;

  Future<void> _toggleFinalOnly(AppController controller, bool nextFinalOnly) async {
    final prev = _finalOnly;
    setState(() {
      _finalOnly = nextFinalOnly;
      _error = null;
      _busy = true;
    });
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      if (mounted) setState(() => _busy = false);
      return;
    }
    try {
      await live.pushAndShare.updatePreferences(
        botMessageLevel: nextFinalOnly ? 'final_only' : 'every_message',
      );
      if (mounted) setState(() => _busy = false);
    } catch (err) {
      if (mounted) {
        setState(() {
          _finalOnly = prev;
          _busy = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final settings = controller.settings;
    final master = settings.botNotifications;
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
                onChanged: _busy
                    ? null
                    : (v) async {
                        final prev = controller.settings.botNotifications;
                        controller.updateSettings((c) => c.copyWith(botNotifications: v));
                        setState(() {
                          _error = null;
                          _busy = true;
                        });
                        final live = LiveBackendService.maybeOf(controller);
                        if (controller.isLive && live != null) {
                          try {
                            await live.pushAndShare.updatePreferences(smartEnabled: v);
                          } catch (err) {
                            controller.updateSettings((c) => c.copyWith(botNotifications: prev));
                            if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
                          }
                        }
                        if (mounted) setState(() => _busy = false);
                      },
              ),
            ),
            GroupedRow(
              icon: BotSeatIcons.message,
              title: s.tr('仅通知最终回复', 'Final replies only'),
              subtitle: s.tr(
                '关闭时推送每条机器人消息，开启时仅推送最终结果',
                'Off: every bot message; On: final reply only',
              ),
              trailing: CapsuleToggle(
                key: const ValueKey<String>('notifications-final-only'),
                value: master && _finalOnly,
                onChanged: (master && !_busy) ? (v) => unawaited(_toggleFinalOnly(controller, v)) : null,
              ),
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
    TimeZoneOption('Europe/London', LocalizedText('伦敦', 'London'), 'UTC+0'),
    TimeZoneOption('Europe/Berlin', LocalizedText('柏林', 'Berlin'), 'UTC+1'),
    TimeZoneOption('America/New_York', LocalizedText('纽约', 'New York'), 'UTC-5'),
    TimeZoneOption('America/Los_Angeles', LocalizedText('洛杉矶', 'Los Angeles'), 'UTC-8'),
    TimeZoneOption('UTC', LocalizedText('协调世界时', 'UTC'), 'UTC+0'),
  ];

  @override
  State<TimezoneSettingsScreen> createState() => _TimezoneSettingsScreenState();
}

class _TimezoneSettingsScreenState extends State<TimezoneSettingsScreen> {
  final TextEditingController _query = TextEditingController();
  String? _error;

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  Future<void> _selectZone(AppController controller, TimeZoneOption z) async {
    final prevId = controller.settings.timeZoneId;
    final prevLabel = controller.settings.timeZoneLabel;
    controller.updateSettings((c) => c.copyWith(timeZoneId: z.id, timeZoneLabel: z.label));
    setState(() => _error = null);
    if (!controller.isLive) return;
    try {
      await ffi.apiRequest(
        method: 'PATCH',
        apiPath: '/api/v0/time-zone',
        bodyJson: jsonEncode(<String, Object?>{'overrideTimeZone': z.id}),
      );
    } catch (err) {
      controller.updateSettings((c) => c.copyWith(timeZoneId: prevId, timeZoneLabel: prevLabel));
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final q = _query.text.trim().toLowerCase();
    final zones = TimezoneSettingsScreen.zones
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
                subtitle: '${z.id} · ${z.offset}',
                trailing: z.id == controller.settings.timeZoneId ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: () => unawaited(_selectZone(controller, z)),
              ),
          ],
        ),
      ],
    );
  }
}

/// `/settings/network`: mobile browser network egress provider backed by
/// Rust Core (`botseat-host-bridge::browser_network::BrowserNetworkProviderEngine`).
///
/// Strictly public-only TCP; Android runs in foreground service while iOS runs
/// foreground-active only (backgrounding immediately fences the tunnel).
class NetworkSettingsScreen extends StatefulWidget {
  const NetworkSettingsScreen({super.key});

  @override
  State<NetworkSettingsScreen> createState() => _NetworkSettingsScreenState();
}

class _NetworkSettingsScreenState extends State<NetworkSettingsScreen> {
  ffi_egress.EgressStatusSnapshot? _egress;
  StreamSubscription<ffi_egress.EgressStatusSnapshot>? _sub;
  bool _busy = false;
  String? _error;
  bool _bound = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_bound) {
      _bound = true;
      final controller = AppScope.of(context);
      if (controller.isLive) {
        unawaited(_bindLiveEgress(controller));
      }
    }
  }

  Future<void> _bindLiveEgress(AppController controller) async {
    try {
      final snap = await ffi.egressStatus();
      if (mounted) {
        setState(() => _egress = snap);
        controller.updateSettings((c) => c.copyWith(networkSharing: snap.enabled));
      }
      await _sub?.cancel();
      _sub = ffi.subscribeNetworkEgress().listen((next) {
        if (!mounted) return;
        setState(() {
          _egress = next;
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
          _egress = snap;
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
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final eg = _egress;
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
        if (controller.enterpriseFailClosed)
          ShellNotice(tone: NoticeTone.danger, message: s.enterpriseDisconnected),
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
