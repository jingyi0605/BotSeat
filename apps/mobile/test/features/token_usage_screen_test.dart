import 'package:botseat_mobile/features/settings/token_usage_screen.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

const Size kPhone390x844 = Size(390, 844);

void main() {
  group('Token usage formatting helpers', () {
    test('formatCompactTokens and formatUsageTokens match desktop rules', () {
      expect(formatCompactTokens(null, '未知'), '未知');
      expect(formatCompactTokens(0, '未知'), '0');
      expect(formatCompactTokens(9850, '未知'), '9,850');
      expect(formatCompactTokens(12500, '未知'), '12.5K');
      expect(formatCompactTokens(4200000, '未知'), '4.20M');
      expect(formatCompactTokens(3000000, '未知'), '3M');
      expect(formatCompactTokens(1500000000, '未知'), '1.50B');

      expect(formatUsageTokens(null, 0, '未知'), '0');
      expect(formatUsageTokens(null, 3, '未知'), '未知');
      expect(formatUsageTokens(1000, 3, '未知', knownInvocationCount: 0), '未知');
      expect(formatUsageTokens(180000, 12, '未知', knownInvocationCount: 12), '180K');
    });

    test('formatUsagePercent computes bounded cache hit and reasoning shares', () {
      expect(formatUsagePercent(120, 400, 5, knownInvocationCount: 5), '30.0%');
      expect(formatUsagePercent(0, 400, 5), '0%');
      expect(formatUsagePercent(500, 400, 5), '100%');
      expect(formatUsagePercent(100, 0, 5), isNull);
      expect(formatUsagePercent(100, 400, 0), isNull);
      expect(formatUsagePercent(100, 400, 5, knownInvocationCount: 0), isNull);
    });

    test('PersonalTokenUsageDetails.fromJson parses all 4 dimensions and cache/reasoning stats', () {
      final parsed = PersonalTokenUsageDetails.fromJson(<String, dynamic>{
        'period': '7d',
        'granularity': 'day',
        'summary': <String, dynamic>{
          'status': 'partial',
          'totalTokens': 250000,
          'inputTokens': 180000,
          'cachedInputTokens': 54000,
          'outputTokens': 70000,
          'reasoningTokens': 14000,
          'invocationCount': 10,
          'knownInvocationCount': 8,
          'unknownInvocationCount': 2,
        },
        'byPeriod': <Map<String, dynamic>>[
          <String, dynamic>{
            'bucket': '2026-12-28',
            'totalTokens': 120000,
            'inputTokens': 80000,
            'outputTokens': 40000,
            'invocationCount': 5,
            'knownInvocationCount': 5,
            'unknownInvocationCount': 0,
          },
          <String, dynamic>{
            'bucket': '2026-12-29',
            'totalTokens': null,
            'inputTokens': null,
            'outputTokens': null,
            'invocationCount': 2,
            'knownInvocationCount': 0,
            'unknownInvocationCount': 2,
          },
        ],
        'byModel': <Map<String, dynamic>>[
          <String, dynamic>{
            'providerId': 'deepseek-api',
            'providerName': 'DeepSeek',
            'modelId': 'deepseek-chat',
            'modelName': 'DeepSeek Chat',
            'totalTokens': 250000,
            'inputTokens': 180000,
            'outputTokens': 70000,
            'invocationCount': 10,
          },
        ],
        'byBot': <Map<String, dynamic>>[
          <String, dynamic>{
            'botId': '__system__',
            'system': true,
            'totalTokens': 250000,
            'inputTokens': 180000,
            'outputTokens': 70000,
            'invocationCount': 10,
          },
        ],
        'byTaskType': <Map<String, dynamic>>[
          <String, dynamic>{
            'taskType': 'chat',
            'totalTokens': 250000,
            'inputTokens': 180000,
            'outputTokens': 70000,
            'invocationCount': 10,
          },
        ],
      });

      expect(parsed.period, PersonalUsagePeriod.last7d);
      expect(parsed.granularity, PersonalUsageGranularity.day);
      expect(parsed.resolvedStatus, 'partial');
      expect(parsed.summary.effectiveCacheReadTokens, 54000);
      expect(parsed.summary.reasoningTokens, 14000);
      expect(parsed.byPeriod, hasLength(2));
      expect(parsed.byModel.single.providerId, 'deepseek-api');
      expect(parsed.byBot.single.system, isTrue);
      expect(parsed.byTaskType.single.taskType, 'chat');
    });
  });

  group('TokenUsageScreen 390x844 layout and desktop alignment', () {
    testWidgets('personal mode shows period selector, 4 summary tiles, and all 4 breakdown tabs with zero overflow', (
      tester,
    ) async {
      useViewport(tester, logical: kPhone390x844);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.settingsTokenUsage);

      expect(byKey('token-usage-screen'), findsOneWidget);
      expect(byKey('token-usage-header'), findsOneWidget);
      expect(byKey('token-usage-period-bar'), findsOneWidget);
      expect(byKey('token-usage-month-total'), findsOneWidget);
      expect(byKey('token-usage-cache-hit-rate'), findsOneWidget);
      expect(byKey('token-usage-reasoning-rate'), findsOneWidget);
      expect(byKey('token-usage-calls-tile'), findsOneWidget);

      // Default tab: period chart & rows visible after scrolling.
      expect(byKey('token-usage-tabs'), findsOneWidget);
      await tester.drag(find.byType(ListView).first, const Offset(0, -360));
      await pumpFrames(tester, frames: 6);
      expect(byKey('token-usage-chart'), findsOneWidget);
      expect(byKey('token-usage-period-list'), findsOneWidget);

      // Switch to By Model tab -> renders provider logos & model breakdown.
      await tapAndPump(tester, find.descendant(of: byKey('token-usage-tabs'), matching: find.text('按模型')));
      expect(byKey('token-usage-model-list'), findsOneWidget);
      expect(find.text('Claude Sonnet 5.5'), findsOneWidget);
      expect(
        find.descendant(
          of: byKey('token-usage-model-list'),
          matching: find.byKey(const ValueKey<String>('provider-logo-svg-deepseek-color')),
        ),
        findsOneWidget,
      );

      // Switch to By Bot tab -> renders bots + system bot.
      await tapAndPump(tester, find.descendant(of: byKey('token-usage-tabs'), matching: find.text('按机器人')));
      expect(byKey('token-usage-bot-list'), findsOneWidget);
      expect(find.text('系统后台'), findsOneWidget);

      // Switch to By Task Type tab -> renders desktop task categories.
      await tapAndPump(tester, find.descendant(of: byKey('token-usage-tabs'), matching: find.text('按任务类型')));
      expect(byKey('token-usage-task-list'), findsOneWidget);
      expect(find.text('对话'), findsOneWidget);
      expect(find.text('定时任务'), findsOneWidget);
      expect(find.text('专用电脑'), findsOneWidget);

      // Scroll all the way to the bottom notice banner to confirm full scrollability.
      await tester.drag(find.byType(ListView).first, const Offset(0, -800));
      await pumpFrames(tester, frames: 6);
      expect(find.textContaining('仅统计你本人的用量'), findsOneWidget);

      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets(
      'personal mode handles long names, empty buckets toggle, and unknown tokens at 390x844 with no overflow',
      (tester) async {
        useViewport(tester, logical: kPhone390x844);
        final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.preview);
        controller.applyTokenUsage(
          TokenUsageSummary(
            monthTotal: 987654321,
            dailyTotals: const <int>[120000, 0, 50000],
            today: 50000,
            thisWeek: 170000,
            lastMonth: null,
            status: 'partial',
            inputTokens: 700000000,
            outputTokens: 287654321,
            invocationCount: 42,
            knownInvocationCount: 40,
            unknownInvocationCount: 2,
            detailsByPeriod: const <PersonalUsagePeriod, PersonalTokenUsageDetails>{
              PersonalUsagePeriod.currentMonth: PersonalTokenUsageDetails(
                period: PersonalUsagePeriod.currentMonth,
                granularity: PersonalUsageGranularity.day,
                summary: PersonalUsageSummaryData(
                  status: 'partial',
                  totalTokens: 987654321,
                  inputTokens: 700000000,
                  cacheReadTokens: 350000000,
                  outputTokens: 287654321,
                  reasoningTokens: 70000000,
                  invocationCount: 42,
                  knownInvocationCount: 40,
                  unknownInvocationCount: 2,
                ),
                byPeriod: <PersonalUsagePeriodBucket>[
                  PersonalUsagePeriodBucket(
                    bucket: '2026-12-27',
                    totalTokens: 120000,
                    inputTokens: 80000,
                    outputTokens: 40000,
                    invocationCount: 5,
                    knownInvocationCount: 5,
                  ),
                  PersonalUsagePeriodBucket(bucket: '2026-12-28', totalTokens: null, invocationCount: 0),
                  PersonalUsagePeriodBucket(
                    bucket: '2026-12-29',
                    totalTokens: null,
                    invocationCount: 2,
                    knownInvocationCount: 0,
                    unknownInvocationCount: 2,
                  ),
                ],
                byModel: <PersonalUsageModelRow>[
                  PersonalUsageModelRow(
                    providerId: 'custom.very-long-provider-identifier-example',
                    providerName: 'Enterprise Multi-Region Inference Gateway Cluster East',
                    modelId: 'very-long-custom-model-identifier-v2-2026-12-preview-extended',
                    modelName: 'Very Long Custom Model Identifier v2 (2026-12 Preview Extended)',
                    totalTokens: 987654321,
                    inputTokens: 700000000,
                    outputTokens: 287654321,
                    invocationCount: 42,
                    knownInvocationCount: 40,
                    unknownInvocationCount: 2,
                  ),
                ],
                byBot: <PersonalUsageBotRow>[
                  PersonalUsageBotRow(
                    botId: 'bot-deleted',
                    botName: '一个非常非常长的历史归档自动化研发机器人名称用于测试截断',
                    deleted: true,
                    totalTokens: 500000,
                    inputTokens: 300000,
                    outputTokens: 200000,
                    invocationCount: 12,
                  ),
                ],
                byTaskType: <PersonalUsageTaskTypeRow>[
                  PersonalUsageTaskTypeRow(taskType: 'chat', totalTokens: 500000, invocationCount: 12),
                ],
              ),
            },
          ),
        );

        await pumpRoute(tester, controller, AppRoutes.settingsTokenUsage);
        await tester.drag(find.byType(ListView).first, const Offset(0, -450));
        await pumpFrames(tester, frames: 6);

        // Toggle empty period visibility and verify 2026-12-28 appears.
        expect(byKey('token-usage-toggle-empty'), findsOneWidget);
        await tapAndPump(tester, byKey('token-usage-toggle-empty'));
        expect(find.text('2026-12-28'), findsOneWidget);

        // Switch to model tab with very long provider & model names.
        await tester.drag(find.byType(ListView).first, const Offset(0, 350));
        await pumpFrames(tester, frames: 6);
        await tapAndPump(tester, find.descendant(of: byKey('token-usage-tabs'), matching: find.text('按模型')));
        expect(byKey('token-usage-model-list'), findsOneWidget);

        // Switch to bot tab with very long deleted bot name.
        await tapAndPump(tester, find.descendant(of: byKey('token-usage-tabs'), matching: find.text('按机器人')));
        expect(find.text('已删除'), findsOneWidget);

        expect(tester.takeException(), isNull);
        await disposeApp(tester, controller);
      },
    );

    testWidgets('enterprise mode renders only read-only personal usage at 390x844 with zero overflow', (tester) async {
      useViewport(tester, logical: kPhone390x844);
      final controller = makeController(enterprise: true);
      controller.applyTokenUsage(
        const TokenUsageSummary(
          monthTotal: 4200000,
          dailyTotals: <int>[],
          status: 'ready',
          inputTokens: 3000000,
          outputTokens: 1200000,
          windowLabel: '30d',
          updatedAt: '2026-12-29T10:30:00Z',
        ),
      );

      await pumpRoute(tester, controller, AppRoutes.settingsTokenUsage);

      expect(byKey('token-usage-screen'), findsOneWidget);
      expect(byKey('token-usage-readonly'), findsOneWidget);
      expect(byKey('token-usage-enterprise-card'), findsOneWidget);
      expect(byKey('token-usage-enterprise-meta'), findsOneWidget);
      // Personal 4-dim tabs & period selector must never appear in enterprise mode.
      expect(byKey('token-usage-period-bar'), findsNothing);
      expect(byKey('token-usage-tabs'), findsNothing);
      // Never an enterprise total or quota.
      expect(find.textContaining(RegExp('配额|额度|企业总|全员|[Qq]uota|[Oo]rg(anization)? total')), findsNothing);
      expect(find.text('3M'), findsOneWidget);
      expect(find.text('1.20M'), findsOneWidget);

      // Scroll to bottom notice cleanly.
      await tester.drag(find.byType(ListView).first, const Offset(0, -400));
      await pumpFrames(tester, frames: 6);
      expect(find.textContaining('企业空间隐藏全部 AI 模型'), findsOneWidget);

      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });
  });
}
