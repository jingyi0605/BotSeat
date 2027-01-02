import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/plugins/plugin_logo.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/live_plugins_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

enum PluginsTab { catalog, online, installed }

/// Live backend only when the app is connected to a server (preview mode stays local).
LiveBackendService? _connectedLive(AppController controller) =>
    controller.isLive ? LiveBackendService.maybeOf(controller) : null;

/// Plugins center (`/plugins`, mockup 04-plugins.html).
///
/// Live glass: top bar (1) + bottom "添加自定义 MCP" capsule (1) + one sheet.
class PluginsScreen extends StatefulWidget {
  const PluginsScreen({
    super.key,
    this.initialTab = PluginsTab.catalog,
    this.oauthState,
    this.oauthCode,
  });

  final PluginsTab initialTab;
  final String? oauthState;
  final String? oauthCode;

  @override
  State<PluginsScreen> createState() => _PluginsScreenState();
}

class _PluginsScreenState extends State<PluginsScreen> {
  static const LocalizedText _thirdPartyChipKey = LocalizedText('第三方', 'Third-party');

  late PluginsTab _tab = widget.initialTab;
  final TextEditingController _query = TextEditingController();

  /// Null = "推荐 / Featured" (all categories).
  LocalizedText? _category;
  bool _initialized = false;
  String? _installError;
  String? _oauthNotice;
  bool _oauthHandled = false;

  // Online marketplace state (Spec 010.6).
  List<OnlineMarketplaceApp>? _liveOnlineItems;
  String? _onlineNextCursor;

  /// Query that produced [_onlineNextCursor]; "load more" always pages this query.
  String _onlineActiveQuery = '';

  /// Monotonic request id so a slower, older search never overwrites a newer one.
  int _onlineRequestSeq = 0;
  bool _onlineHasMore = false;
  bool _onlineLoading = false;
  String? _onlineError;
  bool _onlineFetchedOnce = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      unawaited(live.refreshPlugins());
    }
    if (_tab == PluginsTab.online) {
      unawaited(Future<void>.microtask(() => _loadOnlineMarket(controller)));
    }
    if (!_oauthHandled &&
        widget.oauthState != null &&
        widget.oauthState!.isNotEmpty &&
        widget.oauthCode != null &&
        widget.oauthCode!.isNotEmpty) {
      _oauthHandled = true;
      unawaited(_handleOAuthCallback(widget.oauthState!, widget.oauthCode!));
    }
  }

  Future<void> _handleOAuthCallback(String state, String code) async {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (live == null) {
      if (mounted) {
        setState(() => _installError =
            s.tr('未连接服务端，无法完成 OAuth 回调交换', 'Not connected to live server — cannot complete OAuth callback'));
      }
      return;
    }
    try {
      await live.plugins.completeOAuthCallback(state: state, code: code);
      if (mounted) {
        setState(() {
          _installError = null;
          _oauthNotice = s.tr('插件 OAuth 授权已完成', 'Plugin OAuth authorization completed');
        });
        playHaptic(HapticEffect.success);
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _oauthNotice = null;
          _installError = FfiSignInDelegate.formatMobileError(err);
        });
        playHaptic(HapticEffect.error);
      }
    }
  }

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  bool _isInstalled(PluginItem p) => p.state != PluginConnectionState.notInstalled;

  List<OnlineMarketplaceApp> _visibleCommunityPlugins(AppController controller) {
    final knownIds = <String>{for (final p in controller.plugins) p.id.toLowerCase()};
    return controller.communityPlugins.where((app) {
      if (app.installed) return false;
      if (app.appSlug != null && knownIds.contains(app.appSlug!.toLowerCase())) return false;
      if (knownIds.contains(app.id.toLowerCase())) return false;
      return true;
    }).toList();
  }

  List<PluginItem> _filter(List<PluginItem> all, S s) {
    final q = _query.text.trim().toLowerCase();
    return all.where((p) {
      if (_tab == PluginsTab.installed && !_isInstalled(p)) return false;
      if (_category == _thirdPartyChipKey) {
        if (!p.isThirdParty) return false;
      } else if (_category != null && p.category != _category) {
        return false;
      }
      if (q.isEmpty) return true;
      return p.name.zh.toLowerCase().contains(q) ||
          p.name.en.toLowerCase().contains(q) ||
          s.text(p.description).toLowerCase().contains(q) ||
          s.text(p.category).toLowerCase().contains(q) ||
          (p.author?.toLowerCase().contains(q) ?? false);
    }).toList();
  }

  List<OnlineMarketplaceApp> _filterCommunity(List<OnlineMarketplaceApp> items) {
    if (_category != null && _category != _thirdPartyChipKey) return const <OnlineMarketplaceApp>[];
    final q = _query.text.trim().toLowerCase();
    if (q.isEmpty) return items;
    return items.where((app) {
      return app.title.toLowerCase().contains(q) ||
          (app.titleZh?.toLowerCase().contains(q) ?? false) ||
          app.description.toLowerCase().contains(q) ||
          (app.descriptionZh?.toLowerCase().contains(q) ?? false) ||
          app.id.toLowerCase().contains(q);
    }).toList();
  }

  Future<void> _loadOnlineMarket(
    AppController controller, {
    String? query,
    String? cursor,
    bool append = false,
  }) async {
    if (!mounted) return;
    final live = _connectedLive(controller);
    if (live == null) {
      setState(() {
        _onlineFetchedOnce = true;
        _onlineLoading = false;
        _onlineError = null;
      });
      return;
    }
    final seq = ++_onlineRequestSeq;
    setState(() {
      _onlineLoading = true;
      _onlineError = null;
    });
    try {
      final page = await live.searchOnlineDirectory(query: query, cursor: cursor, limit: 24);
      if (!mounted || seq != _onlineRequestSeq) return;
      setState(() {
        _onlineActiveQuery = query?.trim() ?? '';
        if (append && _liveOnlineItems != null) {
          final seen = <String>{for (final x in _liveOnlineItems!) x.id};
          _liveOnlineItems = <OnlineMarketplaceApp>[
            ..._liveOnlineItems!,
            for (final x in page.items)
              if (!seen.contains(x.id)) x,
          ];
        } else {
          _liveOnlineItems = page.items;
        }
        _onlineNextCursor = page.nextCursor;
        _onlineHasMore = page.hasMore;
        _onlineFetchedOnce = true;
      });
    } catch (err) {
      if (!mounted || seq != _onlineRequestSeq) return;
      setState(() {
        _onlineError = FfiSignInDelegate.formatMobileError(err);
        _onlineFetchedOnce = true;
      });
    } finally {
      if (mounted && seq == _onlineRequestSeq) setState(() => _onlineLoading = false);
    }
  }

  void _onTabChanged(AppController controller, PluginsTab next) {
    setState(() {
      _tab = next;
      _category = null;
    });
    if (next == PluginsTab.online && !_onlineFetchedOnce && !_onlineLoading) {
      unawaited(_loadOnlineMarket(controller, query: _query.text));
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final all = controller.plugins;
    final categories = <LocalizedText>[];
    for (final p in all) {
      if (!categories.contains(p.category)) categories.add(p.category);
    }
    final communityAll = _visibleCommunityPlugins(controller);
    final hasAnyThirdParty = all.any((p) => p.isThirdParty) || communityAll.isNotEmpty;
    final filtered = _filter(all, s);
    final filteredCommunity =
        _tab == PluginsTab.catalog ? _filterCommunity(communityAll) : const <OnlineMarketplaceApp>[];
    final showFeatured = _tab == PluginsTab.catalog && _category == null && _query.text.trim().isEmpty;
    final featured = showFeatured ? all.where((p) => p.featured && !p.isThirdParty).toList() : const <PluginItem>[];
    final rows = _tab == PluginsTab.catalog
        ? filtered.where((p) => !p.isThirdParty && !(showFeatured && p.featured)).toList()
        : filtered;
    final thirdPartyRows =
        _tab == PluginsTab.catalog ? filtered.where((p) => p.isThirdParty).toList() : const <PluginItem>[];
    final onlineItems = _buildOnlineList(controller);

    final embedded = EmbeddedPaneHost.maybeOf(context)?.embedded ?? false;
    return ShellPage(
      key: const ValueKey<String>('plugins-screen'),
      title: s.plugins,
      background: ShellBackground.plain,
      trailing: <Widget>[
        if (embedded) ...<Widget>[
          PaneHeaderIconButton(
            key: const ValueKey<String>('plugins-installed-shortcut'),
            icon: BotSeatIcons.folder,
            semanticLabel: s.tr('已安装', 'Installed'),
            active: _tab == PluginsTab.installed,
            onPressed: () => _onTabChanged(controller, PluginsTab.installed),
          ),
          PaneHeaderIconButton(
            key: const ValueKey<String>('plugins-source-settings'),
            icon: BotSeatIcons.gear,
            semanticLabel: s.tr('插件源设置', 'Plugin source settings'),
            onPressed: () => _showPluginSourceSettings(context, controller),
          ),
        ] else ...<Widget>[
          GlassIconCapsuleButton(
            key: const ValueKey<String>('plugins-installed-shortcut'),
            icon: BotSeatIcons.folder,
            semanticLabel: s.tr('已安装', 'Installed'),
            onPressed: () => _onTabChanged(controller, PluginsTab.installed),
          ),
          GlassIconCapsuleButton(
            key: const ValueKey<String>('plugins-source-settings'),
            icon: BotSeatIcons.gear,
            semanticLabel: s.tr('插件源设置', 'Plugin source settings'),
            onPressed: () => _showPluginSourceSettings(context, controller),
          ),
        ],
      ],
      bottomBar: FloatingBottomCapsuleBar(
        height: 46,
        children: <Widget>[
          Expanded(
            child: Center(
              child: GlassPressable(
                key: const ValueKey<String>('plugins-add-custom-mcp'),
                semanticLabel: s.tr('添加自定义 MCP', 'Add custom MCP'),
                onPressed: () => _showCustomMcp(context, controller),
                builder: (context, boost) => LiquidGlassSurface(
                  tier: GlassTier.floating,
                  height: 46,
                  pressBoost: boost,
                  debugLabel: 'add-custom-mcp',
                  padding: const EdgeInsets.symmetric(horizontal: 18),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      const Icon(BotSeatIcons.code, size: 18),
                      const SizedBox(width: 7),
                      Text(s.tr('添加自定义 MCP', 'Add custom MCP'), style: theme.typography.button.copyWith(fontSize: 14)),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
      bottomBarHeight: 46,
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
          child: GlassSegmentedControl<PluginsTab>(
            key: const ValueKey<String>('plugins-tab-seg'),
            selected: _tab,
            segments: <GlassSegment<PluginsTab>>[
              GlassSegment<PluginsTab>(value: PluginsTab.catalog, label: s.tr('目录', 'Catalog')),
              GlassSegment<PluginsTab>(value: PluginsTab.online, label: s.tr('在线市场', 'Market')),
              GlassSegment<PluginsTab>(
                value: PluginsTab.installed,
                label: s.tr('已安装', 'Installed'),
                count: controller.installedPluginCount,
              ),
            ],
            onChanged: (v) => _onTabChanged(controller, v),
          ),
        ),
        SearchPillField(
          key: const ValueKey<String>('plugins-search'),
          controller: _query,
          placeholder: _tab == PluginsTab.online
              ? s.tr('搜索在线 MCP、魔搭与社区插件', 'Search online MCP, ModelScope & GitHub plugins')
              : s.tr('搜索插件、工具或服务', 'Search plugins, tools or services'),
          onChanged: (_) => setState(() {}),
          onSubmitted: (value) {
            if (_tab == PluginsTab.online) unawaited(_loadOnlineMarket(controller, query: value));
          },
        ),
        if (_tab == PluginsTab.online)
          _buildOnlineShortcutChips(controller, s)
        else
          _buildCategoryChips(s, categories, hasAnyThirdParty),
        if (_oauthNotice != null)
          ShellNotice(
            key: const ValueKey<String>('plugins-oauth-success'),
            tone: NoticeTone.info,
            message: _oauthNotice!,
          ),
        if (_installError != null)
          ShellNotice(
            key: const ValueKey<String>('plugins-error-notice'),
            tone: NoticeTone.danger,
            message: _installError!,
          ),
        if (_tab == PluginsTab.online)
          ..._buildOnlineBody(context, controller, s, theme, onlineItems)
        else ...<Widget>[
          if (featured.isNotEmpty) ...<Widget>[
            SectionHeader(title: s.tr('精选', 'Featured')),
            SizedBox(
              height: theme.density.isCompact ? 136 : 150,
              child: ListView(
                scrollDirection: Axis.horizontal,
                padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
                children: <Widget>[
                  for (final p in featured) ...<Widget>[
                    FeaturedPluginCard(
                      plugin: p,
                      onAction: () => _primaryAction(context, controller, p),
                      onTap: () => _showDetail(context, p.id),
                    ),
                    const SizedBox(width: 10),
                  ],
                ],
              ),
            ),
          ],
          if (rows.isNotEmpty)
            SectionHeader(
              title: _tab == PluginsTab.installed
                  ? s.tr('已安装', 'Installed')
                  : (showFeatured ? s.tr('热门', 'Popular') : s.tr('结果', 'Results')),
            ),
          for (final p in rows)
            PluginRow(
              key: ValueKey<String>('plugin-row-${p.id}'),
              plugin: p,
              onTap: () => _showDetail(context, p.id),
              onAction: () => _primaryAction(context, controller, p),
            ),
          if (thirdPartyRows.isNotEmpty || filteredCommunity.isNotEmpty) ...<Widget>[
            SectionHeader(
              key: const ValueKey<String>('plugins-third-party-section'),
              title: s.tr('第三方插件', 'Third-party plugins'),
            ),
            for (final p in thirdPartyRows)
              PluginRow(
                key: ValueKey<String>('plugin-row-${p.id}'),
                plugin: p,
                onTap: () => _showDetail(context, p.id),
                onAction: () => _primaryAction(context, controller, p),
              ),
            for (final app in filteredCommunity)
              OnlinePluginRow(
                key: ValueKey<String>('community-plugin-row-${app.id}'),
                app: app,
                onTap: () => _showOnlineAppDetail(context, controller, app),
                onAction: () => _showOnlineAppDetail(context, controller, app),
              ),
          ],
          if (rows.isEmpty && featured.isEmpty && thirdPartyRows.isEmpty && filteredCommunity.isEmpty)
            Padding(
              key: const ValueKey<String>('plugins-empty'),
              padding: const EdgeInsets.fromLTRB(32, 40, 32, 0),
              child: Text(
                _tab == PluginsTab.installed
                    ? s.tr('还没有安装插件', 'No plugins installed yet')
                    : s.tr('没有找到匹配的插件', 'No matching plugins'),
                style: theme.typography.secondary,
                textAlign: TextAlign.center,
              ),
            ),
        ],
      ],
    );
  }

  Widget _buildCategoryChips(S s, List<LocalizedText> categories, bool hasAnyThirdParty) {
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
      child: Row(
        children: <Widget>[
          ChipPill(
            key: const ValueKey<String>('plugins-chip-all'),
            label: _tab == PluginsTab.catalog ? s.tr('推荐', 'Featured') : s.all,
            selected: _category == null,
            onTap: () => setState(() => _category = null),
          ),
          for (final c in categories) ...<Widget>[
            const SizedBox(width: 6),
            ChipPill(
              key: ValueKey<String>('plugins-chip-${c.en}'),
              label: s.text(c),
              selected: _category == c,
              onTap: () => setState(() => _category = c),
            ),
          ],
          if (hasAnyThirdParty) ...<Widget>[
            const SizedBox(width: 6),
            ChipPill(
              key: const ValueKey<String>('plugins-chip-third-party'),
              label: s.text(_thirdPartyChipKey),
              selected: _category == _thirdPartyChipKey,
              onTap: () => setState(() => _category = _thirdPartyChipKey),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildOnlineShortcutChips(AppController controller, S s) {
    final shortcuts = s.isZh
        ? const <String>['Notion', 'GitHub', '高德', '思源', '微信', '飞书', 'Slack']
        : const <String>['Notion', 'GitHub', 'Linear', 'Figma', 'Slack', 'Postgres', 'Search'];
    final current = _query.text.trim().toLowerCase();
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
      child: Row(
        children: <Widget>[
          for (var i = 0; i < shortcuts.length; i++) ...<Widget>[
            ChipPill(
              key: ValueKey<String>('plugins-online-chip-${shortcuts[i]}'),
              label: shortcuts[i],
              selected: current == shortcuts[i].toLowerCase(),
              onTap: () {
                final next = current == shortcuts[i].toLowerCase() ? '' : shortcuts[i];
                _query.text = next;
                setState(() {});
                unawaited(_loadOnlineMarket(controller, query: next));
              },
            ),
            if (i + 1 < shortcuts.length) const SizedBox(width: 6),
          ],
        ],
      ),
    );
  }

  List<OnlineMarketplaceApp> _buildOnlineList(AppController controller) {
    final source = _liveOnlineItems ?? controller.onlineMarketApps;
    final q = _query.text.trim().toLowerCase();
    if (_liveOnlineItems != null || q.isEmpty) return source;
    return source.where((app) {
      return app.title.toLowerCase().contains(q) ||
          (app.titleZh?.toLowerCase().contains(q) ?? false) ||
          app.description.toLowerCase().contains(q) ||
          (app.descriptionZh?.toLowerCase().contains(q) ?? false) ||
          app.id.toLowerCase().contains(q);
    }).toList();
  }

  List<Widget> _buildOnlineBody(
    BuildContext context,
    AppController controller,
    S s,
    BotSeatThemeData theme,
    List<OnlineMarketplaceApp> items,
  ) {
    return <Widget>[
      if (_onlineError != null)
        ShellNotice(
          tone: NoticeTone.warning,
          message: _onlineError!,
          action: InlineCapsuleButton(
            label: s.retry,
            onPressed: () => unawaited(_loadOnlineMarket(controller, query: _query.text)),
          ),
        ),
      if (_onlineLoading && items.isEmpty)
        Padding(
          padding: const EdgeInsets.fromLTRB(32, 40, 32, 0),
          child: Text(
            s.tr('正在加载在线市场…', 'Loading online marketplace…'),
            style: theme.typography.secondary,
            textAlign: TextAlign.center,
          ),
        )
      else ...<Widget>[
        if (items.isNotEmpty)
          SectionHeader(
            title: _query.text.trim().isEmpty
                ? s.tr('全网插件与社区目录', 'Online & community directory')
                : s.tr('搜索结果', 'Search results'),
          ),
        for (final app in items)
          OnlinePluginRow(
            key: ValueKey<String>('online-app-row-${app.id}'),
            app: app,
            onTap: () => _showOnlineAppDetail(context, controller, app),
            onAction: () => _showOnlineAppDetail(context, controller, app),
          ),
        if (_onlineHasMore && _onlineNextCursor != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 12, BotSeatMetrics.pagePaddingX, 4),
            child: Center(
              child: InlineCapsuleButton(
                label: _onlineLoading ? s.tr('加载中…', 'Loading…') : s.tr('加载更多', 'Load more'),
                onPressed: _onlineLoading
                    ? null
                    : () => unawaited(
                          _loadOnlineMarket(
                            controller,
                            query: _onlineActiveQuery,
                            cursor: _onlineNextCursor,
                            append: true,
                          ),
                        ),
              ),
            ),
          ),
        if (items.isEmpty && !_onlineLoading)
          Padding(
            key: const ValueKey<String>('plugins-online-empty'),
            padding: const EdgeInsets.fromLTRB(32, 40, 32, 0),
            child: Text(
              s.tr('没有找到匹配的在线插件', 'No matching online plugins'),
              style: theme.typography.secondary,
              textAlign: TextAlign.center,
            ),
          ),
      ],
    ];
  }

  Future<void> _primaryAction(BuildContext context, AppController controller, PluginItem p) async {
    final live = LiveBackendService.maybeOf(controller);
    switch (p.state) {
      case PluginConnectionState.notInstalled:
        if (controller.isLive && live != null) {
          try {
            await live.plugins.installPlugin(p.id);
            if (mounted) playHaptic(HapticEffect.success);
          } catch (err) {
            if (mounted) {
              setState(() => _installError = FfiSignInDelegate.formatMobileError(err));
              playHaptic(HapticEffect.error);
            }
          }
        } else {
          controller.setPluginState(p.id, PluginConnectionState.installed);
          playHaptic(HapticEffect.success);
        }
      case PluginConnectionState.needsScan:
      case PluginConnectionState.expired:
      case PluginConnectionState.installed:
      case PluginConnectionState.connected:
        unawaited(_showDetail(context, p.id));
    }
  }

  Future<void> _showDetail(BuildContext context, String pluginId) {
    return showLiquidGlassSheet<void>(
      context: context,
      detents: const <double>[0.62, 0.94],
      builder: (sheetContext) => PluginDetailSheet(pluginId: pluginId),
    );
  }

  Future<void> _showCustomMcp(BuildContext context, AppController controller) async {
    final created = await showLiquidGlassSheet<Object>(
      context: context,
      detents: const <double>[0.78, 0.94],
      builder: (sheetContext) => const CustomMcpSheet(),
    );
    if (created == null || !mounted) return;
    if (!controller.isLive && created is PluginItem) {
      controller.applyPlugins(<PluginItem>[...controller.plugins, created]);
    }
    setState(() => _tab = PluginsTab.installed);
  }

  Future<void> _showOnlineAppDetail(
    BuildContext context,
    AppController controller,
    OnlineMarketplaceApp app,
  ) async {
    final installed = await showLiquidGlassSheet<bool>(
      context: context,
      detents: const <double>[0.72, 0.94],
      builder: (sheetContext) => OnlineMarketplaceDetailSheet(app: app),
    );
    if (installed == true && mounted) {
      setState(() {
        if (_liveOnlineItems != null) {
          _liveOnlineItems = <OnlineMarketplaceApp>[
            for (final item in _liveOnlineItems!) item.id == app.id ? item.copyWith(installed: true) : item,
          ];
        }
        _tab = PluginsTab.installed;
      });
    }
  }

  Future<void> _showPluginSourceSettings(BuildContext context, AppController controller) async {
    final created = await showLiquidGlassSheet<PluginItem>(
      context: context,
      detents: const <double>[0.82, 0.95],
      builder: (sheetContext) => const PluginSourceSettingsSheet(),
    );
    if (created == null || !mounted) return;
    // Live mode already re-synced the authoritative list; preview mode appends locally.
    if (!controller.isLive && !controller.plugins.any((p) => p.id == created.id)) {
      controller.applyPlugins(<PluginItem>[...controller.plugins, created]);
    }
    setState(() => _tab = PluginsTab.installed);
  }
}

/// Ensures third-party plugins explicitly declare themselves as third-party in descriptions.
String formatThirdPartyDescription(
  String raw, {
  required bool thirdParty,
  required S s,
  String? author,
}) {
  final trimmed = raw.trim();
  if (!thirdParty) return trimmed;
  final prefix = s.tr('第三方插件', 'Third-party plugin');
  final lower = trimmed.toLowerCase();
  if (trimmed.startsWith('第三方插件') || lower.startsWith('third-party plugin')) {
    return trimmed;
  }
  final cleanAuthor = author?.trim();
  final authorTag = (cleanAuthor != null && cleanAuthor.isNotEmpty && cleanAuthor.toLowerCase() != 'botseat')
      ? (s.isZh ? '（$cleanAuthor）' : ' ($cleanAuthor)')
      : '';
  return trimmed.isEmpty ? '$prefix$authorTag' : '$prefix$authorTag · $trimmed';
}

/// Gradient + icon per plugin (mockup colors).
abstract final class PluginVisuals {
  static List<Color> gradient(PluginItem p) {
    switch (p.id) {
      case 'siyuan':
        return const <Color>[Color(0xFFD64A4A), Color(0xFF8F2B4F)];
      case 'home-assistant':
        return const <Color>[Color(0xFF2B7DE0), Color(0xFF1C3F9E)];
      case 'feishu':
      case 'feishu-bot':
      case 'feishu-notify':
        return const <Color>[Color(0xFF3D8BFF), Color(0xFF1E5FD6)];
      case 'dingtalk-bot':
      case 'dingtalk-notify':
      case 'dingtalk-workspace':
        return const <Color>[Color(0xFF3B9BFF), Color(0xFF1668DC)];
      case 'wechat':
        return const <Color>[Color(0xFF3DDC84), Color(0xFF16A34A)];
      case 'amap':
        return const <Color>[Color(0xFF5AA9FF), Color(0xFF2B6FD6)];
      case 'google-drive':
        return const <Color>[Color(0xFFFFCF4A), Color(0xFFF29F05)];
      case 'github':
        return const <Color>[Color(0xFF4A4A50), Color(0xFF18181B)];
      case 'mail':
      case 'email':
        return const <Color>[Color(0xFF8F8F98), Color(0xFF55555C)];
      case 'linear':
        return const <Color>[Color(0xFF5E6AD2), Color(0xFF3C46A8)];
      case 'notion':
        return const <Color>[Color(0xFF303036), Color(0xFF111114)];
    }
    return const <Color>[Color(0xFF6B6B73), Color(0xFF3A3A40)];
  }

  static List<Color> onlineGradient(OnlineMarketplaceApp app) {
    if (app.source == 'github_community') {
      return const <Color>[Color(0xFF5E6AD2), Color(0xFF363D99)];
    }
    if (app.source == 'modelscope') {
      return const <Color>[Color(0xFF624AFF), Color(0xFF3A24B8)];
    }
    if (app.source == 'pipedream') {
      return const <Color>[Color(0xFF27B882), Color(0xFF147E58)];
    }
    if (app.source == 'composio') {
      return const <Color>[Color(0xFFE07A2B), Color(0xFFB34C12)];
    }
    return const <Color>[Color(0xFF3D8BFF), Color(0xFF1E5FD6)];
  }

  static IconData icon(PluginItem p) {
    switch (p.iconKey) {
      case 'book':
        return BotSeatIcons.book;
      case 'house':
        return BotSeatIcons.house;
      case 'message':
        return BotSeatIcons.message;
      case 'map':
        return BotSeatIcons.map;
      case 'cloud':
        return BotSeatIcons.cloud;
      case 'code':
        return BotSeatIcons.code;
      case 'mail':
        return BotSeatIcons.mail;
      case 'list':
        return BotSeatIcons.list;
      case 'doc':
        return BotSeatIcons.doc;
      case 'bell':
        return BotSeatIcons.bell;
      case 'lock':
        return BotSeatIcons.lock;
    }
    return BotSeatIcons.puzzle;
  }

  static String onlineSourceLabel(String source, S s) {
    switch (source) {
      case 'github_community':
        return s.tr('GitHub 社区', 'GitHub Community');
      case 'modelscope':
        return s.tr('魔搭社区', 'ModelScope');
      case 'pipedream':
        return 'Pipedream';
      case 'composio':
        return 'Composio';
      default:
        return 'MCP Registry';
    }
  }

  /// Scan-to-pair messaging plugins (WeChat, Feishu personal).
  static bool isQrPairing(PluginItem p) =>
      p.state == PluginConnectionState.needsScan || p.authKind == 'qr' || p.id == 'wechat';

  static bool isCloudDrive(PluginItem p) => p.category.en == 'Storage';
}

class PluginIconTile extends StatelessWidget {
  const PluginIconTile({super.key, required this.plugin, this.size = 40, this.showThirdPartyBadge = true});

  final PluginItem plugin;
  final double size;
  final bool showThirdPartyBadge;

  @override
  Widget build(BuildContext context) {
    final glyph = Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        gradient: LinearGradient(
            begin: Alignment.topLeft, end: Alignment.bottomRight, colors: PluginVisuals.gradient(plugin)),
        borderRadius: BorderRadius.circular(size * 0.26),
      ),
      child: Icon(PluginVisuals.icon(plugin), size: size * 0.5, color: const Color(0xFFFFFFFF)),
    );
    final tile = PluginLogoImage(
      key: ValueKey<String>('plugin-logo-${plugin.id}'),
      source: resolvePluginLogo(pluginKey: plugin.id, logoUrl: plugin.logoUrl),
      pluginKey: plugin.id,
      size: size,
      radius: size * 0.26,
      isDark: BotSeatTheme.of(context).palette.isDark,
      fallback: glyph,
    );
    return _ThirdPartyLogoWrap(
      thirdParty: showThirdPartyBadge && plugin.isThirdParty,
      badgeKeyId: plugin.id,
      child: tile,
    );
  }
}

/// Upper-right "第三方" / "Third-party" pill anchored to a plugin logo tile.
class _ThirdPartyLogoWrap extends StatelessWidget {
  const _ThirdPartyLogoWrap({
    required this.child,
    required this.thirdParty,
    required this.badgeKeyId,
  });

  final Widget child;
  final bool thirdParty;
  final String badgeKeyId;

  @override
  Widget build(BuildContext context) {
    if (!thirdParty) return child;
    final s = S.of(context);
    final isDark = BotSeatTheme.of(context).palette.isDark;
    return Stack(
      clipBehavior: Clip.none,
      children: <Widget>[
        child,
        Positioned(
          top: -5,
          right: -7,
          child: Container(
            key: ValueKey<String>('third-party-logo-badge-$badgeKeyId'),
            padding: const EdgeInsets.symmetric(horizontal: 4.5, vertical: 1),
            decoration: BoxDecoration(
              color: isDark ? const Color(0xFF1F1B14) : const Color(0xFFFFFFFF),
              borderRadius: BorderRadius.circular(999),
              border: Border.all(
                color: isDark ? const Color(0x99FBBF24) : const Color(0x88D97706),
                width: 0.75,
              ),
              boxShadow: const <BoxShadow>[
                BoxShadow(
                  color: Color(0x28000000),
                  blurRadius: 3,
                  offset: Offset(0, 1),
                ),
              ],
            ),
            child: Text(
              s.tr('第三方', '3rd-party'),
              style: TextStyle(
                fontSize: 9,
                fontWeight: FontWeight.w700,
                height: 1.15,
                color: isDark ? const Color(0xFFFBBF24) : const Color(0xFFB45309),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

class OnlineAppIconTile extends StatelessWidget {
  const OnlineAppIconTile({
    super.key,
    required this.app,
    this.size = 40,
    this.showThirdPartyBadge = true,
  });

  final OnlineMarketplaceApp app;
  final double size;
  final bool showThirdPartyBadge;

  @override
  Widget build(BuildContext context) {
    final initial = (app.title.trim().isEmpty ? 'P' : app.title.trim()[0]).toUpperCase();
    final glyph = Container(
      width: size,
      height: size,
      alignment: Alignment.center,
      decoration: BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: PluginVisuals.onlineGradient(app),
        ),
        borderRadius: BorderRadius.circular(size * 0.275),
        border: Border.all(color: const Color(0x45FFFFFF), width: 0.5),
        boxShadow: const <BoxShadow>[
          BoxShadow(color: Color(0x14000000), blurRadius: 2, offset: Offset(0, 1)),
        ],
      ),
      child: Text(
        initial,
        style: TextStyle(
          color: const Color(0xFFFFFFFF),
          fontSize: size * 0.44,
          fontWeight: FontWeight.w700,
        ),
      ),
    );
    final tile = PluginLogoImage(
      key: ValueKey<String>('online-logo-${app.id}'),
      source: safeRemoteLogo(app.iconUrl),
      size: size,
      radius: size * 0.275,
      fallback: glyph,
    );
    return _ThirdPartyLogoWrap(
      thirdParty: showThirdPartyBadge && app.isThirdParty,
      badgeKeyId: app.id,
      child: tile,
    );
  }
}

class OnlinePluginRow extends StatelessWidget {
  const OnlinePluginRow({
    super.key,
    required this.app,
    required this.onTap,
    required this.onAction,
  });

  final OnlineMarketplaceApp app;
  final VoidCallback onTap;
  final VoidCallback onAction;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final title = s.isZh ? (app.titleZh ?? app.title) : app.title;
    final rawDesc = s.isZh
        ? (app.descriptionZh ?? app.description)
        : (app.description.isNotEmpty ? app.description : (app.descriptionZh ?? ''));
    final desc = formatThirdPartyDescription(rawDesc, thirdParty: app.isThirdParty, s: s);
    final sourceLabel = PluginVisuals.onlineSourceLabel(app.source, s);

    return Semantics(
      button: true,
      label: title,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.lightTap);
          onTap();
        },
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX, vertical: 8),
          child: Row(
            children: <Widget>[
              OnlineAppIconTile(app: app),
              const SizedBox(width: 11),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      title,
                      style: TextStyle(
                        fontSize: 14.5,
                        fontWeight: FontWeight.w600,
                        letterSpacing: -0.2,
                        color: p.text,
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    const SizedBox(height: 1),
                    Text(
                      desc,
                      style: TextStyle(fontSize: 12, color: p.muted),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    Padding(
                      padding: const EdgeInsets.only(top: 2),
                      child: Text(
                        app.installed ? '${s.tr('已安装', 'Installed')} · $sourceLabel' : sourceLabel,
                        style: TextStyle(
                          fontSize: 11.5,
                          color: app.installed ? p.ok : p.muted,
                          fontWeight: FontWeight.w500,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 8),
              if (app.installed)
                Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint)
              else
                InlineCapsuleButton(
                  key: ValueKey<String>('online-install-${app.id}'),
                  label: s.install,
                  onPressed: onAction,
                ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Connection state line under a plugin row.
class PluginStateLine extends StatelessWidget {
  const PluginStateLine({super.key, required this.plugin});

  final PluginItem plugin;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final (String text, Color color, Color? dot) = switch (plugin.state) {
      PluginConnectionState.connected => (
          plugin.accounts > 1
              ? s.tr('已连接 · ${plugin.accounts} 个账号', 'Connected · ${plugin.accounts} accounts')
              : s.tr('已连接', 'Connected'),
          p.ok,
          p.okBright,
        ),
      PluginConnectionState.needsScan => (s.tr('未连接 · 扫码连接', 'Not linked · scan to connect'), p.muted, null),
      PluginConnectionState.expired => (s.tr('登录已过期，需要重新授权', 'Sign-in expired — reauthorize'), p.warn, p.warn),
      PluginConnectionState.installed => (s.tr('已安装 · 未连接账号', 'Installed · no account linked'), p.muted, null),
      PluginConnectionState.notInstalled => ('', p.muted, null),
    };
    if (text.isEmpty) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.only(top: 2),
      child: Row(
        children: <Widget>[
          if (dot != null) ...<Widget>[
            Container(width: 5.5, height: 5.5, decoration: BoxDecoration(color: dot, shape: BoxShape.circle)),
            const SizedBox(width: 5),
          ],
          Flexible(
              child: Text(text, style: theme.typography.caption.copyWith(color: color, fontWeight: FontWeight.w500))),
        ],
      ),
    );
  }
}

class PluginRow extends StatelessWidget {
  const PluginRow({super.key, required this.plugin, required this.onTap, required this.onAction});

  final PluginItem plugin;
  final VoidCallback onTap;
  final VoidCallback onAction;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final Widget trailing = switch (plugin.state) {
      PluginConnectionState.notInstalled => InlineCapsuleButton(
          key: ValueKey<String>('plugin-install-${plugin.id}'), label: s.install, onPressed: onAction),
      PluginConnectionState.needsScan => InlineCapsuleButton(
          key: ValueKey<String>('plugin-scan-${plugin.id}'), label: s.tr('扫码', 'Scan'), onPressed: onAction),
      _ => Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint),
    };
    return Semantics(
      button: true,
      label: s.text(plugin.name),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.lightTap);
          onTap();
        },
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX, vertical: 8),
          child: Row(
            children: <Widget>[
              PluginIconTile(plugin: plugin),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(s.text(plugin.name), style: theme.typography.rowTitle),
                    Text(
                        formatThirdPartyDescription(s.text(plugin.description),
                            thirdParty: plugin.isThirdParty, s: s, author: plugin.author),
                        style: theme.typography.secondary,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis),
                    PluginStateLine(plugin: plugin),
                  ],
                ),
              ),
              const SizedBox(width: 8),
              trailing,
            ],
          ),
        ),
      ),
    );
  }
}

class FeaturedPluginCard extends StatelessWidget {
  const FeaturedPluginCard({super.key, required this.plugin, required this.onAction, required this.onTap});

  final PluginItem plugin;
  final VoidCallback onAction;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    const white = Color(0xFFFFFFFF);
    final installed = plugin.state != PluginConnectionState.notInstalled;
    return GestureDetector(
      key: ValueKey<String>('featured-${plugin.id}'),
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Container(
        width: 270,
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(
          gradient: LinearGradient(
              begin: Alignment.topLeft, end: Alignment.bottomRight, colors: PluginVisuals.gradient(plugin)),
          borderRadius: BorderRadius.circular(BotSeatMetrics.cardRadius),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Row(
              children: <Widget>[
                PluginLogoImage(
                  key: ValueKey<String>('featured-logo-${plugin.id}'),
                  source: resolvePluginLogo(pluginKey: plugin.id, logoUrl: plugin.logoUrl),
                  pluginKey: plugin.id,
                  size: 40,
                  radius: 11,
                  isDark: theme.palette.isDark,
                  fallback: Container(
                    width: 40,
                    height: 40,
                    decoration: BoxDecoration(color: const Color(0x33FFFFFF), borderRadius: BorderRadius.circular(11)),
                    child: Icon(PluginVisuals.icon(plugin), size: 20, color: white),
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(s.text(plugin.name),
                          style: theme.typography.rowTitle.copyWith(color: white, fontSize: 15.5)),
                      Text(
                        s.text(plugin.description),
                        style: theme.typography.caption.copyWith(color: const Color(0xDBFFFFFF)),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ],
                  ),
                ),
              ],
            ),
            const Spacer(),
            Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    plugin.publisher == null ? '' : s.text(plugin.publisher!),
                    style: theme.typography.caption.copyWith(color: const Color(0xDBFFFFFF)),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                InlineCapsuleButton(
                  key: ValueKey<String>('featured-action-${plugin.id}'),
                  label: installed ? s.open : s.install,
                  onDark: true,
                  onPressed: installed ? onTap : onAction,
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

/// Plugin detail / multi-account connection sheet: OAuth, QR pairing preview,
/// tool test, reconnect / disconnect and cloud-drive bot access permissions.
class PluginDetailSheet extends StatefulWidget {
  const PluginDetailSheet({super.key, required this.pluginId});

  final String pluginId;

  @override
  State<PluginDetailSheet> createState() => _PluginDetailSheetState();
}

class _PluginDetailSheetState extends State<PluginDetailSheet> with WidgetsBindingObserver {
  bool _testing = false;
  String? _testResult;
  bool _showQr = false;
  bool _showOAuthForm = false;
  bool _busy = false;
  String? _error;
  String? _activeConnectionId;
  PluginDeviceLinkState? _deviceLink;
  PluginOAuthStartResult? _oauthSession;
  final TextEditingController _oauthEndpointCtrl =
      TextEditingController(text: 'https://accounts.google.com/o/oauth2/v2/auth');
  final TextEditingController _oauthClientIdCtrl = TextEditingController();
  final TextEditingController _oauthRedirectCtrl =
      TextEditingController(text: LivePluginsGateway.mobileDirectRedirectUri);
  final TextEditingController _oauthScopeCtrl = TextEditingController();
  final TextEditingController _manualCallbackCtrl = TextEditingController();
  bool _useHttpsRedirect = false;
  final Map<String, bool> _botAccess = <String, bool>{};
  Timer? _timer;
  Timer? _pollTimer;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  void _selectOAuthRedirectMode(bool useHttps, String serverUrl) {
    final httpsUri = LivePluginsGateway.httpsRelayRedirectUriForServer(serverUrl);
    setState(() {
      _useHttpsRedirect = useHttps && httpsUri != null;
      _oauthRedirectCtrl.text = _useHttpsRedirect ? httpsUri! : LivePluginsGateway.mobileDirectRedirectUri;
    });
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // Stop device-link polling immediately when backgrounded (Spec 014 §4.1).
    if (state != AppLifecycleState.resumed) {
      _stopQrPolling();
    }
  }

  void _stopQrPolling() {
    _pollTimer?.cancel();
    _pollTimer = null;
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _timer?.cancel();
    _stopQrPolling();
    _oauthEndpointCtrl.dispose();
    _oauthClientIdCtrl.dispose();
    _oauthRedirectCtrl.dispose();
    _oauthScopeCtrl.dispose();
    _manualCallbackCtrl.dispose();
    super.dispose();
  }

  Future<void> _startQrDeviceLink(AppController controller, LiveBackendService live) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final conn = await live.plugins.ensureConnection(widget.pluginId);
      _activeConnectionId = conn.id;
      final dl = await live.plugins.pollDeviceLink(conn.id, action: 'start');
      if (!mounted) return;
      setState(() {
        _showQr = true;
        _deviceLink = dl;
        _busy = false;
      });
      _startQrPolling(live, conn.id, dl.sessionId);
    } catch (err) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  void _startQrPolling(LiveBackendService live, String connectionId, String sessionId) {
    _stopQrPolling();
    _pollTimer = Timer.periodic(const Duration(seconds: 2), (_) async {
      if (!mounted) {
        _stopQrPolling();
        return;
      }
      try {
        final next = await live.plugins.pollDeviceLink(connectionId, action: 'poll', sessionId: sessionId);
        if (!mounted) {
          _stopQrPolling();
          return;
        }
        setState(() => _deviceLink = next);
        if (next.isTerminal) {
          _stopQrPolling();
        }
      } catch (err) {
        _stopQrPolling();
        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
      }
    });
  }

  Future<void> _startLiveOAuth(LiveBackendService live) async {
    if (_oauthEndpointCtrl.text.trim().isEmpty || _oauthClientIdCtrl.text.trim().isEmpty) {
      setState(() => _error = 'Authorization endpoint and Client ID are required');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final conn = await live.plugins.ensureConnection(widget.pluginId);
      _activeConnectionId = conn.id;
      final res = await live.plugins.startOAuth(
        conn.id,
        authorizationEndpoint: _oauthEndpointCtrl.text,
        clientId: _oauthClientIdCtrl.text,
        redirectUri: _oauthRedirectCtrl.text,
        scope: _oauthScopeCtrl.text,
      );
      unawaited(live.pushAndShare.openAuthUrl(res.authorizationUrl));
      if (mounted) {
        setState(() {
          _oauthSession = res;
          _busy = false;
        });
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

  Future<void> _submitManualCallback(LiveBackendService live) async {
    final cb = _manualCallbackCtrl.text.trim();
    if (cb.isEmpty) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final connId = _activeConnectionId ?? (await live.plugins.ensureConnection(widget.pluginId)).id;
      await live.plugins.submitManualAuth(connId, callbackUrl: cb);
      // Clear callback URL / secret immediately so credentials are never retained in UI state.
      _manualCallbackCtrl.clear();
      if (mounted) {
        setState(() {
          _oauthSession = null;
          _showOAuthForm = false;
          _busy = false;
        });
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

  Future<void> _runToolTest(AppController controller) async {
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      setState(() {
        _testing = true;
        _testResult = null;
        _error = null;
      });
      try {
        final conn = await live.plugins.ensureConnection(widget.pluginId);
        final res = await live.plugins.testConnection(conn.id);
        if (mounted) {
          setState(() {
            _testing = false;
            _testResult = res.ok ? 'ok' : res.message;
          });
        }
      } catch (err) {
        if (mounted) {
          setState(() {
            _testing = false;
            _error = FfiSignInDelegate.formatMobileError(err);
          });
        }
      }
      return;
    }
    _timer?.cancel();
    setState(() {
      _testing = true;
      _testResult = null;
    });
    _timer = Timer(const Duration(milliseconds: 500), () {
      if (!mounted) return;
      setState(() {
        _testing = false;
        _testResult = 'ok';
      });
    });
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final plugin = controller.plugins.where((x) => x.id == widget.pluginId).firstOrNull;
    if (plugin == null) {
      return ShellSheetBody(title: s.plugins, children: <Widget>[ShellNotice(message: s.unknown)]);
    }
    final installed = plugin.state != PluginConnectionState.notInstalled;

    final qr = PluginVisuals.isQrPairing(plugin) && plugin.state != PluginConnectionState.connected;

    final live = LiveBackendService.maybeOf(controller);
    final liveConns = live?.plugins.connectionsFor(plugin.id) ?? const <PluginConnectionSummary>[];

    final actions = <Widget>[];
    if (!installed) {
      actions.add(PrimaryActionPill(
        key: const ValueKey<String>('plugin-detail-install'),
        label: s.install,
        expand: true,
        onPressed: _busy
            ? null
            : () async {
                if (controller.isLive && live != null) {
                  setState(() {
                    _busy = true;
                    _error = null;
                  });
                  try {
                    await live.plugins.installPlugin(plugin.id);
                    if (mounted) setState(() => _busy = false);
                  } catch (err) {
                    if (mounted) {
                      setState(() {
                        _busy = false;
                        _error = FfiSignInDelegate.formatMobileError(err);
                      });
                    }
                  }
                } else {
                  controller.setPluginState(plugin.id, PluginConnectionState.installed);
                }
              },
      ));
    } else if (plugin.state == PluginConnectionState.expired) {
      actions.add(PrimaryActionPill(
        key: const ValueKey<String>('plugin-detail-reauth'),
        label: s.tr('重新授权', 'Reauthorize'),
        expand: true,
        onPressed: _busy
            ? null
            : () {
                if (controller.isLive && live != null) {
                  setState(() => _showOAuthForm = true);
                } else {
                  controller.setPluginState(plugin.id, PluginConnectionState.connected,
                      accounts: plugin.accounts == 0 ? 1 : plugin.accounts);
                }
              },
      ));
    } else if (plugin.state == PluginConnectionState.connected) {
      actions.add(PrimaryActionPill(
        key: const ValueKey<String>('plugin-detail-disconnect'),
        label: s.tr('断开全部账号', 'Disconnect all'),
        secondary: true,
        expand: true,
        onPressed: _busy
            ? null
            : () async {
                if (controller.isLive && live != null) {
                  setState(() {
                    _busy = true;
                    _error = null;
                  });
                  try {
                    for (final c in liveConns) {
                      await live.plugins.disconnectConnection(c.id);
                    }
                    if (mounted) setState(() => _busy = false);
                  } catch (err) {
                    if (mounted) {
                      setState(() {
                        _busy = false;
                        _error = FfiSignInDelegate.formatMobileError(err);
                      });
                    }
                  }
                } else {
                  controller.setPluginState(plugin.id, PluginConnectionState.installed, accounts: 0);
                }
              },
      ));
    }

    return ShellSheetBody(
      title: s.text(plugin.name),
      subtitle: plugin.publisher == null ? s.text(plugin.category) : s.text(plugin.publisher!),
      leading: PluginIconTile(plugin: plugin, size: 38),
      actions: actions,
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(20, 2, 20, 4),
          child: Text(
            formatThirdPartyDescription(s.text(plugin.description),
                thirdParty: plugin.isThirdParty, s: s, author: plugin.author),
            style: theme.typography.body.copyWith(color: p.text2),
          ),
        ),
        Padding(padding: const EdgeInsets.symmetric(horizontal: 20), child: PluginStateLine(plugin: plugin)),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 6, 20, 0),
            child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
          ),
        if (installed && qr)
          GroupedSection(
            header: s.tr('扫码连接', 'Scan to connect'),
            footer: s.tr('用手机上的${s.text(plugin.name)}扫描二维码，确认后自动同步。',
                'Scan with ${s.text(plugin.name)} on your phone; it syncs once confirmed.'),
            children: <Widget>[
              if (!_showQr)
                GroupedRow(
                  key: const ValueKey<String>('plugin-qr-show'),
                  icon: BotSeatIcons.camera,
                  title: s.tr('生成配对二维码', 'Show pairing QR code'),
                  showChevron: true,
                  onTap: _busy
                      ? null
                      : () {
                          if (controller.isLive && live != null) {
                            unawaited(_startQrDeviceLink(controller, live));
                          } else {
                            setState(() => _showQr = true);
                          }
                        },
                ),
              if (_showQr) ...<Widget>[
                Padding(
                  padding: const EdgeInsets.all(16),
                  child: Center(
                    child: Container(
                      key: const ValueKey<String>('plugin-qr-preview'),
                      width: 168,
                      height: 168,
                      padding: const EdgeInsets.all(10),
                      decoration:
                          BoxDecoration(color: const Color(0xFFFFFFFF), borderRadius: BorderRadius.circular(14)),
                      child: _deviceLink?.qrPngBytes != null
                          ? Image.memory(_deviceLink!.qrPngBytes!, fit: BoxFit.contain)
                          : CustomPaint(painter: _QrPreviewPainter(seed: plugin.id.hashCode)),
                    ),
                  ),
                ),
                if (_deviceLink != null)
                  GroupedRow(
                    title: s.tr(
                      '配对状态：${_deviceLink!.status}（第 ${_deviceLink!.challengeGeneration} 次）',
                      'Pairing: ${_deviceLink!.status} (gen ${_deviceLink!.challengeGeneration})',
                    ),
                    subtitle: _deviceLink!.sessionExpiresAt == null ? null : 'Session: ${_deviceLink!.sessionId}',
                  ),
                GroupedRow(
                  key: const ValueKey<String>('plugin-qr-confirm'),
                  icon: BotSeatIcons.checkCircle,
                  title: controller.isLive
                      ? s.tr('刷新配对状态', 'Refresh pairing status')
                      : s.tr('我已扫码，开始同步', 'Scanned — start syncing'),
                  onTap: () async {
                    if (controller.isLive && live != null && _activeConnectionId != null) {
                      try {
                        final dl = await live.plugins.pollDeviceLink(
                          _activeConnectionId!,
                          action: 'poll',
                          sessionId: _deviceLink?.sessionId,
                        );
                        if (mounted) setState(() => _deviceLink = dl);
                      } catch (err) {
                        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
                      }
                    } else {
                      controller.setPluginState(plugin.id, PluginConnectionState.connected,
                          accounts: plugin.accounts + 1);
                      setState(() => _showQr = false);
                    }
                  },
                ),
                if (controller.isLive && live != null && _activeConnectionId != null)
                  GroupedRow(
                    key: const ValueKey<String>('plugin-qr-cancel'),
                    icon: BotSeatIcons.close,
                    title: s.tr('取消扫码配对', 'Cancel pairing'),
                    onTap: () async {
                      _stopQrPolling();
                      await live.plugins.cancelDeviceLink(_activeConnectionId!);
                      if (mounted) {
                        setState(() {
                          _showQr = false;
                          _deviceLink = null;
                        });
                      }
                    },
                  ),
              ],
            ],
          ),
        if (installed && !qr)
          GroupedSection(
            header: s.tr('账号（${controller.isLive ? liveConns.length : plugin.accounts}）',
                'Accounts (${controller.isLive ? liveConns.length : plugin.accounts})'),
            children: <Widget>[
              if (controller.isLive)
                for (var i = 0; i < liveConns.length; i++)
                  GroupedRow(
                    key: ValueKey<String>('plugin-account-$i'),
                    icon: BotSeatIcons.person,
                    title: liveConns[i].accountLabel,
                    subtitle: liveConns[i].lastError ?? liveConns[i].status,
                  )
              else
                for (var i = 0; i < plugin.accounts; i++)
                  GroupedRow(
                    key: ValueKey<String>('plugin-account-$i'),
                    icon: BotSeatIcons.person,
                    title: s.tr('账号 ${i + 1}', 'Account ${i + 1}'),
                    subtitle: plugin.state == PluginConnectionState.expired
                        ? s.tr('登录已过期', 'Sign-in expired')
                        : s.tr('已授权', 'Authorized'),
                  ),
              GroupedRow(
                key: const ValueKey<String>('plugin-add-account'),
                icon: BotSeatIcons.plus,
                title: s.tr('添加账号（OAuth 授权）', 'Add account (OAuth)'),
                onTap: () {
                  if (controller.isLive && live != null) {
                    setState(() => _showOAuthForm = !_showOAuthForm);
                  } else {
                    controller.setPluginState(plugin.id, PluginConnectionState.connected,
                        accounts: plugin.accounts + 1);
                  }
                },
              ),
              if (controller.isLive && live != null && _showOAuthForm) ...<Widget>[
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 8),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      ShellTextField(
                        fieldKey: const ValueKey<String>('plugin-oauth-endpoint'),
                        controller: _oauthEndpointCtrl,
                        placeholder: s.tr('OAuth 授权地址', 'Authorization endpoint URL'),
                      ),
                      const SizedBox(height: 6),
                      ShellTextField(
                        fieldKey: const ValueKey<String>('plugin-oauth-client-id'),
                        controller: _oauthClientIdCtrl,
                        placeholder: s.tr('Client ID', 'Client ID'),
                      ),
                      const SizedBox(height: 6),
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Wrap(
                              spacing: 6,
                              runSpacing: 6,
                              children: <Widget>[
                                ChipPill(
                                  key: const ValueKey<String>('plugin-oauth-redirect-app'),
                                  label: s.tr('App 回调 (botseat://)', 'App callback (botseat://)'),
                                  selected: !_useHttpsRedirect,
                                  onTap: () => _selectOAuthRedirectMode(false, controller.serverUrl),
                                ),
                                if (LivePluginsGateway.httpsRelayRedirectUriForServer(controller.serverUrl) != null)
                                  ChipPill(
                                    key: const ValueKey<String>('plugin-oauth-redirect-https'),
                                    label: s.tr('HTTPS 中转回调', 'HTTPS relay'),
                                    selected: _useHttpsRedirect,
                                    onTap: () => _selectOAuthRedirectMode(true, controller.serverUrl),
                                  ),
                              ],
                            ),
                            const SizedBox(height: 4),
                            Text(
                              key: const ValueKey<String>('plugin-oauth-redirect-hint'),
                              _useHttpsRedirect
                                  ? s.tr(
                                      'HTTPS 中转：适用于仅接受 https 回调的服务商，服务端落地页将自动跳回 App。',
                                      'HTTPS relay: for providers that only accept https redirect URIs; the server landing page redirects back to the app.',
                                    )
                                  : s.tr(
                                      '推荐默认：使用 botseat:// 直接返回 App，兼容系统授权浏览器。若服务商仅允许 https，请切换 HTTPS 中转。',
                                      'Recommended default: uses botseat:// to return directly to the app. Switch to HTTPS relay if the provider requires an https URI.',
                                    ),
                              style: theme.typography.caption.copyWith(color: p.text2),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(height: 6),
                      ShellTextField(
                        fieldKey: const ValueKey<String>('plugin-oauth-redirect'),
                        controller: _oauthRedirectCtrl,
                        placeholder: s.tr('回调地址 (redirect_uri)', 'Redirect URI'),
                      ),
                      const SizedBox(height: 6),
                      ShellTextField(
                        fieldKey: const ValueKey<String>('plugin-oauth-scope'),
                        controller: _oauthScopeCtrl,
                        placeholder: s.tr('权限范围 Scope（可选）', 'Scope (optional)'),
                      ),
                      const SizedBox(height: 8),
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                        child: PrimaryActionPill(
                          key: const ValueKey<String>('plugin-oauth-start-btn'),
                          label: s.tr('生成 OAuth 授权链接', 'Start OAuth (PKCE)'),
                          onPressed: _busy ? null : () => _startLiveOAuth(live),
                        ),
                      ),
                      if (_oauthSession != null) ...<Widget>[
                        const SizedBox(height: 10),
                        GroupedRow(
                          title: s.tr('已生成授权链接（点击复制）', 'Authorization URL ready (tap to copy)'),
                          subtitle: _oauthSession!.authorizationUrl,
                          onTap: () => Clipboard.setData(ClipboardData(text: _oauthSession!.authorizationUrl)),
                        ),
                      ],
                      const SizedBox(height: 8),
                      ShellTextField(
                        fieldKey: const ValueKey<String>('plugin-oauth-manual-callback'),
                        controller: _manualCallbackCtrl,
                        placeholder: s.tr('粘贴浏览器回调 URL 完成授权', 'Paste callback URL to finish OAuth'),
                      ),
                      const SizedBox(height: 8),
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                        child: PrimaryActionPill(
                          key: const ValueKey<String>('plugin-oauth-submit-callback'),
                          label: s.tr('提交手动回调', 'Complete Manual Callback'),
                          secondary: true,
                          onPressed: _busy ? null : () => _submitManualCallback(live),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ],
          ),
        if (installed)
          GroupedSection(
            header: s.tr('工具', 'Tools'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('plugin-tool-test'),
                icon: BotSeatIcons.bolt,
                title: s.tr('测试工具调用', 'Test a tool call'),
                subtitle: _testing
                    ? s.tr('正在调用…', 'Calling…')
                    : _testResult == null
                        ? (plugin.toolsCount == null
                            ? null
                            : s.tr('${plugin.toolsCount} 个工具', '${plugin.toolsCount} tools'))
                        : (_testResult == 'ok' ? s.tr('测试通过 · 返回正常', 'Passed · response OK') : _testResult),
                onTap: _testing ? null : () => _runToolTest(controller),
              ),
            ],
          ),
        if (installed && PluginVisuals.isCloudDrive(plugin))
          GroupedSection(
            key: const ValueKey<String>('plugin-bot-access'),
            header: s.tr('允许访问网盘的机器人', 'Bots allowed to access this drive'),
            footer: s.tr('未勾选的机器人无法读取或写入该网盘。', 'Unchecked bots cannot read or write this drive.'),
            children: <Widget>[
              for (final bot in controller.bots.take(5))
                GroupedRow(
                  leading: BotAvatar(spec: bot.avatar, size: 28),
                  title: s.text(bot.name),
                  trailing: CapsuleToggle(
                    key: ValueKey<String>('plugin-access-${bot.id}'),
                    value: _botAccess[bot.id] ?? bot.pinned,
                    onChanged: _busy
                        ? null
                        : (v) async {
                            final prev = _botAccess[bot.id] ?? bot.pinned;
                            setState(() {
                              _botAccess[bot.id] = v;
                              _error = null;
                            });
                            if (controller.isLive && live != null && liveConns.isNotEmpty) {
                              try {
                                await live.plugins.saveStorageBotAccess(liveConns.first.id, bot.id, v);
                              } catch (err) {
                                if (mounted) {
                                  setState(() {
                                    _botAccess[bot.id] = prev;
                                    _error = FfiSignInDelegate.formatMobileError(err);
                                  });
                                }
                              }
                            }
                          },
                  ),
                ),
            ],
          ),
      ],
    );
  }
}

class OnlineMarketplaceDetailSheet extends StatefulWidget {
  const OnlineMarketplaceDetailSheet({super.key, required this.app});

  final OnlineMarketplaceApp app;

  @override
  State<OnlineMarketplaceDetailSheet> createState() => _OnlineMarketplaceDetailSheetState();
}

class _OnlineMarketplaceDetailSheetState extends State<OnlineMarketplaceDetailSheet> {
  late OnlineMarketplaceApp _app = widget.app;
  final Map<String, TextEditingController> _fieldControllers = <String, TextEditingController>{};
  bool _loadingDetail = false;
  bool _installing = false;
  bool _confirmLocal = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _syncControllers(_app);
  }

  bool _detailRequested = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_app.needsDetail && !_detailRequested) {
      _detailRequested = true;
      unawaited(Future<void>.microtask(_resolveDetail));
    }
  }

  void _syncControllers(OnlineMarketplaceApp app) {
    for (final field in app.fields) {
      _fieldControllers.putIfAbsent(
        field.key,
        () => TextEditingController(text: field.secret ? '' : (field.defaultValue ?? '')),
      );
    }
  }

  Future<void> _resolveDetail() async {
    if (!mounted) return;
    final controller = AppScope.read(context);
    final live = _connectedLive(controller);
    if (live == null) {
      setState(() => _app = _app.copyWith(needsDetail: false));
      return;
    }
    setState(() {
      _loadingDetail = true;
      _error = null;
    });
    try {
      final detailed = await live.fetchOnlineDirectoryApp(_app.id);
      if (!mounted) return;
      _syncControllers(detailed);
      setState(() => _app = detailed);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    } finally {
      if (mounted) setState(() => _loadingDetail = false);
    }
  }

  @override
  void dispose() {
    for (final c in _fieldControllers.values) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _install() async {
    final s = S.of(context);
    final controller = AppScope.of(context);
    for (final field in _app.fields) {
      final val = _fieldControllers[field.key]?.text.trim() ?? '';
      if (field.requiredField && val.isEmpty) {
        setState(() => _error = s.tr('请填写必填项：${field.label}', 'Required field missing: ${field.label}'));
        playHaptic(HapticEffect.error);
        return;
      }
    }
    if (_app.needsLocalConfirmation && !_confirmLocal) {
      setState(() => _error = s.tr('请先确认允许在服务器上运行该插件包', 'Please confirm running this package on the server'));
      playHaptic(HapticEffect.error);
      return;
    }

    final values = <String, String>{
      for (final field in _app.fields)
        if ((_fieldControllers[field.key]?.text.trim() ?? '').isNotEmpty)
          field.key: _fieldControllers[field.key]!.text.trim(),
    };

    setState(() {
      _installing = true;
      _error = null;
    });
    try {
      final live = _connectedLive(controller);
      if (live != null) {
        await live.installOnlineDirectoryApp(
          app: _app,
          values: values,
          confirmLocalPackage: _confirmLocal,
        );
      } else {
        final slug = _app.appSlug ?? _app.id;
        controller.markCommunityPluginInstalled(
          _app.id,
          installedPlugin: PluginItem(
            id: slug,
            name: LocalizedText(_app.titleZh ?? _app.title, _app.title),
            description: LocalizedText(_app.descriptionZh ?? _app.description, _app.description),
            category: const LocalizedText('自定义', 'Custom'),
            state: PluginConnectionState.connected,
            iconKey: 'puzzle',
            accounts: 1,
            thirdParty: true,
            source: _app.source,
            publisher: LocalizedText(
              PluginVisuals.onlineSourceLabel(_app.source, s),
              PluginVisuals.onlineSourceLabel(_app.source, s),
            ),
          ),
        );
      }
      playHaptic(HapticEffect.success);
      if (mounted) Navigator.of(context).pop(true);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = FfiSignInDelegate.formatMobileError(err));
      playHaptic(HapticEffect.error);
    } finally {
      if (mounted) setState(() => _installing = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final title = s.isZh ? (_app.titleZh ?? _app.title) : _app.title;
    final rawDesc = s.isZh ? (_app.descriptionZh ?? _app.description) : _app.description;
    final desc = formatThirdPartyDescription(rawDesc, thirdParty: _app.isThirdParty, s: s);
    final sourceLabel = PluginVisuals.onlineSourceLabel(_app.source, s);
    final canInstall = !_app.installed &&
        !_app.needsDetail &&
        !_loadingDetail &&
        !_installing &&
        _app.installKind != 'unsupported' &&
        (!_app.needsLocalConfirmation || _confirmLocal);

    return ShellSheetBody(
      title: title,
      subtitle: _app.isThirdParty ? '${s.tr('第三方插件', 'Third-party plugin')} · $sourceLabel' : sourceLabel,
      leading: OnlineAppIconTile(app: _app, size: 38),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('online-detail-install'),
          label: _app.installed ? s.tr('已安装', 'Installed') : (_installing ? s.tr('正在安装…', 'Installing…') : s.install),
          expand: true,
          onPressed: canInstall ? () => unawaited(_install()) : null,
        ),
      ],
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(20, 4, 20, 6),
          child: Text(desc, style: theme.typography.body.copyWith(color: p.text2)),
        ),
        if (_loadingDetail) ShellNotice(message: s.tr('正在读取插件安装信息…', 'Loading setup details…')),
        if (_error != null)
          ShellNotice(
            key: const ValueKey<String>('online-detail-error'),
            tone: NoticeTone.danger,
            message: _error!,
            action: _app.needsDetail && !_loadingDetail
                ? InlineCapsuleButton(
                    key: const ValueKey<String>('online-detail-retry'),
                    label: s.retry,
                    onPressed: () => unawaited(_resolveDetail()),
                  )
                : null,
          ),
        if (_app.installKind == 'unsupported' && !_loadingDetail)
          ShellNotice(
            tone: NoticeTone.info,
            message: s.tr('该应用暂不支持一键安装，请前往其仓库查看说明。', 'One-click install is unavailable for this app.'),
          ),
        if (_app.fields.isNotEmpty && !_app.installed) ...<Widget>[
          SectionHeader(title: s.tr('配置项', 'Configuration')),
          for (final field in _app.fields)
            ShellTextField(
              controller: _fieldControllers[field.key]!,
              label: field.requiredField ? '${field.label} *' : field.label,
              placeholder: field.description ?? field.label,
              obscureText: field.secret,
              fieldKey: ValueKey<String>('online-field-${field.key}'),
            ),
        ],
        if (_app.needsLocalConfirmation && !_app.installed)
          GroupedSection(
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.shield,
                title: s.tr('允许在服务器上运行此插件包', 'Allow running this package on server'),
                trailing: CapsuleToggle(
                  key: const ValueKey<String>('online-local-confirm'),
                  value: _confirmLocal,
                  onChanged: (v) => setState(() => _confirmLocal = v),
                ),
              ),
            ],
          ),
        GroupedSection(
          header: s.tr('来源信息', 'Details'),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.globe,
              title: s.tr('数据源', 'Source'),
              value: sourceLabel,
            ),
            if (_app.version.isNotEmpty)
              GroupedRow(
                icon: BotSeatIcons.info,
                title: s.tr('版本', 'Version'),
                value: 'v${_app.version.replaceFirst(RegExp(r'^v', caseSensitive: false), '')}',
              ),
            if (_app.repositoryUrl != null && _app.repositoryUrl!.isNotEmpty)
              GroupedRow(
                icon: BotSeatIcons.link,
                title: s.tr('代码仓库', 'Repository'),
                subtitle: _app.repositoryUrl,
              ),
          ],
        ),
      ],
    );
  }
}

enum PluginSourceSettingsTab { sources, mcp, openapi, pipedream, composio }

/// Unified "插件源设置" sheet supporting:
/// - Plugin Sources (manual remote catalog URLs)
/// - MCP (`mcpServers` JSON paste)
/// - OpenAPI 3.x import
/// - Pipedream configuration & app connect
/// - Composio API key & connect
class PluginSourceSettingsSheet extends StatefulWidget {
  const PluginSourceSettingsSheet({
    super.key,
    this.initialTab = PluginSourceSettingsTab.sources,
  });

  final PluginSourceSettingsTab initialTab;

  @override
  State<PluginSourceSettingsSheet> createState() => _PluginSourceSettingsSheetState();
}

class _PluginSourceSettingsSheetState extends State<PluginSourceSettingsSheet> {
  late PluginSourceSettingsTab _tab = widget.initialTab;

  // Plugin source fields
  final TextEditingController _sourceName = TextEditingController();
  final TextEditingController _sourceUrl = TextEditingController();

  // MCP fields
  final TextEditingController _mcpJson = TextEditingController(text: CustomMcpSheet.template);

  // OpenAPI fields
  final TextEditingController _oaName = TextEditingController();
  final TextEditingController _oaSpec = TextEditingController();
  final TextEditingController _oaBaseUrl = TextEditingController();
  String _oaAuth = 'none';
  final TextEditingController _oaHeader = TextEditingController(text: 'X-API-Key');
  final TextEditingController _oaSecret = TextEditingController();

  // Pipedream fields
  final TextEditingController _pdProjectId = TextEditingController();
  final TextEditingController _pdClientId = TextEditingController();
  final TextEditingController _pdClientSecret = TextEditingController();
  final TextEditingController _pdAppSlug = TextEditingController();

  // Composio fields
  String _compMode = 'personal_mcp';
  final TextEditingController _compApiKey = TextEditingController();

  bool _busy = false;
  String? _error;
  String? _notice;

  @override
  void dispose() {
    _sourceName.dispose();
    _sourceUrl.dispose();
    _mcpJson.dispose();
    _oaName.dispose();
    _oaSpec.dispose();
    _oaBaseUrl.dispose();
    _oaHeader.dispose();
    _oaSecret.dispose();
    _pdProjectId.dispose();
    _pdClientId.dispose();
    _pdClientSecret.dispose();
    _pdAppSlug.dispose();
    _compApiKey.dispose();
    super.dispose();
  }

  Future<void> _addSource(AppController controller, S s) async {
    final name = _sourceName.text.trim();
    final url = _sourceUrl.text.trim();
    if (name.isEmpty || (!url.startsWith('https://') && !url.startsWith('http://'))) {
      setState(() => _error = s.tr('请填写名称和有效的 http(s) 插件源 URL', 'Enter a name and valid http(s) source URL'));
      playHaptic(HapticEffect.error);
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
    });
    try {
      final live = _connectedLive(controller);
      if (live != null) {
        await live.createPluginSource(name: name, url: url);
      } else {
        controller.addPluginSource(
          PluginSourceSummary(
            id: 'src-${DateTime.now().millisecondsSinceEpoch}',
            name: name,
            url: url,
            enabled: true,
          ),
        );
      }
      _sourceName.clear();
      _sourceUrl.clear();
      playHaptic(HapticEffect.success);
      if (mounted) setState(() => _notice = s.tr('已添加插件源：$name', 'Added plugin source: $name'));
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
      playHaptic(HapticEffect.error);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Saved Pipedream / Composio status (`GET /plugins/managed-catalog/config`); null until loaded.
  Map<String, dynamic>? _catalogConfig;

  Future<void> _loadCatalogConfig(AppController controller, {bool force = false}) async {
    final live = _connectedLive(controller);
    if (live == null || (_catalogConfig != null && !force)) return;
    try {
      final cfg = await live.fetchManagedCatalogConfig();
      if (mounted) setState(() => _catalogConfig = cfg);
    } catch (err) {
      debugPrint('[PluginSourceSettingsSheet] managed catalog config unavailable: $err');
    }
  }

  /// Notice describing credentials already saved on the server for [provider].
  Widget? _savedCredentialNotice(String provider, S s) {
    final status = _catalogConfig?[provider];
    if (status is! Map || status['configured'] != true) return null;
    final detail =
        provider == 'pipedream' ? (status['projectId']?.toString() ?? '') : (status['mode']?.toString() ?? '');
    return ShellNotice(
      key: ValueKey<String>('managed-catalog-saved-$provider'),
      tone: NoticeTone.info,
      message: s.tr(
        '服务端已保存凭据${detail.isEmpty ? '' : '（$detail）'}，留空即沿用',
        'Credentials already saved on the server${detail.isEmpty ? '' : ' ($detail)'}; leave blank to reuse',
      ),
    );
  }

  Future<void> _refreshSource(LiveBackendService live, PluginSourceSummary src, S s) => _runSourceAction(
        () => live.refreshPluginSource(src.id),
        successNotice: s.tr('已刷新插件源：${src.name}', 'Refreshed plugin source: ${src.name}'),
      );

  /// Runs a live plugin-source mutation, surfacing failures inside the sheet.
  Future<void> _runSourceAction(Future<void> Function() action, {String? successNotice}) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
    });
    try {
      await action();
      playHaptic(HapticEffect.success);
      if (mounted && successNotice != null) setState(() => _notice = successNotice);
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
      playHaptic(HapticEffect.error);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _submitCurrentTab(AppController controller, S s) async {
    if (_tab == PluginSourceSettingsTab.sources) {
      await _addSource(controller, s);
      return;
    }
    if (_tab == PluginSourceSettingsTab.mcp) {
      final (name, error) = CustomMcpSheet.parse(_mcpJson.text, s);
      if (error != null || name == null) {
        setState(() => _error = error);
        playHaptic(HapticEffect.error);
        return;
      }
      setState(() {
        _busy = true;
        _error = null;
      });
      try {
        final live = _connectedLive(controller);
        if (live != null) {
          await live.importCustomMcp(_mcpJson.text);
        }
        playHaptic(HapticEffect.success);
        if (mounted) {
          Navigator.of(context).pop(PluginItem(
            id: 'custom-mcp-$name',
            name: LocalizedText.same(name),
            description: const LocalizedText('自定义 MCP 服务', 'Custom MCP server'),
            category: const LocalizedText('自定义', 'Custom'),
            state: PluginConnectionState.installed,
            iconKey: 'code',
            thirdParty: true,
            source: 'mcp',
            publisher: const LocalizedText('自定义 MCP', 'Custom MCP'),
          ));
        }
      } catch (err) {
        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
        playHaptic(HapticEffect.error);
      } finally {
        if (mounted) setState(() => _busy = false);
      }
      return;
    }

    if (_tab == PluginSourceSettingsTab.openapi) {
      final name = _oaName.text.trim();
      final spec = _oaSpec.text.trim();
      if (name.isEmpty || spec.isEmpty) {
        setState(() => _error = s.tr('请填写连接器名称与 OpenAPI 规范内容', 'Enter connector name and OpenAPI spec'));
        playHaptic(HapticEffect.error);
        return;
      }
      setState(() {
        _busy = true;
        _error = null;
      });
      try {
        final live = _connectedLive(controller);
        if (live != null) {
          await live.importOpenApi(
            name: name,
            spec: spec,
            baseUrlOverride: _oaBaseUrl.text.trim(),
            authType: _oaAuth,
            headerName: _oaHeader.text.trim(),
            secret: _oaSecret.text.trim(),
          );
        }
        playHaptic(HapticEffect.success);
        if (mounted) {
          Navigator.of(context).pop(PluginItem(
            id: 'openapi-${name.toLowerCase().replaceAll(RegExp(r'[^a-z0-9]+'), '-')}',
            name: LocalizedText.same(name),
            description: const LocalizedText('OpenAPI 3.x 连接器', 'OpenAPI 3.x connector'),
            category: const LocalizedText('自定义', 'Custom'),
            state: PluginConnectionState.installed,
            iconKey: 'code',
            thirdParty: true,
            source: 'openapi',
            publisher: const LocalizedText('OpenAPI', 'OpenAPI'),
          ));
        }
      } catch (err) {
        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
        playHaptic(HapticEffect.error);
      } finally {
        if (mounted) setState(() => _busy = false);
      }
      return;
    }

    if (_tab == PluginSourceSettingsTab.pipedream) {
      final slug = _pdAppSlug.text.trim();
      if (slug.isEmpty) {
        setState(() => _error = s.tr('请填写 Pipedream App Slug（如 slack、notion）', 'Enter a Pipedream app slug'));
        playHaptic(HapticEffect.error);
        return;
      }
      setState(() {
        _busy = true;
        _error = null;
      });
      try {
        final live = _connectedLive(controller);
        if (live != null) {
          await live.connectPipedream(
            appSlug: slug,
            projectId: _pdProjectId.text,
            clientId: _pdClientId.text,
            clientSecret: _pdClientSecret.text,
          );
        }
        playHaptic(HapticEffect.success);
        if (mounted) {
          Navigator.of(context).pop(PluginItem(
            id: 'pipedream.$slug',
            name: LocalizedText.same('Pipedream · $slug'),
            description: const LocalizedText('通过 Pipedream 接入的第三方应用', 'Third-party app via Pipedream'),
            category: const LocalizedText('自定义', 'Custom'),
            state: PluginConnectionState.installed,
            iconKey: 'puzzle',
            thirdParty: true,
            source: 'pipedream',
            publisher: const LocalizedText('Pipedream', 'Pipedream'),
          ));
        }
      } catch (err) {
        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
        playHaptic(HapticEffect.error);
        // Credentials may have been saved even though connecting failed.
        if (mounted) unawaited(_loadCatalogConfig(controller, force: true));
      } finally {
        if (mounted) setState(() => _busy = false);
      }
      return;
    }

    // Composio
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final live = _connectedLive(controller);
      if (live != null) {
        await live.connectComposio(mode: _compMode, apiKey: _compApiKey.text);
      }
      playHaptic(HapticEffect.success);
      if (mounted) {
        Navigator.of(context).pop(PluginItem(
          id: 'composio',
          name: const LocalizedText('Composio 连接器', 'Composio Connector'),
          description: const LocalizedText('通过 Composio 接入的托管工具集', 'Managed toolkits via Composio'),
          category: const LocalizedText('自定义', 'Custom'),
          state: PluginConnectionState.installed,
          iconKey: 'puzzle',
          thirdParty: true,
          source: 'composio',
          publisher: const LocalizedText('Composio', 'Composio'),
        ));
      }
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
      playHaptic(HapticEffect.error);
      // Credentials may have been saved even though connecting failed.
      if (mounted) unawaited(_loadCatalogConfig(controller, force: true));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  void initState() {
    super.initState();
    if (_tab == PluginSourceSettingsTab.pipedream || _tab == PluginSourceSettingsTab.composio) {
      Future<void>.microtask(() {
        if (mounted) unawaited(_loadCatalogConfig(AppScope.read(context)));
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final live = _connectedLive(controller);

    final submitLabel = switch (_tab) {
      PluginSourceSettingsTab.sources => s.tr('添加插件源', 'Add source'),
      PluginSourceSettingsTab.mcp => s.add,
      PluginSourceSettingsTab.openapi => s.tr('导入 OpenAPI', 'Import OpenAPI'),
      PluginSourceSettingsTab.pipedream => s.tr('保存并连接 Pipedream', 'Save & connect Pipedream'),
      PluginSourceSettingsTab.composio => s.tr('保存并连接 Composio', 'Save & connect Composio'),
    };

    return ShellSheetBody(
      title: s.tr('插件源设置', 'Plugin source settings'),
      subtitle: s.tr(
        '管理远程插件源，并配置 MCP、OpenAPI、Pipedream 与 Composio',
        'Manage plugin sources, MCP, OpenAPI, Pipedream & Composio',
      ),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('plugin-source-submit'),
          label: _busy ? s.tr('处理中…', 'Working…') : submitLabel,
          expand: true,
          onPressed: _busy ? null : () => unawaited(_submitCurrentTab(controller, s)),
        ),
      ],
      children: <Widget>[
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 4, BotSeatMetrics.pagePaddingX, 10),
          child: Row(
            children: <Widget>[
              for (final (tab, keyId, label) in <(PluginSourceSettingsTab, String, String)>[
                (PluginSourceSettingsTab.sources, 'sources', s.tr('插件源', 'Sources')),
                (PluginSourceSettingsTab.mcp, 'mcp', 'MCP'),
                (PluginSourceSettingsTab.openapi, 'openapi', 'OpenAPI'),
                (PluginSourceSettingsTab.pipedream, 'pipedream', 'Pipedream'),
                (PluginSourceSettingsTab.composio, 'composio', 'Composio'),
              ]) ...<Widget>[
                ChipPill(
                  key: ValueKey<String>('source-settings-tab-$keyId'),
                  label: label,
                  selected: _tab == tab,
                  onTap: () {
                    setState(() {
                      _tab = tab;
                      _error = null;
                      _notice = null;
                    });
                    if (tab == PluginSourceSettingsTab.pipedream || tab == PluginSourceSettingsTab.composio) {
                      unawaited(_loadCatalogConfig(controller));
                    }
                  },
                ),
                const SizedBox(width: 6),
              ],
            ],
          ),
        ),
        if (_notice != null) ShellNotice(tone: NoticeTone.success, message: _notice!),
        if (_error != null)
          ShellNotice(
            key: const ValueKey<String>('plugin-source-error'),
            tone: NoticeTone.danger,
            message: _error!,
          ),
        if (_tab == PluginSourceSettingsTab.sources) ...<Widget>[
          ShellTextField(
            controller: _sourceName,
            label: s.tr('插件源名称', 'Source name'),
            placeholder: s.tr('例如：团队私有插件目录', 'e.g. Team Plugin Directory'),
            fieldKey: const ValueKey<String>('plugin-source-name'),
          ),
          ShellTextField(
            controller: _sourceUrl,
            label: s.tr('目录 URL', 'Catalog URL'),
            placeholder: 'https://plugins.example.com/index.json',
            fieldKey: const ValueKey<String>('plugin-source-url'),
          ),
          if (controller.pluginSources.isNotEmpty)
            GroupedSection(
              header: s.tr('已配置插件源（${controller.pluginSources.length}）',
                  'Configured sources (${controller.pluginSources.length})'),
              children: <Widget>[
                for (final src in controller.pluginSources)
                  GroupedRow(
                    key: ValueKey<String>('plugin-source-row-${src.id}'),
                    icon: BotSeatIcons.globe,
                    title: src.name,
                    subtitle: src.url,
                    trailing: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        CapsuleToggle(
                          key: ValueKey<String>('plugin-source-toggle-${src.id}'),
                          value: src.enabled,
                          onChanged: _busy
                              ? null
                              : (v) {
                                  if (live != null) {
                                    unawaited(_runSourceAction(() => live.togglePluginSource(src, v)));
                                  } else {
                                    controller.updatePluginSource(src.copyWith(enabled: v));
                                  }
                                },
                        ),
                        if (live != null) ...<Widget>[
                          const SizedBox(width: 6),
                          GestureDetector(
                            key: ValueKey<String>('plugin-source-refresh-${src.id}'),
                            onTap: _busy ? null : () => unawaited(_refreshSource(live, src, s)),
                            child: Icon(BotSeatIcons.refresh, size: 16, color: BotSeatTheme.of(context).palette.muted),
                          ),
                        ],
                        const SizedBox(width: 6),
                        GestureDetector(
                          key: ValueKey<String>('plugin-source-delete-${src.id}'),
                          onTap: _busy
                              ? null
                              : () {
                                  if (live != null) {
                                    unawaited(_runSourceAction(() => live.deletePluginSource(src.id)));
                                  } else {
                                    controller.removePluginSource(src.id);
                                  }
                                },
                          child: Icon(
                            BotSeatIcons.trash,
                            size: 16,
                            color: BotSeatTheme.of(context).palette.danger,
                          ),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
        ],
        if (_tab == PluginSourceSettingsTab.mcp)
          ShellTextField(
            controller: _mcpJson,
            label: s.tr('mcpServers JSON 配置', 'mcpServers JSON config'),
            placeholder: '{ "mcpServers": { … } }',
            maxLines: 12,
            minLines: 8,
            mono: true,
            fieldKey: const ValueKey<String>('plugin-source-mcp-json'),
            onChanged: (_) {
              if (_error != null) setState(() => _error = null);
            },
          ),
        if (_tab == PluginSourceSettingsTab.openapi) ...<Widget>[
          ShellTextField(
            controller: _oaName,
            label: s.tr('连接器名称', 'Connector name'),
            placeholder: s.tr('例如：订单服务 API', 'e.g. Orders API'),
            fieldKey: const ValueKey<String>('openapi-name'),
          ),
          ShellTextField(
            controller: _oaSpec,
            label: s.tr('OpenAPI 3.x 规范（JSON / YAML）', 'OpenAPI 3.x Spec (JSON / YAML)'),
            placeholder: 'openapi: 3.1.0\ninfo:\n  title: Internal API\n  version: 1.0.0',
            maxLines: 10,
            minLines: 6,
            mono: true,
            fieldKey: const ValueKey<String>('openapi-spec'),
          ),
          ShellTextField(
            controller: _oaBaseUrl,
            label: s.tr('Base URL 覆盖（可选）', 'Base URL override (optional)'),
            placeholder: 'https://api.example.com',
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 6, BotSeatMetrics.pagePaddingX, 4),
            child: GlassSegmentedControl<String>(
              selected: _oaAuth,
              segments: <GlassSegment<String>>[
                GlassSegment<String>(value: 'none', label: s.tr('无鉴权', 'None')),
                const GlassSegment<String>(value: 'bearer', label: 'Bearer'),
                const GlassSegment<String>(value: 'api_key_header', label: 'API Key'),
              ],
              onChanged: (v) => setState(() => _oaAuth = v),
            ),
          ),
          if (_oaAuth == 'api_key_header')
            ShellTextField(
              controller: _oaHeader,
              label: s.tr('Header 名称', 'Header name'),
              placeholder: 'X-API-Key',
            ),
          if (_oaAuth != 'none')
            ShellTextField(
              controller: _oaSecret,
              label: s.tr('密钥 / Token', 'Secret / Token'),
              placeholder: 'sk-...',
              obscureText: true,
            ),
        ],
        if (_tab == PluginSourceSettingsTab.pipedream) ...<Widget>[
          if (_savedCredentialNotice('pipedream', s) case final notice?) notice,
          ShellTextField(
            controller: _pdAppSlug,
            label: s.tr('应用 Slug *', 'App Slug *'),
            placeholder: 'slack / notion / linear',
            fieldKey: const ValueKey<String>('pipedream-slug'),
          ),
          ShellTextField(
            controller: _pdProjectId,
            label: 'Project ID',
            placeholder: 'proj_xxxxxxx',
          ),
          ShellTextField(
            controller: _pdClientId,
            label: 'OAuth Client ID',
            placeholder: 'client_id',
          ),
          ShellTextField(
            controller: _pdClientSecret,
            label: 'OAuth Client Secret',
            placeholder: 'client_secret',
            obscureText: true,
          ),
        ],
        if (_tab == PluginSourceSettingsTab.composio) ...<Widget>[
          if (_savedCredentialNotice('composio', s) case final notice?) notice,
          Padding(
            padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 4, BotSeatMetrics.pagePaddingX, 6),
            child: GlassSegmentedControl<String>(
              selected: _compMode,
              segments: <GlassSegment<String>>[
                GlassSegment<String>(value: 'personal_mcp', label: s.tr('个人 MCP', 'Personal MCP')),
                GlassSegment<String>(value: 'managed_catalog', label: s.tr('托管目录', 'Managed Catalog')),
              ],
              onChanged: (v) => setState(() => _compMode = v),
            ),
          ),
          ShellTextField(
            controller: _compApiKey,
            label: 'Composio API Key',
            placeholder: 'comp_...',
            obscureText: true,
            fieldKey: const ValueKey<String>('composio-api-key'),
          ),
        ],
      ],
    );
  }
}

/// Deterministic QR-like preview grid (real QR comes from the connector).
class _QrPreviewPainter extends CustomPainter {
  _QrPreviewPainter({required this.seed});

  final int seed;

  @override
  void paint(Canvas canvas, Size size) {
    const n = 25;
    final cell = size.width / n;
    final paint = Paint()..color = const Color(0xFF111111);
    var x = seed & 0x7fffffff;
    bool finder(int r, int c) {
      bool inBox(int r0, int c0) => r >= r0 && r < r0 + 7 && c >= c0 && c < c0 + 7;
      return inBox(0, 0) || inBox(0, n - 7) || inBox(n - 7, 0);
    }

    for (var r = 0; r < n; r++) {
      for (var c = 0; c < n; c++) {
        bool on;
        if (finder(r, c)) {
          final rr = r >= n - 7 ? r - (n - 7) : r;
          final cc = c >= n - 7 ? c - (n - 7) : c;
          on = rr == 0 || rr == 6 || cc == 0 || cc == 6 || (rr >= 2 && rr <= 4 && cc >= 2 && cc <= 4);
        } else {
          x = (x * 1103515245 + 12345) & 0x7fffffff;
          on = (x >> 16) & 1 == 1;
        }
        if (on) canvas.drawRect(Rect.fromLTWH(c * cell, r * cell, cell + 0.2, cell + 0.2), paint);
      }
    }
  }

  @override
  bool shouldRepaint(_QrPreviewPainter oldDelegate) => oldDelegate.seed != seed;
}

/// Custom MCP JSON sheet (`mcpServers` config paste).
class CustomMcpSheet extends StatefulWidget {
  const CustomMcpSheet({super.key});

  static const String template = '{\n'
      '  "mcpServers": {\n'
      '    "my-server": {\n'
      '      "url": "https://mcp.example.com/sse"\n'
      '    }\n'
      '  }\n'
      '}';

  /// Parses the pasted config. Returns `(name, error)`.
  static (String?, String?) parse(String raw, S s) {
    Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException catch (e) {
      return (null, s.tr('JSON 格式错误：${e.message}', 'Invalid JSON: ${e.message}'));
    }
    if (decoded is! Map<String, dynamic>) return (null, s.tr('根节点必须是对象', 'Root must be an object'));
    final servers = decoded['mcpServers'];
    final Map<String, dynamic> map = servers is Map<String, dynamic> ? servers : decoded;
    if (map.isEmpty) return (null, s.tr('至少需要一个 MCP 服务', 'At least one MCP server is required'));
    final name = map.keys.first;
    final cfg = map[name];
    if (cfg is! Map<String, dynamic> || (cfg['url'] == null && cfg['command'] == null)) {
      return (null, s.tr('服务 "$name" 需要 url 或 command', 'Server "$name" needs url or command'));
    }
    return (name, null);
  }

  @override
  State<CustomMcpSheet> createState() => _CustomMcpSheetState();
}

class _CustomMcpSheetState extends State<CustomMcpSheet> {
  final TextEditingController _json = TextEditingController(text: CustomMcpSheet.template);
  bool _submitting = false;
  String? _error;

  @override
  void dispose() {
    _json.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    if (_submitting) return;
    final s = S.of(context);
    final (name, error) = CustomMcpSheet.parse(_json.text, s);
    if (error != null || name == null) {
      setState(() => _error = error);
      playHaptic(HapticEffect.error);
      return;
    }
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      setState(() {
        _submitting = true;
        _error = null;
      });
      try {
        await live.plugins.addCustomMcp(_json.text);
        if (!mounted) return;
        playHaptic(HapticEffect.success);
        Navigator.of(context).pop(true);
      } catch (err) {
        if (mounted) {
          setState(() {
            _submitting = false;
            _error = FfiSignInDelegate.formatMobileError(err);
          });
        }
      }
      return;
    }
    playHaptic(HapticEffect.success);
    Navigator.of(context).pop(PluginItem(
      id: 'custom-mcp-$name',
      name: LocalizedText.same(name),
      description: const LocalizedText('自定义 MCP 服务', 'Custom MCP server'),
      category: const LocalizedText('自定义', 'Custom'),
      state: PluginConnectionState.installed,
      iconKey: 'code',
      thirdParty: true,
      source: 'mcp',
      publisher: const LocalizedText('自定义 MCP', 'Custom MCP'),
    ));
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ShellSheetBody(
      title: s.tr('添加自定义 MCP', 'Add custom MCP'),
      subtitle: s.tr('粘贴 mcpServers JSON 配置，支持 url（SSE / HTTP）或 command',
          'Paste an mcpServers JSON config with url (SSE / HTTP) or command'),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('custom-mcp-submit'),
          label: _submitting ? s.tr('添加中…', 'Adding…') : s.add,
          expand: true,
          onPressed: _submitting ? null : () => unawaited(_submit()),
        ),
      ],
      children: <Widget>[
        ShellTextField(
          controller: _json,
          placeholder: '{ "mcpServers": { … } }',
          maxLines: 12,
          minLines: 8,
          mono: true,
          fieldKey: const ValueKey<String>('custom-mcp-json'),
          onChanged: (_) {
            if (_error != null) setState(() => _error = null);
          },
        ),
        if (_error != null)
          ShellNotice(key: const ValueKey<String>('custom-mcp-error'), tone: NoticeTone.danger, message: _error!),
      ],
    );
  }
}
