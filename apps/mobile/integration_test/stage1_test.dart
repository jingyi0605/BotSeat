import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/api.dart';
import 'package:botseat_mobile/bridge/rust_loader.dart';
import 'package:botseat_mobile/bridge/types.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

/// Stage 1 real end-to-end integration test against `scripts/mobile/stage1-server.sh` (`tasks.md` 1.5).
///
/// Run with:
///   flutter test integration_test/stage1_test.dart \
///     --dart-define=STAGE1_SERVER_URL=http://127.0.0.1:18791 \
///     --dart-define=STAGE1_USERNAME=stage1_owner \
///     --dart-define=STAGE1_PASSWORD=Stage1Pass!2026 \
///     --dart-define=STAGE1_CHANNEL_ID=channel_uuid
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  const serverUrl = String.fromEnvironment('STAGE1_SERVER_URL');
  const username = String.fromEnvironment('STAGE1_USERNAME', defaultValue: 'stage1_owner');
  const password = String.fromEnvironment('STAGE1_PASSWORD', defaultValue: 'Stage1Pass!2026');
  const channelId = String.fromEnvironment('STAGE1_CHANNEL_ID');

  testWidgets('Stage 1 E2E: login -> bootstrap -> SSE -> offline outbox -> send -> reconcile', (
    tester,
  ) async {
    final effectiveServer =
        serverUrl.isNotEmpty ? serverUrl : (Platform.environment['STAGE1_SERVER_URL'] ?? '');
    final effectiveChannel =
        channelId.isNotEmpty ? channelId : (Platform.environment['STAGE1_CHANNEL_ID'] ?? '');

    expect(
      effectiveServer,
      isNotEmpty,
      reason: 'Start scripts/mobile/stage1-server.sh and pass STAGE1_SERVER_URL',
    );

    final tempDir = await Directory.systemTemp.createTemp('botseat_stage1_e2e_');
    addTearDown(() async {
      await stopSync();
      if (tempDir.existsSync()) {
        await tempDir.delete(recursive: true);
      }
    });

    // 1. Cold-start Rust Core initialization & handshake
    final hs = await BotSeatRustLoader.bootstrapCore(
      customDataDir: tempDir.path,
      customMasterKey: Uint8List.fromList(List<int>.filled(32, 0x7A)),
    );
    expect(hs.coreVersion, isNotEmpty);

    // 2. Login via POST /api/v0/auth/login
    final session = await signIn(
      req: SignInRequest(
        serverUrl: effectiveServer,
        username: username,
        password: password,
        spaceKind: MobileSpaceKind.personal,
      ),
    );
    expect(session.hasToken, isTrue);

    // 3. Bootstrap via GET /api/v0/client-bootstrap
    final snap = await bootstrapActiveSpace();
    expect(snap.channels, isNotEmpty);
    final targetChannelId =
        effectiveChannel.isNotEmpty ? effectiveChannel : snap.channels.first.id;

    // 4. Start SSE subscription
    final sseConnected = Completer<void>();
    final sawMessageEvent = Completer<ProjectionDelta>();
    final projSub = subscribeProjections().listen((delta) {
      if (delta.syncState == SyncState.streamingSse && !sseConnected.isCompleted) {
        sseConnected.complete();
      }
      if ((delta.topic.startsWith('message.') || delta.topic.startsWith('channel.message')) &&
          !sawMessageEvent.isCompleted) {
        sawMessageEvent.complete(delta);
      }
    });
    addTearDown(() => projSub.cancel());

    await startSync();
    await sseConnected.future.timeout(const Duration(seconds: 10));

    // 5. Enqueue offline message (Pending), then flush & reconcile once
    final queued = await sendMessageOptimistic(
      req: SendMessageRequest(
        channelId: targetChannelId,
        content: 'Stage 1 integration message',
        attachmentRefs: const [],
      ),
      attemptImmediateSend: false,
    );
    expect(queued.status, OutboxStatus.pending);

    final flushed = await flushOutbox();
    expect(flushed.length, 1);
    expect(flushed.first.clientId, queued.clientId);
    expect(flushed.first.status, OutboxStatus.reconciled);

    // 6. Verify real SSE stream received the server event
    final eventDelta = await sawMessageEvent.future.timeout(const Duration(seconds: 15));
    expect(eventDelta.cursor, greaterThan(snap.cursor));

    // 7. Re-calling retry on already-reconciled item is idempotent (no duplicate send)
    final idempotent = await retryOutboxItem(clientId: queued.clientId);
    expect(idempotent.status, OutboxStatus.reconciled);
  });
}
