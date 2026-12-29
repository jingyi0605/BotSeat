import 'dart:io';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/provider_logo.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_svg/flutter_svg.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

Widget _host(Widget child, {Brightness brightness = Brightness.light}) => Directionality(
      textDirection: TextDirection.ltr,
      child: BotSeatTheme(
        data: BotSeatThemeData(brightness: brightness),
        child: Center(child: child),
      ),
    );

void main() {
  group('bundled provider icons', () {
    test('mirror the desktop provider-icons set and exist on disk', () {
      final desktop = Directory('../desktop/src/assets/provider-icons')
          .listSync()
          .map((e) => e.uri.pathSegments.last)
          .where((n) => n.endsWith('.svg'))
          .toSet();
      expect(bundledProviderIcons.values.toSet(), desktop);
      for (final entry in bundledProviderIcons.entries) {
        expect(entry.value, '${entry.key}.svg');
        expect(File('$providerIconAssetDir/${entry.value}').existsSync(), isTrue, reason: entry.value);
      }
    });

    test('SVGs avoid <style> blocks and class attributes, which flutter_svg ignores', () {
      for (final file in bundledProviderIcons.values) {
        final svg = File('$providerIconAssetDir/$file').readAsStringSync();
        expect(svg.contains('<style'), isFalse, reason: file);
        expect(svg.contains('class='), isFalse, reason: file);
      }
    });
  });

  group('resolveProviderIcon', () {
    test('maps canonical preset/provider IDs identically to desktop and backend presets.rs', () {
      expect(resolveProviderIcon(providerId: 'openai'), 'openai');
      expect(resolveProviderIcon(providerId: 'openai-codex'), 'openai');
      expect(resolveProviderIcon(providerId: 'anthropic'), 'anthropic');
      expect(resolveProviderIcon(providerId: 'claude-code'), 'claude-color');
      expect(resolveProviderIcon(providerId: 'deepseek-api'), 'deepseek-color');
      expect(resolveProviderIcon(providerId: 'gemini-api'), 'gemini-color');
      expect(resolveProviderIcon(providerId: 'google-ai-ultra'), 'gemini-color');
      expect(resolveProviderIcon(providerId: 'volcengine-ark-api'), 'volcengine-color');
      expect(resolveProviderIcon(providerId: 'openrouter'), 'openrouter');
      expect(resolveProviderIcon(providerId: 'qwen-cn-api'), 'qwen-color');
      expect(resolveProviderIcon(providerId: 'zhipu-api'), 'zhipu-color');
      expect(resolveProviderIcon(providerId: 'moonshot-cn-api'), 'kimi');
      expect(resolveProviderIcon(providerId: 'minimax-api'), 'minimax-color');
      expect(resolveProviderIcon(providerId: 'siliconflow-cn-api'), 'siliconcloud-color');
      expect(resolveProviderIcon(providerId: 'ollama-local'), 'ollama');
    });

    test('normalizes UUID-suffixed profile IDs and legacy protocol suffixes', () {
      expect(
        resolveProviderIcon(providerId: 'volcengine-ark-api.0195aabbccdd00112233445566778899'),
        'volcengine-color',
      );
      expect(resolveProviderIcon(providerId: 'deepseek-api.abcdef0123456789abcdef0123456789'), 'deepseek-color');
      expect(resolveProviderIcon(providerId: 'volcengine-ark-api-chat'), 'volcengine-color');
      expect(resolveProviderIcon(providerId: 'deepseek-api-responses'), 'deepseek-color');
    });

    test('prefers explicit icon key, then presetId, providerId, display name, model, and apiFormat', () {
      expect(resolveProviderIcon(icon: 'claude-color', providerId: 'anthropic', name: 'Anthropic'), 'claude-color');
      expect(
        resolveProviderIcon(presetId: 'volcengine-ark-api', providerId: 'custom-1', name: 'Ark Prod'),
        'volcengine-color',
      );
      expect(resolveProviderIcon(name: '火山引擎方舟'), 'volcengine-color');
      expect(resolveProviderIcon(name: 'Google Gemini'), 'gemini-color');
      expect(resolveProviderIcon(model: 'deepseek-r1'), 'deepseek-color');
      expect(resolveProviderIcon(model: 'gpt-5.5'), 'openai');
      expect(resolveProviderIcon(model: 'claude-sonnet-5.5'), 'claude-color');
      expect(resolveProviderIcon(apiFormat: 'openai-completions'), 'generic-openai-chat');
      expect(resolveProviderIcon(apiFormat: 'openai-responses'), 'generic-openai-responses');
      expect(resolveProviderIcon(apiFormat: 'anthropic-messages'), 'generic-anthropic-messages');
      expect(resolveProviderIcon(providerId: 'custom.acme', name: 'My Gateway'), isNull);
    });
  });

  group('ProviderLogo widget', () {
    testWidgets('renders color SVG without colorFilter and monochrome SVG with theme colorFilter', (tester) async {
      await tester.pumpWidget(_host(const ProviderLogo(providerId: 'deepseek-api', size: 32)));
      final colorSvg = tester.widget<SvgPicture>(find.byType(SvgPicture));
      expect(colorSvg.colorFilter, isNull);
      expect(find.byKey(const ValueKey<String>('provider-logo-svg-deepseek-color')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('provider-logo-fallback')), findsNothing);

      await tester.pumpWidget(_host(const ProviderLogo(providerId: 'openai', size: 32), brightness: Brightness.dark));
      final monoSvg = tester.widget<SvgPicture>(find.byType(SvgPicture));
      expect(monoSvg.colorFilter, isNotNull);
      expect(find.byKey(const ValueKey<String>('provider-logo-svg-openai')), findsOneWidget);
    });

    testWidgets('renders neutral fallback icon for unknown providers', (tester) async {
      await tester.pumpWidget(_host(const ProviderLogo(providerId: 'custom.internal', name: 'Acme Gateway', size: 32)));
      expect(find.byType(SvgPicture), findsNothing);
      expect(find.byKey(const ValueKey<String>('provider-logo-fallback')), findsOneWidget);
    });

    testWidgets('ModelSettingsScreen renders provider logos for models and providers at 390x844 with no overflow', (
      tester,
    ) async {
      useViewport(tester, logical: const Size(390, 844));
      final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
      controller.updateSettings(
        (c) => c.copyWith(
          defaultProviderId: 'volcengine-ark-api.0195aabbccdd00112233445566778899',
          defaultModel: 'doubao-seed-1-6-250615',
          defaultReasoning: 'medium',
          quickModel: 'gpt-4.1-mini',
        ),
      );
      controller.applyProviders(const <ModelProviderSummary>[
        ModelProviderSummary(
          id: 'volcengine-ark-api.0195aabbccdd00112233445566778899',
          presetId: 'volcengine-ark-api',
          icon: 'volcengine-color',
          name: '火山引擎',
          detail: LocalizedText.same('https://ark.cn-beijing.volces.com/api/v3'),
        ),
        ModelProviderSummary(
          id: 'openrouter',
          presetId: 'openrouter',
          icon: 'openrouter',
          name: 'OpenRouter',
          detail: LocalizedText.same('https://openrouter.ai/api/v1'),
        ),
        ModelProviderSummary(
          id: 'custom.acme',
          name: 'Internal Gateway',
          detail: LocalizedText.same('https://llm.internal.example/v1'),
        ),
      ]);

      await pumpRoute(tester, controller, AppRoutes.settingsModels);

      expect(byKey('model-settings-screen'), findsOneWidget);
      // Hero default model shows Volcengine logo; fast model shows OpenAI logo.
      expect(
        find.descendant(
          of: byKey('model-hero'),
          matching: find.byKey(const ValueKey<String>('provider-logo-svg-volcengine-color')),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: byKey('model-fast'),
          matching: find.byKey(const ValueKey<String>('provider-logo-svg-openai')),
        ),
        findsOneWidget,
      );
      // Provider list shows Volcengine, OpenRouter, and neutral fallback for unknown custom gateway.
      expect(
        find.descendant(
          of: byKey('provider-openrouter'),
          matching: find.byKey(const ValueKey<String>('provider-logo-svg-openrouter')),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: byKey('provider-custom.acme'),
          matching: find.byKey(const ValueKey<String>('provider-logo-fallback')),
        ),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });
}
