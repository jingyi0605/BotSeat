import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/design_system/branding_watermark.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/router/deep_link_router.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

Map<String, dynamic> _sampleBrandingJson() => <String, dynamic>{
      'schemaVersion': 1,
      'enabled': true,
      'revision': 5,
      'identity': <String, dynamic>{
        'brandName': '星河智能助手',
        'shortName': '星河AI',
        'slogan': '安全可控的企业工作台',
        'copyrightText': '© 2026 星河科技',
        'hidePoweredBy': true,
        'hidePublicLinks': true,
      },
      'login': <String, dynamic>{
        'title': '登录星河工作台',
        'subtitle': '请使用域账号登录',
        'notice': '仅限内部员工使用',
        'backgroundFit': 'cover',
        'backgroundOverlayOpacity': 0.4,
      },
      'theme': <String, dynamic>{
        'accentColor': '#1D4ED8',
        'defaultAppearance': 'dark',
        'allowUserThemeOverride': false,
      },
      'workspace': <String, dynamic>{
        'welcomeTitle': '欢迎回到星河',
        'supportContact': 'IT 服务台 8888',
      },
      'watermark': <String, dynamic>{
        'enabled': true,
        'template': '{displayName} · {email} · {enterpriseName}',
        'opacity': 0.09,
        'angle': -20,
      },
      'client': <String, dynamic>{
        'enableRuntimeAppIcon': true,
      },
      'assets': <String, dynamic>{
        'appIconLight': <String, dynamic>{
          'assetId': 'a1',
          'slot': 'appIconLight',
          'url': '/api/v1/public/branding/assets/a1?v=abc',
        },
        'loginBackgroundLight': <String, dynamic>{
          'assetId': 'a2',
          'slot': 'loginBackgroundLight',
          'url': '/api/v1/public/branding/assets/a2?v=def',
        },
      },
    };

void main() {
  test('parses EnterpriseBrandingProfile, resolves asset & webclip URLs, and formats watermark', () {
    final profile = EnterpriseBrandingProfile.tryParse(_sampleBrandingJson());
    expect(profile, isNotNull);
    expect(profile!.enabled, isTrue);
    expect(profile.brandName, '星河智能助手');
    expect(profile.shortName, '星河AI');
    expect(profile.loginBackgroundOverlayOpacity, 0.4);
    expect(profile.parseCustomAccentColor(), const Color(0xFF1D4ED8));

    expect(
      profile.resolveAssetUrl('https://hub.xinghe.corp', 'loginBackgroundLight'),
      'https://hub.xinghe.corp/api/v1/public/branding/assets/a2?v=def',
    );
    expect(
      profile.iosWebClipUrl('https://hub.xinghe.corp', enterpriseSlug: 'xinghe'),
      'https://hub.xinghe.corp/api/v1/public/branding/ios-webclip?slug=xinghe',
    );
    expect(
      profile.formatWatermarkText(displayName: '周明远', email: 'zmy@xinghe.corp', enterpriseName: '星河科技'),
      '周明远 · zmy@xinghe.corp · 星河智能助手',
    );
  });

  test('BotSeatThemeData adapts low-contrast custom Hex accent colors for legibility', () {
    final lightTheme = BotSeatThemeData(
      brightness: Brightness.light,
      customAccentColor: const Color(0xFFFFEE00),
    );
    expect(contrastRatio(lightTheme.accent.color, const Color(0xFFFCFCFC)), greaterThanOrEqualTo(3.0));

    final darkTheme = BotSeatThemeData(
      brightness: Brightness.dark,
      customAccentColor: const Color(0xFF111122),
    );
    expect(contrastRatio(darkTheme.accent.color, const Color(0xFF111214)), greaterThanOrEqualTo(3.0));
  });

  testWidgets('AppController applies branding in Enterprise Space and resets cleanly when switching to Personal Space',
      (tester) async {
    final controller = AppController(
      seed: AppSeed.preview(),
      signedIn: true,
    );
    final enterpriseSpace = SavedSpace(
      id: 'space-ent-xinghe',
      kind: SpaceKind.enterprise,
      name: LocalizedText.same('星河科技'),
      serverUrl: 'https://hub.xinghe.corp',
      enterpriseName: '星河科技',
    );
    controller.addSpace(enterpriseSpace, activate: true);
    final profile = EnterpriseBrandingProfile.tryParse(_sampleBrandingJson())!;
    controller.applyEnterpriseBranding(profile, serverUrl: 'https://hub.xinghe.corp');

    expect(controller.enterpriseBranding?.brandName, '星河智能助手');
    expect(controller.activeBrandingCustomAccent, const Color(0xFF1D4ED8));

    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: AppScope(
          controller: controller,
          child: AppDesignHost(
            controller: controller,
            child: const SizedBox.expand(),
          ),
        ),
      ),
    );
    expect(find.byKey(const ValueKey<String>('enterprise-branding-watermark')), findsOneWidget);

    // Switch back to Personal Space -> branding & watermark must immediately clear
    // AND personal appearance/accent preferences must remain untouched!
    final personalSpace = controller.savedSpaces.firstWhere((s) => !s.isEnterprise);
    controller.switchSpace(personalSpace.id);
    await tester.pump();

    expect(controller.enterpriseBranding, isNull);
    expect(controller.activeBrandingCustomAccent, isNull);
    expect(controller.resolveBrightness(Brightness.light), Brightness.light);
    expect(controller.effectiveAccent, AccentColor.black);
    expect(find.byKey(const ValueKey<String>('enterprise-branding-watermark')), findsNothing);
    expect(find.byType(BrandingWatermarkOverlay), findsNothing);
  });

  test('DeepLinkRouter accepts /v1/enterprise/open for Home Screen enterprise shortcuts', () {
    final res = DeepLinkRouter.parse('botseat://app/v1/enterprise/open?hub=https%3A%2F%2Fhub.xinghe.corp');
    expect(res, isNotNull);
    expect(res!.routeName, AppRoutes.directory);
    expect(res.enterpriseHubUrl, 'https://hub.xinghe.corp');
  });
}
