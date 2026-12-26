import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/live_plugins_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

enum PluginsTab { catalog, installed }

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
  late PluginsTab _tab = widget.initialTab;
  final TextEditingController _query = TextEditingController();

  /// Null = "推荐 / Featured" (all categories).
  LocalizedText? _category;
  bool _initialized = false;
  String? _installError;
  String? _oauthNotice;
  bool _oauthHandled = false;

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
        setState(() => _installError = s.tr('未连接服务端，无法完成 OAuth 回调交换', 'Not connected to live server — cannot complete OAuth callback'));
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

  List<PluginItem> _filter(List<PluginItem> all, S s) {
    final q = _query.text.trim().toLowerCase();
    return all.where((p) {
      if (_tab == PluginsTab.installed && !_isInstalled(p)) return false;
      if (_category != null && p.category != _category) return false;
      if (q.isEmpty) return true;
      return p.name.zh.toLowerCase().contains(q) ||
          p.name.en.toLowerCase().contains(q) ||
          s.text(p.description).toLowerCase().contains(q) ||
          s.text(p.category).toLowerCase().contains(q);
    }).toList();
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
    final filtered = _filter(all, s);
    final showFeatured = _tab == PluginsTab.catalog && _category == null && _query.text.trim().isEmpty;
    final featured = showFeatured ? all.where((p) => p.featured).toList() : const <PluginItem>[];
    final rows = showFeatured ? filtered.where((p) => !p.featured).toList() : filtered;

    return ShellPage(
      key: const ValueKey<String>('plugins-screen'),
      title: s.plugins,
      background: ShellBackground.plain,
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('plugins-installed-shortcut'),
          icon: BotSeatIcons.folder,
          semanticLabel: s.tr('已安装', 'Installed'),
          onPressed: () => setState(() => _tab = PluginsTab.installed),
        ),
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
              GlassSegment<PluginsTab>(
                value: PluginsTab.installed,
                label: s.tr('已安装', 'Installed'),
                count: controller.installedPluginCount,
              ),
            ],
            onChanged: (v) => setState(() => _tab = v),
          ),
        ),
        SearchPillField(
          key: const ValueKey<String>('plugins-search'),
          controller: _query,
          placeholder: s.tr('搜索插件、工具或服务', 'Search plugins, tools or services'),
          onChanged: (_) => setState(() {}),
        ),
        SingleChildScrollView(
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
            ],
          ),
        ),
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
        if (featured.isNotEmpty) ...<Widget>[
          SectionHeader(title: s.tr('精选', 'Featured')),
          SizedBox(
            height: 136,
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
        if (rows.isEmpty && featured.isEmpty)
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
    );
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
        return const <Color>[Color(0xFF3D8BFF), Color(0xFF1E5FD6)];
      case 'wechat':
        return const <Color>[Color(0xFF3DDC84), Color(0xFF16A34A)];
      case 'amap':
        return const <Color>[Color(0xFF5AA9FF), Color(0xFF2B6FD6)];
      case 'google-drive':
        return const <Color>[Color(0xFFFFCF4A), Color(0xFFF29F05)];
      case 'github':
        return const <Color>[Color(0xFF4A4A50), Color(0xFF18181B)];
      case 'mail':
        return const <Color>[Color(0xFF8F8F98), Color(0xFF55555C)];
      case 'linear':
        return const <Color>[Color(0xFF5E6AD2), Color(0xFF3C46A8)];
      case 'notion':
        return const <Color>[Color(0xFF303036), Color(0xFF111114)];
    }
    return const <Color>[Color(0xFF6B6B73), Color(0xFF3A3A40)];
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
    }
    return BotSeatIcons.puzzle;
  }

  /// Scan-to-pair messaging plugins (WeChat, Feishu personal).
  static bool isQrPairing(PluginItem p) => p.state == PluginConnectionState.needsScan || p.id == 'wechat';

  static bool isCloudDrive(PluginItem p) => p.category.en == 'Storage';
}

class PluginIconTile extends StatelessWidget {
  const PluginIconTile({super.key, required this.plugin, this.size = 40});

  final PluginItem plugin;
  final double size;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        gradient: LinearGradient(
            begin: Alignment.topLeft, end: Alignment.bottomRight, colors: PluginVisuals.gradient(plugin)),
        borderRadius: BorderRadius.circular(size * 0.26),
      ),
      child: Icon(PluginVisuals.icon(plugin), size: size * 0.5, color: const Color(0xFFFFFFFF)),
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
                    Text(s.text(plugin.description),
                        style: theme.typography.secondary, maxLines: 1, overflow: TextOverflow.ellipsis),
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
                Container(
                  width: 40,
                  height: 40,
                  decoration: BoxDecoration(color: const Color(0x33FFFFFF), borderRadius: BorderRadius.circular(11)),
                  child: Icon(PluginVisuals.icon(plugin), size: 20, color: white),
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
  final TextEditingController _oauthEndpointCtrl = TextEditingController(text: 'https://accounts.google.com/o/oauth2/v2/auth');
  final TextEditingController _oauthClientIdCtrl = TextEditingController();
  final TextEditingController _oauthRedirectCtrl = TextEditingController(text: LivePluginsGateway.mobileDirectRedirectUri);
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
                  controller.setPluginState(plugin.id, PluginConnectionState.connected, accounts: plugin.accounts == 0 ? 1 : plugin.accounts);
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
          child: Text(s.text(plugin.description), style: theme.typography.body.copyWith(color: p.text2)),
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
                      decoration: BoxDecoration(color: const Color(0xFFFFFFFF), borderRadius: BorderRadius.circular(14)),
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
                      controller.setPluginState(plugin.id, PluginConnectionState.connected, accounts: plugin.accounts + 1);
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
                    subtitle: plugin.state == PluginConnectionState.expired ? s.tr('登录已过期', 'Sign-in expired') : s.tr('已授权', 'Authorized'),
                  ),
              GroupedRow(
                key: const ValueKey<String>('plugin-add-account'),
                icon: BotSeatIcons.plus,
                title: s.tr('添加账号（OAuth 授权）', 'Add account (OAuth)'),
                onTap: () {
                  if (controller.isLive && live != null) {
                    setState(() => _showOAuthForm = !_showOAuthForm);
                  } else {
                    controller.setPluginState(plugin.id, PluginConnectionState.connected, accounts: plugin.accounts + 1);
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
                        ? (plugin.toolsCount == null ? null : s.tr('${plugin.toolsCount} 个工具', '${plugin.toolsCount} tools'))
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
        Navigator.of(context).pop(null);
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
