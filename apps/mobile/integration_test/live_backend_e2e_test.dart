import 'dart:io';

import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

/// Full Live-Backend E2E test verifying `LiveBackendService` + `FfiSignInDelegate`
/// + `AppController` against a real ephemeral PG17 + `botseat-daemon --role all`.
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  const serverUrl = String.fromEnvironment('STAGE1_SERVER_URL');
  const username = String.fromEnvironment('STAGE1_USERNAME', defaultValue: 'stage1_owner');
  const password = String.fromEnvironment('STAGE1_PASSWORD', defaultValue: 'Stage1Pass!2026');
  const channelId = String.fromEnvironment('STAGE1_CHANNEL_ID');

  testWidgets('Live Backend E2E: probe -> FfiSignInDelegate -> bootstrap -> live send -> history', (
    tester,
  ) async {
    final effectiveServer =
        serverUrl.isNotEmpty ? serverUrl : (Platform.environment['STAGE1_SERVER_URL'] ?? '');
    expect(effectiveServer, isNotEmpty, reason: 'Pass STAGE1_SERVER_URL');

    final controller = AppController(signedIn: false);
    final live = LiveBackendService(controller: controller);
    LiveBackendService.attach(controller, live);
    addTearDown(() async {
      await live.signOutActive(wipeLocal: true);
      live.dispose();
      controller.dispose();
    });

    final delegate = FfiSignInDelegate(live);

    // 1. Real server probe (`GET /api/v0/auth/config`)
    final probe = await delegate.probe(effectiveServer, enterprise: false);
    expect(probe.ok, isTrue, reason: 'Probe failed: ${probe.error}');

    // 2. Real sign-in + bootstrap + SSE start
    final signInRes = await delegate.signIn(
      url: effectiveServer,
      username: username,
      password: password,
      enterprise: false,
    );
    expect(signInRes.error, isNull, reason: 'Sign-in failed: ${signInRes.error}');
    expect(signInRes.user, isNotNull);
    expect(controller.connectionMode, ConnectionMode.liveBackend);
    expect(controller.conversations, isNotEmpty);

    // 3. Pick channel and send a real message via Rust Core durable outbox
    final targetChannel = channelId.isNotEmpty ? channelId : controller.conversations.first.id;
    const msgText = 'Hello real PG17 backend from Flutter Liquid Glass!';
    final outboxEntry = await live.sendLiveMessage(
      channelId: targetChannel,
      text: msgText,
    );
    expect(outboxEntry, isNotNull);

    // 4. Reload history from `GET /api/v0/channels/{id}/history` and confirm persistence
    await live.loadChannelHistory(targetChannel);
    final history = controller.messagesFor(targetChannel);
    expect(
      history.any((m) => m.text.zh.contains(msgText)),
      isTrue,
      reason: 'Expected sent message in real server history (${history.length} msgs)',
    );
  });
}
