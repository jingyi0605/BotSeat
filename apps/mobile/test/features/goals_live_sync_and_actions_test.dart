import 'dart:convert';

import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/outcomes/goal_model.dart';
import 'package:botseat_mobile/features/outcomes/outcome_sub_screens.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_store.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_workspace_screen.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

typedef _RecordedCall = ({String method, String apiPath, Map<String, dynamic>? body});

class _FakeOutcomesBackendService extends LiveBackendService {
  _FakeOutcomesBackendService({
    required super.controller,
    required this.handler,
  });

  final Future<String> Function(String method, String apiPath, Map<String, dynamic>? body) handler;
  final List<_RecordedCall> calls = <_RecordedCall>[];

  @override
  Future<String> apiRequest({
    required String method,
    required String apiPath,
    String? bodyJson,
  }) async {
    Map<String, dynamic>? body;
    if (bodyJson != null && bodyJson.isNotEmpty) {
      final decoded = jsonDecode(bodyJson);
      if (decoded is Map) body = Map<String, dynamic>.from(decoded);
    }
    calls.add((method: method, apiPath: apiPath, body: body));
    return handler(method, apiPath, body);
  }

  @override
  Future<List<LibraryEntry>> fetchLinkedNotesForOutcome(String outcomeId) async => const <LibraryEntry>[];

  @override
  Future<void> syncOutboxFromCore() async {}
}

AppController _makeLiveController() {
  final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
  controller.applyBots(const <BotProfile>[
    BotProfile(
      id: 'bot-1',
      name: LocalizedText.same('雪兔'),
      avatar: BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.round),
      description: LocalizedText.same('主助手'),
      isPrimary: true,
    ),
  ]);
  return controller;
}

void main() {
  group('Live sync & "In Progress" freshness', () {
    test('public SSE topics goal.*, todo.updated, and plugin_work.changed refresh outcomes and plugin work', () async {
      final controller = _makeLiveController();
      addTearDown(controller.dispose);

      var outcomeLoads = 0;
      var pluginLoads = 0;
      var scheduleLoads = 0;

      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) {
            outcomeLoads++;
            return jsonEncode(<String, Object?>{
              'items': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'g-new',
                  'kind': 'standard',
                  'title': '最新推进目标 #$outcomeLoads',
                  'status': 'running',
                  'botId': 'bot-1',
                  'revision': outcomeLoads,
                  'updatedAt': DateTime.utc(2027, 1, 2, 12, outcomeLoads).toIso8601String(),
                },
              ],
            });
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            pluginLoads++;
            return jsonEncode(<String, Object?>{
              'items': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'pw-old',
                  'plugin': 'dsh-web',
                  'state': 'working',
                  'updatedAt': '2027-01-01T08:00:00Z',
                  'summary': <String, Object?>{'title': '旧插件会话', 'revision': 1},
                },
                <String, Object?>{
                  'id': 'pw-new',
                  'plugin': 'dsh-web',
                  'state': 'working',
                  'updatedAt': '2027-01-02T15:30:00Z',
                  'summary': <String, Object?>{'title': '最新插件会话 #$pluginLoads', 'revision': 2},
                },
              ],
            });
          }
          if (method == 'GET' && path == '/api/v0/schedule') {
            scheduleLoads++;
            return jsonEncode(<String, Object?>{'items': const <Object?>[]});
          }
          return '{}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      // Fire public SSE topics that previously were ignored by mobile.
      for (final topic in <String>['goal.updated', 'plugin_work.changed', 'todo.updated']) {
        live.handleProjectionDelta(
          ffi_types.ProjectionDelta(
            cursor: 1,
            syncState: ffi_types.SyncState.streamingSse,
            topic: topic,
            payloadJson: '{}',
          ),
        );
      }
      await Future<void>.delayed(const Duration(milliseconds: 350));

      expect(outcomeLoads, greaterThanOrEqualTo(1));
      expect(pluginLoads, greaterThanOrEqualTo(1));
      expect(scheduleLoads, greaterThanOrEqualTo(1));

      // Plugin work must be sorted newest-first regardless of server order.
      final store = OutcomesStore.of(controller);
      expect(store.pluginWork.first.id, 'pw-new');
      expect(store.pluginWork.last.id, 'pw-old');
    });

    testWidgets('In Progress sorts newest-first, includes active runs, expands inline, and opens plugin detail',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();
      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) {
            return jsonEncode(<String, Object?>{
              'items': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'goal-old',
                  'kind': 'standard',
                  'title': '较早更新的目标',
                  'status': 'running',
                  'botId': 'bot-1',
                  'updatedAt': '2027-01-01T08:00:00Z',
                },
                <String, Object?>{
                  'id': 'goal-new',
                  'kind': 'standard',
                  'title': '刚刚更新的目标',
                  'status': 'running',
                  'botId': 'bot-1',
                  'updatedAt': '2027-01-02T15:40:00Z',
                },
              ],
            });
          }
          if (method == 'GET' && path == '/api/v0/activity') {
            return jsonEncode(<String, Object?>{
              'items': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'run-live-1',
                  'botId': 'bot-1',
                  'title': '正在处理用户对话',
                  'origin': 'user',
                  'status': 'running',
                  'startedAt': '2027-01-02T15:42:00Z',
                },
              ],
            });
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            return jsonEncode(<String, Object?>{
              'items': <Map<String, Object?>>[
                for (var i = 1; i <= 5; i++)
                  <String, Object?>{
                    'id': 'pw-$i',
                    'plugin': 'dsh-web',
                    'state': 'working',
                    'updatedAt': '2027-01-02T10:0$i:00Z',
                    'summary': <String, Object?>{
                      'title': '插件任务 #$i',
                      'workspace': 'botseat-rs',
                      'detail': '执行步骤 $i',
                      'revision': i,
                      if (i == 5) 'outcomeId': 'goal-new',
                    },
                  },
              ],
            });
          }
          return '{}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      // Add a non-outcome active run.
      controller.applyTasks(<ActiveTask>[
        ActiveTask(
          id: 'run-live-1',
          botId: 'bot-1',
          title: const LocalizedText.same('正在处理用户对话'),
          detail: const LocalizedText.same('运行中'),
          origin: 'user',
          startedAt: DateTime.utc(2027, 1, 2, 15, 42),
        ),
      ]);

      await live.refreshOutcomes();
      await pumpRoute(tester, controller, AppRoutes.outcomes);
      await pumpFrames(tester, frames: 8);

      // Total In Progress = 2 goals + 1 live run + 5 plugin items = 8.
      expect(find.descendant(of: byKey('stat-in-progress'), matching: find.text('8')), findsOneWidget);

      // Newest goal appears above older goal.
      final newGoalY = tester.getTopLeft(byKey('outcome-row-goal-new')).dy;
      final oldGoalY = tester.getTopLeft(byKey('outcome-row-goal-old')).dy;
      expect(newGoalY, lessThan(oldGoalY));

      // Live run is shown in In Progress.
      expect(byKey('live-run-row-run-live-1'), findsOneWidget);

      // Newest plugin item (#5) is visible before older ones, and #1 is collapsed behind "全部 8".
      expect(byKey('plugin-row-pw-5'), findsOneWidget);
      expect(byKey('plugin-row-pw-1'), findsNothing);

      // Tapping "全部 8" expands all running items inline (including plugin work) instead of losing them.
      await tapAndPump(tester, find.text('全部 8'));
      expect(byKey('plugin-row-pw-1'), findsOneWidget);
      expect(find.text('收起'), findsOneWidget);

      // Tapping a plugin item opens its detail sheet with linked goal jump.
      await tapAndPump(tester, byKey('plugin-row-pw-5'), frames: 8);
      expect(byKey('plugin-detail-sheet-pw-5'), findsOneWidget);
      expect(byKey('plugin-detail-open-outcome'), findsOneWidget);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('Live To-do & Goal actions', () {
    testWidgets('live GoalsTab executes todo postpone, convert, adopt, dismiss, and complete', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();
      final now = DateTime.now();
      final todayKey = goalDateKey(now);

      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) {
            return jsonEncode(<String, Object?>{
              'items': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'todo-open',
                  'kind': 'todo',
                  'title': '给客户发报价单',
                  'status': 'open',
                  'dueAt': todayKey,
                  'revision': 3,
                  'updatedAt': now.toUtc().toIso8601String(),
                },
                <String, Object?>{
                  'id': 'todo-suggested',
                  'kind': 'todo',
                  'title': '整理会议纪要',
                  'status': 'suggested',
                  'revision': 2,
                  'updatedAt': now.toUtc().toIso8601String(),
                },
              ],
            });
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            return '{"items":[]}';
          }
          return '{"ok":true}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      await live.refreshOutcomes();
      await pumpRoute(tester, controller, AppRoutes.outcomes);
      await pumpFrames(tester, frames: 8);

      // 1. Adopt suggested todo.
      await tapAndPump(tester, byKey('todo-adopt-todo-suggested'));
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-suggested/actions' &&
            c.body?['action'] == 'accept_todo'),
        isTrue,
      );

      // 2. Dismiss suggested todo.
      await tapAndPump(tester, byKey('todo-dismiss-todo-suggested'));
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-suggested/actions' &&
            c.body?['action'] == 'dismiss'),
        isTrue,
      );

      // 3. Postpone open todo via preset sheet -> PUT /due.
      await tapAndPump(tester, byKey('live-todo-postpone-todo-open'), frames: 8);
      await tapAndPump(tester, find.text('3 天后'), frames: 8);
      expect(
        live.calls.any((c) => c.method == 'PUT' && c.apiPath == '/api/v0/outcomes/todo-open/due'),
        isTrue,
      );

      // 4. Convert open todo to goal -> POST /convert with botId.
      await tapAndPump(tester, byKey('live-todo-convert-todo-open'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-open/convert' &&
            c.body?['targetKind'] == 'standard' &&
            c.body?['botId'] == 'bot-1'),
        isTrue,
      );

      // 5. Complete open todo -> POST /actions {action: complete}.
      await tapAndPump(tester, byKey('complete-todo-todo-open'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-open/actions' &&
            c.body?['action'] == 'complete'),
        isTrue,
      );

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('OutcomeDetailScreen renders dedicated todo actions instead of Cancel Run', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();
      final detailJson = <String, Object?>{
        'id': 'todo-detail-1',
        'kind': 'todo',
        'title': '核对发票金额',
        'status': 'open',
        'dueAt': '2027-01-03',
        'revision': 4,
        'revisionsCount': 0,
      };
      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path == '/api/v0/outcomes/todo-detail-1') {
            return jsonEncode(detailJson);
          }
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) {
            return jsonEncode(<String, Object?>{'items': <Object?>[detailJson]});
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            return '{"items":[]}';
          }
          return '{"ok":true}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      await live.refreshOutcomes();
      await pumpScreen(tester, controller, const OutcomeDetailScreen(outcomeId: 'todo-detail-1'));
      await pumpFrames(tester, frames: 8);

      // Dedicated to-do actions present, goal-only "取消运行" absent.
      expect(byKey('detail-todo-complete-btn'), findsOneWidget);
      expect(byKey('detail-todo-postpone-btn'), findsOneWidget);
      expect(byKey('detail-convert-goal-btn'), findsOneWidget);
      expect(find.text('取消运行'), findsNothing);

      await tapAndPump(tester, byKey('detail-todo-complete-btn'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-detail-1/actions' &&
            c.body?['action'] == 'complete'),
        isTrue,
      );

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('OutcomeDetailScreen supports goal approval with comment, planner feedback, pause/resume, criteria review, acceptance, work item stop, and receipt decision',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();

      var currentGoal = <String, Object?>{
        'id': 'goal-full',
        'kind': 'standard',
        'title': '上线移动端目标全功能',
        'status': 'pending_approval',
        'botId': 'bot-1',
        'revision': 2,
        'currentContractRevision': 0,
        'pendingContractRevision': 1,
        'revisionsCount': 1,
        'contractRevision': <String, Object?>{
          'id': 'rev-1',
          'revision': 1,
          'status': 'pending_approval',
          'goalStatement': '完善移动端目标与待办全部交互操作',
        },
        'criteria': <Map<String, Object?>>[
          <String, Object?>{'id': 'crit-1', 'statement': '完成接口联调', 'required': true},
        ],
        'workItems': <Map<String, Object?>>[
          <String, Object?>{
            'id': 'wi-bot-1',
            'contractRevisionId': 'rev-1',
            'title': '执行代码修改',
            'executorType': 'agent',
            'status': 'running',
            'displayState': 'running',
          },
          <String, Object?>{
            'id': 'wi-human-1',
            'contractRevisionId': 'rev-1',
            'title': '确认上线清单',
            'executorType': 'human',
            'status': 'submitted',
            'displayState': 'submitted',
          },
        ],
        'decisions': <Map<String, Object?>>[
          <String, Object?>{
            'id': 'dec-1',
            'status': 'open',
            'problem_summary': '是否同步发版？',
            'options': <Map<String, Object?>>[
              <String, Object?>{'optionId': 'opt-yes', 'label': '同步发版'},
            ],
          },
        ],
        'prereviewTurnId': 'turn-pre-1',
      };

      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path == '/api/v0/outcomes/goal-full') {
            return jsonEncode(currentGoal);
          }
          if (method == 'GET' && path == '/api/v0/work-items/wi-human-1') {
            return jsonEncode(<String, Object?>{
              'workItem': <String, Object?>{'id': 'wi-human-1', 'outcomeId': 'goal-full', 'status': 'submitted'},
              'receipts': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'rcpt-1',
                  'status': 'submitted',
                  'sequence': 1,
                  'payload': <String, Object?>{'text': '已核对完成'},
                },
              ],
            });
          }
          if (method == 'GET' && path.startsWith('/api/v0/outcomes/goal-full/work-items/')) {
            return '{"entries":[]}';
          }
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) {
            return jsonEncode(<String, Object?>{'items': <Object?>[currentGoal]});
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            return '{"items":[]}';
          }
          return '{"ok":true}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      await live.refreshOutcomes();
      await pumpScreen(tester, controller, const OutcomeDetailScreen(outcomeId: 'goal-full'));
      await pumpFrames(tester, frames: 8);

      // 1. Send feedback to planner from approval stage.
      await tester.enterText(byKey('outcome-approval-comment'), '请补充回滚方案');
      await tester.pump();
      await tapAndPump(tester, byKey('outcome-request-changes-btn'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/goal-full/thread/messages' &&
            c.body?['text'] == '请补充回滚方案'),
        isTrue,
      );

      // 2. Approve contract v1.
      await tapAndPump(tester, byKey('outcome-approve-btn'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/goal-full/revisions/1/approve' &&
            c.body?['expectedRevision'] == 2),
        isTrue,
      );

      // 3. Stop running bot work item & accept pending human receipt.
      await tester.ensureVisible(byKey('work-item-stop-wi-bot-1'));
      await tapAndPump(tester, byKey('work-item-stop-wi-bot-1'), frames: 8);
      expect(
        live.calls.any((c) => c.method == 'POST' && c.apiPath == '/api/v0/outcomes/goal-full/work-items/wi-bot-1/stop'),
        isTrue,
      );

      await tester.ensureVisible(byKey('receipt-accept-wi-human-1'));
      await tapAndPump(tester, byKey('receipt-accept-wi-human-1'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/work-items/wi-human-1/receipts/rcpt-1/decide' &&
            c.body?['decision'] == 'accept'),
        isTrue,
      );

      // 4. Transition server state to review_pending and test criterion review + adopt prereview + accept.
      currentGoal = <String, Object?>{
        ...currentGoal,
        'status': 'review_pending',
        'revision': 5,
        'currentContractRevision': 1,
        'pendingContractRevision': null,
        'contractRevision': <String, Object?>{
          'id': 'rev-1',
          'revision': 1,
          'status': 'approved',
          'goalStatement': '完善移动端目标与待办全部交互操作',
        },
      };
      await tapAndPump(tester, byKey('outcome-detail-refresh'), frames: 8);

      await tester.ensureVisible(byKey('criterion-pass-crit-1'));
      await tapAndPump(tester, byKey('criterion-pass-crit-1'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/goal-full/reviews' &&
            c.body?['expectedRevision'] == 5),
        isTrue,
      );

      await tester.ensureVisible(byKey('outcome-adopt-prereview-btn'));
      await tapAndPump(tester, byKey('outcome-adopt-prereview-btn'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/goal-full/reviews/adopt-prereview' &&
            c.body?['turnId'] == 'turn-pre-1'),
        isTrue,
      );

      await tester.ensureVisible(byKey('outcome-accept-btn'));
      await tapAndPump(tester, byKey('outcome-accept-btn'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/goal-full/acceptance' &&
            c.body?['decision'] == 'approve'),
        isTrue,
      );

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('HumanActionScreen uses POST for live knowledge search and supports receipt decisions', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();
      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path == '/api/v0/work-items/ha-live-1') {
            return jsonEncode(<String, Object?>{
              'workItem': <String, Object?>{
                'id': 'ha-live-1',
                'outcomeId': 'oc-live-1',
                'title': '电话确认合同条款',
                'status': 'submitted',
                'instructions': '与法务确认违约金条款',
              },
              'receipts': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'rcpt-live-9',
                  'status': 'submitted',
                  'sequence': 1,
                  'payload': <String, Object?>{'text': '法务已确认'},
                },
              ],
            });
          }
          if (method == 'POST' && path == '/api/v0/outcomes/oc-live-1/knowledge/search') {
            return jsonEncode(<String, Object?>{
              'hits': <Map<String, Object?>>[
                <String, Object?>{'id': 'k1', 'title': '合同标准条款', 'snippet': '违约金上限 100%'},
              ],
            });
          }
          if (method == 'GET' && path.startsWith('/api/v0/outcomes')) {
            return '{"items":[]}';
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            return '{"items":[]}';
          }
          return '{"ok":true}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      await pumpScreen(tester, controller, const HumanActionScreen(humanActionId: 'ha-live-1'));
      await pumpFrames(tester, frames: 8);

      expect(byKey('human-receipt-accept-btn'), findsOneWidget);
      await tapAndPump(tester, byKey('human-receipt-accept-btn'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/work-items/ha-live-1/receipts/rcpt-live-9/decide' &&
            c.body?['decision'] == 'accept'),
        isTrue,
      );

      final hits = await live.outcomes.searchOutcomeKnowledge('oc-live-1', '违约金');
      expect(hits, hasLength(1));
      expect(hits.first.title.zh, '合同标准条款');
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/oc-live-1/knowledge/search' &&
            c.body?['text'] == '违约金'),
        isTrue,
      );

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('NewOutcomeScreen live mode creates Todo and Standard Goal via POST /api/v0/outcomes', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();
      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) return '{"items":[]}';
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) return '{"items":[]}';
          return jsonEncode(<String, Object?>{
            'id': 'created-1',
            'kind': body?['kind'] ?? 'todo',
            'title': body?['title'] ?? '新建项',
            'status': 'open',
          });
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      await pumpScreen(tester, controller, const NewOutcomeScreen());
      await tapAndPump(tester, find.descendant(of: byKey('intake-mode-segment'), matching: find.text('待办')));
      await tester.enterText(byKey('intake-text-input'), '明天提交报销单');
      await tester.pump();
      await tapAndPump(tester, byKey('intake-submit-btn'), frames: 8);

      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes' &&
            c.body?['kind'] == 'todo' &&
            c.body?['title'] == '明天提交报销单'),
        isTrue,
      );

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('CalendarTab opens OutcomeDetailScreen directly when event carries outcomeId', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();
      final now = DateTime.now();
      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path == '/api/v0/outcomes/oc-cal-1') {
            return jsonEncode(<String, Object?>{
              'id': 'oc-cal-1',
              'kind': 'todo',
              'title': '日历直达待办',
              'status': 'open',
              'dueAt': goalDateKey(now),
              'revision': 1,
            });
          }
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) {
            return '{"items":[]}';
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            return '{"items":[]}';
          }
          return '{"ok":true}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      OutcomesStore.of(controller).upsertLiveOutcome(
        parseOutcomeRecordFromWire(<String, Object?>{
          'id': 'oc-cal-1',
          'kind': 'todo',
          'title': '日历直达待办',
          'status': 'open',
          'dueAt': goalDateKey(now),
        }),
      );
      controller.applyEvents(<CalendarEvent>[
        CalendarEvent(
          id: 'ev-cal-1',
          date: now,
          title: const LocalizedText.same('日历直达待办'),
          kind: CalendarEventKind.todo,
          meta: const LocalizedText.same('待办'),
          outcomeId: 'oc-cal-1',
        ),
      ]);

      await pumpScreen(tester, controller, const OutcomesWorkspaceScreen(initialTab: OutcomesTab.calendar));
      await tapAndPump(tester, byKey('event-ev-cal-1'), frames: 10);

      expect(find.byType(OutcomeDetailScreen), findsOneWidget);
      expect(byKey('detail-todo-complete-btn'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    test('review regression: list summary refresh preserves detail approval target, open decisions/human actions, active runs, tracked rev 0, and human_task schedule id',
        () async {
      final controller = _makeLiveController();
      addTearDown(controller.dispose);
      final store = OutcomesStore.of(controller);

      var activeRunsResponse = <Map<String, Object?>>[
        <String, Object?>{
          'id': 'run-1',
          'botId': 'bot-1',
          'origin': 'user',
          'status': 'running',
          'startedAt': '2027-01-02T15:00:00Z',
        },
      ];

      final live = _FakeOutcomesBackendService(
        controller: controller,
        handler: (method, path, body) async {
          if (method == 'GET' && path == '/api/v0/activity') {
            return jsonEncode(<String, Object?>{'items': activeRunsResponse});
          }
          if (method == 'GET' && path.startsWith('/api/v0/outcomes?')) {
            return jsonEncode(<String, Object?>{
              'items': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'oc-approve-keep',
                  'kind': 'standard',
                  'title': '待审批目标',
                  'status': 'pending_approval',
                  'botId': 'bot-1',
                  'revision': 2,
                  'currentContractRevision': 0,
                  'pendingContractRevision': 1,
                },
                <String, Object?>{
                  'id': 'oc-tracked',
                  'kind': 'tracked',
                  'title': '持续跟踪目标',
                  'status': 'decision_pending',
                  'botId': 'bot-1',
                  'revision': 1,
                  'currentContractRevision': 0,
                },
              ],
            });
          }
          if (method == 'GET' && path == '/api/v0/outcomes/oc-approve-keep') {
            return jsonEncode(<String, Object?>{
              'id': 'oc-approve-keep',
              'kind': 'standard',
              'title': '待审批目标',
              'status': 'pending_approval',
              'botId': 'bot-1',
              'revision': 2,
              'currentContractRevision': 0,
              'pendingContractRevision': 1,
              'revisionsCount': 1,
              'contractRevision': <String, Object?>{
                'id': 'rev-1',
                'revision': 1,
                'status': 'pending_approval',
                'goalStatement': '完整方案说明',
              },
              'criteria': <Map<String, Object?>>[
                <String, Object?>{'id': 'c1', 'statement': '验收条目 A', 'required': true},
              ],
              'workItems': <Map<String, Object?>>[
                <String, Object?>{
                  'id': 'wi-h1',
                  'contractRevisionId': 'rev-1',
                  'title': '人工核验',
                  'executorType': 'human',
                  'status': 'pending',
                },
              ],
            });
          }
          if (method == 'GET' && path == '/api/v0/decisions/dec-tracked-1') {
            return jsonEncode(<String, Object?>{
              'id': 'dec-tracked-1',
              'outcomeId': 'oc-tracked',
              'status': 'presented',
              'problem_summary': '是否升级依赖？',
              'completed_summary': '已完成评估',
              'next_step_summary': '等待拍板',
              'options': <Map<String, Object?>>[
                <String, Object?>{'optionId': 'opt-upgrade', 'label': '升级'},
              ],
            });
          }
          if (method == 'GET' && path.startsWith('/api/v0/plugin-work')) {
            return '{"items":[]}';
          }
          return '{"ok":true}';
        },
      );
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      // 1. Hydrate list + detail + human action + decision.
      await live.refreshOutcomes();
      expect(controller.tasks.map((t) => t.id), <String>['run-1']);
      await live.outcomes.loadOutcomeDetail(store, 'oc-approve-keep');
      final dec = await live.outcomes.presentDecision(store, 'dec-tracked-1');
      expect(dec, isNotNull);
      expect(dec!.expectedContractRevision, 0);
      expect(dec.context.zh, contains('已完成评估'));
      expect(store.humanActionById('wi-h1'), isNotNull);

      // 2. Simulate background list refresh (summary rows without contractRevision/criteria) + run completion.
      activeRunsResponse = const <Map<String, Object?>>[];
      await live.refreshOutcomes();

      // Active runs cleared when completed.
      expect(controller.tasks, isEmpty);
      // Detail snapshot preserved: approval target stays valid (v1), clauses intact, human action & decision intact.
      final after = store.outcomeById('oc-approve-keep')!;
      expect(after.isDetailSnapshot, isTrue);
      expect(outcomeApprovalTarget(after), 1);
      expect(after.workItems, hasLength(1));
      expect(store.humanActionById('wi-h1'), isNotNull);
      expect(store.decisionById('dec-tracked-1'), isNotNull);

      // 3. Resolving tracked decision sends expectedContractRevision == 0.
      await live.outcomes.resolveDecision(store, dec, optionId: 'opt-upgrade');
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/decisions/dec-tracked-1/resolve' &&
            c.body?['expectedContractRevision'] == 0),
        isTrue,
      );

      // 4. Rework with empty criterionIds falls back to POST /acceptance {decision: reject}.
      await live.outcomes.requestRework(store, 'oc-approve-keep', expectedRevision: 2, comment: '需要调整');
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/oc-approve-keep/acceptance' &&
            c.body?['decision'] == 'reject'),
        isTrue,
      );

      // 5. Calendar human_task TimeItem extracts workItemId from id prefix.
      final ev = LiveBackendService.parseScheduleItem(
        <String, Object?>{
          'id': 'human_task:11111111-2222-3333-4444-555555555555',
          'kind': 'human_task',
          'title': '人工确认任务',
          'startAt': '2027-01-02T16:00:00Z',
          'outcomeId': 'oc-approve-keep',
        },
        index: 0,
      );
      expect(ev.workItemId, '11111111-2222-3333-4444-555555555555');
      expect(ev.outcomeId, 'oc-approve-keep');
    });
  });
}
