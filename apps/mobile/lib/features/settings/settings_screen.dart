import 'dart:async';
import 'dart:io';

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_router.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

/// Settings root (`/settings`, mockup 02-settings.html).
///
/// Enterprise spaces hide every model / image / voice / web-search write
/// entry; the server group shows only the read-only Token usage row.
class SettingsScreen extends StatefulWidget {
  const SettingsScreen({super.key});

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  final TextEditingController _query = TextEditingController();
  bool _searching = false;
  String? _actionError;

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  void _push(String route) => Navigator.of(context).pushNamed(route);

  bool _matches(String title) {
    final q = _query.text.trim().toLowerCase();
    return q.isEmpty || title.toLowerCase().contains(q);
  }

  /// Builds a group with only the rows matching the current filter.
  Widget _group(String header, List<(String, Widget)> rows, {String? footer, Key? key}) {
    final visible = <Widget>[
      for (final r in rows)
        if (_matches(r.$1)) r.$2,
    ];
    if (visible.isEmpty) return const SizedBox.shrink();
    return GroupedSection(key: key, header: header, footer: footer, children: visible);
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final settings = controller.settings;
    final enterprise = controller.isEnterprise;

    final appearanceRows = AppearanceRows.build(context, controller);

    final preferences = <(String, Widget)>[
      (
        s.tr('通知', 'Notifications'),
        GroupedRow(
          key: const ValueKey<String>('settings-notifications'),
          icon: BotSeatIcons.bell,
          title: s.tr('通知', 'Notifications'),
          value: settings.botNotifications ? s.tr('已开启', 'On') : s.tr('已关闭', 'Off'),
          showChevron: true,
          onTap: () => _push(AppRoutes.settingsNotifications),
        ),
      ),
      (
        s.tr('时区', 'Time zone'),
        GroupedRow(
          key: const ValueKey<String>('settings-timezone'),
          icon: BotSeatIcons.clock,
          title: s.tr('时区', 'Time zone'),
          subtitle: s.tr('用于定时任务和时间显示', 'Used for routines and timestamps'),
          value: s.text(settings.timeZoneLabel),
          showChevron: true,
          onTap: () => _push(AppRoutes.settingsTimezone),
        ),
      ),
      (
        s.plugins,
        GroupedRow(
          key: const ValueKey<String>('settings-plugins'),
          icon: BotSeatIcons.puzzle,
          title: s.plugins,
          value: s.tr('已安装 ${controller.installedPluginCount}', '${controller.installedPluginCount} installed'),
          showChevron: true,
          onTap: () => _push(AppRoutes.plugins),
        ),
      ),
      (
        s.calendar,
        GroupedRow(
          key: const ValueKey<String>('settings-calendar'),
          icon: BotSeatIcons.calendar,
          title: s.calendar,
          subtitle: s.tr('订阅链接与 CalDAV 同步账号', 'Subscriptions and CalDAV accounts'),
          showChevron: true,
          onTap: () => _push(AppRoutes.calendarSettings),
        ),
      ),
      (
        s.tr('整理会话', 'Organize conversations'),
        GroupedRow(
          key: const ValueKey<String>('settings-sidebar'),
          icon: BotSeatIcons.sidebar,
          title: s.tr('整理会话', 'Organize conversations'),
          subtitle: s.tr('分区、排序与隐藏的会话', 'Sections, order and hidden conversations'),
          showChevron: true,
          onTap: () => _push(AppRoutes.sidebar),
        ),
      ),
    ];

    final tokenRow = (
      s.tokenUsage,
      GroupedRow(
        key: const ValueKey<String>('settings-token-usage'),
        icon: BotSeatIcons.chart,
        title: s.tokenUsage,
        subtitle: enterprise ? s.tr('仅本人在当前企业的用量', 'Only your usage in this enterprise') : null,
        value: enterprise ? s.readOnly : s.tr('本月 ${settings.tokenThisMonthLabel}', '${settings.tokenThisMonthLabel} this month'),
        trailing: enterprise ? Icon(BotSeatIcons.lock, size: 14, color: p.muted) : null,
        showChevron: true,
        onTap: () => _push(AppRoutes.settingsTokenUsage),
      ),
    );

    final server = <(String, Widget)>[
      if (!enterprise) ...<(String, Widget)>[
        (
          s.aiModels,
          GroupedRow(
            key: const ValueKey<String>('settings-ai-models'),
            icon: BotSeatIcons.sparkle,
            title: s.aiModels,
            subtitle: s.tr('所有机器人使用的服务商和模型', 'Providers and models for every bot'),
            value: settings.defaultModel,
            showChevron: true,
            onTap: () => _push(AppRoutes.settingsModels),
          ),
        ),
        (
          s.tr('图片生成', 'Image generation'),
          GroupedRow(
            key: const ValueKey<String>('settings-image-gen'),
            icon: BotSeatIcons.image,
            title: s.tr('图片生成', 'Image generation'),
            value: settings.imageGenerationEnabled ? s.tr('已开启', 'On') : s.tr('已关闭', 'Off'),
            showChevron: true,
            onTap: () => _showServerFeature(context, _ServerFeature.imageGeneration),
          ),
        ),
        (
          s.tr('网页搜索与抓取', 'Web search & fetch'),
          GroupedRow(
            key: const ValueKey<String>('settings-web-search'),
            icon: BotSeatIcons.search,
            title: s.tr('网页搜索与抓取', 'Web search & fetch'),
            value: s.tr('${settings.webSearchProviders} 个服务商', '${settings.webSearchProviders} providers'),
            showChevron: true,
            onTap: () => _showServerFeature(context, _ServerFeature.webSearch),
          ),
        ),
      ],
      // Enterprise keeps VAD/PTT voice preferences visible; custom voice model/key
      // selection is hidden inside the sheet (requirements §9.1).
      (
        s.tr('实时语音', 'Realtime voice'),
        GroupedRow(
          key: const ValueKey<String>('settings-realtime-voice'),
          icon: BotSeatIcons.wave,
          title: s.tr('实时语音', 'Realtime voice'),
          subtitle: enterprise ? s.tr('语音触发与交互偏好', 'VAD & push-to-talk preferences') : null,
          showChevron: true,
          onTap: () => _showServerFeature(context, _ServerFeature.realtimeVoice),
        ),
      ),
      tokenRow,
    ];

    final bots = <(String, Widget)>[
      (
        s.tr('角色模板', 'Role templates'),
        GroupedRow(
          key: const ValueKey<String>('settings-templates'),
          icon: BotSeatIcons.grid,
          title: s.tr('角色模板', 'Role templates'),
          subtitle: s.tr('从角色市场创建或共享模板', 'Create from or share to the marketplace'),
          showChevron: true,
          onTap: () => _push(AppRoutes.marketplace),
        ),
      ),
      (
        s.routines,
        GroupedRow(
          key: const ValueKey<String>('settings-routines'),
          icon: BotSeatIcons.clock,
          title: s.routines,
          value: '${controller.routines.where((r) => r.enabled).length}',
          showChevron: true,
          onTap: () => _push(AppRoutes.routines),
        ),
      ),
      (
        s.tr('机器人通知', 'Bot notifications'),
        GroupedRow(
          icon: BotSeatIcons.bell,
          title: s.tr('机器人通知', 'Bot notifications'),
          subtitle: s.tr('完成任务或需要你处理时通知', 'When a task finishes or needs you'),
          trailing: CapsuleToggle(
            key: const ValueKey<String>('settings-bot-notifications-toggle'),
            value: settings.botNotifications,
            semanticLabel: s.tr('机器人通知', 'Bot notifications'),
            onChanged: (v) => unawaited(_toggleBotNotifications(controller, v)),
          ),
        ),
      ),
      (
        s.tr('流式显示回复', 'Stream replies'),
        GroupedRow(
          icon: BotSeatIcons.message,
          title: s.tr('流式显示回复', 'Stream replies'),
          trailing: CapsuleToggle(
            value: settings.streamReplies,
            semanticLabel: s.tr('流式显示回复', 'Stream replies'),
            onChanged: (v) => controller.updateSettings((c) => c.copyWith(streamReplies: v)),
          ),
        ),
      ),
    ];

    final connections = <(String, Widget)>[
      (
        s.tr('网络共享', 'Network sharing'),
        GroupedRow(
          key: const ValueKey<String>('settings-network-sharing'),
          icon: BotSeatIcons.wifi,
          title: s.tr('网络共享', 'Network sharing'),
          subtitle: settings.networkSharing
              ? s.tr('● 共享已开启 · 云电脑经本机上网', '● Sharing on · cloud computer uses this device')
              : s.tr('已关闭', 'Off'),
          trailing: CapsuleToggle(
            value: settings.networkSharing,
            semanticLabel: s.tr('网络共享', 'Network sharing'),
            onChanged: (v) => unawaited(_toggleNetworkSharing(controller, v)),
          ),
          onTap: () => _push(AppRoutes.settingsNetwork),
        ),
      ),
      (
        s.tr('云电脑出口', 'Cloud computer egress'),
        GroupedRow(
          icon: BotSeatIcons.network,
          title: s.tr('云电脑出口', 'Cloud computer egress'),
          subtitle: s.tr('路由、代理地址、流量与速度', 'Route, proxy, traffic and speed'),
          showChevron: true,
          onTap: () => _push(AppRoutes.settingsNetwork),
        ),
      ),
      (
        s.outbox,
        GroupedRow(
          key: const ValueKey<String>('settings-outbox'),
          icon: BotSeatIcons.outbox,
          title: s.outbox,
          subtitle: s.tr('重试未能送达的消息', 'Retry undelivered messages'),
          trailing: settings.outboxPending > 0 ? CountBadge(count: settings.outboxPending) : null,
          showChevron: true,
          onTap: () => _push(AppRoutes.outbox),
        ),
      ),
      (
        s.tr('应用与服务端更新', 'App & server updates'),
        GroupedRow(
          key: const ValueKey<String>('settings-updates'),
          icon: BotSeatIcons.arrowUp,
          title: s.tr('应用与服务端更新', 'App & server updates'),
          subtitle: settings.serverUpdateVersion == null
              ? s.tr('已是最新版本', 'Up to date')
              : s.tr('服务端 ${settings.serverUpdateVersion} 可更新', 'Server ${settings.serverUpdateVersion} available'),
          trailing: settings.serverUpdateVersion == null
              ? null
              : StatusPill(label: s.tr('新版本', 'New'), tone: StatusTone.pendingApproval),
          showChevron: true,
          onTap: () => _showServerFeature(context, _ServerFeature.updates),
        ),
      ),
      (
        s.account,
        GroupedRow(
          key: const ValueKey<String>('settings-account'),
          icon: BotSeatIcons.person,
          title: s.account,
          subtitle: s.tr('用户信息、切换或添加空间', 'Profile, switch or add spaces'),
          showChevron: true,
          onTap: () => _push(AppRoutes.account),
        ),
      ),
    ];

    final developer = <(String, Widget)>[
      if (AppRouter.isStage1HarnessAllowed)
        (
          'Stage 1 FFI Debug Harness',
          GroupedRow(
            key: const ValueKey<String>('settings-stage1-harness'),
            icon: BotSeatIcons.code,
            title: 'Stage 1 FFI Debug Harness',
            subtitle: s.tr('Rust Core 桥接调试工具', 'Rust Core bridge diagnostics'),
            showChevron: true,
            onTap: () => _push(AppRoutes.stage1Harness),
          ),
        ),
    ];

    return ShellPage(
      key: const ValueKey<String>('settings-screen'),
      background: ShellBackground.grouped,
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('settings-search'),
          icon: _searching ? BotSeatIcons.close : BotSeatIcons.search,
          semanticLabel: s.search,
          onPressed: () => setState(() {
            _searching = !_searching;
            if (!_searching) _query.clear();
          }),
        ),
      ],
      children: <Widget>[
        ShellLargeTitle(s.settings),
        if (_searching)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: SearchPillField(
              key: const ValueKey<String>('settings-search-field'),
              controller: _query,
              autofocus: true,
              placeholder: s.tr('搜索设置', 'Search settings'),
              onChanged: (_) => setState(() {}),
            ),
          ),
        if (_actionError != null)
          ShellNotice(tone: NoticeTone.danger, message: _actionError!),
        if (controller.enterpriseFailClosed)
          ShellNotice(
            key: const ValueKey<String>('settings-fail-closed'),
            tone: NoticeTone.danger,
            title: s.enterpriseDisconnected,
            message: s.tr('不会回退到个人服务器；恢复连接后自动继续。', 'No fallback to your personal server; resumes after reconnecting.'),
          ),
        if (_query.text.trim().isEmpty) AccountSpaceCard(controller: controller),
        _group(s.appearanceAndLanguage, appearanceRows),
        _group(s.tr('偏好', 'Preferences'), preferences),
        _group(
          enterprise ? s.tr('企业服务', 'Enterprise') : s.tr('服务器', 'Server'),
          server,
          key: const ValueKey<String>('settings-server-group'),
          footer: enterprise
              ? s.tr('企业空间只使用 Hub 统一提供的模型，模型设置已隐藏。', 'Enterprise spaces only use Hub-provided models; model settings are hidden.')
              : null,
        ),
        _group(s.directory, bots),
        _group(s.tr('连接', 'Connections'), connections),
        _group(s.tr('开发者', 'Developer'), developer),
        const SizedBox(height: 18),
        if (_query.text.trim().isEmpty)
          Center(
            child: GestureDetector(
              key: const ValueKey<String>('settings-sign-out'),
              behavior: HitTestBehavior.opaque,
              onTap: () => _signOut(context, controller),
              child: SizedBox(
                height: BotSeatMetrics.minTouchTarget,
                child: Center(
                  widthFactor: 1,
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 24),
                    child: Text(s.signOut, style: theme.typography.button.copyWith(color: p.danger)),
                  ),
                ),
              ),
            ),
          ),
        const SizedBox(height: 6),
        Center(
          child: Text(
            s.tr('BotSeat ${settings.appVersion} · 服务端 ${settings.serverVersion}',
                'BotSeat ${settings.appVersion} · Server ${settings.serverVersion}'),
            key: const ValueKey<String>('settings-version'),
            style: theme.typography.caption.copyWith(color: p.faint),
          ),
        ),
      ],
    );
  }

  Future<void> _toggleBotNotifications(AppController controller, bool enabled) async {
    final prev = controller.settings.botNotifications;
    controller.updateSettings((c) => c.copyWith(botNotifications: enabled));
    setState(() => _actionError = null);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    try {
      await live.pushAndShare.updatePreferences(smartEnabled: enabled);
    } catch (err) {
      controller.updateSettings((c) => c.copyWith(botNotifications: prev));
      if (mounted) setState(() => _actionError = FfiSignInDelegate.formatMobileError(err));
    }
  }

  Future<void> _toggleNetworkSharing(AppController controller, bool enabled) async {
    final prev = controller.settings.networkSharing;
    if (!controller.isLive) {
      controller.updateSettings((c) => c.copyWith(networkSharing: enabled));
      return;
    }
    setState(() => _actionError = null);
    try {
      final label = !kIsWeb && Platform.isIOS
          ? 'BotSeat iOS'
          : (!kIsWeb && Platform.isAndroid ? 'BotSeat Android' : 'BotSeat Mobile');
      final snap = await ffi.egressSetEnabled(enabled: enabled, deviceLabel: label);
      controller.updateSettings((c) => c.copyWith(networkSharing: snap.enabled));
    } catch (err) {
      controller.updateSettings((c) => c.copyWith(networkSharing: prev));
      if (mounted) setState(() => _actionError = FfiSignInDelegate.formatMobileError(err));
    }
  }

  Future<void> _signOut(BuildContext context, AppController controller) async {
    final s = S.of(context);
    final ok = await showShellConfirmSheet(
      context,
      title: s.signOut,
      message: s.tr('退出后本机缓存的会话将被清除，已保存的空间地址会保留。',
          'Cached conversations on this device are cleared; saved space addresses are kept.'),
      confirmLabel: s.signOut,
    );
    if (!ok || !mounted) return;
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      await live.signOutActive();
    } else {
      controller.signOut();
    }
    if (!context.mounted) return;
    Navigator.of(context).pushNamedAndRemoveUntil(AppRoutes.login, (_) => false);
  }

  Future<void> _showServerFeature(BuildContext context, _ServerFeature feature) {
    return showLiquidGlassSheet<void>(
      context: context,
      detents: const <double>[0.5, 0.8],
      builder: (sheetContext) => _ServerFeatureSheet(feature: feature),
    );
  }
}

/// Account card with the one-tap personal ↔ enterprise space switcher.
class AccountSpaceCard extends StatelessWidget {
  const AccountSpaceCard({super.key, required this.controller});

  final AppController controller;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final user = controller.user;
    final active = controller.activeSpace;
    final spaceName = active == null ? s.personalSpace : s.text(active.name);
    return ShellCard(
      key: const ValueKey<String>('settings-account-card'),
      padding: const EdgeInsets.fromLTRB(14, 12, 12, 10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () => Navigator.of(context).pushNamed(AppRoutes.account),
            child: Row(
              children: <Widget>[
                Container(
                  width: 44,
                  height: 44,
                  alignment: Alignment.center,
                  decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                  child: Text(user?.initial ?? '?', style: theme.typography.pageTitle.copyWith(color: p.onPrimary, fontSize: 18)),
                ),
                const SizedBox(width: 11),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(user?.displayName ?? s.tr('未登录', 'Signed out'), style: theme.typography.rowTitle.copyWith(fontSize: 16)),
                      const SizedBox(height: 2),
                      Row(
                        children: <Widget>[
                          Container(
                            width: 6,
                            height: 6,
                            decoration: BoxDecoration(
                              color: controller.enterpriseFailClosed ? p.danger : p.okBright,
                              shape: BoxShape.circle,
                            ),
                          ),
                          const SizedBox(width: 5),
                          Flexible(
                            child: Text(
                              '$spaceName · ${displayHost(controller.serverUrl)}',
                              key: const ValueKey<String>('settings-account-server'),
                              style: theme.typography.caption,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                            ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
                Icon(BotSeatIcons.chevronRight, size: 16, color: p.faint),
              ],
            ),
          ),
          const SizedBox(height: 8),
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: Row(
              children: <Widget>[
                for (final space in controller.savedSpaces) ...<Widget>[
                  SpaceSwitchCapsule(
                    key: ValueKey<String>('settings-space-${space.id}'),
                    space: space,
                    selected: space.id == active?.id,
                    onTap: () {
                      final live = LiveBackendService.maybeOf(controller);
                      if (live != null && controller.isLive) {
                        live.switchSpace(space.id);
                      } else {
                        controller.switchSpace(space.id);
                      }
                    },
                  ),
                  const SizedBox(width: 6),
                ],
                GestureDetector(
                  key: const ValueKey<String>('settings-space-add'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () => Navigator.of(context).pushNamed(AppRoutes.account),
                  child: SizedBox(
                    height: BotSeatMetrics.minTouchTarget,
                    child: Center(
                      widthFactor: 1,
                      child: Container(
                        height: 30,
                        padding: const EdgeInsets.symmetric(horizontal: 11),
                        decoration: BoxDecoration(
                          borderRadius: BorderRadius.circular(999),
                          border: Border.all(color: p.separator),
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            Icon(BotSeatIcons.plus, size: 14, color: p.text2),
                            const SizedBox(width: 3),
                            Text(s.tr('切换/添加', 'Switch / add'), style: theme.typography.secondary.copyWith(color: p.text2)),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// One saved-space capsule ("● 个人空间", "🛡 星河科技 · 企业").
class SpaceSwitchCapsule extends StatelessWidget {
  const SpaceSwitchCapsule({super.key, required this.space, required this.selected, required this.onTap});

  final SavedSpace space;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final label = space.isEnterprise ? s.tr('${s.text(space.name)} · 企业', '${s.text(space.name)} · Enterprise') : s.text(space.name);
    final fg = selected ? p.onPrimary : p.text2;
    return Semantics(
      button: true,
      selected: selected,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          if (!selected) {
            playHaptic(HapticEffect.mediumImpact);
            onTap();
          }
        },
        child: SizedBox(
          height: BotSeatMetrics.minTouchTarget,
          child: Center(
            widthFactor: 1,
            child: AnimatedContainer(
              duration: GlassQualityScope.reduceMotionOf(context) ? Duration.zero : const Duration(milliseconds: 180),
              height: 30,
              padding: const EdgeInsets.symmetric(horizontal: 11),
              decoration: BoxDecoration(color: selected ? p.primary : p.surface, borderRadius: BorderRadius.circular(999)),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  if (space.isEnterprise)
                    Icon(BotSeatIcons.shield, size: 14, color: fg)
                  else
                    Container(
                      width: 5.5,
                      height: 5.5,
                      decoration: BoxDecoration(color: p.okBright, shape: BoxShape.circle),
                    ),
                  const SizedBox(width: 5),
                  Text(label, style: theme.typography.secondary.copyWith(color: fg, fontWeight: FontWeight.w600)),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Appearance & language rows shared by `/settings` and
/// `/settings/appearance`: theme, accent, language, haptics, reduce glass.
abstract final class AppearanceRows {
  static List<(String, Widget)> build(BuildContext context, AppController controller) {
    final s = S.of(context);
    return <(String, Widget)>[
      (
        s.theme,
        GroupedRow(
          icon: BotSeatIcons.sun,
          title: s.theme,
          trailing: SizedBox(
            width: 176,
            child: GlassSegmentedControl<ThemePreference>(
              key: const ValueKey<String>('settings-theme-seg'),
              selected: controller.themePreference,
              segments: <GlassSegment<ThemePreference>>[
                GlassSegment<ThemePreference>(value: ThemePreference.system, label: s.themeSystem),
                GlassSegment<ThemePreference>(value: ThemePreference.light, label: s.themeLight),
                GlassSegment<ThemePreference>(value: ThemePreference.dark, label: s.themeDark),
              ],
              onChanged: (v) => controller.themePreference = v,
            ),
          ),
        ),
      ),
      (
        s.accentColor,
        GroupedRow(
          icon: BotSeatIcons.swatch,
          title: s.accentColor,
          trailing: AccentDots(
            selected: controller.accent,
            onChanged: (a) => controller.accent = a,
          ),
        ),
      ),
      (
        s.language,
        GroupedRow(
          icon: BotSeatIcons.globe,
          title: s.language,
          trailing: SizedBox(
            width: 168,
            child: GlassSegmentedControl<AppLocale>(
              key: const ValueKey<String>('settings-language-seg'),
              selected: controller.locale,
              segments: <GlassSegment<AppLocale>>[
                GlassSegment<AppLocale>(value: AppLocale.zh, label: AppLocale.zh.displayName),
                GlassSegment<AppLocale>(value: AppLocale.en, label: AppLocale.en.displayName),
              ],
              onChanged: (v) => controller.locale = v,
            ),
          ),
        ),
      ),
      (
        s.hapticFeedback,
        GroupedRow(
          icon: BotSeatIcons.hand,
          title: s.hapticFeedback,
          subtitle: s.hapticFeedbackHint,
          trailing: CapsuleToggle(
            key: const ValueKey<String>('settings-haptics-toggle'),
            value: controller.hapticsEnabled,
            semanticLabel: s.hapticFeedback,
            onChanged: (v) => controller.hapticsEnabled = v,
          ),
        ),
      ),
      (
        s.reduceGlass,
        GroupedRow(
          icon: BotSeatIcons.eyeOff,
          title: s.reduceGlass,
          subtitle: s.reduceGlassHint,
          trailing: CapsuleToggle(
            key: const ValueKey<String>('settings-reduce-glass-toggle'),
            value: controller.reduceGlass,
            semanticLabel: s.reduceGlass,
            onChanged: (v) => controller.reduceGlass = v,
          ),
        ),
      ),
    ];
  }
}

/// Four accent color dots (black / blue / purple / green).
class AccentDots extends StatelessWidget {
  const AccentDots({super.key, required this.selected, required this.onChanged});

  final AccentColor selected;
  final ValueChanged<AccentColor> onChanged;

  static const Map<AccentColor, Color> swatches = <AccentColor, Color>{
    AccentColor.black: Color(0xFF111111),
    AccentColor.blue: Color(0xFF1769E0),
    AccentColor.purple: Color(0xFF7B4FD1),
    AccentColor.green: Color(0xFF1A7F54),
  };

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        for (final a in AccentColor.values)
          Semantics(
            button: true,
            selected: a == selected,
            label: a.name,
            child: GestureDetector(
              key: ValueKey<String>('accent-${a.name}'),
              behavior: HitTestBehavior.opaque,
              onTap: () {
                playHaptic(HapticEffect.selection);
                onChanged(a);
              },
              child: SizedBox(
                width: 32,
                height: BotSeatMetrics.minTouchTarget,
                child: Center(
                  child: Container(
                    width: 22,
                    height: 22,
                    decoration: BoxDecoration(
                      color: swatches[a],
                      shape: BoxShape.circle,
                      border: a == selected
                          ? Border.all(color: p.settingsSurface, width: 2.5)
                          : Border.all(color: p.hairline, width: 0.5),
                      boxShadow: a == selected
                          ? <BoxShadow>[BoxShadow(color: swatches[a]!, spreadRadius: 2)]
                          : null,
                    ),
                  ),
                ),
              ),
            ),
          ),
      ],
    );
  }
}

enum _ServerFeature { imageGeneration, realtimeVoice, webSearch, updates }

/// Lightweight personal-space server feature sheet (image / voice / web
/// search / updates). Never reachable in enterprise spaces.
class _ServerFeatureSheet extends StatefulWidget {
  const _ServerFeatureSheet({required this.feature});

  final _ServerFeature feature;

  @override
  State<_ServerFeatureSheet> createState() => _ServerFeatureSheetState();
}

class _ServerFeatureSheetState extends State<_ServerFeatureSheet> {
  bool _enabled = true;
  String _provider = '';

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final controller = AppScope.of(context);
    final settings = controller.settings;
    switch (widget.feature) {
      case _ServerFeature.imageGeneration:
        final providers = <String>['OpenAI gpt-image-2', 'Google Imagen 4', 'Flux 2 Pro'];
        if (_provider.isEmpty) _provider = providers.first;
        return ShellSheetBody(
          title: s.tr('图片生成', 'Image generation'),
          subtitle: s.tr('机器人生成或编辑图片时使用', 'Used when bots create or edit images'),
          children: <Widget>[
            GroupedSection(children: <Widget>[
              GroupedRow(
                title: s.tr('启用图片生成', 'Enable image generation'),
                trailing: CapsuleToggle(value: _enabled, onChanged: (v) => setState(() => _enabled = v)),
              ),
            ]),
            GroupedSection(
              header: s.tr('模型', 'Model'),
              children: <Widget>[
                for (final p in providers)
                  GroupedRow(
                    title: p,
                    trailing: p == _provider ? Icon(BotSeatIcons.check, size: 18, color: BotSeatTheme.of(context).palette.link) : null,
                    onTap: () => setState(() => _provider = p),
                  ),
              ],
            ),
          ],
        );
      case _ServerFeature.realtimeVoice:
        final enterprise = controller.isEnterprise;
        final voices = <String>['OpenAI Realtime', 'Gemini Live', s.tr('系统语音', 'System voice')];
        if (_provider.isEmpty) _provider = voices.first;
        return ShellSheetBody(
          title: s.tr('实时语音', 'Realtime voice'),
          subtitle: enterprise
              ? s.tr('企业空间由 Hub 统一管理语音模型，此处仅调整交互偏好', 'Voice models are managed by Hub; adjust interaction preferences here')
              : s.tr('通话与按住说话使用的语音模型与交互偏好', 'Voice model and interaction preferences for calls'),
          children: <Widget>[
            GroupedSection(
              header: s.tr('语音交互偏好', 'Interaction'),
              children: <Widget>[
                GroupedRow(
                  title: s.tr('自动语音检测（VAD）', 'Automatic voice detection (VAD)'),
                  subtitle: s.tr('关闭时改用按住说话（PTT）', 'Disable to default to Push-to-Talk'),
                  trailing: CapsuleToggle(value: _enabled, onChanged: (v) => setState(() => _enabled = v)),
                ),
              ],
            ),
            if (!enterprise)
              GroupedSection(
                key: const ValueKey<String>('realtime-voice-model-section'),
                header: s.tr('语音模型', 'Voice model'),
                children: <Widget>[
                  for (final v in voices)
                    GroupedRow(
                      title: v,
                      trailing: v == _provider ? Icon(BotSeatIcons.check, size: 18, color: BotSeatTheme.of(context).palette.link) : null,
                      onTap: () => setState(() => _provider = v),
                    ),
                ],
              ),
          ],
        );
      case _ServerFeature.webSearch:
        return ShellSheetBody(
          title: s.tr('网页搜索与抓取', 'Web search & fetch'),
          subtitle: s.tr('${settings.webSearchProviders} 个服务商按顺序回退', '${settings.webSearchProviders} providers with fallback'),
          children: <Widget>[
            GroupedSection(children: <Widget>[
              GroupedRow(title: 'Brave Search', value: s.tr('首选', 'Primary')),
              GroupedRow(title: 'Tavily', value: s.tr('备用', 'Fallback')),
              GroupedRow(title: 'Jina Reader', value: s.tr('网页抓取', 'Fetch')),
            ]),
          ],
        );
      case _ServerFeature.updates:
        return ShellSheetBody(
          title: s.tr('应用与服务端更新', 'App & server updates'),
          children: <Widget>[
            GroupedSection(children: <Widget>[
              GroupedRow(title: s.tr('当前应用版本', 'App version'), value: settings.appVersion),
              GroupedRow(title: s.tr('服务端版本', 'Server version'), value: settings.serverVersion),
              GroupedRow(
                title: s.tr('可用更新', 'Available update'),
                value: settings.serverUpdateVersion ?? s.tr('无', 'None'),
              ),
            ]),
          ],
        );
    }
  }
}
