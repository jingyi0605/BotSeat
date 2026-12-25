import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/main.dart';
import 'package:botseat_mobile/router/app_router.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

/// Flagship phone viewports (logical points) used by the regression suites.
const Size kPixel9ProXl = Size(412, 915);
const Size kIphoneProMax = Size(440, 956);

/// Very tall viewport so lazily built lists mount every row at once.
const Size kTallViewport = Size(440, 2800);

/// Enterprise space id from [AppSeed.preview].
const String kEnterpriseSpaceId = 'space-xinghe';

/// Sizes the test view and safe-area padding like a modern flagship phone.
void useViewport(WidgetTester tester, {Size logical = kIphoneProMax}) {
  tester.view.devicePixelRatio = 3;
  tester.view.physicalSize = logical * 3;
  tester.view.padding = const FakeViewPadding(top: 59 * 3, bottom: 34 * 3);
  tester.view.viewPadding = const FakeViewPadding(top: 59 * 3, bottom: 34 * 3);
  addTearDown(tester.view.reset);
}

/// Fresh preview controller; optionally switched to the enterprise space and
/// forced to a brightness.
AppController makeController({bool enterprise = false, Brightness? brightness}) {
  final controller = AppController();
  if (enterprise) controller.switchSpace(kEnterpriseSpaceId);
  if (brightness != null) {
    controller.themePreference = brightness == Brightness.dark ? ThemePreference.dark : ThemePreference.light;
  }
  return controller;
}

/// Pumps a fixed number of frames. The UI has repeating animations (typing
/// dots, activity capsule), so `pumpAndSettle` would never settle.
Future<void> pumpFrames(WidgetTester tester, {int frames = 12, Duration step = const Duration(milliseconds: 100)}) async {
  for (var i = 0; i < frames; i++) {
    await tester.pump(step);
  }
}

/// Boots the real app shell (router + design host) at [route].
Future<void> pumpRoute(WidgetTester tester, AppController controller, String route) async {
  await tester.pumpWidget(BotSeatMobileApp(
    controller: controller,
    initialRoute: route,
    enableBackgroundCoreBoot: false,
  ));
  await pumpFrames(tester);
}

/// Mounts [screen] as the root route of an app that otherwise uses the real
/// [AppRouter], so named pushes from the screen still resolve.
Future<void> pumpScreen(WidgetTester tester, AppController controller, Widget screen) async {
  await tester.pumpWidget(
    AppScope(
      controller: controller,
      child: WidgetsApp(
        color: const Color(0xFF1C1C1C),
        debugShowCheckedModeBanner: false,
        onGenerateRoute: (settings) => settings.name == '/'
            ? SpatialDepthPageRoute<void>(settings: settings, builder: (_) => screen)
            : AppRouter.onGenerateRoute(settings),
        builder: (context, child) => AppDesignHost(controller: controller, child: child ?? const SizedBox.shrink()),
      ),
    ),
  );
  await pumpFrames(tester);
}

/// Unmounts the app and flushes pending timers (streams, toasts, outbox).
Future<void> disposeApp(WidgetTester tester, AppController controller) async {
  await tester.pumpWidget(const SizedBox.shrink());
  await tester.pump(const Duration(seconds: 3));
  controller.dispose();
}

/// Asserts that every on-stage [GlassBudgetScope] holds at most
/// [kMaxLiveGlassSurfaces] live blur surfaces.
/// Set [requireScope] to false for non-glass dev tools (Stage 1 harness).
void expectGlassBudget(WidgetTester tester, {bool requireScope = true}) {
  final scopes = find.byType(GlassBudgetScope).evaluate().toList();
  if (requireScope) {
    expect(scopes, isNotEmpty, reason: 'every screen must be wrapped in a GlassBudgetScope');
  }
  for (final scope in scopes) {
    Element? inner;
    scope.visitChildElements((inherited) => inherited.visitChildElements((child) => inner = child));
    final registry = inner == null ? null : GlassBudgetScope.maybeOf(inner!);
    expect(registry, isNotNull);
    expect(
      registry!.activeCount,
      lessThanOrEqualTo(kMaxLiveGlassSurfaces),
      reason: 'live glass surfaces: ${registry.activeLabels}',
    );
  }
}

/// Taps [finder] after scrolling it into view and pumps a few frames.
Future<void> tapAndPump(WidgetTester tester, Finder finder, {int frames = 6}) async {
  await tester.ensureVisible(finder);
  await tester.pump();
  await tester.tap(finder);
  await pumpFrames(tester, frames: frames);
}

/// Finds a `ValueKey<String>`.
Finder byKey(String key) => find.byKey(ValueKey<String>(key));
