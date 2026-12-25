import 'dart:convert';

import 'package:botseat_mobile/features/computer/computer_viewer_screen.dart';
import 'package:botseat_mobile/features/share/share_target_screen.dart';
import 'package:botseat_mobile/features/voice/live_voice_sheet.dart';
import 'package:botseat_mobile/live/live_computer_service.dart';
import 'package:botseat_mobile/live/live_plugins_service.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/router/deep_link_router.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

void main() {
  group('DeepLinkRouter', () {
    test('parses enterprise invite, share, chat, outcomes, decisions, and computer links', () {
      final ent = DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=https://hub.acme.io&invite=INV-42');
      expect(ent, isNotNull);
      expect(ent!.routeName, AppRoutes.login);
      expect(ent.enterpriseHubUrl, 'https://hub.acme.io');
      expect(ent.enterpriseInviteCode, 'INV-42');

      expect(DeepLinkRouter.parse('botseat://share')?.routeName, AppRoutes.share);
      expect(DeepLinkRouter.parse('botseat://chat/ch-123')?.routeName, '/chat/ch-123');
      expect(DeepLinkRouter.parse('botseat://outcomes/oc-9')?.routeName, '/outcomes?outcome=oc-9');
      expect(DeepLinkRouter.parse('botseat://decisions/dec-7')?.routeName, '/outcomes?decision=dec-7');
      expect(DeepLinkRouter.parse('botseat://bot/bot-1/computer')?.routeName, '/bot/bot-1/computer');
    });
  });

  group('LiveComputerGateway & VNC URL safety', () {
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
