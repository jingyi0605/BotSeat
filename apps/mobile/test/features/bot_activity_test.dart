import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/features/bot_details/bot_run_detail_screen.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

const bot = 'bot-researcher';
const runs = <Map<String, Object>>[
  {
    'id': 'chat',
    'botId': bot,
    'status': 'running',
    'origin': 'user',
    'title': 'Check inventory',
    'detail': 'Warehouse B',
    'startedAt': '2026-12-26T02:30:00Z',
    'updatedAt': '2026-12-26T02:31:00Z',
  },
  {
    'id': 'handoff',
    'botId': bot,
    'status': 'queued',
    'origin': 'a2a',
    'title': 'Review shipment',
    'startedAt': '2026-12-26T02:29:00Z',
    'updatedAt': '2026-12-26T02:29:00Z',
  },
  {
    'id': 'old',
    'botId': bot,
    'status': 'completed',
    'origin': 'user',
    'title': '',
    'startedAt': '2026-12-26T02:05:00Z',
    'updatedAt': '2026-12-26T02:05:08Z',
  },
  {
    'id': 'failed',
    'botId': bot,
    'status': 'failed',
    'origin': 'routine',
    'title': 'Nightly sync',
    'detail': 'Disk full',
    'startedAt': '2026-12-25T17:42:00Z',
    'updatedAt': '2026-12-25T17:43:05Z',
  },
  {
    'id': 'hidden',
    'botId': bot,
    'status': 'running',
    'origin': 'curation',
    'title': '',
    'startedAt': '2026-12-25T03:00:00Z',
    'updatedAt': '2026-12-25T03:03:40Z',
  },
  {
    'id': 'other',
    'botId': 'bot-engineer',
    'status': 'running',
    'origin': 'user',
    'startedAt': '2026-12-26T02:00:00Z',
    'updatedAt': '2026-12-26T02:01:00Z',
  },
];

class _ActivityService extends LiveBackendService {
  _ActivityService(AppController controller) : super(controller: controller);

  Future<String> response = Future.value(jsonEncode(<String, Object>{'today': runs, 'earlier': const <Object>[]}));
  Future<String> detailResponse = Future.value(
    jsonEncode(<String, Object>{
      'task': runs[3],
      'ops': <Map<String, Object>>[
        {
          'id': 'op-1',
          'sequence': 1,
          'kind': 'tool',
          'status': 'completed',
          'title': 'WebSearch',
          'toolName': 'WebSearch',
          'createdAt': '2026-12-25T17:42:00Z',
          'endedAt': '2026-12-25T17:42:04Z',
        },
        {
          'id': 'op-2',
          'sequence': 2,
          'kind': 'tool',
          'status': 'failed',
          'title': 'write',
          'toolName': 'write',
          'detail': 'Disk full',
          'input': '{"path":"/tmp/out.pdf"}',
          'output': 'ENOSPC',
          'outputTruncated': true,
          'createdAt': '2026-12-25T17:42:05Z',
          'endedAt': '2026-12-25T17:42:07Z',
        },
        {
          'id': 'op-msg',
          'sequence': 3,
          'kind': 'agent_message',
          'status': 'completed',
          'title': 'agent_message',
          'createdAt': '2026-12-25T17:42:08Z',
          'endedAt': '2026-12-25T17:42:09Z',
        },
      ],
      'truncated': false,
    }),
  );
  final requests = <String>[];
  final detailRequests = <String>[];

  @override
  Future<String> fetchBotActivity(String botId) {
    requests.add(botId);
    return response;
  }

  @override
  Future<String> fetchActivityTaskDetailRaw(String taskId) {
    detailRequests.add(taskId);
    return detailResponse;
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

  test('defaultActivityOpId follows failed > running > last rule', () {
    final now = DateTime.now();
    ActivityRunOp op(String id, String status, {String kind = 'tool'}) => ActivityRunOp(
          id: id,
          sequence: 1,
          kind: kind,
          status: status,
          title: id,
          createdAt: now,
        );

    expect(defaultActivityOpId(const <ActivityRunOp>[]), isNull);
    expect(
      defaultActivityOpId(<ActivityRunOp>[op('a', 'completed'), op('b', 'running'), op('c', 'failed')]),
      'c',
    );
    expect(
      defaultActivityOpId(<ActivityRunOp>[op('a', 'completed'), op('b', 'running'), op('c', 'completed')]),
      'b',
    );
    expect(
      defaultActivityOpId(<ActivityRunOp>[op('a', 'completed'), op('b', 'completed')]),
      'b',
    );
    expect(
      defaultActivityOpId(<ActivityRunOp>[op('a', 'completed'), op('e', 'completed', kind: 'error')]),
      'e',
    );
  });

  test('activityOriginLabel and formatActivityDuration match desktop BotActivityLog', () {
    expect(activityOriginLabel('user').zh, '回复你的消息');
    expect(activityOriginLabel('routine').zh, '定时任务');
    expect(activityOriginLabel('curation').zh, '做梦');
    expect(activityOriginLabel('subagent').zh, '子任务');
    expect(activityOriginLabel('greeting').zh, '主动打招呼');
    expect(activityOriginLabel('voice_digest_silent').zh, '语音记忆整理');
    expect(activityOriginLabel('group').zh, '群聊回复');

    expect(formatActivityDuration(8), '8s');
    expect(formatActivityDuration(134), '2m 14s');
    expect(formatActivityDuration(3780), '1h 3m');

    final today = DateTime(2026, 12, 26, 10, 5);
    expect(formatActivityClockTime(today, AppLocale.zh, now: DateTime(2026, 12, 26, 14, 0)), '10:05');
    expect(formatActivityClockTime(DateTime(2026, 12, 25, 17, 42), AppLocale.zh, now: DateTime(2026, 12, 26, 14, 0)),
        '12月25日 17:42');
  });

  testWidgets('live BotDetailsScreen run log loads panel runs and opens live Run Detail', (tester) async {
    useViewport(tester);
    final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
    final service = _ActivityService(controller);
    LiveBackendService.attach(controller, service);
    addTearDown(service.dispose);
    await pumpRoute(tester, controller, AppRoutes.botDetailsPath(bot));

    expect(service.requests, [bot]);
    expect(controller.tasksFor(bot).map((t) => t.id), ['chat', 'handoff']);
    // Full run log includes completed/failed/curation runs for this bot, excluding other bots.
    expect(controller.runLogsFor(bot).map((r) => r.id), ['chat', 'handoff', 'old', 'failed', 'hidden']);

    // Expand run log inline and inspect rows.
    await tapAndPump(tester, byKey('bot-details-run-log-toggle'));
    expect(find.text('Check inventory'), findsOneWidget);
    expect(find.text('回复你的消息'), findsOneWidget);
    expect(find.text('做梦'), findsOneWidget);
    expect(byKey('bot-details-run-failed'), findsOneWidget);

    // Tap failed run -> loads task detail via GET /api/v0/activity/panel/tasks/{id}.
    await tapAndPump(tester, byKey('bot-details-run-failed'), frames: 10);
    expect(find.byType(BotRunDetailScreen), findsOneWidget);
    expect(service.detailRequests, ['failed']);
    expect(byKey('op-detail-op-2'), findsOneWidget);
    expect(find.text('内容过长，仅显示前面部分。'), findsOneWidget);
    expect(byKey('bot-run-step-op-msg'), findsNothing);

    await disposeApp(tester, controller);
  });

  testWidgets('expanded run log switches to 1.5s live polling when a live run arrives later', (tester) async {
    useViewport(tester);
    final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
    final service = _ActivityService(controller);
    service.response = Future.value(jsonEncode(<String, Object>{
      'today': <Map<String, Object>>[runs[2]],
      'earlier': const <Object>[],
    }));
    LiveBackendService.attach(controller, service);
    addTearDown(service.dispose);

    await pumpRoute(tester, controller, AppRoutes.botDetailsPath(bot));
    await tapAndPump(tester, byKey('bot-details-run-log-toggle'));
    final callsIdle = service.requests.length;

    // While expanded and idle (6s poll), advancing 2s does NOT trigger a poll yet.
    await tester.pump(const Duration(seconds: 2));
    expect(service.requests.length, callsIdle);

    // A new running task arrives while the run log is already expanded -> switches to 1.5s live poll.
    final now = DateTime.now();
    service.response = Future.value(jsonEncode(<String, Object>{
      'today': <Map<String, Object>>[runs[0], runs[2]],
      'earlier': const <Object>[],
    }));
    controller.applyBotRunLogs(bot, <ActivityRunRecord>[
      ActivityRunRecord(
        id: 'live-later',
        botId: bot,
        status: 'running',
        origin: 'user',
        title: 'Newly started run',
        startedAt: now.subtract(const Duration(seconds: 5)),
        updatedAt: now,
      ),
    ]);
    await tester.pump();
    final callsAtLiveStart = service.requests.length;

    await tester.pump(const Duration(milliseconds: 1600));
    expect(service.requests.length, greaterThan(callsAtLiveStart));

    // When the live run finishes, polling drops back out of 1.5s mode.
    service.response = Future.value(jsonEncode(<String, Object>{
      'today': <Map<String, Object>>[runs[2]],
      'earlier': const <Object>[],
    }));
    controller.applyBotRunLogs(bot, <ActivityRunRecord>[
      ActivityRunRecord(
        id: 'live-later',
        botId: bot,
        status: 'completed',
        origin: 'user',
        title: 'Newly started run',
        startedAt: now.subtract(const Duration(seconds: 10)),
        updatedAt: now,
      ),
    ]);
    await tester.pump();
    final callsAfterDone = service.requests.length;
    await tester.pump(const Duration(seconds: 2));
    expect(service.requests.length, callsAfterDone);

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
    service.response = Future.value('{"today":[],"earlier":[]}');
    await service.refreshBotActivity(bot);
    slow.complete(jsonEncode({'today': runs}));
    await first;
    expect(controller.tasksFor(bot), isEmpty);
    expect(controller.runLogsFor(bot), isEmpty);

    service.response = Future.value(jsonEncode({'today': runs}));
    final second = service.refreshBotActivity(bot);
    controller.switchSpace(kEnterpriseSpaceId);
    await second;
    expect(controller.tasksFor(bot), isEmpty);
  });
}
