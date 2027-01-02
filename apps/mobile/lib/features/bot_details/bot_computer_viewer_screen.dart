import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/bridge/error.dart' as ffi_err;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/computer/vnc_gesture_engine.dart';
import 'package:botseat_mobile/features/computer/vnc_overlay_controls.dart';
import 'package:botseat_mobile/features/computer/vnc_session_controller.dart';
import 'package:botseat_mobile/features/computer/vnc_viewport_controller.dart';
import 'package:botseat_mobile/features/computer/x11_keysyms.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

const Duration kScreenFramePollInterval = Duration(milliseconds: 1600);

/// Pure cloud computer screen preview window matching `06-bot-details.html` (`.pc.card > .screen`).
///
/// Renders ONLY the preview window with zero title, zero status text, zero buttons,
/// and zero caption.
/// - In live mode (`controller.isLive == true`): polls real frames via
///   `GET /api/v0/bots/{id}/screen/frame` serially (no overlapping requests), renders
///   them with `Image.memory(..., gaplessPlayback: true)`, and shows only the plain
///   dark gradient backdrop when no frame is available (unassigned / offline / 503) —
///   never a fake desktop placeholder. Polling stops immediately when `active == false`,
///   when the route is covered, when the app enters background, or on `dispose`.
/// - In preview/demo mode (`controller.isLive == false`): renders the mockup desktop
///   placeholder canvas.
class BotCloudComputerPreview extends StatefulWidget {
  const BotCloudComputerPreview({
    super.key,
    required this.botId,
    required this.onTap,
    this.active = true,
    this.height = 200,
    this.borderRadius = BotSeatMetrics.cardRadius,
    this.pollInterval = kScreenFramePollInterval,
  });

  final String botId;
  final VoidCallback? onTap;

  /// Set to `false` when the preview is not visible (e.g. Library tab active).
  final bool active;
  final double height;
  final double borderRadius;
  final Duration pollInterval;

  @override
  State<BotCloudComputerPreview> createState() => _BotCloudComputerPreviewState();
}

class _BotCloudComputerPreviewState extends State<BotCloudComputerPreview> with WidgetsBindingObserver {
  Uint8List? _frameBytes;
  bool _appForeground = true;
  bool _inFlight = false;
  bool _pollingActive = false;
  int _generation = 0;
  Timer? _nextTimer;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _syncPolling();
  }

  @override
  void didUpdateWidget(BotCloudComputerPreview oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.botId != widget.botId) {
      _stopPolling();
      _frameBytes = null;
    }
    _syncPolling();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final fg = state == AppLifecycleState.resumed;
    if (fg != _appForeground) {
      _appForeground = fg;
      _syncPolling();
    }
  }

  bool _shouldPoll() {
    if (!mounted || !widget.active || !_appForeground) return false;
    final route = ModalRoute.of(context);
    if (route != null && !route.isCurrent) return false;
    if (!TickerMode.valuesOf(context).enabled) return false;
    final controller = AppScope.read(context);
    return controller.isLive && LiveBackendService.maybeOf(controller) != null;
  }

  void _syncPolling() {
    final want = _shouldPoll();
    if (want && !_pollingActive) {
      _pollingActive = true;
      final gen = ++_generation;
      unawaited(_fetchOneFrame(gen));
    } else if (!want && _pollingActive) {
      _stopPolling();
    }
  }

  void _stopPolling() {
    _pollingActive = false;
    _generation++;
    _nextTimer?.cancel();
    _nextTimer = null;
  }

  Future<void> _fetchOneFrame(int gen) async {
    if (!_pollingActive || gen != _generation || _inFlight || !mounted) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      _stopPolling();
      return;
    }
    _inFlight = true;
    try {
      final bytes = await live.fetchBotScreenFrame(widget.botId);
      if (!mounted || gen != _generation) return;
      if (bytes != null && bytes.isNotEmpty) {
        setState(() => _frameBytes = bytes);
      } else if (_frameBytes != null) {
        setState(() => _frameBytes = null);
      }
    } catch (_) {
      if (mounted && gen == _generation && _frameBytes != null) {
        setState(() => _frameBytes = null);
      }
    } finally {
      _inFlight = false;
      // Reschedule against the *current* generation: a stop/start cycle while this request was in
      // flight makes the new generation bail out on `_inFlight`, so the stale request must hand
      // polling over instead of leaving it without a timer.
      if (mounted && _pollingActive) {
        final next = _generation;
        _nextTimer?.cancel();
        _nextTimer = Timer(widget.pollInterval, () {
          if (mounted && _pollingActive && next == _generation) {
            unawaited(_fetchOneFrame(next));
          }
        });
      }
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _stopPolling();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final isLive = controller.isLive;
    final bytes = _frameBytes;

    Widget content;
    if (isLive) {
      if (bytes != null && bytes.isNotEmpty) {
        content = Image.memory(
          bytes,
          key: const ValueKey<String>('computer-preview-live-frame'),
          fit: BoxFit.cover,
          gaplessPlayback: true,
          errorBuilder: (_, __, ___) => const SizedBox.expand(),
        );
      } else {
        // Live mode with no frame available: plain dark gradient surface only (no fake desktop, no text).
        content = const SizedBox.expand(
          key: ValueKey<String>('computer-preview-live-empty'),
        );
      }
    } else {
      content = const CustomPaint(
        key: ValueKey<String>('computer-preview-demo-placeholder'),
        painter: _DesktopPreviewPlaceholderPainter(),
        child: SizedBox.expand(),
      );
    }

    final screen = Container(
      height: widget.height,
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(widget.borderRadius),
        gradient: const LinearGradient(
          begin: Alignment(-0.8, -0.9),
          end: Alignment(0.8, 0.9),
          colors: <Color>[Color(0xFF2A3A5C), Color(0xFF131A2C)],
          stops: <double>[0.0, 0.7],
        ),
        boxShadow: <BoxShadow>[
          BoxShadow(color: p.hairline, spreadRadius: 0.5),
          if (!p.isDark) ...const <BoxShadow>[
            BoxShadow(color: Color(0x06000000), blurRadius: 2, offset: Offset(0, 1)),
            BoxShadow(color: Color(0x09000000), blurRadius: 14, offset: Offset(0, 5)),
          ],
        ],
      ),
      child: content,
    );
    if (widget.onTap == null) return screen;
    return Semantics(
      button: true,
      label: s.tr('放大查看云电脑', 'Open cloud computer viewer'),
      child: GlassPressable(
        key: const ValueKey<String>('bot-details-computer-preview'),
        onPressed: widget.onTap,
        pressedScale: 0.985,
        minSize: Size.zero,
        builder: (_, __) => screen,
      ),
    );
  }
}

/// Paints the minimalist simulated desktop window, table rows, cursor, and dock
/// matching `06-bot-details.html` `.pc .screen` (used ONLY in non-live preview/demo mode).
class _DesktopPreviewPlaceholderPainter extends CustomPainter {
  const _DesktopPreviewPlaceholderPainter();

  @override
  void paint(Canvas canvas, Size size) {
    final w = size.width;
    final h = size.height;
    final scale = (h / 200.0).clamp(0.75, 2.2);

    final winLeft = 22.0 * scale;
    final winTop = 22.0 * scale;
    final winRight = w - 34.0 * scale;
    final winBottom = h - 28.0 * scale;
    if (winRight > winLeft + 40 && winBottom > winTop + 40) {
      final winRect = Rect.fromLTRB(winLeft, winTop, winRight, winBottom);
      final winRRect = RRect.fromRectAndRadius(winRect, Radius.circular(7 * scale));

      canvas.drawRRect(
        winRRect.shift(Offset(0, 8 * scale)),
        Paint()
          ..color = const Color(0x66000000)
          ..maskFilter = MaskFilter.blur(BlurStyle.normal, 12 * scale),
      );
      canvas.drawRRect(winRRect, Paint()..color = const Color(0xFFF6F7F9));

      canvas.save();
      canvas.clipRRect(winRRect);

      final tbH = 15.0 * scale;
      canvas.drawRect(
        Rect.fromLTWH(winRect.left, winRect.top, winRect.width, tbH),
        Paint()..color = const Color(0xFFE3E5EA),
      );
      final dotY = winRect.top + tbH / 2;
      final dotR = 2.5 * scale;
      canvas.drawCircle(Offset(winRect.left + 8.5 * scale, dotY), dotR, Paint()..color = const Color(0xFFFF5F57));
      canvas.drawCircle(Offset(winRect.left + 16.5 * scale, dotY), dotR, Paint()..color = const Color(0xFFFEBC2E));
      canvas.drawCircle(Offset(winRect.left + 24.5 * scale, dotY), dotR, Paint()..color = const Color(0xFF28C840));
      final addrRect = Rect.fromLTWH(
        winRect.left + 35 * scale,
        winRect.top + 3.5 * scale,
        (winRect.width - 43 * scale).clamp(0, winRect.width),
        8 * scale,
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(addrRect, Radius.circular(4 * scale)),
        Paint()..color = const Color(0xFFFFFFFF),
      );

      final bodyLeft = winRect.left + 11 * scale;
      final bodyW = winRect.width - 22 * scale;
      var y = winRect.top + tbH + 9 * scale;
      canvas.drawRRect(
        RRect.fromRectAndRadius(Rect.fromLTWH(bodyLeft, y, bodyW * 0.46, 7 * scale), Radius.circular(3 * scale)),
        Paint()..color = const Color(0xFF222222),
      );
      y += 12 * scale;
      canvas.drawRRect(
        RRect.fromRectAndRadius(Rect.fromLTWH(bodyLeft, y, bodyW * 0.92, 4 * scale), Radius.circular(2 * scale)),
        Paint()..color = const Color(0xFFD8DBE2),
      );
      y += 9 * scale;
      canvas.drawRRect(
        RRect.fromRectAndRadius(Rect.fromLTWH(bodyLeft, y, bodyW * 0.78, 4 * scale), Radius.circular(2 * scale)),
        Paint()..color = const Color(0xFFD8DBE2),
      );
      y += 12 * scale;

      const colWeights = <double>[1.3, 1.0, 1.0];
      const totalWeight = 3.3;
      final gap = 2.0 * scale;
      final rowH = 12.0 * scale;
      final usableW = bodyW - gap * 2;
      for (var r = 0; r < 3; r++) {
        var x = bodyLeft;
        final cellColor = r == 0 ? const Color(0xFFCFD6E6) : const Color(0xFFE9ECF2);
        for (var c = 0; c < 3; c++) {
          final cw = usableW * (colWeights[c] / totalWeight);
          canvas.drawRRect(
            RRect.fromRectAndRadius(Rect.fromLTWH(x, y, cw, rowH), Radius.circular(2 * scale)),
            Paint()..color = cellColor,
          );
          x += cw + gap;
        }
        y += rowH + gap;
      }

      canvas.restore();
    }

    canvas.save();
    canvas.translate(w - 70 * scale, h - 54 * scale);
    canvas.rotate(-0.35);
    final cursor = Path()
      ..moveTo(0, 0)
      ..lineTo(0, 13 * scale)
      ..lineTo(7 * scale, 9 * scale)
      ..close();
    canvas.drawPath(
      cursor.shift(Offset(0, 1.5 * scale)),
      Paint()
        ..color = const Color(0x80000000)
        ..maskFilter = MaskFilter.blur(BlurStyle.normal, 2 * scale),
    );
    canvas.drawPath(cursor, Paint()..color = const Color(0xFFFFFFFF));
    canvas.restore();

    final dockW = 59.0 * scale;
    final dockH = 13.0 * scale;
    final dockRect = Rect.fromCenter(center: Offset(w / 2, h - 11.5 * scale), width: dockW, height: dockH);
    canvas.drawRRect(
      RRect.fromRectAndRadius(dockRect, Radius.circular(8 * scale)),
      Paint()..color = const Color(0x29FFFFFF),
    );
    final iconSize = 7.0 * scale;
    final iconGap = 5.0 * scale;
    var ix = dockRect.left + 8 * scale;
    final iy = dockRect.center.dy - iconSize / 2;
    for (var i = 0; i < 4; i++) {
      canvas.drawRRect(
        RRect.fromRectAndRadius(Rect.fromLTWH(ix, iy, iconSize, iconSize), Radius.circular(2 * scale)),
        Paint()..color = const Color(0x99FFFFFF),
      );
      ix += iconSize + iconGap;
    }
  }

  @override
  bool shouldRepaint(_DesktopPreviewPlaceholderPainter oldDelegate) => false;
}

/// `/bot/:id/computer` — Enlarged Cloud Computer viewer with native Rust RFB 3.8
/// real-time streaming (automatic PNG polling fallback), viewport pinch-to-zoom /
/// lock / Pan-and-Scan, RustDesk/Vento-style trackpad & direct-touch dual mode,
/// ToDesk-style draggable virtual mouse button overlay, edge-docked floating capsule,
/// sticky modifier shortcut bar, and full-screen landscape toggle (`Spec 014.3`).
class BotComputerViewerScreen extends StatefulWidget {
  const BotComputerViewerScreen({
    super.key,
    required this.botId,
    this.pollInterval = kScreenFramePollInterval,
    this.transportFactory,
  });

  final String botId;
  final Duration pollInterval;

  /// Optional test hook to inject a custom [VncTransportAdapter].
  final VncTransportAdapter Function(LiveBackendService live)? transportFactory;

  @override
  State<BotComputerViewerScreen> createState() => _BotComputerViewerScreenState();
}

class _BotComputerViewerScreenState extends State<BotComputerViewerScreen>
    with WidgetsBindingObserver {
  final String _controlId = 'mobile-${DateTime.now().microsecondsSinceEpoch}';
  final TextEditingController _inputCtrl = TextEditingController();
  final FocusNode _inputFocus = FocusNode();

  late final VncViewportController _viewport;
  late final VncGestureEngine _gestureEngine;
  late final StickyModifiersController _modifiers;
  VncSessionController? _vncSession;

  bool _controlling = false;
  int? _generation;
  bool _pending = false;
  bool _clipBusy = false;
  bool _fullscreen = false;
  bool _fullscreenKeyboardVisible = false;
  String? _notice;
  String? _error;

  bool _appForeground = true;
  bool _started = false;
  int _lastPointerMask = 0;
  LiveBackendService? _liveService;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _viewport = VncViewportController();
    _gestureEngine = VncGestureEngine(
      viewport: _viewport,
      onEmitPointer: _handleEmitPointer,
      onHaptic: _handleGestureHaptic,
    );
    _modifiers = StickyModifiersController(onEmitKey: _handleEmitKey);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final controller = AppScope.of(context);
    _liveService = LiveBackendService.maybeOf(controller);
    if (!_started) {
      _started = true;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        _ensureSessionStarted();
      });
    } else {
      _enforceLiveEnterprisePolicy(controller);
      if (_vncSession == null &&
          controller.isLive &&
          _liveService != null &&
          !_isViewBlockedByPolicy(controller)) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          _ensureSessionStarted();
        });
      }
    }
  }

  void _enforceLiveEnterprisePolicy(AppController controller) {
    if (_isViewBlockedByPolicy(controller)) {
      if (_controlling) {
        _releaseAllLocalInputs(emit: false);
        _gestureEngine.setControlling(false);
        final live = _liveService;
        final prevGen = _generation;
        if (controller.isLive && live != null) {
          unawaited(
            live
                .setScreenTakeover(
                  widget.botId,
                  active: false,
                  controlId: _controlId,
                  generation: prevGen,
                )
                .catchError((_) => null),
          );
        }
        _controlling = false;
        _generation = null;
        _fullscreenKeyboardVisible = false;
      }
      if (_fullscreen) {
        _fullscreen = false;
        _restoreSystemOrientation();
      }
      if (_vncSession != null) {
        _vncSession!.removeListener(_onSessionChanged);
        _vncSession!.dispose();
        _vncSession = null;
      }
      return;
    }

    if (_isControlBlockedByPolicy(controller) && _controlling) {
      _releaseAllLocalInputs(emit: true);
      _gestureEngine.setControlling(false);
      final live = _liveService;
      final prevGen = _generation;
      if (controller.isLive && live != null) {
        unawaited(
          live
              .setScreenTakeover(
                widget.botId,
                active: false,
                controlId: _controlId,
                generation: prevGen,
              )
              .catchError((_) => null),
        );
      }
      _controlling = false;
      _generation = null;
      _fullscreenKeyboardVisible = false;
      unawaited(_vncSession?.reconfigureControl(controlId: null, generation: null));
    }
  }

  bool _isViewBlockedByPolicy(AppController controller) {
    final policy = controller.enterpriseEffectivePolicy;
    return policy != null && (!policy.allowComputerView || !policy.allowComputerVnc);
  }

  bool _isControlBlockedByPolicy(AppController controller) {
    if (controller.enterpriseFailClosed) return true;
    final policy = controller.enterpriseEffectivePolicy;
    return policy != null && (!policy.allowComputerControl || !policy.allowComputerTakeover);
  }

  void _ensureSessionStarted() {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null || _isViewBlockedByPolicy(controller)) {
      return;
    }
    if (_vncSession != null) return;
    final adapter = widget.transportFactory?.call(live) ?? LiveVncTransportAdapter(live: live);
    final session = VncSessionController(
      botId: widget.botId,
      transport: adapter,
      fallbackPollInterval: widget.pollInterval,
      onDesktopResized: (w, h) {
        _viewport.updateRemoteSize(w, h);
        _gestureEngine.clampCursorToRemoteBounds();
      },
      onServerClipboard: (text) {
        if (!mounted || !_controlling) return;
        unawaited(Clipboard.setData(ClipboardData(text: text)));
      },
      onControlError: _handleActionError,
    )..addListener(_onSessionChanged);
    _vncSession = session;
    unawaited(session.start());
  }

  void _onSessionChanged() {
    if (!mounted) return;
    final session = _vncSession;
    if (session != null) {
      _viewport.updateRemoteSize(session.remoteWidth, session.remoteHeight);
    }
    setState(() {});
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // Transient `inactive` states (MIUI screenshot overlay, notification shade, volume panel,
    // soft keyboard transitions) should release stuck buttons without tearing down the VNC socket.
    if (state == AppLifecycleState.inactive) {
      _releaseAllLocalInputs(emit: _controlling);
      return;
    }
    final isBackground = state == AppLifecycleState.paused ||
        state == AppLifecycleState.hidden ||
        state == AppLifecycleState.detached;
    final fg = !isBackground;
    if (fg != _appForeground) {
      _appForeground = fg;
      if (fg) {
        if (_vncSession == null) {
          _ensureSessionStarted();
        } else {
          unawaited(_vncSession?.resume());
        }
      } else {
        _releaseAllLocalInputs(emit: _controlling);
        _vncSession?.pause();
      }
    }
  }

  void _restoreSystemOrientation() {
    unawaited(SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge));
    unawaited(SystemChrome.setPreferredOrientations(const <DeviceOrientation>[]));
  }

  Future<void> _setFullscreen(bool enable) async {
    if (_fullscreen == enable) return;
    setState(() {
      _fullscreen = enable;
      if (!enable) _fullscreenKeyboardVisible = false;
    });
    if (enable) {
      await SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
      if (!mounted || !_fullscreen) return;
      final shortestSide = MediaQuery.sizeOf(context).shortestSide;
      if (shortestSide < 600) {
        await SystemChrome.setPreferredOrientations(const <DeviceOrientation>[
          DeviceOrientation.landscapeLeft,
          DeviceOrientation.landscapeRight,
        ]);
      }
    } else {
      _restoreSystemOrientation();
    }
    playHaptic(HapticEffect.selection);
  }

  void _releaseAllLocalInputs({required bool emit}) {
    _gestureEngine.releaseAllButtons(emitIfActive: emit);
    _modifiers.releaseAll(emit: emit);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _releaseAllLocalInputs(emit: _controlling);
    if (_fullscreen) {
      _restoreSystemOrientation();
    }
    _vncSession?.removeListener(_onSessionChanged);
    _vncSession?.dispose();
    _gestureEngine.dispose();
    _viewport.dispose();
    _modifiers.dispose();
    _inputCtrl.dispose();
    _inputFocus.dispose();
    final live = _liveService;
    if (_controlling && live != null) {
      unawaited(
        live
            .setScreenTakeover(
              widget.botId,
              active: false,
              controlId: _controlId,
              generation: _generation,
            )
            .catchError((_) => null),
      );
    }
    super.dispose();
  }

  void _handleGestureHaptic(VncGestureHaptic kind) {
    switch (kind) {
      case VncGestureHaptic.lightTap:
        playHaptic(HapticEffect.lightTap);
      case VncGestureHaptic.mediumImpact:
        playHaptic(HapticEffect.mediumImpact);
      case VncGestureHaptic.selection:
        playHaptic(HapticEffect.selection);
    }
  }

  void _handleEmitPointer(int x, int y, int buttonMask) {
    if (!_controlling || _generation == null) return;
    _vncSession?.sendPointer(x, y, buttonMask);
    // Auto-release single-shot sticky modifiers (e.g. Ctrl+Click) once a mouse button releases.
    final releasedButton = (_lastPointerMask & 0x07) != 0 && (buttonMask & 0x07) == 0;
    _lastPointerMask = buttonMask;
    if (releasedButton && !_gestureEngine.isDragging) {
      _modifiers.releaseArmed();
    }
  }

  void _handleEmitKey(int keysym, bool down) {
    if (!_controlling || _generation == null) return;
    final session = _vncSession;
    if (session != null && session.isStreaming) {
      session.sendKey(keysym, down);
      return;
    }
    // Fallback HTTP `/screen/actions` key dispatch on key-down when RFB stream is not active.
    if (down) {
      final keyName = _keysymToActionKeyName(keysym);
      if (keyName != null) {
        unawaited(_sendFallbackKey(keyName));
      }
    }
  }

  String? _keysymToActionKeyName(int keysym) => switch (keysym) {
        X11Keysym.returnKey => 'Return',
        X11Keysym.escape => 'Escape',
        X11Keysym.tab => 'Tab',
        X11Keysym.backSpace => 'BackSpace',
        X11Keysym.deleteKey => 'Delete',
        X11Keysym.up => 'Up',
        X11Keysym.down => 'Down',
        X11Keysym.left => 'Left',
        X11Keysym.right => 'Right',
        X11Keysym.home => 'Home',
        X11Keysym.end => 'End',
        X11Keysym.pageUp => 'Page_Up',
        X11Keysym.pageDown => 'Page_Down',
        _ => null,
      };

  void _showNotice(String msg) {
    setState(() => _notice = msg);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted && _notice == msg) setState(() => _notice = null);
    });
  }

  void _handleActionError(Object err) {
    final isLeaseLost = err is ffi_err.MobileError &&
        (err.httpStatus == 409 || err.code.contains('stale') || err.code.contains('required'));
    final msg = FfiSignInDelegate.formatMobileError(err);
    if (!mounted) return;
    if (isLeaseLost || msg.contains('409') || msg.contains('stale')) {
      _releaseAllLocalInputs(emit: false);
      _gestureEngine.setControlling(false);
      setState(() {
        _controlling = false;
        _generation = null;
        _error = msg;
      });
      unawaited(_vncSession?.reconfigureControl(controlId: null, generation: null));
    } else {
      setState(() => _error = msg);
    }
  }

  Future<void> _toggleTakeover() async {
    if (_pending) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (_isControlBlockedByPolicy(controller)) return;
    setState(() {
      _pending = true;
      _error = null;
    });
    try {
      if (_controlling) {
        _releaseAllLocalInputs(emit: true);
        if (controller.isLive && live != null) {
          await live.setScreenTakeover(
            widget.botId,
            active: false,
            controlId: _controlId,
            generation: _generation,
          );
        }
        if (mounted) {
          _gestureEngine.setControlling(false);
          setState(() {
            _controlling = false;
            _generation = null;
            _fullscreenKeyboardVisible = false;
          });
          unawaited(_vncSession?.reconfigureControl(controlId: null, generation: null));
          playHaptic(HapticEffect.selection);
        }
      } else {
        int? nextGen = 1;
        if (controller.isLive && live != null) {
          nextGen = await live.setScreenTakeover(
            widget.botId,
            active: true,
            controlId: _controlId,
            force: true,
          );
        }
        if (mounted) {
          final gen = nextGen ?? 1;
          setState(() {
            _controlling = true;
            _generation = gen;
          });
          _gestureEngine.setControlling(true);
          unawaited(_vncSession?.reconfigureControl(controlId: _controlId, generation: gen));
          playHaptic(HapticEffect.success);
        }
      }
    } catch (err) {
      if (mounted) {
        setState(() => _error = FfiSignInDelegate.formatMobileError(err));
      }
    } finally {
      if (mounted) setState(() => _pending = false);
    }
  }

  Future<void> _sendTypedText() async {
    final text = _inputCtrl.text;
    if (!_controlling || _generation == null || text.isEmpty) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    _inputCtrl.clear();

    // Pure ASCII over live RFB stream uses low-latency RFB KeyEvent directly;
    // CJK/IME text or fallback polling uses `/screen/actions` `type` for 100% reliable delivery.
    final session = _vncSession;
    if (session != null && session.isStreaming && X11Keysym.isPureAsciiInput(text)) {
      _modifiers.sendAsciiText(text);
      return;
    }

    if (!controller.isLive || live == null) return;
    try {
      setState(() => _error = null);
      await live.sendBotScreenAction(
        widget.botId,
        action: 'type',
        controlId: _controlId,
        generation: _generation!,
        text: text,
      );
    } catch (err) {
      _handleActionError(err);
    }
  }

  Future<void> _sendFallbackKey(String key) async {
    if (!_controlling || _generation == null) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    try {
      setState(() => _error = null);
      await live.sendBotScreenAction(
        widget.botId,
        action: 'key',
        controlId: _controlId,
        generation: _generation!,
        key: key,
      );
    } catch (err) {
      _handleActionError(err);
    }
  }

  Future<void> _copyFromBox() async {
    if (!_controlling || _generation == null || _clipBusy) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    setState(() {
      _clipBusy = true;
      _error = null;
    });
    try {
      if (controller.isLive && live != null) {
        final text = await live.botScreenClipboard(
          widget.botId,
          operation: 'copy',
          controlId: _controlId,
          generation: _generation!,
        );
        if (text != null && text.isNotEmpty) {
          await Clipboard.setData(ClipboardData(text: text));
        }
      }
      if (mounted) _showNotice(s.tr('已复制云电脑剪贴板', 'Copied from cloud computer'));
    } catch (err) {
      _handleActionError(err);
    } finally {
      if (mounted) setState(() => _clipBusy = false);
    }
  }

  Future<void> _pasteToBox() async {
    if (!_controlling || _generation == null || _clipBusy) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    setState(() {
      _clipBusy = true;
      _error = null;
    });
    try {
      final data = await Clipboard.getData(Clipboard.kTextPlain);
      final text = data?.text ?? '';
      if (text.isEmpty) return;
      final session = _vncSession;
      if (session != null && session.isStreaming && X11Keysym.isPureAsciiInput(text)) {
        session.sendClipboard(text);
      }
      if (controller.isLive && live != null) {
        await live.botScreenClipboard(
          widget.botId,
          operation: 'paste',
          controlId: _controlId,
          generation: _generation!,
          text: text,
        );
      }
      if (mounted) _showNotice(s.tr('已粘贴到云电脑', 'Pasted to cloud computer'));
    } catch (err) {
      _handleActionError(err);
    } finally {
      if (mounted) setState(() => _clipBusy = false);
    }
  }

  Widget _buildDesktopFrameWidget(bool isLive) {
    if (!isLive) {
      return const CustomPaint(
        key: ValueKey<String>('computer-viewer-demo-placeholder'),
        painter: _DesktopPreviewPlaceholderPainter(),
        child: SizedBox.expand(),
      );
    }
    final session = _vncSession;
    final liveImage = session?.liveImage;
    if (liveImage != null) {
      return RawImage(
        key: const ValueKey<String>('computer-viewer-live-frame'),
        image: liveImage,
        fit: BoxFit.fill,
        filterQuality: FilterQuality.medium,
      );
    }
    final pngBytes = session?.fallbackPngBytes;
    if (pngBytes != null && pngBytes.isNotEmpty) {
      return Image.memory(
        pngBytes,
        key: const ValueKey<String>('computer-viewer-live-frame'),
        fit: BoxFit.fill,
        gaplessPlayback: true,
        errorBuilder: (_, __, ___) => const SizedBox.expand(),
      );
    }
    final s = S.of(context);
    final st = session?.state ?? VncSessionState.idle;
    final label = switch (st) {
      VncSessionState.unavailable => s.tr('云电脑画面暂不可用，请点右上角刷新重试', 'Cloud computer unavailable — tap refresh to retry'),
      VncSessionState.reconnecting => s.tr('正在重连云电脑实时画面…', 'Reconnecting live desktop…'),
      _ => s.tr('正在连接云电脑画面…', 'Connecting cloud desktop…'),
    };
    return SizedBox.expand(
      key: const ValueKey<String>('computer-viewer-live-empty'),
      child: Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 24),
          child: Text(
            label,
            textAlign: TextAlign.center,
            style: const TextStyle(
              fontSize: 12.5,
              fontWeight: FontWeight.w500,
              color: Color(0xB3FFFFFF),
            ),
          ),
        ),
      ),
    );
  }

  void _openVirtualKeyboard() {
    if (!_controlling) return;
    if (_fullscreen) {
      if (!_fullscreenKeyboardVisible) {
        setState(() => _fullscreenKeyboardVisible = true);
      }
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        _inputFocus.requestFocus();
        unawaited(SystemChannels.textInput.invokeMethod<void>('TextInput.show'));
      });
    } else {
      if (_inputFocus.hasFocus) {
        _inputFocus.unfocus();
        unawaited(SystemChannels.textInput.invokeMethod<void>('TextInput.hide'));
      } else {
        _inputFocus.requestFocus();
        unawaited(SystemChannels.textInput.invokeMethod<void>('TextInput.show'));
      }
    }
    playHaptic(HapticEffect.selection);
  }

  Widget _buildInteractiveCanvas({
    required bool isLive,
    required bool rounded,
    required bool showBorder,
    bool showFullscreenCornerButton = false,
  }) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    return LayoutBuilder(
      builder: (ctx, constraints) {
        final canvasSize = constraints.biggest;
        if (canvasSize.width > 0 && canvasSize.height > 0) {
          _viewport.syncViewportSizeSilently(canvasSize);
        }
        return ClipRRect(
          borderRadius: BorderRadius.circular(rounded ? BotSeatMetrics.cardRadius : 0),
          child: Container(
            key: const ValueKey<String>('computer-viewer-canvas'),
            decoration: BoxDecoration(
              gradient: const LinearGradient(
                begin: Alignment(-0.8, -0.9),
                end: Alignment(0.8, 0.9),
                colors: <Color>[Color(0xFF1C263B), Color(0xFF0E1420)],
                stops: <double>[0.0, 0.75],
              ),
              border: showBorder
                  ? (_controlling
                      ? Border.all(color: p.warn, width: 1.5)
                      : Border.all(color: p.hairline, width: 0.5))
                  : null,
              borderRadius: rounded ? BorderRadius.circular(BotSeatMetrics.cardRadius) : null,
            ),
            child: ListenableBuilder(
              listenable: Listenable.merge(<Listenable>[_viewport, _gestureEngine]),
              builder: (context, _) {
                final imgRect = _viewport.renderedRect;
                final cursorScreen = _viewport.remoteToScreen(_gestureEngine.cursor);
                return Stack(
                  clipBehavior: Clip.hardEdge,
                  children: <Widget>[
                    // Raw multi-touch surface covering the entire canvas.
                    // EagerGestureRecognizer claims pointer events so ShellPage's ListView never
                    // steals vertical trackpad drags, pinches, or two-finger scrolls.
                    Positioned.fill(
                      child: RawGestureDetector(
                        behavior: HitTestBehavior.opaque,
                        gestures: <Type, GestureRecognizerFactory>{
                          EagerGestureRecognizer:
                              GestureRecognizerFactoryWithHandlers<EagerGestureRecognizer>(
                            () => EagerGestureRecognizer(),
                            (_) {},
                          ),
                        },
                        child: Listener(
                          behavior: HitTestBehavior.opaque,
                          onPointerDown: _gestureEngine.handlePointerDown,
                          onPointerMove: _gestureEngine.handlePointerMove,
                          onPointerUp: _gestureEngine.handlePointerUp,
                          onPointerCancel: _gestureEngine.handlePointerCancel,
                          child: Stack(
                            children: <Widget>[
                              if (!imgRect.isEmpty)
                                Positioned.fromRect(
                                  rect: imgRect,
                                  child: _buildDesktopFrameWidget(isLive),
                                )
                              else
                                Positioned.fill(child: _buildDesktopFrameWidget(isLive)),
                            ],
                          ),
                        ),
                      ),
                    ),
                    // High-contrast virtual cursor while controlling
                    if (_controlling && !imgRect.isEmpty)
                      VncVirtualCursor(
                        screenPosition: cursorScreen,
                        isPressed:
                            _gestureEngine.isLeftPressed || _gestureEngine.isClickPulseVisual,
                        isDragLocked: _gestureEngine.isDragging,
                      ),
                    // Zoom badge when scaled > 1.0x
                    if (_viewport.isZoomed)
                      Positioned(
                        left: 10,
                        top: 10,
                        child: IgnorePointer(
                          child: Container(
                            key: const ValueKey<String>('vnc-zoom-badge'),
                            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                            decoration: BoxDecoration(
                              color: const Color(0xB30E1420),
                              borderRadius: BorderRadius.circular(10),
                              border: Border.all(
                                color: const Color(0x33FFFFFF),
                                width: 0.7,
                              ),
                            ),
                            child: Text(
                              '${_viewport.scale.toStringAsFixed(1)}x',
                              style: const TextStyle(
                                fontSize: 11,
                                fontWeight: FontWeight.w600,
                                color: Color(0xFFFFFFFF),
                              ),
                            ),
                          ),
                        ),
                      ),
                    // Bottom-right fullscreen landscape toggle button inside the canvas
                    if (showFullscreenCornerButton)
                      Positioned(
                        right: 10,
                        bottom: 10,
                        child: Listener(
                          behavior: HitTestBehavior.opaque,
                          onPointerDown: (_) {},
                          child: GestureDetector(
                            key: const ValueKey<String>('computer-viewer-fullscreen-btn'),
                            behavior: HitTestBehavior.opaque,
                            onTap: () => unawaited(_setFullscreen(true)),
                            child: Semantics(
                              button: true,
                              label: s.tr('全屏横屏', 'Fullscreen landscape'),
                              child: Container(
                                height: 34,
                                padding: const EdgeInsets.symmetric(horizontal: 10),
                                decoration: BoxDecoration(
                                  color: const Color(0xC9141C2B),
                                  borderRadius: BorderRadius.circular(17),
                                  border: Border.all(color: const Color(0x40FFFFFF), width: 0.8),
                                  boxShadow: const <BoxShadow>[
                                    BoxShadow(
                                      color: Color(0x40000000),
                                      blurRadius: 8,
                                      offset: Offset(0, 3),
                                    ),
                                  ],
                                ),
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: <Widget>[
                                    const Icon(
                                      BotSeatIcons.display,
                                      size: 15,
                                      color: Color(0xFFFFFFFF),
                                    ),
                                    const SizedBox(width: 4),
                                    Text(
                                      s.tr('全屏', 'Full'),
                                      style: const TextStyle(
                                        fontSize: 11.5,
                                        fontWeight: FontWeight.w600,
                                        color: Color(0xFFFFFFFF),
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                  ],
                );
              },
            ),
          ),
        );
      },
    );
  }

  Widget _buildFullscreenBody(AppController controller, bool isLive) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final media = MediaQuery.of(context);
    final safePad = media.padding;
    final bottomInset = media.viewInsets.bottom;
    final unavailable = isLive && (_vncSession?.state == VncSessionState.unavailable);
    final canTakeover =
        !_pending && !_isControlBlockedByPolicy(controller) && !(isLive && unavailable && !_controlling);

    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) {
          unawaited(_setFullscreen(false));
        }
      },
      child: ColoredBox(
        key: const ValueKey<String>('computer-viewer-fullscreen-root'),
        color: const Color(0xFF0A0F18),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final fullSize = constraints.biggest;
            return Stack(
              children: <Widget>[
                // Full-bleed interactive canvas
                Positioned.fill(
                  child: _buildInteractiveCanvas(
                    isLive: isLive,
                    rounded: false,
                    showBorder: false,
                  ),
                ),
                // Top-center subtle status / notice / error banner when relevant
                if (_notice != null ||
                    _error != null ||
                    _vncSession?.state == VncSessionState.reconnecting)
                  Positioned(
                    top: safePad.top + 8,
                    left: safePad.left + 64,
                    right: safePad.right + 64,
                    child: Center(
                      child: Container(
                        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
                        decoration: BoxDecoration(
                          color: _error != null
                              ? p.danger.withValues(alpha: 0.92)
                              : const Color(0xCC141C2B),
                          borderRadius: BorderRadius.circular(14),
                        ),
                        child: Text(
                          _error ??
                              _notice ??
                              s.tr('正在重连云电脑实时画面…', 'Reconnecting live desktop…'),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
                            color: Color(0xFFFFFFFF),
                          ),
                        ),
                      ),
                    ),
                  ),
                // Edge-snapping floating control capsule
                ListenableBuilder(
                  listenable: Listenable.merge(<Listenable>[_viewport, _gestureEngine]),
                  builder: (context, _) => VncFloatingControlCapsule(
                    boundsSize: fullSize,
                    safePadding: safePad,
                    controlling: _controlling,
                    canTakeover: canTakeover,
                    mode: _gestureEngine.mode,
                    keyboardBarVisible: _fullscreenKeyboardVisible,
                    zoomScale: _viewport.scale,
                    fullscreen: true,
                    onToggleTakeover: _toggleTakeover,
                    onToggleMode: _gestureEngine.toggleMode,
                    onToggleKeyboardBar: () {
                      final next = !_fullscreenKeyboardVisible;
                      if (!next) {
                        _modifiers.releaseAll(emit: _controlling);
                        _inputFocus.unfocus();
                        unawaited(SystemChannels.textInput.invokeMethod<void>('TextInput.hide'));
                        setState(() => _fullscreenKeyboardVisible = false);
                      } else {
                        _openVirtualKeyboard();
                      }
                    },
                    onResetZoom: _viewport.resetZoom,
                    onToggleFullscreen: () => unawaited(_setFullscreen(false)),
                  ),
                ),
                // Bottom compact shortcut & input bar above soft keyboard in fullscreen
                if (_controlling && _fullscreenKeyboardVisible)
                  Positioned(
                    left: safePad.left,
                    right: safePad.right,
                    bottom: math.max(safePad.bottom, bottomInset),
                    child: VncShortcutKeyBar(
                      modifiers: _modifiers,
                      textController: _inputCtrl,
                      focusNode: _inputFocus,
                      clipBusy: _clipBusy,
                      compact: true,
                      onSubmitText: _sendTypedText,
                      onCopyFromBox: _copyFromBox,
                      onPasteToBox: _pasteToBox,
                      onClose: () {
                        _modifiers.releaseAll(emit: _controlling);
                        _inputFocus.unfocus();
                        setState(() => _fullscreenKeyboardVisible = false);
                      },
                    ),
                  ),
              ],
            );
          },
        ),
      ),
    );
  }

  String _statusPillLabel(S s, AppController controller, bool isLive) {
    final vncState = _vncSession?.state ?? VncSessionState.idle;
    if (isLive && vncState == VncSessionState.unavailable) {
      return s.tr('云电脑不可用', 'Unavailable');
    }
    if (_controlling) {
      if (isLive && vncState == VncSessionState.reconnecting) {
        return s.tr('重连中 · 控制中', 'Reconnecting · Control');
      }
      return s.tr('你正在控制', 'You have control');
    }
    if (_isControlBlockedByPolicy(controller)) {
      return s.tr('只读（策略禁止接管）', 'Read-only (Policy)');
    }
    if (isLive && vncState == VncSessionState.streaming) {
      return s.tr('实时观看', 'Live view');
    }
    if (isLive && (vncState == VncSessionState.connecting || vncState == VncSessionState.reconnecting)) {
      return s.tr('连接实时流…', 'Connecting…');
    }
    return s.tr('只读观看', 'Watching');
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final bot = controller.botById(widget.botId);
    final botName = bot?.name.resolve(s.locale) ?? s.tr('机器人', 'Bot');
    final isLive = controller.isLive;

    if (_fullscreen) {
      return _buildFullscreenBody(controller, isLive);
    }

    final vncState = _vncSession?.state ?? VncSessionState.idle;
    final unavailable = isLive && vncState == VncSessionState.unavailable;
    final aspect = (_viewport.remoteWidth > 0 && _viewport.remoteHeight > 0)
        ? _viewport.remoteWidth / _viewport.remoteHeight
        : 16 / 10;
    final screenH = MediaQuery.sizeOf(context).height;
    final canvasHeight = (screenH * 0.42).clamp(240.0, 440.0);

    return ShellPage(
      background: ShellBackground.plain,
      title: s.tr('$botName · 云电脑', '$botName · Computer'),
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('computer-viewer-refresh-btn'),
          icon: BotSeatIcons.refresh,
          semanticLabel: s.tr('重连画面', 'Reconnect stream'),
          onPressed: () {
            if (isLive) {
              unawaited(_vncSession?.reconnectNow());
            }
          },
        ),
      ],
      children: <Widget>[
        // Interactive zoomable & trackpad-enabled desktop viewport with bottom-right fullscreen button
        if (!_isViewBlockedByPolicy(controller))
          Padding(
            padding: const EdgeInsets.fromLTRB(
              BotSeatMetrics.cardInset,
              4,
              BotSeatMetrics.cardInset,
              10,
            ),
            child: SizedBox(
              height: _controlling ? canvasHeight : null,
              child: _controlling
                  ? _buildInteractiveCanvas(
                      isLive: isLive,
                      rounded: true,
                      showBorder: true,
                      showFullscreenCornerButton: true,
                    )
                  : AspectRatio(
                      aspectRatio: aspect.clamp(1.2, 2.0),
                      child: _buildInteractiveCanvas(
                        isLive: isLive,
                        rounded: true,
                        showBorder: true,
                        showFullscreenCornerButton: true,
                      ),
                    ),
            ),
          ),
        if (_isViewBlockedByPolicy(controller))
          ShellNotice(
            tone: NoticeTone.danger,
            message: s.tr(
              '企业安全策略已禁止移动端查看云电脑画面。',
              'Enterprise policy prohibits viewing cloud computer screens on mobile.',
            ),
          ),
        // Status pill + primary takeover button
        Padding(
          padding: const EdgeInsets.fromLTRB(
            BotSeatMetrics.cardInset,
            2,
            BotSeatMetrics.cardInset,
            0,
          ),
          child: Row(
            children: <Widget>[
              StatusPill(
                key: const ValueKey<String>('computer-viewer-status-pill'),
                label: _statusPillLabel(s, controller, isLive),
                tone: unavailable
                    ? StatusTone.overdue
                    : (_controlling ? StatusTone.pendingDecision : StatusTone.success),
              ),
              const SizedBox(width: 8),
              if (isLive && vncState == VncSessionState.streaming)
                Text(
                  'RFB',
                  style: theme.typography.caption.copyWith(
                    color: p.ok,
                    fontWeight: FontWeight.w700,
                  ),
                ),
              const Spacer(),
              PrimaryActionPill(
                key: const ValueKey<String>('computer-viewer-takeover-btn'),
                label: _controlling ? s.tr('归还控制', 'Return control') : s.tr('接管控制', 'Take over'),
                secondary: _controlling,
                compact: true,
                onPressed: (_pending ||
                        _isControlBlockedByPolicy(controller) ||
                        (isLive && unavailable && !_controlling))
                    ? null
                    : _toggleTakeover,
              ),
            ],
          ),
        ),
        // Quick interaction controls strip (mode, virtual mouse pad, zoom/lock, fullscreen)
        const SizedBox(height: 8),
        ListenableBuilder(
          listenable: Listenable.merge(<Listenable>[_viewport, _gestureEngine]),
          builder: (context, _) {
            return SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
              child: Row(
                children: <Widget>[
                  if (_controlling) ...<Widget>[
                    ChipPill(
                      key: const ValueKey<String>('computer-viewer-mode-btn'),
                      label: _gestureEngine.mode == VncInteractionMode.trackpad
                          ? s.tr('触控板模式', 'Trackpad')
                          : s.tr('直触模式', 'Direct touch'),
                      icon: _gestureEngine.mode == VncInteractionMode.trackpad
                          ? BotSeatIcons.target
                          : BotSeatIcons.hand,
                      selected: _gestureEngine.mode == VncInteractionMode.trackpad,
                      onTap: () {
                        _gestureEngine.toggleMode();
                        playHaptic(HapticEffect.selection);
                      },
                    ),
                    const SizedBox(width: 6),
                    ChipPill(
                      key: const ValueKey<String>('computer-viewer-keyboard-btn'),
                      label: s.tr('虚拟键盘', 'Keyboard'),
                      icon: BotSeatIcons.key,
                      selected: _inputFocus.hasFocus,
                      onTap: _openVirtualKeyboard,
                    ),
                    const SizedBox(width: 6),
                  ],
                  ChipPill(
                    key: const ValueKey<String>('computer-viewer-zoom-reset-btn'),
                    label: _viewport.isZoomed
                        ? s.tr('复位 ${_viewport.scale.toStringAsFixed(1)}x', 'Reset ${_viewport.scale.toStringAsFixed(1)}x')
                        : s.tr('缩放 1.0x', 'Zoom 1.0x'),
                    icon: BotSeatIcons.zoom,
                    selected: _viewport.isZoomed,
                    onTap: () {
                      if (_viewport.isZoomed) {
                        _viewport.resetZoom();
                      } else {
                        _viewport.zoomAt(
                          2.0,
                          Offset(_viewport.viewportSize.width / 2, _viewport.viewportSize.height / 2),
                          force: true,
                        );
                      }
                      playHaptic(HapticEffect.selection);
                    },
                  ),
                ],
              ),
            );
          },
        ),
        if (_notice != null) ShellNotice(tone: NoticeTone.success, message: _notice!),
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        if (_controlling) ...<Widget>[
          const SizedBox(height: 6),
          VncShortcutKeyBar(
            modifiers: _modifiers,
            textController: _inputCtrl,
            focusNode: _inputFocus,
            clipBusy: _clipBusy,
            onSubmitText: _sendTypedText,
            onCopyFromBox: _copyFromBox,
            onPasteToBox: _pasteToBox,
          ),
        ],
        Padding(
          padding: const EdgeInsets.fromLTRB(
            BotSeatMetrics.pagePaddingX,
            8,
            BotSeatMetrics.pagePaddingX,
            12,
          ),
          child: Text(
            _controlling
                ? s.tr(
                    '触控板模式：单指移光标、轻点左键、双击按住拖拽、双指轻点右键、双指滑动滚轮、双指捏合缩放；支持一键切换全屏横屏操作。',
                    'Trackpad: 1-finger move/tap, double-tap drag, 2-finger right-click/scroll/zoom. Switch to Fullscreen anytime.',
                  )
                : s.tr(
                    '支持双指缩放与全屏横屏观看；接管后机器人会暂停桌面操作，离开页面时会自动归还控制权。',
                    'Pinch to zoom or enter fullscreen. Taking control pauses the bot; closing releases control automatically.',
                  ),
            style: theme.typography.caption.copyWith(color: p.muted),
          ),
        ),
      ],
    );
  }
}
