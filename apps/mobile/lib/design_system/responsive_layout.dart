import 'dart:math' as math;

import 'package:flutter/widgets.dart';

/// Viewport width categories driving mobile vs desktop-style tablet layouts.
///
/// Always driven by live logical viewport width so iPadOS Split View, Slide Over,
/// Stage Manager resizing, rotation, and Android foldables adapt seamlessly.
enum ViewportClass {
  /// `< 768pt`: phones, iPad Slide Over, narrow 1/3 Split View.
  compact,

  /// `768pt <= width < 1024pt`: iPad portrait, iPad Mini landscape, 2/3 Split View.
  medium,

  /// `>= 1024pt`: iPad 11"/12.9"/13" landscape, 12.9"/13" portrait, wide Stage Manager.
  expanded,
}

/// Immutable responsive layout metrics derived from the current viewport size.
@immutable
class BotSeatLayoutMetrics {
  const BotSeatLayoutMetrics({required this.viewportSize});

  /// Logical width where desktop-style tablet shell activates.
  static const double kMediumBreakpoint = 768.0;

  /// Logical width where wide three-pane layout may dock both sidebars.
  static const double kExpandedBreakpoint = 1024.0;

  /// Minimum center canvas width required before docking the left sidebar.
  static const double kMinMainWidthForDockedSidebar = 480.0;

  /// Minimum center canvas width required before docking the right inspector.
  ///
  /// Chosen so iPad 11" landscape (1194 - 264 - 360 = 570 >= 560) and 13" landscape
  /// (1366 - 264 - 360 = 742 >= 560) dock three panes cleanly, while 12.9" portrait
  /// with left sidebar open (1024 - 264 - 360 = 400 < 560) floats the inspector.
  static const double kMinMainWidthForDockedInspector = 560.0;

  final Size viewportSize;

  double get width => viewportSize.width;
  double get height => viewportSize.height;

  ViewportClass get viewportClass {
    if (width >= kExpandedBreakpoint) return ViewportClass.expanded;
    if (width >= kMediumBreakpoint) return ViewportClass.medium;
    return ViewportClass.compact;
  }

  bool get isCompact => viewportClass == ViewportClass.compact;
  bool get isMedium => viewportClass == ViewportClass.medium;
  bool get isExpanded => viewportClass == ViewportClass.expanded;
  bool get isTablet => !isCompact;

  /// Left collapsible sidebar width (matches desktop 256-264px rail).
  double get sidebarWidth => isExpanded ? 264.0 : 256.0;

  /// Right collapsible inspector width (matches desktop 360px inspector).
  double get inspectorWidth => 360.0;

  /// Readable center chat column maximum width (desktop parity: 760px + padding).
  double get chatMaxWidth => isTablet ? 780.0 : double.infinity;

  /// Maximum width for image / media attachment rows inside chat bubbles.
  double get attachmentMaxWidth => isTablet ? 500.0 : 354.0;

  /// Maximum width for interactive rich cards inside chat transcripts.
  double get richCardMaxWidth => isTablet ? 480.0 : 320.0;

  /// Centered floating sheet maximum width on tablet viewports.
  double get sheetMaxWidth =>
      isTablet ? math.min(560.0, math.max(320.0, width - 48.0)) : width;

  /// Centered form / auxiliary modal maximum width on tablet viewports.
  double get modalMaxWidth =>
      isTablet ? math.min(640.0, math.max(360.0, width - 48.0)) : width;

  /// Outer breathing gap around the floating rounded main canvas card.
  double get canvasOuterMargin => isTablet ? 6.0 : 0.0;

  /// Corner radius of the floating main canvas card on tablet viewports.
  double get canvasCornerRadius => isTablet ? 12.0 : 0.0;

  /// Whether the left sidebar has enough room to dock side-by-side.
  bool get canDockSidebar => isTablet && (width - sidebarWidth >= kMinMainWidthForDockedSidebar);

  /// Whether the right inspector can dock side-by-side without squeezing chat.
  bool canDockInspector({required bool sidebarDockedAndOpen}) {
    if (!isExpanded) return false;
    final usedBySidebar = sidebarDockedAndOpen ? sidebarWidth : 0.0;
    final remaining = width - usedBySidebar - inspectorWidth;
    return remaining >= kMinMainWidthForDockedInspector;
  }

  /// Computes responsive grid column count for card collections (library, plugins, goals).
  int gridColumnsFor(
    double availableWidth, {
    double minTileWidth = 280.0,
    int minCols = 1,
    int maxCols = 4,
  }) {
    if (!availableWidth.isFinite || availableWidth <= 0) return minCols;
    return (availableWidth / minTileWidth).floor().clamp(minCols, maxCols);
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is BotSeatLayoutMetrics && other.viewportSize == viewportSize;

  @override
  int get hashCode => viewportSize.hashCode;

  @override
  String toString() => 'BotSeatLayoutMetrics(${width.toStringAsFixed(0)}x${height.toStringAsFixed(0)}, $viewportClass)';
}

/// Publishes [BotSeatLayoutMetrics] for the current viewport to all descendants.
class ResponsiveScope extends StatelessWidget {
  const ResponsiveScope({
    super.key,
    required this.child,
    this.sizeOverride,
  });

  final Widget child;
  final Size? sizeOverride;

  static BotSeatLayoutMetrics of(BuildContext context) {
    final inherited = context.dependOnInheritedWidgetOfExactType<_ResponsiveInherited>();
    if (inherited != null) return inherited.metrics;
    final fallbackSize = MediaQuery.maybeSizeOf(context) ?? const Size(440, 956);
    return BotSeatLayoutMetrics(viewportSize: fallbackSize);
  }

  static BotSeatLayoutMetrics? maybeOf(BuildContext context) {
    return context.dependOnInheritedWidgetOfExactType<_ResponsiveInherited>()?.metrics;
  }

  @override
  Widget build(BuildContext context) {
    final size = sizeOverride ?? MediaQuery.maybeSizeOf(context) ?? const Size(440, 956);
    return _ResponsiveInherited(
      metrics: BotSeatLayoutMetrics(viewportSize: size),
      child: child,
    );
  }
}

class _ResponsiveInherited extends InheritedWidget {
  const _ResponsiveInherited({required this.metrics, required super.child});

  final BotSeatLayoutMetrics metrics;

  @override
  bool updateShouldNotify(_ResponsiveInherited oldWidget) => oldWidget.metrics != metrics;
}

extension ResponsiveContext on BuildContext {
  BotSeatLayoutMetrics get layoutMetrics => ResponsiveScope.of(this);
}
