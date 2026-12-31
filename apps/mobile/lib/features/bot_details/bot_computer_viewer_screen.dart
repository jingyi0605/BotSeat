import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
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

/// `/bot/:id/computer` — Enlarged Cloud Computer viewer with real `/screen/frame`
/// polling, human takeover/release lease (`POST /screen/takeover`), tap-to-click /
/// text input (`POST /screen/actions`), and clipboard sync (`POST /screen/clipboard`).
class BotComputerViewerScreen extends StatefulWidget {
  const BotComputerViewerScreen({
    super.key,
    required this.botId,
    this.pollInterval = kScreenFramePollInterval,
  });

  final String botId;
  final Duration pollInterval;

  @override
  State<BotComputerViewerScreen> createState() => _BotComputerViewerScreenState();
}

class _BotComputerViewerScreenState extends State<BotComputerViewerScreen> with WidgetsBindingObserver {
  final String _controlId = 'mobile-${DateTime.now().microsecondsSinceEpoch}';
  final TextEditingController _inputCtrl = TextEditingController();
  final FocusNode _inputFocus = FocusNode();

  Uint8List? _frameBytes;
  int _screenWidth = 1280;
  int _screenHeight = 800;
  bool _unavailable = false;
  bool _controlling = false;
  int? _generation;
  bool _pending = false;
  bool _clipBusy = false;
  String? _notice;
  String? _error;

  bool _appForeground = true;
  bool _inFlight = false;
  bool _pollingActive = false;
  int _pollEpoch = 0;
  Timer? _pollTimer;
  LiveBackendService? _liveService;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _loadStatus();
      _startPolling();
    });
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _liveService = LiveBackendService.maybeOf(AppScope.read(context));
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final fg = state == AppLifecycleState.resumed;
    if (fg != _appForeground) {
      _appForeground = fg;
      if (fg) {
        _startPolling();
      } else {
        _stopPolling();
      }
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _stopPolling();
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

  Future<void> _loadStatus() async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    try {
      final status = await live.fetchBotScreenStatus(widget.botId);
      if (!mounted || status == null) return;
      setState(() {
        final w = (status['width'] as num?)?.toInt();
        final h = (status['height'] as num?)?.toInt();
        if (w != null && w > 0) _screenWidth = w;
        if (h != null && h > 0) _screenHeight = h;
      });
    } catch (_) {}
  }

  void _startPolling() {
    if (!mounted || !_appForeground || _pollingActive) return;
    final controller = AppScope.read(context);
    if (!controller.isLive || LiveBackendService.maybeOf(controller) == null) return;
    _pollingActive = true;
    final epoch = ++_pollEpoch;
    unawaited(_fetchOneFrame(epoch));
  }

  void _stopPolling() {
    _pollingActive = false;
    _pollEpoch++;
    _pollTimer?.cancel();
    _pollTimer = null;
  }

  Future<void> _fetchOneFrame(int epoch) async {
    if (!_pollingActive || epoch != _pollEpoch || _inFlight || !mounted) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      _stopPolling();
      return;
    }
    _inFlight = true;
    try {
      final bytes = await live.fetchBotScreenFrame(widget.botId);
      if (!mounted || epoch != _pollEpoch) return;
      if (bytes != null && bytes.isNotEmpty) {
        setState(() {
          _frameBytes = bytes;
          _unavailable = false;
        });
      } else {
        setState(() {
          _frameBytes = null;
          _unavailable = true;
        });
      }
    } catch (_) {
      if (mounted && epoch == _pollEpoch) {
        setState(() {
          _frameBytes = null;
          _unavailable = true;
        });
      }
    } finally {
      _inFlight = false;
      // Hand polling over to the current epoch if a stop/start cycle happened mid-request.
      if (mounted && _pollingActive) {
        final next = _pollEpoch;
        _pollTimer?.cancel();
        _pollTimer = Timer(widget.pollInterval, () {
          if (mounted && _pollingActive && next == _pollEpoch) {
            unawaited(_fetchOneFrame(next));
          }
        });
      }
    }
  }

  void _refreshSoon() {
    if (!_pollingActive) return;
    final epoch = _pollEpoch;
    _pollTimer?.cancel();
    _pollTimer = Timer(const Duration(milliseconds: 220), () {
      if (mounted && _pollingActive && epoch == _pollEpoch) {
        unawaited(_fetchOneFrame(epoch));
      }
    });
  }

  void _showNotice(String msg) {
    setState(() => _notice = msg);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted && _notice == msg) setState(() => _notice = null);
    });
  }

  Future<void> _toggleTakeover() async {
    if (_pending) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.enterpriseFailClosed) return;
    setState(() {
      _pending = true;
      _error = null;
    });
    try {
      if (_controlling) {
        if (controller.isLive && live != null) {
          await live.setScreenTakeover(
            widget.botId,
            active: false,
            controlId: _controlId,
            generation: _generation,
          );
        }
        if (mounted) {
          setState(() {
            _controlling = false;
            _generation = null;
          });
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
          setState(() {
            _controlling = true;
            _generation = nextGen ?? 1;
          });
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

  Future<void> _handleScreenTap(TapUpDetails details, Size boxSize) async {
    if (!_controlling || _generation == null || boxSize.width <= 0 || boxSize.height <= 0) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    final x = ((details.localPosition.dx / boxSize.width).clamp(0.0, 1.0) * _screenWidth).round();
    final y = ((details.localPosition.dy / boxSize.height).clamp(0.0, 1.0) * _screenHeight).round();
    try {
      setState(() => _error = null);
      await live.sendBotScreenAction(
        widget.botId,
        action: 'click',
        controlId: _controlId,
        generation: _generation!,
        x: x,
        y: y,
      );
      _refreshSoon();
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    }
  }

  Future<void> _sendTypedText() async {
    final text = _inputCtrl.text;
    if (!_controlling || _generation == null || text.isEmpty) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    _inputCtrl.clear();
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
      _refreshSoon();
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    }
  }

  Future<void> _sendKey(String key) async {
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
      _refreshSoon();
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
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
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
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
      if (controller.isLive && live != null) {
        await live.botScreenClipboard(
          widget.botId,
          operation: 'paste',
          controlId: _controlId,
          generation: _generation!,
          text: text,
        );
        _refreshSoon();
      }
      if (mounted) _showNotice(s.tr('已粘贴到云电脑', 'Pasted to cloud computer'));
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    } finally {
      if (mounted) setState(() => _clipBusy = false);
    }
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
    final bytes = _frameBytes;
    final aspect = (_screenWidth > 0 && _screenHeight > 0) ? _screenWidth / _screenHeight : 16 / 10;

    return ShellPage(
      background: ShellBackground.plain,
      title: s.tr('$botName · 云电脑', '$botName · Computer'),
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 4, BotSeatMetrics.cardInset, 12),
          child: AspectRatio(
            aspectRatio: aspect.clamp(1.2, 2.0),
            child: LayoutBuilder(
              builder: (ctx, constraints) {
                Widget screenBody;
                if (isLive) {
                  if (bytes != null && bytes.isNotEmpty) {
                    screenBody = Image.memory(
                      bytes,
                      key: const ValueKey<String>('computer-viewer-live-frame'),
                      fit: BoxFit.contain,
                      gaplessPlayback: true,
                      errorBuilder: (_, __, ___) => const SizedBox.expand(),
                    );
                  } else {
                    screenBody = const SizedBox.expand(
                      key: ValueKey<String>('computer-viewer-live-empty'),
                    );
                  }
                } else {
                  screenBody = const CustomPaint(
                    key: ValueKey<String>('computer-viewer-demo-placeholder'),
                    painter: _DesktopPreviewPlaceholderPainter(),
                    child: SizedBox.expand(),
                  );
                }

                return GestureDetector(
                  key: const ValueKey<String>('computer-viewer-canvas'),
                  onTapUp: _controlling ? (details) => _handleScreenTap(details, constraints.biggest) : null,
                  child: Container(
                    clipBehavior: Clip.antiAlias,
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(BotSeatMetrics.cardRadius),
                      gradient: const LinearGradient(
                        begin: Alignment(-0.8, -0.9),
                        end: Alignment(0.8, 0.9),
                        colors: <Color>[Color(0xFF2A3A5C), Color(0xFF131A2C)],
                        stops: <double>[0.0, 0.7],
                      ),
                      border: _controlling
                          ? Border.all(color: p.warn, width: 1.5)
                          : Border.all(color: p.hairline, width: 0.5),
                    ),
                    child: screenBody,
                  ),
                );
              },
            ),
          ),
        ),
        if (controller.enterpriseEffectivePolicy != null &&
            (!controller.enterpriseEffectivePolicy!.allowComputerView ||
                !controller.enterpriseEffectivePolicy!.allowComputerVnc))
          ShellNotice(
            tone: NoticeTone.danger,
            message: s.tr(
              '企业安全策略已禁止移动端查看云电脑画面。',
              'Enterprise policy prohibits viewing cloud computer screens on mobile.',
            ),
          ),
        Padding(
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 2, BotSeatMetrics.cardInset, 0),
          child: Row(
            children: <Widget>[
              StatusPill(
                key: const ValueKey<String>('computer-viewer-status-pill'),
                label: isLive && _unavailable
                    ? s.tr('云电脑不可用', 'Unavailable')
                    : (_controlling
                        ? s.tr('你正在控制', 'You have control')
                        : (controller.enterpriseEffectivePolicy != null &&
                                (!controller.enterpriseEffectivePolicy!.allowComputerControl ||
                                    !controller.enterpriseEffectivePolicy!.allowComputerTakeover)
                            ? s.tr('只读（策略禁止接管）', 'Read-only (Policy)')
                            : s.tr('只读观看', 'Watching'))),
                tone: isLive && _unavailable
                    ? StatusTone.overdue
                    : (_controlling ? StatusTone.pendingDecision : StatusTone.success),
              ),
              const Spacer(),
              PrimaryActionPill(
                key: const ValueKey<String>('computer-viewer-takeover-btn'),
                label: _controlling ? s.tr('归还控制', 'Return control') : s.tr('接管控制', 'Take over'),
                secondary: _controlling,
                compact: true,
                onPressed: (_pending ||
                        controller.enterpriseFailClosed ||
                        (isLive && _unavailable && !_controlling) ||
                        (!_controlling &&
                            controller.enterpriseEffectivePolicy != null &&
                            (!controller.enterpriseEffectivePolicy!.allowComputerControl ||
                                !controller.enterpriseEffectivePolicy!.allowComputerTakeover)))
                    ? null
                    : _toggleTakeover,
              ),
            ],
          ),
        ),
        if (_notice != null) ShellNotice(tone: NoticeTone.success, message: _notice!),
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        if (_controlling) ...<Widget>[
          const SizedBox(height: 12),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Container(
                    height: 40,
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    decoration: BoxDecoration(
                      color: p.surface,
                      borderRadius: BorderRadius.circular(11),
                    ),
                    alignment: Alignment.centerLeft,
                    child: Stack(
                      alignment: Alignment.centerLeft,
                      children: <Widget>[
                        ValueListenableBuilder<TextEditingValue>(
                          valueListenable: _inputCtrl,
                          builder: (_, v, __) => v.text.isEmpty
                              ? Text(
                                  s.tr('输入文字并发送到云电脑…', 'Type text to send…'),
                                  style: theme.typography.secondary,
                                )
                              : const SizedBox.shrink(),
                        ),
                        BotSeatTextInput(
                          key: const ValueKey<String>('computer-viewer-text-input'),
                          controller: _inputCtrl,
                          focusNode: _inputFocus,
                          onSubmitted: (_) => _sendTypedText(),
                        ),
                      ],
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                PrimaryActionPill(
                  key: const ValueKey<String>('computer-viewer-send-text-btn'),
                  label: s.tr('发送', 'Send'),
                  compact: true,
                  onPressed: _sendTypedText,
                ),
              ],
            ),
          ),
          const SizedBox(height: 8),
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
            child: Row(
              children: <Widget>[
                ChipPill(
                  key: const ValueKey<String>('computer-viewer-key-return'),
                  label: 'Enter',
                  onTap: () => _sendKey('Return'),
                ),
                const SizedBox(width: 6),
                ChipPill(
                  key: const ValueKey<String>('computer-viewer-key-escape'),
                  label: 'Esc',
                  onTap: () => _sendKey('Escape'),
                ),
                const SizedBox(width: 6),
                ChipPill(
                  key: const ValueKey<String>('computer-viewer-copy-btn'),
                  label: s.tr('从云电脑复制', 'Copy from box'),
                  icon: BotSeatIcons.copy,
                  onTap: _clipBusy ? null : _copyFromBox,
                ),
                const SizedBox(width: 6),
                ChipPill(
                  key: const ValueKey<String>('computer-viewer-paste-btn'),
                  label: s.tr('粘贴到云电脑', 'Paste to box'),
                  onTap: _clipBusy ? null : _pasteToBox,
                ),
              ],
            ),
          ),
        ],
        Padding(
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 12, BotSeatMetrics.pagePaddingX, 0),
          child: Text(
            _controlling
                ? s.tr('点击画面可发送鼠标点击，也可输入文字或同步剪贴板；离开页面时会自动归还控制权。',
                    'Tap screen to click, type text, or sync clipboard. Leaving releases control automatically.')
                : s.tr('接管后机器人会暂停桌面操作，退出放大查看时会自动归还控制权。',
                    'Taking control pauses the bot on its computer; closing this view hands control back.'),
            style: theme.typography.caption.copyWith(color: p.muted),
          ),
        ),
      ],
    );
  }
}
