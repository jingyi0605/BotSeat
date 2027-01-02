import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:botseat_mobile/bridge/vnc.dart' as ffi_vnc;
import 'package:botseat_mobile/features/computer/vnc_session_controller.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeVncTransport implements VncTransportAdapter {
  int ticketCalls = 0;
  String? lastControlId;
  int? lastGeneration;
  final List<String> disconnectedSessions = <String>[];
  final List<(int, int, int)> pointers = <(int, int, int)>[];
  final List<(int, bool)> keys = <(int, bool)>[];
  final List<(int, int)> fallbackClicks = <(int, int)>[];

  StreamController<ffi_vnc.VncStreamEvent>? activeController;
  Object? ticketError;
  IssuedVncTicketPayload? nextTicket = const IssuedVncTicketPayload(
    wsUrl: 'ws://127.0.0.1:8985/api/v0/bots/b1/screen/vnc',
    protocols: <String>['botseat-vnc', 'ticket.test123'],
    password: 'pw',
  );
  Uint8List? fallbackFrame = Uint8List.fromList(<int>[137, 80, 78, 71]);
  Completer<Map<String, dynamic>?>? statusCompleter;

  @override
  Future<IssuedVncTicketPayload?> issueTicket(
    String botId, {
    String? controlId,
    int? generation,
  }) async {
    ticketCalls += 1;
    lastControlId = controlId;
    lastGeneration = generation;
    if (ticketError != null) throw ticketError!;
    return nextTicket;
  }

  @override
  Stream<ffi_vnc.VncStreamEvent> connect({
    required String sessionId,
    required ffi_vnc.VncConnectRequest req,
  }) {
    final c = StreamController<ffi_vnc.VncStreamEvent>();
    activeController = c;
    return c.stream;
  }

  @override
  void sendPointer({
    required String sessionId,
    required int x,
    required int y,
    required int buttonMask,
  }) {
    pointers.add((x, y, buttonMask));
  }

  @override
  void sendKey({required String sessionId, required int keysym, required bool down}) {
    keys.add((keysym, down));
  }

  @override
  void sendClipboard({required String sessionId, required String text}) {}

  @override
  void disconnect(String sessionId) {
    disconnectedSessions.add(sessionId);
  }

  @override
  Future<Uint8List?> fetchFallbackFrame(String botId) async => fallbackFrame;

  @override
  Future<Map<String, dynamic>?> fetchScreenStatus(String botId) async {
    if (statusCompleter != null) return statusCompleter!.future;
    return <String, dynamic>{'width': 1280, 'height': 800};
  }

  @override
  Future<void> sendFallbackClick(
    String botId, {
    required String controlId,
    required int generation,
    required int x,
    required int y,
  }) async {
    fallbackClicks.add((x, y));
  }
}

Future<ui.Image> _makeTestImage(int w, int h) async {
  final recorder = ui.PictureRecorder();
  ui.Canvas(recorder);
  final pic = recorder.endRecording();
  final img = pic.toImageSync(w, h);
  pic.dispose();
  return img;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('streams RGBA frames, replaces old ui.Image, and upgrades seamlessly on takeover', () async {
    final transport = _FakeVncTransport();
    var decodeCalls = 0;
    final ctrl = VncSessionController(
      botId: 'bot-1',
      transport: transport,
      rgbaDecoder: (rgba, w, h) {
        decodeCalls += 1;
        return _makeTestImage(w, h);
      },
    );

    await ctrl.start();
    expect(transport.ticketCalls, 1);
    expect(transport.lastControlId, isNull);

    transport.activeController!.add(
      const ffi_vnc.VncStreamEvent(
        kind: 'connected',
        width: 8,
        height: 4,
        desktopName: 'box',
        recoverable: true,
      ),
    );
    await Future<void>.delayed(Duration.zero);
    expect(ctrl.state, VncSessionState.streaming);
    expect(ctrl.remoteWidth, 8);
    expect(ctrl.remoteHeight, 4);

    transport.activeController!.add(
      ffi_vnc.VncStreamEvent(
        kind: 'frame',
        width: 8,
        height: 4,
        rgbaBytes: Uint8List(8 * 4 * 4),
        recoverable: true,
      ),
    );
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(decodeCalls, 1);
    expect(ctrl.liveImage, isNotNull);

    // Read-only mode must NOT emit remote pointer/key
    ctrl.sendPointer(4, 2, 1);
    ctrl.sendKey(0xFF0D, true);
    expect(transport.pointers, isEmpty);
    expect(transport.keys, isEmpty);

    // Upgrade to takeover keeps existing frame while reconnecting with controlId + generation
    final oldImage = ctrl.liveImage;
    await ctrl.reconfigureControl(controlId: 'ctl-1', generation: 2);
    expect(transport.ticketCalls, 2);
    expect(transport.lastControlId, 'ctl-1');
    expect(transport.lastGeneration, 2);
    expect(ctrl.liveImage, same(oldImage));

    transport.activeController!.add(
      const ffi_vnc.VncStreamEvent(
        kind: 'connected',
        width: 8,
        height: 4,
        recoverable: true,
      ),
    );
    await Future<void>.delayed(Duration.zero);

    ctrl.sendPointer(5, 3, 1);
    ctrl.sendKey(0xFF0D, true);
    expect(transport.pointers, <(int, int, int)>[(5, 3, 1)]);
    expect(transport.keys, <(int, bool)>[(0xFF0D, true)]);

    ctrl.dispose();
    expect(transport.disconnectedSessions, isNotEmpty);
  });

  test('falls back to PNG polling after consecutive VNC failures and routes fallback clicks', () async {
    final transport = _FakeVncTransport();
    final ctrl = VncSessionController(
      botId: 'bot-2',
      transport: transport,
      initialRetryDelay: const Duration(milliseconds: 5),
      fallbackPollInterval: const Duration(milliseconds: 500),
      maxConsecutiveFailuresBeforeFallback: 2,
      rgbaDecoder: (rgba, w, h) => _makeTestImage(w, h),
    );

    await ctrl.start(controlId: 'ctl-2', generation: 1);
    // Failure 1 -> reconnecting
    transport.activeController!.add(
      const ffi_vnc.VncStreamEvent(
        kind: 'disconnected',
        width: 0,
        height: 0,
        reason: 'network blip',
        recoverable: true,
      ),
    );
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(transport.ticketCalls, 2);

    // Failure 2 -> fallbackPolling
    transport.activeController!.add(
      const ffi_vnc.VncStreamEvent(
        kind: 'disconnected',
        width: 0,
        height: 0,
        reason: 'still down',
        recoverable: true,
      ),
    );
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(ctrl.state, VncSessionState.fallbackPolling);
    expect(ctrl.fallbackPngBytes, isNotNull);

    // Repeated held left-button moves in fallback mode must emit ONLY ONE HTTP click (rising edge).
    ctrl.sendPointer(100, 200, 1);
    ctrl.sendPointer(110, 205, 1);
    ctrl.sendPointer(120, 210, 1);
    ctrl.sendPointer(120, 210, 0);
    await Future<void>.delayed(Duration.zero);
    expect(transport.fallbackClicks, <(int, int)>[(100, 200)]);

    ctrl.dispose();
  });

  test('LiveVncTransportAdapter.buildWsUrl preserves reverse-proxy subpath prefix', () {
    expect(
      LiveVncTransportAdapter.buildWsUrl(
        'https://example.com/botseat',
        '/api/v0/bots/b1/screen/vnc',
      ),
      'wss://example.com/botseat/api/v0/bots/b1/screen/vnc',
    );
    expect(
      LiveVncTransportAdapter.buildWsUrl(
        'http://127.0.0.1:8985/',
        '/api/v0/bots/b1/screen/vnc',
      ),
      'ws://127.0.0.1:8985/api/v0/bots/b1/screen/vnc',
    );
  });

  test('marks permanent 503 unavailable without entering fallback polling', () async {
    final transport = _FakeVncTransport()..ticketError = Exception('httpStatus: 503 unavailable');
    final ctrl = VncSessionController(
      botId: 'bot-3',
      transport: transport,
    );

    await ctrl.start();
    expect(ctrl.state, VncSessionState.unavailable);
    ctrl.dispose();
  });

  test('start connects RFB immediately without blocking on slow fetchScreenStatus', () async {
    final statusCompleter = Completer<Map<String, dynamic>?>();
    final transport = _FakeVncTransport()..statusCompleter = statusCompleter;
    final ctrl = VncSessionController(
      botId: 'bot-4',
      transport: transport,
      rgbaDecoder: (rgba, w, h) => _makeTestImage(w, h),
    );

    await ctrl.start();
    expect(transport.ticketCalls, 1);
    expect(ctrl.state, VncSessionState.connecting);

    transport.activeController!.add(
      const ffi_vnc.VncStreamEvent(
        kind: 'connected',
        width: 1280,
        height: 800,
        recoverable: true,
      ),
    );
    await Future<void>.delayed(Duration.zero);
    expect(ctrl.state, VncSessionState.streaming);

    statusCompleter.complete(<String, dynamic>{'width': 1280, 'height': 800});
    ctrl.dispose();
  });

  test('fallback polling rejects non-image error payloads instead of painting black', () async {
    final transport = _FakeVncTransport()
      ..nextTicket = null
      ..fallbackFrame = Uint8List.fromList('<html>502 Bad Gateway</html>'.codeUnits);
    final ctrl = VncSessionController(
      botId: 'bot-5',
      transport: transport,
      fallbackPollInterval: const Duration(milliseconds: 500),
    );

    await ctrl.start();
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(ctrl.fallbackPngBytes, isNull);
    expect(ctrl.state, VncSessionState.unavailable);
    ctrl.dispose();
  });
}
