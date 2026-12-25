import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/bot_details/bot_memory_and_library_screens.dart';
import 'package:botseat_mobile/features/bot_details/bot_settings_screen.dart';
import 'package:botseat_mobile/features/outcomes/outcome_sub_screens.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_store.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_workspace_screen.dart';
import 'package:botseat_mobile/features/routines/routines_screens.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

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
      expectGlassBudget(tester);

      await tapAndPump(tester, _tab('日历'));
      expect(byKey('calendar-tab'), findsOneWidget);
      expect(byKey('goals-tab'), findsNothing);
      expect(byKey('calendar-disabled'), findsNothing);
      expectGlassBudget(tester);

      await tapAndPump(tester, _tab('资料库'));
      expect(byKey('library-tab'), findsOneWidget);
      expect(byKey('calendar-tab'), findsNothing);
      expect(byKey('library-disabled'), findsNothing);
      expectGlassBudget(tester);

      await tapAndPump(tester, _tab('目标'));
      expect(byKey('goals-tab'), findsOneWidget);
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
      expect(find.descendant(of: byKey('delegation-dl-incoming'), matching: find.textContaining('已完成阶段性核查')), findsOneWidget);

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
      testWidgets('bot settings model sections ${enterprise ? 'hidden in enterprise' : 'visible in personal'}', (tester) async {
        useViewport(tester, logical: kTallViewport);
        final controller = makeController(enterprise: enterprise);
        await pumpRoute(tester, controller, AppRoutes.botDetailsPath('bot-researcher'));

        expect(byKey('bot-details-settings-btn'), findsOneWidget);
        await tapAndPump(tester, byKey('bot-details-settings-btn'), frames: 10);
        expect(find.byType(BotSettingsScreen), findsOneWidget);
        expect(byKey('bot-settings-name'), findsOneWidget);
        expect(find.text('通知与管理'), findsOneWidget);
        if (enterprise) {
          expect(byKey('bot-settings-model-section'), findsNothing);
          expect(byKey('bot-settings-voice-image-section'), findsNothing);
        } else {
          expect(byKey('bot-settings-model-section'), findsOneWidget);
          expect(byKey('bot-settings-voice-image-section'), findsOneWidget);
        }

        // Saving edits the owner's bot and pops back to details.
        await tester.enterText(byKey('bot-settings-name'), 'Researcher X');
        await tester.pump();
        await tapAndPump(tester, byKey('bot-settings-save'), frames: 10);
        expect(controller.botById('bot-researcher')!.name.zh, 'Researcher X');
        expect(find.byType(BotSettingsScreen), findsNothing);
        expect(byKey('bot-details-memory-btn'), findsOneWidget);
        expect(tester.takeException(), isNull);
        expectGlassBudget(tester);
        await disposeApp(tester, controller);
      });
    }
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
