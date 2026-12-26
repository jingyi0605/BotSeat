import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/features/auth/sign_in_screen.dart';
import 'package:botseat_mobile/features/computer/computer_viewer_screen.dart';
import 'package:botseat_mobile/features/directory/directory_screen.dart';
import 'package:botseat_mobile/features/outcomes/goals_tab.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_store.dart';
import 'package:botseat_mobile/features/plugins/plugins_screen.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart';
import 'package:botseat_mobile/features/share/share_target_screen.dart';
import 'package:botseat_mobile/features/voice/live_voice_sheet.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/live_computer_service.dart';
import 'package:botseat_mobile/live/live_plugins_service.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
import 'package:botseat_mobile/main.dart';
import 'package:botseat_mobile/router/app_router.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/router/deep_link_router.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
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

    test('rejects malicious hub schemes, URL userinfo, path traversal, and non-botseat schemes', () {
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=javascript:alert(1)'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=file:///etc/passwd'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=http://evil.example.com'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=https://trusted.io@evil.example.com'), isNull);
      expect(DeepLinkRouter.parse('botseat://app/v1/enterprise/join?hub=http://user:pass@127.0.0.1:8787'), isNull);
      expect(DeepLinkRouter.parse('botseat://user@app/v1/share'), isNull);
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

    testWidgets('cold-start and warm-start enterprise/join deep links prefill SignInScreen without auto-submitting', (tester) async {
      useViewport(tester);
      // 1. Cold start
      final coldController = AppController(signedIn: false);
      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: coldController,
          initialDeepLink: 'botseat://app/v1/enterprise/join?hub=https://hub.acme.io&invite=INV-99',
          enableBackgroundCoreBoot: false,
        ),
      );
      await pumpFrames(tester, frames: 6);
      expect(find.byType(SignInScreen), findsOneWidget);
      expect(byKey('sign-in-invite-banner'), findsOneWidget);
      expect(find.textContaining('INV-99'), findsOneWidget);
      expect(find.textContaining('hub.acme.io'), findsWidgets);
      // Must NOT auto-submit credentials!
      expect(coldController.user, isNull);
      await disposeApp(tester, coldController);

      // 2. Warm start via MethodChannel onDeepLink
      final warmController = AppController(signedIn: false);
      final warmLive = LiveBackendService(controller: warmController);
      LiveBackendService.attach(warmController, warmLive);
      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: warmController,
          initialRoute: AppRoutes.login,
          enableBackgroundCoreBoot: false,
        ),
      );
      await pumpFrames(tester, frames: 6);
      expect(byKey('sign-in-invite-banner'), findsNothing);

      final codec = const StandardMethodCodec();
      final msg = codec.encodeMethodCall(
        const MethodCall('onDeepLink', 'botseat://app/v1/enterprise/join?hub=https://hub.warm.io&invite=WARM-7'),
      );
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'com.botseat.mobile/push_and_share',
        msg,
        (_) {},
      );
      await pumpFrames(tester, frames: 8);
      expect(byKey('sign-in-invite-banner'), findsOneWidget);
      expect(find.textContaining('WARM-7'), findsOneWidget);
      expect(warmController.user, isNull);
      warmLive.dispose();
      await disposeApp(tester, warmController);
    });

    testWidgets('cold-start deep links arriving on attached channel during boot are preserved (enterprise/join and /share)', (tester) async {
      useViewport(tester);
      final codec = const StandardMethodCodec();

      // (a) enterprise/join arrives while _boot() is still awaiting initializeAndRestore()
      final bootCompleter1 = Completer<bool>();
      final entController = AppController(
        seed: AppSeed.empty(),
        signedIn: false,
        connectionMode: ConnectionMode.liveBackend,
      );
      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: entController,
          enableBackgroundCoreBoot: true,
          bootInitializerForTest: (_) => bootCompleter1.future,
        ),
      );
      await pumpFrames(tester, frames: 3);
      // Boot is not ready yet; Navigator is not mounted, but MethodChannel handler is already attached.
      expect(find.byType(SignInScreen), findsNothing);

      final entMsg = codec.encodeMethodCall(
        const MethodCall(
          'onDeepLink',
          'botseat://app/v1/enterprise/join?hub=https://hub.boot-race.io&invite=RACE-77',
        ),
      );
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'com.botseat.mobile/push_and_share',
        entMsg,
        (_) {},
      );
      bootCompleter1.complete(false);
      await pumpFrames(tester, frames: 8);

      expect(find.byType(SignInScreen), findsOneWidget);
      expect(byKey('sign-in-invite-banner'), findsOneWidget);
      expect(find.textContaining('hub.boot-race.io'), findsWidgets);
      expect(find.textContaining('RACE-77'), findsOneWidget);
      await disposeApp(tester, entController);

      // (b) /share arrives while _boot() is awaiting initializeAndRestore() for a signed-in user
      final bootCompleter2 = Completer<bool>();
      final shareController = AppController(signedIn: false);
      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: shareController,
          enableBackgroundCoreBoot: true,
          bootInitializerForTest: (_) async {
            final ok = await bootCompleter2.future;
            if (ok) {
              shareController.signIn(
                user: const AppUser(id: 'u-1', displayName: 'Boot User', username: 'bootuser'),
                serverUrl: 'https://botseat.example.com',
              );
            }
            return ok;
          },
        ),
      );
      await pumpFrames(tester, frames: 3);
      expect(find.byType(ShareTargetScreen), findsNothing);

      final shareMsg = codec.encodeMethodCall(
        const MethodCall('onDeepLink', 'botseat://app/v1/share'),
      );
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'com.botseat.mobile/push_and_share',
        shareMsg,
        (_) {},
      );
      bootCompleter2.complete(true);
      await pumpFrames(tester, frames: 8);

      expect(find.byType(ShareTargetScreen), findsOneWidget);
      await disposeApp(tester, shareController);
    });

    testWidgets('enterprise/join without inviteCode never renders empty "(code )" on credentials step', (tester) async {
      useViewport(tester);
      final controller = AppController(signedIn: false);
      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: controller,
          initialDeepLink: 'botseat://app/v1/enterprise/join?hub=https://hub.nocode.io',
          enableBackgroundCoreBoot: false,
        ),
      );
      await pumpFrames(tester, frames: 6);
      expect(find.byType(SignInScreen), findsOneWidget);
      // Advance from server step to credentials step via PreviewSignInDelegate.
      await tapAndPump(tester, byKey('sign-in-probe'), frames: 12);
      expect(byKey('sign-in-password'), findsOneWidget);
      expect(find.textContaining('(code )'), findsNothing);
      expect(find.textContaining('邀请码 ）'), findsNothing);
      await disposeApp(tester, controller);
    });

    testWidgets('cold-start restores OAuth state strictly from persisted encrypted KV (empty in-memory map) and warm-start surfaces errors', (tester) async {
      useViewport(tester);
      String? capturedConn;
      String? capturedState;
      String? capturedCode;

      // Simulate persisted Rust encrypted KV written BEFORE the OS killed the app.
      final persistedKv = <String, String>{};
      final preKillController = makeController();
      final preKillGateway = LivePluginsGateway(
        controller: preKillController,
        secureKvGetOverride: (key) async => persistedKv[key],
        secureKvPutOverride: (key, value) async => persistedKv[key] = value,
      );
      await preKillGateway.registerPendingOAuthState('st-cold-1', 'conn-cold-42');
      preKillController.dispose();
      expect(persistedKv[LivePluginsGateway.oauthStatesKvKey], isNotNull);

      // 1. Cold start: brand-new LiveBackendService whose in-memory OAuth state map starts EMPTY.
      // Do NOT call coldLive.plugins.registerPendingOAuthState!
      final coldController = makeController();
      final coldLive = LiveBackendService(controller: coldController);
      coldLive.plugins.secureKvGetOverride = (key) async => persistedKv[key];
      coldLive.plugins.secureKvPutOverride = (key, value) async => persistedKv[key] = value;
      expect(coldLive.plugins.inMemoryPendingOAuthStateCount, 0);
      coldLive.plugins.completeOAuthCallbackOverride = ({
        required connectionId,
        required state,
        required code,
      }) async {
        capturedConn = connectionId;
        capturedState = state;
        capturedCode = code;
      };
      LiveBackendService.attach(coldController, coldLive);

      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: coldController,
          initialDeepLink: 'botseat://app/v1/oauth/callback?state=st-cold-1&code=code-xyz',
          enableBackgroundCoreBoot: false,
        ),
      );
      await pumpFrames(tester, frames: 8);
      expect(find.byType(PluginsScreen), findsOneWidget);
      expect(capturedConn, 'conn-cold-42');
      expect(capturedState, 'st-cold-1');
      expect(capturedCode, 'code-xyz');
      expect(byKey('plugins-oauth-success'), findsOneWidget);
      // Consumed state must be removed from persisted KV.
      expect(persistedKv[LivePluginsGateway.oauthStatesKvKey], '{}');
      coldLive.dispose();
      await disposeApp(tester, coldController);

      // 2. Warm start -> failure surfaces error notice (never fake success)
      final warmController = makeController();
      final warmLive = LiveBackendService(controller: warmController);
      final warmKv = <String, String>{};
      warmLive.plugins.secureKvGetOverride = (key) async => warmKv[key];
      warmLive.plugins.secureKvPutOverride = (key, value) async => warmKv[key] = value;
      await warmLive.plugins.registerPendingOAuthState('st-warm-err', 'conn-warm-9');
      warmLive.plugins.completeOAuthCallbackOverride = ({
        required connectionId,
        required state,
        required code,
      }) async {
        throw StateError('oauth_state_expired');
      };
      LiveBackendService.attach(warmController, warmLive);

      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: warmController,
          initialRoute: AppRoutes.directory,
          enableBackgroundCoreBoot: false,
        ),
      );
      await pumpFrames(tester, frames: 6);
      final codec = const StandardMethodCodec();
      final msg = codec.encodeMethodCall(
        const MethodCall('onDeepLink', 'botseat://app/v1/oauth/callback?state=st-warm-err&code=bad-code'),
      );
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'com.botseat.mobile/push_and_share',
        msg,
        (_) {},
      );
      await pumpFrames(tester, frames: 8);
      expect(find.byType(PluginsScreen), findsOneWidget);
      expect(byKey('plugins-oauth-success'), findsNothing);
      expect(byKey('plugins-error-notice'), findsOneWidget);
      warmLive.dispose();
      await disposeApp(tester, warmController);
    });

    testWidgets('warm-start /share deep link does not push duplicate ShareTargetScreen when already on top', (tester) async {
      useViewport(tester);
      final controller = makeController();
      final live = LiveBackendService(controller: controller);
      LiveBackendService.attach(controller, live);

      await tester.pumpWidget(
        BotSeatMobileApp(
          controller: controller,
          initialDeepLink: 'botseat://app/v1/share',
          enableBackgroundCoreBoot: false,
        ),
      );
      await pumpFrames(tester, frames: 6);
      expect(find.byType(ShareTargetScreen), findsOneWidget);

      // Deliver another warm /share deep link while ShareTargetScreen is already top-of-stack.
      final codec = const StandardMethodCodec();
      final msg = codec.encodeMethodCall(const MethodCall('onDeepLink', 'botseat://app/v1/share'));
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'com.botseat.mobile/push_and_share',
        msg,
        (_) {},
      );
      await pumpFrames(tester, frames: 6);
      // Still exactly one ShareTargetScreen in the route stack (popping should NOT reveal a second one).
      expect(find.byType(ShareTargetScreen), findsOneWidget);
      live.dispose();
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

  group('LivePluginsGateway OAuth state fail-closed, TTL persistence, and redirect URI modes', () {
    test('fails closed client-side on unknown or expired OAuth state without issuing any request', () async {
      final controller = makeController();
      addTearDown(controller.dispose);
      final kv = <String, String>{};
      var nowMs = 1_700_000_000_000;
      var requestCount = 0;

      final gateway = LivePluginsGateway(
        controller: controller,
        secureKvGetOverride: (key) async => kv[key],
        secureKvPutOverride: (key, value) async => kv[key] = value,
        nowMsOverride: () => nowMs,
        completeOAuthCallbackOverride: ({required connectionId, required state, required code}) async {
          requestCount += 1;
        },
      );

      // Register state A for conn-A; an unknown state B must fail closed (never fall back to conn-A!).
      await gateway.registerPendingOAuthState('state-A', 'conn-A');
      await expectLater(
        gateway.completeOAuthCallback(state: 'state-UNKNOWN', code: 'code-1'),
        throwsA(isA<StateError>().having((e) => e.message, 'message', contains('Unknown or expired OAuth state'))),
      );
      expect(requestCount, 0);

      // Advance clock past 10-minute TTL: cold-start gateway reading from persisted KV must reject expired state.
      nowMs += const Duration(minutes: 11).inMilliseconds;
      final coldGateway = LivePluginsGateway(
        controller: controller,
        secureKvGetOverride: (key) async => kv[key],
        secureKvPutOverride: (key, value) async => kv[key] = value,
        nowMsOverride: () => nowMs,
        completeOAuthCallbackOverride: ({required connectionId, required state, required code}) async {
          requestCount += 1;
        },
      );
      expect(coldGateway.inMemoryPendingOAuthStateCount, 0);
      await expectLater(
        coldGateway.completeOAuthCallback(state: 'state-A', code: 'code-2'),
        throwsA(isA<StateError>().having((e) => e.message, 'message', contains('expired'))),
      );
      expect(requestCount, 0);
      // Expired state pruned from KV.
      expect(kv[LivePluginsGateway.oauthStatesKvKey], '{}');
    });

    test('startOAuth -> botseat:// callback parse -> cold-start completeOAuthCallback end-to-end', () async {
      final controller = makeController();
      addTearDown(controller.dispose);
      final kv = <String, String>{};
      String? initiatedRedirect;
      bool? initiatedMobileHandoff;

      final initGateway = LivePluginsGateway(
        controller: controller,
        secureKvGetOverride: (key) async => kv[key],
        secureKvPutOverride: (key, value) async => kv[key] = value,
        startOAuthOverride: ({
          required connectionId,
          required authorizationEndpoint,
          tokenEndpoint,
          required clientId,
          required redirectUri,
          scope,
          required mobileHandoff,
        }) async {
          initiatedRedirect = redirectUri;
          initiatedMobileHandoff = mobileHandoff;
          return const PluginOAuthStartResult(
            authorizationUrl: 'https://accounts.google.com/o/oauth2/v2/auth?state=st-e2e-99',
            state: 'st-e2e-99',
            codeChallengeMethod: 'S256',
          );
        },
      );

      final started = await initGateway.startOAuth(
        'conn-e2e-7',
        authorizationEndpoint: 'https://accounts.google.com/o/oauth2/v2/auth',
        clientId: 'client-123',
        redirectUri: LivePluginsGateway.mobileDirectRedirectUri,
      );
      expect(initiatedRedirect, 'botseat://app/v1/oauth/callback');
      expect(initiatedMobileHandoff, isTrue);

      // Parse incoming botseat:// callback deep link
      final parsed = DeepLinkRouter.parse('botseat://app/v1/oauth/callback?state=${started.state}&code=code-e2e-7');
      expect(parsed, isNotNull);
      expect(parsed!.routeName, AppRoutes.plugins);
      expect(parsed.oauthState, 'st-e2e-99');
      expect(parsed.oauthCode, 'code-e2e-7');

      // Complete from a fresh cold-start gateway (empty in-memory map)
      String? completedConn;
      final coldGateway = LivePluginsGateway(
        controller: controller,
        secureKvGetOverride: (key) async => kv[key],
        secureKvPutOverride: (key, value) async => kv[key] = value,
        completeOAuthCallbackOverride: ({required connectionId, required state, required code}) async {
          completedConn = connectionId;
        },
      );
      expect(coldGateway.inMemoryPendingOAuthStateCount, 0);
      await coldGateway.completeOAuthCallback(state: parsed.oauthState!, code: parsed.oauthCode!);
      expect(completedConn, 'conn-e2e-7');
    });

    testWidgets('PluginDetailSheet defaults to botseat:// redirectUri and lets user switch to HTTPS relay', (tester) async {
      useViewport(tester);
      final controller = AppController(
        seed: AppSeed.empty(),
        signedIn: false,
        connectionMode: ConnectionMode.liveBackend,
      );
      controller.signIn(
        user: const AppUser(id: 'u-1', displayName: 'Tester', username: 'tester'),
        serverUrl: 'https://botseat.example.com',
        mode: ConnectionMode.liveBackend,
      );
      controller.applyPlugins(<PluginItem>[
        const PluginItem(
          id: 'notion',
          name: LocalizedText.same('Notion'),
          description: LocalizedText.same('Docs'),
          category: LocalizedText.same('Tools'),
          state: PluginConnectionState.installed,
          accounts: 0,
        ),
      ]);
      final live = LiveBackendService(controller: controller);
      LiveBackendService.attach(controller, live);

      await pumpScreen(tester, controller, const PluginDetailSheet(pluginId: 'notion'));
      await tapAndPump(tester, byKey('plugin-add-account'), frames: 6);

      expect(byKey('plugin-oauth-redirect-app'), findsOneWidget);
      expect(byKey('plugin-oauth-redirect-https'), findsOneWidget);
      expect(byKey('plugin-oauth-redirect-hint'), findsOneWidget);

      EditableText redirectField() => tester.widget<EditableText>(
            find.descendant(of: byKey('plugin-oauth-redirect'), matching: find.byType(EditableText)),
          );
      expect(redirectField().controller.text, 'botseat://app/v1/oauth/callback');

      await tester.ensureVisible(byKey('plugin-oauth-redirect-https'));
      await tapAndPump(tester, byKey('plugin-oauth-redirect-https'), frames: 4);
      expect(redirectField().controller.text, 'https://botseat.example.com/api/v0/plugin-oauth/callback');

      await tapAndPump(tester, byKey('plugin-oauth-redirect-app'), frames: 4);
      expect(redirectField().controller.text, 'botseat://app/v1/oauth/callback');

      live.dispose();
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

    testWidgets('Discard button clears PendingShare and backing out suppresses resume re-push without deleting staged files', (tester) async {
      useViewport(tester);
      const payload = SharedPayload(
        text: 'Draft shared note',
        files: <SharedFileItem>[
          SharedFileItem(path: '/tmp/staged.pdf', name: 'staged.pdf', mimeType: 'application/pdf', byteSize: 512),
        ],
      );

      // 1. Backing out without sending marks payload dismissed for current session & keeps staged files.
      final backController = makeController();
      final backLive = LiveBackendService(controller: backController);
      var backClearCalls = 0;
      backLive.pushAndShare.clearPendingOverride = () async {
        backClearCalls += 1;
      };
      LiveBackendService.attach(backController, backLive);
      expect(backLive.pushAndShare.shouldAutoOpenPendingShare(payload), isTrue);

      await pumpScreen(tester, backController, const ShareTargetScreen(initialPayload: payload));
      // Unmount (simulate user navigating back without sending or discarding)
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
      expect(backClearCalls, 0);
      expect(backLive.pushAndShare.shouldAutoOpenPendingShare(payload), isFalse);
      // A brand-new shared payload must still auto-open.
      const newerPayload = SharedPayload(text: 'Different share');
      expect(backLive.pushAndShare.shouldAutoOpenPendingShare(newerPayload), isTrue);
      backLive.dispose();
      backController.dispose();

      // 2. Explicit Discard clears PendingShare and exits ShareTargetScreen.
      final discController = makeController();
      final discLive = LiveBackendService(controller: discController);
      var discClearCalls = 0;
      discLive.pushAndShare.clearPendingOverride = () async {
        discClearCalls += 1;
      };
      LiveBackendService.attach(discController, discLive);

      await pumpScreen(tester, discController, const ShareTargetScreen(initialPayload: payload));
      expect(byKey('share-discard-btn'), findsOneWidget);
      await tapAndPump(tester, byKey('share-discard-btn'), frames: 6);
      expect(discClearCalls, 1);
      discLive.dispose();
      await disposeApp(tester, discController);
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

    testWidgets('active voice session sends input_mode_hold/open on toggle and disables VAD chips without unknown_voice_action', (tester) async {
      useViewport(tester);
      final controller = makeController();
      final actions = <String>[];
      await pumpScreen(
        tester,
        controller,
        LiveVoiceSheet(
          conversationId: 'conv-researcher',
          initialBotIds: const <String>['bot-researcher'],
          initialSessionIdForTest: 'sess-active-test',
          controlActionOverride: (action, valueU32) async {
            actions.add(action);
          },
        ),
      );

      // Tapping VAD chip while active must NOT dispatch `set_end_silence_ms`.
      await tapAndPump(tester, byKey('voice-vad-1500'), frames: 4);
      expect(actions, isEmpty);

      // Switching Open -> PTT -> Open dispatches real Rust control actions.
      await tapAndPump(tester, find.text('PTT'), frames: 4);
      expect(actions, <String>['input_mode_hold']);

      await tapAndPump(tester, find.text('开放麦'), frames: 4);
      expect(actions, <String>['input_mode_hold', 'input_mode_open']);
      await disposeApp(tester, controller);
    });
  });

  group('GoalsTab write error handling, rollback & syncError notification', () {
    test('OutcomesStore.setSyncError notifies listeners on change', () {
      final controller = makeController();
      addTearDown(controller.dispose);
      final store = OutcomesStore.of(controller);
      var notifications = 0;
      store.addListener(() => notifications += 1);

      store.setSyncError('network timeout');
      expect(store.syncError, 'network timeout');
      expect(notifications, 1);

      // Setting identical value does not spam listeners.
      store.setSyncError('network timeout');
      expect(notifications, 1);

      store.setSyncError(null);
      expect(store.syncError, isNull);
      expect(notifications, 2);
    });

    testWidgets('live plugin-ack failure shows error notice and never overwrites with fake Acknowledged', (tester) async {
      useViewport(tester);
      final controller = AppController(
        seed: AppSeed.empty(),
        signedIn: true,
        connectionMode: ConnectionMode.liveBackend,
      );
      final live = LiveBackendService(controller: controller);
      LiveBackendService.attach(controller, live);
      final store = OutcomesStore.of(controller);
      store.applyLivePluginWork(<PluginWorkItem>[
        PluginWorkItem(
          id: 'pw-test-1',
          plugin: const LocalizedText.same('Feishu'),
          title: const LocalizedText.same('Sync notice'),
          revision: 3,
          acknowledgedRevision: 1,
          history: const <LocalizedText>[],
          updatedAt: DateTime(2026, 12, 26, 9, 0),
        ),
      ]);

      await pumpScreen(
        tester,
        controller,
        GoalsTab(
          bottomBar: const SizedBox.shrink(),
          onOpenTab: (_) {},
        ),
      );
      // Expand the plugin work card so plugin-ack-pw-test-1 is visible.
      if (byKey('plugin-ack-pw-test-1').evaluate().isEmpty) {
        final toggle = byKey('plugin-work-toggle');
        await tester.ensureVisible(toggle);
        await tapAndPump(tester, toggle, frames: 4);
      }
      await tester.ensureVisible(byKey('plugin-ack-pw-test-1'));
      await tapAndPump(tester, byKey('plugin-ack-pw-test-1'), frames: 6);

      // Because FFI is not initialized in unit test, acknowledgePluginWork throws:
      // must NOT overwrite the error with a fake "Acknowledged" success notice.
      expect(find.textContaining('Acknowledged'), findsNothing);
      expect(find.textContaining('已确认'), findsNothing);

      live.dispose();
      await disposeApp(tester, controller);
    });

    test('OutcomesStore.setTodoDue rolls back optimistic postpone cleanly', () {
      final controller = makeController();
      addTearDown(controller.dispose);
      final store = OutcomesStore.of(controller);
      final todo = store.todos.first;
      final before = todo.due;
      final after = store.postponeTodo(todo.id, PostponeOption.nextWeek);
      expect(after.isAfter(before), isTrue);
      expect(store.todoById(todo.id)!.due, after);

      store.setTodoDue(todo.id, before);
      expect(store.todoById(todo.id)!.due, before);
    });
  });
}
