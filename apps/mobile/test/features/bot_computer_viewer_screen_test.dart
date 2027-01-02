import 'dart:async';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/vnc.dart' as ffi_vnc;
import 'package:botseat_mobile/features/bot_details/bot_computer_viewer_screen.dart';
import 'package:botseat_mobile/features/computer/vnc_session_controller.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

class _LiveMockBackend extends LiveBackendService {
  _LiveMockBackend({required super.controller});

  final List<Map<String, Object?>> actions = <Map<String, Object?>>[];
  final List<bool> takeoverCalls = <bool>[];

  @override
  Future<int?> setScreenTakeover(
    String botId, {
    required bool active,
    required String controlId,
    int? generation,
    bool force = false,
  }) async {
    takeoverCalls.add(active);
    return active ? 4 : null;
  }

  @override
  Future<void> sendBotScreenAction(
    String botId, {
    required String action,
    required String controlId,
    required int generation,
    int? x,
    int? y,
    String? text,
    String? key,
  }) async {
    actions.add(<String, Object?>{
      'action': action,
      'text': text,
      'key': key,
      'generation': generation,
    });
  }
}

class _FakeRfbTransport implements VncTransportAdapter {
  StreamController<ffi_vnc.VncStreamEvent>? active;
  final List<(int, int, int)> pointers = <(int, int, int)>[];
  final List<(int, bool)> keys = <(int, bool)>[];
  int ticketCount = 0;

  @override
  Future<IssuedVncTicketPayload?> issueTicket(
    String botId, {
    String? controlId,
    int? generation,
  }) async {
    ticketCount += 1;
    return const IssuedVncTicketPayload(
      wsUrl: 'ws://127.0.0.1:8985/api/v0/bots/bot-researcher/screen/vnc',
      protocols: <String>['botseat-vnc', 'ticket.mocktoken'],
      password: 'pw',
    );
  }

  @override
  Stream<ffi_vnc.VncStreamEvent> connect({
    required String sessionId,
    required ffi_vnc.VncConnectRequest req,
  }) {
    final c = StreamController<ffi_vnc.VncStreamEvent>();
    active = c;
    Future<void>.microtask(() {
      if (!c.isClosed) {
        c.add(
          const ffi_vnc.VncStreamEvent(
            kind: 'connected',
            width: 1280,
            height: 800,
            desktopName: 'cloud-box',
            recoverable: true,
          ),
        );
      }
    });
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
    unawaited(active?.close());
  }

  @override
  Future<Uint8List?> fetchFallbackFrame(String botId) async => null;

  @override
  Future<Map<String, dynamic>?> fetchScreenStatus(String botId) async =>
      <String, dynamic>{'state': 'ready', 'width': 1280, 'height': 800};

  @override
  Future<void> sendFallbackClick(
    String botId, {
    required String controlId,
    required int generation,
    required int x,
    required int y,
  }) async {}
}

void main() {
  testWidgets(
      'BotComputerViewerScreen keeps top bar, toggles fullscreen, trackpad left-click, direct mode & hybrid ASCII/CJK input',
      (tester) async {
    useViewport(tester, logical: kIphoneProMax);
    final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
    final backend = _LiveMockBackend(controller: controller);
    final transport = _FakeRfbTransport();
    LiveBackendService.attach(controller, backend);
    addTearDown(backend.dispose);

    await pumpScreen(
      tester,
      controller,
      BotComputerViewerScreen(
        botId: 'bot-researcher',
        transportFactory: (_) => transport,
      ),
    );
    await tester.pump();

    // 1. Top title bar & fullscreen button present by default; read-only blocks input
    expect(find.byKey(const ValueKey<String>('computer-viewer-fullscreen-btn')), findsOneWidget);
    expect(find.text('RFB'), findsOneWidget);
    expect(find.byKey(const ValueKey<String>('vnc-virtual-cursor')), findsNothing);
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-canvas')));
    await tester.pump();
    expect(transport.pointers, isEmpty);

    // 2. Acquire takeover -> trackpad cursor appears + RFB session upgrades
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-takeover-btn')));
    await pumpFrames(tester, frames: 4);
    expect(backend.takeoverCalls, <bool>[true]);
    expect(transport.ticketCount, 2);
    expect(find.byKey(const ValueKey<String>('vnc-virtual-cursor')), findsOneWidget);

    // 3. Trackpad single tap sends left-click down then up after hold duration
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-canvas')));
    await tester.pump(const Duration(milliseconds: 110));
    expect(transport.pointers.any((p) => p.$3 == 0x01), isTrue);
    expect(transport.pointers.last.$3, 0);

    // 4. Toggle Trackpad <-> Direct Touch mode, virtual keyboard button & Zoom (lock button removed)
    expect(find.byKey(const ValueKey<String>('computer-viewer-lock-canvas-btn')), findsNothing);
    expect(find.byKey(const ValueKey<String>('computer-viewer-keyboard-btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-mode-btn')));
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-keyboard-btn')));
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-zoom-reset-btn')));
    await tester.pump();
    expect(find.byKey(const ValueKey<String>('vnc-zoom-badge')), findsOneWidget);

    // 5. Hybrid input: pure ASCII goes via RFB KeyEvent, CJK routes to `/screen/actions` type
    await tester.enterText(find.byKey(const ValueKey<String>('computer-viewer-text-input')), 'ab');
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-send-text-btn')));
    await tester.pump();
    expect(transport.keys.any((k) => k.$1 == 0x61 && k.$2), isTrue);
    expect(backend.actions, isEmpty);

    await tester.enterText(find.byKey(const ValueKey<String>('computer-viewer-text-input')), '你好');
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-send-text-btn')));
    await tester.pump();
    expect(backend.actions.any((a) => a['action'] == 'type' && a['text'] == '你好'), isTrue);

    // 6. Enter fullscreen mode & exit cleanly via floating capsule
    await tester.tap(find.byKey(const ValueKey<String>('computer-viewer-fullscreen-btn')));
    await pumpFrames(tester, frames: 4);
    expect(find.byKey(const ValueKey<String>('computer-viewer-fullscreen-root')), findsOneWidget);
    expect(find.byKey(const ValueKey<String>('vnc-floating-capsule')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey<String>('vnc-floating-capsule')));
    await tester.pump();
    await tester.ensureVisible(find.byKey(const ValueKey<String>('vnc-capsule-fullscreen')));
    await tester.tap(find.byKey(const ValueKey<String>('vnc-capsule-fullscreen')));
    await pumpFrames(tester, frames: 4);
    expect(find.byKey(const ValueKey<String>('computer-viewer-fullscreen-root')), findsNothing);
    expect(find.byKey(const ValueKey<String>('computer-viewer-fullscreen-btn')), findsOneWidget);

    await disposeApp(tester, controller);
    expect(backend.takeoverCalls, <bool>[true, false]);
    expect(tester.takeException(), isNull);
  });
}
