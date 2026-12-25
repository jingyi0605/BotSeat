import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

/// Sizes the test view like an iPhone 16/17 Pro Max (440×956 pt @3x).
void usePhoneViewport(WidgetTester tester, {Size logical = const Size(440, 956)}) {
  tester.view.devicePixelRatio = 3;
  tester.view.physicalSize = logical * 3;
  addTearDown(tester.view.reset);
}

/// Minimal app shell for design-system widget tests (no Material).
Widget glassTestApp({
  required Widget home,
  Brightness brightness = Brightness.light,
  AccentColor accent = AccentColor.black,
  GlassQuality? quality,
  GlassQualityController? qualityController,
  GlassBudgetRegistry? registry,
  bool highContrast = false,
  bool disableAnimations = false,
  Size size = const Size(440, 956),
  EdgeInsets padding = const EdgeInsets.only(top: 59, bottom: 34),
}) {
  return MediaQuery(
    data: MediaQueryData(
      size: size,
      devicePixelRatio: 3,
      padding: padding,
      viewPadding: padding,
      platformBrightness: brightness,
      highContrast: highContrast,
      disableAnimations: disableAnimations,
    ),
    child: WidgetsApp(
      color: const Color(0xFF000000),
      pageRouteBuilder: <T>(RouteSettings settings, WidgetBuilder builder) =>
          SpatialDepthPageRoute<T>(builder: builder, settings: settings),
      builder: (context, child) => GlassQualityScope(
        controller: qualityController,
        forcedQuality: quality,
        child: BotSeatTheme(
          data: BotSeatThemeData(brightness: brightness, accentColor: accent),
          child: child!,
        ),
      ),
      home: GlassBudgetScope(registry: registry, child: home),
    ),
  );
}

/// Colorful backdrop so live glass has something to sample.
class GlassBackdrop extends StatelessWidget {
  const GlassBackdrop({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Stack(
      children: <Widget>[
        const Positioned.fill(
          child: DecoratedBox(
            decoration: BoxDecoration(
              gradient: LinearGradient(
                colors: <Color>[Color(0xFFFF9A2E), Color(0xFF5EA4FF), Color(0xFF6FD36A)],
              ),
            ),
          ),
        ),
        Positioned.fill(child: child),
      ],
    );
  }
}
