import 'dart:async';

import 'package:flutter/widgets.dart';

import 'bridge/api.dart' as ffi;
import 'design_system/design_system.dart';
import 'design_system/enterprise_watermark_overlay.dart';
import 'features/chat/chat_state.dart';
import 'features/tablet/tablet_shell_controller.dart';
import 'live/live_backend_service.dart';
import 'router/app_router.dart';
import 'router/app_routes.dart';
import 'router/deep_link_router.dart';
import 'state/app_state.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  // Preload the Liquid Glass fragment shader before first frame (non-fatal on fallback).
  await LiquidGlassShader.preload();
  runApp(const BotSeatMobileApp());
}

/// Root BotSeat cross-platform mobile app (iOS 26 Liquid Glass design system +
/// Rust Core FFI).
///
/// Hosts global app-lifecycle fencing (`egressNotifyLifecycle` + persisted
/// monotonic `notification-presence`) and cold/warm `botseat://` deep-link
/// routing via [DeepLinkRouter].
class BotSeatMobileApp extends StatefulWidget {
  const BotSeatMobileApp({
    super.key,
    this.controller,
    this.initialRoute,
    this.initialDeepLink,
    this.enableBackgroundCoreBoot = true,
    this.bootInitializerForTest,
  });

  final AppController? controller;
  final String? initialRoute;
  final String? initialDeepLink;
  final bool enableBackgroundCoreBoot;

  /// Optional test hook overriding `live.initializeAndRestore()` during `_boot()`
  /// so widget tests can deterministically inject deep links while boot is in flight.
  @visibleForTesting
  final Future<bool> Function(LiveBackendService live)? bootInitializerForTest;

  @override
  State<BotSeatMobileApp> createState() => _BotSeatMobileAppState();
}

class _RouteTrackingObserver extends NavigatorObserver {
  _RouteTrackingObserver({this.onRouteChanged});

  final ValueChanged<String?>? onRouteChanged;
  String? currentRouteName;

  void _update(Route<dynamic>? route) {
    currentRouteName = route?.settings.name;
    onRouteChanged?.call(currentRouteName);
  }

  @override
  void didPush(Route<dynamic> route, Route<dynamic>? previousRoute) => _update(route);

  @override
  void didPop(Route<dynamic> route, Route<dynamic>? previousRoute) => _update(previousRoute);

  @override
  void didReplace({Route<dynamic>? newRoute, Route<dynamic>? oldRoute}) => _update(newRoute);

  @override
  void didRemove(Route<dynamic> route, Route<dynamic>? previousRoute) => _update(previousRoute);
}

class _BotSeatMobileAppState extends State<BotSeatMobileApp> with WidgetsBindingObserver {
  late final AppController _controller =
      widget.controller ??
      (widget.enableBackgroundCoreBoot
          ? AppController(seed: AppSeed.empty(), signedIn: false, connectionMode: ConnectionMode.liveBackend)
          : AppController());
  late final bool _ownsController = widget.controller == null;
  final TabletShellController _tabletShellController = TabletShellController();
  final GlobalKey<NavigatorState> _navigatorKey = GlobalKey<NavigatorState>();
  late final _RouteTrackingObserver _routeObserver = _RouteTrackingObserver(
    onRouteChanged: (name) => _tabletShellController.syncFromRouteName(name),
  );
  LiveBackendService? _liveService;
  bool _bootReady = false;
  String _resolvedInitialRoute = AppRoutes.directory;
  DeepLinkResolution? _pendingInitialResolution;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    if (!widget.enableBackgroundCoreBoot) {
      final parsed = widget.initialDeepLink != null ? DeepLinkRouter.parse(widget.initialDeepLink!) : null;
      _pendingInitialResolution = parsed;
      _resolvedInitialRoute = parsed?.routeName ?? widget.initialRoute ?? AppRoutes.directory;
      _bootReady = true;
      final existingLive = LiveBackendService.maybeOf(_controller);
      existingLive?.pushAndShare.setOnDeepLinkHandler(_handleWarmDeepLink);
      return;
    }
    _controller.startAppUpdateChecks();
    final live = LiveBackendService(controller: _controller);
    _liveService = live;
    LiveBackendService.attach(_controller, live);
    live.pushAndShare.setOnDeepLinkHandler(_handleWarmDeepLink);
    live.pushAndShare.setOnPushTokenHandler(_handleNativePushToken);
    unawaited(_boot());
  }

  void _handleNativePushToken(String _) {
    final live = _liveService;
    if (live == null || !_controller.isLive) return;
    final scope = _controller.activeSpace?.id ?? '';
    if (scope.length == 64 && live.installationId.isNotEmpty) {
      unawaited(live.pushAndShare.syncNativePushToken(installationId: live.installationId, notificationScope: scope));
    }
  }

  bool _isCurrentViewportTablet() {
    final ctx = _navigatorKey.currentContext;
    if (ctx != null) {
      final size = MediaQuery.maybeSizeOf(ctx);
      if (size != null) return size.width >= BotSeatLayoutMetrics.kMediumBreakpoint;
    }
    final view = WidgetsBinding.instance.platformDispatcher.views.firstOrNull;
    if (view == null || view.devicePixelRatio <= 0) return false;
    return (view.physicalSize.width / view.devicePixelRatio) >= BotSeatLayoutMetrics.kMediumBreakpoint;
  }

  bool _shouldRouteDeepLinkIntoTabletShell(DeepLinkResolution resolution) {
    if (resolution.routeName == AppRoutes.login) return false;
    if (resolution.oauthCode != null || resolution.oauthState != null) return false;
    final match = AppRoutes.match(resolution.routeName);
    if (match == null) return false;
    if (match.query.containsKey('outcome') || match.query.containsKey('decision')) return false;
    return TabletShellController.isShellHostedRoute(resolution.routeName);
  }

  Future<void> _boot() async {
    final live = _liveService!;
    final restored = widget.bootInitializerForTest != null
        ? await widget.bootInitializerForTest!(live)
        : await live.initializeAndRestore();
    final rawLink = widget.initialDeepLink ?? await live.pushAndShare.consumePendingDeepLink();
    var resolution = rawLink != null ? DeepLinkRouter.parse(rawLink) : null;
    // Preserve any deep link (including enterprise/join, /share, oauth/callback) that
    // arrived via `onDeepLink` while `_boot()` was awaiting `initializeAndRestore()`.
    resolution ??= _pendingInitialResolution;
    if (resolution == null && restored) {
      final pendingShare = await live.pushAndShare.fetchPendingSharePayload();
      if (pendingShare != null && live.pushAndShare.shouldAutoOpenPendingShare(pendingShare)) {
        resolution = const DeepLinkResolution(routeName: AppRoutes.share);
      }
    }
    if (!mounted) return;
    _pendingInitialResolution = resolution;
    final String route;
    if (resolution != null && (restored || resolution.routeName == AppRoutes.login)) {
      if (_isCurrentViewportTablet() && _shouldRouteDeepLinkIntoTabletShell(resolution)) {
        _tabletShellController.syncFromRouteName(resolution.routeName);
        route = AppRoutes.directory;
      } else {
        route = resolution.routeName;
      }
    } else {
      route = widget.initialRoute ?? (restored ? AppRoutes.directory : AppRoutes.login);
    }
    setState(() {
      _resolvedInitialRoute = route;
      _bootReady = true;
    });
  }

  void _handleWarmDeepLink(String rawUrl) {
    final resolution = DeepLinkRouter.parse(rawUrl);
    if (resolution == null || !mounted) return;
    if (resolution.routeName == AppRoutes.share) {
      (_liveService ?? LiveBackendService.maybeOf(_controller))?.pushAndShare.clearDismissedShare();
    }
    // Cold-start race guard: if `_boot()` has not finished or the Navigator is not mounted
    // yet (e.g. iOS SceneDelegate willConnectTo dispatching onDeepLink once the implicit
    // engine attaches), stash the link (including enterprise/join) for `_boot()` to route.
    if (!_bootReady || _navigatorKey.currentState == null) {
      _pendingInitialResolution = resolution;
      return;
    }
    if (resolution.routeName != AppRoutes.login && _controller.user == null) {
      _pendingInitialResolution = resolution;
      return;
    }
    // Never stack a duplicate /directory root route on warm deep links (e.g. enterprise/open).
    if (resolution.routeName == AppRoutes.directory) {
      final nav = _navigatorKey.currentState;
      if (nav == null) return;
      if (_routeObserver.currentRouteName == AppRoutes.directory && !nav.canPop()) {
        return;
      }
      nav.pushNamedAndRemoveUntil(AppRoutes.directory, (_) => false, arguments: resolution);
      return;
    }
    // Never push a duplicate ShareTargetScreen when /share is already on top of the stack.
    if (resolution.routeName == AppRoutes.share && _routeObserver.currentRouteName == AppRoutes.share) {
      return;
    }
    // Replace existing /login route when a fresh enterprise invite deep link arrives.
    if (resolution.routeName == AppRoutes.login && _routeObserver.currentRouteName == AppRoutes.login) {
      _navigatorKey.currentState?.pushReplacementNamed(resolution.routeName, arguments: resolution);
      return;
    }
    // On tablet viewports, route shell-hosted deep links directly into TabletWorkspaceShell
    // and pop any transient overlay back to root so duplicate fullscreen routes never stack.
    if (_isCurrentViewportTablet() && _shouldRouteDeepLinkIntoTabletShell(resolution)) {
      _tabletShellController.syncFromRouteName(resolution.routeName);
      _navigatorKey.currentState?.popUntil((r) => r.isFirst);
      return;
    }
    _navigatorKey.currentState?.pushNamed(resolution.routeName, arguments: resolution);
  }

  Future<void> _notifyEgressSafe(bool isForeground) async {
    try {
      await ffi.egressNotifyLifecycle(isForeground: isForeground);
    } catch (_) {}
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.inactive ||
        state == AppLifecycleState.paused ||
        state == AppLifecycleState.hidden ||
        state == AppLifecycleState.detached) {
      // Persist any pending debounced composer drafts before suspension or exit.
      unawaited(ChatDraftStore.instance.flush());
    }
    if (state == AppLifecycleState.resumed) unawaited(_controller.appUpdates.checkIfDue());
    final live = _liveService ?? LiveBackendService.maybeOf(_controller);
    if (live == null || !_controller.isLive) return;
    final isForeground = state == AppLifecycleState.resumed;
    if (isForeground) {
      unawaited(live.refreshPreferences());
      unawaited(live.refreshOutcomes());
      unawaited(live.refreshSchedule());
      unawaited(_notifyEgressSafe(true));
      if (live.nativeCalendarSync.enabled) {
        unawaited(live.nativeCalendarSync.syncNow(silent: true));
      } else {
        unawaited(live.nativeCalendarSync.loadForActiveSpace(syncIfDue: true));
      }
      final clientId = live.installationId;
      if (clientId.isNotEmpty) {
        unawaited(live.pushAndShare.updatePresence(clientId: clientId, active: true));
        // Re-evaluate the push route/channel; the settings section tells the user about changes.
        _handleNativePushToken('');
      }
      // Check for any Share Extension handoff or deep link staged while backgrounded.
      unawaited(_checkResumedDeepLinkOrShare(live));
    } else if (state == AppLifecycleState.inactive ||
        state == AppLifecycleState.paused ||
        state == AppLifecycleState.hidden ||
        state == AppLifecycleState.detached) {
      // Global foreground fencing: immediately drop mobile egress lease even if
      // NetworkSettingsScreen is not mounted.
      unawaited(_notifyEgressSafe(false));
      final clientId = live.installationId;
      if (clientId.isNotEmpty) {
        unawaited(live.pushAndShare.updatePresence(clientId: clientId, active: false));
      }
    }
  }

  Future<void> _checkResumedDeepLinkOrShare(LiveBackendService live) async {
    final link = await live.pushAndShare.consumePendingDeepLink();
    if (link != null) {
      _handleWarmDeepLink(link);
      return;
    }
    if (_controller.user != null && _routeObserver.currentRouteName != AppRoutes.share) {
      final share = await live.pushAndShare.fetchPendingSharePayload();
      if (share != null &&
          live.pushAndShare.shouldAutoOpenPendingShare(share) &&
          mounted &&
          _routeObserver.currentRouteName != AppRoutes.share) {
        _navigatorKey.currentState?.pushNamed(AppRoutes.share);
      }
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    final activeLive = _liveService ?? LiveBackendService.maybeOf(_controller);
    activeLive?.pushAndShare.setOnDeepLinkHandler(null);
    activeLive?.pushAndShare.setOnPushTokenHandler(null);
    _liveService?.dispose();
    _tabletShellController.dispose();
    if (_ownsController) {
      _controller.dispose();
    }
    super.dispose();
  }

  Route<dynamic> _onGenerateRoute(RouteSettings settings) {
    if (settings.arguments == null &&
        _pendingInitialResolution != null &&
        settings.name == _pendingInitialResolution!.routeName) {
      final args = _pendingInitialResolution;
      _pendingInitialResolution = null;
      return AppRouter.onGenerateRoute(RouteSettings(name: settings.name, arguments: args));
    }
    return AppRouter.onGenerateRoute(settings);
  }

  /// Builds the initial route stack explicitly instead of relying on
  /// [Navigator.defaultGenerateInitialRoutes], which splits `'/directory'` into
  /// `['/', '/directory']` and stacks two `DirectoryScreen` routes (forcing
  /// Android users to press Back twice to exit the app).
  List<Route<dynamic>> _onGenerateInitialRoutes(String initialRoute) {
    final normalized = initialRoute.trim();
    if (normalized.isEmpty || normalized == Navigator.defaultRouteName) {
      return <Route<dynamic>>[_onGenerateRoute(const RouteSettings(name: AppRoutes.directory))];
    }
    final match = AppRoutes.match(normalized);
    if (match == null) {
      return <Route<dynamic>>[_onGenerateRoute(const RouteSettings(name: AppRoutes.directory))];
    }
    if (match.pattern == AppRoutes.directory || match.pattern == AppRoutes.login) {
      return <Route<dynamic>>[_onGenerateRoute(RouteSettings(name: normalized))];
    }
    return <Route<dynamic>>[
      _onGenerateRoute(const RouteSettings(name: AppRoutes.directory)),
      _onGenerateRoute(RouteSettings(name: normalized)),
    ];
  }

  @override
  Widget build(BuildContext context) {
    if (!_bootReady) {
      return AppScope(
        controller: _controller,
        child: Directionality(
          textDirection: TextDirection.ltr,
          child: AppDesignHost(controller: _controller, child: const BotSeatLaunchSplash()),
        ),
      );
    }

    return AppScope(
      controller: _controller,
      child: TabletShellScope(
        controller: _tabletShellController,
        child: WidgetsApp(
        navigatorKey: _navigatorKey,
        navigatorObservers: <NavigatorObserver>[_routeObserver],
        title: 'BotSeat',
        debugShowCheckedModeBanner: false,
        color: const Color(0xFF1C1C1C),
        initialRoute: _resolvedInitialRoute,
        onGenerateInitialRoutes: _onGenerateInitialRoutes,
        onGenerateRoute: _onGenerateRoute,
        builder: (context, child) => AppDesignHost(
          controller: _controller,
          child: AnimatedBuilder(
            animation: _controller,
            builder: (ctx, _) => Stack(
              fit: StackFit.expand,
              children: <Widget>[
                child ?? const SizedBox.shrink(),
                EnterpriseWatermarkOverlay(
                  active: _controller.isEnterprise,
                  policy: _controller.enterpriseWatermarkPolicy,
                  displayName: _controller.user?.displayName ?? '',
                  email: _controller.user?.email ?? '',
                  memberId: _controller.user?.id ?? '',
                  enterpriseName: _controller.enterpriseName ?? '',
                  clientType: 'mobile',
                  isDark: MediaQuery.platformBrightnessOf(ctx) == Brightness.dark,
                ),
              ],
            ),
          ),
        ),
      ),
      ),
    );
  }
}
