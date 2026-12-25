import 'dart:io';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import 'test_harness.dart';

Widget _column(List<Widget> children) => GlassBackdrop(
      child: Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            for (final c in children) Padding(padding: const EdgeInsets.all(4), child: c),
          ],
        ),
      ),
    );

Widget _surface(GlassTier tier, {String label = 'glass'}) => LiquidGlassSurface(
      tier: tier,
      width: 160,
      height: 44,
      debugLabel: label,
      child: Center(child: Text(label)),
    );

void main() {
  group('GlassTier materials', () {
    testWidgets('subtle and card create zero BackdropFilter passes', (tester) async {
      usePhoneViewport(tester);
      await tester.pumpWidget(glassTestApp(
        home: _column(<Widget>[
          _surface(GlassTier.subtle),
          _surface(GlassTier.card),
          for (var i = 0; i < 14; i++) _surface(GlassTier.subtle, label: 'row $i'),
        ]),
      ));
      expect(find.byType(LiquidGlassSurface), findsNWidgets(16));
      expect(find.byType(BackdropFilter), findsNothing);
    });

    testWidgets('floating and overlay render live blur in liquidFull', (tester) async {
      final registry = GlassBudgetRegistry();
      await tester.pumpWidget(glassTestApp(
        registry: registry,
        home: _column(<Widget>[_surface(GlassTier.floating), _surface(GlassTier.overlay)]),
      ));
      expect(find.byType(BackdropFilter), findsNWidgets(2));
      expect(find.byKey(const ValueKey<String>('liquid-glass-full')), findsNWidgets(2));
      expect(find.byType(ClipRRect), findsNWidgets(2));
      expect(registry.activeCount, 2);
      expect(tester.takeException(), isNull);
    });

    for (final dark in <bool>[false, true]) {
      testWidgets('floating glass renders in ${dark ? 'Obsidian dark' : 'Ceramic light'}', (tester) async {
        await tester.pumpWidget(glassTestApp(
          brightness: dark ? Brightness.dark : Brightness.light,
          home: _column(<Widget>[_surface(GlassTier.floating, label: '玻璃 Glass')]),
        ));
        expect(find.text('玻璃 Glass'), findsOneWidget);
        expect(find.byType(BackdropFilter), findsOneWidget);
      });
    }

    testWidgets('frostedLite keeps a single blur, solidAccessible removes it', (tester) async {
      await tester.pumpWidget(glassTestApp(
        quality: GlassQuality.frostedLite,
        home: _column(<Widget>[_surface(GlassTier.floating)]),
      ));
      expect(find.byType(BackdropFilter), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('liquid-glass-frosted')), findsOneWidget);

      final registry = GlassBudgetRegistry();
      await tester.pumpWidget(glassTestApp(
        quality: GlassQuality.solidAccessible,
        registry: registry,
        home: _column(<Widget>[for (var i = 0; i < 6; i++) _surface(GlassTier.floating, label: 's$i')]),
      ));
      expect(find.byType(BackdropFilter), findsNothing);
      expect(find.byKey(const ValueKey<String>('liquid-glass-solid')), findsNWidgets(6));
      expect(registry.activeCount, 0, reason: 'solid panels never consume blur budget');
      expect(tester.takeException(), isNull);
    });
  });

  group('GlassBudgetGuard', () {
    testWidgets('three live surfaces are within budget', (tester) async {
      final registry = GlassBudgetRegistry();
      await tester.pumpWidget(glassTestApp(
        registry: registry,
        home: _column(<Widget>[for (var i = 0; i < 3; i++) _surface(GlassTier.floating, label: 'f$i')]),
      ));
      expect(registry.activeCount, 3);
      expect(registry.isOverBudget, isFalse);
      expect(tester.takeException(), isNull);
    });

    testWidgets('a fourth live blur surface trips the debug assertion', (tester) async {
      final registry = GlassBudgetRegistry();
      await tester.pumpWidget(glassTestApp(
        registry: registry,
        home: _column(<Widget>[for (var i = 0; i < 4; i++) _surface(GlassTier.floating, label: 'f$i')]),
      ));
      final error = tester.takeException();
      expect(error, isA<GlassBudgetExceededError>());
      expect(error.toString(), contains('4 live blur surfaces'));
      expect(registry.activeCount, 4);
      expect(registry.isOverBudget, isTrue);
    });

    testWidgets('a capsule row sharing one backdrop counts as one surface', (tester) async {
      final registry = GlassBudgetRegistry();
      await tester.pumpWidget(glassTestApp(
        registry: registry,
        home: GlassBackdrop(
          child: Stack(
            children: <Widget>[
              Positioned(
                top: 0,
                left: 0,
                right: 0,
                child: FloatingTopCapsuleBar(
                  leading: GlassIconCapsuleButton(icon: BotSeatIcons.chevronLeft, onPressed: () {}),
                  title: const GlassTitlePill(title: '研究员'),
                  trailing: <Widget>[
                    GlassCapsuleGroup(children: <Widget>[
                      GlassIconCapsuleButton(icon: BotSeatIcons.phone, embedded: true, onPressed: () {}),
                      GlassIconCapsuleButton(icon: BotSeatIcons.display, embedded: true, onPressed: () {}),
                    ]),
                  ],
                ),
              ),
              Positioned(
                left: 0,
                right: 0,
                bottom: 0,
                child: FloatingBottomCapsuleBar(children: <Widget>[
                  GlassIconCapsuleButton(icon: BotSeatIcons.gear, onPressed: () {}),
                  const Expanded(child: LiquidGlassSurface(height: 48, child: Center(child: Text('2 个正在工作')))),
                  GlassIconCapsuleButton(icon: BotSeatIcons.gridPlus, onPressed: () {}),
                ]),
              ),
              Center(child: _surface(GlassTier.floating, label: 'voice pill')),
            ],
          ),
        ),
      ));
      // 4 + 3 glass capsules on screen, but only 3 budget slots: top row,
      // bottom row and the standalone pill.
      expect(find.byType(BackdropFilter), findsNWidgets(7));
      expect(find.byType(BackdropGroup), findsNWidgets(2));
      expect(registry.activeCount, 3);
      expect(tester.takeException(), isNull);
    });

    testWidgets('unmounting releases budget slots', (tester) async {
      final registry = GlassBudgetRegistry();
      await tester.pumpWidget(glassTestApp(
        registry: registry,
        home: _column(<Widget>[_surface(GlassTier.floating), _surface(GlassTier.overlay)]),
      ));
      expect(registry.activeCount, 2);
      await tester.pumpWidget(glassTestApp(registry: registry, home: _column(<Widget>[_surface(GlassTier.card)])));
      expect(registry.activeCount, 0);
    });
  });

  group('Liquid glass shader', () {
    testWidgets('fragment shader asset compiles and loads', (tester) async {
      final loaded = await tester.runAsync(LiquidGlassShader.preload);
      expect(loaded, isTrue);
      expect(LiquidGlassShader.isReady, isTrue);

      // Paint once with the shader overlay active.
      await tester.pumpWidget(glassTestApp(home: _column(<Widget>[_surface(GlassTier.floating, label: 'shader')])));
      await tester.pump();
      expect(tester.takeException(), isNull);
      LiquidGlassShader.debugReset();
    });

    test('shader source uses strictly ascending smoothstep bounds', () async {
      // Guard against the GLSL undefined behaviour of edge0 > edge1.
      final source = await _readShaderSource();
      expect(source, contains('1.0 - smoothstep(0.0, rimWidth, -sdf)'));
      for (final name in <String>['uSize', 'uDpr', 'uRadius', 'uRimWidth', 'uPressBoost', 'uTintColor', 'uIsDark', 'uBackgroundTex']) {
        expect(source, contains(name));
      }
      expect(source, contains('#include <flutter/runtime_effect.glsl>'));
    });

    test('shader is a highp screen-space backdrop filter with GLES Y flip', () async {
      final source = await _readShaderSource();
      expect(source, contains('precision highp float;'));
      for (final name in <String>['uRectOrigin', 'uRectSize', 'uSaturation', 'uBrightness', 'uRefractionStrength', 'uChromaticAberration']) {
        expect(source, contains(name));
      }
      expect(source, contains('#ifdef IMPELLER_TARGET_OPENGLES'));
      // ImageFilter.shader contract: first uniform is the engine-bound vec2
      // size, the first sampler is the engine-bound backdrop.
      final firstUniform = RegExp(r'^uniform\s+(\w+)\s+(\w+);', multiLine: true).firstMatch(source)!;
      expect(firstUniform.group(1), 'vec2');
      expect(firstUniform.group(2), 'uSize');
      // Convex lens bevel + coverage-masked premultiplied output.
      expect(source, contains('1.0 - sqrt(max(0.0, 1.0 - e * e))'));
      expect(source, contains('clamp(0.5 - sdf, 0.0, 1.0)'));
      // impellerc: no early returns alongside samplers.
      expect(RegExp(r'void main\(\)[\s\S]*\breturn\b').hasMatch(source), isFalse);
    });

    testWidgets('backdrop shader uniform layout matches the GLSL declaration', (tester) async {
      final loaded = await tester.runAsync(LiquidGlassShader.preload);
      expect(loaded, isTrue);
      final shader = LiquidGlassShader.createBackdropShader(
        physicalRect: const Rect.fromLTWH(30, 120, 600, 150),
        dpr: 3,
        physicalRadius: 2997,
        tokens: GlassMaterialTokens.ceramic,
        isDark: false,
        tint: GlassMaterialTokens.ceramic.shaderTint,
      );
      expect(shader, isNotNull);
      // 2 engine-bound (uSize) + 19 app floats: the last app float (uPressBoost)
      // is writable, the next index is out of range.
      shader!.setFloat(LiquidGlassShader.firstAppUniform + 18, 0);
      expect(() => shader.setFloat(LiquidGlassShader.firstAppUniform + 19, 0), throwsA(anything));
      shader.dispose();
      // The test renderer is not Impeller: floating glass keeps the blur path.
      expect(LiquidGlassShader.backdropSupported, isFalse);
      await tester.pumpWidget(glassTestApp(home: _column(<Widget>[_surface(GlassTier.floating, label: 'lens')])));
      expect(find.byType(BackdropFilter), findsOneWidget);
      expect(tester.takeException(), isNull);
      LiquidGlassShader.debugReset();
    });

    test('glass tokens carry the liquid refraction parameters', () {
      const light = GlassMaterialTokens.ceramic;
      const dark = GlassMaterialTokens.obsidian;
      expect(light.liquidSigma, 8);
      expect(dark.liquidSigma, 9);
      expect(light.liquidSigma, lessThan(light.floatingSigma));
      expect(light.shaderTintStrong.a, greaterThan(light.shaderTint.a));
      expect(dark.shaderTintStrong.a, greaterThan(dark.shaderTint.a));
      expect(light.refractionStrength, closeTo(0.40, 1e-9));
      expect(dark.refractionStrength, closeTo(0.44, 1e-9));
      expect(light.rimWidthLogical, 14);
    });
  });
}

Future<String> _readShaderSource() async {
  // Tests run with the package root as the working directory.
  return File('shaders/liquid_glass.frag').readAsStringSync();
}
