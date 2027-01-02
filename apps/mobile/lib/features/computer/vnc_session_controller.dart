import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

import '../../bridge/api.dart' as ffi;
import '../../bridge/error.dart' as ffi_err;
import '../../bridge/vnc.dart' as ffi_vnc;
import '../../live/live_backend_service.dart';

enum VncSessionState {
  idle,
  connecting,
  streaming,
  reconnecting,
  fallbackPolling,
  unavailable,
}

@immutable
class IssuedVncTicketPayload {
  const IssuedVncTicketPayload({
    required this.wsUrl,
    required this.protocols,
    required this.password,
  });

  final String wsUrl;
  final List<String> protocols;
  final String password;
}

/// Decodes raw RGBA8888 pixels into a Flutter [ui.Image]. Injectable for fast headless unit tests.
typedef RgbaImageDecoder = Future<ui.Image> Function(Uint8List rgba, int width, int height);

/// Pluggable transport adapter bridging [VncSessionController] to `botseat-mobile-ffi` + REST fallback.
abstract class VncTransportAdapter {
  Future<IssuedVncTicketPayload?> issueTicket(
    String botId, {
    String? controlId,
    int? generation,
  });

  Stream<ffi_vnc.VncStreamEvent> connect({
    required String sessionId,
    required ffi_vnc.VncConnectRequest req,
  });

  void sendPointer({
    required String sessionId,
    required int x,
    required int y,
    required int buttonMask,
  });

  void sendKey({
    required String sessionId,
    required int keysym,
    required bool down,
  });

  void sendClipboard({
    required String sessionId,
    required String text,
  });

  void disconnect(String sessionId);

  Future<Uint8List?> fetchFallbackFrame(String botId);

  Future<Map<String, dynamic>?> fetchScreenStatus(String botId);

  Future<void> sendFallbackClick(
    String botId, {
    required String controlId,
    required int generation,
    required int x,
    required int y,
  });
}

/// Production transport backed by [LiveBackendService] and native Rust `botseat-mobile-ffi`.
class LiveVncTransportAdapter implements VncTransportAdapter {
  LiveVncTransportAdapter({required this.live});

  final LiveBackendService live;

  static String buildWsUrl(String serverHttpUrl, String path) {
    final base = Uri.parse(serverHttpUrl.trim());
    final wsScheme = base.scheme == 'https' ? 'wss' : 'ws';
    final cleanPath = path.startsWith('/') ? path : '/$path';
    final basePath = base.path.endsWith('/')
        ? base.path.substring(0, base.path.length - 1)
        : base.path;
    final joinedPath = basePath.isEmpty || cleanPath.startsWith('$basePath/')
        ? cleanPath
        : '$basePath$cleanPath';
    return Uri(
      scheme: wsScheme,
      host: base.host,
      port: base.hasPort ? base.port : null,
      path: joinedPath,
    ).toString();
  }

  @override
  Future<IssuedVncTicketPayload?> issueTicket(
    String botId, {
    String? controlId,
    int? generation,
  }) async {
    Map<String, dynamic>? raw;
    try {
      raw = await live.issueVncTicket(
        botId,
        controlId: controlId,
        generation: generation,
      );
    } on StateError {
      // Headless widget tests without initialized FRB runtime fall back cleanly to PNG polling.
      return null;
    } on UnsupportedError {
      return null;
    } catch (err) {
      if (err.toString().contains('flutter_rust_bridge has not been initialized')) {
        return null;
      }
      rethrow;
    }
    if (raw == null) {
      if (kDebugMode) {
        debugPrint('[VncSession] issueTicket returned null (isLive=${live.controller.isLive}) bot=$botId');
      }
      return null;
    }
    final path = (raw['path'] ?? '').toString().trim();
    if (path.isEmpty || path.startsWith('/demo/')) {
      if (kDebugMode) {
        debugPrint('[VncSession] issueTicket skipped path="$path" bot=$botId');
      }
      return null;
    }
    final protocols = (raw['protocols'] as List? ?? const <dynamic>[])
        .map((e) => e.toString())
        .where((s) => s.isNotEmpty)
        .toList(growable: false);
    if (protocols.isEmpty) {
      if (kDebugMode) {
        debugPrint('[VncSession] issueTicket missing protocols bot=$botId');
      }
      return null;
    }
    final password = (raw['password'] ?? '').toString();
    final baseUrl = live.controller.activeSpace?.serverUrl.trim().isNotEmpty == true
        ? live.controller.activeSpace!.serverUrl
        : live.controller.serverUrl;
    final wsUrl = buildWsUrl(baseUrl, path);
    if (kDebugMode) {
      debugPrint('[VncSession] issued ticket bot=$botId wsUrl=$wsUrl controlId=$controlId gen=$generation');
    }
    return IssuedVncTicketPayload(wsUrl: wsUrl, protocols: protocols, password: password);
  }

  @override
  Stream<ffi_vnc.VncStreamEvent> connect({
    required String sessionId,
    required ffi_vnc.VncConnectRequest req,
  }) {
    return ffi.vncConnectSession(sessionId: sessionId, req: req);
  }

  @override
  void sendPointer({
    required String sessionId,
    required int x,
    required int y,
    required int buttonMask,
  }) {
    ffi.vncSendPointer(sessionId: sessionId, x: x, y: y, buttonMask: buttonMask);
  }

  @override
  void sendKey({
    required String sessionId,
    required int keysym,
    required bool down,
  }) {
    ffi.vncSendKey(sessionId: sessionId, keysym: keysym, down: down);
  }

  @override
  void sendClipboard({required String sessionId, required String text}) {
    ffi.vncSendClipboard(sessionId: sessionId, text: text);
  }

  @override
  void disconnect(String sessionId) {
    ffi.vncDisconnectSession(sessionId: sessionId);
  }

  @override
  Future<Uint8List?> fetchFallbackFrame(String botId) => live.fetchBotScreenFrame(botId);

  @override
  Future<Map<String, dynamic>?> fetchScreenStatus(String botId) => live.fetchBotScreenStatus(botId);

  @override
  Future<void> sendFallbackClick(
    String botId, {
    required String controlId,
    required int generation,
    required int x,
    required int y,
  }) {
    return live.sendBotScreenAction(
      botId,
      action: 'click',
      controlId: controlId,
      generation: generation,
      x: x,
      y: y,
    );
  }
}

Future<ui.Image> _defaultDecodeRgba(Uint8List rgba, int width, int height) {
  final completer = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    rgba,
    width,
    height,
    ui.PixelFormat.rgba8888,
    completer.complete,
  );
  return completer.future;
}

/// Manages a live native RFB 3.8 session (`Spec 014.3` §2.3.1, §4.2):
/// - Single-flight `RGBA8888 -> ui.Image` decoding (drops intermediate backlog frames, disposes old images).
/// - Seamless takeover lease upgrade without black-screen flicker (retains last rendered frame).
/// - Exponential backoff reconnect (`500ms..5s`) with automatic degradation to `/screen/frame` PNG polling.
class VncSessionController extends ChangeNotifier {
  VncSessionController({
    required this.botId,
    required this.transport,
    this.maxFps = 24,
    this.fallbackPollInterval = const Duration(milliseconds: 1400),
    this.initialRetryDelay = const Duration(milliseconds: 500),
    this.maxConsecutiveFailuresBeforeFallback = 3,
    RgbaImageDecoder? rgbaDecoder,
    this.onServerClipboard,
    this.onDesktopResized,
    this.onControlError,
  }) : _rgbaDecoder = rgbaDecoder ?? _defaultDecodeRgba;

  final String botId;
  final VncTransportAdapter transport;
  final int maxFps;
  final Duration fallbackPollInterval;
  final Duration initialRetryDelay;
  final int maxConsecutiveFailuresBeforeFallback;
  final RgbaImageDecoder _rgbaDecoder;
  final ValueChanged<String>? onServerClipboard;
  final void Function(int width, int height)? onDesktopResized;
  final ValueChanged<Object>? onControlError;

  VncSessionState _state = VncSessionState.idle;
  ui.Image? _liveImage;
  Uint8List? _fallbackPngBytes;
  int _remoteWidth = 1280;
  int _remoteHeight = 800;
  String? _lastError;
  bool _disposed = false;
  bool _paused = false;

  String? _controlId;
  int? _generation;

  int _epoch = 0;
  String? _activeSessionId;
  StreamSubscription<ffi_vnc.VncStreamEvent>? _streamSub;
  Timer? _retryTimer;
  Timer? _pollTimer;
  Timer? _fallbackUpgradeTimer;
  bool _pollInFlight = false;
  int _consecutiveFailures = 0;
  Duration _currentRetryDelay = const Duration(milliseconds: 500);

  // Single-flight RGBA decoding slots & deferred GPU image disposal
  bool _decoding = false;
  ({Uint8List rgba, int width, int height, int epoch})? _pendingDecode;
  final List<ui.Image> _deferredDisposals = <ui.Image>[];
  bool _fallbackLeftDown = false;
  int _lastSentMask = 0;

  VncSessionState get state => _state;
  ui.Image? get liveImage => _liveImage;
  Uint8List? get fallbackPngBytes => _fallbackPngBytes;
  int get remoteWidth => _remoteWidth;
  int get remoteHeight => _remoteHeight;
  String? get lastError => _lastError;
  bool get isStreaming => _state == VncSessionState.streaming;
  bool get isFallbackPolling => _state == VncSessionState.fallbackPolling;

  Future<void> start({String? controlId, int? generation}) async {
    if (_disposed) return;
    _paused = false;
    _controlId = controlId;
    _generation = generation;
    _consecutiveFailures = 0;
    _currentRetryDelay = initialRetryDelay;
    // Fetch initial screen dimensions in parallel so slow `/screen` probes never block
    // RFB handshake or leave the UI stuck in `idle` with a blank screen.
    unawaited(_loadInitialStatus());
    if (_disposed || _paused) return;
    await _connectInternal(keepExistingFrame: _liveImage != null);
  }

  /// Seamlessly upgrades or downgrades the VNC session when human takeover changes,
  /// keeping the last rendered frame visible so the canvas does not flash black.
  Future<void> reconfigureControl({String? controlId, int? generation}) async {
    if (_disposed) return;
    if (_controlId == controlId && _generation == generation && _state == VncSessionState.streaming) {
      return;
    }
    _controlId = controlId;
    _generation = generation;
    _consecutiveFailures = 0;
    _currentRetryDelay = initialRetryDelay;
    if (_paused) return;
    if (_state == VncSessionState.fallbackPolling) {
      // Try upgrading back to live RFB on takeover; will fall back again if still unreachable.
      _stopFallbackPolling();
    }
    await _connectInternal(keepExistingFrame: true);
  }

  /// Manual refresh / retry trigger from the UI.
  Future<void> reconnectNow() async {
    if (_disposed || _paused) return;
    _consecutiveFailures = 0;
    _currentRetryDelay = initialRetryDelay;
    _stopFallbackPolling();
    await _connectInternal(keepExistingFrame: true);
  }

  /// Suspends VNC socket & polling when app moves to background, releasing server viewer slot.
  void pause() {
    if (_disposed || _paused) return;
    _paused = true;
    _teardownActiveStream();
    _stopFallbackPolling();
  }

  /// Resumes VNC stream when app returns to foreground.
  Future<void> resume() async {
    if (_disposed || !_paused) return;
    _paused = false;
    _consecutiveFailures = 0;
    _currentRetryDelay = initialRetryDelay;
    await _connectInternal(keepExistingFrame: true);
  }

  void sendPointer(int x, int y, int buttonMask) {
    if (_disposed || _controlId == null || _generation == null) {
      if (kDebugMode && buttonMask != 0) {
        debugPrint(
          '[VncSession] sendPointer DROPPED(no-lease) ($x,$y,mask=$buttonMask) disposed=$_disposed ctl=$_controlId gen=$_generation',
        );
      }
      return;
    }
    final sid = _activeSessionId;
    if (_state == VncSessionState.streaming && sid != null) {
      _fallbackLeftDown = false;
      final isButtonEdge = buttonMask != 0 || _lastSentMask != 0;
      _lastSentMask = buttonMask;
      try {
        transport.sendPointer(sessionId: sid, x: x, y: y, buttonMask: buttonMask);
        if (kDebugMode && isButtonEdge) {
          debugPrint(
            '[VncSession] sendPointer SENT ($x,$y,mask=$buttonMask) sid=$sid ctl=$_controlId gen=$_generation',
          );
        }
      } catch (err) {
        if (kDebugMode) {
          debugPrint(
            '[VncSession] sendPointer ERROR ($x,$y,mask=$buttonMask) sid=$sid err=$err',
          );
        }
      }
      return;
    }
    if (kDebugMode && buttonMask != 0) {
      debugPrint(
        '[VncSession] sendPointer non-streaming ($x,$y,mask=$buttonMask) state=$_state sid=$sid',
      );
    }
    // In fallback PNG mode, edge-trigger HTTP `/screen/actions` click ONLY on left-button rising edge.
    if (_state == VncSessionState.fallbackPolling) {
      final isLeftDown = (buttonMask & 0x01) != 0;
      final risingEdge = isLeftDown && !_fallbackLeftDown;
      _fallbackLeftDown = isLeftDown;
      if (risingEdge) {
        unawaited(
          transport
              .sendFallbackClick(
                botId,
                controlId: _controlId!,
                generation: _generation!,
                x: x,
                y: y,
              )
              .then((_) => _pollSoon())
              .catchError((Object err) {
                if (!_disposed) onControlError?.call(err);
              }),
        );
      }
    }
  }

  void sendKey(int keysym, bool down) {
    if (_disposed || _controlId == null || _generation == null) return;
    final sid = _activeSessionId;
    if (_state == VncSessionState.streaming && sid != null) {
      try {
        transport.sendKey(sessionId: sid, keysym: keysym, down: down);
      } catch (_) {}
    }
  }

  void sendClipboard(String text) {
    if (_disposed || _controlId == null || _generation == null) return;
    final sid = _activeSessionId;
    if (_state == VncSessionState.streaming && sid != null) {
      try {
        transport.sendClipboard(sessionId: sid, text: text);
      } catch (_) {}
    }
  }

  Future<void> _loadInitialStatus() async {
    try {
      final status = await transport.fetchScreenStatus(botId);
      if (_disposed || status == null) return;
      final w = (status['width'] as num?)?.toInt();
      final h = (status['height'] as num?)?.toInt();
      if (w != null && w > 0 && h != null && h > 0) {
        _remoteWidth = w;
        _remoteHeight = h;
        onDesktopResized?.call(w, h);
        notifyListeners();
      }
    } catch (_) {}
  }

  Future<void> _connectInternal({required bool keepExistingFrame}) async {
    if (_disposed || _paused) return;
    final epoch = ++_epoch;
    _teardownActiveStream(bumpEpoch: false);
    _stopFallbackPolling();

    _state = keepExistingFrame && _liveImage != null
        ? VncSessionState.reconnecting
        : VncSessionState.connecting;
    _lastError = null;
    notifyListeners();

    IssuedVncTicketPayload? ticket;
    try {
      ticket = await transport.issueTicket(
        botId,
        controlId: _controlId,
        generation: _generation,
      );
    } catch (err) {
      if (_disposed || epoch != _epoch) return;
      if (kDebugMode) {
        debugPrint('[VncSession] issueTicket failed bot=$botId err=$err');
      }
      if (_isPermanentUnavailableError(err)) {
        _state = VncSessionState.unavailable;
        _lastError = err.toString();
        notifyListeners();
        return;
      }
      _handleRecoverableFailure(epoch, err.toString());
      return;
    }

    if (_disposed || epoch != _epoch || _paused) return;
    if (ticket == null) {
      // No VNC ticket (e.g., demo/unsupported endpoint) -> fall back to PNG polling cleanly.
      _enterFallbackPolling(epoch, allowAutoUpgrade: false);
      return;
    }

    final sessionId = 'mob-vnc-$botId-$epoch-${DateTime.now().microsecondsSinceEpoch}';
    _activeSessionId = sessionId;

    final req = ffi_vnc.VncConnectRequest(
      wsUrl: ticket.wsUrl,
      protocols: ticket.protocols,
      password: ticket.password,
      maxFps: maxFps,
    );

    try {
      final stream = transport.connect(sessionId: sessionId, req: req);
      _streamSub = stream.listen(
        (ev) => _onStreamEvent(epoch, ev),
        onError: (Object err) {
          if (_disposed || epoch != _epoch) return;
          _handleRecoverableFailure(epoch, err.toString());
        },
        onDone: () {
          if (_disposed || epoch != _epoch || _paused) return;
          if (_state == VncSessionState.streaming ||
              _state == VncSessionState.connecting ||
              _state == VncSessionState.reconnecting) {
            _handleRecoverableFailure(epoch, 'VNC stream closed');
          }
        },
      );
    } catch (err) {
      if (_disposed || epoch != _epoch) return;
      _handleRecoverableFailure(epoch, err.toString());
    }
  }

  void _onStreamEvent(int epoch, ffi_vnc.VncStreamEvent ev) {
    if (_disposed || epoch != _epoch) return;
    switch (ev.kind) {
      case 'connected':
        if (kDebugMode) {
          debugPrint('[VncSession] connected bot=$botId ${ev.width}x${ev.height}');
        }
        _consecutiveFailures = 0;
        _currentRetryDelay = initialRetryDelay;
        _state = VncSessionState.streaming;
        _lastError = null;
        if (ev.width > 0 && ev.height > 0) {
          _remoteWidth = ev.width;
          _remoteHeight = ev.height;
          onDesktopResized?.call(ev.width, ev.height);
        }
        notifyListeners();
      case 'resized':
        if (ev.width > 0 && ev.height > 0) {
          _remoteWidth = ev.width;
          _remoteHeight = ev.height;
          onDesktopResized?.call(ev.width, ev.height);
          notifyListeners();
        }
      case 'frame':
        final bytes = ev.rgbaBytes;
        if (bytes != null && bytes.isNotEmpty && ev.width > 0 && ev.height > 0) {
          if (_state != VncSessionState.streaming) {
            _state = VncSessionState.streaming;
            _consecutiveFailures = 0;
            _currentRetryDelay = initialRetryDelay;
          }
          _enqueueDecode(bytes, ev.width, ev.height, epoch);
        }
      case 'clipboard':
        final text = ev.clipboardText;
        if (text != null && text.isNotEmpty) {
          onServerClipboard?.call(text);
        }
      case 'disconnected':
        if (kDebugMode) {
          debugPrint(
            '[VncSession] disconnected bot=$botId code=${ev.closeCode} recoverable=${ev.recoverable} reason=${ev.reason}',
          );
        }
        if (!ev.recoverable) {
          _lastError = ev.reason;
          _enterFallbackPolling(epoch, allowAutoUpgrade: false);
        } else {
          _handleRecoverableFailure(epoch, ev.reason ?? 'disconnected');
        }
    }
  }

  void _scheduleImageDispose(ui.Image image) {
    _deferredDisposals.add(image);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (_deferredDisposals.remove(image)) {
        image.dispose();
      }
    });
  }

  void _enqueueDecode(Uint8List rgba, int width, int height, int epoch) {
    _pendingDecode = (rgba: rgba, width: width, height: height, epoch: epoch);
    if (_decoding) return;
    unawaited(_drainDecodeQueue());
  }

  Future<void> _drainDecodeQueue() async {
    _decoding = true;
    try {
      while (!_disposed && _pendingDecode != null) {
        final next = _pendingDecode!;
        _pendingDecode = null;
        if (next.epoch != _epoch) continue;
        try {
          final img = await _rgbaDecoder(next.rgba, next.width, next.height);
          if (_disposed || next.epoch != _epoch) {
            img.dispose();
            continue;
          }
          final old = _liveImage;
          _liveImage = img;
          _fallbackPngBytes = null;
          if (next.width != _remoteWidth || next.height != _remoteHeight) {
            _remoteWidth = next.width;
            _remoteHeight = next.height;
            onDesktopResized?.call(next.width, next.height);
          }
          notifyListeners();
          if (old != null) _scheduleImageDispose(old);
        } catch (_) {
          // Ignore malformed single frame and continue decoding next frame.
        }
      }
    } finally {
      _decoding = false;
    }
  }

  void _handleRecoverableFailure(int epoch, String reason) {
    if (_disposed || _paused || epoch != _epoch) return;
    _teardownActiveStream(bumpEpoch: false);
    _consecutiveFailures += 1;
    _lastError = reason;

    if (_consecutiveFailures >= maxConsecutiveFailuresBeforeFallback) {
      _enterFallbackPolling(epoch);
      return;
    }

    _state = VncSessionState.reconnecting;
    notifyListeners();

    final delay = _currentRetryDelay;
    final nextMs = (_currentRetryDelay.inMilliseconds * 2).clamp(500, 5000);
    _currentRetryDelay = Duration(milliseconds: nextMs);

    _retryTimer?.cancel();
    _retryTimer = Timer(delay, () {
      if (!_disposed && !_paused && epoch == _epoch) {
        unawaited(_connectInternal(keepExistingFrame: true));
      }
    });
  }

  void _enterFallbackPolling(int epoch, {bool allowAutoUpgrade = true}) {
    if (_disposed || _paused || epoch != _epoch) return;
    _teardownActiveStream(bumpEpoch: false);
    _fallbackLeftDown = false;
    _state = VncSessionState.fallbackPolling;
    if (kDebugMode) {
      debugPrint(
        '[VncSession] entering fallbackPolling bot=$botId allowAutoUpgrade=$allowAutoUpgrade lastError=$_lastError',
      );
    }
    notifyListeners();
    unawaited(_fetchOneFallbackFrame(epoch));
    if (allowAutoUpgrade) {
      _fallbackUpgradeTimer?.cancel();
      _fallbackUpgradeTimer = Timer(const Duration(seconds: 12), () {
        if (!_disposed &&
            !_paused &&
            epoch == _epoch &&
            _state == VncSessionState.fallbackPolling) {
          _consecutiveFailures = 0;
          _currentRetryDelay = initialRetryDelay;
          unawaited(_connectInternal(keepExistingFrame: true));
        }
      });
    }
  }

  /// Validates that fallback bytes actually carry an encoded image (PNG/JPEG/WebP/GIF)
  /// so HTML/JSON error responses never stay silently painted as a black screen.
  @visibleForTesting
  static bool isValidImageBytes(Uint8List bytes) {
    if (bytes.length < 4) return false;
    // PNG: 89 50 4E 47
    if (bytes[0] == 0x89 && bytes[1] == 0x50 && bytes[2] == 0x4E && bytes[3] == 0x47) {
      return true;
    }
    // JPEG: FF D8 FF
    if (bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF) {
      return true;
    }
    // GIF: GIF8
    if (bytes[0] == 0x47 && bytes[1] == 0x49 && bytes[2] == 0x46 && bytes[3] == 0x38) {
      return true;
    }
    // WEBP: RIFF....WEBP
    if (bytes.length >= 12 &&
        bytes[0] == 0x52 &&
        bytes[1] == 0x49 &&
        bytes[2] == 0x46 &&
        bytes[3] == 0x46 &&
        bytes[8] == 0x57 &&
        bytes[9] == 0x45 &&
        bytes[10] == 0x42 &&
        bytes[11] == 0x50) {
      return true;
    }
    return false;
  }

  Future<void> _fetchOneFallbackFrame(int epoch) async {
    if (_disposed || _paused || epoch != _epoch || _pollInFlight) return;
    if (_state != VncSessionState.fallbackPolling) return;
    _pollInFlight = true;
    try {
      final bytes = await transport.fetchFallbackFrame(botId);
      if (_disposed || epoch != _epoch) return;
      if (bytes != null && isValidImageBytes(bytes)) {
        _fallbackPngBytes = bytes;
        _lastError = null;
        notifyListeners();
      } else {
        if (kDebugMode) {
          debugPrint(
            '[VncSession] fallback frame invalid/empty bot=$botId len=${bytes?.length ?? 0}',
          );
        }
        if (_liveImage == null && _fallbackPngBytes == null) {
          _state = VncSessionState.unavailable;
          notifyListeners();
          return;
        }
      }
    } catch (err) {
      if (_disposed || epoch != _epoch) return;
      if (kDebugMode) {
        debugPrint('[VncSession] fallback frame fetch failed bot=$botId err=$err');
      }
      if (_liveImage == null && _fallbackPngBytes == null) {
        _state = VncSessionState.unavailable;
        notifyListeners();
        return;
      }
    } finally {
      _pollInFlight = false;
      if (!_disposed && !_paused && epoch == _epoch && _state == VncSessionState.fallbackPolling) {
        _pollTimer?.cancel();
        _pollTimer = Timer(fallbackPollInterval, () {
          if (!_disposed && !_paused && epoch == _epoch) {
            unawaited(_fetchOneFallbackFrame(epoch));
          }
        });
      }
    }
  }

  void _pollSoon() {
    if (_disposed || _paused || _state != VncSessionState.fallbackPolling) return;
    final epoch = _epoch;
    _pollTimer?.cancel();
    _pollTimer = Timer(const Duration(milliseconds: 220), () {
      if (!_disposed && !_paused && epoch == _epoch) {
        unawaited(_fetchOneFallbackFrame(epoch));
      }
    });
  }

  void _stopFallbackPolling() {
    _pollTimer?.cancel();
    _pollTimer = null;
    _fallbackUpgradeTimer?.cancel();
    _fallbackUpgradeTimer = null;
  }

  void _teardownActiveStream({bool bumpEpoch = true}) {
    if (bumpEpoch) _epoch += 1;
    _retryTimer?.cancel();
    _retryTimer = null;
    final sid = _activeSessionId;
    _activeSessionId = null;
    if (sid != null) {
      try {
        transport.disconnect(sid);
      } catch (_) {}
    }
    unawaited(_streamSub?.cancel());
    _streamSub = null;
  }

  bool _isPermanentUnavailableError(Object err) {
    if (err is ffi_err.MobileError) {
      final code = err.code.toLowerCase();
      if (code == 'computer_not_configured' ||
          code == 'computer_not_assigned' ||
          code == 'computer_not_found' ||
          code == 'unauthorized' ||
          code == 'forbidden') {
        return true;
      }
      final status = err.httpStatus;
      if (status == 401 || status == 403 || status == 404 || status == 503) {
        return true;
      }
      return false;
    }
    final msg = err.toString().toLowerCase();
    return msg.contains('computer_not_configured') ||
        msg.contains('computer_not_assigned') ||
        msg.contains('computer_not_found') ||
        RegExp(r'\bhttpstatus:\s*(401|403|404|503)\b').hasMatch(msg) ||
        RegExp(r'\bstatus\s*(401|403|404|503)\b').hasMatch(msg);
  }

  @override
  void dispose() {
    _disposed = true;
    _teardownActiveStream();
    _stopFallbackPolling();
    _fallbackLeftDown = false;
    for (final img in _deferredDisposals) {
      img.dispose();
    }
    _deferredDisposals.clear();
    _liveImage?.dispose();
    _liveImage = null;
    super.dispose();
  }
}
