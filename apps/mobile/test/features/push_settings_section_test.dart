import 'dart:convert';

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
    test('notices distinguish enterprise and personal local-only routes', () {
      expect(pushNoticeFor(route(managedByEnterprise: true)), PushNotice.enterpriseNotEnabled);
      expect(pushNoticeFor(route()), PushNotice.serverNotEnabled);
      expect(pushNoticeFor(route(mode: 'relay')), PushNotice.none);
      expect(pushNoticeFor(route(managedByEnterprise: true, enterpriseRouteConfigured: true, mode: 'relay')), PushNotice.none);
      expect(pushNoticeFor(null), PushNotice.none);
    });

    test('android auto selection prefers FCM only when relay/direct and Play services exist', () {
      const withFcm = AndroidPushCapabilities(fcmAvailable: true);
      const withoutFcm = AndroidPushCapabilities();
      expect(chooseAndroidChannel(route: route(mode: 'relay'), caps: withFcm), PushChannel.fcm);
      expect(chooseAndroidChannel(route: route(mode: 'direct'), caps: withFcm), PushChannel.fcm);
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
      const manualKeep = AndroidPushCapabilities(fcmAvailable: true, channel: PushChannel.keepConnection, channelManual: true);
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
      expect(r.showOfficialEntry, isTrue);
      expect(route(managedByEnterprise: true).showOfficialEntry, isFalse);
      expect(route(canManage: false).showOfficialEntry, isFalse);
    });
  });

  group('PushSettingsSection', () {
    late List<String> calls;

    LivePushAndShareGateway gateway(dynamic controller, PushRouteInfo r, {bool android = true}) {
      calls = <String>[];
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
        pushChannelOverride: (method, [args]) async => null,
      );
      gw.syncState.value = PushSyncState(
        channel: android ? PushChannel.keepConnection : PushChannel.apns,
        route: r,
        capabilities: const AndroidPushCapabilities(fcmAvailable: false),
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

    testWidgets('shows route, channel and personal local-only explanation', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(800, 3200);
      addTearDown(tester.view.reset);
      final controller = makeController();
      final gw = gateway(controller, route());
      await pumpScreen(tester, controller, host(gw));
      expect(find.byKey(const ValueKey<String>('push-route-notice')), findsOneWidget);
      expect(find.text('服务器未开启后台推送'), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('push-official-enable')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('push-switch-unifiedpush')), findsOneWidget);
      await disposeApp(tester, controller);
    });

    testWidgets('enterprise without relay is read-only with admin message and no official entry', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(800, 3200);
      addTearDown(tester.view.reset);
      final controller = makeController();
      final gw = gateway(controller, route(managedByEnterprise: true, canManage: false));
      await pumpScreen(tester, controller, host(gw));
      expect(find.text('企业管理员尚未开启后台推送'), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('push-official-enable')), findsNothing);
      await disposeApp(tester, controller);
    });

    testWidgets('official consent requires the checkbox before PUT with the terms version', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(800, 3200);
      addTearDown(tester.view.reset);
      final controller = makeController();
      final gw = gateway(controller, route());
      await pumpScreen(tester, controller, host(gw));
      await tester.ensureVisible(find.byKey(const ValueKey<String>('push-official-enable')));
      await tester.tap(find.byKey(const ValueKey<String>('push-official-enable')));
      await pumpFrames(tester);
      expect(find.text('中文摘要'), findsOneWidget);

      await tester.ensureVisible(find.byKey(const ValueKey<String>('push-consent-confirm')));
      await tester.tap(find.byKey(const ValueKey<String>('push-consent-confirm')));
      await pumpFrames(tester);
      expect(calls.any((c) => c.startsWith('PUT')), isFalse);

      await tester.tap(find.byKey(const ValueKey<String>('push-consent-check')));
      await pumpFrames(tester);
      await tester.tap(find.byKey(const ValueKey<String>('push-consent-confirm')));
      await pumpFrames(tester);
      final put = calls.firstWhere((c) => c.startsWith('PUT /api/v0/notification-route'));
      expect(jsonDecode(put.split(' ').skip(2).join(' ')), <String, dynamic>{
        'mode': 'relay',
        'acceptedTermsVersion': 3,
      });
      await disposeApp(tester, controller);
    });

    testWidgets('enabled relay shows accepted version, disable action and re-accept prompt', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(800, 3200);
      addTearDown(tester.view.reset);
      final controller = makeController();
      final gw = gateway(controller, route(mode: 'relay', official: true, termsOutdated: true));
      await pumpScreen(tester, controller, host(gw));
      expect(find.byKey(const ValueKey<String>('push-official-accepted')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('push-official-reaccept')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const ValueKey<String>('push-official-disable')));
      await tester.tap(find.byKey(const ValueKey<String>('push-official-disable')));
      await pumpFrames(tester);
      expect(calls.any((c) => c.startsWith('PUT /api/v0/notification-route') && c.contains('local_only')), isTrue, reason: calls.toString());
      await disposeApp(tester, controller);
    });

    testWidgets('test push posts and shows the polled delivery result', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(800, 3200);
      addTearDown(tester.view.reset);
      final controller = makeController();
      final gw = LivePushAndShareGateway(
        controller: controller,
        platformOverride: 'android',
        apiRequestOverride: ({required method, required apiPath, bodyJson}) async {
          if (method == 'GET') {
            return jsonEncode(<String, dynamic>{
              'mode': 'relay',
              'device': <String, dynamic>{'provider': 'fcm', 'active': true, 'localOnlyRoute': false, 'lastResult': 'delivered'},
            });
          }
          return '{"outboxId":"o1"}';
        },
      );
      gw.syncState.value = PushSyncState(channel: PushChannel.fcm, route: route(mode: 'relay'));
      await pumpScreen(tester, controller, host(gw));
      await tester.ensureVisible(find.byKey(const ValueKey<String>('push-test-row')));
      await tester.tap(find.byKey(const ValueKey<String>('push-test-row')));
      await pumpFrames(tester, frames: 5);
      expect(find.text('测试结果：delivered'), findsOneWidget);
      await disposeApp(tester, controller);
    });
  });
}
