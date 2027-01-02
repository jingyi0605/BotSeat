import 'package:flutter/widgets.dart';

/// Pure Dart viewport transform & coordinate mapping controller for the cloud computer canvas
/// (`Spec 014.3` §2.2, §6.1).
///
/// Uses a single geometric source of truth (`renderedRect`) for both painting (`Positioned.fromRect`)
/// and hit-testing / cursor projection so screen <-> remote coordinate mapping has zero transform drift.
class VncViewportController extends ChangeNotifier {
  VncViewportController({
    int remoteWidth = 1280,
    int remoteHeight = 800,
    this.minScale = 1.0,
    this.maxScale = 4.0,
  })  : _remoteWidth = remoteWidth > 0 ? remoteWidth : 1280,
        _remoteHeight = remoteHeight > 0 ? remoteHeight : 800;

  final double minScale;
  final double maxScale;

  int _remoteWidth;
  int _remoteHeight;
  Size _viewportSize = Size.zero;
  double _scale = 1.0;
  Offset _panOffset = Offset.zero;
  bool _locked = false;

  int get remoteWidth => _remoteWidth;
  int get remoteHeight => _remoteHeight;
  Size get viewportSize => _viewportSize;
  double get scale => _scale;
  Offset get panOffset => _panOffset;
  bool get locked => _locked;
  bool get isZoomed => _scale > minScale + 0.01;

  void updateRemoteSize(int width, int height) {
    if (width <= 0 || height <= 0) return;
    if (width == _remoteWidth && height == _remoteHeight) return;
    _remoteWidth = width;
    _remoteHeight = height;
    _panOffset = _clampPan(_panOffset, _scale);
    notifyListeners();
  }

  void updateViewportSize(Size size) {
    if (size == _viewportSize) return;
    _viewportSize = size;
    _panOffset = _clampPan(_panOffset, _scale);
    notifyListeners();
  }

  /// Updates viewport bounds synchronously during layout without triggering `notifyListeners`.
  void syncViewportSizeSilently(Size size) {
    if (size == _viewportSize) return;
    _viewportSize = size;
    _panOffset = _clampPan(_panOffset, _scale);
  }

  /// Base `BoxFit.contain` rectangle at `scale == 1.0` inside [viewportSize].
  Rect get baseImageRect {
    if (_viewportSize.width <= 0 || _viewportSize.height <= 0) {
      return Rect.zero;
    }
    final fitted = applyBoxFit(
      BoxFit.contain,
      Size(_remoteWidth.toDouble(), _remoteHeight.toDouble()),
      _viewportSize,
    );
    return Alignment.center.inscribe(
      fitted.destination,
      Offset.zero & _viewportSize,
    );
  }

  /// Exact rendered rectangle in viewport coordinates under current [scale] and [panOffset].
  Rect get renderedRect {
    final base = baseImageRect;
    if (base.isEmpty) return Rect.zero;
    return Rect.fromCenter(
      center: base.center + _panOffset,
      width: base.width * _scale,
      height: base.height * _scale,
    );
  }

  void setLocked(bool value) {
    if (_locked == value) return;
    _locked = value;
    notifyListeners();
  }

  void toggleLocked() => setLocked(!_locked);

  /// Resets zoom to `1.0x` centered. Works even while locked so user can always recover cleanly.
  void resetZoom() {
    if (_scale == minScale && _panOffset == Offset.zero) return;
    _scale = minScale;
    _panOffset = Offset.zero;
    notifyListeners();
  }

  /// Sets scale anchored at [focalPoint] (in viewport coordinates), preserving the remote pixel
  /// underneath the focal point.
  void zoomAt(double nextScale, Offset focalPoint, {bool force = false}) {
    if (_locked && !force) return;
    final base = baseImageRect;
    if (base.isEmpty) return;

    final clampedScale = nextScale.clamp(minScale, maxScale);
    final currentRect = renderedRect;
    final nx = (focalPoint.dx - currentRect.left) / currentRect.width;
    final ny = (focalPoint.dy - currentRect.top) / currentRect.height;

    final newW = base.width * clampedScale;
    final newH = base.height * clampedScale;
    final newCenterX = focalPoint.dx + (0.5 - nx) * newW;
    final newCenterY = focalPoint.dy + (0.5 - ny) * newH;
    final rawPan = Offset(newCenterX - base.center.dx, newCenterY - base.center.dy);

    _scale = clampedScale;
    _panOffset = _clampPan(rawPan, clampedScale);
    notifyListeners();
  }

  /// Applies an incremental viewport pan delta (ignored when locked or not zoomed).
  void panBy(Offset delta, {bool force = false}) {
    if ((_locked && !force) || delta == Offset.zero) return;
    final next = _clampPan(_panOffset + delta, _scale);
    if (next == _panOffset) return;
    _panOffset = next;
    notifyListeners();
  }

  /// Smooth Pan-and-Scan: when zoomed in and unlocked, nudges the viewport so [remoteCursor]
  /// stays at least [edgeMargin] logical pixels inside the visible viewport edges.
  void followRemoteCursor(Offset remoteCursor, {double edgeMargin = 28.0}) {
    if (_locked || !isZoomed || _viewportSize.isEmpty) return;
    final screenPos = remoteToScreen(remoteCursor);
    final marginX = edgeMargin.clamp(0.0, _viewportSize.width * 0.25);
    final marginY = edgeMargin.clamp(0.0, _viewportSize.height * 0.25);

    double dx = 0;
    double dy = 0;
    if (screenPos.dx < marginX) {
      dx = marginX - screenPos.dx;
    } else if (screenPos.dx > _viewportSize.width - marginX) {
      dx = (_viewportSize.width - marginX) - screenPos.dx;
    }
    if (screenPos.dy < marginY) {
      dy = marginY - screenPos.dy;
    } else if (screenPos.dy > _viewportSize.height - marginY) {
      dy = (_viewportSize.height - marginY) - screenPos.dy;
    }
    if (dx != 0 || dy != 0) {
      panBy(Offset(dx, dy));
    }
  }

  /// Maps a point in viewport coordinates to remote desktop coordinates `[0, W-1] x [0, H-1]`.
  /// Returns `null` when [clampToBounds] is `false` and the point falls on letterbox padding.
  Offset? screenToRemote(Offset screenPoint, {bool clampToBounds = false}) {
    final rect = renderedRect;
    if (rect.isEmpty || rect.width <= 0 || rect.height <= 0) return null;
    if (!clampToBounds && !rect.contains(screenPoint)) return null;

    final nx = ((screenPoint.dx - rect.left) / rect.width).clamp(0.0, 1.0);
    final ny = ((screenPoint.dy - rect.top) / rect.height).clamp(0.0, 1.0);
    return Offset(
      (nx * (_remoteWidth - 1)).clamp(0.0, (_remoteWidth - 1).toDouble()),
      (ny * (_remoteHeight - 1)).clamp(0.0, (_remoteHeight - 1).toDouble()),
    );
  }

  /// Projects a remote desktop pixel coordinate to viewport coordinates.
  Offset remoteToScreen(Offset remotePoint) {
    final rect = renderedRect;
    if (rect.isEmpty) return Offset.zero;
    final nx = _remoteWidth <= 1
        ? 0.0
        : (remotePoint.dx / (_remoteWidth - 1)).clamp(0.0, 1.0);
    final ny = _remoteHeight <= 1
        ? 0.0
        : (remotePoint.dy / (_remoteHeight - 1)).clamp(0.0, 1.0);
    return Offset(
      rect.left + nx * rect.width,
      rect.top + ny * rect.height,
    );
  }

  /// Returns the remote desktop coordinate at the center of the current visible viewport.
  Offset get visibleRemoteCenter {
    if (_viewportSize.isEmpty) {
      return Offset((_remoteWidth - 1) / 2.0, (_remoteHeight - 1) / 2.0);
    }
    return screenToRemote(
          Offset(_viewportSize.width / 2.0, _viewportSize.height / 2.0),
          clampToBounds: true,
        ) ??
        Offset((_remoteWidth - 1) / 2.0, (_remoteHeight - 1) / 2.0);
  }

  Offset _clampPan(Offset raw, double targetScale) {
    final base = baseImageRect;
    if (base.isEmpty || _viewportSize.isEmpty) return Offset.zero;
    final scaledW = base.width * targetScale;
    final scaledH = base.height * targetScale;
    final maxDx = scaledW > _viewportSize.width ? (scaledW - _viewportSize.width) / 2.0 : 0.0;
    final maxDy = scaledH > _viewportSize.height ? (scaledH - _viewportSize.height) / 2.0 : 0.0;
    return Offset(
      raw.dx.clamp(-maxDx, maxDx),
      raw.dy.clamp(-maxDy, maxDy),
    );
  }
}
