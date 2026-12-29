import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

typedef _ApiHandler = Future<String> Function(String method, String apiPath, String? bodyJson);

class _FakeLiveBackendService extends LiveBackendService {
  _FakeLiveBackendService(AppController controller, this.handler) : super(controller: controller);

  final _ApiHandler handler;
  final List<({String method, String path, String? body})> calls = <({String method, String path, String? body})>[];

  @override
  Future<String> apiRequest({required String method, required String apiPath, String? bodyJson}) {
    calls.add((method: method, path: apiPath, body: bodyJson));
    return handler(method, apiPath, bodyJson);
  }
}

AppController _makeLiveController({String spaceId = 'space-a', List<BotProfile> bots = const <BotProfile>[]}) {
  final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend, signedIn: true);
  controller.addSpace(
    SavedSpace(
      id: spaceId,
      kind: SpaceKind.personal,
      name: AppController.defaultPersonalName,
      serverUrl: 'https://botseat.test',
    ),
  );
  if (bots.isNotEmpty) {
    controller.applyBots(bots);
  }
  return controller;
}

void main() {
  group('Stream replies account preferences sync and toggle reconciliation', () {
    test('applies streamBotReplies from server payload and falls back to feature-settings on 404', () async {
      final controller = _makeLiveController();
      addTearDown(controller.dispose);

      var prefsReturns404 = false;
      var serverStream = false;
      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        if (method == 'GET' && path == '/api/v0/user-preferences') {
          if (prefsReturns404) throw StateError('HTTP 404 Not Found');
          return jsonEncode(<String, Object>{
            'accent': 'blue',
            'spaceName': 'My Space',
            'streamBotReplies': serverStream,
          });
        }
        if (method == 'GET' && path == '/api/v0/feature-settings') {
          return jsonEncode(<String, Object>{'outcomesEnabled': true, 'streamBotReplies': serverStream});
        }
        if (method == 'GET' && path == '/api/v0/notification-preferences') {
          return jsonEncode(<String, Object>{'smartEnabled': true, 'botMessageLevel': 'every_message'});
        }
        if (method == 'GET' && path == '/api/v0/time-zone') {
          return jsonEncode(<String, Object?>{'timeZone': 'Asia/Shanghai', 'overrideTimeZone': null});
        }
        return '{}';
      });
      addTearDown(live.dispose);

      expect(controller.settings.streamReplies, isTrue);
      await live.refreshPreferences();
      expect(controller.settings.streamReplies, isFalse);
      expect(controller.accent, AccentColor.blue);
      expect(controller.personalSpaceName, 'My Space');

      // Simulate an older server returning 404 on /user-preferences:
      // falls back to /feature-settings without clobbering accent or spaceName.
      prefsReturns404 = true;
      serverStream = true;
      await live.refreshPreferences();
      expect(controller.settings.streamReplies, isTrue);
      expect(controller.accent, AccentColor.blue);
      expect(controller.personalSpaceName, 'My Space');
    });

    test('reconciles streamBotReplies after toggle even with concurrent SSE refresh, and reverts on failure', () async {
      final controller = _makeLiveController();
      addTearDown(controller.dispose);

      final patchCompleter = Completer<String>();
      var serverStream = true;
      var failNextPatch = false;
      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        if (method == 'GET' && path == '/api/v0/user-preferences') {
          return jsonEncode(<String, Object>{'accent': 'black', 'spaceName': '', 'streamBotReplies': serverStream});
        }
        if (method == 'PATCH' && path == '/api/v0/user-preferences') {
          if (failNextPatch) throw StateError('network offline');
          return patchCompleter.future;
        }
        if (method == 'GET' && path == '/api/v0/notification-preferences') {
          return jsonEncode(<String, Object>{'smartEnabled': true, 'botMessageLevel': 'every_message'});
        }
        if (method == 'GET' && path == '/api/v0/time-zone') {
          return jsonEncode(<String, Object?>{'timeZone': 'UTC', 'overrideTimeZone': null});
        }
        return '{}';
      });
      addTearDown(live.dispose);

      // Initial server hydration confirms true.
      await live.refreshPreferences();
      expect(controller.settings.streamReplies, isTrue);

      // Toggle false -> optimistically updates immediately.
      final saveFuture = live.savePreferences(<String, Object>{'streamBotReplies': false});
      expect(controller.settings.streamReplies, isFalse);

      // Concurrent refresh (simulating SSE settings.preferences.updated arriving
      // before the PATCH response returns) must NOT drop the PATCH reconciliation.
      final concurrentRefresh = live.refreshPreferences();
      serverStream = false;
      patchCompleter.complete(
        jsonEncode(<String, Object>{'accent': 'black', 'spaceName': '', 'streamBotReplies': false}),
      );
      await Future.wait<void>(<Future<void>>[saveFuture, concurrentRefresh]);
      expect(controller.settings.streamReplies, isFalse);

      // Next toggle fails -> optimistically flips to true, then reverts to confirmed false.
      failNextPatch = true;
      await live.saveSetting(() => live.savePreferences(<String, Object>{'streamBotReplies': true}));
      expect(controller.settings.streamReplies, isFalse);
      expect(controller.preferenceSaveFailed, isTrue);
    });

    test('falls back to PATCH /api/v0/feature-settings when /user-preferences returns 404 on toggle', () async {
      final controller = _makeLiveController();
      addTearDown(controller.dispose);

      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        if (method == 'PATCH' && path == '/api/v0/user-preferences') {
          throw StateError('HTTP 404 Not Found');
        }
        if (method == 'PATCH' && path == '/api/v0/feature-settings') {
          final parsed = jsonDecode(body!) as Map<String, dynamic>;
          return jsonEncode(<String, Object>{'streamBotReplies': parsed['streamBotReplies'] == true});
        }
        return '{}';
      });
      addTearDown(live.dispose);

      await live.savePreferences(<String, Object>{'streamBotReplies': false});
      expect(controller.settings.streamReplies, isFalse);
      expect(live.calls.any((c) => c.method == 'PATCH' && c.path == '/api/v0/feature-settings'), isTrue);
    });

    testWidgets('opening Settings screen fetches streamBotReplies from server and toggles cleanly', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController();

      var serverStream = false;
      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        if (method == 'GET' && path == '/api/v0/user-preferences') {
          return jsonEncode(<String, Object>{'accent': 'black', 'spaceName': '', 'streamBotReplies': serverStream});
        }
        if (method == 'PATCH' && path == '/api/v0/user-preferences') {
          final parsed = jsonDecode(body!) as Map<String, dynamic>;
          serverStream = parsed['streamBotReplies'] != false;
          return jsonEncode(<String, Object>{'accent': 'black', 'spaceName': '', 'streamBotReplies': serverStream});
        }
        if (method == 'GET' && path == '/api/v0/notification-preferences') {
          return jsonEncode(<String, Object>{'smartEnabled': true, 'botMessageLevel': 'every_message'});
        }
        if (method == 'GET' && path == '/api/v0/time-zone') {
          return jsonEncode(<String, Object?>{'timeZone': 'Asia/Shanghai', 'overrideTimeZone': null});
        }
        if (method == 'GET' && path == '/api/v0/bots') {
          return jsonEncode(<String, Object>{'bots': const <Object>[]});
        }
        return '{}';
      });
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      await pumpRoute(tester, controller, AppRoutes.settings);
      expect(controller.settings.streamReplies, isFalse);

      final toggleFinder = find.byWidgetPredicate(
        (w) => w is CapsuleToggle && (w.semanticLabel == '流式显示回复' || w.semanticLabel == 'Stream replies'),
      );
      expect(toggleFinder, findsOneWidget);
      expect(tester.widget<CapsuleToggle>(toggleFinder).value, isFalse);

      await tapAndPump(tester, toggleFinder);
      expect(serverStream, isTrue);
      expect(controller.settings.streamReplies, isTrue);
      expect(tester.widget<CapsuleToggle>(toggleFinder).value, isTrue);

      await disposeApp(tester, controller);
    });

    test('switching spaces updates streamBotReplies to the new space server value', () async {
      final controller = _makeLiveController(spaceId: 'space-a');
      controller.addSpace(
        const SavedSpace(
          id: 'space-b',
          kind: SpaceKind.personal,
          name: AppController.defaultPersonalName,
          serverUrl: 'https://second.test',
        ),
        activate: false,
      );
      addTearDown(controller.dispose);

      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        final spaceId = controller.activeSpace?.id;
        if (method == 'GET' && path == '/api/v0/user-preferences') {
          return jsonEncode(<String, Object>{
            'accent': spaceId == 'space-b' ? 'green' : 'blue',
            'spaceName': '',
            'streamBotReplies': spaceId == 'space-b',
          });
        }
        if (method == 'GET' && path == '/api/v0/notification-preferences') {
          return jsonEncode(<String, Object>{'smartEnabled': true, 'botMessageLevel': 'every_message'});
        }
        if (method == 'GET' && path == '/api/v0/time-zone') {
          return jsonEncode(<String, Object?>{'timeZone': 'UTC', 'overrideTimeZone': null});
        }
        return '{}';
      });
      addTearDown(live.dispose);

      await live.refreshPreferences();
      expect(controller.settings.streamReplies, isFalse);
      expect(controller.accent, AccentColor.blue);

      controller.switchSpace('space-b');
      await live.refreshPreferences();
      expect(controller.settings.streamReplies, isTrue);
      expect(controller.accent, AccentColor.green);
    });
  });

  group('Multi-bot routines aggregation, display, and live actions', () {
    const botAlpha = BotProfile(
      id: 'bot-alpha',
      name: LocalizedText('雪兔', 'Snow Bunny'),
      avatar: BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.round),
      description: LocalizedText.same('Alpha'),
    );
    const botBeta = BotProfile(
      id: 'bot-beta',
      name: LocalizedText('寻风', 'Wind Seeker'),
      avatar: BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.round),
      description: LocalizedText.same('Beta'),
    );
    const botGamma = BotProfile(
      id: 'bot-gamma',
      name: LocalizedText('小灶', 'Kitchen Bot'),
      avatar: BotAvatarSpec(BotAvatarColor.green, BotAvatarShape.round),
      description: LocalizedText.same('Gamma'),
    );

    test('aggregates routines from all owned bots and parses server snake_case payloads', () async {
      final controller = _makeLiveController(bots: const <BotProfile>[botAlpha, botBeta, botGamma]);
      addTearDown(controller.dispose);

      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        if (method == 'GET' && path == '/api/v0/bots/bot-alpha/routines') {
          return jsonEncode(<String, Object>{
            'routines': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'rt-1',
                'bot_id': 'bot-alpha',
                'name': '每日早报',
                'prompt': '总结今日重点',
                'schedule_kind': 'cron',
                'cron_expression': '0 8 * * *',
                'trigger_config': <String, Object>{
                  'schedules': <String>['0 8 * * *'],
                },
                'enabled': true,
              },
              <String, Object?>{
                'id': 'rt-2',
                'bot_id': 'bot-alpha',
                'name': '每周复盘',
                'prompt': '整理本周进展',
                'schedule_kind': 'cron',
                'cron_expression': '0 18 * * 5',
                'trigger_config': <String, Object>{
                  'schedules': <String>['0 18 * * 5'],
                },
                'enabled': false,
              },
            ],
          });
        }
        if (method == 'GET' && path == '/api/v0/bots/bot-beta/routines') {
          return jsonEncode(<String, Object>{
            'routines': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'rt-3',
                'bot_id': 'bot-beta',
                'name': '行情巡检',
                'prompt': '检查价格波动',
                'schedule_kind': 'interval',
                'interval_seconds': 1800,
                'trigger_config': <String, Object>{},
                'enabled': true,
              },
            ],
          });
        }
        if (method == 'GET' && path == '/api/v0/bots/bot-gamma/routines') {
          return jsonEncode(<String, Object>{'routines': const <Object>[]});
        }
        return '{}';
      });
      addTearDown(live.dispose);

      await live.refreshRoutines();

      // Must query every owned bot and never call the nonexistent /api/v0/routines list route.
      expect(live.calls.any((c) => c.path == '/api/v0/routines'), isFalse);
      expect(
        live.calls.map((c) => c.path),
        containsAll(<String>[
          '/api/v0/bots/bot-alpha/routines',
          '/api/v0/bots/bot-beta/routines',
          '/api/v0/bots/bot-gamma/routines',
        ]),
      );

      expect(controller.routines, hasLength(3));
      expect(controller.routines.where((r) => r.enabled), hasLength(2));

      final rt1 = controller.routines.firstWhere((r) => r.id == 'rt-1');
      expect(rt1.botId, 'bot-alpha');
      expect(rt1.botName?.zh, '雪兔');
      expect(rt1.schedule.zh, '0 8 * * *');
      expect(rt1.enabled, isTrue);

      final rt3 = controller.routines.firstWhere((r) => r.id == 'rt-3');
      expect(rt3.botId, 'bot-beta');
      expect(rt3.botName?.zh, '寻风');
      expect(rt3.scheduleKind, 'interval');
      expect(rt3.intervalSeconds, 1800);
      expect(rt3.schedule.zh, '每 30 分钟');
    });

    testWidgets('Settings row count and RoutinesScreen show all bots routines, bot owners, toggle, and test-run', (
      tester,
    ) async {
      useViewport(tester, logical: kTallViewport);
      final controller = _makeLiveController(bots: const <BotProfile>[botAlpha, botBeta]);

      var rt1Enabled = true;
      var rt3Enabled = true;
      var testRunCalled = false;
      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        if (method == 'GET' && path == '/api/v0/user-preferences') {
          return jsonEncode(<String, Object>{'accent': 'black', 'spaceName': '', 'streamBotReplies': true});
        }
        if (method == 'GET' && path == '/api/v0/notification-preferences') {
          return jsonEncode(<String, Object>{'smartEnabled': true, 'botMessageLevel': 'every_message'});
        }
        if (method == 'GET' && path == '/api/v0/time-zone') {
          return jsonEncode(<String, Object?>{'timeZone': 'Asia/Shanghai', 'overrideTimeZone': null});
        }
        if (method == 'GET' && path == '/api/v0/bots/bot-alpha/routines') {
          return jsonEncode(<String, Object>{
            'routines': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'rt-1',
                'bot_id': 'bot-alpha',
                'name': '每日早报',
                'prompt': '总结新闻',
                'schedule_kind': 'cron',
                'cron_expression': '0 8 * * *',
                'trigger_config': <String, Object>{
                  'schedules': <String>['0 8 * * *'],
                },
                'enabled': rt1Enabled,
              },
            ],
          });
        }
        if (method == 'GET' && path == '/api/v0/bots/bot-beta/routines') {
          return jsonEncode(<String, Object>{
            'routines': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'rt-3',
                'bot_id': 'bot-beta',
                'name': '行情巡检',
                'prompt': '检查价格',
                'schedule_kind': 'interval',
                'interval_seconds': 3600,
                'trigger_config': <String, Object>{},
                'enabled': rt3Enabled,
              },
            ],
          });
        }
        if (method == 'POST' && path == '/api/v0/routines/rt-1/pause') {
          rt1Enabled = false;
          return jsonEncode(<String, Object>{
            'routine': <String, Object?>{
              'id': 'rt-1',
              'bot_id': 'bot-alpha',
              'name': '每日早报',
              'prompt': '总结新闻',
              'schedule_kind': 'cron',
              'cron_expression': '0 8 * * *',
              'trigger_config': <String, Object>{
                'schedules': <String>['0 8 * * *'],
              },
              'enabled': false,
            },
          });
        }
        if (method == 'POST' && path == '/api/v0/routines/rt-3/test') {
          testRunCalled = true;
          return jsonEncode(<String, Object>{'accepted': true});
        }
        return '{}';
      });
      LiveBackendService.attach(controller, live);
      addTearDown(live.dispose);

      // Opening Settings shows aggregated enabled routine count across both bots (2).
      await pumpRoute(tester, controller, AppRoutes.settings);
      expect(find.descendant(of: byKey('settings-routines'), matching: find.text('2')), findsOneWidget);

      // Navigate into RoutinesScreen: both bots' routines and bot owners are shown.
      await tapAndPump(tester, byKey('settings-routines'), frames: 12);
      expect(byKey('routine-rt-1'), findsOneWidget);
      expect(byKey('routine-rt-3'), findsOneWidget);
      expect(find.descendant(of: byKey('routine-rt-1'), matching: find.textContaining('雪兔')), findsOneWidget);
      expect(find.descendant(of: byKey('routine-rt-3'), matching: find.textContaining('寻风')), findsOneWidget);

      // Pause rt-1 via live endpoint.
      await tapAndPump(tester, byKey('routine-toggle-rt-1'));
      expect(rt1Enabled, isFalse);
      expect(controller.routines.firstWhere((r) => r.id == 'rt-1').enabled, isFalse);

      // Trigger test-run on rt-3 via live endpoint.
      await tapAndPump(tester, byKey('routine-test-run-rt-3'));
      expect(testRunCalled, isTrue);
      expect(find.text('已触发试跑：行情巡检'), findsOneWidget);

      await disposeApp(tester, controller);
    });

    test('routine toggle reverts on server failure and saveRoutine updates existing routine via PATCH', () async {
      final controller = _makeLiveController(bots: const <BotProfile>[botAlpha]);
      addTearDown(controller.dispose);

      Map<String, dynamic>? savedPatchBody;
      final live = _FakeLiveBackendService(controller, (method, path, body) async {
        if (method == 'GET' && path == '/api/v0/bots/bot-alpha/routines') {
          return jsonEncode(<String, Object>{
            'routines': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'rt-1',
                'bot_id': 'bot-alpha',
                'name': '每日早报',
                'prompt': '旧指令',
                'schedule_kind': 'cron',
                'cron_expression': '0 8 * * *',
                'trigger_config': <String, Object>{
                  'schedules': <String>['0 8 * * *']
                },
                'enabled': true,
              },
            ],
          });
        }
        if (method == 'POST' && path == '/api/v0/routines/rt-1/pause') {
          throw StateError('server error 500');
        }
        if (method == 'PATCH' && path == '/api/v0/routines/rt-1') {
          savedPatchBody = jsonDecode(body!) as Map<String, dynamic>;
          return jsonEncode(<String, Object>{
            'routine': <String, Object?>{
              'id': 'rt-1',
              'bot_id': 'bot-alpha',
              'name': savedPatchBody!['name'],
              'prompt': savedPatchBody!['prompt'],
              'schedule_kind': 'cron',
              'cron_expression': '30 9 * * 1-5',
              'trigger_config': <String, Object>{
                'schedules': <String>['30 9 * * 1-5']
              },
              'enabled': true,
            },
          });
        }
        return '{}';
      });
      addTearDown(live.dispose);

      await live.refreshRoutines();
      expect(controller.routines.single.enabled, isTrue);

      await expectLater(live.setRoutineEnabled('rt-1', false), throwsA(isA<StateError>()));
      // Reverted back to confirmed true after failure.
      expect(controller.routines.single.enabled, isTrue);

      final updated = await live.saveRoutine(
        routineId: 'rt-1',
        botId: 'bot-alpha',
        name: '工作日早报',
        prompt: '总结工作日重点',
        scheduleKind: 'cron',
        cronExpression: '30 9 * * 1-5',
      );
      expect(updated, isNotNull);
      expect(savedPatchBody?['name'], '工作日早报');
      expect(savedPatchBody?['prompt'], '总结工作日重点');
      expect(controller.routines.single.title.zh, '工作日早报');
      expect(controller.routines.single.schedule.zh, '30 9 * * 1-5');
    });
  });
}
