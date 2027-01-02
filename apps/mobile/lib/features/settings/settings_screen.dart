import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/features/settings/updates_sheet.dart';
import 'package:botseat_mobile/features/updates/app_update_service.dart' show normalizeInstalledVersion;
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_router.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/foundation.dart' show TargetPlatform, defaultTargetPlatform;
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

  void _push(String route) {
    final host = EmbeddedPaneHost.maybeOf(context);
    if (host?.onNavigate != null && host!.onNavigate!(route, null)) return;
    Navigator.of(context).pushNamed(route);
  }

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
    final updateIndicator = controller.updateIndicator;

    final live = LiveBackendService.maybeOf(controller);
    final appearanceRows = AppearanceRows.build(context, controller);

    final preferences = <(String, Widget)>[
      if (!enterprise && controller.isLive && live != null)
        (
          s.tr('空间名称', 'Space name'),
          GroupedRow(
            icon: BotSeatIcons.house,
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
            value: settings.imageGenerationEnabled
                ? (settings.imageGenerationModelLabel ?? s.tr('已开启', 'On'))
                : s.tr('已关闭', 'Off'),
            showChevron: true,
            onTap: () => _push(AppRoutes.settingsImageGeneration),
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
          s.tr('工具管理', 'Tool management'),
          GroupedRow(
            key: const ValueKey<String>('settings-tools'),
            icon: BotSeatIcons.filter,
            title: s.tr('工具管理', 'Tool management'),
            value: settings.webSearchProviders > 0
                ? s.tr('${settings.webSearchProviders} 个服务商 · 权限', '${settings.webSearchProviders} providers · permissions')
                : s.tr('服务商与权限', 'Providers & permissions'),
            showChevron: true,
            onTap: () => _push(AppRoutes.settingsTools),
          ),
        ),
      ],
      tokenRow,
    ];

    final bots = <(String, Widget)>[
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
    ];

    final updates = <(String, Widget)>[
      (
        s.tr('应用与服务端更新', 'App and server updates'),
        GroupedRow(
          key: const ValueKey<String>('settings-updates'),
          icon: BotSeatIcons.arrowUp,
          title: s.tr('应用与服务端更新', 'App and server updates'),
          subtitle: updateIndicator.settingsSummary(
            currentAppVersion: normalizeInstalledVersion(settings.appVersion) ?? settings.appVersion,
            currentServerVersion: controller.isLive && !enterprise ? normalizeInstalledVersion(settings.serverVersion) : null,
            isZh: s.isZh,
          ),
          trailing: updateIndicator.hasAnyUpdate
              ? StatusPill(
                  key: const ValueKey<String>('settings-updates-badge'),
                  label: updateIndicator.badgeLabel(isZh: s.isZh),
                  tone: StatusTone.pendingApproval,
                )
              : null,
          showChevron: true,
          onTap: () => _showServerFeature(context, _ServerFeature.updates),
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

    final embedded = EmbeddedPaneHost.maybeOf(context)?.embedded ?? false;
    return ShellPage(
      key: const ValueKey<String>('settings-screen'),
      background: ShellBackground.grouped,
      title: embedded ? s.settings : null,
      trailing: <Widget>[
        if (embedded)
          PaneHeaderIconButton(
            key: const ValueKey<String>('settings-search'),
            icon: _searching ? BotSeatIcons.close : BotSeatIcons.search,
            semanticLabel: s.search,
            active: _searching,
            onPressed: () => setState(() {
              _searching = !_searching;
              if (!_searching) _query.clear();
            }),
          )
        else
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
        if (!embedded) ShellLargeTitle(s.settings),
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
        if (enterprise && controller.enterpriseBranding != null)
          _group(
            s.tr('企业品牌与程序图标', 'Enterprise Branding & App Icon'),
            <(String, Widget)>[
              if (controller.enterpriseBranding!.enableRuntimeAppIcon)
                (
                  s.tr('添加企业桌面图标', 'Add Enterprise Home Screen Icon'),
                  GroupedRow(
                    key: const ValueKey<String>('settings-enterprise-home-icon'),
                    icon: BotSeatIcons.image,
                    title: defaultTargetPlatform == TargetPlatform.iOS
                        ? s.tr('安装企业桌面图标（描述文件）', 'Install Enterprise Home Icon')
                        : s.tr('添加企业桌面图标', 'Pin Enterprise Home Icon'),
                    subtitle: defaultTargetPlatform == TargetPlatform.iOS
                        ? s.tr(
                            '通过企业描述文件在主屏幕添加企业专属图标入口',
                            'Adds an enterprise-branded Home Screen shortcut via Safari profile',
                          )
                        : s.tr(
                            '使用企业自定义图标在桌面创建直达企业空间的快捷入口',
                            'Creates a Home Screen shortcut using the enterprise custom icon',
                          ),
                    trailing: Icon(BotSeatIcons.chevronRight, size: 18, color: p.muted),
                    onTap: () {
                      final b = controller.enterpriseBranding!;
                      final label = b.shortName.isNotEmpty
                          ? b.shortName
                          : (b.brandName.isNotEmpty ? b.brandName : controller.effectiveBrandName);
                      if (defaultTargetPlatform == TargetPlatform.iOS) {
                        final clipUrl = b.iosWebClipUrl(controller.serverUrl);
                        if (clipUrl != null) {
                          PlatformBrandIconChannel.openIosWebClipInstallUrl(clipUrl);
                        }
                      } else {
                        final deepLink =
                            'botseat://app/v1/enterprise/open?hub=${Uri.encodeComponent(controller.serverUrl)}';
                        PlatformBrandIconChannel.pinEnterpriseShortcut(
                          shortcutId: 'enterprise_${controller.activeSpace?.id ?? "default"}',
                          shortLabel: label,
                          longLabel: b.brandName.isNotEmpty ? b.brandName : label,
                          deepLinkUrl: deepLink,
                          iconBytes: controller.brandAppIconBytes,
                        );
                      }
                    },
                  ),
                ),
              if (controller.enterpriseBranding!.supportContact.isNotEmpty)
                (
                  s.tr('企业 IT 支持', 'Enterprise IT Support'),
                  GroupedRow(
                    icon: BotSeatIcons.info,
                    title: s.tr('IT 支持', 'IT Support'),
                    subtitle: controller.enterpriseBranding!.supportContact,
                  ),
                ),
            ],
          ),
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
        _group(s.tr('更新', 'Updates'), updates, key: const ValueKey<String>('settings-updates-group')),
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
            (controller.enterpriseBranding?.copyrightText.isNotEmpty ?? false)
                ? '${controller.enterpriseBranding!.copyrightText} · ${settings.appVersion}'
                : (controller.enterpriseBranding?.hidePoweredBy ?? false)
                    ? '${controller.effectiveBrandName} ${settings.appVersion}'
                    : s.tr('BotSeat ${settings.appVersion} · 服务端 ${settings.serverVersion}',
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
        onTap: () {
          final host = EmbeddedPaneHost.maybeOf(context);
          if (host?.onNavigate != null && host!.onNavigate!(AppRoutes.account, null)) return;
          Navigator.of(context).pushNamed(AppRoutes.account);
        },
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
/// `/settings/appearance`: theme, accent, display mode, language, haptics,
/// reduce glass.
abstract final class AppearanceRows {
  static List<(String, Widget)> build(BuildContext context, AppController controller) {
    final s = S.of(context);
    final d = BotSeatTheme.of(context).density;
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
            width: d.isCompact ? 176 : 192,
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
        s.displayMode,
        GroupedRow(
          icon: BotSeatIcons.textSize,
          title: s.displayMode,
          trailing: SizedBox(
            width: d.isCompact ? 148 : 160,
            child: GlassSegmentedControl<DisplayMode>(
              key: const ValueKey<String>('settings-display-mode-seg'),
              selected: controller.displayMode,
              segments: <GlassSegment<DisplayMode>>[
                GlassSegment<DisplayMode>(value: DisplayMode.normal, label: s.displayModeNormal),
                GlassSegment<DisplayMode>(value: DisplayMode.compact, label: s.displayModeCompact),
              ],
              onChanged: (v) {
                controller.displayMode = v;
                saveLocal();
              },
            ),
          ),
        ),
      ),
      (
        s.language,
        GroupedRow(
          icon: BotSeatIcons.globe,
          title: s.language,
          trailing: SizedBox(
            width: d.isCompact ? 168 : 176,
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

enum _ServerFeature { realtimeVoice, updates }

/// Opens the App & server updates sheet (used by the lower-left update tag).
Future<void> showAppUpdatesSheet(BuildContext context) {
  return showLiquidGlassSheet<void>(
    context: context,
    detents: const <double>[0.58, 0.86],
    builder: (sheetContext) => const _ServerFeatureSheet(feature: _ServerFeature.updates),
  );
}

/// Personal-space server feature sheet (voice / updates),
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

  // Preview-mode fallback only (never used when controller.isLive == true).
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
        case _ServerFeature.realtimeVoice:
          result = await live.fetchVoiceSettings();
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
    final p = BotSeatTheme.of(context).palette;

    switch (widget.feature) {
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
                    width: BotSeatTheme.of(context).density.isCompact ? 176 : 196,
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

      case _ServerFeature.updates:
        return UpdatesSheetBody(
          initialServerUpdate: _data,
          onSwitchChannel: _switchUpdateChannel,
        );
    }
  }
}
