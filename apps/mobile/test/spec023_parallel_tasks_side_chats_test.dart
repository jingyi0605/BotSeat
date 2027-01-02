import 'dart:convert';

import 'package:botseat_mobile/bridge/error.dart' as ffi_err;
import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/chat/chat_state.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart' show PlatformInt64Util;

import 'support/app_harness.dart';

const String _botId = 'bot-researcher';
const String _dmChannelId = 'conv-researcher';

Finder get _composerInput =>
    find.descendant(of: byKey('composer-text-input'), matching: find.byType(EditableText));

String _composerText(WidgetTester tester) =>
    tester.widget<EditableText>(_composerInput).controller.text;

class _RecordedRequest {
  const _RecordedRequest(this.method, this.apiPath, this.body);

  final String method;
  final String apiPath;
  final Map<String, dynamic>? body;
}

class _FakeSpec023Backend extends LiveBackendService {
  _FakeSpec023Backend({required super.controller});

  final List<_RecordedRequest> requests = <_RecordedRequest>[];
  final Map<String, Map<String, dynamic>> tasksById = <String, Map<String, dynamic>>{};
  final Map<String, List<Map<String, dynamic>>> taskMessagesById = <String, List<Map<String, dynamic>>>{};
  final Map<String, Map<String, dynamic>> sideChatsById = <String, Map<String, dynamic>>{};

  bool legacyTasks404 = false;
  bool legacySideChats404 = false;
  final Set<String> missingTaskIds = <String>{};
  final Set<String> missingSideChatIds = <String>{};
  int _seq = 1;

  void seedTask({
    required String id,
    String botId = _botId,
    String originChannelId = _dmChannelId,
    String originChannelKind = 'bot_dm',
    String? originChannelName,
    String title = '竞品调研',
    String status = 'running',
    int generation = 1,
    bool hasUnreadResult = false,
    String? resultSummary,
    String? lastError,
    String? pendingApprovalId,
    DateTime? createdAt,
    DateTime? updatedAt,
    DateTime? completedAt,
    List<Map<String, dynamic>> messages = const <Map<String, dynamic>>[],
  }) {
    final nowDt = (debugParallelTaskNowOverride?.call() ?? DateTime.now()).toUtc();
    final createdIso = (createdAt ?? nowDt).toUtc().toIso8601String();
    final updatedIso = (updatedAt ?? createdAt ?? nowDt).toUtc().toIso8601String();
    tasksById[id] = <String, dynamic>{
      'id': id,
      'botId': botId,
      'ownerUserId': 'u-1',
      'ownershipEpoch': 1,
      'originChannelId': originChannelId,
      'originChannelKind': originChannelKind,
      if (originChannelName != null) 'originChannelName': originChannelName,
      'assignmentNo': 1,
      'generation': generation,
      'deliveryMode': 'panel',
      'viewedGeneration': hasUnreadResult ? 0 : generation,
      'hasUnreadResult': hasUnreadResult,
      'title': title,
      'status': status,
      'workspaceSubdir': '/workspace/tasks/$id',
      if (resultSummary != null) 'resultSummary': resultSummary,
      if (lastError != null) 'lastError': lastError,
      if (pendingApprovalId != null) 'pendingApprovalId': pendingApprovalId,
      'createdAt': createdIso,
      'updatedAt': updatedIso,
      if (completedAt != null) 'completedAt': completedAt.toUtc().toIso8601String(),
    };
    taskMessagesById[id] = List<Map<String, dynamic>>.of(messages);
  }

  void seedSideChat({
    required String channelId,
    String botId = _botId,
    required String name,
    bool isOpen = true,
    int unreadCount = 0,
    String? lastMessagePreview,
    int activeTaskCount = 0,
  }) {
    final now = '2026-12-30T10:05:00Z';
    sideChatsById[channelId] = <String, dynamic>{
      'channelId': channelId,
      'botId': botId,
      'name': name,
      'isOpen': isOpen,
      'unreadCount': unreadCount,
      if (lastMessagePreview != null) 'lastMessagePreview': lastMessagePreview,
      'activeTaskCount': activeTaskCount,
      'createdAt': now,
      'updatedAt': now,
    };
  }

  Never _throw404(String code) {
    throw ffi_err.MobileError(
      kind: ffi_err.MobileErrorKind.contractAndDomain,
      code: code,
      httpStatus: 404,
      retryable: false,
      userMessageZh: '未找到',
      userMessageEn: 'Not found',
    );
  }

  @override
  Future<void> loadChannelHistory(String channelId) async {}

  @override
  Future<void> markChannelRead(String channelId) async {}

  @override
  Future<String> fetchBotActivity(String botId) async =>
      jsonEncode(<String, Object>{'today': const <Object>[], 'earlier': const <Object>[]});

  @override
  Future<List<ChannelActivityRun>> fetchChannelActivity(String channelId) async => const <ChannelActivityRun>[];

  @override
  Future<String> apiRequest({
    required String method,
    required String apiPath,
    String? bodyJson,
  }) async {
    final body = bodyJson != null && bodyJson.isNotEmpty
        ? Map<String, dynamic>.from(jsonDecode(bodyJson) as Map)
        : null;
    requests.add(_RecordedRequest(method, apiPath, body));

    final uri = Uri.parse(apiPath);
    final segs = uri.pathSegments;
    // /api/v0/bots/{botId}/tasks...
    if (segs.length >= 5 && segs[0] == 'api' && segs[1] == 'v0' && segs[2] == 'bots') {
      final botId = segs[3];
      final resource = segs[4];
      if (resource == 'tasks') {
        if (segs.length == 5 && method == 'GET') {
          if (legacyTasks404) _throw404('route_not_found');
          final list = tasksById.values.where((t) => t['botId'] == botId).toList();
          return jsonEncode(<String, Object?>{'tasks': list});
        }
        if (segs.length == 5 && method == 'POST') {
          final id = 'task-${_seq++}';
          final title = (body?['title']?.toString().trim().isNotEmpty == true)
              ? body!['title'].toString().trim()
              : (body?['prompt']?.toString() ?? '新任务');
          seedTask(
            id: id,
            botId: botId,
            originChannelId: body?['originChannelId']?.toString() ?? _dmChannelId,
            title: title,
            status: 'queued',
          );
          return jsonEncode(<String, Object?>{
            'task': tasksById[id],
            'taskId': id,
            'subagentId': 'sub-$id',
            'duplicate': false,
          });
        }
        if (segs.length == 5 && method == 'DELETE') {
          final finishedIds = tasksById.values
              .where((t) =>
                  t['botId'] == botId &&
                  t['status'] != 'queued' &&
                  t['status'] != 'running' &&
                  t['status'] != 'waiting_approval')
              .map((t) => t['id'].toString())
              .toList(growable: false);
          for (final id in finishedIds) {
            tasksById.remove(id);
            taskMessagesById.remove(id);
          }
          return jsonEncode(<String, Object?>{
            'deletedIds': finishedIds,
            'deletedCount': finishedIds.length,
          });
        }
        if (segs.length >= 6) {
          final taskId = segs[5];
          if (missingTaskIds.contains(taskId) || !tasksById.containsKey(taskId)) {
            _throw404('task_not_found');
          }
          final task = tasksById[taskId]!;
          if (segs.length == 6 && method == 'DELETE') {
            tasksById.remove(taskId);
            taskMessagesById.remove(taskId);
            return jsonEncode(<String, Object?>{'deleted': true, 'taskId': taskId});
          }
          if (segs.length == 6 && method == 'GET') {
            return jsonEncode(<String, Object?>{
              'task': <String, Object?>{
                ...task,
                'subagentType': 'general',
                'subagentStatus': task['status'],
                'messages': taskMessagesById[taskId] ?? const <Object>[],
              },
            });
          }
          if (segs.length == 7 && segs[6] == 'messages' && method == 'POST') {
            final msgId = 'tmsg-${_seq++}';
            final msg = <String, dynamic>{
              'id': msgId,
              'subagentId': 'sub-$taskId',
              'taskId': taskId,
              'senderKind': 'user_steer',
              'clientId': body?['clientId'] ?? 'cid-$msgId',
              'sequence': (taskMessagesById[taskId]?.length ?? 0) + 1,
              'content': body?['content'] ?? '',
              'consumedAt': null,
              'createdAt': '2026-12-30T10:10:00Z',
            };
            taskMessagesById.putIfAbsent(taskId, () => <Map<String, dynamic>>[]).add(msg);
            final status = task['status']?.toString() ?? 'running';
            final delivery = status == 'waiting_approval'
                ? 'waiting_approval'
                : (status == 'completed' || status == 'failed' ? 'resumed' : 'queued');
            if (delivery == 'resumed') {
              task['status'] = 'queued';
              task['generation'] = (task['generation'] as int? ?? 1) + 1;
            }
            return jsonEncode(<String, Object?>{
              'task': task,
              'message': msg,
              'delivery': delivery,
              'duplicate': false,
            });
          }
          if (segs.length == 7 && segs[6] == 'stop' && method == 'POST') {
            task['status'] = 'cancelled';
            return jsonEncode(<String, Object?>{'task': task, 'cancelTransportPending': false});
          }
          if (segs.length == 7 && segs[6] == 'view' && method == 'POST') {
            task['hasUnreadResult'] = false;
            task['viewedGeneration'] = body?['generation'] ?? task['generation'];
            return jsonEncode(<String, Object?>{'task': task});
          }
          if (segs.length == 7 && segs[6] == 'share' && method == 'POST') {
            return jsonEncode(<String, Object?>{
              'message': <String, Object?>{'id': 'shared-msg-$taskId', 'content': task['resultSummary'] ?? ''},
              'duplicate': false,
            });
          }
        }
      }

      if (resource == 'side-chats') {
        if (segs.length == 5 && method == 'GET') {
          if (legacySideChats404) _throw404('route_not_found');
          final list = sideChatsById.values.where((sc) => sc['botId'] == botId).toList();
          return jsonEncode(<String, Object?>{'sideChats': list});
        }
        if (segs.length == 5 && method == 'POST') {
          final cid = 'side-${_seq++}';
          final name = (body?['name']?.toString().trim().isNotEmpty == true)
              ? body!['name'].toString().trim()
              : '临时会话 $_seq';
          seedSideChat(channelId: cid, botId: botId, name: name);
          return jsonEncode(<String, Object?>{
            'sideChat': sideChatsById[cid],
            'channel': <String, Object?>{'id': cid, 'kind': 'bot_side_chat', 'name': name},
            'duplicate': false,
          });
        }
        if (segs.length == 6) {
          final channelId = segs[5];
          if (missingSideChatIds.contains(channelId) || !sideChatsById.containsKey(channelId)) {
            _throw404('side_chat_not_found');
          }
          final sc = sideChatsById[channelId]!;
          if (method == 'PATCH') {
            if (body?.containsKey('name') == true) sc['name'] = body!['name'];
            if (body?.containsKey('isOpen') == true) sc['isOpen'] = body!['isOpen'];
            return jsonEncode(<String, Object?>{'sideChat': sc});
          }
          if (method == 'DELETE') {
            sideChatsById.remove(channelId);
            return jsonEncode(<String, Object?>{
              'ok': true,
              'deleted': true,
              'channelId': channelId,
              'cancelTransportPending': false,
            });
          }
        }
      }
    }

    return '{}';
  }
}

void main() {
  group('Spec 023 API, capabilities, draft keys & legacy 404 compatibility', () {
    test('capability header, events query helper, and canonical draft keys match spec', () {
      expect(LiveBackendService.kCapabilitiesHeaderName, 'x-botseat-capabilities');
      expect(LiveBackendService.kParallelTasksCapability, 'parallelTasksV1');
      expect(
        LiveBackendService.eventsPathWithCapabilities('/api/v0/events'),
        '/api/v0/events?capabilities=parallelTasksV1',
      );
      expect(
        LiveBackendService.eventsPathWithCapabilities('/api/v0/events/poll?cursor=42'),
        '/api/v0/events/poll?cursor=42&capabilities=parallelTasksV1',
      );

      expect(resolveChatDraftKey(botId: 'b1', channelId: 'dm1'), 'bot:b1');
      expect(resolveChatDraftKey(botId: 'b1', channelId: 'sc1', isSideChat: true), 'channel:sc1');
      expect(resolveChatDraftKey(channelId: 'grp1', isGroup: true), 'channel:grp1');
      expect(resolveChatDraftKey(taskId: 't1', botId: 'b1', channelId: 'dm1'), 'task:t1');
    });

    test('all 11 REST endpoints serialize contracts and distinguish collection 404 vs item 404', () async {
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final backend = _FakeSpec023Backend(controller: controller);
      addTearDown(backend.dispose);
      addTearDown(controller.dispose);

      expect(backend.capabilityHeaders['x-botseat-capabilities'], 'parallelTasksV1');

      // 1-2: Create & list parallel tasks
      final createdTask = await backend.createBotParallelTask(
        _botId,
        prompt: '对比三家供应商',
        title: '竞品调研',
        originChannelId: _dmChannelId,
      );
      expect(createdTask.title, '竞品调研');
      expect(
        backend.requests.last.body?['deliveryMode'],
        'panel',
      );
      final tasks = await backend.fetchBotParallelTasks(_botId);
      expect(tasks.map((t) => t.id), contains(createdTask.id));

      // 3-7: Detail, send message, view, share, stop
      final detail = await backend.fetchBotParallelTaskDetail(_botId, createdTask.id);
      expect(detail?.id, createdTask.id);

      final delivery = await backend.sendBotParallelTaskMessage(
        _botId,
        createdTask.id,
        content: '补充：重点看价格',
        generation: createdTask.generation,
      );
      expect(delivery.delivery, 'queued');
      expect(delivery.message?.isConsumed, isFalse);

      await backend.markBotParallelTaskViewed(_botId, createdTask.id, generation: createdTask.generation);
      final shareRes = await backend.shareBotParallelTaskResult(_botId, createdTask.id, generation: createdTask.generation);
      expect(shareRes.duplicate, isFalse);

      final stopRes = await backend.stopBotParallelTask(_botId, createdTask.id, generation: createdTask.generation);
      expect(stopRes.task.status, 'cancelled');

      // 8-11: Side chats create, list, patch, delete
      final sc = await backend.createBotSideChat(_botId, name: '供应商报价');
      expect(backend.requests.last.body?['deliveryMode'], 'panel');
      expect((await backend.fetchBotSideChats(_botId)).map((e) => e.channelId), contains(sc.channelId));

      final renamed = await backend.updateBotSideChat(_botId, sc.channelId, name: '报价修订', isOpen: false);
      expect(renamed?.name, '报价修订');
      expect(renamed?.isOpen, isFalse);

      ChatDraftStore.instance.save('channel:${sc.channelId}', const ChatDraft(text: 'temp draft'), immediate: true);
      final del = await backend.deleteBotSideChat(_botId, sc.channelId);
      expect(del.deleted, isTrue);
      expect(ChatDraftStore.instance.read('channel:${sc.channelId}').isEmpty, isTrue);

      // Single-item 404 MUST NOT set unsupported flags — only refreshes the list!
      backend.missingTaskIds.add('missing-task');
      backend.missingSideChatIds.add('missing-sc');
      expect(await backend.fetchBotParallelTaskDetail(_botId, 'missing-task'), isNull);
      expect(controller.tasksUnsupported, isFalse);
      expect(await backend.updateBotSideChat(_botId, 'missing-sc', isOpen: true), isNull);
      expect(controller.sideChatsUnsupported, isFalse);

      // Collection endpoint 404 DOES set unsupported flags gracefully
      backend.legacyTasks404 = true;
      backend.legacySideChats404 = true;
      await backend.fetchBotParallelTasks(_botId);
      await backend.fetchBotSideChats(_botId);
      expect(controller.tasksUnsupported, isTrue);
      expect(controller.sideChatsUnsupported, isTrue);
    });
  });

  group('BotDetailsScreen Spec 023 sections', () {
    testWidgets('orders Scheduled -> Parallel tasks -> Temporary sessions -> Run log and collapses all three on _runLogOpen',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final backend = _FakeSpec023Backend(controller: controller);
      backend.seedTask(id: 't-run', title: '竞品调研', status: 'running');
      backend.seedTask(id: 't-done', title: '统计报告', status: 'completed', hasUnreadResult: true, resultSummary: '报告已完成');
      backend.seedSideChat(
        channelId: 'sc-1',
        name: '供应商报价',
        isOpen: true,
        unreadCount: 2,
        activeTaskCount: 1,
        lastMessagePreview: '已整理 3 份报价',
      );
      backend.seedSideChat(channelId: 'sc-2', name: '旧周报', isOpen: false);
      LiveBackendService.attach(controller, backend);
      addTearDown(backend.dispose);

      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));

      // Verify exact vertical ordering
      final routinesY = tester.getTopLeft(byKey('bot-details-routines-header')).dy;
      final parallelY = tester.getTopLeft(byKey('bot-details-parallel-tasks-header')).dy;
      final sideChatsY = tester.getTopLeft(byKey('bot-details-side-chats-header')).dy;
      final runLogY = tester.getTopLeft(byKey('bot-details-run-log-card')).dy;
      expect(routinesY, lessThan(parallelY));
      expect(parallelY, lessThan(sideChatsY));
      expect(sideChatsY, lessThan(runLogY));

      // Count badge, status labels, unread badge, active dot, and closed indicator
      expect(byKey('bot-details-parallel-tasks-count'), findsOneWidget);
      expect(byKey('bot-details-new-parallel-task-btn'), findsOneWidget);
      expect(byKey('bot-details-new-side-chat-btn'), findsOneWidget);
      expect(find.text('竞品调研'), findsOneWidget);
      expect(find.text('进行中'), findsOneWidget);
      expect(find.text('供应商报价'), findsOneWidget);
      expect(byKey('bot-details-side-chat-unread-sc-1'), findsOneWidget);
      expect(byKey('bot-details-side-chat-active-sc-1'), findsOneWidget);
      expect(byKey('bot-details-side-chat-closed-sc-2'), findsOneWidget);
      expectGlassBudget(tester);

      // Expanding Run Log collapses Scheduled Tasks, Parallel Tasks, AND Temporary Sessions consistently.
      await tapAndPump(tester, byKey('bot-details-run-log-toggle'));
      expect(byKey('bot-details-routines-header'), findsNothing);
      expect(byKey('bot-details-parallel-tasks-header'), findsNothing);
      expect(byKey('bot-details-side-chats-header'), findsNothing);

      // Collapsing Run Log restores all three.
      await tapAndPump(tester, byKey('bot-details-run-log-toggle'));
      expect(byKey('bot-details-routines-header'), findsOneWidget);
      expect(byKey('bot-details-parallel-tasks-header'), findsOneWidget);
      expect(byKey('bot-details-side-chats-header'), findsOneWidget);

      // Menu on temporary session -> delete shows confirmation preserving shared memory.
      await tapAndPump(tester, byKey('bot-details-side-chat-menu-sc-1'));
      expect(byKey('side-chat-action-rename'), findsOneWidget);
      expect(byKey('side-chat-action-close'), findsOneWidget);
      expect(byKey('side-chat-action-delete'), findsOneWidget);
      await tapAndPump(tester, byKey('side-chat-action-delete'));
      expect(find.textContaining('共享长期记忆不受影响'), findsOneWidget);
      await tapAndPump(tester, byKey('confirm-sheet-confirm'));
      expect(backend.requests.any((r) => r.method == 'DELETE' && r.apiPath.endsWith('/side-chats/sc-1')), isTrue);
      expect(byKey('bot-details-side-chat-sc-1'), findsNothing);

      // Legacy 404 flags hide sections cleanly.
      controller.setTasksUnsupported(true);
      controller.setSideChatsUnsupported(true);
      await pumpFrames(tester, frames: 4);
      expect(byKey('bot-details-parallel-tasks-header'), findsNothing);
      expect(byKey('bot-details-side-chats-header'), findsNothing);
      expect(byKey('bot-details-routines-header'), findsOneWidget);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('ChatScreen above-composer activity capsule, long-press side chat creation, centered jump button & task sheet',
      () {
    testWidgets(
        'hides left side-chat bar by default, creates temporary session from message long-press with quoted draft, and shows compact right-aligned icon-only capsule',
        (tester) async {
      useViewport(tester, logical: kIphoneProMax);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final backend = _FakeSpec023Backend(controller: controller);
      LiveBackendService.attach(controller, backend);
      addTearDown(backend.dispose);

      // Group chat MUST NEVER show activity capsule, header session bar, or create-side-chat action.
      controller.applyMessages('conv-group-weekly', <ChatMessage>[
        const ChatMessage(
          id: 'grp-msg-1',
          conversationId: 'conv-group-weekly',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('本周群聊汇总已更新'),
        ),
      ]);
      await pumpScreen(tester, controller, const ChatScreen(conversationId: 'conv-group-weekly'));
      expect(byKey('composer-side-chats-toggle'), findsNothing);
      expect(byKey('composer-side-chats-create'), findsNothing);
      expect(byKey('composer-activity-pill'), findsNothing);
      expect(byKey('chat-header-session-bar'), findsNothing);
      await tester.longPress(byKey('chat-msg-grp-msg-1'));
      await pumpFrames(tester, frames: 8);
      expect(byKey('chat-msg-action-copy'), findsOneWidget);
      expect(byKey('chat-msg-action-create-side-chat'), findsNothing);
      await disposeApp(tester, controller);

      // 1:1 robot chat with 0 side chats & 0 tasks -> NO left add button, NO activity capsule, NO header session bar!
      final c2 = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final b2 = _FakeSpec023Backend(controller: c2);
      c2.applyMessages(_dmChannelId, <ChatMessage>[
        const ChatMessage(
          id: 'dm-bot-msg-1',
          conversationId: _dmChannelId,
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('三家供应商的最新年度报价已经整理完毕，建议优先复核 A 方案'),
        ),
      ]);
      LiveBackendService.attach(c2, b2);
      addTearDown(b2.dispose);
      final drafts = ChatDraftStore();

      await pumpScreen(tester, c2, ChatScreen(conversationId: _dmChannelId, draftStore: drafts));
      expect(byKey('composer-side-chats-toggle'), findsNothing);
      expect(byKey('composer-side-chats-create'), findsNothing);
      expect(byKey('composer-activity-pill'), findsNothing);
      expect(byKey('composer-activity-popover'), findsNothing);
      expect(byKey('chat-header-session-bar'), findsNothing);
      expectGlassBudget(tester);

      // Type a draft in primary DM before branching into a temporary session.
      await tester.enterText(_composerInput, '主私聊未发草稿');
      await tester.pump();

      // Long-press a message -> action sheet offers "创建临时会话" -> creates & opens temporary session with quoted reply!
      await tester.longPress(byKey('chat-msg-dm-bot-msg-1'));
      await pumpFrames(tester, frames: 8);
      expect(byKey('chat-msg-action-create-side-chat'), findsOneWidget);
      expect(find.text('创建临时会话'), findsOneWidget);
      await tapAndPump(tester, byKey('chat-msg-action-create-side-chat'), frames: 8);

      final createReq = b2.requests.where((r) => r.method == 'POST' && r.apiPath.endsWith('/side-chats')).last;
      expect(createReq.body?['name'], '三家供应商的最新年度报价已经整理完毕…');
      expect(byKey('composer-activity-popover'), findsNothing);
      expect(byKey('chat-header-return-primary'), findsOneWidget);
      expect(byKey('composer-quote-bar'), findsOneWidget);
      // Composer is now on the new temporary session -> independent empty text draft with quoted reply!
      expect(_composerText(tester), isEmpty);

      // Right-aligned activity capsule now appears (1 temporary session), with NO text labels inside the pill!
      expect(byKey('composer-activity-pill'), findsOneWidget);
      expect(byKey('composer-activity-side-chat-count'), findsOneWidget);
      expect(byKey('composer-activity-task-count'), findsNothing);
      expect(find.descendant(of: byKey('composer-activity-pill'), matching: find.text('临时会话')), findsNothing);
      expect(find.descendant(of: byKey('composer-activity-pill'), matching: find.text('并行任务')), findsNothing);
      expect(find.descendant(of: byKey('composer-activity-side-chat-count'), matching: find.text('1')), findsOneWidget);
      // Verify capsule is positioned on the right half above the composer.
      final pillRect = tester.getRect(byKey('composer-activity-pill'));
      final composerRect = tester.getRect(byKey('chat-composer-surface'));
      expect(pillRect.center.dx, greaterThan(composerRect.center.dx));
      expect(pillRect.bottom, lessThanOrEqualTo(composerRect.top + 1));

      // Type temporary session draft, return via header one-tap button -> primary draft intact!
      await tester.enterText(_composerInput, '临时会话草稿');
      await tester.pump();
      await tapAndPump(tester, byKey('chat-header-return-primary'));
      expect(byKey('chat-header-return-primary'), findsNothing);
      expect(byKey('chat-header-session-bar'), findsNothing);
      expect(_composerText(tester), '主私聊未发草稿');

      // Expand & collapse right-aligned activity capsule -> local-only, MUST NOT call PATCH isOpen or send messages!
      final reqCountBeforeExpand = b2.requests.length;
      final msgCountBeforeExpand = c2.messagesFor(_dmChannelId).length;
      await tapAndPump(tester, byKey('composer-activity-pill'));
      expect(byKey('composer-activity-popover'), findsOneWidget);
      expect(byKey('composer-side-chat-option-primary'), findsOneWidget);
      expect(b2.requests.length, reqCountBeforeExpand);
      expect(c2.messagesFor(_dmChannelId).length, msgCountBeforeExpand);

      // Tapping outside backdrop collapses popover without mutating isOpen or draft.
      await tester.tapAt(const Offset(100, 220));
      await pumpFrames(tester, frames: 4);
      expect(byKey('composer-activity-popover'), findsNothing);
      expect(_composerText(tester), '主私聊未发草稿');
      expect(b2.requests.where((r) => r.method == 'PATCH'), isEmpty);

      // Switch back via upward activity popover -> restores temporary session draft & auto-collapses!
      final createdSideChatId = c2.sideChatsFor(_botId).first.channelId;
      await tapAndPump(tester, byKey('composer-activity-pill'));
      expect(byKey('composer-activity-popover'), findsOneWidget);
      await tapAndPump(tester, byKey('composer-side-chat-option-$createdSideChatId'));
      expect(byKey('composer-activity-popover'), findsNothing);
      expect(_composerText(tester), '临时会话草稿');
      expect(drafts.read('bot:$_botId').text, '主私聊未发草稿');
      expect(drafts.read('channel:$createdSideChatId').text, '临时会话草稿');

      expect(tester.takeException(), isNull);
      await disposeApp(tester, c2);
    });

    testWidgets(
        'centers jump-to-bottom alongside right-aligned icon-only activity capsule, handles keyboard/compact layout, task sheet actions, delete/clear, and non-auto-expanding events',
        (tester) async {
      // Compact viewport with virtual keyboard open
      useViewport(tester, logical: const Size(360, 720));
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final backend = _FakeSpec023Backend(controller: controller);
      backend.seedTask(
        id: 't-done',
        title: '竞品价格调研',
        status: 'completed',
        hasUnreadResult: true,
        resultSummary: '已完成三家对比，平均单价 \$120/年。',
        messages: <Map<String, dynamic>>[
          <String, dynamic>{
            'id': 'm-consumed',
            'subagentId': 'sub-t-done',
            'taskId': 't-done',
            'senderKind': 'user_steer',
            'clientId': 'c-1',
            'sequence': 1,
            'content': '补充关注年付折扣',
            'consumedAt': '2026-12-30T10:02:00Z',
            'createdAt': '2026-12-30T10:01:00Z',
          },
        ],
      );
      backend.seedTask(
        id: 't-approval',
        title: '发送询价邮件',
        status: 'waiting_approval',
        pendingApprovalId: 'appr-1',
      );
      for (var i = 1; i <= 6; i++) {
        backend.seedSideChat(channelId: 'sc-$i', name: '临时会话 #$i', unreadCount: i == 1 ? 1 : 0);
      }
      // Seed enough messages to scroll up and trigger centered `chat-jump-bottom`.
      controller.applyMessages(_dmChannelId, <ChatMessage>[
        for (var i = 0; i < 30; i++)
          ChatMessage(
            id: 'hist-$i',
            conversationId: _dmChannelId,
            role: i.isEven ? ChatRole.user : ChatRole.assistant,
            kind: ChatBlockKind.text,
            text: LocalizedText.same('历史消息 #$i 用于触发滚动与回到底部按钮'),
          ),
      ]);
      LiveBackendService.attach(controller, backend);
      addTearDown(backend.dispose);
      final drafts = ChatDraftStore();

      await pumpScreen(tester, controller, ChatScreen(conversationId: _dmChannelId, draftStore: drafts));
      await tester.enterText(_composerInput, '主私聊保留草稿');
      await tester.pump();

      // Scroll up to reveal centered `chat-jump-bottom` alongside right-aligned compact icon-only activity capsule.
      await tester.drag(byKey('chat-thread'), const Offset(0, 600));
      await pumpFrames(tester, frames: 6);
      expect(byKey('chat-jump-bottom'), findsOneWidget);
      expect(byKey('composer-activity-pill'), findsOneWidget);
      expect(byKey('composer-activity-task-count'), findsOneWidget);
      expect(byKey('composer-activity-side-chat-count'), findsOneWidget);
      // Mobile capsule MUST NOT show text labels ("并行任务" / "临时会话") — only icons, dots, and numbers.
      expect(find.descendant(of: byKey('composer-activity-pill'), matching: find.text('并行任务')), findsNothing);
      expect(find.descendant(of: byKey('composer-activity-pill'), matching: find.text('临时会话')), findsNothing);
      expect(find.descendant(of: byKey('composer-activity-task-count'), matching: find.text('1')), findsOneWidget);
      expect(find.descendant(of: byKey('composer-activity-side-chat-count'), matching: find.text('6')), findsOneWidget);

      // Verify `chat-jump-bottom` is horizontally centered and `composer-activity-pill` is on the right without overlapping.
      final jumpRect = tester.getRect(byKey('chat-jump-bottom'));
      final pillRect = tester.getRect(byKey('composer-activity-pill'));
      expect(jumpRect.center.dx, closeTo(180.0, 2.0));
      expect(pillRect.left, greaterThanOrEqualTo(jumpRect.right - 1.0));
      expectGlassBudget(tester);

      // Simulate open keyboard (300 logical px) and expand upward popover -> stays bounded & scrollable without overflow.
      tester.view.viewInsets = const FakeViewPadding(bottom: 300 * 3);
      await pumpFrames(tester, frames: 4);
      await tapAndPump(tester, byKey('composer-activity-pill'));
      expect(byKey('composer-activity-popover'), findsOneWidget);
      expect(byKey('composer-activity-scroll'), findsOneWidget);
      expect(byKey('composer-task-chip-t-done'), findsOneWidget);
      expect(byKey('composer-task-chip-t-approval'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await tapAndPump(tester, byKey('composer-activity-pill'));
      expect(byKey('composer-activity-popover'), findsNothing);
      tester.view.viewInsets = FakeViewPadding.zero;
      await pumpFrames(tester, frames: 4);

      // Incoming cross-device events MUST refresh data WITHOUT auto-expanding the popover or losing primary draft!
      backend.seedSideChat(channelId: 'sc-remote', name: '桌面端新建会话', unreadCount: 3);
      backend.handleProjectionDelta(ffi_types.ProjectionDelta(
        syncState: ffi_types.SyncState.streamingSse,
        cursor: PlatformInt64Util.from(101),
        topic: 'side_chat.created',
        entityId: 'sc-remote',
        payloadJson: jsonEncode(<String, Object?>{'botId': _botId, 'channelId': 'sc-remote'}),
      ));
      backend.handleProjectionDelta(ffi_types.ProjectionDelta(
        syncState: ffi_types.SyncState.streamingSse,
        cursor: PlatformInt64Util.from(102),
        topic: 'bot_task.updated',
        entityId: 't-done',
        payloadJson: jsonEncode(<String, Object?>{'botId': _botId, 'taskId': 't-done', 'status': 'completed'}),
      ));
      await pumpFrames(tester, frames: 6);
      expect(byKey('composer-activity-popover'), findsNothing);
      expect(controller.sideChatsFor(_botId).any((sc) => sc.channelId == 'sc-remote'), isTrue);
      expect(_composerText(tester), '主私聊保留草稿');

      // Open activity popover and tap completed unread task -> opens Targeted Task Bottom Sheet, auto-calls POST .../view!
      await tapAndPump(tester, byKey('composer-activity-pill'));
      await tapAndPump(tester, byKey('composer-task-chip-t-done'), frames: 8);
      expect(byKey('composer-activity-popover'), findsNothing);
      expect(byKey('parallel-task-sheet-t-done'), findsOneWidget);
      expect(backend.requests.any((r) => r.method == 'POST' && r.apiPath.endsWith('/tasks/t-done/view')), isTrue);
      expect(byKey('task-sheet-result-summary'), findsOneWidget);
      expect(find.text('已消费'), findsOneWidget);

      // Type targeted task draft (`task:t-done`) -> primary DM draft (`bot:bot-researcher`) remains untouched!
      final taskInput = find.descendant(of: byKey('task-sheet-input'), matching: find.byType(EditableText));
      await tester.enterText(taskInput, '请再补一列三年总价');
      await tester.pump();
      expect(drafts.read('task:t-done').text, '请再补一列三年总价');
      expect(drafts.read('bot:$_botId').text, '主私聊保留草稿');

      // Explicit `带回对话` calls POST .../share
      await tapAndPump(tester, byKey('task-sheet-share-btn'));
      expect(backend.requests.any((r) => r.method == 'POST' && r.apiPath.endsWith('/tasks/t-done/share')), isTrue);

      // Send targeted steer -> calls POST .../messages, clears task draft only
      await tapAndPump(tester, byKey('task-sheet-send-btn'));
      expect(backend.requests.any((r) => r.method == 'POST' && r.apiPath.endsWith('/tasks/t-done/messages')), isTrue);
      expect(drafts.read('task:t-done').isEmpty, isTrue);
      expect(drafts.read('bot:$_botId').text, '主私聊保留草稿');
      expect(find.text('排队中'), findsWidgets);

      // Close sheet, reopen popover, and open waiting_approval task -> verify approval jump & stop button
      await tapAndPump(tester, byKey('task-sheet-close'));
      await tapAndPump(tester, byKey('composer-activity-pill'));
      await tapAndPump(tester, byKey('composer-task-chip-t-approval'), frames: 8);
      expect(byKey('task-sheet-approval-jump'), findsOneWidget);
      expect(byKey('task-sheet-stop-btn'), findsOneWidget);
      await tapAndPump(tester, byKey('task-sheet-stop-btn'));
      expect(backend.requests.any((r) => r.method == 'POST' && r.apiPath.endsWith('/tasks/t-approval/stop')), isTrue);
      await tapAndPump(tester, byKey('task-sheet-close'));

      // Reopen popover and verify finished task deletion (`composer-tasks-clear-btn`).
      await tapAndPump(tester, byKey('composer-activity-pill'));
      expect(byKey('composer-tasks-clear-btn'), findsOneWidget);
      await tapAndPump(tester, byKey('composer-tasks-clear-btn'));
      expect(backend.requests.any((r) => r.method == 'DELETE' && r.apiPath.endsWith('/tasks')), isTrue);
      await tapAndPump(tester, byKey('composer-activity-pill'));

      // Legacy 404 hides both activity capsule & header session bar cleanly.
      controller.setTasksUnsupported(true);
      controller.setSideChatsUnsupported(true);
      await pumpFrames(tester, frames: 4);
      expect(byKey('composer-activity-pill'), findsNothing);
      expect(byKey('chat-header-session-bar'), findsNothing);
      expect(_composerText(tester), '主私聊保留草稿');

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets(
        'filters parallel tasks to 8-hour window on ChatScreen and BotDetailsScreen and auto-hides expired finished tasks',
        (tester) async {
      var fakeNow = DateTime.utc(2027, 1, 2, 12, 0, 0);
      debugParallelTaskNowOverride = () => fakeNow;
      addTearDown(() => debugParallelTaskNowOverride = null);

      useViewport(tester, logical: kTallViewport);
      final controller = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final backend = _FakeSpec023Backend(controller: controller);
      backend.seedTask(
        id: 't-old-done',
        title: '9小时前已完成',
        status: 'completed',
        hasUnreadResult: true,
        createdAt: fakeNow.subtract(const Duration(hours: 10)),
        updatedAt: fakeNow.subtract(const Duration(hours: 9)),
        completedAt: fakeNow.subtract(const Duration(hours: 9)),
      );
      backend.seedTask(
        id: 't-old-boundary',
        title: '满8小时已失败',
        status: 'failed',
        createdAt: fakeNow.subtract(const Duration(hours: 9)),
        updatedAt: fakeNow.subtract(const Duration(hours: 8)),
        completedAt: fakeNow.subtract(const Duration(hours: 8)),
      );
      backend.seedTask(
        id: 't-recent-expiring',
        title: '即将满8小时',
        status: 'completed',
        createdAt: fakeNow.subtract(const Duration(hours: 8)),
        updatedAt: fakeNow.subtract(const Duration(hours: 7, minutes: 59, seconds: 55)),
        completedAt: fakeNow.subtract(const Duration(hours: 7, minutes: 59, seconds: 55)),
      );
      backend.seedTask(
        id: 't-old-waiting',
        title: '超时仍待审批',
        status: 'waiting_approval',
        createdAt: fakeNow.subtract(const Duration(hours: 12)),
        updatedAt: fakeNow.subtract(const Duration(hours: 11)),
      );
      LiveBackendService.attach(controller, backend);
      addTearDown(backend.dispose);

      // Verify BotDetailsScreen only renders tasks within 8h + active tasks.
      await pumpRoute(tester, controller, AppRoutes.botDetailsPath(_botId));
      expect(byKey('bot-details-parallel-task-t-recent-expiring'), findsOneWidget);
      expect(byKey('bot-details-parallel-task-t-old-waiting'), findsOneWidget);
      expect(byKey('bot-details-parallel-task-t-old-done'), findsNothing);
      expect(byKey('bot-details-parallel-task-t-old-boundary'), findsNothing);
      await disposeApp(tester, controller);

      // Verify ChatScreen activity capsule hides expired finished tasks and auto-hides once 8h elapses.
      final c2 = makeController()..setConnectionMode(ConnectionMode.liveBackend);
      final b2 = _FakeSpec023Backend(controller: c2);
      b2.seedTask(
        id: 't-old-only',
        title: '10小时前已完成',
        status: 'completed',
        hasUnreadResult: true,
        createdAt: fakeNow.subtract(const Duration(hours: 11)),
        updatedAt: fakeNow.subtract(const Duration(hours: 10)),
        completedAt: fakeNow.subtract(const Duration(hours: 10)),
      );
      b2.seedTask(
        id: 't-soon',
        title: '5秒后满8小时',
        status: 'completed',
        createdAt: fakeNow.subtract(const Duration(hours: 8)),
        updatedAt: fakeNow.subtract(const Duration(hours: 7, minutes: 59, seconds: 55)),
        completedAt: fakeNow.subtract(const Duration(hours: 7, minutes: 59, seconds: 55)),
      );
      LiveBackendService.attach(c2, b2);
      addTearDown(b2.dispose);

      await pumpScreen(tester, c2, const ChatScreen(conversationId: _dmChannelId));
      expect(byKey('composer-activity-pill'), findsOneWidget);
      expect(find.descendant(of: byKey('composer-activity-task-count'), matching: find.text('1')), findsOneWidget);

      await tapAndPump(tester, byKey('composer-activity-pill'));
      expect(byKey('composer-task-chip-t-soon'), findsOneWidget);
      expect(byKey('composer-task-chip-t-old-only'), findsNothing);

      // Advance clock past 8 hours -> timer fires and automatically hides the task & capsule.
      fakeNow = fakeNow.add(const Duration(seconds: 6));
      await tester.pump(const Duration(seconds: 6));
      await tester.pump();
      expect(byKey('composer-activity-popover'), findsNothing);
      expect(byKey('composer-activity-pill'), findsNothing);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, c2);
    });
  });
}
