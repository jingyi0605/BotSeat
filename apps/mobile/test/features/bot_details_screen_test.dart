import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:botseat_mobile/features/bot_details/bot_computer_viewer_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_details_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_memory_and_library_screens.dart';
import 'package:botseat_mobile/features/bot_details/bot_run_detail_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_settings_screen.dart';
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

class _ScreenBackend extends LiveBackendService {
  _ScreenBackend({required super.controller});

  Uint8List? nextFrame;
  bool failFrame = false;
  int frameCalls = 0;
  int activeFrameCalls = 0;
  int maxConcurrentFrameCalls = 0;
  Completer<Uint8List?>? holdFrame;
  final List<Map<String, Object?>> actions = <Map<String, Object?>>[];
  final List<bool> takeoverStates = <bool>[];
  final List<String> clipboardOps = <String>[];

  @override
  Future<Map<String, dynamic>?> fetchBotScreenStatus(String botId) async =>
      <String, dynamic>{'state': 'ready', 'width': 1280, 'height': 800};

  @override
  Future<Uint8List?> fetchBotScreenFrame(String botId) async {
    frameCalls++;
    activeFrameCalls++;
    if (activeFrameCalls > maxConcurrentFrameCalls) {
      maxConcurrentFrameCalls = activeFrameCalls;
    }
    try {
      if (holdFrame != null) {
        final f = holdFrame!;
        holdFrame = null;
        return await f.future;
      }
      if (failFrame) throw Exception('503 screen_unavailable');
      return nextFrame;
    } finally {
      activeFrameCalls--;
    }
  }

  @override
  Future<int?> setScreenTakeover(
    String botId, {
    required bool active,
    required String controlId,
    int? generation,
    bool force = false,
  }) async {
    takeoverStates.add(active);
    return active ? 7 : null;
  }

  @override
  Future<void> sendBotScreenAction(
    String botId, {
    required String action,
    required String controlId,
    required int generation,
    int? x,
    int? y,
    String? text,
    String? key,
  }) async {
    actions.add(<String, Object?>{
      'action': action,
      'controlId': controlId,
      'generation': generation,
      if (x != null) 'x': x,
      if (y != null) 'y': y,
      if (text != null) 'text': text,
      if (key != null) 'key': key,
    });
  }

  @override
  Future<String?> botScreenClipboard(
    String botId, {
    required String operation,
    required String controlId,
    required int generation,
    String? text,
  }) async {
    clipboardOps.add(operation);
    return operation == 'copy' ? 'from-box' : null;
  }
}

void _seedResearcherLibrary(AppController controller) {
  controller.applyLibrary(<LibraryEntry>[
    ...controller.library.where((e) => e.botId != _botId),
    const LibraryEntry(
      id: 'lib-vendor-pdf',
      title: LocalizedText('供应商对比报告.pdf', 'Vendor pricing.pdf'),
      kind: LibraryKind.pdf,
      meta: LocalizedText('机器人发送 · 刚刚', 'Bot · Just now'),
      botId: _botId,
      pinned: true,
      sourceKind: LibrarySourceKind.bot,
    ),
    const LibraryEntry(
      id: 'lib-r-xlsx',
      title: LocalizedText('价格对比表.xlsx', 'Pricing.xlsx'),
      kind: LibraryKind.xlsx,
      meta: LocalizedText('机器人发送 · 今天', 'Bot · Today'),
      botId: _botId,
      sourceKind: LibrarySourceKind.bot,
    ),
    const LibraryEntry(
      id: 'lib-r-note',
      title: LocalizedText('会议纪要', 'Meeting notes'),
      kind: LibraryKind.note,
      meta: LocalizedText('笔记 · 昨天', 'Note · Yesterday'),
      botId: _botId,
      sourceKind: LibrarySourceKind.note,
      preview: LocalizedText('预算上限每年 200 美元', 'Budget under \$200/yr'),
    ),
    const LibraryEntry(
      id: 'lib-r-png',
      title: LocalizedText('定价截图.png', 'Pricing.png'),
      kind: LibraryKind.image,
      meta: LocalizedText('我发送 · 周二', 'Me · Tue'),
      botId: _botId,
      sourceKind: LibrarySourceKind.me,
    ),
    const LibraryEntry(
      id: 'lib-r-archived',
      title: LocalizedText('旧版归档.pdf', 'Old archive.pdf'),
      kind: LibraryKind.pdf,
      meta: LocalizedText('已归档', 'Archived'),
      botId: _botId,
      archived: true,
    ),
    const LibraryEntry(
      id: 'lib-r-trash',
      title: LocalizedText('已删草稿.docx', 'Deleted draft.docx'),
      kind: LibraryKind.docx,
      meta: LocalizedText('回收站', 'Trash'),
      botId: _botId,
      trashed: true,
    ),
  ]);
}

void _clearResearcherData(AppController controller) {
  controller.applyTasks(controller.tasks.where((t) => t.botId != _botId).toList());
  controller.applyBotRunLogs(_botId, const <ActivityRunRecord>[]);
  controller.applyLibrary(controller.library.where((e) => e.botId != _botId).toList());
  controller.applyRoutines(controller.routines.where((r) => r.botId != _botId).toList());
}

Future<void> _pop(WidgetTester tester) async {
  tester.state<NavigatorState>(find.byType(Navigator).first).pop();
  await pumpFrames(tester, frames: 8);
}

void main() {
  group('BotDetailsScreen (06 / 06b / 06c / 06d)', () {
    for (final viewport in <Size>[kPixel9ProXl, kIphoneProMax]) {
      for (final brightness in Brightness.values) {
        testWidgets('renders 06 layout ${brightness.name} at ${viewport.width.toInt()}x${viewport.height.toInt()}',
            (tester) async {
          useViewport(tester, logical: viewport);
          final controller = makeController(brightness: brightness);
          _seedResearcherLibrary(controller);
          await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

          expect(find.byType(BotDetailsScreen), findsOneWidget);
          // Top bar: title pill "机器人信息" + combined Memory/Settings capsule.
          expect(find.text('机器人信息'), findsOneWidget);
          expect(byKey('bot-details-memory-btn'), findsOneWidget);
          expect(byKey('bot-details-settings-btn'), findsOneWidget);

          // Minimal identity row: avatar + name + status dot only (no description, quick actions, pills, or inline memory).
          expect(byKey('bot-details-glow'), findsOneWidget);
          expect(byKey('bot-details-name'), findsOneWidget);
          expect(byKey('bot-details-status-dot'), findsOneWidget);
          expect(find.text('研究员'), findsOneWidget);
          expect(find.textContaining('擅长网页调研'), findsNothing);
          expect(byKey('bot-details-qa-chat'), findsNothing);
          expect(byKey('bot-details-qa-call'), findsNothing);
          expect(byKey('bot-details-model-pill'), findsNothing);
          expect(byKey('bot-details-private-pill'), findsNothing);

          // Cloud computer area: ONLY the preview window (zero title, status text, or buttons inside).
          final preview = byKey('bot-details-computer-preview');
          expect(preview, findsOneWidget);
          expect(find.descendant(of: preview, matching: find.byType(Text)), findsNothing);

          // Segmented control: 活动 / 资料库 N.
          expect(byKey('bot-details-tabs'), findsOneWidget);
          expect(find.text('活动'), findsOneWidget);
          expect(find.textContaining('资料库'), findsOneWidget);

          // Activity tab default: scheduled tasks visible, run log collapsed.
          expect(byKey('bot-details-new-routine-btn'), findsOneWidget);
          expect(byKey('bot-details-routine-rt-price'), findsOneWidget);
          expect(byKey('bot-details-routine-rt-brief'), findsOneWidget);
          expect(find.textContaining('已暂停'), findsOneWidget);
          expect(byKey('bot-details-run-log-toggle'), findsOneWidget);
          expect(byKey('bot-details-run-log-live-dot'), findsOneWidget);
          expect(byKey('bot-details-run-run-export-pdf'), findsNothing);

          expect(tester.takeException(), isNull);
          expectGlassBudget(tester);
          await disposeApp(tester, controller);
        });
      }
    }

    testWidgets('run log collapses by default, expands inline (folding routines), and opens run detail (06d)',
        (tester) async {
      useViewport(tester, logical: kIphoneProMax);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      // Initially collapsed: routines visible, run rows hidden.
      expect(byKey('bot-details-routines-card'), findsOneWidget);
      expect(byKey('bot-details-run-run-export-pdf'), findsNothing);

      // Expand run log inline (`06c`): routines fold away, compact run rows appear.
      await tapAndPump(tester, byKey('bot-details-run-log-toggle'));
      expect(byKey('bot-details-routines-card'), findsNothing);
      expect(byKey('bot-details-run-task-vendor'), findsOneWidget);
      expect(byKey('bot-details-run-task-brief'), findsOneWidget);
      expect(byKey('bot-details-run-run-reply-msg'), findsOneWidget);
      expect(find.text('回复你的消息'), findsOneWidget);
      expect(byKey('bot-details-run-run-export-pdf'), findsOneWidget);
      expect(find.text('做梦'), findsOneWidget);
      expectGlassBudget(tester);

      // Tap failed run -> opens independent BotRunDetailScreen (`06d`).
      await tapAndPump(tester, byKey('bot-details-run-run-export-pdf'), frames: 10);
      expect(find.byType(BotRunDetailScreen), findsOneWidget);
      expect(find.text('运行详情'), findsOneWidget);
      expect(byKey('run-detail-title'), findsOneWidget);
      // `agent_message` is excluded -> 4 visible steps.
      expect(tester.widget<Text>(byKey('run-detail-steps-count')).data, '4');
      expect(byKey('bot-run-step-op-reply'), findsNothing);

      // Default selected step = failed (`op-write`: "编辑文件" / toolName `write`).
      expect(byKey('op-detail-op-write'), findsOneWidget);
      expect(tester.widget<Text>(byKey('op-detail-tool-name')).data, 'write');
      expect(find.textContaining('ENOSPC: no space left on device, write'), findsOneWidget);

      // Switch to another step (`op-search`: "搜索网络").
      await tapAndPump(tester, byKey('bot-run-step-op-search'));
      expect(byKey('op-detail-op-search'), findsOneWidget);
      expect(tester.widget<Text>(byKey('op-detail-tool-name')).data, 'WebSearch');

      // Fold and unfold input code block.
      await tapAndPump(tester, byKey('op-block-input-toggle'));
      expect(find.text('展开输入'), findsOneWidget);
      await tapAndPump(tester, byKey('op-block-input-toggle'));
      expect(find.text('收起输入'), findsOneWidget);

      expectGlassBudget(tester);
      await _pop(tester);

      // Tap direct-reply run (no tool steps) -> shows empty-steps hint.
      await tapAndPump(tester, byKey('bot-details-run-run-reply-msg'), frames: 10);
      expect(find.byType(BotRunDetailScreen), findsOneWidget);
      expect(byKey('run-detail-no-steps'), findsOneWidget);
      expect(find.text('这次任务没有调用工具，直接完成了回复。'), findsOneWidget);
      await _pop(tester);

      // Tap run log header again -> collapses back and restores routines.
      await tapAndPump(tester, byKey('bot-details-run-log-toggle'));
      expect(byKey('bot-details-routines-card'), findsOneWidget);
      expect(byKey('bot-details-run-run-export-pdf'), findsNothing);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('library tab (06b) supports search, scope chips, real image/CSV previews, and viewers',
        (tester) async {
      useViewport(tester, logical: kIphoneProMax);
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
      controller.applyLibrary(<LibraryEntry>[
        LiveBackendService.parseLibraryEntry(<String, Object>{
          'id': 'note',
          'kind': 'note',
          'title': '会议纪要',
          'searchSnippet': '今天核对了三项数据。',
          'botId': _botId,
        }),
        LiveBackendService.parseLibraryEntry(<String, Object>{
          'id': 'csv',
          'file': <String, Object>{'fileName': 'sales.csv', 'byteSize': 20},
          'outputFileUrl': csvPath,
          'botId': _botId,
        }),
        LiveBackendService.parseLibraryEntry(<String, Object>{
          'id': 'photo',
          'title': '定价截图.png',
          'mimeType': 'image/png',
          'assetSha256': sha,
          'origin': 'user',
          'botId': _botId,
        }),
        LiveBackendService.parseLibraryEntry(<String, Object>{
          'id': 'arch',
          'title': '已归档报告.pdf',
          'file': <String, Object>{'fileName': 'archived.pdf'},
          'archived': true,
          'botId': _botId,
        }),
        LiveBackendService.parseLibraryEntry(<String, Object>{
          'id': 'trash-doc',
          'title': '回收站草稿.pdf',
          'file': <String, Object>{'fileName': 'deleted.pdf'},
          'trashed': true,
          'botId': _botId,
        }),
      ]);

      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      // Switch to Library tab (`06b`).
      await tapAndPump(tester, find.descendant(of: byKey('bot-details-tabs'), matching: find.textContaining('资料库')));
      expect(byKey('bot-details-library-search'), findsOneWidget);
      expect(byKey('bot-details-file-note'), findsOneWidget);
      expect(byKey('bot-details-file-csv'), findsOneWidget);
      expect(byKey('bot-details-file-photo'), findsOneWidget);
      // Archived & trashed hidden under "全部".
      expect(byKey('bot-details-file-arch'), findsNothing);
      expect(byKey('bot-details-file-trash-doc'), findsNothing);
      expect(live.requests, <String>[csvPath]);
      expect(find.text('city,total\nOslo,42'), findsOneWidget);

      // Filter by "笔记".
      await tapAndPump(tester, byKey('bot-details-lib-scope-notes'));
      expect(byKey('bot-details-file-note'), findsOneWidget);
      expect(byKey('bot-details-file-csv'), findsNothing);

      // Filter by "已归档".
      await tapAndPump(tester, byKey('bot-details-lib-scope-archived'));
      expect(byKey('bot-details-file-arch'), findsOneWidget);
      expect(byKey('bot-details-file-note'), findsNothing);

      // Filter by "回收站".
      await tapAndPump(tester, byKey('bot-details-lib-scope-trash'));
      expect(byKey('bot-details-file-trash-doc'), findsOneWidget);

      // Return to "我发送的" and open image in MediaViewerScreen.
      await tapAndPump(tester, byKey('bot-details-lib-scope-mine'));
      final photo = byKey('bot-details-file-photo');
      expect(photo, findsOneWidget);
      await tapAndPump(tester, photo, frames: 10);
      expect(find.byType(MediaViewerScreen), findsOneWidget);
      expect(tester.widget<MediaViewerScreen>(find.byType(MediaViewerScreen)).args!.items.single.imageBytes, same(image));
      await _pop(tester);

      // Return to "笔记" and open in DocumentViewerScreen.
      await tapAndPump(tester, byKey('bot-details-lib-scope-notes'));
      await tapAndPump(tester, byKey('bot-details-file-note'), frames: 10);
      expect(find.byType(DocumentViewerScreen), findsOneWidget);
      await _pop(tester);

      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('top capsule buttons, cloud computer preview, and routine editor navigation work', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      await tapAndPump(tester, byKey('bot-details-memory-btn'), frames: 10);
      expect(find.byType(BotMemoryScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-settings-btn'), frames: 10);
      expect(find.byType(BotSettingsScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-computer-preview'), frames: 10);
      expect(find.byType(BotComputerViewerScreen), findsOneWidget);
      expect(byKey('computer-viewer-status-pill'), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-new-routine-btn'), frames: 10);
      expect(find.byType(RoutineEditorScreen), findsOneWidget);
      await _pop(tester);

      await tapAndPump(tester, byKey('bot-details-routine-rt-price'), frames: 10);
      expect(find.byType(RoutineEditorScreen), findsOneWidget);
      await _pop(tester);

      expect(find.byType(BotDetailsScreen), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('live cloud computer preview renders real frames, hides fake desktop on error, and stops polling when hidden or disposed',
        (tester) async {
      useViewport(tester, logical: kIphoneProMax);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final screenBackend = _ScreenBackend(controller: controller);
      final pngBytes = base64Decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=',
      );
      screenBackend.nextFrame = pngBytes;
      LiveBackendService.attach(controller, screenBackend);
      addTearDown(screenBackend.dispose);

      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));
      await tester.pump();

      // Renders real frame bytes via Image.memory(gaplessPlayback: true), never the demo placeholder.
      expect(screenBackend.frameCalls, greaterThanOrEqualTo(1));
      expect(byKey('computer-preview-live-frame'), findsOneWidget);
      expect(byKey('computer-preview-demo-placeholder'), findsNothing);
      final img = tester.widget<Image>(byKey('computer-preview-live-frame'));
      expect(img.gaplessPlayback, isTrue);
      // Preview area still has zero text or buttons inside.
      expect(find.descendant(of: byKey('bot-details-computer-preview'), matching: find.byType(Text)), findsNothing);

      // Polling advances serially (no overlapping requests).
      await tester.pump(const Duration(milliseconds: 1700));
      expect(screenBackend.frameCalls, greaterThanOrEqualTo(2));
      expect(screenBackend.maxConcurrentFrameCalls, 1);

      // When frame fails (503 / offline): plain gradient only, still no fake desktop or text.
      screenBackend.failFrame = true;
      await tester.pump(const Duration(milliseconds: 1700));
      expect(byKey('computer-preview-live-frame'), findsNothing);
      expect(byKey('computer-preview-live-empty'), findsOneWidget);
      expect(byKey('computer-preview-demo-placeholder'), findsNothing);
      expect(find.descendant(of: byKey('bot-details-computer-preview'), matching: find.byType(Text)), findsNothing);

      // Switching to Library tab pauses frame polling.
      screenBackend.failFrame = false;
      await tapAndPump(tester, find.descendant(of: byKey('bot-details-tabs'), matching: find.textContaining('资料库')));
      final callsOnLibrary = screenBackend.frameCalls;
      await tester.pump(const Duration(seconds: 5));
      expect(screenBackend.frameCalls, callsOnLibrary);

      // Switching back to Activity resumes polling, and disposing stops it completely.
      await tapAndPump(tester, find.descendant(of: byKey('bot-details-tabs'), matching: find.text('活动')));
      expect(screenBackend.frameCalls, greaterThan(callsOnLibrary));
      await disposeApp(tester, controller);
      final callsAfterDispose = screenBackend.frameCalls;
      await tester.pump(const Duration(seconds: 5));
      expect(screenBackend.frameCalls, callsAfterDispose);
      expect(tester.takeException(), isNull);
    });

    testWidgets('enlarged BotComputerViewerScreen polls real frames and wires takeover, click, type and clipboard',
        (tester) async {
      useViewport(tester, logical: kIphoneProMax);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final screenBackend = _ScreenBackend(controller: controller);
      final pngBytes = base64Decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=',
      );
      screenBackend.nextFrame = pngBytes;
      LiveBackendService.attach(controller, screenBackend);
      addTearDown(screenBackend.dispose);

      await pumpRoute(tester, controller, AppRoutes.botComputerPath(_botId));
      await tester.pump();
      expect(byKey('computer-viewer-live-frame'), findsOneWidget);
      expect(byKey('computer-viewer-demo-placeholder'), findsNothing);
      expect(find.textContaining('通道尚未接入'), findsNothing);

      // Acquire takeover lease.
      await tapAndPump(tester, byKey('computer-viewer-takeover-btn'));
      expect(screenBackend.takeoverStates, <bool>[true]);
      expect(find.text('你正在控制'), findsOneWidget);

      // Tap screen -> dispatches click action with lease generation.
      await tester.tap(byKey('computer-viewer-canvas'));
      await tester.pump();
      expect(screenBackend.actions.any((a) => a['action'] == 'click' && a['generation'] == 7), isTrue);

      // Type text & send -> dispatches type action.
      await tester.enterText(byKey('computer-viewer-text-input'), 'hello');
      await tapAndPump(tester, byKey('computer-viewer-send-text-btn'));
      expect(screenBackend.actions.any((a) => a['action'] == 'type' && a['text'] == 'hello'), isTrue);

      // Copy from box -> calls clipboard endpoint.
      await tapAndPump(tester, byKey('computer-viewer-copy-btn'));
      expect(screenBackend.clipboardOps, contains('copy'));

      // Leaving screen automatically releases takeover lease and stops polling.
      await disposeApp(tester, controller);
      expect(screenBackend.takeoverStates, <bool>[true, false]);
      final callsAfterDispose = screenBackend.frameCalls;
      await tester.pump(const Duration(seconds: 5));
      expect(screenBackend.frameCalls, callsAfterDispose);
      expect(tester.takeException(), isNull);
    });

    testWidgets('empty data renders clean empty states without throwing', (tester) async {
      useViewport(tester, logical: kPixel9ProXl);
      final controller = makeController();
      _clearResearcherData(controller);
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      expect(byKey('bot-details-routines-empty'), findsOneWidget);
      expect(byKey('bot-details-run-log-live-dot'), findsNothing);
      await tapAndPump(tester, byKey('bot-details-run-log-toggle'));
      expect(byKey('bot-details-run-log-empty'), findsOneWidget);

      await tapAndPump(tester, find.descendant(of: byKey('bot-details-tabs'), matching: find.textContaining('资料库')));
      expect(byKey('bot-details-library-empty'), findsOneWidget);

      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('empty bot list renders loading placeholder instead of throwing', (tester) async {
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
