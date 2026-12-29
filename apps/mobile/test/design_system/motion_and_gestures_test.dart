import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import 'test_harness.dart';

double _scaleOf(WidgetTester tester, Key key) {
  // Transform.scale stores diag(s, s, 1); read the x scale entry.
  return tester.widget<Transform>(find.byKey(key)).transform.entry(0, 0);
}

void main() {
  setUp(() {
    Haptics.instance.debugReset();
    Haptics.instance.debugForegroundOverride = true;
  });

  group('FloatingTopCapsuleBar', () {
    testWidgets('spring-shrinks the title after scrolling past 16dp', (tester) async {
      usePhoneViewport(tester);
      final controller = ScrollController();
      addTearDown(controller.dispose);
      final barKey = GlobalKey<FloatingTopCapsuleBarState>();
      await tester.pumpWidget(glassTestApp(
        home: Stack(
          children: <Widget>[
            ListView.builder(
              controller: controller,
              itemCount: 60,
              itemBuilder: (context, i) => SizedBox(height: 56, child: Text('row $i')),
            ),
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              child: FloatingTopCapsuleBar(
                key: barKey,
                scrollController: controller,
                title: const GlassTitlePill(title: '研究员', subtitle: Text('正在执行 2 个任务')),
                trailing: <Widget>[GlassIconCapsuleButton(icon: BotSeatIcons.search, onPressed: () {})],
              ),
            ),
          ],
        ),
      ));
      const titleKey = ValueKey<String>('floating-top-bar-title');
      expect(_scaleOf(tester, titleKey), closeTo(1.0, 1e-6));
      expect(tester.getSize(find.byType(FloatingTopCapsuleBar)).height,
          closeTo(59 + BotSeatMetrics.topBarSafeGap + BotSeatMetrics.topBarHeight, 0.01));

      // 10dp: still below the threshold.
      controller.jumpTo(10);
      await tester.pumpAndSettle();
      expect(barKey.currentState!.isShrunk, isFalse);
      expect(_scaleOf(tester, titleKey), closeTo(1.0, 1e-6));

      await tester.drag(find.text('row 3'), const Offset(0, -240));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 32));
      expect(barKey.currentState!.isShrunk, isTrue);
      final mid = _scaleOf(tester, titleKey);
      expect(mid, lessThan(1.0));
      await tester.pumpAndSettle();
      expect(_scaleOf(tester, titleKey), closeTo(FloatingTopCapsuleBar.shrunkScale, 0.002));

      controller.jumpTo(0);
      await tester.pumpAndSettle();
      expect(barKey.currentState!.isShrunk, isFalse);
      expect(_scaleOf(tester, titleKey), closeTo(1.0, 0.002));
    });
  });

  group('FloatingBottomTabCapsule', () {
    testWidgets('tap and drag move the liquid-drop indicator', (tester) async {
      usePhoneViewport(tester);
      var selected = 0;
      final changes = <int>[];
      await tester.pumpWidget(glassTestApp(
        home: StatefulBuilder(
          builder: (context, setState) => GlassBackdrop(
            child: Align(
              alignment: Alignment.bottomCenter,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(14, 0, 14, 40),
                child: FloatingBottomTabCapsule(
                  selectedIndex: selected,
                  onChanged: (i) => setState(() {
                    selected = i;
                    changes.add(i);
                  }),
                  items: const <GlassTabItem>[
                    GlassTabItem(icon: BotSeatIcons.target, label: '目标'),
                    GlassTabItem(icon: BotSeatIcons.calendar, label: '日历'),
                    GlassTabItem(icon: BotSeatIcons.book, label: '资料库'),
                  ],
                ),
              ),
            ),
          ),
        ),
      ));
      final capsule = tester.getRect(find.byType(FloatingBottomTabCapsule));
      expect(capsule.height, BotSeatMetrics.tabCapsuleHeight);
      final itemWidth = (capsule.width - 7) / 3;
      double indicatorLeft() => tester.getRect(find.byKey(const ValueKey<String>('liquid-drop-indicator'))).left;
      expect(indicatorLeft(), closeTo(capsule.left + 3.5, 0.5));

      await tester.tap(find.text('日历'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 40));
      expect(changes, <int>[1]);
      // Mid-flight the drop is between tabs.
      expect(indicatorLeft(), greaterThan(capsule.left + 3.5));
      await tester.pumpAndSettle();
      expect(indicatorLeft(), closeTo(capsule.left + 3.5 + itemWidth, 0.5));
      expect(Haptics.instance.debugPlayed, contains(HapticEffect.selection));

      // Drag the drop one tab to the right.
      await tester.timedDrag(find.text('日历'), Offset(itemWidth, 0), const Duration(milliseconds: 500));
      await tester.pumpAndSettle();
      expect(selected, 2);
      expect(indicatorLeft(), closeTo(capsule.left + 3.5 + itemWidth * 2, 0.5));
    });
  });

  group('LiquidGlassSheet', () {
    testWidgets('opens at the first detent, snaps up, and drag-dismisses', (tester) async {
      usePhoneViewport(tester);
      final registry = GlassBudgetRegistry();
      await tester.pumpWidget(glassTestApp(
        registry: registry,
        home: Builder(
          builder: (context) => GlassBackdrop(
            child: Center(
              child: PrimaryActionPill(
                label: 'open',
                onPressed: () => showLiquidGlassSheet<void>(
                  context: context,
                  builder: (_) => const Center(child: Text('sheet body')),
                ),
              ),
            ),
          ),
        ),
      ));
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      expect(find.text('sheet body'), findsOneWidget);
      final sheet = find.byKey(const ValueKey<String>('liquid-glass-sheet'));
      expect(tester.getSize(sheet).height, closeTo(956 * 0.45, 1));
      // The sheet counts against the opener screen budget.
      expect(registry.activeCount, 1);
      // The page below recedes (scale-back depth).
      final recede = find.byKey(const ValueKey<String>('spatial-depth-recede'));
      expect(recede, findsOneWidget);
      expect(_scaleOf(tester, const ValueKey<String>('spatial-depth-recede')), lessThan(1));

      // Drag the handle up: next detent.
      await tester.timedDrag(
        find.byKey(const ValueKey<String>('liquid-glass-sheet-handle')),
        const Offset(0, -300),
        const Duration(milliseconds: 600),
      );
      await tester.pumpAndSettle();
      expect(tester.getSize(sheet).height, closeTo(956 * 0.78, 1));
      expect(Haptics.instance.debugPlayed, contains(HapticEffect.drawerSnap));

      // Fling down hard: dismiss.
      await tester.fling(find.byKey(const ValueKey<String>('liquid-glass-sheet-handle')), const Offset(0, 800), 2500);
      await tester.pumpAndSettle();
      expect(find.text('sheet body'), findsNothing);
      expect(registry.activeCount, 0);
      expect(find.byKey(const ValueKey<String>('spatial-depth-recede')), findsNothing);
    });

    testWidgets('receding page is snapshotted only while the recede animates', (tester) async {
      usePhoneViewport(tester);
      await tester.pumpWidget(glassTestApp(
        home: Builder(
          builder: (context) => Center(
            child: PrimaryActionPill(
              label: 'open',
              onPressed: () => showLiquidGlassSheet<void>(
                context: context,
                builder: (_) => const Center(child: Text('sheet body')),
              ),
            ),
          ),
        ),
      ));
      await tester.tap(find.text('open'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 80));
      SnapshotWidget snapshot() => tester.widget<SnapshotWidget>(
            find.descendant(
              of: find.byKey(const ValueKey<String>('spatial-depth-recede')),
              matching: find.byType(SnapshotWidget),
            ),
          );
      // Mid-recede: the page below is drawn from a snapshot (no per-scale glyph re-rasterisation).
      expect(_scaleOf(tester, const ValueKey<String>('spatial-depth-recede')), lessThan(1));
      expect(snapshot().controller.allowSnapshotting, isTrue);
      // Settled under the open sheet: the live page is painted again.
      await tester.pumpAndSettle();
      expect(snapshot().controller.allowSnapshotting, isFalse);
    });

    testWidgets('tapping the scrim dismisses', (tester) async {
      usePhoneViewport(tester);
      await tester.pumpWidget(glassTestApp(
        home: Builder(
          builder: (context) => Center(
            child: PrimaryActionPill(
              label: 'open',
              onPressed: () => showLiquidGlassSheet<void>(
                context: context,
                detents: const <double>[0.4],
                builder: (_) => const Text('sheet body'),
              ),
            ),
          ),
        ),
      ));
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      expect(find.text('sheet body'), findsOneWidget);
      await tester.tapAt(const Offset(220, 100));
      await tester.pumpAndSettle();
      expect(find.text('sheet body'), findsNothing);
    });
  });

  group('SymmetricDrawerHost', () {
    Widget directory({required VoidCallback onSettings, required VoidCallback onOutcomes}) {
      return SymmetricDrawerHost(
        onSwipeRight: onSettings,
        onSwipeLeft: onOutcomes,
        child: ListView.builder(
          itemCount: 80,
          itemBuilder: (context, i) => SizedBox(height: 56, child: Text('conversation $i')),
        ),
      );
    }

    testWidgets('72dp right swipe opens Settings, left swipe opens Outcomes', (tester) async {
      usePhoneViewport(tester);
      var settings = 0, outcomes = 0;
      await tester.pumpWidget(glassTestApp(
        home: directory(onSettings: () => settings++, onOutcomes: () => outcomes++),
      ));
      const slow = Duration(milliseconds: 800);

      await tester.timedDrag(find.text('conversation 4'), const Offset(80, 0), slow);
      await tester.pumpAndSettle();
      expect((settings, outcomes), (1, 0));
      expect(Haptics.instance.debugPlayed, contains(HapticEffect.selection));

      await tester.timedDrag(find.text('conversation 4'), const Offset(-80, 0), slow);
      await tester.pumpAndSettle();
      expect((settings, outcomes), (1, 1));

      // Below threshold, slow: nothing.
      await tester.timedDrag(find.text('conversation 4'), const Offset(50, 0), slow);
      await tester.pumpAndSettle();
      await tester.timedDrag(find.text('conversation 4'), const Offset(-50, 0), slow);
      await tester.pumpAndSettle();
      expect((settings, outcomes), (1, 1));

      // Short but fast fling (> 600dp/s) also counts.
      await tester.fling(find.text('conversation 4'), const Offset(60, 0), 1200);
      await tester.pumpAndSettle();
      expect((settings, outcomes), (2, 1));
    });

    testWidgets('vertical scrolling never triggers the drawer', (tester) async {
      usePhoneViewport(tester);
      var triggered = 0;
      await tester.pumpWidget(glassTestApp(
        home: directory(onSettings: () => triggered++, onOutcomes: () => triggered++),
      ));
      await tester.drag(find.text('conversation 6'), const Offset(30, -400));
      await tester.pumpAndSettle();
      expect(triggered, 0);
      expect(find.text('conversation 0'), findsNothing, reason: 'list scrolled instead');
    });

    testWidgets('drawer routes open and return with the reverse swipe', (tester) async {
      usePhoneViewport(tester);
      await tester.pumpWidget(glassTestApp(
        home: Builder(
          builder: (context) => directory(
            onSettings: () => Navigator.of(context).push(SymmetricDrawerPageRoute<void>(
              side: DrawerSide.settings,
              builder: (_) => const ColoredBox(color: Color(0xFFF2F2F7), child: Center(child: Text('Settings page'))),
            )),
            onOutcomes: () => Navigator.of(context).push(SymmetricDrawerPageRoute<void>(
              side: DrawerSide.outcomes,
              builder: (_) => const ColoredBox(color: Color(0xFFFCFCFC), child: Center(child: Text('Outcomes page'))),
            )),
          ),
        ),
      ));
      const slow = Duration(milliseconds: 800);
      await tester.timedDrag(find.text('conversation 4'), const Offset(100, 0), slow);
      await tester.pumpAndSettle();
      expect(find.text('Settings page'), findsOneWidget);

      await tester.timedDrag(find.text('Settings page'), const Offset(-100, 0), slow);
      await tester.pumpAndSettle();
      expect(find.text('Settings page'), findsNothing);
      expect(find.text('conversation 4'), findsOneWidget);

      await tester.timedDrag(find.text('conversation 4'), const Offset(-100, 0), slow);
      await tester.pumpAndSettle();
      expect(find.text('Outcomes page'), findsOneWidget);

      await tester.timedDrag(find.text('Outcomes page'), const Offset(100, 0), slow);
      await tester.pumpAndSettle();
      expect(find.text('Outcomes page'), findsNothing);
    });

    testWidgets('pushed pages support leading-edge swipe back', (tester) async {
      usePhoneViewport(tester);
      await tester.pumpWidget(glassTestApp(
        home: Builder(
          builder: (context) => Center(
            child: PrimaryActionPill(
              label: 'push',
              onPressed: () => Navigator.of(context).push(SpatialDepthPageRoute<void>(
                builder: (_) => const ColoredBox(color: Color(0xFFFFFFFF), child: Center(child: Text('Detail'))),
              )),
            ),
          ),
        ),
      ));
      await tester.tap(find.text('push'));
      await tester.pumpAndSettle();
      expect(find.text('Detail'), findsOneWidget);
      await tester.timedDragFrom(const Offset(5, 400), const Offset(300, 0), const Duration(milliseconds: 500));
      await tester.pumpAndSettle();
      expect(find.text('Detail'), findsNothing);
      expect(find.text('push'), findsOneWidget);
    });
  });
}
