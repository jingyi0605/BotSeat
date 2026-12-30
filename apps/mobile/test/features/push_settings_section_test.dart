import 'dart:convert';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/push_settings_section.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
import 'package:botseat_mobile/live/push_route.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

PushRouteInfo route({
  String mode = 'local_only',
  bool canManage = true,
  bool managedByEnterprise = false,
  bool enterpriseRouteConfigured = false,
  bool official = false,
  bool termsOutdated = false,
  Map<String, dynamic>? device,
}) =>
    PushRouteInfo.fromJson(<String, dynamic>{
      'mode': mode,
      'official': official,
      'canManage': canManage,
      'managedByEnterprise': managedByEnterprise,
      'enterpriseRouteConfigured': enterpriseRouteConfigured,
      'termsOutdated': termsOutdated,
      'termsAcceptedVersion': official ? 3 : null,
      'termsAcceptedAt': official ? '2026-12-30T08:00:00Z' : null,
      'device': device,
    });

void main() {
  group('push state mapping', () {
    test('push method follows the Android channel and the iOS route', () {
      expect(pushMethodFor(isAndroid: true, channel: PushChannel.keepConnection), PushMethod.local);
      expect(pushMethodFor(isAndroid: true, channel: PushChannel.fcm), PushMethod.official);
      expect(pushMethodFor(isAndroid: true, channel: PushChannel.unifiedPush), PushMethod.unifiedPush);
      expect(pushMethodFor(isAndroid: true), PushMethod.local);
      expect(pushMethodFor(isAndroid: false, route: route()), PushMethod.local);
      expect(pushMethodFor(isAndroid: false, route: route(mode: 'relay')), PushMethod.official);
      expect(pushMethodFor(isAndroid: false, route: route(mode: 'direct')), PushMethod.local);
    });

    test('android auto selection prefers FCM only when relay/direct and Play services exist', () {
      const withFcm = AndroidPushCapabilities(fcmAvailable: true);
      const withoutFcm = AndroidPushCapabilities();
      expect(chooseAndroidChannel(route: route(mode: 'relay'), caps: withFcm), PushChannel.fcm);
      // The official app's FCM tokens are only reachable through the relay.
      expect(chooseAndroidChannel(route: route(mode: 'direct'), caps: withFcm), PushChannel.keepConnection);
      expect(chooseAndroidChannel(route: route(mode: 'relay', termsOutdated: true), caps: withFcm), PushChannel.keepConnection);
      expect(chooseAndroidChannel(route: route(mode: 'relay'), caps: withoutFcm), PushChannel.keepConnection);
      expect(chooseAndroidChannel(route: route(), caps: withFcm), PushChannel.keepConnection);
      expect(chooseAndroidChannel(route: null, caps: withFcm), PushChannel.keepConnection);
    });

    test('manual choices stay while usable and fall back when the route changes', () {
      const manualUp = AndroidPushCapabilities(
        channel: PushChannel.unifiedPush,
        channelManual: true,
        unifiedPushDistributors: <String>['io.heckel.ntfy'],
      );
      expect(chooseAndroidChannel(route: route(mode: 'relay'), caps: manualUp), PushChannel.unifiedPush);
      // UnifiedPush is not limited by local_only (requirements 7.2).
      expect(chooseAndroidChannel(route: route(), caps: manualUp), PushChannel.unifiedPush);
      const manualUpNoDistributor = AndroidPushCapabilities(channel: PushChannel.unifiedPush, channelManual: true);
      expect(chooseAndroidChannel(route: route(), caps: manualUpNoDistributor), PushChannel.keepConnection);
      const manualKeep =
          AndroidPushCapabilities(fcmAvailable: true, channel: PushChannel.keepConnection, channelManual: true);
      expect(chooseAndroidChannel(route: route(mode: 'relay'), caps: manualKeep), PushChannel.keepConnection);
      const autoFcm = AndroidPushCapabilities(fcmAvailable: true, channel: PushChannel.fcm);
      expect(chooseAndroidChannel(route: route(), caps: autoFcm), PushChannel.keepConnection);
    });

    test('route JSON maps device result and enterprise flags', () {
      final r = route(mode: 'relay', official: true, device: <String, dynamic>{
        'provider': 'fcm',
        'active': true,
        'localOnlyRoute': false,
        'lastResult': 'delivered',
        'lastAt': '2026-12-30T08:00:00Z',
      });
      expect(r.backgroundEnabled, isTrue);
      expect(r.device?.lastResult, 'delivered');
      expect(route(managedByEnterprise: true).managedByEnterprise, isTrue);
    });
  });

  group('PushSettingsSection', () {
    late List<String> calls;
    late List<String> native;

    LivePushAndShareGateway gateway(
      dynamic controller,
      PushRouteInfo r, {
      bool android = true,
      PushChannel channel = PushChannel.keepConnection,
      bool fcmAvailable = true,
    }) {
      calls = <String>[];
      native = <String>[];
      final gw = LivePushAndShareGateway(
        controller: controller,
        platformOverride: android ? 'android' : 'ios',
        apiRequestOverride: ({required method, required apiPath, bodyJson}) async {
          calls.add('$method $apiPath ${bodyJson ?? ''}'.trim());
          if (apiPath.contains('official-terms')) {
            return jsonEncode(<String, dynamic>{
              'version': 3,
              'minVersion': 1,
              'summary': <String, String>{'zh-CN': '中文摘要', 'en-US': 'English summary'},
              'termsUrl': 'https://push.botseat.cc/terms',
              'privacyUrl': 'https://push.botseat.cc/privacy',
            });
          }
          return '{}';
        },
        pushChannelOverride: (method, [args]) async {
          native.add(method == 'selectChannel' ? '$method ${(args as Map?)?['channel']}' : method);
          return null;
        },
      );
      gw.syncState.value = PushSyncState(
        channel: android ? channel : PushChannel.apns,
        route: r,
        capabilities: AndroidPushCapabilities(fcmAvailable: fcmAvailable),
      );
      return gw;
    }

    Widget host(LivePushAndShareGateway gw, {bool android = true}) => ShellPage(
          title: 'push',
          children: <Widget>[
            PushSettingsSection(
              gateway: gw,
              installationId: 'inst-1',
              scope: 'a' * 64,
              isAndroid: android,
              testPollDelay: Duration.zero,
            ),
          ],
        );

    void tall(WidgetTester tester) {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(800, 3200);
      addTearDown(tester.view.reset);
    }

    Finder key(String k) => find.byKey(ValueKey<String>(k));

    testWidgets('shows three methods and only the selected method settings', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route());
      await pumpScreen(tester, controller, host(gw));
      expect(key('push-method-local'), findsOneWidget);
      expect(key('push-method-official'), findsOneWidget);
      expect(key('push-method-unifiedPush'), findsOneWidget);
      expect(find.text('本地推送'), findsWidgets);
      expect(find.text('BotSeat 官方推送'), findsOneWidget);
      expect(key('push-detail-local'), findsOneWidget);
      expect(key('push-detail-official'), findsNothing);
      expect(key('push-detail-unifiedpush'), findsNothing);
      expect(key('push-terms-summary'), findsNothing);
      await disposeApp(tester, controller);
    });

    testWidgets('before the first sync nothing is selected and no settings are shown', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route());
      gw.syncState.value = null;
      await pumpScreen(tester, controller, host(gw));
      expect(find.text('正在检测…'), findsWidgets);
      expect(key('push-detail-local'), findsNothing);
      expect(key('push-detail-official'), findsNothing);
      await disposeApp(tester, controller);
    });

    testWidgets('iOS lists local and official only', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route(), android: false);
      await pumpScreen(tester, controller, host(gw, android: false));
      expect(key('push-method-unifiedPush'), findsNothing);
      expect(key('push-detail-local'), findsOneWidget);
      await disposeApp(tester, controller);
    });

    testWidgets('enterprise without relay explains the admin and blocks the official method', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route(managedByEnterprise: true, canManage: false));
      await pumpScreen(tester, controller, host(gw));
      expect(find.text('企业管理员尚未开启后台推送'), findsOneWidget);
      await tester.tap(key('push-method-official'));
      await pumpFrames(tester);
      expect(calls.any((c) => c.contains('official-terms')), isFalse);
      await disposeApp(tester, controller);
    });

    testWidgets('choosing official opens the terms sheet and PUTs only after agreement', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route());
      await pumpScreen(tester, controller, host(gw));
      await tester.tap(key('push-method-official'));
      await pumpFrames(tester, frames: 6);
      expect(key('push-terms-sheet'), findsOneWidget);
      expect(find.text('中文摘要'), findsOneWidget);

      await tester.tap(key('push-consent-confirm'));
      await pumpFrames(tester);
      expect(calls.any((c) => c.startsWith('PUT')), isFalse);

      await tester.tap(key('push-consent-check'));
      await pumpFrames(tester);
      await tester.tap(key('push-consent-confirm'));
      await pumpFrames(tester, frames: 6);
      final put = calls.firstWhere((c) => c.startsWith('PUT /api/v0/notification-route'));
      expect(jsonDecode(put.split(' ').skip(2).join(' ')), <String, dynamic>{
        'mode': 'relay',
        'acceptedTermsVersion': 3,
      });
      expect(native, contains('selectChannel fcm'));
      await disposeApp(tester, controller);
    });

    testWidgets('cancelling the terms sheet keeps the route unchanged', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route());
      await pumpScreen(tester, controller, host(gw));
      await tester.tap(key('push-method-official'));
      await pumpFrames(tester, frames: 6);
      await tester.tap(key('push-consent-cancel'));
      await pumpFrames(tester, frames: 6);
      expect(calls.any((c) => c.startsWith('PUT')), isFalse);
      expect(native.any((c) => c.startsWith('selectChannel')), isFalse);
      await disposeApp(tester, controller);
    });

    testWidgets('direct server still asks for the terms; cancel restores the previous method', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route(mode: 'direct'));
      await pumpScreen(tester, controller, host(gw));
      Finder checkIn(String row) =>
          find.descendant(of: key(row), matching: find.byIcon(BotSeatIcons.check));
      expect(checkIn('push-method-local'), findsOneWidget);

      await tester.tap(key('push-method-official'));
      await pumpFrames(tester, frames: 6);
      expect(key('push-terms-sheet'), findsOneWidget);
      expect(checkIn('push-method-official'), findsOneWidget);
      expect(checkIn('push-method-local'), findsNothing);

      await tester.tap(key('push-consent-cancel'));
      await pumpFrames(tester, frames: 6);
      expect(checkIn('push-method-local'), findsOneWidget);
      expect(checkIn('push-method-official'), findsNothing);
      expect(key('push-detail-local'), findsOneWidget);
      expect(native.any((c) => c.startsWith('selectChannel')), isFalse);
      await disposeApp(tester, controller);
    });

    testWidgets('active relay selects the official method and shows status and a confirmed disable', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route(mode: 'relay', official: true), channel: PushChannel.fcm);
      await pumpScreen(tester, controller, host(gw));
      expect(key('push-detail-official'), findsOneWidget);
      expect(find.text('已开启 · 条款 v3'), findsOneWidget);
      await tester.ensureVisible(key('push-official-disable'));
      await tester.tap(key('push-official-disable'));
      await pumpFrames(tester, frames: 6);
      expect(calls.any((c) => c.startsWith('PUT')), isFalse);
      await tester.tap(find.byKey(const ValueKey<String>('confirm-sheet-confirm')));
      await pumpFrames(tester, frames: 6);
      expect(calls.any((c) => c.startsWith('PUT /api/v0/notification-route') && c.contains('local_only')), isTrue,
          reason: calls.toString());
      await disposeApp(tester, controller);
    });

    testWidgets('outdated terms fall back to local and selecting official asks again', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route(mode: 'relay', official: true, termsOutdated: true));
      await pumpScreen(tester, controller, host(gw));
      expect(find.text('服务条款已更新，选择后重新同意即可恢复'), findsOneWidget);
      await tester.tap(key('push-method-official'));
      await pumpFrames(tester, frames: 6);
      expect(key('push-terms-sheet'), findsOneWidget);
      await disposeApp(tester, controller);
    });

    testWidgets('unifiedpush settings show distributor state', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = gateway(controller, route(), channel: PushChannel.unifiedPush);
      await pumpScreen(tester, controller, host(gw));
      expect(key('push-detail-unifiedpush'), findsOneWidget);
      expect(key('push-up-distributor'), findsOneWidget);
      expect(key('push-detail-local'), findsNothing);
      await disposeApp(tester, controller);
    });

    testWidgets('test push posts and shows the polled delivery result', (tester) async {
      tall(tester);
      final controller = makeController();
      final gw = LivePushAndShareGateway(
        controller: controller,
        platformOverride: 'android',
        apiRequestOverride: ({required method, required apiPath, bodyJson}) async {
          if (method == 'GET') {
            return jsonEncode(<String, dynamic>{
              'mode': 'relay',
              'device': <String, dynamic>{
                'provider': 'fcm',
                'active': true,
                'localOnlyRoute': false,
                'lastResult': 'delivered'
              },
            });
          }
          return '{"outboxId":"o1"}';
        },
      );
      gw.syncState.value = PushSyncState(channel: PushChannel.fcm, route: route(mode: 'relay'));
      await pumpScreen(tester, controller, host(gw));
      await tester.ensureVisible(key('push-test-row'));
      await tester.tap(key('push-test-row'));
      await pumpFrames(tester, frames: 5);
      expect(find.text('测试结果：delivered'), findsOneWidget);
      await disposeApp(tester, controller);
    });
  });
}
