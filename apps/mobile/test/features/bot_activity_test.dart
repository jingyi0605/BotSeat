import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

const bot = 'bot-researcher';
const runs = [
  {
    'id': 'chat',
    'botId': bot,
    'status': 'running',
    'origin': 'user',
    'title': 'Check inventory',
    'detail': 'Warehouse B'
  },
  {'id': 'handoff', 'botId': bot, 'status': 'queued', 'origin': 'a2a', 'title': 'Review shipment'},
  {'id': 'old', 'botId': bot, 'status': 'completed', 'origin': 'user'},
  {'id': 'failed', 'botId': bot, 'status': 'failed', 'origin': 'user'},
  {'id': 'hidden', 'botId': bot, 'status': 'running', 'origin': 'curation'},
  {'id': 'other', 'botId': 'bot-engineer', 'status': 'running', 'origin': 'user'},
];

class _ActivityService extends LiveBackendService {
  _ActivityService(AppController controller) : super(controller: controller);

  Future<String> response = Future.value(jsonEncode({'today': runs}));
  final requests = <String>[];

  @override
  Future<String> fetchBotActivity(String botId) {
    requests.add(botId);
    return response;
  }
}

void main() {
  test('bootstrap and raw origin titles use localized labels with no made-up progress', () {
    final tasks = activeTasksFromRuns([
      {'id': 'r', 'botId': bot, 'status': 'running', 'origin': 'user'},
      {'id': 'q', 'botId': bot, 'status': 'queued', 'origin': 'routine', 'title': 'routine'},
      {'id': 'silent', 'botId': bot, 'status': 'running', 'origin': 'voice_digest_silent'},
      {'botId': bot, 'status': 'running'},
    ]);
    expect(tasks.map((t) => t.title.en), ['User request', 'Routine']);
    expect(tasks.map((t) => t.detail.en), ['Running', 'Queued']);
    expect(tasks.first.progress, isNull);
    expect(tasks.last.queued, isTrue);
  });

  testWidgets('live profile and open sheet follow bot activity and workspace counts', (tester) async {
    useViewport(tester);
    final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
    final service = _ActivityService(controller);
    LiveBackendService.attach(controller, service);
    addTearDown(service.dispose);
    await pumpRoute(tester, controller, AppRoutes.botDetailsPath(bot));

    expect(service.requests, [bot]);
    expect(controller.tasksFor(bot).map((t) => t.id), ['chat', 'handoff']);
    expect(controller.tasksFor('bot-engineer').single.id, 'task-e2e');
    expect(find.text('Check inventory'), findsOneWidget);
    expect(find.text('运行中 · Warehouse B'), findsOneWidget);
    expect(byKey('bot-details-task-progress-chat'), findsNothing);
    await tapAndPump(tester, byKey('bot-details-task-chat'));
    expect(byKey('activity-task-chat'), findsOneWidget);
    expect(byKey('activity-task-handoff'), findsOneWidget);
    expect(find.text('A2A 机器人协作'), findsOneWidget);
    expect(find.textContaining('供应商报价明细'), findsNothing);
    expect(find.descendant(of: byKey('activity-task-chat'), matching: find.byType(FractionallySizedBox)), findsNothing);

    controller.applyNeedsMe([]);
    controller.updateSettings((s) => s.copyWith(outboxPending: 7));
    service.response = Future.value('{"today":[]}');
    await service.refreshBotActivity(bot);
    await pumpFrames(tester);
    expect(find.text('当前没有运行中的后台任务'), findsOneWidget);
    expect(find.text('A2A 机器人协作'), findsNothing);
    expect(find.text('待我处理 (0)'), findsOneWidget);
    expect(find.text('离线发件箱 (7)'), findsOneWidget);
    expect(controller.botById(bot)!.working, isFalse);
    Navigator.of(tester.element(find.text('当前没有运行中的后台任务'))).pop();
    await pumpFrames(tester);
    expect(byKey('bot-details-tasks-empty'), findsOneWidget);
    await disposeApp(tester, controller);
  });

  test('late panel results cannot resurrect completed work or cross spaces', () async {
    final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
    final service = _ActivityService(controller);
    addTearDown(controller.dispose);
    addTearDown(service.dispose);
    final slow = Completer<String>();
    service.response = slow.future;
    final first = service.refreshBotActivity(bot);
    service.response = Future.value('{"today":[]}');
    await service.refreshBotActivity(bot);
    slow.complete(jsonEncode({'today': runs}));
    await first;
    expect(controller.tasksFor(bot), isEmpty);

    service.response = Future.value(jsonEncode({'today': runs}));
    final second = service.refreshBotActivity(bot);
    controller.switchSpace(kEnterpriseSpaceId);
    await second;
    expect(controller.tasksFor(bot), isEmpty);
  });
}
