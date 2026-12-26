import 'dart:convert';
import 'dart:typed_data';

import 'package:botseat_mobile/features/bot_details/bot_details_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_memory_and_library_screens.dart';
import 'package:botseat_mobile/features/bot_details/bot_settings_screen.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/rich_media/document_viewer_screen.dart';
import 'package:botseat_mobile/features/rich_media/media_viewer_screen.dart';
import 'package:botseat_mobile/features/routines/routines_screens.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

const String _botId = 'bot-researcher';

class _LibraryBackend extends LiveBackendService {
  _LibraryBackend({required super.controller});

  final requests = <String>[];

  @override
  Future<Uint8List?> fetchAssetBytes({required String cacheKey, required String apiPath}) async {
    requests.add(apiPath);
    final bytes = utf8.encode('city,total\nOslo,42');
    await Future<void>.delayed(Duration.zero);
    controller.putAssetBytes(cacheKey, bytes);
    return bytes;
  }
}

/// Gives the researcher one library entry of each thumbnail family.
void _seedResearcherLibrary(AppController controller) {
  controller.applyLibrary(<LibraryEntry>[
    ...controller.library.where((e) => e.botId != _botId),
    const LibraryEntry(
      id: 'lib-vendor-pdf',
      title: LocalizedText('供应商价格对比.pdf', 'Vendor pricing.pdf'),
      kind: LibraryKind.pdf,
      meta: LocalizedText('今天', 'Today'),
      botId: _botId,
    ),
    const LibraryEntry(
      id: 'lib-r-xlsx',
      title: LocalizedText('预算.xlsx', 'Budget.xlsx'),
      kind: LibraryKind.xlsx,
      meta: LocalizedText('昨天', 'Yesterday'),
      botId: _botId,
    ),
    const LibraryEntry(
      id: 'lib-r-png',
      title: LocalizedText('首屏插画.png', 'Hero.png'),
      kind: LibraryKind.image,
      meta: LocalizedText('周一', 'Mon'),
      botId: _botId,
    ),
    const LibraryEntry(
      id: 'lib-r-note',
      title: LocalizedText('会议纪要', 'Meeting notes'),
      kind: LibraryKind.note,
      meta: LocalizedText('周一', 'Mon'),
      botId: _botId,
    ),
    const LibraryEntry(
      id: 'lib-r-json',
      title: LocalizedText('sso.json', 'sso.json'),
      kind: LibraryKind.json,
      meta: LocalizedText('周日', 'Sun'),
      botId: _botId,
    ),
  ]);
}

/// Clears every per-bot list so the screen renders its empty states.
void _clearResearcherData(AppController controller) {
  controller.applyTasks(controller.tasks.where((t) => t.botId != _botId).toList());
  controller.applyLibrary(controller.library.where((e) => e.botId != _botId).toList());
  controller.applyRoutines(controller.routines.where((r) => r.botId != _botId).toList());
  for (final m in controller.memoriesFor(_botId)) {
    controller.removeMemory(m.id);
  }
}

Future<void> _pop(WidgetTester tester) async {
  tester.state<NavigatorState>(find.byType(Navigator).first).pop();
  await pumpFrames(tester, frames: 8);
}

void main() {
  group('BotDetailsScreen (06-bot-details)', () {
    for (final viewport in <Size>[kPixel9ProXl, kIphoneProMax]) {
      for (final brightness in Brightness.values) {
        testWidgets('renders ${brightness.name} at ${viewport.width.toInt()}x${viewport.height.toInt()} without overflow',
            (tester) async {
          useViewport(tester, logical: viewport);
          final controller = makeController(brightness: brightness);
          _seedResearcherLibrary(controller);
          await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

          expect(find.byType(BotDetailsScreen), findsOneWidget);
          expect(byKey('bot-details-memory-btn'), findsOneWidget);
          expect(byKey('bot-details-settings-btn'), findsOneWidget);
          expect(byKey('bot-duplicate-btn'), findsNothing);
          expect(byKey('bot-details-glow'), findsOneWidget);
          expect(byKey('bot-details-name'), findsOneWidget);
          expect(find.text('正在工作'), findsOneWidget);
          expect(find.text('仅你可用'), findsOneWidget);
          for (final k in <String>['bot-details-qa-chat', 'bot-details-qa-call', 'bot-details-qa-computer', 'bot-details-settings-btn']) {
            expect(byKey(k), findsOneWidget);
          }
          // No title pill in the top bar: the bot name only appears in the hero.
          expect(find.text('研究员'), findsOneWidget);

          // Active tasks with a progress bar for the stepped task.
          expect(byKey('bot-details-task-task-vendor'), findsOneWidget);
          expect(byKey('bot-details-task-progress-task-vendor'), findsOneWidget);
          expect(byKey('bot-details-task-progress-task-brief'), findsNothing);

          // Inline memory section removed; only the top memory button remains.
          expect(byKey('bot-details-memory-all'), findsNothing);
          expect(byKey('bot-details-memory-mem-1'), findsNothing);

          // Library: 4 tiles max even with 5 entries.
          await tester.ensureVisible(byKey('bot-details-file-lib-vendor-pdf'));
          await tester.pump();
          for (final id in <String>['lib-vendor-pdf', 'lib-r-xlsx', 'lib-r-png', 'lib-r-note']) {
            expect(byKey('bot-details-file-$id'), findsOneWidget);
          }
          expect(byKey('bot-details-file-lib-r-json'), findsNothing);
          expect(find.text('PDF'), findsOneWidget);
          expect(find.text('XLSX'), findsOneWidget);
          expect(find.text('PNG'), findsOneWidget);
          expect(find.text('笔记'), findsOneWidget);

          await tester.ensureVisible(byKey('bot-details-routine-rt-price'));
          await tester.pump();
          expect(byKey('bot-details-routine-toggle-rt-price'), findsOneWidget);

          expect(tester.takeException(), isNull);
          expectGlassBudget(tester);
          await disposeApp(tester, controller);
        });
      }
    }

    testWidgets('library shows real note, CSV and image content and only requests visible missing assets', (tester) async {
      useViewport(tester, logical: const Size(360, 800));
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final live = _LibraryBackend(controller: controller);
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);
      final sha = 'a' * 64;
      final image = base64Decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=',
      );
      controller.putAssetBytes(sha, image);
      const csvPath = '/api/v0/outcomes/one/outputs/two/file';
      controller.applyLibrary([
        for (final item in <Map<String, Object>>[
          {'id': 'note', 'kind': 'note', 'title': '记录', 'searchSnippet': '记录\n今天核对了三项数据。'},
          {'id': 'csv', 'file': {'fileName': 'sales.csv', 'byteSize': 20}, 'outputFileUrl': csvPath},
          {'id': 'photo', 'title': 'Photo', 'mimeType': 'image/png', 'assetSha256': sha},
          {'id': 'large', 'title': 'Large.jpg', 'assetSha256': 'b' * 64, 'byteSize': 12000000},
          {'id': 'hidden', 'title': 'Hidden.webp', 'assetSha256': 'c' * 64},
        ])
          LiveBackendService.parseLibraryEntry({...item, 'botId': _botId}).copyWith(pinned: true),
      ]);
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));
      final photo = byKey('bot-details-file-photo');
      await tester.ensureVisible(photo);
      await pumpFrames(tester);

      expect(find.text('记录'), findsOneWidget);
      expect(find.text('今天核对了三项数据。'), findsOneWidget);
      expect(find.text('CSV'), findsOneWidget);
      expect(find.text('city,total\nOslo,42'), findsOneWidget);
      expect(find.text('Large.jpg'), findsOneWidget);
      expect(live.requests, [csvPath]);
      final thumbnail = tester.widget<Image>(find.descendant(of: photo, matching: find.byType(Image)));
      expect(thumbnail.fit, BoxFit.cover);
      await tester.runAsync(() => precacheImage(thumbnail.image, tester.element(photo)));
      await tester.pump();
      final pixels = tester.widget<RawImage>(find.descendant(of: photo, matching: find.byType(RawImage)));
      expect(pixels.image, isNotNull);

      await tapAndPump(tester, photo, frames: 10);
      expect(tester.widget<MediaViewerScreen>(find.byType(MediaViewerScreen)).args!.items.single.imageBytes, same(image));
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    for (final enterprise in <bool>[false, true]) {
      testWidgets('model pill ${enterprise ? 'hidden in enterprise' : 'shown in personal'} space', (tester) async {
        useViewport(tester);
        final controller = makeController(enterprise: enterprise);
        await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));
        final bot = controller.botById(_botId)!;
        if (enterprise) {
          expect(byKey('bot-details-model-pill'), findsNothing);
          expect(find.text(bot.model), findsNothing);
        } else {
          expect(byKey('bot-details-model-pill'), findsOneWidget);
          expect(find.text(bot.model), findsOneWidget);
        }
        expect(byKey('bot-details-private-pill'), findsOneWidget);
        expect(tester.takeException(), isNull);
        await disposeApp(tester, controller);
      });
    }

    testWidgets('quick actions open chat, computer and show feedback', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      await tapAndPump(tester, byKey('bot-details-qa-chat'), frames: 10);
      expect(find.byType(ChatScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-qa-computer'), frames: 10);
      expect(find.byType(BotDetailsScreen, skipOffstage: false), findsNWidgets(2));
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-settings-btn'), frames: 10);
      expect(find.byType(BotSettingsScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-qa-call'));
      expect(find.text('实时语音模块将在阶段 4 启用'), findsOneWidget);
      await pumpFrames(tester, frames: 25);
      expect(byKey('bot-details-toast'), findsNothing);

      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('top memory button, library tiles and section links navigate', (tester) async {
      useViewport(tester);
      final controller = makeController();
      _seedResearcherLibrary(controller);
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      await tapAndPump(tester, byKey('bot-details-memory-btn'), frames: 10);
      expect(find.byType(BotMemoryScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-file-lib-vendor-pdf'), frames: 10);
      expect(find.byType(DocumentViewerScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-file-lib-r-png'), frames: 10);
      expect(find.byType(MediaViewerScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-library-all'), frames: 10);
      expect(find.byType(BotLibraryScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-routines-manage'), frames: 10);
      expect(find.byType(RoutinesScreen), findsOneWidget);
      await _pop(tester);

      expect(find.byType(BotDetailsScreen), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('routine toggle and activity sheet work', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      final before = controller.routinesFor(_botId).firstWhere((r) => r.id == 'rt-price').enabled;
      await tapAndPump(tester, byKey('bot-details-routine-toggle-rt-price'));
      expect(controller.routinesFor(_botId).firstWhere((r) => r.id == 'rt-price').enabled, !before);

      await tapAndPump(tester, byKey('bot-details-activity-btn'), frames: 10);
      expect(find.text('正在进行的工作'), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    for (final brightness in Brightness.values) {
      testWidgets('empty data renders compact empty states (${brightness.name})', (tester) async {
        useViewport(tester, logical: kPixel9ProXl);
        final controller = makeController(brightness: brightness);
        _clearResearcherData(controller);
        await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

        expect(byKey('bot-details-tasks-empty'), findsOneWidget);
        expect(byKey('bot-details-memory-empty'), findsNothing);
        await tester.ensureVisible(byKey('bot-details-routines-empty'));
        await tester.pump();
        expect(byKey('bot-details-library-empty'), findsOneWidget);
        expect(byKey('bot-details-routines-empty'), findsOneWidget);
        expect(find.text('0 份'), findsNothing); // libraryCount 36 still reported by the bot profile

        await tapAndPump(tester, byKey('bot-details-routines-empty'), frames: 10);
        expect(find.byType(RoutinesScreen), findsOneWidget);
        await _pop(tester);
        await tapAndPump(tester, byKey('bot-details-memory-btn'), frames: 10);
        expect(find.byType(BotMemoryScreen), findsOneWidget);

        expect(tester.takeException(), isNull);
        expectGlassBudget(tester);
        await disposeApp(tester, controller);
      });
    }

    testWidgets('empty bot list renders a loading placeholder instead of throwing', (tester) async {
      useViewport(tester);
      final controller = makeController();
      controller.applyBots(const <BotProfile>[]);
      await pumpScreen(tester, controller, const BotDetailsScreen(botId: _botId));

      expect(byKey('bot-details-loading'), findsOneWidget);
      expect(byKey('bot-details-memory-btn'), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('BotMemoryScreen in liveBackend mode hides mock dream proposals', (tester) async {
      useViewport(tester);
      final controller = makeController();
      controller.setConnectionMode(ConnectionMode.liveBackend);
      await pumpScreen(tester, controller, const BotMemoryScreen(botId: _botId));
      expect(find.byType(BotMemoryScreen), findsOneWidget);
      expect(byKey('dream-proposal-0'), findsNothing);
      expect(byKey('dream-abandon'), findsNothing);
      expect(byKey('memory-add-btn'), findsOneWidget);
      expect(byKey('memory-run-curation'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });
}
