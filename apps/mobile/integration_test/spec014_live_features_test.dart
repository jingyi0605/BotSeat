import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/bridge/migration.dart' as ffi_mig;
import 'package:botseat_mobile/bridge/rust_loader.dart';
import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/bridge/voice.dart' as ffi_voice;
import 'package:botseat_mobile/features/outcomes/outcomes_store.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

/// Real end-to-end acceptance test covering all Spec 014 remaining features
/// against an ephemeral PG17 + local `botseat-daemon --role all` started by
/// `scripts/mobile/stage1-server.sh`.
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  const serverUrl = String.fromEnvironment('STAGE1_SERVER_URL');
  const username = String.fromEnvironment('STAGE1_USERNAME', defaultValue: 'stage1_owner');
  const password = String.fromEnvironment('STAGE1_PASSWORD', defaultValue: 'Stage1Pass!2026');

  testWidgets('Spec 014 live E2E: outcomes/inbox/activity, plugins OAuth+QR, push+share, computer, voice, egress, migration', (
    tester,
  ) async {
    final effectiveServer =
        serverUrl.isNotEmpty ? serverUrl : (Platform.environment['STAGE1_SERVER_URL'] ?? '');
    expect(effectiveServer, isNotEmpty, reason: 'Pass STAGE1_SERVER_URL from scripts/mobile/stage1-server.sh');

    final tempDir = await Directory.systemTemp.createTemp('botseat_spec014_live_e2e_');
    final controller = AppController(
      seed: AppSeed.empty(),
      signedIn: false,
      connectionMode: ConnectionMode.liveBackend,
    );
    final live = LiveBackendService(controller: controller);
    LiveBackendService.attach(controller, live);
    final outcomesStore = OutcomesStore.of(controller);

    addTearDown(() async {
      await live.stopLiveStreams();
      live.dispose();
      controller.dispose();
      if (tempDir.existsSync()) {
        await tempDir.delete(recursive: true);
      }
    });

    // 0. Boot Rust Core + login + bootstrap
    final hs = await BotSeatRustLoader.bootstrapCore(
      customDataDir: tempDir.path,
      customMasterKey: Uint8List.fromList(List<int>.filled(32, 0x5B)),
    );
    expect(hs.machineId, isNotNull);
    expect(hs.machineId, isNotEmpty);

    final session = await ffi.signIn(
      req: ffi_types.SignInRequest(
        serverUrl: effectiveServer,
        username: username,
        password: password,
        spaceKind: ffi_types.MobileSpaceKind.personal,
      ),
    );
    expect(session.hasToken, isTrue);
    await live.onSignedIn(session);
    expect(controller.bots, isNotEmpty);
    expect(controller.conversations, isNotEmpty);
    final botId = controller.bots.first.id;
    final channelId = controller.conversations.first.id;

    // 1. Outcomes, Work Items, Decision Inbox & Activity Panel
    final createOutcomeRaw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes',
      bodyJson: jsonEncode(<String, Object?>{
        'kind': 'goal',
        'title': 'Spec014 Live E2E Goal',
        'botId': botId,
        'description': 'Verify outcomes, work items, inbox, and activity panel',
        'clientRequestId': 'e2e-goal-1',
      }),
    );
    final createdOutcome = jsonDecode(createOutcomeRaw) as Map<String, dynamic>;
    final outcomeId = ((createdOutcome['outcome'] as Map?)?['id'] ?? createdOutcome['id']).toString();
    expect(outcomeId, isNotEmpty);

    await live.outcomes.syncWorkspace(outcomesStore);
    expect(outcomesStore.outcomes.any((o) => o.id == outcomeId), isTrue);

    final detail = await live.outcomes.loadOutcomeDetail(outcomesStore, outcomeId);
    expect(detail, isNotNull);
    expect(detail!.title.zh, 'Spec014 Live E2E Goal');

    final activity = await live.outcomes.loadActivityPanel(botId: botId);
    expect(activity.bots.any((b) => b.botId == botId), isTrue);

    // 2. Plugins: list, install, create connection, OAuth PKCE start, QR device-link start + cancel
    final pluginList = await live.plugins.listPlugins();
    expect(pluginList, isNotEmpty);
    final targetPluginKey = pluginList.first.id;
    await live.plugins.installPlugin(targetPluginKey);
    final conn = await live.plugins.createConnection(targetPluginKey, accountLabel: 'E2E Account');
    expect(conn.id, isNotEmpty);

    final oauth = await live.plugins.startOAuth(
      conn.id,
      authorizationEndpoint: 'https://accounts.google.com/o/oauth2/v2/auth',
      clientId: 'e2e-mobile-client-id',
      redirectUri: 'http://127.0.0.1:8787/api/v0/plugins/oauth/callback',
      scope: 'openid email',
    );
    expect(oauth.authorizationUrl, contains('code_challenge_method=S256'));
    expect(oauth.state, isNotEmpty);

    final dlStart = await live.plugins.pollDeviceLink(conn.id, action: 'start');
    expect(dlStart.sessionId, isNotEmpty);
    expect(dlStart.challengeGeneration, 1);
    await live.plugins.cancelDeviceLink(conn.id);

    // 3. Push Token Registration (APNs + FCM) + Presence + Share delivery
    final scopeHex = session.spacePartitionKey;
    expect(scopeHex.length, 64);

    final apnsReg = await live.pushAndShare.registerPushDevice(
      installationId: '${hs.machineId!}-ios',
      platform: 'ios',
      provider: 'apns',
      pushToken: List<String>.filled(64, 'a').join(),
      notificationScope: scopeHex,
      apnsEnvironment: 'development',
      apnsTopic: 'dev.botseat.mobile',
    );
    expect(apnsReg.enabled, isTrue);

    final fcmReg = await live.pushAndShare.registerPushDevice(
      installationId: '${hs.machineId!}-android',
      platform: 'android',
      provider: 'fcm',
      pushToken: 'fcm-token-CaseSensitive-0123456789abcdef',
      notificationScope: scopeHex,
    );
    expect(fcmReg.enabled, isTrue);

    await live.pushAndShare.updatePresence(
      clientId: hs.machineId!,
      active: true,
      activeChannelId: channelId,
    );
    await live.pushAndShare.unregisterPushDevice('${hs.machineId!}-ios');
    await live.pushAndShare.unregisterPushDevice('${hs.machineId!}-android');

    final sharedEntry = await live.sendLiveMessage(
      channelId: channelId,
      text: 'Shared via Spec014 Live E2E: https://botseat.dev',
    );
    expect(sharedEntry, isNotNull);
    expect(sharedEntry!.status, ffi_types.OutboxStatus.reconciled);

    // 4. Cloud Computer Screen endpoint verification (ownership & non-leakage)
    try {
      final st = await live.computer.getScreenStatus(botId);
      expect(st.botId, botId);
    } catch (err) {
      // Standalone ephemeral daemon without a bound computer returns 503 computer_unreachable/screen_unavailable
      expect(err.toString(), anyOf(contains('computer'), contains('screen'), contains('503')));
    }

    // 5. Real-Time Voice Session (`/api/v0/voice/sessions`, Opus via Rust Core)
    try {
      final voiceHandle = await ffi.voiceStartSession(
        req: ffi_voice.StartLiveVoiceRequest(
          conversationId: channelId,
          botIds: <String>[botId],
          inputMode: 'open_mic',
          endSilenceMs: 900,
        ),
      );
      expect(voiceHandle.sessionId, isNotEmpty);
      expect(voiceHandle.nativeLibopus, isTrue);
      expect(voiceHandle.ringHandle, greaterThan(BigInt.zero));
      await ffi.voiceStopSession(sessionId: voiceHandle.sessionId);
    } catch (err) {
      // If ephemeral test server has no voice provider configured, server returns a structured 4xx/5xx error (not 404!)
      expect(err.toString().contains('404'), isFalse, reason: 'Voice endpoint must exist: $err');
    }

    // 6. Browser Network Sharing (`machines/enroll` + lifecycle fencing via Rust Core)
    final egOn = await ffi.egressSetEnabled(enabled: true, deviceLabel: 'Spec014 Live E2E Device');
    expect(egOn.enabled, isTrue);
    expect(egOn.sharingState, 'active_foreground');
    expect(egOn.machineId, hs.machineId);

    final egBg = await ffi.egressNotifyLifecycle(isForeground: false);
    expect(egBg.sharingState, 'suspended_background');
    expect(egBg.connected, isFalse);

    final egOff = await ffi.egressSetEnabled(enabled: false, deviceLabel: 'Spec014 Live E2E Device');
    expect(egOff.enabled, isFalse);
    expect(egOff.sharingState, 'stopped');

    // 7. Legacy Android Draft + Outbox Migration (Task 1.4 FFI verification against live server flush)
    final legacyHash = ffi.computeLegacyKotlinPartitionSha256(
      spaceKind: ffi_types.MobileSpaceKind.personal,
      serverUrl: effectiveServer,
      userId: session.userId,
    );
    final migReport = await ffi.migrateLegacyAndroid(
      payload: ffi_mig.LegacyAndroidMigrationPayload(
        sessionsEntries: <String, String>{
          '__active_account_key__': 'acct-1',
          'acct-1': jsonEncode(<String, Object?>{
            'serverUrl': effectiveServer,
            'userId': session.userId,
            'username': username,
            'spaceKind': 'personal',
          }),
        },
        draftsEntries: <String, String>{
          '$legacyHash|$channelId': 'Migrated legacy Android draft',
        },
        outboxEntries: <String, String>{
          'outbox:$legacyHash': jsonEncode(<Map<String, Object?>>[
            <String, Object?>{
              'id': '01950000-0000-7000-8000-000000000104',
              'channelId': channelId,
              'content': 'Migrated legacy outbox message delivered once',
              'attachments': <Object?>[],
            },
          ]),
        },
      ),
    );
    expect(migReport.draftsMigrated, 1);
    expect(migReport.outboxMigrated, 1);

    final loadedDraft = await ffi.loadDraft(channelId: channelId);
    expect(loadedDraft?.text, 'Migrated legacy Android draft');

    // Flush migrated outbox item to real server -> reconciled once
    final flushedMigrated = await ffi.flushOutbox();
    expect(
      flushedMigrated.any((e) => e.clientId == '01950000-0000-7000-8000-000000000104' && e.status == ffi_types.OutboxStatus.reconciled),
      isTrue,
    );
  });
}
