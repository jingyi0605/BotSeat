import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/chat/rich_cards.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('parseRoutineItem preserves triggerConfig and builds rich event/hybrid summaries', () {
    final emailRoutine = LiveBackendService.parseRoutineItem(
      <String, Object?>{
        'id': 'rt-email-1',
        'bot_id': 'bot-1',
        'name': '邮件实时提醒',
        'prompt': '检查新邮件',
        'schedule_kind': 'event',
        'trigger_config': <String, Object?>{
          'type': 'email',
          'inbox': 'alerts@example.com',
          'from': <String>['@vendor.io'],
        },
        'enabled': true,
      },
      fallbackBotId: 'bot-1',
    );
    expect(emailRoutine, isNotNull);
    expect(emailRoutine!.scheduleKind, 'event');
    expect(emailRoutine.schedule.zh, contains('alerts@example.com'));
    expect(emailRoutine.triggerConfig?['type'], 'email');

    final hybridRoutine = LiveBackendService.parseRoutineItem(
      <String, Object?>{
        'id': 'rt-hybrid-1',
        'bot_id': 'bot-1',
        'name': '日报与Webhook',
        'prompt': '汇总',
        'schedule_kind': 'cron',
        'cron_expression': '0 9 * * 1-5',
        'trigger_config': <String, Object?>{
          'type': 'group',
          'listeners': <Map<String, Object?>>[
            <String, Object?>{'type': 'cron', 'schedule': '0 9 * * 1-5'},
            <String, Object?>{'type': 'webhook'},
          ],
          'schedules': <String>['0 9 * * 1-5'],
        },
        'enabled': true,
      },
      fallbackBotId: 'bot-1',
    );
    expect(hybridRoutine, isNotNull);
    expect(LiveBackendService.routineTriggerHasWebhook(hybridRoutine!.triggerConfig), isTrue);
    expect(hybridRoutine.schedule.zh, contains('Webhook 触发'));
  });

  testWidgets('WebhookSecretApprovalCard triggers approve callback and transitions to approved', (tester) async {
    var approvedCount = 0;
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: BotSeatTheme(
          data: BotSeatThemeData(brightness: Brightness.light),
          child: WebhookSecretApprovalCard(
            routineName: '邮件实时提醒',
            callbackUrl: 'https://hooks.example.com/api/v0/automation-hooks/wh-1',
            reason: '配置本机 Thunderbird 监听脚本',
            initialState: 'pending',
            onApprove: () async {
              approvedCount += 1;
            },
            onDeny: () async {},
          ),
        ),
      ),
    );

    expect(find.text('邮件实时提醒'), findsOneWidget);
    expect(find.text('配置本机 Thunderbird 监听脚本'), findsOneWidget);
    expect(find.text('批准本次获取'), findsOneWidget);

    await tester.tap(find.text('批准本次获取'));
    await tester.pumpAndSettle();

    expect(approvedCount, 1);
    expect(find.text('已批准'), findsOneWidget);
    expect(find.text('批准本次获取'), findsNothing);
  });
}
