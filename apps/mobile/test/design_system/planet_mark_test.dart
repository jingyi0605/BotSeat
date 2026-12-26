import 'dart:typed_data';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

Future<ByteData> _render(WidgetTester tester, Widget child, Size size) async {
  final key = GlobalKey();
  await tester.pumpWidget(Directionality(
    textDirection: TextDirection.ltr,
    child: Center(child: RepaintBoundary(key: key, child: child)),
  ));
  late ByteData data;
  await tester.runAsync(() async {
    final boundary = key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
    final image = await boundary.toImage();
    data = (await image.toByteData())!;
  });
  return data;
}

Color _pixel(ByteData data, int width, int x, int y) {
  final i = (y * width + x) * 4;
  return Color.fromARGB(data.getUint8(i + 3), data.getUint8(i), data.getUint8(i + 1), data.getUint8(i + 2));
}

void main() {
  const ink = Color(0xFF112233);
  const canvas = Color(0xFFF0F0F0);

  testWidgets('PlanetMark paints the disc in ink and the eyes in canvas colour', (tester) async {
    // 108 px box => 1 geometry unit == 1 px.
    final data = await _render(
      tester,
      Container(
        width: 108,
        height: 108,
        color: canvas,
        child: const PlanetMark(size: 108, ink: ink, canvas: canvas),
      ),
      const Size.square(108),
    );
    // Disc body (above the eyes, inside the disc, clear of the ring) is ink.
    expect(_pixel(data, 108, 54, 36), ink);
    // Eyes are cut out in the canvas colour.
    expect(_pixel(data, 108, 48, 51), canvas);
    expect(_pixel(data, 108, 60, 51), canvas);
    // Outside the planet stays background.
    expect(_pixel(data, 108, 4, 4), canvas);
  });

  testWidgets('BotSeatLaunchSplash shows the planet mark and fades the wordmark in', (tester) async {
    await tester.pumpWidget(Directionality(
      textDirection: TextDirection.ltr,
      child: BotSeatTheme(
        data: BotSeatThemeData(brightness: Brightness.dark),
        child: const BotSeatLaunchSplash(),
      ),
    ));
    expect(find.byType(PlanetMark), findsOneWidget);
    expect(tester.getSize(find.byType(PlanetMark)), const Size.square(BotSeatLaunchSplash.glyphSize));
    final mark = tester.widget<PlanetMark>(find.byType(PlanetMark));
    expect(mark.ink, BotSeatPalette.dark.text);
    expect(mark.canvas, BotSeatPalette.dark.background);

    // The reveal starts after a short delay, then runs for 450 ms.
    await tester.pump(const Duration(milliseconds: 150));
    await tester.pump(const Duration(milliseconds: 600));
    expect(find.text('BotSeat'), findsOneWidget);
    expect(tester.widget<Opacity>(find.ancestor(of: find.text('BotSeat'), matching: find.byType(Opacity))).opacity, 1);
  });
}
