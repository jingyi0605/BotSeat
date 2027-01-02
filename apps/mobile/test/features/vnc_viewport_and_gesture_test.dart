import 'package:botseat_mobile/features/computer/vnc_gesture_engine.dart';
import 'package:botseat_mobile/features/computer/vnc_viewport_controller.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('VncViewportController', () {
    test('maintains <= 1px round-trip accuracy across arbitrary zoom & pan', () {
      final vp = VncViewportController(remoteWidth: 1280, remoteHeight: 800);
      vp.updateViewportSize(const Size(390, 600));

      vp.zoomAt(2.75, const Offset(210, 320));
      vp.panBy(const Offset(-45, 30));

      for (final sample in const <Offset>[
        Offset(0, 0),
        Offset(640, 400),
        Offset(1279, 799),
        Offset(312, 588),
      ]) {
        final screen = vp.remoteToScreen(sample);
        final back = vp.screenToRemote(screen, clampToBounds: true)!;
        expect((back.dx - sample.dx).abs(), lessThanOrEqualTo(1.0));
        expect((back.dy - sample.dy).abs(), lessThanOrEqualTo(1.0));
      }
    });

    test('canvas lock freezes zoom and pan while resetZoom recovers cleanly', () {
      final vp = VncViewportController(remoteWidth: 1280, remoteHeight: 800);
      vp.updateViewportSize(const Size(400, 300));

      vp.zoomAt(2.0, const Offset(200, 150));
      expect(vp.scale, closeTo(2.0, 0.001));

      vp.setLocked(true);
      vp.zoomAt(3.5, const Offset(200, 150));
      vp.panBy(const Offset(50, 50));
      expect(vp.scale, closeTo(2.0, 0.001));

      vp.resetZoom();
      expect(vp.scale, 1.0);
      expect(vp.panOffset, Offset.zero);
    });

    test('Pan-and-Scan nudges viewport when zoomed cursor approaches edge', () {
      final vp = VncViewportController(remoteWidth: 1280, remoteHeight: 800);
      vp.updateViewportSize(const Size(400, 250));
      vp.zoomAt(2.0, const Offset(200, 125));
      expect(vp.panOffset, Offset.zero);

      // Push cursor to far right remote edge; viewport should pan left (negative dx) to reveal it.
      vp.followRemoteCursor(const Offset(1270, 400), edgeMargin: 28);
      expect(vp.panOffset.dx, lessThan(0));
    });
  });

  group('VncGestureEngine', () {
    test('adaptive gain increases monotonically with speed and damps when zoomed', () {
      final slow = VncGestureEngine.computeAdaptiveGain(2.0);
      final med = VncGestureEngine.computeAdaptiveGain(12.0);
      final fast = VncGestureEngine.computeAdaptiveGain(35.0);
      final zoomedSlow = VncGestureEngine.computeAdaptiveGain(2.0, zoomScale: 4.0);

      expect(slow, closeTo(0.75, 0.001));
      expect(med, greaterThan(slow));
      expect(fast, greaterThan(med));
      expect(zoomedSlow, lessThan(slow));
    });

    test('strictly drops all remote pointer events in read-only mode', () {
      final vp = VncViewportController(remoteWidth: 1280, remoteHeight: 800)
        ..updateViewportSize(const Size(400, 250));
      final emitted = <(int, int, int)>[];
      final engine = VncGestureEngine(
        viewport: vp,
        onEmitPointer: (x, y, m) => emitted.add((x, y, m)),
        moveThrottleInterval: Duration.zero,
        clickHoldDuration: Duration.zero,
      );

      engine.handlePointerDown(const PointerDownEvent(pointer: 1, position: Offset(100, 100)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 1, position: Offset(100, 100)));
      engine.sendLeftClick();
      engine.sendRightClick();
      engine.sendWheelStep(dy: 1);

      expect(emitted, isEmpty);
      engine.dispose();
    });

    test('trackpad tap (even with 10dp thumb jitter), drag, two-finger right-click, scroll, and pinch work', () {
      final vp = VncViewportController(remoteWidth: 1280, remoteHeight: 800)
        ..updateViewportSize(const Size(400, 250));
      final emitted = <(int, int, int)>[];
      final engine = VncGestureEngine(
        viewport: vp,
        onEmitPointer: (x, y, m) => emitted.add((x, y, m)),
        moveThrottleInterval: Duration.zero,
        clickHoldDuration: Duration.zero,
      )..setControlling(true);

      // 1. Single tap with realistic 10dp thumb jitter still fires left click (down then up)
      engine.handlePointerDown(const PointerDownEvent(pointer: 1, position: Offset(100, 100)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 1, position: Offset(108, 106)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 1, position: Offset(108, 106)));
      expect(emitted.map((e) => e.$3).toList(), <int>[RfbMouseButton.left, 0]);
      emitted.clear();

      // 2. Single-finger drag past 16dp slop moves cursor
      final startX = engine.cursorX;
      engine.handlePointerDown(const PointerDownEvent(pointer: 2, position: Offset(100, 100)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 2, position: Offset(130, 100)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 2, position: Offset(130, 100)));
      expect(engine.cursorX, greaterThan(startX));
      expect(emitted.last.$3, 0);
      emitted.clear();

      // 3. Two-finger tap -> right click
      engine.handlePointerDown(const PointerDownEvent(pointer: 3, position: Offset(100, 100)));
      engine.handlePointerDown(const PointerDownEvent(pointer: 4, position: Offset(140, 100)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 3, position: Offset(100, 100)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 4, position: Offset(140, 100)));
      expect(emitted.map((e) => e.$3).toList(), <int>[RfbMouseButton.right, 0]);
      emitted.clear();

      // 4. Two-finger vertical slide -> wheel pulse
      engine.handlePointerDown(const PointerDownEvent(pointer: 5, position: Offset(100, 100)));
      engine.handlePointerDown(const PointerDownEvent(pointer: 6, position: Offset(140, 100)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 5, position: Offset(100, 130)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 6, position: Offset(140, 130)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 5, position: Offset(100, 130)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 6, position: Offset(140, 130)));
      expect(emitted.any((e) => e.$3 == RfbMouseButton.wheelUp), isTrue);
      emitted.clear();

      // 5. Two-finger pinch zoom scales viewport without emitting wheel clicks
      engine.handlePointerDown(const PointerDownEvent(pointer: 7, position: Offset(100, 100)));
      engine.handlePointerDown(const PointerDownEvent(pointer: 8, position: Offset(140, 100)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 7, position: Offset(70, 100)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 8, position: Offset(170, 100)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 7, position: Offset(40, 100)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 8, position: Offset(200, 100)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 7, position: Offset(40, 100)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 8, position: Offset(200, 100)));
      expect(vp.scale, greaterThan(1.4));
      expect(emitted, isEmpty);

      // 5b. When zoomed in trackpad mode, two-finger parallel drag pans viewport without scrolling
      final panBefore = vp.panOffset;
      engine.handlePointerDown(const PointerDownEvent(pointer: 11, position: Offset(150, 120)));
      engine.handlePointerDown(const PointerDownEvent(pointer: 12, position: Offset(190, 120)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 11, position: Offset(110, 120)));
      engine.handlePointerMove(const PointerMoveEvent(pointer: 12, position: Offset(150, 120)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 11, position: Offset(110, 120)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 12, position: Offset(150, 120)));
      expect(vp.panOffset, isNot(panBefore));
      expect(emitted, isEmpty);

      engine.dispose();
    });

    test('clickHoldDuration holds left button down before releasing and preserves rapid double-clicks',
        () async {
      final vp = VncViewportController(remoteWidth: 1280, remoteHeight: 800)
        ..updateViewportSize(const Size(400, 250));
      final emitted = <(int, int, int)>[];
      final engine = VncGestureEngine(
        viewport: vp,
        onEmitPointer: (x, y, m) => emitted.add((x, y, m)),
        moveThrottleInterval: Duration.zero,
        clickHoldDuration: const Duration(milliseconds: 35),
      )..setControlling(true);

      engine.sendLeftClick();
      // Immediately after tap, left button is held down (not yet released at 0ms).
      expect(emitted.map((e) => e.$3).toList(), <int>[RfbMouseButton.left]);
      expect(engine.isLeftPressed, isTrue);

      // A rapid second tap flushes release of tap 1 before pressing tap 2.
      engine.sendLeftClick();
      expect(emitted.map((e) => e.$3).toList(), <int>[RfbMouseButton.left, 0, RfbMouseButton.left]);

      await Future<void>.delayed(const Duration(milliseconds: 50));
      expect(emitted.map((e) => e.$3).toList(), <int>[
        RfbMouseButton.left,
        0,
        RfbMouseButton.left,
        0,
      ]);
      expect(engine.isLeftPressed, isFalse);

      engine.dispose();
    });

    test('direct touch mode maps exact tap coordinates', () {
      final vp = VncViewportController(remoteWidth: 1280, remoteHeight: 800)
        ..updateViewportSize(const Size(640, 400));
      final emitted = <(int, int, int)>[];
      final engine = VncGestureEngine(
        viewport: vp,
        onEmitPointer: (x, y, m) => emitted.add((x, y, m)),
        moveThrottleInterval: Duration.zero,
        clickHoldDuration: Duration.zero,
      )
        ..setControlling(true)
        ..setMode(VncInteractionMode.directTouch);

      // Tap center (320, 200) on 640x400 -> ~(640, 400)
      engine.handlePointerDown(const PointerDownEvent(pointer: 10, position: Offset(320, 200)));
      engine.handlePointerUp(const PointerUpEvent(pointer: 10, position: Offset(320, 200)));
      expect(emitted.length, 2);
      expect((emitted[0].$1 - 640).abs(), lessThanOrEqualTo(1));
      expect((emitted[0].$2 - 400).abs(), lessThanOrEqualTo(1));
      expect(emitted[0].$3, RfbMouseButton.left);
      expect(emitted[1].$3, 0);
      engine.dispose();
    });
  });
}
