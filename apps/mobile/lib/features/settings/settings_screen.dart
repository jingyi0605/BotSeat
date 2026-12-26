import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_router.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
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

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  void _push(String route) => Navigator.of(context).pushNamed(route);

  Future<void> _renameSpace(AppController controller, LiveBackendService live) async {
    final scope = controller.activeSpace?.id;
    final s = S.of(context);
    final input = TextEditingController(text: controller.personalSpaceName);
    final name = await showLiquidGlassSheet<String>(
      context: context,
      detents: const [0.46],
      builder: (sheetContext) => Padding(
        padding: const EdgeInsets.all(20),
        child: ListView(children: [
          ShellTextField(
            controller: input,
            label: s.tr('空间名称（最多 24 个字符）', 'Space name (up to 24 characters)'),
            placeholder: s.tr('留空恢复默认名称', 'Leave blank to reset'),
          ),
          const SizedBox(height: 12),
          PrimaryActionPill(
              label: s.save, expand: true, onPressed: () => Navigator.of(sheetContext).pop(input.text.trim())),
          PrimaryActionPill(
              label: s.cancel, secondary: true, expand: true, onPressed: () => Navigator.of(sheetContext).pop()),
        ]),
      ),
    );
    input.dispose();
    if (!mounted || name == null || scope != controller.activeSpace?.id) return;
    await live.saveSetting(() => live.savePreferences({'spaceName': name}));
  }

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

    final live = LiveBackendService.maybeOf(controller);
    final appearanceRows = AppearanceRows.build(context, controller);

    final preferences = <(String, Widget)>[
      if (!enterprise && controller.isLive && live != null)
        (
          s.tr('空间名称', 'Space name'),
          GroupedRow(
            title: s.tr('空间名称', 'Space name'),
            value: controller.personalSpaceName.isEmpty ? s.personalSpace : controller.personalSpaceName,
            showChevron: true,
            onTap: () => unawaited(_renameSpace(controller, live)),
          ),
        ),
      (
        s.tr('通知', 'Notifications'),
        GroupedRow(
          key: const ValueKey<String>('settings-notifications'),
          icon: BotSeatIcons.bell,
          title: s.tr('通知', 'Notifications'),
          value: settings.botNotifications ? s.tr('智能通知', 'Smart notifications') : s.tr('始终推送', 'Always send'),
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
        value: enterprise
            ? s.readOnly
            : s.tr('本月 ${settings.tokenThisMonthLabel}', '${settings.tokenThisMonthLabel} this month'),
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
          s.tr('实时语音', 'Realtime voice'),
          GroupedRow(
            key: const ValueKey<String>('settings-realtime-voice'),
            icon: BotSeatIcons.wave,
            title: s.tr('实时语音', 'Realtime voice'),
            value:
                settings.realtimeVoiceEnabled ? (settings.realtimeVoiceLabel ?? s.tr('已开启', 'On')) : s.tr('已关闭', 'Off'),
            showChevron: true,
            onTap: () => _showServerFeature(context, _ServerFeature.realtimeVoice),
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
        s.tr('智能通知', 'Smart notifications'),
        GroupedRow(
          icon: BotSeatIcons.bell,
          title: s.tr('智能通知', 'Smart notifications'),
          subtitle: s.tr('使用桌面端时暂停手机后台通知', 'Pause background mobile alerts while active on desktop'),
          trailing: CapsuleToggle(
            key: const ValueKey<String>('settings-bot-notifications-toggle'),
            value: settings.botNotifications,
            semanticLabel: s.tr('智能通知', 'Smart notifications'),
            onChanged: (v) {
              if (controller.isLive && live != null) {
                unawaited(live.saveSetting(() async {
                  await live.patchNotificationPreferences(smartEnabled: v);
                }));
              } else {
                controller.updateSettings((c) => c.copyWith(botNotifications: v));
              }
            },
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
            onChanged: (v) {
              if (controller.isLive && live != null) {
                unawaited(live.saveSetting(() => live.savePreferences({'streamBotReplies': v})));
              } else {
                controller.updateSettings((c) => c.copyWith(streamReplies: v));
              }
            },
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
            onChanged: (v) {
              controller.updateSettings((c) => c.copyWith(networkSharing: v));
              final live = LiveBackendService.maybeOf(controller);
              if (controller.isLive && live != null) {
                unawaited(live.patchBrowserNetwork(mode: v ? 'auto' : 'direct'));
              }
            },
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
              ? s.tr('企业空间只使用 Hub 统一提供的模型，模型设置已隐藏。',
                  'Enterprise spaces only use Hub-provided models; model settings are hidden.')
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
      detents: const <double>[0.58, 0.86],
      builder: (sheetContext) => _ServerFeatureSheet(feature: feature),
    );
  }
}

/// Account card — tapping opens `/account` directly to switch or add spaces.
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
      padding: const EdgeInsets.fromLTRB(14, 12, 12, 12),
      child: GestureDetector(
        key: const ValueKey<String>('settings-account-card-tap'),
        behavior: HitTestBehavior.opaque,
        onTap: () => Navigator.of(context).pushNamed(AppRoutes.account),
        child: Row(
          children: <Widget>[
            UserAvatarCircle(
              initial: user?.initial ?? '?',
              imageBytes: controller.avatarBytesFor(user?.avatarUrl),
              size: 44,
              fontSize: 18,
            ),
            const SizedBox(width: 11),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(user?.displayName ?? s.tr('未登录', 'Signed out'),
                      style: theme.typography.rowTitle.copyWith(fontSize: 16)),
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
    );
  }
}

/// Appearance & language rows shared by `/settings` and
/// `/settings/appearance`: theme, accent, language, haptics, reduce glass.
abstract final class AppearanceRows {
  static List<(String, Widget)> build(BuildContext context, AppController controller) {
    final s = S.of(context);
    final live = controller.isLive ? LiveBackendService.maybeOf(controller) : null;
    void saveLocal() {
      if (live != null) unawaited(live.saveSetting(live.appearance.save));
    }

    return <(String, Widget)>[
      if (controller.preferenceSaveFailed)
        (
          s.settings,
          ShellNotice(tone: NoticeTone.danger, message: s.tr('保存失败，请重试。', 'Could not save this setting. Try again.'))
        ),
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
              onChanged: (v) {
                controller.themePreference = v;
                saveLocal();
              },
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
            onChanged: (a) {
              if (live != null) {
                unawaited(live.saveSetting(() => live.savePreferences({'accent': a.name})));
              } else {
                controller.accent = a;
              }
            },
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
              onChanged: (v) {
                controller.locale = v;
                saveLocal();
              },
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
            onChanged: (v) {
              controller.hapticsEnabled = v;
              saveLocal();
            },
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
            onChanged: (v) {
              controller.reduceGlass = v;
              saveLocal();
            },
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
                      boxShadow: a == selected ? <BoxShadow>[BoxShadow(color: swatches[a]!, spreadRadius: 2)] : null,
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

/// Personal-space server feature sheet (image / voice / web search / updates),
/// wired directly to real backend endpoints in live mode.
class _ServerFeatureSheet extends StatefulWidget {
  const _ServerFeatureSheet({required this.feature});

  final _ServerFeature feature;

  @override
  State<_ServerFeatureSheet> createState() => _ServerFeatureSheetState();
}

class _ServerFeatureSheetState extends State<_ServerFeatureSheet> {
  bool _loaded = false;
  bool _loading = false;
  bool _saving = false;
  String? _error;
  Map<String, dynamic>? _data;

  // Preview-mode fallbacks only (never used when controller.isLive == true).
  bool _previewEnabled = true;
  String _previewChoice = '';

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_loaded) {
      _loaded = true;
      unawaited(_fetch());
    }
  }

  Future<void> _fetch() async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      Map<String, dynamic>? result;
      switch (widget.feature) {
        case _ServerFeature.imageGeneration:
          result = await live.fetchImageGenerationSettings();
        case _ServerFeature.realtimeVoice:
          result = await live.fetchVoiceSettings();
        case _ServerFeature.webSearch:
          result = await live.fetchWebProviders();
        case _ServerFeature.updates:
          result = await live.fetchSystemUpdate();
      }
      if (mounted) {
        setState(() {
          _data = result;
          _loading = false;
        });
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _loading = false;
          _error = err.toString();
        });
      }
    }
  }

  Future<void> _saveImageGen({Map<String, Object?>? model, Map<String, Object?>? editModel, int? maxCalls}) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null || _saving) return;
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final updated = await live.putImageGenerationSettings(
        model: model,
        editModel: editModel,
        maxCallsPerTurn: maxCalls,
      );
      if (mounted) {
        setState(() {
          _data = updated ?? _data;
          _saving = false;
        });
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _saving = false;
          _error = err.toString();
        });
      }
    }
  }

  Future<void> _saveVoice(Map<String, Object?> patch) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null || _saving) return;
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final updated = await live.putVoiceSettings(patch);
      if (mounted) {
        setState(() {
          _data = updated ?? _data;
          _saving = false;
        });
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _saving = false;
          _error = err.toString();
        });
      }
    }
  }

  Future<void> _switchUpdateChannel(String channel) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      setState(() {
        _saving = true;
        _error = null;
      });
      try {
        await live.setUpdateChannel(channel);
        final updated = await live.fetchSystemUpdate();
        if (mounted) {
          setState(() {
            _data = updated ?? _data;
            _saving = false;
          });
        }
      } catch (err) {
        if (mounted) {
          setState(() {
            _saving = false;
            _error = err.toString();
          });
        }
      }
    } else {
      controller.updateSettings((c) => c.copyWith(updateChannel: channel));
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final controller = AppScope.of(context);
    final settings = controller.settings;
    final p = BotSeatTheme.of(context).palette;

    switch (widget.feature) {
      case _ServerFeature.imageGeneration:
        if (!controller.isLive) {
          final providers = <String>['OpenAI gpt-image-2', 'Google Imagen 4', 'Flux 2 Pro'];
          if (_previewChoice.isEmpty) _previewChoice = providers.first;
          return ShellSheetBody(
            title: s.tr('图片生成', 'Image generation'),
            subtitle: s.tr('机器人生成或编辑图片时使用', 'Used when bots create or edit images'),
            children: <Widget>[
              GroupedSection(children: <Widget>[
                GroupedRow(
                  title: s.tr('启用图片生成', 'Enable image generation'),
                  trailing: CapsuleToggle(
                    value: _previewEnabled,
                    onChanged: (v) => setState(() => _previewEnabled = v),
                  ),
                ),
              ]),
              GroupedSection(
                header: s.tr('模型', 'Model'),
                children: <Widget>[
                  for (final m in providers)
                    GroupedRow(
                      title: m,
                      trailing: m == _previewChoice ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                      onTap: () => setState(() => _previewChoice = m),
                    ),
                ],
              ),
            ],
          );
        }
        final modelMap = _data?['model'] is Map ? _data!['model'] as Map : null;
        final editMap = _data?['editModel'] is Map ? _data!['editModel'] as Map : null;
        final currentProviderId = modelMap?['providerId']?.toString() ?? '';
        final currentModelId = modelMap?['modelId']?.toString() ?? '';
        final maxCalls = (_data?['maxCallsPerTurn'] as num?)?.toInt();
        final providers = (_data?['providers'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
        final enabled = currentModelId.isNotEmpty;

        return ShellSheetBody(
          title: s.tr('图片生成', 'Image generation'),
          subtitle: s.tr('机器人生成或编辑图片时使用', 'Used when bots create or edit images'),
          children: <Widget>[
            if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
            if (_loading)
              ShellNotice(message: s.tr('正在加载图片生成配置…', 'Loading image generation settings…'))
            else ...<Widget>[
              GroupedSection(children: <Widget>[
                GroupedRow(
                  title: s.tr('启用状态', 'Status'),
                  value: enabled ? s.tr('已启用', 'Enabled') : s.tr('未启用', 'Disabled'),
                  trailing: enabled
                      ? CapsuleToggle(
                          value: true,
                          onChanged: _saving
                              ? null
                              : (v) {
                                  if (!v) {
                                    unawaited(_saveImageGen(model: null, editModel: null, maxCalls: maxCalls));
                                  }
                                },
                        )
                      : null,
                ),
                GroupedRow(
                  title: s.tr('当前生成模型', 'Generation model'),
                  value: currentModelId.isEmpty
                      ? s.tr('未配置', 'Not configured')
                      : (currentProviderId.isEmpty ? currentModelId : '$currentProviderId / $currentModelId'),
                ),
                if (editMap != null && (editMap['modelId']?.toString().isNotEmpty ?? false))
                  GroupedRow(
                    title: s.tr('图片编辑模型', 'Edit model'),
                    value: '${editMap['providerId'] ?? ''} / ${editMap['modelId']}',
                  ),
                if (maxCalls != null)
                  GroupedRow(
                    title: s.tr('单轮上限', 'Max calls per turn'),
                    value: '$maxCalls',
                  ),
              ]),
              GroupedSection(
                header: s.tr('可用图片生成服务商（${providers.length}）', 'Available image providers (${providers.length})'),
                footer: providers.isEmpty
                    ? s.tr('请先在“AI 模型”中连接支持图片生成的服务商。', 'Connect a supported provider in AI Models first.')
                    : null,
                children: <Widget>[
                  if (providers.isEmpty)
                    GroupedRow(title: s.tr('暂无可用服务商', 'No compatible providers connected'))
                  else
                    for (final item in providers)
                      GroupedRow(
                        title: (item['displayName'] ?? item['id'] ?? '').toString(),
                        subtitle: (item['apiFormat'] ?? '').toString(),
                        trailing: (item['id']?.toString() == currentProviderId && enabled)
                            ? Icon(BotSeatIcons.check, size: 18, color: p.link)
                            : null,
                      ),
                ],
              ),
            ],
          ],
        );

      case _ServerFeature.realtimeVoice:
        if (!controller.isLive) {
          final voices = <String>['OpenAI Realtime', 'Gemini Live', s.tr('系统语音', 'System voice')];
          if (_previewChoice.isEmpty) _previewChoice = voices.first;
          return ShellSheetBody(
            title: s.tr('实时语音', 'Realtime voice'),
            subtitle: s.tr('通话与按住说话使用的语音模型', 'Voice model for calls and push-to-talk'),
            children: <Widget>[
              GroupedSection(children: <Widget>[
                for (final v in voices)
                  GroupedRow(
                    title: v,
                    trailing: v == _previewChoice ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                    onTap: () => setState(() => _previewChoice = v),
                  ),
              ]),
            ],
          );
        }
        final voiceEnabled = _data?['enabled'] == true;
        final realtimeMode = (_data?['realtimeMode'] ?? 'auto').toString();
        final defaultProvider = (_data?['defaultProvider'] ?? '').toString();
        final language = (_data?['language'] ?? '').toString();
        final caps = _data?['capabilities'] is Map ? _data!['capabilities'] as Map : const <dynamic, dynamic>{};
        final effectiveEngine = (caps['effectiveEngine'] ?? '').toString();
        final provs = _data?['providers'] is Map ? _data!['providers'] as Map : const <dynamic, dynamic>{};

        String modeLabel(String mode) => switch (mode) {
              'direct' => s.tr('直连', 'Direct'),
              'cascaded' => s.tr('级联', 'Cascaded'),
              _ => s.tr('自动', 'Auto'),
            };

        return ShellSheetBody(
          title: s.tr('实时语音', 'Realtime voice'),
          subtitle: s.tr('通话与语音转写使用的服务端语音配置', 'Server voice config for calls and transcription'),
          children: <Widget>[
            if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
            if (_loading)
              ShellNotice(message: s.tr('正在加载语音配置…', 'Loading voice settings…'))
            else ...<Widget>[
              GroupedSection(children: <Widget>[
                GroupedRow(
                  title: s.tr('启用实时语音', 'Enable realtime voice'),
                  trailing: CapsuleToggle(
                    value: voiceEnabled,
                    onChanged: _saving ? null : (v) => unawaited(_saveVoice(<String, Object?>{'enabled': v})),
                  ),
                ),
                GroupedRow(
                  title: s.tr('运行模式', 'Realtime mode'),
                  trailing: SizedBox(
                    width: 176,
                    child: GlassSegmentedControl<String>(
                      selected: realtimeMode,
                      segments: <GlassSegment<String>>[
                        GlassSegment<String>(value: 'auto', label: modeLabel('auto')),
                        GlassSegment<String>(value: 'direct', label: modeLabel('direct')),
                        GlassSegment<String>(value: 'cascaded', label: modeLabel('cascaded')),
                      ],
                      onChanged: (v) {
                        if (!_saving) unawaited(_saveVoice(<String, Object?>{'realtimeMode': v}));
                      },
                    ),
                  ),
                ),
                if (effectiveEngine.isNotEmpty)
                  GroupedRow(title: s.tr('当前生效引擎', 'Effective engine'), value: effectiveEngine),
                if (language.isNotEmpty) GroupedRow(title: s.tr('识别语言', 'Language'), value: language),
              ]),
              GroupedSection(
                header: s.tr('服务端语音服务商状态', 'Voice provider status'),
                children: <Widget>[
                  for (final entry in <String>['volcengine', 'deepgram', 'gemini'])
                    GroupedRow(
                      title: switch (entry) {
                        'volcengine' => s.tr('火山引擎 (Volcengine)', 'Volcengine'),
                        'deepgram' => 'Deepgram',
                        _ => 'Google Gemini Live',
                      },
                      subtitle: defaultProvider == entry ? s.tr('默认服务商', 'Default provider') : null,
                      value: (provs[entry] is Map && provs[entry]['configured'] == true)
                          ? s.tr('已配置', 'Configured')
                          : s.tr('未配置', 'Not configured'),
                      trailing: defaultProvider == entry ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                      onTap: _saving ? null : () => unawaited(_saveVoice(<String, Object?>{'defaultProvider': entry})),
                    ),
                ],
              ),
            ],
          ],
        );

      case _ServerFeature.webSearch:
        if (!controller.isLive) {
          return ShellSheetBody(
            title: s.tr('网页搜索与抓取', 'Web search & fetch'),
            subtitle: s.tr(
              '${settings.webSearchProviders} 个服务商按顺序回退',
              '${settings.webSearchProviders} providers with fallback',
            ),
            children: <Widget>[
              GroupedSection(children: <Widget>[
                GroupedRow(title: 'Brave Search', value: s.tr('首选', 'Primary')),
                GroupedRow(title: 'Tavily', value: s.tr('备用', 'Fallback')),
                GroupedRow(title: 'Jina Reader', value: s.tr('网页抓取', 'Fetch')),
              ]),
            ],
          );
        }
        final searchMap = _data?['search'] is Map ? _data!['search'] as Map : const <dynamic, dynamic>{};
        final fetchMap = _data?['fetch'] is Map ? _data!['fetch'] as Map : const <dynamic, dynamic>{};
        final searchList = (searchMap['providers'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
        final fetchList = (fetchMap['providers'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
        final searchStates = <String, Map>{
          for (final item in (_data?['searchProviders'] as List? ?? const <dynamic>[]).whereType<Map>())
            (item['provider'] ?? '').toString(): item,
        };
        final fetchStates = <String, Map>{
          for (final item in (_data?['fetchProviders'] as List? ?? const <dynamic>[]).whereType<Map>())
            (item['provider'] ?? '').toString(): item,
        };
        final searchStrategy = (searchMap['strategy'] ?? 'failover').toString();
        final fetchStrategy = (fetchMap['strategy'] ?? 'failover').toString();

        String strategyText(String st) => switch (st) {
              'round_robin' => s.tr('轮询负载均衡', 'Round-robin'),
              'manual' => s.tr('手动指定', 'Manual'),
              _ => s.tr('按顺序故障转移', 'Failover order'),
            };

        return ShellSheetBody(
          title: s.tr('网页搜索与抓取', 'Web search & fetch'),
          subtitle: s.tr(
            '搜索：${strategyText(searchStrategy)} · 抓取：${strategyText(fetchStrategy)}',
            'Search: ${strategyText(searchStrategy)} · Fetch: ${strategyText(fetchStrategy)}',
          ),
          children: <Widget>[
            if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
            if (_loading)
              ShellNotice(message: s.tr('正在加载搜索与抓取服务商…', 'Loading web providers…'))
            else ...<Widget>[
              GroupedSection(
                header: s.tr('网页搜索服务商', 'Web Search Providers'),
                children: <Widget>[
                  if (searchList.isEmpty && searchStates.isEmpty)
                    GroupedRow(title: s.tr('未配置搜索服务商', 'No search providers configured'))
                  else
                    for (var i = 0; i < (searchList.isNotEmpty ? searchList.length : searchStates.length); i++)
                      () {
                        final id = searchList.isNotEmpty ? searchList[i] : searchStates.keys.elementAt(i);
                        final st = searchStates[id];
                        final hasKey = st?['hasApiKey'] == true;
                        return GroupedRow(
                          title: id,
                          subtitle: searchList.isNotEmpty
                              ? (i == 0 ? s.tr('首选', 'Primary') : s.tr('顺位 ${i + 1}', 'Priority ${i + 1}'))
                              : null,
                          value: hasKey ? s.tr('已配置密钥', 'Key set') : s.tr('默认 / 免密钥', 'Default'),
                        );
                      }(),
                ],
              ),
              GroupedSection(
                header: s.tr('网页抓取服务商', 'Web Fetch Providers'),
                children: <Widget>[
                  if (fetchList.isEmpty && fetchStates.isEmpty)
                    GroupedRow(title: s.tr('未配置抓取服务商', 'No fetch providers configured'))
                  else
                    for (var i = 0; i < (fetchList.isNotEmpty ? fetchList.length : fetchStates.length); i++)
                      () {
                        final id = fetchList.isNotEmpty ? fetchList[i] : fetchStates.keys.elementAt(i);
                        final st = fetchStates[id];
                        final hasKey = st?['hasApiKey'] == true;
                        return GroupedRow(
                          title: id,
                          subtitle: fetchList.isNotEmpty
                              ? (i == 0 ? s.tr('首选', 'Primary') : s.tr('顺位 ${i + 1}', 'Priority ${i + 1}'))
                              : null,
                          value: hasKey ? s.tr('已配置密钥', 'Key set') : s.tr('默认 / 免密钥', 'Default'),
                        );
                      }(),
                ],
              ),
            ],
          ],
        );

      case _ServerFeature.updates:
        final updateStatus = _data?['status']?.toString();
        final updateMsg = _data?['message']?.toString().trim() ?? '';
        return ShellSheetBody(
          title: s.tr('应用与服务端更新', 'App & server updates'),
          children: <Widget>[
            if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
            GroupedSection(children: <Widget>[
              GroupedRow(title: s.tr('当前应用版本', 'App version'), value: settings.appVersion),
              GroupedRow(title: s.tr('服务端版本', 'Server version'), value: settings.serverVersion),
              GroupedRow(
                title: s.tr('更新通道', 'Update channel'),
                trailing: SizedBox(
                  width: 152,
                  child: GlassSegmentedControl<String>(
                    key: const ValueKey<String>('updates-channel-seg'),
                    selected: settings.updateChannel,
                    segments: <GlassSegment<String>>[
                      GlassSegment<String>(value: 'stable', label: s.tr('稳定版', 'Stable')),
                      GlassSegment<String>(value: 'beta', label: 'Beta'),
                    ],
                    onChanged: (v) {
                      if (!_saving && v != settings.updateChannel) {
                        unawaited(_switchUpdateChannel(v));
                      }
                    },
                  ),
                ),
              ),
              GroupedRow(
                title: s.tr('可用更新', 'Available update'),
                value: settings.serverUpdateVersion ?? s.tr('已是最新', 'Up to date'),
                subtitle: updateMsg.isNotEmpty
                    ? updateMsg
                    : (updateStatus != null && updateStatus != 'idle' ? updateStatus : null),
              ),
            ]),
          ],
        );
    }
  }
}
