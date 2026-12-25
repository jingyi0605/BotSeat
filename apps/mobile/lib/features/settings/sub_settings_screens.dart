import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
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
  bool _needsMe = true;
  bool _routineResults = true;
  bool _mentions = true;
  bool _quietHours = false;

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
                onChanged: (v) {
                  controller.updateSettings((c) => c.copyWith(botNotifications: v));
                  final live = LiveBackendService.maybeOf(controller);
                  if (controller.isLive && live != null) {
                    unawaited(live.pushAndShare.updatePreferences(enabled: v));
                  }
                },
              ),
            ),
            if (controller.isLive)
              GroupedRow(
                icon: BotSeatIcons.phone,
                title: s.tr('设备推送令牌', 'Device Push Registration'),
                subtitle: LiveBackendService.maybeOf(controller)?.pushAndShare.lastRegistration != null
                    ? s.tr('已向服务端注册（APNs / FCM）', 'Registered with server (APNs / FCM)')
                    : s.tr('点击重新同步本机推送令牌', 'Tap to sync device push token'),
                onTap: () {
                  final live = LiveBackendService.maybeOf(controller);
                  final scope = controller.activeSpace?.id ?? '';
                  if (live != null && scope.length == 64) {
                    unawaited(live.pushAndShare.syncNativePushToken(
                      installationId: live.installationId,
                      notificationScope: scope,
                    ));
                  }
                },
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
              trailing: CapsuleToggle(value: master && _needsMe, onChanged: master ? (v) => setState(() => _needsMe = v) : null),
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
              trailing: CapsuleToggle(value: master && _mentions, onChanged: master ? (v) => setState(() => _mentions = v) : null),
            ),
          ],
        ),
        GroupedSection(
          header: s.tr('勿扰', 'Do not disturb'),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.moon,
              title: s.tr('夜间勿扰', 'Quiet hours'),
              subtitle: s.tr('23:00 – 07:00 期间静默推送', 'Silence pushes 23:00 – 07:00'),
              trailing: CapsuleToggle(value: _quietHours, onChanged: (v) => setState(() => _quietHours = v)),
            ),
          ],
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

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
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
        GroupedSection(
          footer: s.tr('用于定时任务和时间显示。', 'Used for routines and timestamps.'),
          children: <Widget>[
            for (final z in zones)
              GroupedRow(
                key: ValueKey<String>('tz-${z.id}'),
                title: s.text(z.label),
                subtitle: '${z.id} · ${z.offset}',
                trailing: z.id == controller.settings.timeZoneId ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                onTap: () => controller.updateSettings((c) => c.copyWith(timeZoneId: z.id, timeZoneLabel: z.label)),
              ),
          ],
        ),
      ],
    );
  }
}

/// `/settings/network`: network sharing + cloud computer egress.
class NetworkSettingsScreen extends StatelessWidget {
  const NetworkSettingsScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final sharing = controller.settings.networkSharing;
    return ShellPage(
      key: const ValueKey<String>('network-screen'),
      title: s.tr('网络共享', 'Network sharing'),
      children: <Widget>[
        GroupedSection(
          footer: s.tr('开启后云电脑经本机网络访问内网与外网资源。', 'When on, the cloud computer reaches networks through this device.'),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.wifi,
              title: s.tr('网络共享', 'Network sharing'),
              subtitle: sharing ? s.tr('● 共享已开启', '● Sharing on') : s.tr('已关闭', 'Off'),
              trailing: CapsuleToggle(
                key: const ValueKey<String>('network-sharing-toggle'),
                value: sharing,
                onChanged: (v) => controller.updateSettings((c) => c.copyWith(networkSharing: v)),
              ),
            ),
          ],
        ),
        GroupedSection(
          header: s.tr('云电脑出口', 'Cloud computer egress'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('路由', 'Route'),
              value: sharing ? s.tr('经本机', 'Via this device') : s.tr('云端直连', 'Cloud direct'),
            ),
            GroupedRow(
              title: s.tr('代理地址', 'Proxy'),
              value: sharing ? 'socks5://127.0.0.1:1080' : s.unknown,
            ),
            GroupedRow(title: s.tr('今日流量', 'Traffic today'), value: controller.isLive ? s.unknown : '128 MB'),
            GroupedRow(title: s.tr('速度', 'Speed'), value: controller.isLive ? s.unknown : '2.4 MB/s'),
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
