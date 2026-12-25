import 'dart:convert';

import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/features/computer/computer_viewer_screen.dart';
import 'package:botseat_mobile/features/directory/directory_screen.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart';
import 'package:botseat_mobile/features/share/share_target_screen.dart';
import 'package:botseat_mobile/features/voice/live_voice_sheet.dart';
import 'package:botseat_mobile/live/live_computer_service.dart';
import 'package:botseat_mobile/live/live_plugins_service.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
import 'package:botseat_mobile/main.dart';
import 'package:botseat_mobile/router/app_router.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/router/deep_link_router.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

void main() {
  group('DeepLinkRouter', () {
    test('parses short and versioned botseat:// deep links', () {
      final ent = DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=https://hub.acme.io&invite=INV-42');
      expect(ent, isNotNull);
      expect(ent!.routeName, AppRoutes.login);
      expect(ent.enterpriseHubUrl, 'https://hub.acme.io');
      expect(ent.enterpriseInviteCode, 'INV-42');

      final devEnt = DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=http://127.0.0.1:8787');
      expect(devEnt, isNotNull);
      expect(devEnt!.enterpriseHubUrl, 'http://127.0.0.1:8787');

      expect(DeepLinkRouter.parse('botseat://share')?.routeName, AppRoutes.share);
      expect(DeepLinkRouter.parse('botseat://app/v1/share')?.routeName, AppRoutes.share);
      expect(DeepLinkRouter.parse('botseat://chat/ch-123')?.routeName, '/chat/ch-123');
      expect(DeepLinkRouter.parse('botseat://app/v1/chat/ch-123')?.routeName, '/chat/ch-123');
      expect(DeepLinkRouter.parse('botseat://outcomes/oc-9')?.routeName, '/outcomes?outcome=oc-9');
      expect(DeepLinkRouter.parse('botseat://app/v1/outcomes/oc-9')?.routeName, '/outcomes?outcome=oc-9');
      expect(DeepLinkRouter.parse('botseat://decisions/dec-7')?.routeName, '/outcomes?decision=dec-7');
      expect(DeepLinkRouter.parse('botseat://app/v1/decisions/dec-7')?.routeName, '/outcomes?decision=dec-7');
      expect(DeepLinkRouter.parse('botseat://bot/bot-1/computer')?.routeName, '/bot/bot-1/computer');
      expect(DeepLinkRouter.parse('botseat://app/v1/bot/bot-1/computer')?.routeName, '/bot/bot-1/computer');

      final oauth = DeepLinkRouter.parse('botseat://app/v1/oauth/callback?state=st-1&code=cd-2');
      expect(oauth?.routeName, AppRoutes.plugins);
      expect(oauth?.oauthState, 'st-1');
      expect(oauth?.oauthCode, 'cd-2');
    });

    test('rejects malicious hub schemes, path traversal, and non-botseat schemes', () {
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=javascript:alert(1)'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=file:///etc/passwd'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=http://evil.example.com'), isNull);
      expect(DeepLinkRouter.parse('botseat://chat/..'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/chat/bad%20space'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/chat/a/b'), isNull);
      expect(DeepLinkRouter.parse('https://evil.example.com/share'), isNull);
      expect(DeepLinkRouter.parse('javascript:alert(1)'), isNull);
    });

    testWidgets('BotSeatMobileApp routes cold-start botseat://app/v1/share directly to ShareTargetScreen', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: controller,
          initialDeepLink: 'botseat://app/v1/share',
          enableBackgroundCoreBoot: false,
        ),
      );
      await pumpFrames(tester, frames: 6);
      expect(find.byType(ShareTargetScreen), findsOneWidget);
      await disposeApp(tester, controller);
    });
  });

  group('LivePushAndShareGateway real file upload & failure preservation', () {
    test('uploads staged files, attaches sha256 refs, and clears pending only after send succeeds', () async {
      final controller = makeController();
      addTearDown(controller.dispose);

      final uploadedNames = <String>[];
      List<ffi_types.LocalAttachmentRef>? sentAttachments;
      String? sentText;
      var clearedCount = 0;

      final gateway = LivePushAndShareGateway(
        controller: controller,
        uploadFileOverride: (file) async {
          uploadedNames.add(file.name);
          return ffi_types.LocalAttachmentRef(
            sha256: 'a' * 64,
            fileName: file.name,
            mimeType: file.mimeType,
            byteSize: file.byteSize,
          );
        },
        sendMessageOverride: ({required channelId, required text, required attachmentRefs}) async {
          sentText = text;
          sentAttachments = attachmentRefs;
        },
        clearPendingOverride: () async {
          clearedCount += 1;
        },
      );

      final refs = await gateway.deliverSharedPayload(
        channelId: 'conv-1',
        payload: const SharedPayload(
          text: 'See attached',
          files: <SharedFileItem>[
            SharedFileItem(path: '/tmp/a.pdf', name: 'a.pdf', mimeType: 'application/pdf', byteSize: 120),
            SharedFileItem(path: '/tmp/b.png', name: 'b.png', mimeType: 'image/png', byteSize: 240),
          ],
        ),
        defaultSend: ({required channelId, required text, required attachmentRefs}) async {},
      );

      expect(uploadedNames, <String>['a.pdf', 'b.png']);
      expect(refs, hasLength(2));
      expect(sentAttachments, hasLength(2));
      expect(sentAttachments!.first.sha256, 'a' * 64);
      // Never fakes "[Shared files: ...]" into plain text!
      expect(sentText, 'See attached');
      expect(sentText!.contains('[Shared files:'), isFalse);
      expect(clearedCount, 1);
    });

    test('preserves staged files and never clears pending payload when upload fails', () async {
      final controller = makeController();
      addTearDown(controller.dispose);

      var sendCalled = false;
      var clearCalled = false;
      final gateway = LivePushAndShareGateway(
        controller: controller,
        uploadFileOverride: (file) async => throw StateError('upload network error'),
        sendMessageOverride: ({required channelId, required text, required attachmentRefs}) async {
          sendCalled = true;
        },
        clearPendingOverride: () async {
          clearCalled = true;
        },
      );

      await expectLater(
        gateway.deliverSharedPayload(
          channelId: 'conv-1',
          payload: const SharedPayload(
            files: <SharedFileItem>[
              SharedFileItem(path: '/tmp/fail.pdf', name: 'fail.pdf', mimeType: 'application/pdf', byteSize: 12),
            ],
          ),
          defaultSend: ({required channelId, required text, required attachmentRefs}) async {},
        ),
        throwsA(isA<StateError>()),
      );
      expect(sendCalled, isFalse);
      expect(clearCalled, isFalse);
    });
  });

  group('LiveComputerGateway & BoxFit.contain coordinate mapping', () {
    test('buildWsUrl never puts tokens or passwords into URL query string', () {
      const ticket = VncTicketInfo(
        path: '/api/v0/bots/bot-1/screen/vnc',
        protocols: <String>['botseat-vnc', 'ticket.secret_one_time_token'],
        expiresInMs: 30000,
      );
      final wsUrl = ticket.buildWsUrl('https://botseat.example.com:8443');
      expect(wsUrl, 'wss://botseat.example.com:8443/api/v0/bots/bot-1/screen/vnc');
      expect(wsUrl.contains('ticket'), isFalse);
      expect(wsUrl.contains('token'), isFalse);
      expect(wsUrl.contains('password'), isFalse);
    });

    test('mapTapToRemote accounts for BoxFit.contain letterboxing and ignores outer padding', () {
      // Container 400x200 (2:1) holding 1280x800 (1.6:1): fitted image is 320x200 centered at x=[40, 360].
      const box = Size(400, 200);
      expect(
        ComputerViewerScreen.mapTapToRemote(
          localPosition: const Offset(10, 100),
          containerSize: box,
          remoteWidth: 1280,
          remoteHeight: 800,
        ),
        isNull,
      );
      expect(
        ComputerViewerScreen.mapTapToRemote(
          localPosition: const Offset(390, 100),
          containerSize: box,
          remoteWidth: 1280,
          remoteHeight: 800,
        ),
        isNull,
      );
      final center = ComputerViewerScreen.mapTapToRemote(
        localPosition: const Offset(200, 100),
        containerSize: box,
        remoteWidth: 1280,
        remoteHeight: 800,
      );
      expect(center, isNotNull);
      expect(center!.x, 640);
      expect(center.y, 400);

      final topLeft = ComputerViewerScreen.mapTapToRemote(
        localPosition: const Offset(40, 0),
        containerSize: box,
        remoteWidth: 1280,
        remoteHeight: 800,
      );
      expect(topLeft, (x: 0, y: 0));
    });

    test('parseScreenStatus reads control generation and pause state cleanly', () {
      final parsed = LiveComputerGateway.parseScreenStatus(
        'bot-1',
        jsonEncode(<String, Object?>{
          'botId': 'bot-1',
          'state': 'ready',
          'width': 1280,
          'height': 800,
          'display': 102,
          'humanTakeover': true,
          'agentInputPaused': true,
          'controlGeneration': 4,
          'controlSession': <String, Object?>{'controlId': 'ctl-1', 'generation': 4},
        }),
      );
      expect(parsed.isReady, isTrue);
      expect(parsed.humanTakeover, isTrue);
      expect(parsed.agentInputPaused, isTrue);
      expect(parsed.controlId, 'ctl-1');
      expect(parsed.controlGeneration, 4);
    });
  });

  group('Stage 1 Debug Harness gating & Enterprise Realtime Voice preferences', () {
    testWidgets('Stage 1 Debug Harness row & route are hidden when debugModeOverride is false', (tester) async {
      useViewport(tester);
      AppRouter.debugModeOverride = false;
      addTearDown(() => AppRouter.debugModeOverride = null);

      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.settings);
      expect(find.byType(SettingsScreen), findsOneWidget);
      expect(byKey('settings-stage1-harness'), findsNothing);

      // Direct route navigation in release mode falls back to DirectoryScreen
      await tester.pumpWidget(const SizedBox.shrink());
      await pumpRoute(tester, controller, AppRoutes.stage1Harness);
      expect(find.byType(DirectoryScreen), findsOneWidget);
      await disposeApp(tester, controller);
    });

    testWidgets('Enterprise space keeps Realtime Voice VAD/PTT preferences while hiding model selection', (tester) async {
      useViewport(tester);
      final controller = makeController(enterprise: true);
      await pumpRoute(tester, controller, AppRoutes.settings);
      expect(byKey('settings-ai-models'), findsNothing);
      expect(byKey('settings-realtime-voice'), findsOneWidget);

      await tester.ensureVisible(byKey('settings-realtime-voice'));
      await tapAndPump(tester, byKey('settings-realtime-voice'), frames: 8);
      expect(byKey('realtime-voice-model-section'), findsNothing);
      await disposeApp(tester, controller);
    });
  });

  group('LivePluginsGateway QR PNG decoding', () {
    test('decodes valid data:image/png;base64 payloads and rejects non-PNG', () {
      final pngBytes = LivePluginsGateway.decodeDataUrlPng('data:image/png;base64,iVBORw0KGgo=');
      expect(pngBytes, isNotNull);
      expect(pngBytes!.length, greaterThan(0));
      expect(LivePluginsGateway.decodeDataUrlPng('https://evil.example/qr.png'), isNull);
    });
  });

  group('ComputerViewerScreen widget', () {
    testWidgets('defaults to read-only observer and toggles takeover virtual keyboard', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.botComputerPath('bot-researcher'));

      expect(find.byType(ComputerViewerScreen), findsOneWidget);
      expect(byKey('computer-virtual-keyboard'), findsNothing);

      await tapAndPump(tester, byKey('computer-takeover-btn'), frames: 6);
      expect(byKey('computer-virtual-keyboard'), findsOneWidget);

      await tapAndPump(tester, byKey('computer-takeover-btn'), frames: 6);
      expect(byKey('computer-virtual-keyboard'), findsNothing);
      await disposeApp(tester, controller);
    });
  });

  group('ShareTargetScreen widget', () {
    testWidgets('displays shared payload and delivers composed message to target conversation', (tester) async {
      useViewport(tester);
      final controller = makeController();
      const payload = SharedPayload(
        text: 'Quarterly pricing sheet',
        url: 'https://example.com/q4',
        files: <SharedFileItem>[
          SharedFileItem(path: '/tmp/q4.pdf', name: 'q4.pdf', mimeType: 'application/pdf', byteSize: 4096),
        ],
      );
      await pumpScreen(
        tester,
        controller,
        const ShareTargetScreen(initialPayload: payload),
      );
      expect(find.text('Quarterly pricing sheet'), findsOneWidget);
      expect(find.text('q4.pdf'), findsOneWidget);

      final targetConv = controller.conversations.first.id;
      final beforeCount = controller.messagesFor(targetConv).length;
      await tapAndPump(tester, byKey('share-send-btn'), frames: 6);
      expect(controller.messagesFor(targetConv).length, greaterThan(beforeCount));
      await disposeApp(tester, controller);
    });
  });

  group('LiveVoiceSheet widget', () {
    testWidgets('toggles VAD silence presets and starts/stops preview voice session', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpScreen(
        tester,
        controller,
        const LiveVoiceSheet(
          conversationId: 'conv-researcher',
          initialBotIds: <String>['bot-researcher'],
        ),
      );
      expect(byKey('live-voice-sheet'), findsOneWidget);
      await tapAndPump(tester, byKey('voice-vad-1500'), frames: 4);
      await tapAndPump(tester, byKey('live-voice-toggle-btn'), frames: 6);
      expect(byKey('live-voice-mute-btn'), findsOneWidget);
      expect(byKey('live-voice-barge-in-btn'), findsOneWidget);

      await tapAndPump(tester, byKey('live-voice-toggle-btn'), frames: 6);
      expect(byKey('live-voice-mute-btn'), findsNothing);
      await disposeApp(tester, controller);
    });
  });
}
