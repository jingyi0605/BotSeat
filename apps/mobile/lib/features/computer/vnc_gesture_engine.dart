import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

import 'vnc_viewport_controller.dart';

enum VncInteractionMode { trackpad, directTouch }

/// Standard RFB button mask bits (RFC 6143 §7.5.5).
abstract final class RfbMouseButton {
  static const int left = 0x01;
  static const int middle = 0x02;
  static const int right = 0x04;
  static const int wheelUp = 0x08;
  static const int wheelDown = 0x10;
  static const int wheelLeft = 0x20;
  static const int wheelRight = 0x40;
}

typedef VncPointerEmitter = void Function(int x, int y, int buttonMask);
typedef VncHapticEmitter = void Function(VncGestureHaptic kind);

enum VncGestureHaptic { lightTap, mediumImpact, selection }

enum _TwoFingerAction { undecided, pinchZoom, scroll }

/// RustDesk / Vento-inspired gesture & virtual cursor controller (`Spec 014.3` §2.3.3, §6.2).
///
/// Serves as the single source of truth for remote cursor coordinates, button bitmask,
/// ToDesk-style drag lock, adaptive trackpad acceleration, two-finger right-click / scroll /
/// pinch-to-zoom, direct-touch mode, and 16ms pointer-move coalescing.
class VncGestureEngine extends ChangeNotifier {
  VncGestureEngine({
    required this.viewport,
    required this.onEmitPointer,
    this.onHaptic,
    this.moveThrottleInterval = const Duration(milliseconds: 40),
    this.longPressDuration = const Duration(milliseconds: 450),
    this.clickHoldDuration = const Duration(milliseconds: 80),
  }) {
    _cursor = Offset(
      (viewport.remoteWidth - 1) / 2.0,
      (viewport.remoteHeight - 1) / 2.0,
    );
  }

  final VncViewportController viewport;
  final VncPointerEmitter onEmitPointer;
  final VncHapticEmitter? onHaptic;
  final Duration moveThrottleInterval;
  final Duration longPressDuration;

  /// Realistic press-to-release hold duration for synthetic taps so `x11vnc` (`-wait 10`)
  /// and X11/GTK/Chromium widgets never coalesce or ignore a 0ms down+up pair.
  final Duration clickHoldDuration;

  static const double _tapSlop = 16.0;
  static const double _scrollStepPx = 18.0;
  static const Duration _tapMaxDuration = Duration(milliseconds: 360);
  static const Duration _doubleTapDragWindow = Duration(milliseconds: 320);

  VncInteractionMode _mode = VncInteractionMode.trackpad;
  double _sensitivity = 1.0;
  bool _controlling = false;
  int _heldButtons = 0;
  int _pulsingButton = 0;
  bool _clickVisualActive = false;
  Timer? _clickReleaseTimer;
  Timer? _clickVisualTimer;
  Offset _cursor = Offset.zero;

  // Pointer tracking state
  final Map<int, Offset> _pointers = <int, Offset>{};
  int? _primaryPointer;
  Offset _primaryDownPos = Offset.zero;
  Offset? _primaryDownRemote;
  DateTime? _primaryDownTime;
  bool _primaryMovedPastSlop = false;
  bool _doubleTapDragging = false;
  bool _directDragging = false;
  bool _directLongPressFired = false;
  Timer? _directLongPressTimer;
  DateTime? _lastSingleTapTime;
  Offset? _lastSingleTapPos;

  // Two-finger tracking state
  bool _hadMultiTouch = false;
  _TwoFingerAction _twoFingerAction = _TwoFingerAction.undecided;
  DateTime? _twoFingerDownTime;
  double _twoFingerInitialSpan = 0;
  double _twoFingerStartScale = 1.0;
  Offset _twoFingerInitialMid = Offset.zero;
  Offset _twoFingerPrevMid = Offset.zero;
  double _scrollAccumX = 0;
  double _scrollAccumY = 0;

  // 16ms pointer-move coalescing
  DateTime? _lastMoveSentAt;
  Timer? _pendingMoveTimer;
  bool _hasPendingMove = false;

  VncInteractionMode get mode => _mode;
  double get sensitivity => _sensitivity;
  bool get controlling => _controlling;
  bool get isLeftPressed => ((_heldButtons | _pulsingButton) & RfbMouseButton.left) != 0;
  bool get isClickPulseVisual => _clickVisualActive;
  bool get isDragging => _doubleTapDragging || _directDragging;
  Offset get cursor => _cursor;

  int get cursorX => _cursor.dx.round().clamp(0, math.max(0, viewport.remoteWidth - 1));
  int get cursorY => _cursor.dy.round().clamp(0, math.max(0, viewport.remoteHeight - 1));

  void setControlling(bool value) {
    if (_controlling == value) return;
    if (!value) {
      releaseAllButtons(emitIfActive: true);
    }
    _controlling = value;
    if (value) {
      // Place cursor cleanly in the visible area on takeover start.
      _cursor = viewport.visibleRemoteCenter;
    }
    notifyListeners();
  }

  void setMode(VncInteractionMode next) {
    if (_mode == next) return;
    if (_doubleTapDragging || _directDragging) {
      releaseAllButtons(emitIfActive: _controlling);
    }
    _mode = next;
    notifyListeners();
  }

  void toggleMode() {
    setMode(
      _mode == VncInteractionMode.trackpad
          ? VncInteractionMode.directTouch
          : VncInteractionMode.trackpad,
    );
  }

  void setSensitivity(double value) {
    final next = value.clamp(0.5, 2.0);
    if (_sensitivity == next) return;
    _sensitivity = next;
    notifyListeners();
  }

  void clampCursorToRemoteBounds() {
    final clamped = Offset(
      _cursor.dx.clamp(0.0, math.max(0.0, viewport.remoteWidth - 1.0)),
      _cursor.dy.clamp(0.0, math.max(0.0, viewport.remoteHeight - 1.0)),
    );
    if (clamped != _cursor) {
      _cursor = clamped;
      notifyListeners();
    }
  }

  /// Vento-style adaptive acceleration curve: fine pixel precision on slow drags,
  /// fast screen traversal on quick flicks, automatically scaled down slightly when zoomed in.
  @visibleForTesting
  static double computeAdaptiveGain(double deltaPx, {double sensitivity = 1.0, double zoomScale = 1.0}) {
    final double baseGain;
    if (deltaPx < 4.0) {
      baseGain = 0.75;
    } else if (deltaPx < 18.0) {
      baseGain = 0.75 + ((deltaPx - 4.0) / 14.0) * 0.70;
    } else {
      baseGain = (1.45 + ((deltaPx - 18.0) / 24.0) * 0.95).clamp(1.45, 2.40);
    }
    final zoomDamping = zoomScale > 1.0 ? (1.0 / math.sqrt(zoomScale)) : 1.0;
    return baseGain * sensitivity * zoomDamping;
  }

  // --- Raw pointer entry points (wired to Listener on the canvas) ---

  void handlePointerDown(PointerDownEvent event) {
    _pointers[event.pointer] = event.localPosition;

    if (_pointers.length == 1) {
      _hadMultiTouch = false;
      _twoFingerAction = _TwoFingerAction.undecided;
      _primaryPointer = event.pointer;
      _primaryDownPos = event.localPosition;
      _primaryDownRemote = null;
      _primaryDownTime = DateTime.now();
      _primaryMovedPastSlop = false;
      _doubleTapDragging = false;
      _directDragging = false;
      _directLongPressFired = false;

      if (_mode == VncInteractionMode.directTouch && _controlling) {
        final mapped = viewport.screenToRemote(event.localPosition);
        if (mapped != null) {
          _primaryDownRemote = mapped;
          _cursor = mapped;
          notifyListeners();
          _scheduleDirectLongPress();
        }
      }
    } else if (_pointers.length == 2) {
      _cancelDirectLongPress();
      if (_doubleTapDragging || _directDragging) {
        _setButtonMask(0);
        _doubleTapDragging = false;
        _directDragging = false;
      }
      _hadMultiTouch = true;
      _twoFingerAction = _TwoFingerAction.undecided;
      _twoFingerDownTime = DateTime.now();
      final pts = _pointers.values.toList(growable: false);
      _twoFingerInitialSpan = math.max(1.0, (pts[0] - pts[1]).distance);
      _twoFingerStartScale = viewport.scale;
      _twoFingerInitialMid = (pts[0] + pts[1]) / 2.0;
      _twoFingerPrevMid = _twoFingerInitialMid;
      _scrollAccumX = 0;
      _scrollAccumY = 0;
    }
  }

  void handlePointerMove(PointerMoveEvent event) {
    final prev = _pointers[event.pointer];
    if (prev == null) return;
    _pointers[event.pointer] = event.localPosition;

    if (_pointers.length >= 2) {
      _handleTwoFingerMove();
      return;
    }

    if (_hadMultiTouch || event.pointer != _primaryPointer) return;
    final delta = event.localPosition - prev;
    if (delta == Offset.zero) return;

    final distFromDown = (event.localPosition - _primaryDownPos).distance;
    if (!_primaryMovedPastSlop && distFromDown >= _tapSlop) {
      _primaryMovedPastSlop = true;
      _cancelDirectLongPress();

      if (_controlling && _mode == VncInteractionMode.trackpad) {
        final now = DateTime.now();
        final isDoubleTapDrag = _lastSingleTapTime != null &&
            _lastSingleTapPos != null &&
            now.difference(_lastSingleTapTime!) <= _doubleTapDragWindow &&
            (_primaryDownPos - _lastSingleTapPos!).distance <= 28.0;
        if (isDoubleTapDrag) {
          _doubleTapDragging = true;
          _lastSingleTapTime = null;
          _setButtonMask(_heldButtons | RfbMouseButton.left);
          onHaptic?.call(VncGestureHaptic.selection);
        }
      } else if (_controlling && _mode == VncInteractionMode.directTouch) {
        // Anchor drag press at the exact initial touch coordinate; ignore touches that began on letterbox padding.
        final startRemote = _primaryDownRemote;
        if (startRemote != null) {
          _directDragging = true;
          _cursor = startRemote;
          _setButtonMask(_heldButtons | RfbMouseButton.left);
        }
      }
    }

    if (!_primaryMovedPastSlop) return;

    // Read-only mode: never emit remote input, allow single-finger panning when zoomed in.
    if (!_controlling) {
      if (viewport.isZoomed) {
        viewport.panBy(delta);
      }
      return;
    }

    if (_mode == VncInteractionMode.trackpad) {
      _moveTrackpadCursor(delta);
    } else if (_directDragging) {
      final mapped = viewport.screenToRemote(event.localPosition, clampToBounds: true);
      if (mapped != null) {
        _cursor = mapped;
        viewport.followRemoteCursor(_cursor);
        notifyListeners();
        _emitPointerMoveThrottled();
      }
    }
  }

  void handlePointerUp(PointerUpEvent event) {
    _pointers.remove(event.pointer);
    _cancelDirectLongPress();

    if (_hadMultiTouch) {
      if (_pointers.isEmpty) {
        final elapsed = _twoFingerDownTime == null
            ? const Duration(seconds: 1)
            : DateTime.now().difference(_twoFingerDownTime!);
        if (_controlling &&
            _twoFingerAction == _TwoFingerAction.undecided &&
            elapsed <= const Duration(milliseconds: 320)) {
          sendRightClick();
        }
        _hadMultiTouch = false;
        _twoFingerAction = _TwoFingerAction.undecided;
      }
      return;
    }

    if (event.pointer != _primaryPointer) return;
    _primaryPointer = null;

    if (!_controlling) return;

    if (_doubleTapDragging || _directDragging) {
      _doubleTapDragging = false;
      _directDragging = false;
      _setButtonMask(_heldButtons & ~RfbMouseButton.left);
      return;
    }

    if (_directLongPressFired) {
      _directLongPressFired = false;
      return;
    }

    final elapsed = _primaryDownTime == null
        ? const Duration(seconds: 1)
        : DateTime.now().difference(_primaryDownTime!);

    if (!_primaryMovedPastSlop && elapsed <= _tapMaxDuration) {
      if (_mode == VncInteractionMode.directTouch) {
        final mapped = _primaryDownRemote ?? viewport.screenToRemote(event.localPosition);
        if (mapped == null) return;
        _cursor = mapped;
        notifyListeners();
      } else {
        _lastSingleTapTime = DateTime.now();
        _lastSingleTapPos = _primaryDownPos;
      }
      sendLeftClick();
    } else if (kDebugMode) {
      debugPrint(
        '[VncGesture] tap skipped: moved=$_primaryMovedPastSlop elapsed=${elapsed.inMilliseconds}ms dist=${(event.localPosition - _primaryDownPos).distance.toStringAsFixed(1)}',
      );
    }
  }

  void handlePointerCancel(PointerCancelEvent event) {
    _pointers.remove(event.pointer);
    _cancelDirectLongPress();
    if (_pointers.isEmpty) {
      _primaryPointer = null;
      _hadMultiTouch = false;
      _twoFingerAction = _TwoFingerAction.undecided;
      if (_doubleTapDragging || _directDragging) {
        _doubleTapDragging = false;
        _directDragging = false;
        _setButtonMask(_heldButtons & ~RfbMouseButton.left);
      }
    }
  }

  void _handleTwoFingerMove() {
    if (_pointers.length < 2) return;
    final pts = _pointers.values.take(2).toList(growable: false);
    final span = math.max(1.0, (pts[0] - pts[1]).distance);
    final mid = (pts[0] + pts[1]) / 2.0;
    final midDelta = mid - _twoFingerPrevMid;
    _twoFingerPrevMid = mid;

    final spanDelta = (span - _twoFingerInitialSpan).abs();
    final totalMidDist = (mid - _twoFingerInitialMid).distance;

    if (_twoFingerAction == _TwoFingerAction.undecided) {
      if (!viewport.locked && spanDelta >= 14.0 && spanDelta >= totalMidDist * 0.85) {
        _twoFingerAction = _TwoFingerAction.pinchZoom;
        // Re-anchor span/scale at engagement point so zoom starts smoothly without an initial jump.
        _twoFingerInitialSpan = span;
        _twoFingerStartScale = viewport.scale;
      } else if (totalMidDist >= 14.0) {
        if (!_controlling || (viewport.isZoomed && !viewport.locked)) {
          _twoFingerAction = _TwoFingerAction.pinchZoom;
          _twoFingerInitialSpan = span;
          _twoFingerStartScale = viewport.scale;
        } else {
          _twoFingerAction = _TwoFingerAction.scroll;
        }
      }
    }

    if (_twoFingerAction == _TwoFingerAction.pinchZoom) {
      if (!viewport.locked) {
        final ratio = span / math.max(1.0, _twoFingerInitialSpan);
        viewport.panBy(midDelta);
        viewport.zoomAt(_twoFingerStartScale * ratio, mid);
      }
    } else if (_twoFingerAction == _TwoFingerAction.scroll && _controlling) {
      _scrollAccumX += midDelta.dx;
      _scrollAccumY += midDelta.dy;
      while (_scrollAccumY.abs() >= _scrollStepPx) {
        final step = _scrollAccumY > 0 ? 1 : -1;
        _scrollAccumY -= step * _scrollStepPx;
        // Natural scrolling: dragging fingers down scrolls content down (wheelUp) or up.
        sendWheelStep(dy: step);
      }
      while (_scrollAccumX.abs() >= _scrollStepPx) {
        final step = _scrollAccumX > 0 ? 1 : -1;
        _scrollAccumX -= step * _scrollStepPx;
        sendWheelStep(dx: step);
      }
    }
  }

  void _moveTrackpadCursor(Offset delta) {
    final baseRect = viewport.baseImageRect;
    final scaleToRemote = baseRect.width > 0
        ? (viewport.remoteWidth / baseRect.width)
        : 1.5;
    final gain = computeAdaptiveGain(
      delta.distance,
      sensitivity: _sensitivity,
      zoomScale: viewport.scale,
    );
    final nextX = (_cursor.dx + delta.dx * scaleToRemote * gain)
        .clamp(0.0, math.max(0.0, viewport.remoteWidth - 1.0))
        .toDouble();
    final nextY = (_cursor.dy + delta.dy * scaleToRemote * gain)
        .clamp(0.0, math.max(0.0, viewport.remoteHeight - 1.0))
        .toDouble();
    _cursor = Offset(nextX, nextY);
    viewport.followRemoteCursor(_cursor);
    notifyListeners();
    _emitPointerMoveThrottled();
  }

  void _scheduleDirectLongPress() {
    _cancelDirectLongPress();
    _directLongPressTimer = Timer(longPressDuration, () {
      if (!_controlling || _primaryPointer == null || _primaryMovedPastSlop || _hadMultiTouch) {
        return;
      }
      _directLongPressFired = true;
      sendRightClick();
    });
  }

  void _cancelDirectLongPress() {
    _directLongPressTimer?.cancel();
    _directLongPressTimer = null;
  }

  // --- Programmatic click & wheel APIs ---

  void _completePendingClickPulse({required bool emit}) {
    _clickReleaseTimer?.cancel();
    _clickReleaseTimer = null;
    if (_pulsingButton != 0) {
      _pulsingButton = 0;
      if (emit && _controlling) {
        _flushImmediate(_heldButtons);
      }
      notifyListeners();
    }
  }

  void _emitClickPulse(int buttonBit, VncGestureHaptic haptic) {
    if (!_controlling) return;
    // Finish any prior click pulse cleanly before starting a new press (preserves crisp double-clicks).
    _completePendingClickPulse(emit: true);

    if (kDebugMode) {
      debugPrint(
        '[VncGesture] click bit=$buttonBit at ($cursorX, $cursorY) mode=$_mode hold=${clickHoldDuration.inMilliseconds}ms',
      );
    }

    if (clickHoldDuration == Duration.zero) {
      _flushImmediate(_heldButtons | buttonBit);
      _flushImmediate(_heldButtons & ~buttonBit);
      onHaptic?.call(haptic);
      return;
    }

    _pulsingButton = buttonBit;
    _clickVisualActive = true;
    _clickVisualTimer?.cancel();
    _clickVisualTimer = Timer(const Duration(milliseconds: 180), () {
      _clickVisualTimer = null;
      if (_clickVisualActive) {
        _clickVisualActive = false;
        notifyListeners();
      }
    });

    // Ensure remote cursor coordinates are synced cleanly before pressing, then hold for
    // `clickHoldDuration` so ScreenVncProxy's async auth checks & x11vnc never collapse the click.
    if (_hasPendingMove) {
      _flushImmediate(_heldButtons);
    }
    _flushImmediate(_heldButtons | buttonBit);
    onHaptic?.call(haptic);
    notifyListeners();

    _clickReleaseTimer = Timer(clickHoldDuration, () {
      _clickReleaseTimer = null;
      if (_pulsingButton != 0) {
        _pulsingButton = 0;
        if (_controlling) {
          _flushImmediate(_heldButtons);
        }
        notifyListeners();
      }
    });
  }

  void sendLeftClick() => _emitClickPulse(RfbMouseButton.left, VncGestureHaptic.lightTap);

  void sendRightClick() => _emitClickPulse(RfbMouseButton.right, VncGestureHaptic.mediumImpact);

  /// Sends a single discrete wheel pulse (`dy > 0` = wheelUp, `dy < 0` = wheelDown,
  /// `dx > 0` = wheelLeft, `dx < 0` = wheelRight).
  void sendWheelStep({int dy = 0, int dx = 0}) {
    if (!_controlling) return;
    int wheelBit = 0;
    if (dy > 0) {
      wheelBit = RfbMouseButton.wheelUp;
    } else if (dy < 0) {
      wheelBit = RfbMouseButton.wheelDown;
    } else if (dx > 0) {
      wheelBit = RfbMouseButton.wheelLeft;
    } else if (dx < 0) {
      wheelBit = RfbMouseButton.wheelRight;
    }
    if (wheelBit == 0) return;
    _flushImmediate(_heldButtons | wheelBit);
    _flushImmediate(_heldButtons);
  }

  /// Releases all pressed mouse buttons (mandatory on release, preemption, or dispose).
  void releaseAllButtons({bool emitIfActive = true}) {
    _cancelDirectLongPress();
    _clickReleaseTimer?.cancel();
    _clickReleaseTimer = null;
    _clickVisualTimer?.cancel();
    _clickVisualTimer = null;
    _clickVisualActive = false;
    _pendingMoveTimer?.cancel();
    _pendingMoveTimer = null;
    _hasPendingMove = false;
    final hadAny =
        _heldButtons != 0 || _pulsingButton != 0 || _doubleTapDragging || _directDragging;
    _heldButtons = 0;
    _pulsingButton = 0;
    _doubleTapDragging = false;
    _directDragging = false;
    if (hadAny && emitIfActive && _controlling) {
      onEmitPointer(cursorX, cursorY, 0);
    }
    if (hadAny) notifyListeners();
  }

  void _setButtonMask(int nextMask) {
    _clickReleaseTimer?.cancel();
    _clickReleaseTimer = null;
    _pulsingButton = 0;
    _heldButtons = nextMask;
    if (_controlling) {
      _flushImmediate(_heldButtons);
    }
    notifyListeners();
  }

  void _flushImmediate(int mask) {
    _pendingMoveTimer?.cancel();
    _pendingMoveTimer = null;
    _hasPendingMove = false;
    _lastMoveSentAt = DateTime.now();
    onEmitPointer(cursorX, cursorY, mask);
  }

  void _emitPointerMoveThrottled() {
    if (!_controlling) return;
    final now = DateTime.now();
    if (moveThrottleInterval == Duration.zero ||
        _lastMoveSentAt == null ||
        now.difference(_lastMoveSentAt!) >= moveThrottleInterval) {
      _flushImmediate(_heldButtons | _pulsingButton);
      return;
    }
    _hasPendingMove = true;
    if (_pendingMoveTimer == null) {
      final remaining = moveThrottleInterval - now.difference(_lastMoveSentAt!);
      _pendingMoveTimer = Timer(remaining, () {
        _pendingMoveTimer = null;
        if (_hasPendingMove && _controlling) {
          _flushImmediate(_heldButtons | _pulsingButton);
        }
      });
    }
  }

  @override
  void dispose() {
    _cancelDirectLongPress();
    _clickReleaseTimer?.cancel();
    _clickVisualTimer?.cancel();
    _pendingMoveTimer?.cancel();
    super.dispose();
  }
}
