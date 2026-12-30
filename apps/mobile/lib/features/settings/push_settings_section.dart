import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
import 'package:botseat_mobile/live/push_route.dart';
import 'package:flutter/widgets.dart';

/// "Push & notifications" settings (Spec 014.1 tasks 4.1 / 5.4 / 6.1 mobile half): current channel,
/// server route, last device delivery result, Android channel switch, test push, and the owner-only
/// opt-in to the official relay with terms acceptance.
class PushSettingsSection extends StatefulWidget {
  const PushSettingsSection({
    super.key,
    required this.gateway,
    required this.installationId,
    required this.scope,
    required this.isAndroid,
    this.testPollDelay = const Duration(seconds: 2),
  });

  final LivePushAndShareGateway gateway;
  final String installationId;
  final String scope;
  final bool isAndroid;
  final Duration testPollDelay;

  @override
  State<PushSettingsSection> createState() => _PushSettingsSectionState();
}

class _PushSettingsSectionState extends State<PushSettingsSection> {
  bool _busy = false;
  String? _error;
  String? _info;
  String? _testResult;
  bool _consentOpen = false;
  bool _consentChecked = false;
  OfficialTerms? _terms;

  LivePushAndShareGateway get _gw => widget.gateway;

  @override
  void initState() {
    super.initState();
    _gw.syncState.addListener(_onState);
    if (_gw.syncState.value == null) unawaited(_refresh());
  }

  @override
  void dispose() {
    _gw.syncState.removeListener(_onState);
    super.dispose();
  }

  void _onState() {
    if (mounted) setState(() {});
  }

  Future<void> _refresh() async {
    await _gw.syncNativePushToken(installationId: widget.installationId, notificationScope: widget.scope);
  }

  Future<void> _guard(Future<void> Function() body) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
      _info = null;
    });
    try {
      await body();
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openConsent() => _guard(() async {
        final terms = await _gw.fetchOfficialTerms();
        if (!mounted) return;
        setState(() {
          _terms = terms;
          _consentOpen = true;
          _consentChecked = false;
        });
      });

  Future<void> _accept() => _guard(() async {
        final terms = _terms;
        if (terms == null || !_consentChecked) return;
        await _gw.putRoute(mode: PushRouteMode.relay, acceptedTermsVersion: terms.version);
        _consentOpen = false;
        await _refresh();
      });

  Future<void> _disable() => _guard(() async {
        await _gw.putRoute(mode: PushRouteMode.localOnly);
        await _refresh();
      });

  Future<void> _sendTest(S s) => _guard(() async {
        setState(() => _testResult = s.tr('测试推送已发送，等待结果…', 'Test push sent, waiting for result…'));
        await _gw.sendTestPush(widget.installationId);
        for (var i = 0; i < 6; i++) {
          await Future<void>.delayed(widget.testPollDelay);
          final route = await _gw.fetchRoute(widget.installationId);
          final result = route?.device?.lastResult;
          if (result != null && result.isNotEmpty) {
            if (mounted) setState(() => _testResult = s.tr('测试结果：$result', 'Test result: $result'));
            return;
          }
        }
        if (mounted) setState(() => _testResult = s.tr('暂未收到送达结果，请稍后刷新。', 'No delivery result yet; check again shortly.'));
      });

  Future<void> _switchChannel(PushChannel channel, S s) => _guard(() async {
        if (channel == PushChannel.keepConnection) {
          // First-enable flow: notification permission, battery exemption, vendor auto-start page.
          await _gw.requestAndroidNotificationPermission();
          await _gw.requestAndroidBatteryExemption();
          await _gw.openAndroidAutoStartSettings();
        }
        final ok = await _gw.switchAndroidChannel(
          channel: channel,
          installationId: widget.installationId,
          scope: widget.scope,
        );
        if (!ok && mounted) {
          setState(() => _info = s.tr(
                '未检测到 UnifiedPush 分发器，请先安装（如 ntfy），或改用“保持连接”。',
                'No UnifiedPush distributor found. Install one (e.g. ntfy) or use "Keep connection" instead.',
              ));
          unawaited(_gw.openUnifiedPushGuide());
        }
      });

  static String channelLabel(PushChannel? c, S s) => switch (c) {
        PushChannel.apns => 'Apple (APNs)',
        PushChannel.fcm => 'Google (FCM)',
        PushChannel.unifiedPush => 'UnifiedPush',
        PushChannel.keepConnection => s.tr('保持连接', 'Keep connection'),
        null => s.tr('未选择', 'Not selected'),
      };

  static String routeLabel(PushRouteInfo? r, S s) {
    if (r == null) return s.tr('未知', 'Unknown');
    return switch (r.mode) {
      PushRouteMode.localOnly => s.tr('仅本地（未开启后台推送）', 'Local only (background push off)'),
      PushRouteMode.relay => r.official ? s.tr('BotSeat 官方推送服务', 'BotSeat official push service') : s.tr('自定义中继', 'Custom relay'),
      PushRouteMode.direct => s.tr('服务器直连推送', 'Direct from server'),
    };
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final state = _gw.syncState.value;
    final route = state?.route;
    final notice = pushNoticeFor(route);
    final caps = state?.capabilities;
    final device = route?.device;
    final zh = s.isZh;

    final noticeText = switch (notice) {
      PushNotice.enterpriseNotEnabled => s.tr('企业管理员尚未开启后台推送', 'Your enterprise admin has not enabled background push'),
      PushNotice.serverNotEnabled => s.tr('服务器未开启后台推送', 'Background push is not enabled on this server'),
      PushNotice.none => null,
    };

    return Column(
      key: const ValueKey<String>('push-settings-section'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        if (_info != null) ShellNotice(tone: NoticeTone.warning, message: _info!),
        if (state?.channelChanged == true)
          ShellNotice(
            key: const ValueKey<String>('push-channel-changed'),
            tone: NoticeTone.info,
            message: s.tr(
              '推送通道已自动切换为「${channelLabel(state?.channel, s)}」。',
              'Push channel switched automatically to "${channelLabel(state?.channel, s)}".',
            ),
          ),
        if (state?.needsCredentials == true)
          ShellNotice(
            key: const ValueKey<String>('push-needs-credentials'),
            tone: NoticeTone.warning,
            message: s.tr('保持连接需要后台会话凭据，当前无法获取，请重新登录后重试。',
                'Keep connection needs background session credentials that are unavailable; sign in again and retry.'),
          ),
        if (noticeText != null) ShellNotice(key: const ValueKey<String>('push-route-notice'), tone: NoticeTone.info, message: noticeText),
        GroupedSection(
          header: s.tr('推送与通知', 'Push & notifications'),
          footer: (!widget.isAndroid && route != null && !route.backgroundEnabled)
              ? s.tr('未开启后台推送时，仅在应用位于前台时显示应用内提醒。', 'Without background push you only get in-app alerts while the app is open.')
              : null,
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('push-channel-row'),
              icon: BotSeatIcons.phone,
              title: s.tr('当前通道', 'Current channel'),
              value: channelLabel(state?.channel, s),
            ),
            GroupedRow(
              key: const ValueKey<String>('push-route-row'),
              icon: BotSeatIcons.cpu,
              title: s.tr('服务器路由', 'Server route'),
              value: routeLabel(route, s),
            ),
            GroupedRow(
              key: const ValueKey<String>('push-last-result-row'),
              icon: BotSeatIcons.bell,
              title: s.tr('最近送达结果', 'Last delivery result'),
              value: device?.lastResult == null
                  ? s.tr('暂无', 'None')
                  : '${device!.lastResult}${device.lastAt == null ? '' : ' · ${device.lastAt}'}',
            ),
            GroupedRow(
              key: const ValueKey<String>('push-test-row'),
              icon: BotSeatIcons.message,
              title: s.tr('发送测试推送', 'Send test push'),
              subtitle: _testResult,
              onTap: _busy ? null : () => unawaited(_sendTest(s)),
            ),
          ],
        ),
        if (widget.isAndroid)
          GroupedSection(
            header: s.tr('推送通道（Android）', 'Push channel (Android)'),
            footer: s.tr('自动选择：后台推送开启且支持 Google 服务时用 FCM，否则保持连接。UnifiedPush 仅可手动选择。',
                'Auto: FCM when background push is on and Google services exist, otherwise keep connection. UnifiedPush is manual only.'),
            children: <Widget>[
              for (final c in <PushChannel>[PushChannel.fcm, PushChannel.keepConnection, PushChannel.unifiedPush])
                GroupedRow(
                  key: ValueKey<String>('push-switch-${c.nativeName}'),
                  title: channelLabel(c, s),
                  subtitle: switch (c) {
                    PushChannel.fcm => (caps?.fcmAvailable ?? false) ? null : s.tr('此设备或此安装包不可用', 'Unavailable on this device or build'),
                    PushChannel.unifiedPush => (caps?.unifiedPushDistributors.isEmpty ?? true)
                        ? s.tr('未安装分发器', 'No distributor installed')
                        : null,
                    _ => s.tr('后台常驻连接，会显示常驻通知', 'Persistent background connection with an ongoing notification'),
                  },
                  trailing: state?.channel == c ? Icon(BotSeatIcons.check, size: 18) : null,
                  onTap: (_busy || (c == PushChannel.fcm && !(caps?.fcmAvailable ?? false)))
                      ? null
                      : () => unawaited(_switchChannel(c, s)),
                ),
            ],
          ),
        if (route != null && route.showOfficialEntry) ..._officialSection(s, route, zh),
      ],
    );
  }

  List<Widget> _officialSection(S s, PushRouteInfo route, bool zh) {
    final enabled = route.mode == PushRouteMode.relay && route.official;
    return <Widget>[
      GroupedSection(
        header: s.tr('官方推送服务', 'Official push service'),
        footer: s.tr('开启后，应用退到后台或被系统回收时仍可通过 APNs / FCM 收到通知。通知内容端到端加密，中继无法读取。',
            'When on, you still get notifications through APNs / FCM when the app is backgrounded. Content is end-to-end encrypted; the relay cannot read it.'),
        children: <Widget>[
          if (!enabled)
            GroupedRow(
              key: const ValueKey<String>('push-official-enable'),
              icon: BotSeatIcons.bell,
              title: s.tr('开启 BotSeat 官方推送服务', 'Enable BotSeat official push service'),
              onTap: _busy ? null : () => unawaited(_openConsent()),
            )
          else ...<Widget>[
            GroupedRow(
              key: const ValueKey<String>('push-official-accepted'),
              icon: BotSeatIcons.checkCircle,
              title: s.tr('已同意条款版本', 'Accepted terms version'),
              value: '${route.termsAcceptedVersion ?? '-'}${route.termsAcceptedAt == null ? '' : ' · ${route.termsAcceptedAt}'}',
            ),
            if (route.termsOutdated)
              GroupedRow(
                key: const ValueKey<String>('push-official-reaccept'),
                icon: BotSeatIcons.bell,
                title: s.tr('条款已更新，请重新同意', 'Terms updated, please accept again'),
                onTap: _busy ? null : () => unawaited(_openConsent()),
              ),
            GroupedRow(
              key: const ValueKey<String>('push-official-disable'),
              title: s.tr('停用官方推送服务', 'Disable official push service'),
              onTap: _busy ? null : () => unawaited(_disable()),
            ),
          ],
        ],
      ),
      if (_consentOpen && _terms != null) _consentPanel(s, _terms!, zh),
    ];
  }

  Widget _consentPanel(S s, OfficialTerms terms, bool zh) {
    return GroupedSection(
      key: const ValueKey<String>('push-consent-panel'),
      header: s.tr('服务条款（${terms.version}）', 'Terms (${terms.version})'),
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.all(16),
          child: Text(terms.summaryFor(zh: zh), key: const ValueKey<String>('push-terms-summary')),
        ),
        GroupedRow(
          key: const ValueKey<String>('push-terms-link'),
          title: s.tr('查看完整服务条款', 'Read full terms of service'),
          onTap: () => unawaited(_gw.openAuthUrl(terms.termsUrl)),
        ),
        GroupedRow(
          key: const ValueKey<String>('push-privacy-link'),
          title: s.tr('查看隐私政策', 'Read privacy policy'),
          onTap: () => unawaited(_gw.openAuthUrl(terms.privacyUrl)),
        ),
        GroupedRow(
          key: const ValueKey<String>('push-consent-check'),
          title: s.tr('我已阅读并同意以上条款与隐私政策', 'I have read and agree to the terms and privacy policy'),
          onTap: () => setState(() => _consentChecked = !_consentChecked),
          trailing: CapsuleToggle(value: _consentChecked, onChanged: (v) => setState(() => _consentChecked = v)),
        ),
        GroupedRow(
          key: const ValueKey<String>('push-consent-confirm'),
          title: s.tr('同意并开启', 'Agree and enable'),
          onTap: (_busy || !_consentChecked) ? null : () => unawaited(_accept()),
        ),
      ],
    );
  }
}
