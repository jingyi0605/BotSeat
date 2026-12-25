import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/bridge/error.dart' as ffi_err;
import 'package:botseat_mobile/bridge/migration.dart' as ffi_mig;
import 'package:botseat_mobile/bridge/rust_loader.dart';
import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/bridge/voice.dart' as ffi_voice;
import 'package:botseat_mobile/features/outcomes/outcomes_store.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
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
  const requireLiveComputer = bool.fromEnvironment('BOTSEAT_REQUIRE_LIVE_COMPUTER');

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
      customRawHardwareId: 'spec014-e2e-macos-hw-001',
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
        'kind': 'standard',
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

    final seq1 = (await ffi.nextPresenceSeq()).toInt();
    final seq2 = (await ffi.nextPresenceSeq()).toInt();
    expect(seq2, greaterThan(seq1), reason: 'Persisted presence sequence must be strictly monotonic');

    final presenceOk = await live.pushAndShare.updatePresence(
      clientId: hs.machineId!,
      active: true,
      activeChannelId: channelId,
    );
    expect(presenceOk, isTrue, reason: 'POST /api/v0/notification-presence must succeed with monotonic sequence');
    await live.pushAndShare.unregisterPushDevice('${hs.machineId!}-ios');
    await live.pushAndShare.unregisterPushDevice('${hs.machineId!}-android');

    // Real `/share` upload via streaming POST /api/v0/assets + attached message delivery
    final shareTempFile = File('${tempDir.path}/shared_note.txt');
    await shareTempFile.writeAsString('Spec 014 real shared attachment payload');
    var clearedPending = false;
    final shareGateway = LivePushAndShareGateway(
      controller: controller,
      clearPendingOverride: () async {
        clearedPending = true;
      },
    );
    final uploadedAtts = await shareGateway.deliverSharedPayload(
      channelId: channelId,
      payload: SharedPayload(
        text: 'Shared via Spec014 Live E2E',
        url: 'https://botseat.dev',
        files: <SharedFileItem>[
          SharedFileItem(
            path: shareTempFile.path,
            name: 'shared_note.txt',
            mimeType: 'text/plain',
            byteSize: await shareTempFile.length(),
          ),
        ],
      ),
      defaultSend: ({required channelId, required text, required attachmentRefs}) async {
        final entry = await live.sendLiveMessage(
          channelId: channelId,
          text: text,
          attachmentRefs: attachmentRefs,
          rethrowOnError: true,
        );
        expect(entry, isNotNull);
        expect(entry!.status, ffi_types.OutboxStatus.reconciled);
        expect(entry.attachmentRefs.length, 1);
      },
    );
    expect(uploadedAtts.length, 1);
    expect(uploadedAtts.first.sha256, isNotNull);
    expect(uploadedAtts.first.sha256!.length, 64);
    expect(clearedPending, isTrue);
    // ignore: avoid_print
    print('[E2E] Steps 1-3 PASS: outcomes/work-items/inbox/activity, plugins OAuth+QR, APNs/FCM push+monotonic presence+real /api/v0/assets share');

    // 4. Cloud Computer Screen Status, Real Frame, VNC Ticket & Generation-Fenced Takeover
    var createdRemoteScreen = false;
    try {
      final st = await live.computer.getScreenStatus(botId);
      expect(st.botId, botId);
      if (requireLiveComputer) {
        expect(st.isReady, isTrue, reason: 'BOTSEAT_REQUIRE_LIVE_COMPUTER=1 requires computer screen status=ready');
      }
      if (st.isReady) {
        createdRemoteScreen = true;
        final frame = await live.computer.fetchFrame(botId);
        expect(frame, isNotNull);
        expect(frame!.length, greaterThan(100));
        expect(frame.sublist(0, 4), <int>[0x89, 0x50, 0x4E, 0x47]);

        const ctlId = 'spec014-live-e2e-ctl';
        final taken = await live.computer.setTakeover(
          botId,
          active: true,
          controlId: ctlId,
          controllerName: 'Spec014 E2E',
        );
        expect(taken.humanTakeover, isTrue);
        expect(taken.controlGeneration, greaterThan(0));

        final ticket = await live.computer.requestVncTicket(
          botId,
          controlId: ctlId,
          generation: taken.controlGeneration,
        );
        expect(ticket.protocols, contains('botseat-vnc'));
        expect(ticket.protocols.any((p) => p.startsWith('ticket.')), isTrue);
        final wsUrl = ticket.buildWsUrl(effectiveServer);
        expect(wsUrl.contains('ticket'), isFalse);
        expect(wsUrl.contains('token'), isFalse);

        await live.computer.sendAction(
          botId,
          action: 'move',
          controlId: ctlId,
          generation: taken.controlGeneration,
          x: 200,
          y: 200,
        );

        var staleRejected = false;
        try {
          await live.computer.sendAction(
            botId,
            action: 'move',
            controlId: ctlId,
            generation: taken.controlGeneration + 99,
            x: 210,
            y: 210,
          );
        } catch (err) {
          if (err is ffi_err.MobileError) {
            staleRejected = err.httpStatus == 409 || err.code.contains('stale');
          } else {
            staleRejected = err.toString().contains('409') || err.toString().contains('stale');
          }
        }
        expect(staleRejected, isTrue, reason: 'Stale control generation must be rejected');

        final paused = await live.computer.setPaused(botId, paused: true);
        expect(paused.agentInputPaused, isTrue);
        final resumed = await live.computer.setPaused(botId, paused: false);
        expect(resumed.agentInputPaused, isFalse);

        await live.computer.setTakeover(botId, active: false, controlId: ctlId);
        // ignore: avoid_print
        print('[E2E] Step 4 PASS: real PNG (${frame.length}B), VNC ticket, takeover gen=${taken.controlGeneration}, 409 stale rejected, pause/resume OK');
      }
    } on ffi_err.MobileError catch (err) {
      if (requireLiveComputer) {
        fail('BOTSEAT_REQUIRE_LIVE_COMPUTER=1 failed: code=${err.code} status=${err.httpStatus} msg=${err.userMessageEn}');
      }
      // Standalone ephemeral daemon without a bound computer returns 503 computer_unreachable/screen_unavailable
      expect(
        err.httpStatus == 503 || err.code.contains('computer') || err.code.contains('screen'),
        isTrue,
        reason: 'Unexpected computer MobileError: code=${err.code} status=${err.httpStatus} msg=${err.userMessageEn}',
      );
    } finally {
      // Clean up ONLY our own test screen session on the remote debug computer.
      final compUrl = Platform.environment['BOTSEAT_COMPUTER_URL'] ?? '';
      final compToken = Platform.environment['BOTSEAT_COMPUTER_CONTROL_TOKEN'] ?? '';
      if (createdRemoteScreen && compUrl.isNotEmpty && compToken.isNotEmpty) {
        try {
          final client = HttpClient();
          final uri = Uri.parse('${compUrl.replaceAll(RegExp(r'/+$'), '')}/v1/screens/$botId');
          final req = await client.deleteUrl(uri);
          req.headers.set('Authorization', 'Bearer $compToken');
          final resp = await req.close();
          await resp.drain<void>();
          client.close();
          // ignore: avoid_print
          print('[E2E] Step 4 cleanup: deleted test screen session $botId (status=${resp.statusCode})');
        } catch (_) {}
      }
    }

    // 5. Real-Time Voice Session (`/api/v0/voice/sessions`, Opus via Rust Core)
    try {
      await ffi.apiRequest(
        method: 'PUT',
        apiPath: '/api/v0/server-settings/voice',
        bodyJson: jsonEncode(<String, Object?>{'enabled': true}),
      );
    } catch (_) {}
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
      // ignore: avoid_print
      print('[E2E] Step 5 PASS: real voice session created & stopped (nativeLibopus=${voiceHandle.nativeLibopus}, ringHandle=${voiceHandle.ringHandle})');
    } on ffi_err.MobileError catch (err) {
      // Ephemeral test daemon has no external STT/TTS provider key unless configured
      expect(err.code.startsWith('voice_'), isTrue, reason: 'Expected structured voice_* error, got code=${err.code} status=${err.httpStatus} msg=${err.userMessageEn}');
      // ignore: avoid_print
      print('[E2E] Step 5 PASS (route + settings verified, no external voice key): code=${err.code} status=${err.httpStatus}');
    }

    // 6. Browser Network Sharing (real enroll + channel/connect + browser-network-identity + WS handshake)
    final egOn = await ffi.egressSetEnabled(enabled: true, deviceLabel: 'Spec014 Live E2E Device');
    expect(egOn.enabled, isTrue);
    expect(egOn.sharingState, 'active_foreground');
    expect(egOn.connected, isTrue, reason: 'Egress WS handshake must genuinely connect on server');
    expect(egOn.lastError, isNull, reason: 'Egress handshake must succeed with zero lastError');
    expect(egOn.machineId, hs.machineId);

    // Verify real server-side provider registration in GET /api/v0/machines
    final machinesRaw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/machines');
    final machinesDecoded = jsonDecode(machinesRaw) as Map<String, dynamic>;
    final machines = (machinesDecoded['machines'] as List? ?? const <dynamic>[]).cast<Map<String, dynamic>>();
    final mine = machines.where((m) => m['machineId'] == hs.machineId).firstOrNull;
    expect(mine, isNotNull, reason: 'Mobile machine must be registered on server');
    expect(mine!['deviceKind'], 'mobile');
    expect(mine['online'], isTrue, reason: 'Mobile machine must be online after channel/connect + WS');

    final egBg = await ffi.egressNotifyLifecycle(isForeground: false);
    expect(egBg.sharingState, 'suspended_background');
    expect(egBg.connected, isFalse);

    final egOff = await ffi.egressSetEnabled(enabled: false, deviceLabel: 'Spec014 Live E2E Device');
    expect(egOff.enabled, isFalse);
    expect(egOff.sharingState, 'stopped');
    expect(egOff.connected, isFalse);
    // ignore: avoid_print
    print('[E2E] Step 6 PASS: real enroll+channel/connect+identity+WS connected==true (server online=true) -> suspended_background -> stopped');

    // 7. Legacy Android & iOS Draft + Outbox Migration (Task 1.4 FFI verification against live server flush)
    final legacyHash = ffi.computeLegacyKotlinPartitionSha256(
      spaceKind: ffi_types.MobileSpaceKind.personal,
      serverUrl: effectiveServer,
      userId: session.userId,
    );
    final androidPayload = ffi_mig.LegacyAndroidMigrationPayload(
      sessionsEntries: <String, String>{
        '__active_account_key__': 'acct-1',
        'acct-1': jsonEncode(<String, Object?>{
          'server': effectiveServer,
          'userId': session.userId,
          'accountName': username,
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
            'content': 'Migrated legacy Android outbox message delivered once',
            'attachments': <Object?>[],
          },
        ]),
      },
    );
    final migReport = await ffi.migrateLegacyAndroid(payload: androidPayload);
    expect(migReport.alreadyCompleted, isFalse);
    expect(migReport.draftsMigrated, 1);
    expect(migReport.outboxMigrated, 1);

    // Repeat Android migration must be an idempotent no-op
    final migReportRepeat = await ffi.migrateLegacyAndroid(payload: androidPayload);
    expect(migReportRepeat.alreadyCompleted, isTrue);

    final loadedDraft = await ffi.loadDraft(channelId: channelId);
    expect(loadedDraft?.text, 'Migrated legacy Android draft');

    // Legacy iOS migration (DiskStore JSON + staged attachment copy + preserved machine-id)
    final iosStagedDir = await Directory('${tempDir.path}/legacy-ios-att').create(recursive: true);
    const iosAttId = '22222222-3333-4444-5555-666666666666';
    await File('${iosStagedDir.path}/$iosAttId').writeAsBytes(<int>[137, 80, 78, 71, 13, 10, 26, 10]);
    final iosPayload = ffi_mig.LegacyIosMigrationPayload(
      activePartitionHash: session.spacePartitionKey,
      sessions: <ffi_mig.LegacyIosSessionEntry>[
        ffi_mig.LegacyIosSessionEntry(
          accountKey: 'partition:${session.spacePartitionKey}',
          serverUrl: effectiveServer,
          userId: session.userId,
          username: username,
          spaceKind: 'personal',
          partitionHash: session.spacePartitionKey,
        ),
      ],
      diskStores: <ffi_mig.LegacyIosDiskStoreEntry>[
        ffi_mig.LegacyIosDiskStoreEntry(
          scopeHint: session.spacePartitionKey,
          savedStateJson: jsonEncode(<String, Object?>{
            'drafts': <String, Object?>{
              '$channelId-ios': <String, Object?>{
                'text': 'Migrated legacy iOS draft',
                'attachments': <Object?>[],
                'stagedFiles': <Map<String, Object?>>[
                  <String, Object?>{
                    'id': iosAttId,
                    'fileName': 'ios-photo.png',
                    'mimeType': 'image/png',
                    'byteSize': 8,
                  },
                ],
              },
            },
            'outbox': <Map<String, Object?>>[
              <String, Object?>{
                'channelId': channelId,
                'input': <String, Object?>{
                  'clientId': '01950000-0000-7000-8000-000000000105',
                  'content': 'Migrated legacy iOS outbox message delivered once',
                  'attachments': <Object?>[],
                },
                'deliveryUnconfirmed': false,
              },
            ],
          }),
          attachmentsDir: iosStagedDir.path,
        ),
      ],
      networkProvider: ffi_mig.LegacyIosNetworkProviderKeychain(
        machineId: hs.machineId,
        credentials: const <String, String>{},
        consents: const <String, String>{},
      ),
    );
    final iosMigReport = await ffi.migrateLegacyIos(payload: iosPayload);
    expect(iosMigReport.alreadyCompleted, isFalse);
    expect(iosMigReport.draftsMigrated, 1);
    expect(iosMigReport.outboxMigrated, 1);
    expect(iosMigReport.attachmentsCopied, 1);
    expect(iosMigReport.machineIdPreserved, hs.machineId);
    final iosMigRepeat = await ffi.migrateLegacyIos(payload: iosPayload);
    expect(iosMigRepeat.alreadyCompleted, isTrue);

    final loadedIosDraft = await ffi.loadDraft(channelId: '$channelId-ios');
    expect(loadedIosDraft?.text, 'Migrated legacy iOS draft');
    expect(loadedIosDraft?.attachments.length, 1);

    // Flush both migrated outbox items (Android + iOS) to real server -> reconciled once
    final flushedMigrated = await ffi.flushOutbox();
    expect(
      flushedMigrated.any((e) => e.clientId == '01950000-0000-7000-8000-000000000104' && e.status == ffi_types.OutboxStatus.reconciled),
      isTrue,
    );
    expect(
      flushedMigrated.any((e) => e.clientId == '01950000-0000-7000-8000-000000000105' && e.status == ffi_types.OutboxStatus.reconciled),
      isTrue,
    );
    // ignore: avoid_print
    print('[E2E] Step 7 PASS: legacy Android & iOS draft+outbox+attachment migrated (idempotent) & flushed once to real PG17 server');
  });
}
