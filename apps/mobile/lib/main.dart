import 'dart:async';

import 'package:flutter/widgets.dart';

import 'design_system/design_system.dart';
import 'live/live_backend_service.dart';
import 'router/app_router.dart';
import 'router/app_routes.dart';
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
/// On real devices (`enableBackgroundCoreBoot == true`), a fresh install boots
/// cleanly into `/login` with zero demo seed data; an existing signed-in space
/// restores directly into `/directory` hydrated from the real server.
class BotSeatMobileApp extends StatefulWidget {
  const BotSeatMobileApp({
    super.key,
    this.controller,
    this.initialRoute,
    this.enableBackgroundCoreBoot = true,
  });

  final AppController? controller;
  final String? initialRoute;
  final bool enableBackgroundCoreBoot;

  @override
  State<BotSeatMobileApp> createState() => _BotSeatMobileAppState();
}

class _BotSeatMobileAppState extends State<BotSeatMobileApp> {
  late final AppController _controller = widget.controller ??
      (widget.enableBackgroundCoreBoot
          ? AppController(
              seed: AppSeed.empty(),
              signedIn: false,
              connectionMode: ConnectionMode.liveBackend,
            )
          : AppController());
  late final bool _ownsController = widget.controller == null;
  LiveBackendService? _liveService;
  bool _bootReady = false;
  String _resolvedInitialRoute = AppRoutes.directory;

  @override
  void initState() {
    super.initState();
    if (!widget.enableBackgroundCoreBoot) {
      _resolvedInitialRoute = widget.initialRoute ?? AppRoutes.directory;
      _bootReady = true;
      return;
    }
    final live = LiveBackendService(controller: _controller);
    _liveService = live;
    LiveBackendService.attach(_controller, live);
    unawaited(_boot());
  }

  Future<void> _boot() async {
    final restored = await _liveService!.initializeAndRestore();
    if (!mounted) return;
    setState(() {
      _resolvedInitialRoute = widget.initialRoute ?? (restored ? AppRoutes.directory : AppRoutes.login);
      _bootReady = true;
    });
  }

  @override
  void dispose() {
    _liveService?.dispose();
    if (_ownsController) {
      _controller.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (!_bootReady) {
      return AppScope(
        controller: _controller,
        child: Directionality(
          textDirection: TextDirection.ltr,
          child: AppDesignHost(
            controller: _controller,
            child: const Center(
              child: BotAvatar(
                spec: BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.round),
                size: 56,
                active: true,
              ),
            ),
          ),
        ),
      );
    }

    return AppScope(
      controller: _controller,
      child: WidgetsApp(
        title: 'BotSeat',
        debugShowCheckedModeBanner: false,
        color: const Color(0xFF1C1C1C),
        initialRoute: _resolvedInitialRoute,
        onGenerateRoute: AppRouter.onGenerateRoute,
        builder: (context, child) => AppDesignHost(
          controller: _controller,
          child: child ?? const SizedBox.shrink(),
        ),
      ),
    );
  }
}
