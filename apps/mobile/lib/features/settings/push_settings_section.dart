import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
import 'package:botseat_mobile/live/push_route.dart';
import 'package:flutter/widgets.dart';

/// User-facing push method (Spec 014.1 tasks 4.1 / 5.4 / 6.1 mobile half).
///
/// * [local]: Android keeps a background connection to the own server; iOS only alerts in-app.
/// * [official]: APNs / FCM through the BotSeat official relay (owner opt-in with terms).
/// * [unifiedPush]: Android only, through a user-installed distributor.
enum PushMethod { local, official, unifiedPush }

/// Which push method the current state represents.
PushMethod pushMethodFor({required bool isAndroid, PushChannel? channel, PushRouteInfo? route}) {
  if (!isAndroid) return (route?.backgroundEnabled ?? false) ? PushMethod.official : PushMethod.local;
  return switch (channel) {
    PushChannel.fcm || PushChannel.apns => PushMethod.official,
    PushChannel.unifiedPush => PushMethod.unifiedPush,
    _ => PushMethod.local,
  };
}

/// "Push & notifications" settings: one method picker, then only the settings of the chosen method.
/// Choosing the official method on a server that has not opted in opens the terms sheet first.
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

  // ---- Method selection ----

  Future<void> _select(PushMethod method, S s) async {
    final state = _gw.syncState.value;
    if (pushMethodFor(isAndroid: widget.isAndroid, channel: state?.channel, route: state?.route) == method) return;
    switch (method) {
      case PushMethod.local:
        if (widget.isAndroid) {
          await _switchChannel(PushChannel.keepConnection, s);
        } else {
          await _disableOfficial(s);
        }
      case PushMethod.official:
        await _enableOfficial(s);
      case PushMethod.unifiedPush:
        await _switchChannel(PushChannel.unifiedPush, s);
    }
  }

  /// Turning the official relay on needs the current terms accepted; when the server already sends
  /// background push (relay with current terms, or its own direct credentials) only the channel changes.
  Future<void> _enableOfficial(S s, {bool forceTerms = false}) async {
    final route = _gw.syncState.value?.route;
    final serverReady = route != null && route.backgroundEnabled && !route.termsOutdated;
    if (forceTerms || !serverReady) {
      OfficialTerms? terms;
      await _guard(() async => terms = await _gw.fetchOfficialTerms());
      if (terms == null || !mounted) return;
      final accepted = await showOfficialTermsSheet(context, terms: terms!, openUrl: _gw.openAuthUrl);
      if (!accepted || !mounted) return;
      await _guard(() => _gw.putRoute(mode: PushRouteMode.relay, acceptedTermsVersion: terms!.version));
      if (_error != null) return;
    }
    if (widget.isAndroid) {
      await _switchChannel(PushChannel.fcm, s);
    } else {
      await _guard(_refresh);
    }
  }

  Future<void> _disableOfficial(S s) async {
    final ok = await showShellConfirmSheet(
      context,
      title: s.tr('停用官方推送？', 'Turn off official push?'),
      message: s.tr('此服务器上所有设备将改为本地推送，应用在后台被回收后可能收不到通知。',
          'All devices on this server fall back to local push and may miss notifications once the app is killed.'),
      confirmLabel: s.tr('停用', 'Turn off'),
    );
    if (!ok) return;
    await _guard(() async {
      await _gw.putRoute(mode: PushRouteMode.localOnly);
      await _refresh();
    });
  }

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
                '未检测到 UnifiedPush 分发器，请先安装（如 ntfy）。',
                'No UnifiedPush distributor found. Install one (e.g. ntfy) first.',
              ));
          unawaited(_gw.openUnifiedPushGuide());
        }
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
        if (mounted) {
          setState(() => _testResult = s.tr('暂未收到送达结果，请稍后刷新。', 'No delivery result yet; check again shortly.'));
        }
      });

  // ---- Build ----

  static String methodLabel(PushMethod m, S s) => switch (m) {
        PushMethod.local => s.tr('本地推送', 'Local push'),
        PushMethod.official => s.tr('BotSeat 官方推送', 'BotSeat official push'),
        PushMethod.unifiedPush => 'UnifiedPush',
      };

  /// Why the official method cannot be chosen here, or null when it can.
  String? _officialBlocker(S s, PushRouteInfo? route, AndroidPushCapabilities? caps) {
    if (widget.isAndroid && !(caps?.fcmAvailable ?? false)) {
      return s.tr('此设备或安装包不支持 Google 推送服务', 'Google push services are unavailable on this device or build');
    }
    if (route == null) return s.tr('正在读取服务器状态…', 'Loading server status…');
    if (route.backgroundEnabled && !route.termsOutdated) return null;
    if (route.managedByEnterprise) {
      return s.tr('企业管理员尚未开启后台推送', 'Your enterprise admin has not enabled background push');
    }
    if (!route.canManage) return s.tr('需由服务器所有者开启', 'Only the server owner can turn this on');
    return null;
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final state = _gw.syncState.value;
    final route = state?.route;
    final caps = state?.capabilities;
    // Until the first registration pass finishes nothing is known about channel or capabilities.
    final loading = state == null;
    final method = pushMethodFor(isAndroid: widget.isAndroid, channel: state?.channel, route: route);
    final officialBlocker = loading ? s.tr('正在检测…', 'Checking…') : _officialBlocker(s, route, caps);
    final methods = <PushMethod>[
      PushMethod.local,
      PushMethod.official,
      if (widget.isAndroid) PushMethod.unifiedPush,
    ];

    String methodSubtitle(PushMethod m) => switch (m) {
          PushMethod.local => widget.isAndroid
              ? s.tr('与服务器保持后台连接，不经过任何第三方', 'Keeps a background connection to your server; no third party involved')
              : s.tr('仅在应用打开时显示提醒', 'Alerts only while the app is open'),
          PushMethod.official => officialBlocker ??
              s.tr('经 ${widget.isAndroid ? 'Google' : 'Apple'} 系统推送送达，内容端到端加密',
                  'Delivered by ${widget.isAndroid ? 'Google' : 'Apple'} system push, end-to-end encrypted'),
          PushMethod.unifiedPush => loading
              ? s.tr('正在检测…', 'Checking…')
              : (caps?.unifiedPushDistributors.isEmpty ?? true) && caps?.unifiedPushEndpoint == null
                  ? s.tr('需先安装分发器（如 ntfy）', 'Install a distributor (e.g. ntfy) first')
                  : s.tr('通过你选择的分发器接收推送', 'Delivered through the distributor you chose'),
        };

    final bool managedLocked = route?.managedByEnterprise == true && !widget.isAndroid;
    bool enabled(PushMethod m) {
      if (loading || _busy || managedLocked) return false;
      if (m == PushMethod.official) return officialBlocker == null;
      if (m == PushMethod.local && !widget.isAndroid) {
        return route?.canManage == true && !(route?.managedByEnterprise ?? false);
      }
      return true;
    }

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
            message: s.tr('推送方式已自动切换为「${methodLabel(method, s)}」。',
                'Push method switched automatically to "${methodLabel(method, s)}".'),
          ),
        if (state?.needsCredentials == true)
          ShellNotice(
            key: const ValueKey<String>('push-needs-credentials'),
            tone: NoticeTone.warning,
            message: s.tr('本地推送需要后台会话凭据，当前无法获取，请重新登录后重试。',
                'Local push needs background session credentials that are unavailable; sign in again and retry.'),
          ),
        GroupedSection(
          key: const ValueKey<String>('push-method-section'),
          header: s.tr('推送方式', 'Push method'),
          children: <Widget>[
            for (final m in methods)
              GroupedRow(
                key: ValueKey<String>('push-method-${m.name}'),
                title: methodLabel(m, s),
                subtitle: methodSubtitle(m),
                showChevron: false,
                trailing: (!loading && method == m) ? Icon(BotSeatIcons.check, size: 18) : null,
                onTap: (method == m || !enabled(m)) ? null : () => unawaited(_select(m, s)),
              ),
          ],
        ),
        if (!loading) ..._detailSection(s, method, route, caps),
      ],
    );
  }

  List<Widget> _detailSection(S s, PushMethod method, PushRouteInfo? route, AndroidPushCapabilities? caps) {
    final device = route?.device;
    final lastResult = GroupedRow(
      key: const ValueKey<String>('push-last-result-row'),
      icon: BotSeatIcons.clock,
      title: s.tr('最近送达结果', 'Last delivery result'),
      value: device?.lastResult == null
          ? s.tr('暂无', 'None')
          : '${device!.lastResult}${device.lastAt == null ? '' : ' · ${device.lastAt}'}',
    );
    final testRow = GroupedRow(
      key: const ValueKey<String>('push-test-row'),
      icon: BotSeatIcons.message,
      title: s.tr('发送测试推送', 'Send test push'),
      subtitle: _testResult,
      onTap: _busy ? null : () => unawaited(_sendTest(s)),
    );
    String yesNo(bool v, String yes, String no) => v ? yes : no;

    switch (method) {
      case PushMethod.local:
        if (!widget.isAndroid) {
          return <Widget>[
            GroupedSection(
              key: const ValueKey<String>('push-detail-local'),
              header: s.tr('本地推送', 'Local push'),
              footer: s.tr('iOS 不允许应用在后台保持连接，开启「BotSeat 官方推送」后才能在应用关闭时收到通知。',
                  'iOS does not allow background connections; turn on BotSeat official push to get notifications while the app is closed.'),
              children: <Widget>[lastResult],
            ),
          ];
        }
        return <Widget>[
          GroupedSection(
            key: const ValueKey<String>('push-detail-local'),
            header: s.tr('本地推送设置', 'Local push settings'),
            footer: s.tr('后台连接会显示一条常驻通知。部分国产系统还需允许自启动，否则应用被清理后将收不到通知。',
                'The background connection shows an ongoing notification. Some vendors also require auto-start, otherwise notifications stop after the app is cleared.'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('push-local-permission'),
                icon: BotSeatIcons.bell,
                title: s.tr('通知权限', 'Notification permission'),
                value: yesNo(caps?.notificationsAllowed ?? false, s.tr('已允许', 'Allowed'), s.tr('未允许', 'Not allowed')),
                onTap: _busy
                    ? null
                    : () => unawaited(_guard(() async {
                          await _gw.requestAndroidNotificationPermission();
                          await _refresh();
                        })),
              ),
              GroupedRow(
                key: const ValueKey<String>('push-local-battery'),
                icon: BotSeatIcons.bolt,
                title: s.tr('忽略电池优化', 'Ignore battery optimization'),
                value: yesNo(caps?.batteryExempt ?? false, s.tr('已忽略', 'On'), s.tr('未忽略', 'Off')),
                onTap: _busy
                    ? null
                    : () => unawaited(_guard(() async {
                          await _gw.requestAndroidBatteryExemption();
                          await _refresh();
                        })),
              ),
              GroupedRow(
                key: const ValueKey<String>('push-local-autostart'),
                icon: BotSeatIcons.refresh,
                title: s.tr('自启动设置', 'Auto-start settings'),
                onTap: () => unawaited(_gw.openAndroidAutoStartSettings()),
              ),
              lastResult,
              testRow,
            ],
          ),
        ];

      case PushMethod.official:
        final relay = route?.mode == PushRouteMode.relay;
        final ownerCanManage = (route?.canManage ?? false) && !(route?.managedByEnterprise ?? false);
        final status = switch (route?.mode) {
          PushRouteMode.relay => route!.managedByEnterprise
              ? s.tr('由企业管理员开启', 'Enabled by your enterprise admin')
              : route.official
                  ? s.tr('已开启 · 条款 v${route.termsAcceptedVersion ?? '-'}',
                      'On · terms v${route.termsAcceptedVersion ?? '-'}')
                  : s.tr('已开启 · 自定义中继', 'On · custom relay'),
          PushRouteMode.direct => s.tr('服务器自有凭据直连', 'Server sends with its own credentials'),
          _ => s.tr('未开启', 'Off'),
        };
        return <Widget>[
          GroupedSection(
            key: const ValueKey<String>('push-detail-official'),
            header: s.tr('官方推送设置', 'Official push settings'),
            footer: s.tr('通知内容在你的服务器上加密，官方中继与 Google / Apple 只能看到密文。开启与停用对此服务器上的所有设备生效。',
                'Content is encrypted on your server; the relay and Google / Apple only see ciphertext. Turning it on or off applies to every device on this server.'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('push-official-status'),
                icon: BotSeatIcons.cloud,
                title: s.tr('服务状态', 'Service status'),
                value: status,
              ),
              if (relay && route!.termsOutdated && ownerCanManage)
                GroupedRow(
                  key: const ValueKey<String>('push-official-reaccept'),
                  icon: BotSeatIcons.doc,
                  title: s.tr('服务条款已更新，请重新同意', 'Terms updated, please accept again'),
                  onTap: _busy ? null : () => unawaited(_enableOfficial(s, forceTerms: true)),
                ),
              if (route?.mode == PushRouteMode.direct && ownerCanManage)
                GroupedRow(
                  key: const ValueKey<String>('push-official-switch-relay'),
                  icon: BotSeatIcons.cloud,
                  title: s.tr('改用 BotSeat 官方中继', 'Use the BotSeat official relay instead'),
                  onTap: _busy ? null : () => unawaited(_enableOfficial(s, forceTerms: true)),
                ),
              lastResult,
              testRow,
              if (relay && ownerCanManage)
                GroupedRow(
                  key: const ValueKey<String>('push-official-disable'),
                  title: s.tr('停用官方推送', 'Turn off official push'),
                  destructive: true,
                  showChevron: false,
                  onTap: _busy ? null : () => unawaited(_disableOfficial(s)),
                ),
            ],
          ),
        ];

      case PushMethod.unifiedPush:
        final distributors = caps?.unifiedPushDistributors ?? const <String>[];
        return <Widget>[
          GroupedSection(
            key: const ValueKey<String>('push-detail-unifiedpush'),
            header: s.tr('UnifiedPush 设置', 'UnifiedPush settings'),
            footer: s.tr('推送经由你安装的分发器及其服务器（如 ntfy.sh 或自建 ntfy）送达。',
                'Pushes go through the distributor you installed and its server (e.g. ntfy.sh or your own ntfy).'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('push-up-distributor'),
                icon: BotSeatIcons.network,
                title: s.tr('分发器', 'Distributor'),
                value: distributors.isEmpty ? s.tr('未安装', 'Not installed') : distributors.join(', '),
                onTap: () => unawaited(_gw.openUnifiedPushGuide()),
              ),
              GroupedRow(
                key: const ValueKey<String>('push-up-endpoint'),
                icon: BotSeatIcons.link,
                title: s.tr('推送地址', 'Push endpoint'),
                value: caps?.unifiedPushEndpoint == null
                    ? s.tr('等待分发器登记', 'Waiting for distributor')
                    : s.tr('已登记', 'Registered'),
              ),
              lastResult,
              testRow,
            ],
          ),
        ];
    }
  }
}

/// Terms sheet shown before the official relay is turned on. Resolves to `true` once the user
/// ticked the agreement and confirmed.
Future<bool> showOfficialTermsSheet(
  BuildContext context, {
  required OfficialTerms terms,
  required Future<bool> Function(String url) openUrl,
}) async {
  final result = await showLiquidGlassSheet<bool>(
    context: context,
    detents: const <double>[0.78, 0.94],
    builder: (_) => _OfficialTermsSheet(terms: terms, openUrl: openUrl),
  );
  return result ?? false;
}

class _OfficialTermsSheet extends StatefulWidget {
  const _OfficialTermsSheet({required this.terms, required this.openUrl});

  final OfficialTerms terms;
  final Future<bool> Function(String url) openUrl;

  @override
  State<_OfficialTermsSheet> createState() => _OfficialTermsSheetState();
}

class _OfficialTermsSheetState extends State<_OfficialTermsSheet> {
  bool _checked = false;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final terms = widget.terms;
    return ShellSheetBody(
      key: const ValueKey<String>('push-terms-sheet'),
      title: s.tr('BotSeat 官方推送服务条款', 'BotSeat official push terms'),
      subtitle: s.tr('版本 ${terms.version}', 'Version ${terms.version}'),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('push-consent-cancel'),
          label: s.cancel,
          secondary: true,
          expand: true,
          onPressed: () => Navigator.of(context).pop(false),
        ),
        PrimaryActionPill(
          key: const ValueKey<String>('push-consent-confirm'),
          label: s.tr('同意并开启', 'Agree and turn on'),
          expand: true,
          onPressed: _checked ? () => Navigator.of(context).pop(true) : null,
        ),
      ],
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(20, 8, 20, 12),
          child: Text(
            terms.summaryFor(zh: s.isZh),
            key: const ValueKey<String>('push-terms-summary'),
            style: theme.typography.secondary.copyWith(color: theme.palette.text2),
          ),
        ),
        GroupedSection(
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('push-terms-link'),
              icon: BotSeatIcons.doc,
              title: s.tr('完整服务条款', 'Full terms of service'),
              onTap: () => unawaited(widget.openUrl(terms.termsUrl)),
            ),
            GroupedRow(
              key: const ValueKey<String>('push-privacy-link'),
              icon: BotSeatIcons.shield,
              title: s.tr('隐私政策', 'Privacy policy'),
              onTap: () => unawaited(widget.openUrl(terms.privacyUrl)),
            ),
          ],
        ),
        const SizedBox(height: 12),
        GroupedSection(
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('push-consent-check'),
              title: s.tr('我已阅读并同意服务条款与隐私政策', 'I have read and agree to the terms and privacy policy'),
              showChevron: false,
              onTap: () => setState(() => _checked = !_checked),
              trailing: CapsuleToggle(value: _checked, onChanged: (v) => setState(() => _checked = v)),
            ),
          ],
        ),
      ],
    );
  }
}
