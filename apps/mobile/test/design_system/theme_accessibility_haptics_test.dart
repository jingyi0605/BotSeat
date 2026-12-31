import 'dart:convert';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import 'test_harness.dart';

Widget _sampleScreen() {
  return Builder(builder: (context) {
    final theme = BotSeatTheme.of(context);
    return ColoredBox(
      color: theme.palette.settingsBackground,
      child: ListView(
        padding: const EdgeInsets.only(top: 110),
        children: <Widget>[
          Text('设置', style: theme.typography.largeTitle),
          GroupedSection(header: '外观与语言', children: <Widget>[
            GroupedRow(icon: BotSeatIcons.sun, title: '主题', value: '系统', onTap: () {}),
            GroupedRow(icon: BotSeatIcons.hand, title: '触感反馈', trailing: CapsuleToggle(value: true, onChanged: (_) {})),
            const GroupedRow(title: '无图标行', showChevron: true),
          ]),
          const Wrap(spacing: 6, children: <Widget>[
            StatusPill(label: '待批准', tone: StatusTone.pendingApproval),
            StatusPill(label: '待决策', tone: StatusTone.pendingDecision),
            StatusPill(label: '待验收', tone: StatusTone.pendingAcceptance),
            StatusPill(label: '待办', tone: StatusTone.todo),
            StatusPill(label: '逾期', tone: StatusTone.overdue),
            CountBadge(count: 2),
          ]),
          GlassSegmentedControl<int>(
            segments: const <GlassSegment<int>>[
              GlassSegment<int>(value: 0, label: '总览'),
              GlassSegment<int>(value: 1, label: '全部记录'),
              GlassSegment<int>(value: 2, label: '待我处理', count: 3),
            ],
            selected: 0,
            onChanged: (_) {},
          ),
          const SearchPillField(placeholder: '搜索插件、工具或服务'),
          const PrimaryActionPill(label: '退出登录'),
          const Row(children: <Widget>[
            BotAvatar(spec: BotAvatarSpec(BotAvatarColor.coral, BotAvatarShape.bulb)),
            StackedGroupAvatar(members: <BotAvatarSpec>[
              BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.round),
              BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.square),
              BotAvatarSpec(BotAvatarColor.coral, BotAvatarShape.bulb),
            ]),
          ]),
          const LiquidGlassSurface(tier: GlassTier.card, height: 60, child: Text('card')),
        ],
      ),
    );
  });
}

void main() {
  group('Theme tokens: 2 brightness × 4 accents', () {
    test('base palette mirrors NativePalette / glass.css', () {
      expect(BotSeatPalette.light.background, const Color(0xFFFCFCFC));
      expect(BotSeatPalette.dark.background, const Color(0xFF141414));
      expect(BotSeatPalette.light.settingsBackground, const Color(0xFFF2F2F7));
      expect(BotSeatPalette.dark.settingsBackground, const Color(0xFF1C1C1C));
      expect(BotSeatPalette.light.userBubble, const Color(0xFF1C1C1C));
      expect(BotSeatPalette.dark.userBubble, const Color(0xFFFFFFFF).withAlpha(0x2E));
      expect(BotSeatPalette.light.link, const Color(0xFF016CEC));
      expect(BotSeatPalette.light.unread, const Color(0xFF0E6DD2));
      expect(BotSeatPalette.dark.unread, const Color(0xFF0E6DD2));
    });

    test('high-density flagship metrics', () {
      expect(BotSeatMetrics.topBarHeight, 44);
      expect(BotSeatMetrics.bottomBarHeight, 48);
      expect(BotSeatMetrics.tabCapsuleHeight, 54);
      expect(BotSeatMetrics.pagePaddingX, 16);
      expect(BotSeatMetrics.cardInset, 14);
      expect(BotSeatMetrics.listAvatar, 42);
      expect(BotSeatMetrics.pinnedAvatar, 64);
      expect(BotSeatMetrics.groupedRowMinHeight, 44);
      expect(BotSeatMetrics.minTouchTarget, 44);
      final t = BotSeatTypography.of(BotSeatPalette.light);
      expect(t.largeTitle.fontSize, 28);
      expect(t.pageTitle.fontSize, 15.5);
      expect(t.rowTitle.fontSize, 14.5);
      expect(t.body.fontSize, 14);
      expect(t.secondary.fontSize, 12.5);
      expect(t.badge.fontSize, 11);
    });

    test('display mode defaults to normal and scales density tokens cleanly', () {
      final defaultTheme = BotSeatThemeData(brightness: Brightness.light);
      expect(defaultTheme.displayMode, DisplayMode.normal);
      expect(defaultTheme.density, BotSeatDensity.normal);
      expect(BotSeatDensity.normal.textScale, greaterThan(BotSeatDensity.compact.textScale));
      expect(BotSeatDensity.normal.listAvatar, greaterThan(BotSeatDensity.compact.listAvatar));
      expect(BotSeatDensity.normal.groupedRowMinHeight, greaterThan(BotSeatDensity.compact.groupedRowMinHeight));
      expect(BotSeatDensity.compact.textScale, 1.0);
      expect(BotSeatDensity.compact.listAvatar, BotSeatMetrics.listAvatar);
      expect(BotSeatDensity.compact.groupedRowMinHeight, BotSeatMetrics.groupedRowMinHeight);
      expect(
        BotSeatThemeData(brightness: Brightness.light, displayMode: DisplayMode.normal),
        isNot(BotSeatThemeData(brightness: Brightness.light, displayMode: DisplayMode.compact)),
      );
    });

    testWidgets('BotSeatTheme composes system textScaler without double-scaling when nested', (tester) async {
      late TextScaler normalScaler;
      late TextScaler nestedNormalScaler;
      late TextScaler compactScaler;
      await tester.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(textScaler: TextScaler.linear(1.25)),
          child: BotSeatTheme(
            data: BotSeatThemeData(brightness: Brightness.light, displayMode: DisplayMode.normal),
            child: Builder(builder: (ctx) {
              normalScaler = MediaQuery.textScalerOf(ctx);
              return BotSeatTheme(
                data: BotSeatThemeData(brightness: Brightness.light, displayMode: DisplayMode.normal),
                child: Builder(builder: (nestedCtx) {
                  nestedNormalScaler = MediaQuery.textScalerOf(nestedCtx);
                  return BotSeatTheme(
                    data: BotSeatThemeData(brightness: Brightness.light, displayMode: DisplayMode.compact),
                    child: Builder(builder: (compactCtx) {
                      compactScaler = MediaQuery.textScalerOf(compactCtx);
                      return const SizedBox.shrink();
                    }),
                  );
                }),
              );
            }),
          ),
        ),
      );
      expect(normalScaler.scale(14), closeTo(14 * 1.25 * BotSeatDensity.normal.textScale, 1e-6));
      expect(nestedNormalScaler.scale(14), closeTo(normalScaler.scale(14), 1e-6));
      expect(compactScaler.scale(14), closeTo(14 * 1.25, 1e-6));
      expect(normalScaler.clamp(maxScaleFactor: 1.3).scale(14), closeTo(14 * 1.3, 1e-6));
    });

    testWidgets('toggling BotSeatTheme displayMode preserves descendant State', (tester) async {
      var mode = DisplayMode.normal;
      var initCount = 0;
      late StateSetter updateMode;

      await tester.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(),
          child: StatefulBuilder(
            builder: (context, setState) {
              updateMode = setState;
              return BotSeatTheme(
                data: BotSeatThemeData(brightness: Brightness.light, displayMode: mode),
                child: _StateCounter(onInit: () => initCount++),
              );
            },
          ),
        ),
      );
      expect(initCount, 1);

      updateMode(() => mode = DisplayMode.compact);
      await tester.pump();
      expect(initCount, 1);

      updateMode(() => mode = DisplayMode.normal);
      await tester.pump();
      expect(initCount, 1);
    });

    for (final brightness in Brightness.values) {
      for (final accent in AccentColor.values) {
        final label = '${brightness.name} × ${accent.name}';

        test('$label meets WCAG AA contrast', () {
          final theme = BotSeatThemeData(brightness: brightness, accentColor: accent);
          final p = theme.palette;
          expect(contrastRatio(p.text, p.background), greaterThanOrEqualTo(4.5));
          expect(contrastRatio(p.text, p.settingsSurface), greaterThanOrEqualTo(4.5));
          expect(contrastRatio(p.onPrimary, p.primary), greaterThanOrEqualTo(4.5));
          expect(contrastRatio(theme.accent.onColor, theme.accent.color), greaterThanOrEqualTo(4.5));
          expect(contrastRatio(theme.accent.color, p.background), greaterThanOrEqualTo(4.5));
          final bubble = compositeOver(theme.accent.userBubble, p.background);
          expect(contrastRatio(theme.accent.userBubbleText, bubble), greaterThanOrEqualTo(4.5));
          for (final tone in StatusTone.values) {
            final c = p.status(tone);
            final bg = compositeOver(c.background, p.card);
            expect(contrastRatio(c.foreground, bg), greaterThanOrEqualTo(4.5), reason: tone.name);
          }
        });

        testWidgets('$label renders the component sample', (tester) async {
          usePhoneViewport(tester);
          await tester.pumpWidget(glassTestApp(brightness: brightness, accent: accent, home: _sampleScreen()));
          await tester.pump();
          expect(tester.takeException(), isNull);
          final theme = BotSeatThemeData(brightness: brightness, accentColor: accent);
          final style = DefaultTextStyle.of(tester.element(find.text('card'))).style;
          expect(style.color, theme.palette.text);
          expect(find.byType(BackdropFilter), findsNothing, reason: 'list content stays on static tiers');
        });
      }
    }
  });

  group('Glass quality degradation', () {
    test('decision matrix', () {
      expect(resolveGlassQuality(), GlassQuality.liquidFull);
      expect(resolveGlassQuality(lowEndDevice: true), GlassQuality.frostedLite);
      expect(resolveGlassQuality(systemDisableAnimations: true), GlassQuality.frostedLite);
      expect(resolveGlassQuality(systemHighContrast: true), GlassQuality.solidAccessible);
      expect(resolveGlassQuality(userReduceTransparencyAndMotion: true), GlassQuality.solidAccessible);
      expect(resolveGlassQuality(lowEndDevice: true, systemHighContrast: true), GlassQuality.solidAccessible);
    });

    Future<GlassQualityData> resolveIn(WidgetTester tester, Widget app) async {
      late GlassQualityData data;
      await tester.pumpWidget(app);
      data = GlassQualityScope.dataOf(tester.element(find.byKey(const ValueKey<String>('probe'))));
      return data;
    }

    const probe = SizedBox(key: ValueKey<String>('probe'));

    testWidgets('liquidFull / frostedLite / solidAccessible from system + in-app inputs', (tester) async {
      var d = await resolveIn(tester, glassTestApp(home: probe));
      expect(d.quality, GlassQuality.liquidFull);
      expect(d.reduceMotion, isFalse);

      d = await resolveIn(tester, glassTestApp(disableAnimations: true, home: probe));
      expect(d.quality, GlassQuality.frostedLite);
      expect(d.reduceMotion, isTrue);

      d = await resolveIn(tester, glassTestApp(highContrast: true, home: probe));
      expect(d.quality, GlassQuality.solidAccessible);

      final controller = GlassQualityController();
      addTearDown(controller.dispose);
      d = await resolveIn(tester, glassTestApp(qualityController: controller, home: probe));
      expect(d.quality, GlassQuality.liquidFull);
      controller.reduceTransparencyAndMotion = true;
      await tester.pump();
      d = GlassQualityScope.dataOf(tester.element(find.byKey(const ValueKey<String>('probe'))));
      expect(d.quality, GlassQuality.solidAccessible);
      expect(d.reduceMotion, isTrue);
    });

    for (final q in GlassQuality.values) {
      testWidgets('${q.name} renders floating glass correctly', (tester) async {
        await tester.pumpWidget(glassTestApp(
          quality: q,
          home: const GlassBackdrop(
            child: Center(child: LiquidGlassSurface(width: 200, height: 44, child: Center(child: Text('capsule')))),
          ),
        ));
        expect(find.text('capsule'), findsOneWidget);
        final blur = find.byType(BackdropFilter);
        switch (q) {
          case GlassQuality.liquidFull:
            expect(blur, findsOneWidget);
            expect(find.byKey(const ValueKey<String>('liquid-glass-full')), findsOneWidget);
          case GlassQuality.frostedLite:
            expect(blur, findsOneWidget);
            expect(find.byKey(const ValueKey<String>('liquid-glass-frosted')), findsOneWidget);
          case GlassQuality.solidAccessible:
            expect(blur, findsNothing);
            final box = tester.widget<DecoratedBox>(find.descendant(
              of: find.byKey(const ValueKey<String>('liquid-glass-solid')),
              matching: find.byType(DecoratedBox),
            ).first);
            final decoration = box.decoration as BoxDecoration;
            expect(decoration.color!.a, greaterThanOrEqualTo(0.96));
            expect((decoration.border! as Border).top.width, 1.5);
        }
      });
    }
  });

  group('Haptics', () {
    final calls = <MethodCall>[];

    setUp(() {
      calls.clear();
      Haptics.instance.debugReset();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(Haptics.channel, (call) async {
        calls.add(call);
        return true;
      });
    });

    tearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(Haptics.channel, null);
      Haptics.instance.debugReset();
    });

    test('all 9 effects play through the native channel in the foreground', () async {
      expect(HapticEffect.values, hasLength(9));
      Haptics.instance.debugForegroundOverride = true;
      for (final effect in HapticEffect.values) {
        expect(await Haptics.instance.play(effect), isTrue, reason: effect.name);
      }
      expect(calls.map((c) => c.method).toSet(), <String>{'play'});
      expect(calls.map((c) => (c.arguments as Map)['effect']).toList(), HapticEffect.values.map((e) => e.name).toList());
    });

    test('disabled preference keeps silent', () async {
      Haptics.instance.debugForegroundOverride = true;
      Haptics.instance.enabled = false;
      expect(await Haptics.instance.play(HapticEffect.success), isFalse);
      expect(calls, isEmpty);
    });

    test('background state keeps silent', () async {
      Haptics.instance.debugForegroundOverride = false;
      expect(await Haptics.instance.play(HapticEffect.warning), isFalse);
      expect(calls, isEmpty);
      expect(HapticPolicy.allows(userPrefEnabled: true, appLifecycleResumed: false), isFalse);
      expect(HapticPolicy.allows(userPrefEnabled: true, appLifecycleResumed: true), isTrue);
    });

    test('lifecycle observer gates playback', () async {
      Haptics.instance.attach();
      Haptics.instance.didChangeAppLifecycleState(AppLifecycleState.paused);
      expect(await Haptics.instance.play(HapticEffect.lightTap), isFalse);
      Haptics.instance.didChangeAppLifecycleState(AppLifecycleState.resumed);
      expect(await Haptics.instance.play(HapticEffect.lightTap), isTrue);
      expect(calls, hasLength(1));
    });

    test('missing native plugin falls back to HapticFeedback', () async {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(Haptics.channel, null);
      final platformCalls = <MethodCall>[];
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        platformCalls.add(call);
        return null;
      });
      addTearDown(() => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform, null));
      Haptics.instance.debugForegroundOverride = true;
      expect(await Haptics.instance.play(HapticEffect.selection), isTrue);
      expect(platformCalls.single.method, 'HapticFeedback.vibrate');
    });

    test('AppController preference drives the global gate', () {
      final app = AppController();
      addTearDown(app.dispose);
      expect(Haptics.instance.enabled, isTrue);
      app.hapticsEnabled = false;
      expect(Haptics.instance.enabled, isFalse);
      app.hapticsEnabled = true;
      expect(Haptics.instance.enabled, isTrue);
    });
  });

  group('BotAvatar', () {
    testWidgets('renders all 5 shapes × 8 colors', (tester) async {
      usePhoneViewport(tester);
      await tester.pumpWidget(glassTestApp(
        home: Wrap(
          children: <Widget>[
            for (final shape in BotAvatarShape.values)
              for (final color in BotAvatarColor.values)
                BotAvatar(spec: BotAvatarSpec(color, shape), size: BotSeatMetrics.listAvatar),
          ],
        ),
      ));
      expect(find.byType(BotAvatar), findsNWidgets(40));
      final painters = tester
          .widgetList<CustomPaint>(find.byType(CustomPaint))
          .map((p) => p.painter)
          .whereType<BotAvatarPainter>()
          .map((p) => p.spec)
          .toSet();
      expect(painters, hasLength(40));
      expect(tester.takeException(), isNull);
      expect(tester.getSize(find.byType(BotAvatar).first), const Size.square(42));
    });

    testWidgets('group avatar, pulse ring and kit.js names', (tester) async {
      await tester.pumpWidget(glassTestApp(
        home: const Center(
          child: Row(mainAxisSize: MainAxisSize.min, children: <Widget>[
            StackedGroupAvatar(members: <BotAvatarSpec>[
              BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.round),
              BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.square),
              BotAvatarSpec(BotAvatarColor.coral, BotAvatarShape.bulb),
            ]),
            BotAvatar(spec: BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.visor), size: 48, active: true),
          ]),
        ),
      ));
      await tester.pump(const Duration(milliseconds: 400));
      expect(find.byType(ActivePulseRing), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('active-pulse-ring')), findsOneWidget);
      expect(BotAvatarSpec.parse('orange:bulb'), const BotAvatarSpec(BotAvatarColor.coral, BotAvatarShape.bulb));
      expect(BotAvatarSpec.parse('teal:visor'), const BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.visor));
      expect(BotAvatarSpec.parse('graphite:visor').color, BotAvatarColor.slate);
      expect(BotAvatarSpec.parse('yellow:square').color, BotAvatarColor.amber);
      expect(BotAvatarSpec.parse('violet:capsule').wire, 'purple:capsule');
      await tester.pumpWidget(const SizedBox());
    });

    test('deriveRobotLook matches desktop robotLooks.ts golden vectors bit-for-bit', () {
      const vectors = <String, ({String icon, String color})>{
        '雪兔': (icon: 'robot-v1-bunny-2503', color: 'copper'),
        '寻风': (icon: 'robot-v1-wings-1433', color: 'lagoon'),
        '青禾': (icon: 'robot-v1-sprout-1030', color: 'amber'),
        '拾音': (icon: 'robot-v1-headphones-1100', color: 'teal'),
        '小灶': (icon: 'robot-v1-crown-3201', color: 'gold'),
        '青团': (icon: 'robot-v1-sprout-1011', color: 'sky'),
        '野径': (icon: 'robot-v1-fin-1221', color: 'rose'),
        '折页': (icon: 'robot-v1-crown-0112', color: 'slate'),
        '铁力': (icon: 'robot-v1-horns-3132', color: 'gold'),
        '墨白': (icon: 'robot-v1-bear-3211', color: 'pearl'),
        'Atlas': (icon: 'robot-v1-orbit-2023', color: 'amber'),
        'Researcher': (icon: 'robot-v1-headphones-0431', color: 'indigo'),
      };
      for (final entry in vectors.entries) {
        final actual = deriveRobotLook(entry.key);
        expect(actual.icon, entry.value.icon, reason: 'icon mismatch for ${entry.key}');
        expect(actual.color, entry.value.color, reason: 'color mismatch for ${entry.key}');
        expect(decodeRobotIcon(actual.icon), actual.parts);
      }
    });

    testWidgets('renders all 16 desktop motifs, priority order and BotAvatarImageScope uploads', (tester) async {
      usePhoneViewport(tester);
      final samplePng = base64Decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=',
      );
      await tester.pumpWidget(glassTestApp(
        home: BotAvatarImageScope(
          version: 1,
          resolve: (url) => url == '/api/v0/bots/b1/avatar' ? samplePng : null,
          child: Wrap(
            children: <Widget>[
              // Priority 1: uploaded avatar resolved automatically via BotAvatarImageScope
              BotAvatar(
                key: const ValueKey<String>('avatar-uploaded'),
                spec: BotAvatarSpec.fromServer(
                  icon: 'robot-v1-bunny-2503',
                  color: 'copper',
                  fallbackName: '雪兔',
                  avatarUrl: '/api/v0/bots/b1/avatar',
                ),
                size: 40,
              ),
              // Priority 2: persisted robot-v1-* icon renders RobotArtPainter
              for (var i = 0; i < RobotMotif.values.length; i++)
                BotAvatar(
                  spec: BotAvatarSpec.fromServer(
                    icon: 'robot-v1-${RobotMotif.values[i].name}-${i % 4}${i % 8}${i % 4}${i % 4}',
                    color: kRobotPaletteNames[i % kRobotPaletteNames.length],
                  ),
                  size: 36,
                ),
              // Priority 2b: custom symbol/emoji badge
              BotAvatar(
                key: const ValueKey<String>('avatar-emoji'),
                spec: BotAvatarSpec.fromServer(icon: '⚡', color: 'orchid', fallbackName: 'Spark'),
                size: 36,
              ),
              // Priority 3: name-derived robot when both avatarUrl & icon are unset
              BotAvatar(
                key: const ValueKey<String>('avatar-derived'),
                spec: BotAvatarSpec.fromServer(fallbackName: '雪兔'),
                size: 36,
              ),
            ],
          ),
        ),
      ));

      final uploadedImage = tester.widget<Image>(
        find.descendant(of: find.byKey(const ValueKey<String>('avatar-uploaded')), matching: find.byType(Image)),
      );
      expect(uploadedImage.alignment, Alignment.topCenter);
      expect(find.descendant(of: find.byKey(const ValueKey<String>('avatar-emoji')), matching: find.text('⚡')), findsOneWidget);
      final derivedPainter = tester
          .widget<CustomPaint>(
            find.descendant(of: find.byKey(const ValueKey<String>('avatar-derived')), matching: find.byType(CustomPaint)),
          )
          .painter as RobotArtPainter;
      expect(derivedPainter.parts.motif, RobotMotif.bunny);
      expect(derivedPainter.color, 'copper');
      expect(tester.takeException(), isNull);
    });
  });

  group('i18n live switching', () {
    testWidgets('zh ↔ en keeps the route stack and TextField input', (tester) async {
      usePhoneViewport(tester);
      final app = AppController();
      addTearDown(app.dispose);
      final navKey = GlobalKey<NavigatorState>();
      await tester.pumpWidget(AppScope(
        controller: app,
        child: WidgetsApp(
          navigatorKey: navKey,
          color: const Color(0xFF000000),
          pageRouteBuilder: <T>(RouteSettings settings, WidgetBuilder builder) =>
              SpatialDepthPageRoute<T>(builder: builder, settings: settings),
          builder: (context, child) => AppDesignHost(child: child!),
          home: Builder(builder: (context) => Center(child: Text(S.of(context).settings))),
        ),
      ));
      expect(find.text('设置'), findsOneWidget);

      navKey.currentState!.push(SpatialDepthPageRoute<void>(builder: (_) => const _ComposerPage()));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(EditableText), '草稿 draft 123');
      await tester.pump();
      expect(find.text('发送'), findsOneWidget);

      app.toggleLocale();
      await tester.pumpAndSettle();
      expect(app.locale, AppLocale.en);
      expect(find.text('Send'), findsOneWidget);
      expect(find.text('发送'), findsNothing);
      expect(tester.widget<EditableText>(find.byType(EditableText)).controller.text, '草稿 draft 123');
      expect(navKey.currentState!.canPop(), isTrue, reason: 'route stack preserved');

      navKey.currentState!.pop();
      await tester.pumpAndSettle();
      expect(find.text('Settings'), findsOneWidget);

      app.locale = AppLocale.zh;
      await tester.pumpAndSettle();
      expect(find.text('设置'), findsOneWidget);
    });

    test('LocalizedText and S helpers', () {
      const t = LocalizedText('研究员', 'Researcher');
      expect(t.resolve(AppLocale.zh), '研究员');
      expect(t.resolve(AppLocale.en), 'Researcher');
      expect(const S(AppLocale.en).pendingCount(3), '3 pending');
      expect(const S(AppLocale.zh).pendingCount(3), '3 项待处理');
      expect(AppLocale.fromCode('en'), AppLocale.en);
    });
  });

  group('AppController state', () {
    test('seed data matches the approved mockups', () {
      final app = AppController();
      addTearDown(app.dispose);
      expect(app.needsMeCount, 3);
      expect(app.activeWorkingBotsCount, 2);
      expect(app.pinnedBots.map((b) => b.name.zh), <String>['研究员', '工程师', '运营', '家居管家', '财务']);
      expect(app.conversationsIn(ConversationSection.work), hasLength(6));
      expect(app.conversationsIn(ConversationSection.life), hasLength(3));
      expect(app.conversationById('conv-weekly')!.isGroup, isTrue);
      expect(app.eventsOn(AppSeed.anchorDate), hasLength(5));
      expect(app.overdueCount, 2);
      expect(app.memoriesFor('bot-researcher'), hasLength(3));
      expect(app.messagesFor('conv-researcher'), isNotEmpty);
      expect(app.botById('bot-legal')!.name.zh, '法务审阅');
    });

    test('enterprise space hides model settings and fails closed', () {
      final app = AppController();
      addTearDown(app.dispose);
      expect(app.isEnterprise, isFalse);
      expect(app.modelSettingsVisible, isTrue);
      app.switchSpace('space-xinghe');
      expect(app.isEnterprise, isTrue);
      expect(app.enterpriseName, '星河科技');
      expect(app.modelSettingsVisible, isFalse);
      app.setEnterpriseFailClosed(true);
      expect(app.enterpriseFailClosed, isTrue);
      app.switchSpace('space-personal');
      expect(app.enterpriseFailClosed, isFalse);
    });

    test('mutations notify listeners', () {
      final app = AppController();
      addTearDown(app.dispose);
      var notified = 0;
      app.addListener(() => notified++);
      app.resolveNeedsMe('nm-approval');
      expect(app.needsMeCount, 2);
      app.markConversationRead('conv-engineer');
      expect(app.conversationById('conv-engineer')!.unread, 0);
      app.accent = AccentColor.purple;
      app.themePreference = ThemePreference.dark;
      app.reduceGlass = true;
      app.locale = AppLocale.en;
      expect(notified, 6);
      expect(app.resolveBrightness(Brightness.light), Brightness.dark);
    });
  });

  group('AppRoutes', () {
    test('patterns resolve with parameters', () {
      expect(AppRoutes.all.toSet(), hasLength(AppRoutes.all.length));
      expect(AppRoutes.match(AppRoutes.chatPath('conv-researcher'))!.pattern, AppRoutes.chat);
      expect(AppRoutes.match('/chat/conv-researcher')!.id, 'conv-researcher');
      final details = AppRoutes.match(AppRoutes.botDetailsPath('bot-1', tab: 'settings'))!;
      expect(details.pattern, AppRoutes.botDetails);
      expect(details.query['tab'], 'settings');
      final runDetail = AppRoutes.match(AppRoutes.botRunDetailPath('bot-1', 'run-42'))!;
      expect(runDetail.pattern, AppRoutes.botRunDetail);
      expect(runDetail.params['id'], 'bot-1');
      expect(runDetail.params['runId'], 'run-42');
      expect(AppRoutes.match('/bot/bot-1/computer')!.pattern, AppRoutes.botComputer);
      expect(AppRoutes.match('/share')!.pattern, AppRoutes.share);
      expect(AppRoutes.match('/conversation/create')!.pattern, AppRoutes.conversationCreate);
      expect(AppRoutes.match('/conversation/c1/profile')!.pattern, AppRoutes.conversationProfile);
      expect(AppRoutes.match('/settings/token-usage')!.pattern, AppRoutes.settingsTokenUsage);
      expect(AppRoutes.match('/routines/editor?id=r1')!.query['id'], 'r1');
      expect(AppRoutes.match(AppRoutes.settingsImageGeneration)!.pattern, AppRoutes.settingsImageGeneration);
      expect(AppRoutes.match(AppRoutes.settingsTools)!.pattern, AppRoutes.settingsTools);
      expect(AppRoutes.match('/nope'), isNull);
    });
  });
}

class _StateCounter extends StatefulWidget {
  const _StateCounter({required this.onInit});

  final VoidCallback onInit;

  @override
  State<_StateCounter> createState() => _StateCounterState();
}

class _StateCounterState extends State<_StateCounter> {
  @override
  void initState() {
    super.initState();
    widget.onInit();
  }

  @override
  Widget build(BuildContext context) => const SizedBox.shrink();
}

class _ComposerPage extends StatefulWidget {
  const _ComposerPage();

  @override
  State<_ComposerPage> createState() => _ComposerPageState();
}

class _ComposerPageState extends State<_ComposerPage> {
  final TextEditingController _controller = TextEditingController();
  final FocusNode _focus = FocusNode();

  @override
  void dispose() {
    _controller.dispose();
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ColoredBox(
      color: BotSeatTheme.of(context).palette.background,
      child: Column(
        mainAxisAlignment: MainAxisAlignment.center,
        children: <Widget>[
          SizedBox(width: 300, child: BotSeatTextInput(controller: _controller, focusNode: _focus)),
          Text(context.tr('发送', 'Send')),
        ],
      ),
    );
  }
}
