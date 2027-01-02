import 'dart:convert';

import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/outcomes/goal_model.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_store.dart';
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
  TestWidgetsFlutterBinding.ensureInitialized();

  group('Live sync & gateway foundation', () {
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
          if (method == 'GET' && path == '/api/v0/activity') {
            return '{"items":[]}';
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

      final store = OutcomesStore.of(controller);
      expect(store.pluginWork.first.id, 'pw-new');
      expect(store.pluginWork.last.id, 'pw-old');
    });

    test('list summary refresh preserves detail approval target, open decisions/human actions, active runs, tracked rev 0, and human_task schedule id',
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

      await live.refreshOutcomes();
      expect(controller.tasks.map((t) => t.id), <String>['run-1']);
      await live.outcomes.loadOutcomeDetail(store, 'oc-approve-keep');
      final dec = await live.outcomes.presentDecision(store, 'dec-tracked-1');
      expect(dec, isNotNull);
      expect(dec!.expectedContractRevision, 0);
      expect(dec.context.zh, contains('已完成评估'));
      expect(store.humanActionById('wi-h1'), isNotNull);

      activeRunsResponse = const <Map<String, Object?>>[];
      await live.refreshOutcomes();

      expect(controller.tasks, isEmpty);
      final after = store.outcomeById('oc-approve-keep')!;
      expect(after.isDetailSnapshot, isTrue);
      expect(outcomeApprovalTarget(after), 1);
      expect(after.workItems, hasLength(1));
      expect(store.humanActionById('wi-h1'), isNotNull);
      expect(store.decisionById('dec-tracked-1'), isNotNull);

      await live.outcomes.resolveDecision(store, dec, optionId: 'opt-upgrade');
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/decisions/dec-tracked-1/resolve' &&
            c.body?['expectedContractRevision'] == 0),
        isTrue,
      );

      await live.outcomes.requestRework(store, 'oc-approve-keep', expectedRevision: 2, comment: '需要调整');
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/oc-approve-keep/acceptance' &&
            c.body?['decision'] == 'reject'),
        isTrue,
      );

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

      await live.refreshOutcomes();
      await pumpRoute(tester, controller, AppRoutes.outcomes);
      await pumpFrames(tester, frames: 8);

      expect(find.descendant(of: byKey('stat-in-progress'), matching: find.text('8')), findsOneWidget);

      final newGoalY = tester.getTopLeft(byKey('outcome-row-goal-new')).dy;
      final oldGoalY = tester.getTopLeft(byKey('outcome-row-goal-old')).dy;
      expect(newGoalY, lessThan(oldGoalY));

      expect(byKey('live-run-row-run-live-1'), findsOneWidget);
      expect(byKey('plugin-row-pw-5'), findsOneWidget);
      expect(byKey('plugin-row-pw-1'), findsNothing);

      await tapAndPump(tester, find.text('全部 8'));
      expect(byKey('plugin-row-pw-1'), findsOneWidget);
      expect(find.text('收起'), findsOneWidget);

      await tapAndPump(tester, byKey('plugin-row-pw-5'), frames: 8);
      expect(byKey('plugin-detail-sheet-pw-5'), findsOneWidget);
      expect(byKey('plugin-detail-open-outcome'), findsOneWidget);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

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
          if (method == 'GET' && path == '/api/v0/activity') {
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

      await live.refreshOutcomes();
      await pumpRoute(tester, controller, AppRoutes.outcomes);
      await pumpFrames(tester, frames: 8);

      await tapAndPump(tester, byKey('todo-adopt-todo-suggested'));
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-suggested/actions' &&
            c.body?['action'] == 'accept_todo'),
        isTrue,
      );

      await tapAndPump(tester, byKey('todo-dismiss-todo-suggested'));
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-suggested/actions' &&
            c.body?['action'] == 'dismiss'),
        isTrue,
      );

      await tapAndPump(tester, byKey('live-todo-postpone-todo-open'), frames: 8);
      await tapAndPump(tester, find.text('3 天后'), frames: 8);
      expect(
        live.calls.any((c) => c.method == 'PUT' && c.apiPath == '/api/v0/outcomes/todo-open/due'),
        isTrue,
      );

      await tapAndPump(tester, byKey('live-todo-convert-todo-open'), frames: 8);
      expect(
        live.calls.any((c) =>
            c.method == 'POST' &&
            c.apiPath == '/api/v0/outcomes/todo-open/convert' &&
            c.body?['targetKind'] == 'standard' &&
            c.body?['botId'] == 'bot-1'),
        isTrue,
      );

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
  });
}
