import 'dart:io';

import 'package:botseat_mobile/features/plugins/plugin_logo.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_svg/flutter_svg.dart';
import 'package:flutter_test/flutter_test.dart';

const _fallbackKey = ValueKey<String>('logo-fallback');

Widget _host(Widget child) => Directionality(textDirection: TextDirection.ltr, child: Center(child: child));

PluginLogoImage _logo(String? source) => PluginLogoImage(
      source: source,
      size: 40,
      radius: 10,
      fallback: const SizedBox(key: _fallbackKey, width: 40, height: 40),
    );

void main() {
  group('bundled plugin icons', () {
    test('mirror the desktop icon set and exist on disk', () {
      final desktop = Directory('../desktop/src/assets/plugin-icons')
          .listSync()
          .map((e) => e.uri.pathSegments.last)
          .where((n) => n.endsWith('.png') || n.endsWith('.svg'))
          .toSet();
      expect(bundledPluginIcons.values.toSet(), desktop);
      for (final entry in bundledPluginIcons.entries) {
        expect(entry.value, startsWith('${entry.key}.'));
        expect(File('$pluginIconAssetDir/${entry.value}').existsSync(), isTrue, reason: entry.value);
      }
    });

    test('SVGs avoid <style> blocks, which flutter_svg ignores', () {
      for (final file in bundledPluginIcons.values.where((f) => f.endsWith('.svg'))) {
        final svg = File('$pluginIconAssetDir/$file').readAsStringSync();
        expect(svg.contains('<style'), isFalse, reason: file);
        expect(svg.contains('class='), isFalse, reason: file);
      }
    });
  });

  group('resolvePluginLogo', () {
    test('prefers a safe logoUrl, then the bundled asset, else null', () {
      expect(resolvePluginLogo(pluginKey: 'wechat'), 'assets/plugin-icons/wechat.png');
      expect(resolvePluginLogo(pluginKey: 'dropbox', logoUrl: ''), 'assets/plugin-icons/dropbox.svg');
      expect(resolvePluginLogo(pluginKey: 'wechat', logoUrl: 'https://x.test/a.png'), 'https://x.test/a.png');
      expect(
          resolvePluginLogo(pluginKey: 'custom', logoUrl: 'data:image/png;base64,AAAA'), 'data:image/png;base64,AAAA');
      expect(resolvePluginLogo(pluginKey: 'custom', logoUrl: 'javascript:alert(1)'), isNull);
      expect(resolvePluginLogo(pluginKey: 'whatsapp'), isNull);
    });
  });

  group('PluginLogoImage', () {
    testWidgets('renders a bundled PNG asset', (tester) async {
      await tester.pumpWidget(_host(_logo('assets/plugin-icons/wechat.png')));
      expect(find.byType(Image), findsOneWidget);
      expect(find.byKey(_fallbackKey), findsNothing);
    });

    testWidgets('renders a bundled SVG asset', (tester) async {
      await tester.pumpWidget(_host(_logo('assets/plugin-icons/dropbox.svg')));
      expect(find.byType(SvgPicture), findsOneWidget);
    });

    testWidgets('renders an SVG data URL', (tester) async {
      const svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><rect width="1" height="1"/></svg>';
      await tester.pumpWidget(_host(_logo(Uri.dataFromString(svg, mimeType: 'image/svg+xml').toString())));
      expect(find.byType(SvgPicture), findsOneWidget);
    });

    testWidgets('falls back when there is no source or the data URL is malformed', (tester) async {
      await tester.pumpWidget(_host(_logo(null)));
      expect(find.byKey(_fallbackKey), findsOneWidget);
      await tester.pumpWidget(_host(_logo('data:image/png;base64,%%%')));
      expect(find.byKey(_fallbackKey), findsOneWidget);
    });
  });
}
