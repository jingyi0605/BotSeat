import 'package:botseat_mobile/features/directory/directory_screen.dart';
import 'package:botseat_mobile/features/settings/model_settings_screen.dart';
import 'package:botseat_mobile/main.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

/// Concrete paths covering every [AppRoutes.all] pattern plus tab / query
/// variants and every seeded chat (each exercises different rich cards).
const List<String> kSmokePaths = <String>[
  AppRoutes.login,
  AppRoutes.directory,
  '/chat/conv-researcher',
  '/chat/conv-engineer',
  '/chat/conv-sales',
  '/chat/conv-home',
  '/chat/conv-finance',
  '/chat/conv-weekly',
  AppRoutes.outbox,
  AppRoutes.messageSearch,
  AppRoutes.conversationCreate,
  '/conversation/conv-weekly/profile',
  AppRoutes.settings,
  AppRoutes.settingsModels,
  AppRoutes.settingsImageGeneration,
  AppRoutes.settingsTools,
  AppRoutes.settingsTokenUsage,
  AppRoutes.settingsAppearance,
  AppRoutes.settingsNotifications,
  AppRoutes.settingsTimezone,
  AppRoutes.settingsNetwork,
  AppRoutes.account,
  AppRoutes.plugins,
  '/bot/bot-researcher/details',
  '/bot/bot-researcher/details?tab=settings',
  '/bot/bot-researcher/settings',
  '/bot/bot-researcher/memory',
  '/bot/bot-researcher/library',
  '/bot/bot-researcher/computer',
  '/bot/bot-researcher/runs/run-export-pdf',
  AppRoutes.outcomes,
  '/outcomes?tab=calendar',
  '/outcomes?tab=library',
  AppRoutes.routines,
  AppRoutes.routineEditor,
  '/routines/editor?id=rt-price&bot=bot-researcher',
  AppRoutes.calendarSettings,
  AppRoutes.share,
  AppRoutes.mediaViewer,
  AppRoutes.documentViewer,
  AppRoutes.stage1Harness,
];

void main() {
  test('smoke list covers every AppRoutes pattern', () {
    final covered = <String>{
      for (final path in kSmokePaths) AppRoutes.match(path)!.pattern,
    };
    expect(covered, containsAll(AppRoutes.all));
    expect(AppRoutes.all.length, greaterThanOrEqualTo(30));
  });

  test('AppRoutes.match resolves params and queries', () {
    final chat = AppRoutes.match(AppRoutes.chatPath('conv-researcher'))!;
    expect(chat.pattern, AppRoutes.chat);
    expect(chat.id, 'conv-researcher');
    final outcomes = AppRoutes.match(AppRoutes.outcomesPath(tab: 'calendar'))!;
    expect(outcomes.pattern, AppRoutes.outcomes);
    expect(outcomes.query['tab'], 'calendar');
    final editor = AppRoutes.match(AppRoutes.routineEditorPath(routineId: 'rt-price', botId: 'bot-researcher'))!;
    expect(editor.query, <String, String>{'id': 'rt-price', 'bot': 'bot-researcher'});
    expect(AppRoutes.match('/nope/never'), isNull);
    expect(AppRoutes.personalOnly, contains(AppRoutes.settingsModels));
  });

  testWidgets('BotSeatMobileApp boots cleanly into DirectoryScreen', (tester) async {
    useViewport(tester);
    await tester.pumpWidget(const BotSeatMobileApp(enableBackgroundCoreBoot: false));
    await pumpFrames(tester);
    expect(find.byType(DirectoryScreen), findsOneWidget);
    expect(byKey('directory-list'), findsOneWidget);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 3));
  });

  const viewports = <String, Size>{'412x915': kPixel9ProXl, '440x956': kIphoneProMax};
  const brightnesses = <Brightness>[Brightness.light, Brightness.dark];

  for (final enterprise in <bool>[false, true]) {
    for (final brightness in brightnesses) {
      for (final viewport in viewports.entries) {
        final mode = '${enterprise ? 'enterprise' : 'personal'} ${brightness.name} ${viewport.key}';
        group('smoke $mode', () {
          for (final path in kSmokePaths) {
            testWidgets(path, (tester) async {
              useViewport(tester, logical: viewport.value);
              final controller = makeController(enterprise: enterprise, brightness: brightness);
              expect(controller.isEnterprise, enterprise);
              await pumpRoute(tester, controller, path);

              // Zero exceptions: overflows and glass budget violations are
              // reported through FlutterError and surface here.
              expect(tester.takeException(), isNull, reason: path);
              // The Stage 1 FFI harness is a plain Material dev tool (no glass).
              expectGlassBudget(tester, requireScope: path != AppRoutes.stage1Harness);

              if (path == AppRoutes.settingsModels) {
                expect(byKey(kEnterpriseModelManagedByHub), enterprise ? findsOneWidget : findsNothing);
                expect(byKey('model-settings-screen'), enterprise ? findsNothing : findsOneWidget);
              }
              await disposeApp(tester, controller);
            });
          }
        });
      }
    }
  }
}
