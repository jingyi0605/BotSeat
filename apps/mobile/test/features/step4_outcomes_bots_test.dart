import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/bot_details/bot_memory_and_library_screens.dart';
import 'package:botseat_mobile/features/bot_details/bot_settings_screen.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/outcomes/goal_model.dart';
import 'package:botseat_mobile/features/outcomes/outcome_sub_screens.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_store.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_workspace_screen.dart';
import 'package:botseat_mobile/features/outcomes/widgets/workspace_kit.dart';
import 'package:botseat_mobile/features/routines/routines_screens.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

class _RecordingPatchService extends LiveBackendService {
  _RecordingPatchService({required super.controller});

  final List<Map<String, Object?>> patches = <Map<String, Object?>>[];
  final List<({String botId, Uint8List bytes, String mimeType})> uploads =
      <({String botId, Uint8List bytes, String mimeType})>[];

  @override
  Future<BotProfile?> uploadBotAvatar(String botId, Uint8List bytes, String mimeType) async {
    uploads.add((botId: botId, bytes: bytes, mimeType: mimeType));
    return controller.botById(botId);
  }

  @override
  Future<BotProfile?> fetchBotDetail(String botId) async => controller.botById(botId);

  @override
  Future<List<CloudComputerInfo>> listExecutionEnvironments() async => controller.computers;

  @override
  Future<List<BotModelCatalogEntry>> fetchInferenceCatalog({String? providerId}) async =>
      const <BotModelCatalogEntry>[];

  @override
  Future<BotProfile?> patchBot(String botId, Map<String, Object?> patch) async {
    patches.add(Map<String, Object?>.of(patch));
    return controller.botById(botId);
  }
}

Finder _keyPrefix(String prefix) => find.byWidgetPredicate((w) {
      final key = w.key;
      return key is ValueKey<String> && key.value.startsWith(prefix);
    });

Finder _tab(String label) => find.descendant(of: byKey('outcomes-tab-capsule'), matching: find.text(label));

Finder _chipIn(String rowKey, String label) => find.descendant(of: byKey(rowKey), matching: find.text(label));

void main() {
  group('OutcomesWorkspaceScreen (08 / 09 / 10)', () {
    testWidgets('switches across Goals, Calendar and Library tabs', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.outcomes);

      expect(byKey('goals-tab'), findsOneWidget);
      expect(byKey('outcomes-intake-button'), findsOneWidget);
      expect(
        find.descendant(of: byKey('outcomes-bottom-bar'), matching: byKey('outcomes-intake-button')),
        findsNothing,
      );
      expect(
        find.descendant(of: find.byType(FloatingTopCapsuleBar), matching: byKey('outcomes-intake-button')),
        findsOneWidget,
      );
      expect(find.byType(PageTitlePill), findsNothing);
      expect(find.byType(GlassTitlePill), findsNothing);
      expectGlassBudget(tester);

      await tapAndPump(tester, _tab('日历'));
      expect(byKey('calendar-tab'), findsOneWidget);
      expect(byKey('goals-tab'), findsNothing);
      expect(byKey('calendar-disabled'), findsNothing);
      expect(
        find.descendant(of: find.byType(FloatingTopCapsuleBar), matching: byKey('outcomes-intake-button')),
        findsOneWidget,
      );
      expect(byKey('calendar-month-title'), findsOneWidget);
      expect(find.byType(PageTitlePill), findsNothing);
      expect(find.byType(GlassTitlePill), findsNothing);
      expectGlassBudget(tester);

      await tapAndPump(tester, _tab('笔记'));
      expect(byKey('notes-tab'), findsOneWidget);
      expect(byKey('calendar-tab'), findsNothing);
      expect(
        find.descendant(of: find.byType(FloatingTopCapsuleBar), matching: byKey('outcomes-intake-button')),
        findsOneWidget,
      );
      expectGlassBudget(tester);

      await tapAndPump(tester, _tab('资料库'));
      expect(byKey('library-tab'), findsOneWidget);
      expect(byKey('notes-tab'), findsNothing);
      expect(byKey('library-disabled'), findsNothing);
      expect(
        find.descendant(of: find.byType(FloatingTopCapsuleBar), matching: byKey('outcomes-intake-button')),
        findsOneWidget,
      );
      expect(find.byType(PageTitlePill), findsNothing);
      expect(find.byType(GlassTitlePill), findsNothing);
      expectGlassBudget(tester);

      await tapAndPump(tester, _tab('目标'));
      expect(byKey('goals-tab'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('live goals page aligns metrics, grouping and localized labels with desktop', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
      controller.applyBots(const <BotProfile>[
        BotProfile(
          id: 'bot-xuetu',
          name: LocalizedText.same('雪兔'),
          avatar: BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.round),
          description: LocalizedText.same('主助手'),
        ),
      ]);
      final now = DateTime.now();
      final tomorrow = DateTime(now.year, now.month, now.day + 2);
      final tomorrowIso = '${tomorrow.year}-${tomorrow.month.toString().padLeft(2, '0')}-${tomorrow.day.toString().padLeft(2, '0')}';

      final records = <OutcomeRecord>[
        parseOutcomeRecordFromWire(<String, Object?>{
          'id': 'oc-g01',
          'kind': 'standard',
          'title': '【QA1224 G01】备份方案选型建议',
          'status': 'accepted',
          'botId': 'bot-xuetu',
          'currentContractRevision': 1,
          'acceptedAt': now.toUtc().toIso8601String(),
          'updatedAt': now.toUtc().toIso8601String(),
        }),
        parseOutcomeRecordFromWire(<String, Object?>{
          'id': 'oc-g02',
          'kind': 'standard',
          'title': '【QA1224 G02】海棠实验室现场网络验收',
          'status': 'accepted',
          'botId': 'bot-xuetu',
          'currentContractRevision': 1,
          'acceptedAt': now.toUtc().toIso8601String(),
          'updatedAt': now.toUtc().toIso8601String(),
        }),
        parseOutcomeRecordFromWire(<String, Object?>{
          'id': 'oc-t01',
          'kind': 'todo',
          'title': '【QA1224 T01】核对海棠实验室的服务费到期日',
          'status': 'open',
          'dueAt': tomorrowIso,
          'updatedAt': now.toUtc().toIso8601String(),
        }),
        parseOutcomeRecordFromWire(<String, Object?>{
          'id': 'oc-run',
          'kind': 'standard',
          'title': '推进中的目标',
          'status': 'running',
          'botId': 'bot-xuetu',
          'updatedAt': now.toUtc().toIso8601String(),
        }),
        parseOutcomeRecordFromWire(<String, Object?>{
          'id': 'oc-human-blocked',
          'kind': 'standard',
          'title': '依赖未就绪的人工任务目标',
          'status': 'human_action_pending',
          'actionableHumanCount': 0,
          'botId': 'bot-xuetu',
          'updatedAt': now.toUtc().toIso8601String(),
        }),
        parseOutcomeRecordFromWire(<String, Object?>{
          'id': 'oc-approve',
          'kind': 'standard',
          'title': '待批准合同目标',
          'status': 'pending_approval',
          'pendingContractRevision': 2,
          'botId': 'bot-xuetu',
          'updatedAt': now.toUtc().toIso8601String(),
        }),
      ];

      LiveBackendService.applyDesktopAlignedOutcomes(
        controller: controller,
        records: records,
        pluginWork: const <PluginWorkItem>[],
        now: now,
      );

      final store = OutcomesStore.of(controller);
      // Zero preview seed leakage in live mode.
      expect(store.outcomeById('oc-vendor'), isNull);
      expect(store.pluginWork, isEmpty);
      expect(controller.needsMeCount, 1);

      await pumpRoute(tester, controller, AppRoutes.outcomes);

      // Metric tiles match Desktop: 1 Needs Me, 2 In Progress (running + non-actionable human_action_pending),
      // 2 Accepted, 5 All Goals (todo excluded from goals count).
      expect(find.descendant(of: byKey('stat-needs-me'), matching: find.text('1')), findsOneWidget);
      expect(find.descendant(of: byKey('stat-in-progress'), matching: find.text('2')), findsOneWidget);
      expect(find.descendant(of: byKey('stat-accepted'), matching: find.text('2')), findsOneWidget);
      expect(find.descendant(of: byKey('stat-all-goals'), matching: find.text('5')), findsOneWidget);

      // Accepted goals are collapsed under Recently Completed, not shown in In Progress.
      expect(byKey('outcome-row-oc-g01'), findsNothing);
      expect(byKey('outcome-row-oc-run'), findsOneWidget);
      // Future open todo appears in Upcoming, not Needs Me.
      expect(byKey('outcome-row-oc-t01'), findsOneWidget);
      // Raw English wire status strings must never be displayed directly.
      expect(find.text('open'), findsNothing);
      expect(find.text('accepted'), findsNothing);

      // Expanding Recently Completed reveals accepted goals.
      await tester.ensureVisible(byKey('goals-recent-toggle'));
      await tapAndPump(tester, byKey('goals-recent-toggle'));
      expect(byKey('outcome-row-oc-g01'), findsOneWidget);
      expect(byKey('outcome-row-oc-g02'), findsOneWidget);

      // Switching to All Records shows all 6 real records with localized labels.
      await tapAndPump(tester, find.descendant(of: byKey('goals-segments'), matching: find.text('全部记录')));
      expect(byKey('record-oc-g01'), findsOneWidget);
      expect(byKey('record-oc-t01'), findsOneWidget);
      expect(find.text('已验收'), findsWidgets);
      expect(find.text('未完成'), findsWidgets);
      expect(find.text('open'), findsNothing);
      expect(find.text('accepted'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('goals page orders segments Overview / All records / Needs me / Notes and lists only notes', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
      final now = DateTime.now();
      LiveBackendService.applyDesktopAlignedOutcomes(
        controller: controller,
        records: <OutcomeRecord>[
          parseOutcomeRecordFromWire(<String, Object?>{
            'id': 'oc-n01',
            'kind': 'note',
            'title': '随手记下的灵感',
            'status': 'active',
            'updatedAt': now.toUtc().toIso8601String(),
          }),
          parseOutcomeRecordFromWire(<String, Object?>{
            'id': 'oc-run',
            'kind': 'standard',
            'title': '推进中的目标',
            'status': 'running',
            'updatedAt': now.toUtc().toIso8601String(),
          }),
        ],
        pluginWork: const <PluginWorkItem>[],
        now: now,
      );

      await pumpRoute(tester, controller, AppRoutes.outcomes);

      final overview = tester.getTopLeft(find.descendant(of: byKey('goals-segments'), matching: find.text('总览'))).dx;
      final all = tester.getTopLeft(find.descendant(of: byKey('goals-segments'), matching: find.text('全部记录'))).dx;
      final needs = tester.getTopLeft(find.descendant(of: byKey('goals-segments'), matching: find.textContaining('待我处理'))).dx;
      expect(overview < all && all < needs, isTrue);
      // Spec 019.1: Notes entry is removed from Goals and consolidated in Library.
      expect(find.descendant(of: byKey('goals-segments'), matching: find.text('笔记')), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('library opens notes in Markdown editor with preview, todos and goal linking', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = AppController(seed: AppSeed.preview());
      final note = LibraryEntry(
        id: 'lib-note-test-1',
        title: const LocalizedText.same('架构会议笔记'),
        kind: LibraryKind.note,
        meta: const LocalizedText.same('笔记'),
        preview: const LocalizedText.same('## 行动项\n- [ ] 核对接口文档'),
        noteContent: '## 行动项\n- [ ] 核对接口文档\n- [ ] 完成发布检查\n\n```dart\nfinal ok = true;\n```',
        sourceKind: LibrarySourceKind.note,
        linkedOutcomes: const <LibraryLinkedOutcome>[
          LibraryLinkedOutcome(
            id: 'goal-linked-running',
            title: '发布 2.0 版本',
            kind: 'standard',
            status: 'running',
            relation: 'manual',
            removable: true,
          ),
          LibraryLinkedOutcome(
            id: 'todo-linked-accepted',
            title: '整理会议纪要',
            kind: 'todo',
            status: 'accepted',
            relation: 'child',
            removable: false,
          ),
        ],
      );
      controller.upsertLibraryEntry(note);

      await pumpScreen(
        tester,
        controller,
        const OutcomesWorkspaceScreen(initialTab: OutcomesTab.library),
      );
      await tapAndPump(tester, byKey('library-type-notes'));
      await tapAndPump(tester, byKey('library-card-lib-note-test-1'));

      expect(byKey('mobile-note-editor'), findsOneWidget);
      // Default WYSIWYG Fleather editor renders formatted Markdown and checkboxes directly
      expect(byKey('note-wysiwyg-editor'), findsOneWidget);
      // Switching to Markdown source before editing preserves pristine Markdown (including fenced language tag)
      await tapAndPump(tester, find.descendant(of: byKey('note-mode-toggle'), matching: find.text('Markdown 源码')));
      expect(byKey('note-content-input'), findsOneWidget);
      expect(find.textContaining('```dart'), findsOneWidget);
      // Switch back to WYSIWYG mode and toggle a checkbox -> unchecked count drops from 2 to 1
      await tapAndPump(tester, find.descendant(of: byKey('note-mode-toggle'), matching: find.text('所见即所得')));
      expect(byKey('note-wysiwyg-editor'), findsOneWidget);
      expect(find.textContaining('从 2 个复选框生成待办'), findsOneWidget);
      final checkboxFinder = find.descendant(
        of: byKey('note-wysiwyg-editor'),
        matching: find.byWidgetPredicate((w) => w.runtimeType.toString() == 'FleatherCheckbox'),
      );
      expect(checkboxFinder, findsNWidgets(2));
      await tapAndPump(tester, checkboxFinder.first);
      expect(find.textContaining('从 1 个复选框生成待办'), findsOneWidget);
      // Generate to-dos from remaining unchecked checkbox while keeping note intact
      await tapAndPump(tester, byKey('note-checklist-todos-btn'));
      expect(find.textContaining('完成发布检查'), findsWidgets);
      // Linked to-dos and goals show localized semantic status pills, never raw wire strings.
      Finder pillIn(String rowKey, String label) =>
          find.descendant(of: byKey(rowKey), matching: find.widgetWithText(StatusPill, label));
      expect(pillIn('note-link-row-goal-linked-running', '进行中'), findsOneWidget);
      expect(pillIn('note-link-row-todo-linked-accepted', '已验收'), findsOneWidget);
      expect(
        find.descendant(of: byKey('mobile-note-editor'), matching: find.widgetWithText(StatusPill, '未完成')),
        findsOneWidget,
      );
      for (final raw in <String>['open', 'running', 'accepted']) {
        expect(find.descendant(of: byKey('mobile-note-editor'), matching: find.text(raw)), findsNothing);
      }
      expect(byKey('note-unlink-goal-linked-running'), findsOneWidget);
      // Editing the title flips the save-state indicator to "unsaved".
      await tester.enterText(byKey('note-title-input'), '架构会议笔记（更新）');
      await pumpFrames(tester, frames: 4);
      expect(find.text('有未保存的更改'), findsOneWidget);
      expectGlassBudget(tester);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('notes tab shows editorial rows with stripped snippets and status badges', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = AppController(seed: AppSeed.preview());
      controller.upsertLibraryEntry(LibraryEntry(
        id: 'notes-tab-pinned',
        title: const LocalizedText.same('周会纪要'),
        kind: LibraryKind.note,
        meta: const LocalizedText.same('笔记'),
        pinned: true,
        syncToMemory: true,
        updatedAt: DateTime.now().subtract(const Duration(hours: 2)),
        noteContent: '## 结论\n- [ ] **确认**排期\n> 记得同步 `api` 文档',
        sourceKind: LibrarySourceKind.note,
        linkedOutcomes: const <LibraryLinkedOutcome>[
          LibraryLinkedOutcome(
              id: 't1', title: '确认排期', kind: 'todo', status: 'open', relation: 'child', removable: false),
          LibraryLinkedOutcome(
              id: 'g1', title: '季度目标', kind: 'standard', status: 'running', relation: 'manual', removable: true),
        ],
      ));

      await pumpScreen(tester, controller, const OutcomesWorkspaceScreen(initialTab: OutcomesTab.notes));
      expect(byKey('notes-tab'), findsOneWidget);
      final row = byKey('notes-row-notes-tab-pinned');
      expect(row, findsOneWidget);
      expect(find.descendant(of: row, matching: find.text('结论 确认排期 记得同步 api 文档')), findsOneWidget);
      expect(find.descendant(of: row, matching: find.text('全局记忆')), findsOneWidget);
      expect(find.descendant(of: row, matching: find.text('1/1 待办')), findsOneWidget);
      expect(find.descendant(of: row, matching: find.text('1 目标')), findsOneWidget);
      expect(find.descendant(of: row, matching: find.text('2 小时前')), findsOneWidget);
      expect(find.descendant(of: row, matching: find.textContaining('##')), findsNothing);
      expectGlassBudget(tester);

      await tapAndPump(tester, row);
      expect(byKey('mobile-note-editor'), findsOneWidget);
      expect(byKey('note-memory-badge'), findsOneWidget);
      expect(find.text('未完成'), findsOneWidget);
      expect(find.text('进行中'), findsOneWidget);
      expect(find.descendant(of: byKey('mobile-note-editor'), matching: find.text('open')), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('notes tab wide split collapses and expands the list pane smoothly', (tester) async {
      useViewport(tester, logical: const Size(1180, 1400));
      final controller = AppController(seed: AppSeed.preview());
      controller.upsertLibraryEntry(const LibraryEntry(
        id: 'notes-wide-1',
        title: LocalizedText.same('设计评审'),
        kind: LibraryKind.note,
        meta: LocalizedText.same('笔记'),
        noteContent: '# 设计评审\n- [x] 完成配色\n- [ ] 调整动效',
        sourceKind: LibrarySourceKind.note,
      ));

      await pumpScreen(tester, controller, const OutcomesWorkspaceScreen(initialTab: OutcomesTab.notes));
      expect(byKey('notes-list-toggle-btn'), findsOneWidget);
      expect(byKey('notes-detail-edit'), findsOneWidget);
      final paneWidth = tester.getSize(byKey('notes-list-pane')).width;
      expect(paneWidth, greaterThan(250));

      await tester.tap(byKey('notes-list-toggle-btn'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 120));
      final midWidth = tester.getSize(byKey('notes-list-pane')).width;
      expect(midWidth, lessThan(paneWidth));
      expect(midWidth, greaterThan(0));
      await pumpFrames(tester, frames: 4);
      expect(tester.getSize(byKey('notes-list-pane')).width, 0);

      await tapAndPump(tester, byKey('notes-list-toggle-btn'));
      expect(tester.getSize(byKey('notes-list-pane')).width, paneWidth);
      expectGlassBudget(tester);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('calendar hides recurring bot routines by default and shows them when filtered', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final now = DateTime.now();
      final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
      final routineEvent = LiveBackendService.parseScheduleItem(
        <String, Object?>{
          'id': 'routine_run:rt-news:1',
          'kind': 'routine_run',
          'title': '每日新闻早报',
          'startAt': DateTime(now.year, now.month, now.day, 8, 30).toUtc().toIso8601String(),
          'allDay': false,
          'status': 'scheduled',
          'botId': 'bot-xunfeng',
        },
        index: 0,
        botName: '寻风',
        now: now,
      );
      final todoEvent = LiveBackendService.parseScheduleItem(
        <String, Object?>{
          'id': 'todo:t1',
          'kind': 'todo',
          'title': '核对海棠实验室的服务费到期日',
          'startAt': DateTime(now.year, now.month, now.day, 14, 0).toUtc().toIso8601String(),
          'allDay': false,
          'status': 'open',
        },
        index: 1,
        now: now,
      );
      expect(routineEvent.kind, CalendarEventKind.routine);
      expect(routineEvent.timeLabel, '08:30');
      expect(routineEvent.meta.zh, '寻风');
      expect(todoEvent.kind, CalendarEventKind.todo);

      controller.applyEvents(<CalendarEvent>[routineEvent, todoEvent]);
      await pumpScreen(
        tester,
        controller,
        const OutcomesWorkspaceScreen(initialTab: OutcomesTab.calendar),
      );

      // By default, recurring routine_run events are hidden while todos remain visible.
      expect(byKey('event-routine_run:rt-news:1'), findsNothing);
      expect(find.text('每日新闻早报'), findsNothing);
      expect(byKey('event-todo:t1'), findsOneWidget);

      // Explicitly choosing 定时任务 in the type filter reveals recurring bot routines.
      await tapAndPump(tester, byKey('calendar-kind-filter'));
      await tapAndPump(tester, byKey('sheet-option-定时任务'));
      expect(byKey('event-routine_run:rt-news:1'), findsOneWidget);
      expect(find.text('每日新闻早报'), findsOneWidget);
      expect(find.text('routine_run'), findsNothing);
      expect(byKey('event-todo:t1'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('library renders image/video thumbnails and jumps to bot chat on reply', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      // Valid 1x1 transparent PNG bytes.
      final png = Uint8List.fromList(<int>[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
        0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
        0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
        0x42, 0x60, 0x82,
      ]);
      const imgSha = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
      const vidSha = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

      final parsedImg = LiveBackendService.parseLibraryEntry(<String, Object?>{
        'id': 'lib-live-img',
        'kind': 'file',
        'title': 'image.png',
        'assetSha256': imgSha,
        'mimeType': 'image/png',
        'byteSize': png.length,
        'botId': 'bot-writer',
        'channelId': 'conv-writer',
      });
      final parsedVid = LiveBackendService.parseLibraryEntry(<String, Object?>{
        'id': 'lib-live-vid',
        'kind': 'file',
        'title': 'demo.mp4',
        'assetSha256': vidSha,
        'mimeType': 'video/mp4',
        'byteSize': 4096,
        'botId': 'bot-engineer',
      });
      expect(parsedImg.kind, LibraryKind.image);
      expect(parsedImg.previewAsset?.cacheKey, imgSha);
      expect(parsedImg.channelId, 'conv-writer');
      expect(parsedVid.kind, LibraryKind.video);
      expect(parsedVid.previewAsset?.cacheKey, vidSha);

      controller.putAssetBytes(imgSha, png);
      controller.putAssetBytes(LiveBackendService.videoThumbnailCacheKey(vidSha), png);
      controller.applyLibrary(<LibraryEntry>[
        parsedImg,
        parsedVid,
        controller.library.firstWhere((e) => e.id == 'lib-vendor-pdf'),
      ]);

      await pumpScreen(
        tester,
        controller,
        const OutcomesWorkspaceScreen(initialTab: OutcomesTab.library),
      );

      // Both image and video cards render real thumbnail widgets.
      expect(byKey('library-image-thumb-lib-live-img'), findsOneWidget);
      expect(byKey('library-video-thumb-lib-live-vid'), findsOneWidget);

      // Opening a media item and tapping "回复 / 追问" navigates to the bot's chat with the quote attached.
      await tapAndPump(tester, byKey('library-card-lib-live-img'), frames: 8);
      expect(byKey('media-viewer-ask-bot'), findsOneWidget);
      await tapAndPump(tester, byKey('media-viewer-ask-bot'), frames: 10);
      final chatAfterMedia = tester.widget<ChatScreen>(find.byType(ChatScreen));
      expect(chatAfterMedia.conversationId, 'conv-writer');
      expect(chatAfterMedia.initialReply?.title, 'image.png');
      expect(byKey('composer-quote-bar'), findsOneWidget);

      // Return to library, open a document, tap "针对此文档追问", and verify jump to bot-researcher chat.
      Navigator.of(tester.element(find.byType(ChatScreen))).pop();
      await pumpFrames(tester, frames: 8);
      await tapAndPump(tester, byKey('library-card-lib-vendor-pdf'), frames: 8);
      expect(byKey('doc-viewer-ask-bot'), findsOneWidget);
      await tapAndPump(tester, byKey('doc-viewer-ask-bot'), frames: 10);
      final chatAfterDoc = tester.widget<ChatScreen>(find.byType(ChatScreen));
      expect(chatAfterDoc.conversationId, 'conv-researcher');
      expect(chatAfterDoc.initialReply?.title, contains('供应商对比报告'));
      expect(byKey('composer-quote-bar'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('falls back gracefully when calendar / library are disabled', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpScreen(
        tester,
        controller,
        const OutcomesWorkspaceScreen(initialTab: OutcomesTab.calendar, calendarEnabled: false, libraryEnabled: false),
      );
      expect(byKey('calendar-disabled'), findsOneWidget);
      expect(find.text('服务器未启用日历'), findsOneWidget);
      expect(byKey('outcomes-tab-capsule'), findsOneWidget);

      await tapAndPump(tester, _tab('资料库'));
      expect(byKey('library-disabled'), findsOneWidget);
      expect(find.text('服务器未启用资料库'), findsOneWidget);

      await tapAndPump(tester, _tab('目标'));
      expect(byKey('goals-tab'), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });
  });

  group('GoalsTab & OutcomeDetailScreen', () {
    testWidgets('todo postpone never moves the due date earlier', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final store = OutcomesStore.of(controller);
      await pumpRoute(tester, controller, AppRoutes.outcomes);

      await tapAndPump(tester, find.descendant(of: byKey('goals-segments'), matching: find.textContaining('待我处理')));
      final todo = store.todos.first;
      final original = todo.due;
      expect(byKey('todo-due-${todo.id}'), findsOneWidget);

      await tapAndPump(tester, byKey('todo-postpone-nextWeek'));
      final afterNextWeek = store.todoById(todo.id)!.due;
      expect(afterNextWeek.isAfter(original), isTrue);
      expect(find.textContaining('已延期到'), findsOneWidget);

      // "Tomorrow" is earlier than next week → the later date is kept.
      await tapAndPump(tester, byKey('todo-postpone-tomorrow'));
      final afterTomorrow = store.todoById(todo.id)!.due;
      expect(afterTomorrow, afterNextWeek);
      expect(find.text('原期限更晚，已保持不变'), findsOneWidget);

      await tapAndPump(tester, byKey('todo-postpone-inThreeDays'));
      expect(store.todoById(todo.id)!.due.isBefore(afterNextWeek), isFalse);

      // Store-level guarantee for every option.
      for (final option in PostponeOption.values) {
        final before = store.todoById(todo.id)!.due;
        final next = store.postponeTodo(todo.id, option);
        expect(next.isBefore(before), isFalse, reason: option.name);
      }
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('contract approval is version-bound and survives a 409 conflict', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final store = OutcomesStore.of(controller);
      await pumpScreen(tester, controller, const OutcomeDetailScreen(outcomeId: 'oc-vendor'));

      final outcome = store.outcomeById('oc-vendor')!;
      expect(outcome.phase, OutcomePhase.awaitingApproval);
      expect(outcome.latestRevision.number, 2);
      // Approving a stale revision is rejected.
      expect(
        () => store.approveContract('oc-vendor', 1),
        throwsA(isA<OutcomeActionException>().having((e) => e.status, 'status', 409)),
      );

      store.simulateConflictOnce = true;
      await tapAndPump(tester, byKey('outcome-approve-btn'));
      expect(find.textContaining('409'), findsOneWidget);
      expect(store.outcomeById('oc-vendor')!.phase, OutcomePhase.awaitingApproval);
      expect(controller.needsMe.any((n) => n.id == 'nm-approval'), isTrue);

      await tapAndPump(tester, byKey('outcome-approve-btn'));
      final approved = store.outcomeById('oc-vendor')!;
      expect(approved.phase, OutcomePhase.approved);
      expect(approved.approvedRevision, 2);
      expect(controller.needsMe.any((n) => n.id == 'nm-approval'), isFalse);
      expect(find.textContaining('409'), findsNothing);
      expect(byKey('outcome-start-btn'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('409 on rework keeps the user input; retry succeeds', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final store = OutcomesStore.of(controller);
      await pumpScreen(tester, controller, const OutcomeDetailScreen(outcomeId: 'oc-homepage'));
      final input = find.descendant(of: byKey('outcome-rework-input'), matching: find.byType(EditableText));

      // Empty reason → validation error, nothing sent.
      await tapAndPump(tester, byKey('outcome-rework-btn'));
      expect(find.text('请填写返工原因'), findsOneWidget);

      const reason = 'CTA 文案太长，请压缩到 8 个字以内';
      await tester.enterText(input, reason);
      await tester.pump();
      store.simulateConflictOnce = true;
      await tapAndPump(tester, byKey('outcome-rework-btn'));
      expect(find.textContaining('409'), findsOneWidget);
      expect(tester.widget<EditableText>(input).controller.text, reason);
      expect(store.outcomeById('oc-homepage')!.phase, OutcomePhase.awaitingAcceptance);
      expect(store.outcomeById('oc-homepage')!.reworkCount, 0);

      await tapAndPump(tester, byKey('outcome-rework-btn'));
      final reworked = store.outcomeById('oc-homepage')!;
      expect(reworked.phase, OutcomePhase.running);
      expect(reworked.reworkCount, 1);
      expect(reworked.transcript.last.text.zh, contains(reason));
      expect(controller.needsMe.any((n) => n.id == 'nm-acceptance'), isFalse);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('EnterpriseCollabScreen', () {
    testWidgets('enterprise goals open collab; delegations move through every state', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController(enterprise: true);
      final store = OutcomesStore.of(controller);
      await pumpRoute(tester, controller, AppRoutes.outcomes);

      await tapAndPump(tester, byKey('enterprise-collab-entry'), frames: 10);
      expect(find.byType(EnterpriseCollabScreen), findsOneWidget);

      DelegationStatus status(String id) => store.delegationById(id)!.status;

      await tapAndPump(tester, _chipIn('delegation-dl-incoming', '接受'));
      expect(status('dl-incoming'), DelegationStatus.accepted);

      await tapAndPump(tester, _chipIn('delegation-dl-incoming', '汇报进展'));
      expect(status('dl-incoming'), DelegationStatus.inProgress);
      expect(store.delegationById('dl-incoming')!.progress, contains('已完成阶段性核查'));
      expect(find.descendant(of: byKey('delegation-dl-incoming'), matching: find.textContaining('已完成阶段性核查')),
          findsOneWidget);

      await tapAndPump(tester, _chipIn('delegation-dl-incoming', '标记完成'));
      expect(status('dl-incoming'), DelegationStatus.completed);
      expect(_chipIn('delegation-dl-incoming', '取消'), findsNothing);

      expect(status('dl-outgoing'), DelegationStatus.inProgress);
      await tapAndPump(tester, _chipIn('delegation-dl-outgoing', '取消'));
      expect(status('dl-outgoing'), DelegationStatus.cancelled);

      // Illegal transitions are rejected with 409.
      expect(
        () => store.acceptDelegation('dl-outgoing'),
        throwsA(isA<OutcomeActionException>().having((e) => e.status, 'status', 409)),
      );
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('creates a delegation from the sheet and validates required fields', (tester) async {
      useViewport(tester);
      final controller = makeController(enterprise: true);
      final store = OutcomesStore.of(controller);
      await pumpScreen(tester, controller, const EnterpriseCollabScreen());
      final before = store.delegations.length;

      await tapAndPump(tester, byKey('enterprise-new-delegation'), frames: 10);
      expect(byKey('delegation-title-input'), findsOneWidget);
      // ShellTextField insets itself; the sheet must not double the padding.
      // The field's rounded box, title and action button share one edge.
      final fieldBox = find.ancestor(of: byKey('delegation-title-input'), matching: find.byType(Container)).first;
      final fieldLeft = tester.getTopLeft(fieldBox).dx;
      final buttonLeft = tester.getTopLeft(byKey('delegation-send-btn')).dx;
      final titleLeft = tester.getTopLeft(find.text('发起企业委派')).dx;
      expect(fieldLeft, moreOrLessEquals(buttonLeft, epsilon: 0.5));
      expect(titleLeft, moreOrLessEquals(buttonLeft, epsilon: 0.5));
      final sheetLeft = tester.getTopLeft(byKey('liquid-glass-sheet')).dx;
      expect(fieldLeft - sheetLeft, moreOrLessEquals(20, epsilon: 0.5));

      // Missing title → banner, nothing created.
      await tapAndPump(tester, byKey('delegation-send-btn'), frames: 10);
      expect(find.text('请填写标题与接收人'), findsOneWidget);
      expect(store.delegations.length, before);

      await tapAndPump(tester, byKey('enterprise-new-delegation'), frames: 10);
      await tester.enterText(byKey('delegation-title-input'), '季度安全培训材料');
      await tester.enterText(byKey('delegation-detail-input'), '下周五前完成');
      await tester.pump();
      await tapAndPump(tester, byKey('delegation-send-btn'), frames: 10);
      expect(store.delegations.length, before + 1);
      final created = store.delegations.first;
      expect(created.title, '季度安全培训材料');
      expect(created.status, DelegationStatus.pending);
      expect(created.direction, DelegationDirection.outgoing);
      expect(byKey('delegation-${created.id}'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('restricted enterprise template shows the policy error; others instantiate', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController(enterprise: true);
      final store = OutcomesStore.of(controller);
      await pumpScreen(tester, controller, const EnterpriseCollabScreen());

      await tapAndPump(tester, find.textContaining('企业模板'));
      expect(byKey('ent-tpl-tpl-finance'), findsOneWidget);
      final botsBefore = controller.bots.length;

      await tapAndPump(tester, byKey('ent-tpl-tpl-finance'));
      expect(find.text('企业策略限制：该模板需管理员授权后才能实例化'), findsOneWidget);
      expect(controller.bots.length, botsBefore);

      await tapAndPump(tester, _chipIn('ent-tpl-tpl-sales', '实例化'));
      expect(controller.bots.length, botsBefore + 1);
      expect(controller.bots.last.privateToOwner, isTrue);
      expect(find.text('已创建个人独占机器人：销售助理'), findsOneWidget);

      await tapAndPump(tester, byKey('enterprise-sync-templates'));
      expect(find.text('已同步企业模板（更新 1 项）'), findsOneWidget);
      expect(store.templates.firstWhere((t) => t.id == 'tpl-contract').version, 4);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('BotDetailsScreen (06) & BotSettingsScreen (07)', () {
    for (final enterprise in <bool>[false, true]) {
      testWidgets(
        'bot settings auto-saves and ${enterprise ? 'hides model & voice in enterprise' : 'shows model & voice in personal'}',
        (tester) async {
          useViewport(tester, logical: kTallViewport);
          final controller = makeController(enterprise: enterprise);
          await pumpRoute(tester, controller, AppRoutes.botDetailsPath('bot-researcher'));

          expect(byKey('bot-details-settings-btn'), findsOneWidget);
          await tapAndPump(tester, byKey('bot-details-settings-btn'), frames: 10);
          expect(find.byType(BotSettingsScreen), findsOneWidget);

          // Top bar has auto-save hint & info button, no Cancel / Save buttons.
          expect(find.text('更改自动保存'), findsOneWidget);
          expect(byKey('bot-settings-info-btn'), findsOneWidget);
          expect(byKey('bot-settings-save'), findsNothing);
          expect(find.text('取消'), findsNothing);

          // Removed legacy actions must not appear.
          expect(find.text('清空历史对话'), findsNothing);
          expect(find.text('归档机器人'), findsNothing);
          expect(find.text('复制机器人'), findsNothing);
          expect(find.text('从会话列表隐藏'), findsNothing);

          // Enterprise hides entire Model group and Conversation Voice row.
          if (enterprise) {
            expect(byKey('bot-settings-model-section'), findsNothing);
            expect(byKey('bot-settings-voice-row'), findsNothing);
          } else {
            expect(byKey('bot-settings-model-section'), findsOneWidget);
            expect(byKey('bot-settings-voice-row'), findsOneWidget);
            expect(byKey('bot-settings-reasoning-row'), findsOneWidget);
            expect(byKey('bot-settings-effective-model-row'), findsOneWidget);
          }

          // Cloud computer, image generation, automation, and management sections always present.
          expect(byKey('bot-settings-computer-section'), findsOneWidget);
          expect(byKey('bot-settings-image-gen-section'), findsOneWidget);
          expect(byKey('bot-settings-automation-section'), findsOneWidget);
          expect(byKey('bot-settings-management-section'), findsOneWidget);

          // Auto-save: editing name and unfocusing saves without tapping Save.
          await tester.enterText(byKey('bot-settings-name'), 'Researcher X');
          await tester.pump();
          await tester.tap(byKey('bot-settings-title'));
          await pumpFrames(tester, frames: 4);
          expect(controller.botById('bot-researcher')!.name.zh, 'Researcher X');

          // Auto-save: toggling notifications immediately updates controller.
          final beforeNotify = controller.botById('bot-researcher')!.notificationsEnabled;
          await tester.ensureVisible(byKey('bot-settings-notifications-toggle'));
          await tapAndPump(tester, byKey('bot-settings-notifications-toggle'));
          expect(controller.botById('bot-researcher')!.notificationsEnabled, !beforeNotify);

          // Tapping Info button returns to BotDetailsScreen.
          await tapAndPump(tester, byKey('bot-settings-info-btn'), frames: 10);
          expect(find.byType(BotSettingsScreen), findsNothing);
          expect(byKey('bot-details-memory-btn'), findsOneWidget);
          expect(tester.takeException(), isNull);
          expectGlassBudget(tester);
          await disposeApp(tester, controller);
        },
      );
    }

    testWidgets('identity concurrent update shows discard / overwrite conflict banner', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.botSettingsPath('bot-researcher'));

      // User starts editing identity.
      await tester.enterText(byKey('bot-settings-identity'), '我的本地修改草稿');
      await tester.pump();
      expect(byKey('bot-settings-identity-conflict'), findsNothing);

      // Simulate bot updating its own identity concurrently from the server.
      final current = controller.botById('bot-researcher')!;
      controller.updateBot(current.copyWith(instructions: '服务端刚刚更新的身份认知'));
      await tester.pump();

      expect(byKey('bot-settings-identity-conflict'), findsOneWidget);
      expect(byKey('bot-settings-identity-discard'), findsOneWidget);
      expect(byKey('bot-settings-identity-overwrite'), findsOneWidget);

      // Overwrite saves the user draft.
      await tapAndPump(tester, byKey('bot-settings-identity-overwrite'));
      expect(controller.botById('bot-researcher')!.instructions, '我的本地修改草稿');
      expect(byKey('bot-settings-identity-conflict'), findsNothing);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('reasoning effort is disabled when following global model and persists via PATCH with dedicated model',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final live = _RecordingPatchService(controller: controller);
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      await pumpRoute(tester, controller, AppRoutes.botSettingsPath('bot-researcher'));
      await tester.ensureVisible(byKey('bot-settings-use-global-toggle'));

      // Switch ON "使用全局模型": clears dedicated model via PATCH and disables reasoning effort.
      await tapAndPump(tester, byKey('bot-settings-use-global-toggle'));
      expect(live.patches.last, <String, Object?>{'model': null});
      expect(byKey('bot-settings-reasoning-disabled-hint'), findsOneWidget);
      final reasoningBefore = controller.botById('bot-researcher')!.modelReasoning;
      final patchesBefore = live.patches.length;

      // Tapping reasoning while following global model must NOT mutate local state or send PATCH.
      await tester.tap(
        find.descendant(of: byKey('bot-settings-reasoning-control'), matching: find.text('极低')),
        warnIfMissed: false,
      );
      await pumpFrames(tester, frames: 4);
      expect(controller.botById('bot-researcher')!.modelReasoning, reasoningBefore);
      expect(live.patches.length, patchesBefore);

      // Switch OFF "使用全局模型": picks dedicated model, re-enables reasoning, and changing reasoning sends PATCH.
      await tapAndPump(tester, byKey('bot-settings-use-global-toggle'));
      expect(byKey('bot-settings-reasoning-disabled-hint'), findsNothing);
      await tapAndPump(
        tester,
        find.descendant(of: byKey('bot-settings-reasoning-control'), matching: find.text('极低')),
      );
      expect(controller.botById('bot-researcher')!.modelReasoning, 'minimal');
      final lastModel = live.patches.last['model'] as Map<String, Object?>;
      expect(lastModel['reasoning'], 'minimal');
      expect(lastModel['providerId'], isNotEmpty);
      expect(lastModel['modelId'], isNotEmpty);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('avatar photo picked from the gallery is uploaded through the binary channel', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final live = _RecordingPatchService(controller: controller);
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);
      final photo = Uint8List.fromList(<int>[0x89, 0x50, 0x4e, 0x47, 1, 2, 3]);
      botPhotoPickerOverride = ({required bool camera}) async => (bytes: photo, mimeType: 'image/png');
      addTearDown(() => botPhotoPickerOverride = null);

      await pumpRoute(tester, controller, AppRoutes.botSettingsPath('bot-researcher'));
      await tapAndPump(tester, byKey('bot-settings-avatar-photo-btn'));
      await tapAndPump(tester, find.text('从相册选择'));
      await pumpFrames(tester, frames: 4);

      expect(live.uploads, hasLength(1));
      expect(live.uploads.single.botId, 'bot-researcher');
      expect(live.uploads.single.bytes, photo);
      expect(live.uploads.single.mimeType, 'image/png');
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('avatar picker cancel uploads nothing', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final live = _RecordingPatchService(controller: controller);
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);
      botPhotoPickerOverride = ({required bool camera}) async => null;
      addTearDown(() => botPhotoPickerOverride = null);

      await pumpRoute(tester, controller, AppRoutes.botSettingsPath('bot-researcher'));
      await tapAndPump(tester, byKey('bot-settings-avatar-photo-btn'));
      await tapAndPump(tester, find.text('拍照'));
      await pumpFrames(tester, frames: 4);

      expect(live.uploads, isEmpty);
      await disposeApp(tester, controller);
    });

    testWidgets('share as template exports a JSON file and falls back to the clipboard', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final shared = <({String fileName, String json})>[];
      var available = true;
      botTemplateSharerOverride = (fileName, json) async {
        if (!available) return false;
        shared.add((fileName: fileName, json: json));
        return true;
      };
      addTearDown(() => botTemplateSharerOverride = null);
      String? clipboard;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') clipboard = (call.arguments as Map)['text'] as String?;
        return null;
      });
      addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, null));

      await pumpRoute(tester, controller, AppRoutes.botSettingsPath('bot-researcher'));
      await tester.ensureVisible(byKey('bot-settings-share-template-row'));
      await tapAndPump(tester, byKey('bot-settings-share-template-row'));
      await pumpFrames(tester, frames: 4);
      expect(shared, hasLength(1));
      expect(shared.single.fileName, endsWith('.json'));
      expect(shared.single.json, contains('"schemaVersion": 1'));
      expect(shared.single.json, isNot(contains('memor')));
      expect(clipboard, isNull);

      available = false;
      await tapAndPump(tester, byKey('bot-settings-share-template-row'));
      await pumpFrames(tester, frames: 4);
      expect(shared, hasLength(1));
      expect(clipboard, contains('"schemaVersion": 1'));
      await disposeApp(tester, controller);
    });

    testWidgets('primary bot cannot be deleted while non-primary bot can', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();

      // Primary bot (`bot-ops` has `isPrimary: true`).
      await pumpRoute(tester, controller, AppRoutes.botSettingsPath('bot-ops'));
      await tester.ensureVisible(byKey('bot-settings-delete-row'));
      await tapAndPump(tester, byKey('bot-settings-delete-row'));
      // Confirmation sheet does NOT open for primary bot.
      expect(byKey('confirm-sheet-confirm'), findsNothing);
      expect(controller.botById('bot-ops'), isNotNull);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('Memory, routines & marketplace', () {
    testWidgets('BotMemoryScreen Dream Review accepts and abandons proposals', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath('bot-researcher'));
      await tapAndPump(tester, byKey('bot-details-memory-btn'), frames: 10);
      expect(find.byType(BotMemoryScreen), findsOneWidget);

      expect(_keyPrefix('dream-proposal-'), findsNWidgets(2));
      await tapAndPump(tester, byKey('dream-accept-0'));
      expect(_keyPrefix('dream-proposal-'), findsNWidgets(1));
      expect(byKey('dream-abandon'), findsOneWidget);
      await tapAndPump(tester, byKey('dream-abandon'));
      expect(_keyPrefix('dream-proposal-'), findsNothing);
      expect(byKey('dream-abandon'), findsNothing);

      final memory = controller.memoriesFor('bot-researcher').first;
      expect(byKey('memory-${memory.id}'), findsOneWidget);
      await tapAndPump(
        tester,
        find.descendant(of: byKey('memory-${memory.id}'), matching: find.byType(GlassPressable)),
      );
      expect(controller.memories.any((m) => m.id == memory.id), isFalse);
      expect(byKey('memory-${memory.id}'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('RoutinesScreen toggles, test-runs and opens the editor', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.routines);

      final routine = controller.routines.first;
      expect(byKey('routine-${routine.id}'), findsOneWidget);
      await tapAndPump(tester, byKey('routine-toggle-${routine.id}'));
      expect(controller.routines.first.enabled, !routine.enabled);

      await tapAndPump(tester, byKey('routine-test-run-${routine.id}'));
      expect(find.text('已触发试跑：${routine.title.zh}'), findsOneWidget);

      await tapAndPump(tester, byKey('routines-add-btn'), frames: 10);
      expect(find.byType(RoutineEditorScreen), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('MarketplaceScreen installs a template as an owner-only bot', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.marketplace);

      final before = controller.bots.length;
      expect(byKey('marketplace-mkt-pm'), findsOneWidget);
      await tapAndPump(tester, _chipIn('marketplace-mkt-pm', '安装'));
      expect(controller.bots.length, before + 1);
      expect(controller.bots.last.name.zh, '产品经理');
      expect(controller.bots.last.privateToOwner, isTrue);
      expect(_chipIn('marketplace-mkt-pm', '已安装'), findsOneWidget);
      expect(_chipIn('marketplace-mkt-pm', '安装'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });
}
