import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/features/directory/directory_screen.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart' show PlatformInt64Util;
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

class _RecordedCall {
  const _RecordedCall(this.method, this.apiPath, this.bodyJson);

  final String method;
  final String apiPath;
  final String? bodyJson;
}

class _FakeUnreadAndHistoryBackend extends LiveBackendService {
  _FakeUnreadAndHistoryBackend({required super.controller});

  final List<_RecordedCall> calls = <_RecordedCall>[];
  Map<String, Map<String, Object?>> unreadByChannel = <String, Map<String, Object?>>{};
  Map<String, List<Map<String, Object?>>> historyByChannel = <String, List<Map<String, Object?>>>{};
  Completer<void>? nextUnreadGate;

  @override
  Future<String> apiRequest({
    required String method,
    required String apiPath,
    String? bodyJson,
  }) async {
    calls.add(_RecordedCall(method, apiPath, bodyJson));
    if (method == 'GET' && apiPath == '/api/v0/notification-state?unreadOnly=true') {
      final gate = nextUnreadGate;
      if (gate != null) {
        nextUnreadGate = null;
        await gate.future;
      }
      return jsonEncode(<String, Object?>{
        'cursor': '100',
        'unreadByChannel': unreadByChannel,
      });
    }
    if (method == 'POST' && apiPath.endsWith('/read')) {
      final segs = Uri.parse(apiPath).pathSegments;
      final cid = segs.length >= 4 ? segs[3] : '';
      unreadByChannel.remove(cid);
      return jsonEncode(<String, Object?>{'ok': true});
    }
    if (method == 'GET' && apiPath.contains('/history')) {
      final segs = Uri.parse(apiPath).pathSegments;
      final cid = segs.length >= 4 ? segs[3] : '';
      return jsonEncode(<String, Object?>{
        'messages': historyByChannel[cid] ?? const <Object>[],
      });
    }
    return jsonEncode(<String, Object?>{});
  }
}

ffi_types.BootstrapSnapshot _snapshotFromJson(Map<String, Object?> root) {
  return ffi_types.BootstrapSnapshot(
    spacePartitionKey: 'personal:test',
    cursor: PlatformInt64Util.from(42),
    userId: 'u-1',
    username: 'owner',
    spaceKind: ffi_types.MobileSpaceKind.personal,
    botCount: 2,
    channelCount: 2,
    channels: const <ffi_types.ChannelSummary>[],
    rawJson: jsonEncode(root),
  );
}

ffi_types.ProjectionDelta _delta(String topic, {String? entityId, Map<String, Object?> payload = const {}}) {
  return ffi_types.ProjectionDelta(
    cursor: PlatformInt64Util.from(101),
    topic: topic,
    entityId: entityId,
    payloadJson: jsonEncode(payload),
    syncState: ffi_types.SyncState.streamingSse,
  );
}

String _expectedTodayHhMm(DateTime localDt) =>
    '${localDt.hour.toString().padLeft(2, '0')}:${localDt.minute.toString().padLeft(2, '0')}';

void main() {
  test('bootstrap uses latestMessages.createdAt instead of stale channel.updatedAt and preserves unread', () async {
    final controller = AppController(
      seed: AppSeed.empty(),
      signedIn: true,
      connectionMode: ConnectionMode.liveBackend,
    );
    final backend = _FakeUnreadAndHistoryBackend(controller: controller);
    addTearDown(() {
      backend.dispose();
      controller.dispose();
    });

    final now = DateTime.now();
    final todayMsgLocal = DateTime(now.year, now.month, now.day, 9, 35);
    final todayMsgIso = todayMsgLocal.toUtc().toIso8601String();
    final staleChannelIso = DateTime(2026, 12, 28, 12, 0).toUtc().toIso8601String();

    final snap = _snapshotFromJson(<String, Object?>{
      'workspace': <String, Object?>{'userId': 'u-1', 'username': 'owner'},
      'bots': <Object?>[
        <String, Object?>{'id': 'bot-a', 'name': '小助', 'dmChannelId': 'ch-a'},
        <String, Object?>{'id': 'bot-b', 'name': '静默', 'dmChannelId': 'ch-b'},
      ],
      'channels': <Object?>[
        // An orphan/foreign "Bot DM" channel appearing before the primary bot's real
        // dmChannelId must be ignored rather than hijacking bots.first.
        <String, Object?>{'id': 'ch-orphan-bot-dm', 'kind': 'bot_dm', 'name': 'Bot DM', 'updatedAt': staleChannelIso},
        // Primary bot_dm channels often carry the default DB name "Bot DM";
        // bootstrap must display the bot's actual name instead of "Bot DM".
        <String, Object?>{'id': 'ch-a', 'kind': 'bot_dm', 'name': 'Bot DM', 'updatedAt': staleChannelIso},
        <String, Object?>{'id': 'ch-b', 'kind': 'bot_dm', 'name': '静默', 'updatedAt': staleChannelIso},
      ],
      'latestMessages': <Object?>[
        <String, Object?>{
          'id': 'm-today',
          'sequence': '12',
          'channelId': 'ch-a',
          'senderKind': 'assistant',
          'content': '今天刚发的最新回复',
          'createdAt': todayMsgIso,
        },
      ],
      'activeRuns': const <Object>[],
    });

    backend.applyBootstrapSnapshotForTest(snap);

    expect(controller.conversationById('ch-orphan-bot-dm'), isNull);
    expect(controller.conversationForBot('bot-a')?.id, 'ch-a');
    final convA = controller.conversationById('ch-a')!;
    final convB = controller.conversationById('ch-b')!;
    expect(convA.title.zh, '小助');
    expect(convB.title.zh, '静默');
    expect(convA.timeLabel.zh, _expectedTodayHhMm(todayMsgLocal));
    expect(convA.lastMessage.zh, '今天刚发的最新回复');
    // Channel without messages falls back to channel.updatedAt.
    expect(convB.timeLabel.zh, '12/28');

    // Sync server unread counts and verify a subsequent bootstrap refresh preserves them.
    backend.unreadByChannel = <String, Map<String, Object?>>{
      'ch-a': <String, Object?>{'count': 3, 'throughSequence': '12', 'throughNotificationSequence': '99'},
    };
    await backend.syncChannelUnread();
    expect(controller.conversationById('ch-a')!.unread, 3);
    expect(controller.conversationById('ch-b')!.unread, 0);

    backend.applyBootstrapSnapshotForTest(snap);
    expect(controller.conversationById('ch-a')!.unread, 3);
  });

  test('realtime message/read events, loadChannelHistory, sendMessage, and markChannelRead stay consistent', () async {
    final controller = AppController(
      seed: AppSeed.empty(),
      signedIn: true,
      connectionMode: ConnectionMode.liveBackend,
    );
    final backend = _FakeUnreadAndHistoryBackend(controller: controller);
    addTearDown(() {
      backend.dispose();
      controller.dispose();
    });

    final staleIso = DateTime(2026, 12, 28, 8, 0).toUtc().toIso8601String();
    backend.applyBootstrapSnapshotForTest(
      _snapshotFromJson(<String, Object?>{
        'workspace': <String, Object?>{'userId': 'u-1', 'username': 'owner'},
        'bots': <Object?>[
          <String, Object?>{'id': 'bot-a', 'name': '小助', 'dmChannelId': 'ch-a'},
        ],
        'channels': <Object?>[
          <String, Object?>{'id': 'ch-a', 'kind': 'bot_dm', 'name': '小助', 'updatedAt': staleIso},
        ],
        'latestMessages': const <Object>[],
        'activeRuns': const <Object>[],
      }),
    );

    final now = DateTime.now();
    final msgLocal = DateTime(now.year, now.month, now.day, 10, 15);
    final msgIso = msgLocal.toUtc().toIso8601String();

    // 1. Incoming assistant message on inactive channel updates preview, timestamp, and unread badge.
    backend.unreadByChannel = <String, Map<String, Object?>>{
      'ch-a': <String, Object?>{'count': 2, 'throughSequence': '20', 'throughNotificationSequence': '200'},
    };
    backend.handleProjectionDelta(
      _delta(
        'channel.message.created',
        entityId: 'ch-a',
        payload: <String, Object?>{
          'channelId': 'ch-a',
          'channelKind': 'bot_dm',
          'senderKind': 'assistant',
          'content': '新消息到达',
          'createdAt': msgIso,
        },
      ),
    );
    await Future<void>.delayed(Duration.zero);

    expect(controller.conversationById('ch-a')!.lastMessage.zh, '新消息到达');
    expect(controller.conversationById('ch-a')!.timeLabel.zh, _expectedTodayHhMm(msgLocal));
    expect(controller.conversationById('ch-a')!.unread, 2);

    // 2. markChannelRead clears local unread immediately and sends valid JSON body `{}`.
    await backend.markChannelRead('ch-a');
    expect(controller.conversationById('ch-a')!.unread, 0);
    final readCall = backend.calls.lastWhere((c) => c.apiPath == '/api/v0/channels/ch-a/read');
    expect(readCall.method, 'POST');
    expect(readCall.bodyJson, '{}');

    // 3. loadChannelHistory updates preview and timeLabel from the latest loaded message.
    final histLocal = DateTime(now.year, now.month, now.day, 11, 22);
    backend.historyByChannel['ch-a'] = <Map<String, Object?>>[
      <String, Object?>{
        'id': 'm-hist-1',
        'sequence': 21,
        'senderKind': 'assistant',
        'content': '历史最新消息',
        'createdAt': histLocal.toUtc().toIso8601String(),
      },
    ];
    await backend.loadChannelHistory('ch-a');
    expect(controller.conversationById('ch-a')!.lastMessage.zh, '历史最新消息');
    expect(controller.conversationById('ch-a')!.timeLabel.zh, _expectedTodayHhMm(histLocal));

    // 4. New assistant message while ch-a is active keeps unread at 0 and posts /read.
    backend.unreadByChannel = <String, Map<String, Object?>>{
      'ch-a': <String, Object?>{'count': 1, 'throughSequence': '22', 'throughNotificationSequence': '201'},
    };
    final readCallsBefore = backend.calls.where((c) => c.apiPath == '/api/v0/channels/ch-a/read').length;
    backend.handleProjectionDelta(
      _delta(
        'channel.message.created',
        entityId: 'ch-a',
        payload: <String, Object?>{
          'channelId': 'ch-a',
          'channelKind': 'bot_dm',
          'senderKind': 'assistant',
          'content': '正在看这条回复',
          'createdAt': msgIso,
        },
      ),
    );
    await Future<void>.delayed(Duration.zero);
    expect(controller.conversationById('ch-a')!.unread, 0);
    expect(backend.calls.where((c) => c.apiPath == '/api/v0/channels/ch-a/read').length, readCallsBefore + 1);

    // 5. After leaving chat, channel.read from another device clears unread count.
    backend.clearActiveChannel('ch-a');
    backend.unreadByChannel = <String, Map<String, Object?>>{
      'ch-a': <String, Object?>{'count': 4},
    };
    await backend.syncChannelUnread();
    expect(controller.conversationById('ch-a')!.unread, 4);

    backend.unreadByChannel = <String, Map<String, Object?>>{};
    backend.handleProjectionDelta(_delta('channel.read', entityId: 'ch-a', payload: <String, Object?>{'channelId': 'ch-a'}));
    await Future<void>.delayed(Duration.zero);
    expect(controller.conversationById('ch-a')!.unread, 0);

    // 6. Local sendMessage updates both lastMessage and timeLabel.
    controller.sendMessage('ch-a', '刚发出的消息');
    expect(controller.conversationById('ch-a')!.lastMessage.zh, '刚发出的消息');
    expect(controller.conversationById('ch-a')!.timeLabel.zh, matches(RegExp(r'^\d{2}:\d{2}$')));
  });

  testWidgets('DirectoryScreen renders updated today timeLabel and unread CountBadge', (tester) async {
    final controller = AppController(
      seed: AppSeed.empty(),
      signedIn: true,
      connectionMode: ConnectionMode.liveBackend,
    );
    final backend = _FakeUnreadAndHistoryBackend(controller: controller);
    LiveBackendService.attach(controller, backend);
    addTearDown(() {
      backend.dispose();
      controller.dispose();
    });

    final now = DateTime.now();
    final msgLocal = DateTime(now.year, now.month, now.day, 9, 48);
    final staleIso = DateTime(2026, 12, 28, 8, 0).toUtc().toIso8601String();

    backend.applyBootstrapSnapshotForTest(
      _snapshotFromJson(<String, Object?>{
        'workspace': <String, Object?>{'userId': 'u-1', 'username': 'owner'},
        'bots': <Object?>[
          <String, Object?>{'id': 'bot-a', 'name': '小助', 'dmChannelId': 'ch-a'},
        ],
        'channels': <Object?>[
          <String, Object?>{'id': 'ch-a', 'kind': 'bot_dm', 'name': '小助', 'updatedAt': staleIso},
        ],
        'latestMessages': <Object?>[
          <String, Object?>{
            'id': 'm-1',
            'sequence': '1',
            'channelId': 'ch-a',
            'senderKind': 'assistant',
            'content': '今天的报告已准备好',
            'createdAt': msgLocal.toUtc().toIso8601String(),
          },
        ],
        'activeRuns': const <Object>[],
      }),
    );
    backend.unreadByChannel = <String, Map<String, Object?>>{
      'ch-a': <String, Object?>{'count': 5, 'throughSequence': '1', 'throughNotificationSequence': '10'},
    };
    await backend.syncChannelUnread();

    await pumpScreen(tester, controller, const DirectoryScreen());

    expect(find.text(_expectedTodayHhMm(msgLocal)), findsOneWidget);
    expect(find.text('12/28'), findsNothing);
    expect(find.text('5'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 1));
  });

  test('in-flight syncChannelUnread overlapped with markChannelRead re-syncs so stale badge cannot stick', () async {
    final controller = AppController(
      seed: AppSeed.empty(),
      signedIn: true,
      connectionMode: ConnectionMode.liveBackend,
    );
    final backend = _FakeUnreadAndHistoryBackend(controller: controller);
    addTearDown(() {
      backend.dispose();
      controller.dispose();
    });

    final staleIso = DateTime(2026, 12, 28, 8, 0).toUtc().toIso8601String();
    backend.applyBootstrapSnapshotForTest(
      _snapshotFromJson(<String, Object?>{
        'workspace': <String, Object?>{'userId': 'u-1', 'username': 'owner'},
        'bots': <Object?>[
          <String, Object?>{'id': 'bot-a', 'name': '小助', 'dmChannelId': 'ch-a'},
        ],
        'channels': <Object?>[
          <String, Object?>{'id': 'ch-a', 'kind': 'bot_dm', 'name': '小助', 'updatedAt': staleIso},
        ],
        'latestMessages': const <Object>[],
        'activeRuns': const <Object>[],
      }),
    );

    // Start a slow unread fetch while server still has unread=3.
    backend.unreadByChannel = <String, Map<String, Object?>>{
      'ch-a': <String, Object?>{'count': 3},
    };
    final gate = Completer<void>();
    backend.nextUnreadGate = gate;
    final slowSync = backend.syncChannelUnread();

    // User opens chat and marks read while the slow fetch is still in flight.
    await backend.markChannelRead('ch-a');
    expect(controller.conversationById('ch-a')!.unread, 0);

    // Now the stale response arrives; the queued post-read sync reconciles back to 0.
    gate.complete();
    await slowSync;
    await Future<void>.delayed(Duration.zero);
    expect(controller.conversationById('ch-a')!.unread, 0);
  });
}
