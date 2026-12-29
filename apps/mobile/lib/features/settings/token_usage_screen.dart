import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/provider_logo.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Breakdown dimensions matching desktop `TokenUsageDetailsModal`.
enum UsageBreakdownTab { period, model, bot, taskType }

final RegExp _hourBucketRe = RegExp(r'^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$');
final RegExp _dayBucketRe = RegExp(r'^(\d{4})-(\d{2})-(\d{2})$');
final RegExp _monthBucketRe = RegExp(r'^(\d{4})-(\d{2})$');

/// Formats token counts compactly matching desktop `formatCompactTokens`.
String formatCompactTokens(int? value, String unknownLabel) {
  if (value == null) return unknownLabel;
  final abs = value.abs();
  String trimZero(String s) => s.replaceFirst(RegExp(r'\.0+$'), '');
  if (abs >= 1000000000) return '${trimZero((value / 1000000000).toStringAsFixed(2))}B';
  if (abs >= 1000000) return '${trimZero((value / 1000000).toStringAsFixed(2))}M';
  if (abs >= 10000) return '${trimZero((value / 1000).toStringAsFixed(1))}K';
  return formatThousands(value);
}

/// Distinguishes zero-invocation buckets (`0`) from unreported provider usage (`unknownLabel`).
String formatUsageTokens(int? value, int invocationCount, String unknownLabel, {int? knownInvocationCount}) {
  if (invocationCount <= 0) return '0';
  if (value == null) return unknownLabel;
  if (knownInvocationCount != null && knownInvocationCount <= 0) return unknownLabel;
  return formatCompactTokens(value, unknownLabel);
}

/// Bounded share percentage (cache hit rate / reasoning ratio) matching desktop `formatUsagePercent`.
String? formatUsagePercent(int? part, int? total, int invocationCount, {int? knownInvocationCount}) {
  if (invocationCount <= 0) return null;
  if (knownInvocationCount != null && knownInvocationCount <= 0) return null;
  if (part == null || total == null || total <= 0 || part < 0) return null;
  if (part == 0) return '0%';
  if (part >= total) return '100%';
  return '${((part / total) * 100).toStringAsFixed(1)}%';
}

PersonalUsageGranularity inferBucketGranularity(String key, PersonalUsageGranularity? fallback) {
  if (_hourBucketRe.hasMatch(key)) return PersonalUsageGranularity.hour;
  if (_dayBucketRe.hasMatch(key)) return PersonalUsageGranularity.day;
  if (_monthBucketRe.hasMatch(key)) return PersonalUsageGranularity.month;
  return fallback ?? PersonalUsageGranularity.day;
}

String formatUsageBucketLabel(String key, PersonalUsageGranularity? granularity, String? fallbackLabel) {
  final hour = _hourBucketRe.firstMatch(key);
  if (hour != null) {
    final startHour = int.tryParse(hour.group(4)!) ?? 0;
    final endHour = (startHour + 1).toString().padLeft(2, '0');
    return '${hour.group(4)}:${hour.group(5)} – $endHour:00';
  }
  if (_dayBucketRe.hasMatch(key) || _monthBucketRe.hasMatch(key)) return key;
  if (granularity == PersonalUsageGranularity.hour && key.isNotEmpty) return key;
  if (fallbackLabel != null && fallbackLabel.isNotEmpty) return fallbackLabel;
  return key.isNotEmpty ? key : '—';
}

String formatUsageBucketDetailLabel(String key, PersonalUsageGranularity? granularity, String? fallbackLabel) {
  final hour = _hourBucketRe.firstMatch(key);
  if (hour != null) {
    final startHour = int.tryParse(hour.group(4)!) ?? 0;
    final endHour = (startHour + 1).toString().padLeft(2, '0');
    return '${hour.group(1)}-${hour.group(2)}-${hour.group(3)} ${hour.group(4)}:${hour.group(5)}–$endHour:00';
  }
  return formatUsageBucketLabel(key, granularity, fallbackLabel);
}

String formatUsageBucketAxisLabel(String key, PersonalUsageGranularity? granularity, String? fallbackLabel) {
  final hour = _hourBucketRe.firstMatch(key);
  if (hour != null) return '${hour.group(4)}:${hour.group(5)}';
  final day = _dayBucketRe.firstMatch(key);
  if (day != null) return '${day.group(2)}/${day.group(3)}';
  final month = _monthBucketRe.firstMatch(key);
  if (month != null) return '${month.group(1)}-${month.group(2)}';
  return formatUsageBucketLabel(key, granularity, fallbackLabel);
}

List<int> selectAxisTickIndices(int totalCount, {int maxTicks = 4}) {
  if (totalCount <= 0) return const <int>[];
  if (totalCount <= maxTicks) {
    return List<int>.generate(totalCount, (i) => i);
  }
  final out = <int>[];
  for (var i = 0; i < maxTicks; i++) {
    final idx = ((i * (totalCount - 1)) / (maxTicks - 1)).round();
    if (out.isEmpty || out.last != idx) out.add(idx);
  }
  return out;
}

/// Personal token usage (`/settings/token-usage`).
///
/// Personal spaces mirror desktop's 4-dimensional breakdown (period selector,
/// 4 summary metrics with cache/reasoning percentages, and Period/Model/Bot/Task
/// views). Enterprise spaces strictly show the signed-in user's read-only usage
/// in the current enterprise (no quota, no org total, no model controls).
/// Missing values render as "未知 / Unknown", never as 0.
class TokenUsageScreen extends StatefulWidget {
  const TokenUsageScreen({super.key});

  @override
  State<TokenUsageScreen> createState() => _TokenUsageScreenState();
}

class _TokenUsageScreenState extends State<TokenUsageScreen> {
  bool _fetched = false;
  bool _loading = false;
  PersonalUsagePeriod _period = PersonalUsagePeriod.currentMonth;
  UsageBreakdownTab _tab = UsageBreakdownTab.period;
  int? _selectedBucketIndex;
  bool _showEmptyPeriods = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_fetched) return;
    _fetched = true;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      unawaited(_refresh(controller, live));
    }
  }

  Future<void> _refresh(AppController controller, LiveBackendService live) async {
    if (!mounted) return;
    setState(() => _loading = true);
    try {
      await live.refreshTokenUsage(activePeriod: controller.isEnterprise ? null : _period);
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _selectPeriod(AppController controller, LiveBackendService? live, PersonalUsagePeriod next) async {
    if (next == _period) return;
    setState(() {
      _period = next;
      _selectedBucketIndex = null;
      _showEmptyPeriods = false;
    });
    if (controller.isLive && live != null && !controller.isEnterprise) {
      setState(() => _loading = true);
      try {
        await live.fetchTokenUsageDetails(next);
      } catch (_) {
        // Keep last available snapshot on transient network errors.
      } finally {
        if (mounted) setState(() => _loading = false);
      }
    }
  }

  PersonalTokenUsageDetails? _resolvePersonalDetails(TokenUsageSummary usage) {
    final exact = usage.detailsByPeriod[_period];
    if (exact != null) return exact;
    if (_period == PersonalUsagePeriod.currentMonth &&
        (usage.monthTotal != null || usage.dailyTotals.isNotEmpty || usage.inputTokens != null)) {
      final today = DateTime.now();
      final buckets = <PersonalUsagePeriodBucket>[
        for (var i = 0; i < usage.dailyTotals.length; i++)
          () {
            final dt = today.subtract(Duration(days: usage.dailyTotals.length - 1 - i));
            final key = '${dt.year}-${dt.month.toString().padLeft(2, '0')}-${dt.day.toString().padLeft(2, '0')}';
            final val = usage.dailyTotals[i];
            return PersonalUsagePeriodBucket(
              bucket: key,
              totalTokens: val,
              invocationCount: val > 0 ? 1 : 0,
              knownInvocationCount: val > 0 ? 1 : 0,
            );
          }(),
      ];
      return PersonalTokenUsageDetails(
        period: PersonalUsagePeriod.currentMonth,
        granularity: PersonalUsageGranularity.day,
        status: usage.status,
        summary: PersonalUsageSummaryData(
          status: usage.status,
          totalTokens: usage.monthTotal,
          inputTokens: usage.inputTokens,
          outputTokens: usage.outputTokens,
          invocationCount: usage.invocationCount ?? (usage.monthTotal != null && usage.monthTotal! > 0 ? 1 : 0),
          knownInvocationCount: usage.knownInvocationCount,
          unknownInvocationCount: usage.unknownInvocationCount ?? 0,
        ),
        byPeriod: buckets,
      );
    }
    return usage.detailsByPeriod[PersonalUsagePeriod.currentMonth] ??
        (usage.detailsByPeriod.isEmpty ? null : usage.detailsByPeriod.values.first);
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final usage = controller.tokenUsage;
    final enterprise = controller.isEnterprise;
    final orgName =
        controller.enterpriseName ?? (controller.activeSpace == null ? '' : s.text(controller.activeSpace!.name));
    final headerName = enterprise ? orgName : (controller.activeSpace?.name.resolve(s.locale) ?? s.personalSpace);

    return ShellPage(
      key: const ValueKey<String>('token-usage-screen'),
      title: s.tokenUsage,
      children: <Widget>[
        _buildHeaderCard(context, controller, live, headerName, enterprise),
        const SizedBox(height: 10),
        if (enterprise)
          ..._buildEnterpriseBody(context, controller, live, usage)
        else
          ..._buildPersonalBody(context, controller, live, usage, p),
        ShellNotice(
          margin: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 14, BotSeatMetrics.cardInset, 0),
          message: enterprise
              ? s.tr(
                  '模型由企业统一提供。企业空间隐藏全部 AI 模型、图片生成与实时语音模型配置。仅统计本人在当前企业的用量，统计暂不可用时显示“未知”，不会显示为 0。',
                  'Models are provided by your enterprise. Model, image and voice settings are hidden in enterprise spaces. Only your own usage in this enterprise is shown; unavailable stats show "Unknown", never 0.',
                )
              : s.tr(
                  '仅统计你本人的用量。统计暂不可用时显示“未知”，不会显示为 0。',
                  'Only your own usage is counted. Unavailable stats show "Unknown", never 0.',
                ),
        ),
      ],
    );
  }

  Widget _buildHeaderCard(
    BuildContext context,
    AppController controller,
    LiveBackendService? live,
    String headerName,
    bool enterprise,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return ShellCard(
      key: const ValueKey<String>('token-usage-header'),
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
      child: Row(
        children: <Widget>[
          Container(
            width: 36,
            height: 36,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              gradient: const LinearGradient(colors: <Color>[Color(0xFF5B7CFA), Color(0xFF3451D1)]),
              borderRadius: BorderRadius.circular(10),
            ),
            child: Text(
              headerName.isEmpty ? '?' : String.fromCharCode(headerName.runes.first),
              style: theme.typography.rowTitle.copyWith(color: const Color(0xFFFFFFFF)),
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(headerName, style: theme.typography.rowTitle, maxLines: 1, overflow: TextOverflow.ellipsis),
                Text(
                  enterprise
                      ? s.tr('企业空间 · 模型由企业统一提供', 'Enterprise space · models provided by your enterprise')
                      : s.tr(
                          '个人空间 · ${displayHost(controller.serverUrl)}',
                          'Personal space · ${displayHost(controller.serverUrl)}',
                        ),
                  style: theme.typography.caption,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
              ],
            ),
          ),
          if (enterprise) ...<Widget>[
            const SizedBox(width: 8),
            Container(
              key: const ValueKey<String>('token-usage-readonly'),
              height: 22,
              padding: const EdgeInsets.symmetric(horizontal: 7),
              decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(6)),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Icon(BotSeatIcons.lock, size: 12, color: p.muted),
                  const SizedBox(width: 3),
                  Text(s.readOnly, style: theme.typography.tag.copyWith(color: p.muted)),
                ],
              ),
            ),
          ] else if (controller.isLive && live != null) ...<Widget>[
            const SizedBox(width: 6),
            InlineCapsuleButton(
              key: const ValueKey<String>('token-usage-refresh'),
              label: _loading ? s.tr('刷新中', 'Syncing') : s.tr('刷新', 'Refresh'),
              outlined: true,
              onPressed: _loading ? null : () => _refresh(controller, live),
            ),
          ],
        ],
      ),
    );
  }

  List<Widget> _buildEnterpriseBody(
    BuildContext context,
    AppController controller,
    LiveBackendService? live,
    TokenUsageSummary usage,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final totalTokens = usage.monthTotal ??
        (usage.inputTokens != null && usage.outputTokens != null ? usage.inputTokens! + usage.outputTokens! : null);
    final showPeriodSummary =
        !controller.isLive || usage.today != null || usage.thisWeek != null || usage.lastMonth != null;

    return <Widget>[
      ShellCard(
        key: const ValueKey<String>('token-usage-enterprise-card'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    s.tr('我在当前企业的 Token 用量', 'My token usage in this enterprise'),
                    style: theme.typography.secondary,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                if (controller.isLive && live != null) ...<Widget>[
                  const SizedBox(width: 8),
                  InlineCapsuleButton(
                    key: const ValueKey<String>('token-usage-enterprise-refresh'),
                    label: _loading ? s.tr('刷新中', 'Syncing') : s.tr('刷新', 'Refresh'),
                    outlined: true,
                    onPressed: _loading ? null : () => _refresh(controller, live),
                  ),
                ],
              ],
            ),
            const SizedBox(height: 6),
            Text(
              totalTokens == null ? s.unknown : '${formatThousands(totalTokens)} tokens',
              key: const ValueKey<String>('token-usage-month-total'),
              style: theme.typography.statNumber.copyWith(
                fontSize: 26,
                fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
              ),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
            ),
            const SizedBox(height: 3),
            Text(
              s.tr('统计至今天 · 仅统计本人在当前企业', 'As of today · only your own usage in this enterprise'),
              style: theme.typography.caption,
            ),
            const SizedBox(height: 12),
            Row(
              children: <Widget>[
                Expanded(
                  child: _MetricTile(
                    key: const ValueKey<String>('token-enterprise-input'),
                    label: s.tr('输入 Token', 'Input tokens'),
                    value: formatCompactTokens(usage.inputTokens, s.unknown),
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: _MetricTile(
                    key: const ValueKey<String>('token-enterprise-output'),
                    label: s.tr('输出 Token', 'Output tokens'),
                    value: formatCompactTokens(usage.outputTokens, s.unknown),
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
      GroupedSection(
        key: const ValueKey<String>('token-usage-enterprise-meta'),
        header: s.tr('统计信息', 'Reporting details'),
        children: <Widget>[
          GroupedRow(
            title: s.tr('统计周期', 'Reporting window'),
            trailing: StatusPill(label: _windowLabelText(s, usage.windowLabel), tone: StatusTone.neutral),
          ),
          GroupedRow(
            title: s.tr('统计状态', 'Status'),
            trailing: StatusPill(
              label: _statusLabel(s, usage.status),
              tone: usage.status == 'ready' ? StatusTone.success : StatusTone.neutral,
            ),
          ),
          GroupedRow(title: s.tr('最后更新', 'Last updated'), value: _formatTimestamp(usage.updatedAt, s.unknown)),
        ],
      ),
      if (showPeriodSummary)
        GroupedSection(
          key: const ValueKey<String>('token-usage-breakdown'),
          header: s.tr('周期明细', 'By period'),
          children: <Widget>[
            _periodRow(context, 'token-today', s.today, usage.today),
            _periodRow(context, 'token-week', s.tr('本周', 'This week'), usage.thisWeek),
            _periodRow(context, 'token-last-month', s.tr('上月', 'Last month'), usage.lastMonth),
          ],
        ),
      if (usage.dailyTotals.isNotEmpty) ...<Widget>[
        const SizedBox(height: 10),
        ShellCard(
          key: const ValueKey<String>('token-usage-month'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Text(
                s.tr('近 ${usage.dailyTotals.length} 天每日趋势', 'Daily trend, last ${usage.dailyTotals.length} days'),
                style: theme.typography.secondary,
              ),
              const SizedBox(height: 10),
              SizedBox(
                height: 76,
                width: double.infinity,
                child: CustomPaint(
                  key: const ValueKey<String>('token-usage-chart'),
                  painter: DailyUsageBarPainter(
                    values: usage.dailyTotals,
                    barColor: p.text.withValues(alpha: p.isDark ? 0.28 : 0.16),
                    highlightColor: p.link,
                  ),
                ),
              ),
            ],
          ),
        ),
      ],
    ];
  }

  List<Widget> _buildPersonalBody(
    BuildContext context,
    AppController controller,
    LiveBackendService? live,
    TokenUsageSummary usage,
    BotSeatPalette p,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final details = _resolvePersonalDetails(usage);
    final summary = details?.summary;
    final resolvedStatus = details?.resolvedStatus;
    final isEmpty = resolvedStatus == 'empty';

    final invCount = summary?.invocationCount ?? usage.invocationCount ?? 0;
    final knownInv = summary?.knownInvocationCount ?? usage.knownInvocationCount;
    final totalDisplay = details != null
        ? formatUsageTokens(summary!.totalTokens, invCount, s.unknown, knownInvocationCount: knownInv)
        : formatCompactTokens(usage.monthTotal, s.unknown);
    final inputDisplay = details != null
        ? formatUsageTokens(summary!.inputTokens, invCount, s.unknown, knownInvocationCount: knownInv)
        : formatCompactTokens(usage.inputTokens, s.unknown);
    final outputDisplay = details != null
        ? formatUsageTokens(summary!.outputTokens, invCount, s.unknown, knownInvocationCount: knownInv)
        : formatCompactTokens(usage.outputTokens, s.unknown);
    final callsDisplay = details != null
        ? formatThousands(invCount)
        : (usage.invocationCount != null ? formatThousands(usage.invocationCount!) : s.unknown);

    final cacheRead = summary?.effectiveCacheReadTokens;
    final cacheHitRate = details != null
        ? formatUsagePercent(cacheRead, summary!.inputTokens, invCount, knownInvocationCount: knownInv)
        : null;
    final reasoningRate = details != null
        ? formatUsagePercent(summary!.reasoningTokens, summary.outputTokens, invCount, knownInvocationCount: knownInv)
        : null;

    final providerNames = <String, String>{for (final pr in controller.providers) pr.id: pr.name};
    final providersById = <String, ModelProviderSummary>{for (final pr in controller.providers) pr.id: pr};

    return <Widget>[
      // Period selector strip matching desktop (`today`, `7d`, `30d`, `current_month`, `all`)
      SingleChildScrollView(
        key: const ValueKey<String>('token-usage-period-bar'),
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
        child: Row(
          children: <Widget>[
            for (var i = 0; i < PersonalUsagePeriod.values.length; i++) ...<Widget>[
              if (i > 0) const SizedBox(width: 6),
              ChipPill(
                key: ValueKey<String>('usage-period-${PersonalUsagePeriod.values[i].apiValue}'),
                label: _periodLabel(s, PersonalUsagePeriod.values[i]),
                selected: _period == PersonalUsagePeriod.values[i],
                onTap: () => _selectPeriod(controller, live, PersonalUsagePeriod.values[i]),
              ),
            ],
          ],
        ),
      ),
      const SizedBox(height: 8),

      // 4-metric summary card (2x2 grid) matching desktop ModelSection & TokenUsageDetailsModal
      ShellCard(
        key: const ValueKey<String>('token-usage-month'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    s.tr('Token 用量 · ${_periodLabel(s, _period)}', 'Token usage · ${_periodLabel(s, _period)}'),
                    style: theme.typography.rowTitle,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                if (_loading) Text(s.tr('加载中…', 'Loading…'), style: theme.typography.caption),
              ],
            ),
            const SizedBox(height: 2),
            Text(
              s.tr('按时间段、模型、机器人和任务类型统计本地调用消耗', 'Local statistics across periods, models, bots, and task types'),
              style: theme.typography.caption,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
            ),
            const SizedBox(height: 10),
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Expanded(
                  child: _MetricTile(
                    key: const ValueKey<String>('token-usage-month-total'),
                    label: s.tr('总 Token', 'Total tokens'),
                    value: totalDisplay,
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: _MetricTile(
                    key: const ValueKey<String>('token-usage-input-tile'),
                    label: s.tr('输入 Token', 'Input tokens'),
                    value: inputDisplay,
                    badge: cacheHitRate,
                    badgeKey: const ValueKey<String>('token-usage-cache-hit-rate'),
                    badgeColor: (cacheRead ?? 0) > 0 ? p.ok : p.muted,
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Expanded(
                  child: _MetricTile(
                    key: const ValueKey<String>('token-usage-output-tile'),
                    label: s.tr('输出 Token', 'Output tokens'),
                    value: outputDisplay,
                    badge: reasoningRate,
                    badgeKey: const ValueKey<String>('token-usage-reasoning-rate'),
                    badgeColor: p.text2,
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: _MetricTile(
                    key: const ValueKey<String>('token-usage-calls-tile'),
                    label: s.tr('调用次数', 'Invocations'),
                    value: callsDisplay,
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
      const SizedBox(height: 10),

      GroupedSection(
        key: const ValueKey<String>('token-usage-breakdown'),
        header: s.tr('周期明细', 'By period'),
        children: <Widget>[
          _periodRow(context, 'token-today', s.today, usage.today),
          _periodRow(context, 'token-week', s.tr('本周', 'This week'), usage.thisWeek),
          _periodRow(context, 'token-last-month', s.tr('上月', 'Last month'), usage.lastMonth),
        ],
      ),
      const SizedBox(height: 12),

      if (isEmpty)
        ShellNotice(
          key: const ValueKey<String>('token-usage-empty'),
          tone: NoticeTone.info,
          message: s.tr('当前时间段暂无模型调用记录。', 'No model calls recorded in this period.'),
        )
      else if (details != null) ...<Widget>[
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: GlassSegmentedControl<UsageBreakdownTab>(
            key: const ValueKey<String>('token-usage-tabs'),
            selected: _tab,
            segments: <GlassSegment<UsageBreakdownTab>>[
              GlassSegment<UsageBreakdownTab>(value: UsageBreakdownTab.period, label: s.tr('按时间段', 'Period')),
              GlassSegment<UsageBreakdownTab>(value: UsageBreakdownTab.model, label: s.tr('按模型', 'Model')),
              GlassSegment<UsageBreakdownTab>(value: UsageBreakdownTab.bot, label: s.tr('按机器人', 'Bot')),
              GlassSegment<UsageBreakdownTab>(value: UsageBreakdownTab.taskType, label: s.tr('按任务类型', 'Task')),
            ],
            onChanged: (next) => setState(() => _tab = next),
          ),
        ),
        const SizedBox(height: 6),
        if (_tab == UsageBreakdownTab.period)
          ..._buildPeriodTab(context, details)
        else if (_tab == UsageBreakdownTab.model)
          _buildModelTab(context, details, providerNames, providersById)
        else if (_tab == UsageBreakdownTab.bot)
          _buildBotTab(context, details)
        else
          _buildTaskTypeTab(context, details),
      ],
    ];
  }

  List<Widget> _buildPeriodTab(BuildContext context, PersonalTokenUsageDetails details) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final now = DateTime.now();
    final todayKey = '${now.year}-${now.month.toString().padLeft(2, '0')}-${now.day.toString().padLeft(2, '0')}';

    final buckets = details.byPeriod;
    final maxTokens = buckets.fold<int>(0, (acc, b) => math.max(acc, b.totalTokens ?? 0));
    final activeCount = buckets.where((b) => b.invocationCount > 0).length;
    final emptyCount = buckets.length - activeCount;

    final selectedIdx =
        (_selectedBucketIndex != null && _selectedBucketIndex! >= 0 && _selectedBucketIndex! < buckets.length)
            ? _selectedBucketIndex
            : null;
    final inspected = selectedIdx == null ? null : buckets[selectedIdx];
    final tickIndices = selectAxisTickIndices(buckets.length, maxTicks: buckets.length <= 4 ? buckets.length : 4);

    final displayedIndices = <int>[
      for (var i = buckets.length - 1; i >= 0; i--)
        if (_showEmptyPeriods || buckets[i].invocationCount > 0) i,
    ];

    final granularity = details.granularity ??
        switch (_period) {
          PersonalUsagePeriod.today => PersonalUsageGranularity.hour,
          PersonalUsagePeriod.all => PersonalUsageGranularity.month,
          _ => PersonalUsageGranularity.day,
        };
    final granularityText = switch (granularity) {
      PersonalUsageGranularity.hour => s.tr('按小时统计', 'Hourly'),
      PersonalUsageGranularity.month => s.tr('按月统计', 'Monthly'),
      PersonalUsageGranularity.day => s.tr('按天统计', 'Daily'),
    };

    return <Widget>[
      if (buckets.isNotEmpty) ...<Widget>[
        ShellCard(
          key: const ValueKey<String>('token-usage-chart-card'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Row(
                children: <Widget>[
                  Expanded(
                    child: Text(
                      inspected != null
                          ? formatUsageBucketDetailLabel(
                              inspected.bucket,
                              inferBucketGranularity(inspected.bucket, details.granularity),
                              inspected.label,
                            )
                          : granularityText,
                      style: theme.typography.secondary.copyWith(
                        color: inspected != null ? p.text : p.text2,
                        fontWeight: inspected != null ? uiWeight(FontWeight.w600) : FontWeight.w500,
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  const SizedBox(width: 8),
                  Flexible(
                    child: Text(
                      inspected != null
                          ? '${formatUsageTokens(inspected.totalTokens, inspected.invocationCount, s.unknown, knownInvocationCount: inspected.knownInvocationCount)} · ${_formatCalls(s, inspected.invocationCount)}'
                          : s.tr('有调用时段 $activeCount / ${buckets.length}', 'Active $activeCount / ${buckets.length}'),
                      style: theme.typography.caption.copyWith(
                        fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      textAlign: TextAlign.end,
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 10),
              LayoutBuilder(
                builder: (context, constraints) {
                  final chartWidth = constraints.maxWidth;
                  return GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTapDown: (detailsTap) {
                      if (chartWidth <= 0 || buckets.isEmpty) return;
                      final idx = ((detailsTap.localPosition.dx / chartWidth) * buckets.length).floor().clamp(
                            0,
                            buckets.length - 1,
                          );
                      setState(() => _selectedBucketIndex = _selectedBucketIndex == idx ? null : idx);
                    },
                    child: SizedBox(
                      height: 96,
                      width: double.infinity,
                      child: CustomPaint(
                        key: const ValueKey<String>('token-usage-chart'),
                        painter: UsageBucketBarPainter(
                          buckets: buckets,
                          maxTokens: maxTokens,
                          selectedIndex: selectedIdx,
                          barColor: p.link.withValues(alpha: p.isDark ? 0.65 : 0.55),
                          selectedColor: p.link,
                          unknownColor: p.warn,
                          emptyColor: p.separator,
                        ),
                      ),
                    ),
                  );
                },
              ),
              const SizedBox(height: 6),
              if (tickIndices.isNotEmpty)
                Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: <Widget>[
                    for (final idx in tickIndices)
                      Flexible(
                        child: Text(
                          formatUsageBucketAxisLabel(
                            buckets[idx].bucket,
                            inferBucketGranularity(buckets[idx].bucket, details.granularity),
                            buckets[idx].label,
                          ),
                          style: theme.typography.caption.copyWith(
                            fontSize: 10.5,
                            fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
                          ),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                  ],
                ),
            ],
          ),
        ),
        const SizedBox(height: 10),
      ],
      if (buckets.isNotEmpty) ...<Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(26, 2, 20, 6),
          child: Row(
            children: <Widget>[
              Expanded(
                child: Text(
                  s.tr('有调用时段 ($activeCount / ${buckets.length})', 'Active periods ($activeCount / ${buckets.length})'),
                  style: theme.typography.groupHeader,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              if (emptyCount > 0) ...<Widget>[
                const SizedBox(width: 8),
                GestureDetector(
                  key: const ValueKey<String>('token-usage-toggle-empty'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () => setState(() => _showEmptyPeriods = !_showEmptyPeriods),
                  child: Text(
                    _showEmptyPeriods ? s.tr('仅看有调用时段', 'Active only') : s.tr('显示无调用时段', 'Show empty'),
                    style: theme.typography.caption.copyWith(color: p.link, fontWeight: FontWeight.w500),
                  ),
                ),
              ],
            ],
          ),
        ),
        if (displayedIndices.isEmpty)
          ShellNotice(tone: NoticeTone.info, message: s.tr('当前时间段暂无模型调用记录。', 'No model calls recorded in this period.'))
        else
          _BreakdownCard(
            key: const ValueKey<String>('token-usage-period-list'),
            children: <Widget>[
              for (final idx in displayedIndices)
                _buildPeriodBucketRow(
                  context,
                  bucket: buckets[idx],
                  granularity: details.granularity,
                  todayKey: todayKey,
                  maxTokens: maxTokens,
                  selected: selectedIdx == idx,
                  onTap: () => setState(() => _selectedBucketIndex = _selectedBucketIndex == idx ? null : idx),
                ),
            ],
          ),
      ],
    ];
  }

  Widget _buildPeriodBucketRow(
    BuildContext context, {
    required PersonalUsagePeriodBucket bucket,
    required PersonalUsageGranularity? granularity,
    required String todayKey,
    required int maxTokens,
    required bool selected,
    required VoidCallback onTap,
  }) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final g = inferBucketGranularity(bucket.bucket, granularity);
    final label = formatUsageBucketLabel(bucket.bucket, g, bucket.label);
    final isToday = g == PersonalUsageGranularity.day && bucket.bucket == todayKey;
    final hasCalls = bucket.invocationCount > 0;
    final isUnknownOnly = hasCalls && bucket.totalTokens == null;

    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Container(
        color: selected ? p.surface.withValues(alpha: 0.7) : null,
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        child: Opacity(
          opacity: hasCalls ? 1.0 : 0.65,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Row(
                children: <Widget>[
                  Expanded(
                    child: Row(
                      children: <Widget>[
                        Flexible(
                          child: Text(
                            label,
                            style: theme.typography.mono.copyWith(fontSize: 13, color: p.text),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        if (isToday) ...<Widget>[
                          const SizedBox(width: 6),
                          StatusPill(label: s.today, tone: StatusTone.neutral),
                        ],
                      ],
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    formatUsageTokens(
                      bucket.totalTokens,
                      bucket.invocationCount,
                      s.unknown,
                      knownInvocationCount: bucket.knownInvocationCount,
                    ),
                    style: theme.typography.mono.copyWith(
                      fontSize: 13,
                      fontWeight: uiWeight(FontWeight.w600),
                      color: hasCalls ? p.text : p.muted,
                    ),
                  ),
                ],
              ),
              if (hasCalls) ...<Widget>[
                const SizedBox(height: 6),
                _ProportionBar(totalTokens: bucket.totalTokens, maxTokens: maxTokens, unknownOnly: isUnknownOnly),
              ],
              const SizedBox(height: 5),
              _BreakdownCaption(
                invocationCount: bucket.invocationCount,
                unknownInvocationCount: bucket.unknownInvocationCount,
                totalTokens: bucket.totalTokens,
                inputTokens: bucket.inputTokens,
                outputTokens: bucket.outputTokens,
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildModelTab(
    BuildContext context,
    PersonalTokenUsageDetails details,
    Map<String, String> providerNames,
    Map<String, ModelProviderSummary> providersById,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final rows = details.byModel;
    if (rows.isEmpty) {
      return ShellNotice(
        key: const ValueKey<String>('token-usage-model-empty'),
        tone: NoticeTone.info,
        message: s.tr('当前时间段暂无按模型记录。', 'No model usage recorded in this period.'),
      );
    }
    final maxTokens = rows.fold<int>(0, (acc, r) => math.max(acc, r.totalTokens ?? 0));
    return _BreakdownCard(
      key: const ValueKey<String>('token-usage-model-list'),
      children: <Widget>[
        for (final row in rows)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    ProviderLogo(
                      providerId: row.providerId,
                      presetId: row.providerId == null ? null : providersById[row.providerId!]?.presetId,
                      icon: row.providerId == null ? null : providersById[row.providerId!]?.icon,
                      apiFormat: row.providerId == null ? null : providersById[row.providerId!]?.apiFormat,
                      name: row.providerName ?? (row.providerId != null ? providerNames[row.providerId!] : null),
                      model: row.modelId ?? row.modelName,
                      size: 26,
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Text(
                            row.modelName ?? row.modelId ?? s.unknown,
                            style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                          if ((row.providerName ??
                                  (row.providerId != null ? providerNames[row.providerId!] ?? row.providerId : null)) !=
                              null)
                            Text(
                              row.providerName ?? providerNames[row.providerId!] ?? row.providerId!,
                              style: theme.typography.caption,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                            ),
                        ],
                      ),
                    ),
                    const SizedBox(width: 8),
                    Text(
                      formatUsageTokens(
                        row.totalTokens,
                        row.invocationCount,
                        s.unknown,
                        knownInvocationCount: row.knownInvocationCount,
                      ),
                      style: theme.typography.mono.copyWith(
                        fontSize: 13,
                        fontWeight: uiWeight(FontWeight.w600),
                        color: p.text,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 6),
                _ProportionBar(
                  totalTokens: row.totalTokens,
                  maxTokens: maxTokens,
                  unknownOnly: row.invocationCount > 0 && row.totalTokens == null,
                ),
                const SizedBox(height: 5),
                _BreakdownCaption(
                  invocationCount: row.invocationCount,
                  unknownInvocationCount: row.unknownInvocationCount,
                  totalTokens: row.totalTokens,
                  inputTokens: row.inputTokens,
                  outputTokens: row.outputTokens,
                ),
              ],
            ),
          ),
      ],
    );
  }

  Widget _buildBotTab(BuildContext context, PersonalTokenUsageDetails details) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final rows = details.byBot;
    if (rows.isEmpty) {
      return ShellNotice(
        key: const ValueKey<String>('token-usage-bot-empty'),
        tone: NoticeTone.info,
        message: s.tr('当前时间段暂无按机器人记录。', 'No bot usage recorded in this period.'),
      );
    }
    final maxTokens = rows.fold<int>(0, (acc, r) => math.max(acc, r.totalTokens ?? 0));
    return _BreakdownCard(
      key: const ValueKey<String>('token-usage-bot-list'),
      children: <Widget>[
        for (final row in rows)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    Expanded(
                      child: Row(
                        children: <Widget>[
                          Flexible(
                            child: Text(
                              (row.system || row.botId == '__system__')
                                  ? s.tr('系统后台', 'System')
                                  : (row.botName ?? s.tr('其他 / 后台', 'Other / Background')),
                              style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                            ),
                          ),
                          if (row.deleted) ...<Widget>[
                            const SizedBox(width: 6),
                            StatusPill(label: s.tr('已删除', 'Deleted'), tone: StatusTone.neutral),
                          ],
                        ],
                      ),
                    ),
                    const SizedBox(width: 8),
                    Text(
                      formatUsageTokens(
                        row.totalTokens,
                        row.invocationCount,
                        s.unknown,
                        knownInvocationCount: row.knownInvocationCount,
                      ),
                      style: theme.typography.mono.copyWith(
                        fontSize: 13,
                        fontWeight: uiWeight(FontWeight.w600),
                        color: p.text,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 6),
                _ProportionBar(
                  totalTokens: row.totalTokens,
                  maxTokens: maxTokens,
                  unknownOnly: row.invocationCount > 0 && row.totalTokens == null,
                ),
                const SizedBox(height: 5),
                _BreakdownCaption(
                  invocationCount: row.invocationCount,
                  unknownInvocationCount: row.unknownInvocationCount,
                  totalTokens: row.totalTokens,
                  inputTokens: row.inputTokens,
                  outputTokens: row.outputTokens,
                ),
              ],
            ),
          ),
      ],
    );
  }

  Widget _buildTaskTypeTab(BuildContext context, PersonalTokenUsageDetails details) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final rows = details.byTaskType;
    if (rows.isEmpty) {
      return ShellNotice(
        key: const ValueKey<String>('token-usage-task-empty'),
        tone: NoticeTone.info,
        message: s.tr('当前时间段暂无按任务类型记录。', 'No task type usage recorded in this period.'),
      );
    }
    final maxTokens = rows.fold<int>(0, (acc, r) => math.max(acc, r.totalTokens ?? 0));
    return _BreakdownCard(
      key: const ValueKey<String>('token-usage-task-list'),
      children: <Widget>[
        for (final row in rows)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
            child: Opacity(
              opacity: row.invocationCount > 0 ? 1.0 : 0.65,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: <Widget>[
                  Row(
                    children: <Widget>[
                      Expanded(
                        child: Text(
                          _taskTypeLabel(s, row.taskType),
                          style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      const SizedBox(width: 8),
                      Text(
                        formatUsageTokens(
                          row.totalTokens,
                          row.invocationCount,
                          s.unknown,
                          knownInvocationCount: row.knownInvocationCount,
                        ),
                        style: theme.typography.mono.copyWith(
                          fontSize: 13,
                          fontWeight: uiWeight(FontWeight.w600),
                          color: row.invocationCount > 0 ? p.text : p.muted,
                        ),
                      ),
                    ],
                  ),
                  if (row.invocationCount > 0) ...<Widget>[
                    const SizedBox(height: 6),
                    _ProportionBar(
                      totalTokens: row.totalTokens,
                      maxTokens: maxTokens,
                      unknownOnly: row.totalTokens == null,
                    ),
                  ],
                  const SizedBox(height: 5),
                  _BreakdownCaption(
                    invocationCount: row.invocationCount,
                    unknownInvocationCount: row.unknownInvocationCount,
                    totalTokens: row.totalTokens,
                    inputTokens: row.inputTokens,
                    outputTokens: row.outputTokens,
                  ),
                ],
              ),
            ),
          ),
      ],
    );
  }

  Widget _periodRow(BuildContext context, String key, String title, int? value) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    return GroupedRow(
      key: ValueKey<String>(key),
      title: title,
      subtitle: value == null ? s.tr('统计更新中', 'Updating') : null,
      trailing: Text(
        value == null ? s.unknown : formatThousands(value),
        key: ValueKey<String>('$key-value'),
        style: theme.typography.body.copyWith(
          color: value == null ? theme.palette.warn : theme.palette.muted,
          fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
        ),
      ),
    );
  }

  static String _periodLabel(S s, PersonalUsagePeriod period) => switch (period) {
        PersonalUsagePeriod.today => s.today,
        PersonalUsagePeriod.last7d => s.tr('近 7 天', 'Last 7 days'),
        PersonalUsagePeriod.last30d => s.tr('近 30 天', 'Last 30 days'),
        PersonalUsagePeriod.currentMonth => s.tr('本月', 'This month'),
        PersonalUsagePeriod.all => s.tr('全部', 'All time'),
      };

  static String _taskTypeLabel(S s, String taskType) => switch (taskType) {
        'chat' => s.tr('对话', 'Chat'),
        'routine' => s.tr('定时任务', 'Routine'),
        'cloud_computer' => s.tr('专用电脑', 'Dedicated computer'),
        _ => s.tr('其他 / 后台', 'Other / Background'),
      };

  static String _windowLabelText(S s, String? raw) => switch (raw?.trim().toLowerCase()) {
        'today' => s.today,
        '7d' => s.tr('近 7 天', 'Last 7 days'),
        '30d' => s.tr('近 30 天', 'Last 30 days'),
        'current_month' || null || '' => s.tr('本月', 'This month'),
        'all' => s.tr('全部', 'All time'),
        final other => other,
      };

  static String _statusLabel(S s, String? status) => switch (status?.trim().toLowerCase()) {
        'ready' => s.tr('正常', 'Ready'),
        'empty' => s.tr('暂无记录', 'Empty'),
        'partial' => s.tr('部分统计', 'Partial'),
        'updating' => s.tr('更新中', 'Updating'),
        _ => s.unknown,
      };

  static String _formatCalls(S s, int count) => '${formatThousands(count)} ${s.tr('次调用', 'calls')}';

  static String _formatTimestamp(String? raw, String unknownLabel) {
    if (raw == null || raw.trim().isEmpty) return unknownLabel;
    final parsed = DateTime.tryParse(raw.trim());
    if (parsed == null) return raw.trim();
    final local = parsed.toLocal();
    String two(int v) => v.toString().padLeft(2, '0');
    return '${local.year}-${two(local.month)}-${two(local.day)} ${two(local.hour)}:${two(local.minute)}';
  }
}

class _MetricTile extends StatelessWidget {
  const _MetricTile({super.key, required this.label, required this.value, this.badge, this.badgeKey, this.badgeColor});

  final String label;
  final String value;
  final String? badge;
  final Key? badgeKey;
  final Color? badgeColor;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 9),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: p.settingsBorder, width: 0.5),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Row(
            children: <Widget>[
              Expanded(
                child: Text(
                  label,
                  style: theme.typography.caption.copyWith(fontSize: 11),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              if (badge != null) ...<Widget>[
                const SizedBox(width: 4),
                Text(
                  badge!,
                  key: badgeKey,
                  style: theme.typography.mono.copyWith(
                    fontSize: 10.5,
                    fontWeight: FontWeight.w500,
                    color: badgeColor ?? p.muted,
                  ),
                  maxLines: 1,
                ),
              ],
            ],
          ),
          const SizedBox(height: 4),
          Text(
            value,
            style: theme.typography.mono.copyWith(fontSize: 16, fontWeight: uiWeight(FontWeight.w700), color: p.text),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
        ],
      ),
    );
  }
}

class _BreakdownCard extends StatelessWidget {
  const _BreakdownCard({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final rows = <Widget>[];
    for (var i = 0; i < children.length; i++) {
      if (i > 0) {
        rows.add(
          Padding(
            padding: const EdgeInsets.only(left: 14),
            child: SizedBox(height: 0.5, child: ColoredBox(color: p.settingsBorder)),
          ),
        );
      }
      rows.add(children[i]);
    }
    return Container(
      margin: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        color: p.settingsSurface,
        borderRadius: BorderRadius.circular(BotSeatMetrics.groupRadius),
        border: Border.all(color: p.settingsBorder, width: 0.5),
      ),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: rows),
    );
  }
}

class _ProportionBar extends StatelessWidget {
  const _ProportionBar({required this.totalTokens, required this.maxTokens, required this.unknownOnly});

  final int? totalTokens;
  final int maxTokens;
  final bool unknownOnly;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final double fraction =
        (totalTokens != null && totalTokens! > 0 && maxTokens > 0) ? (totalTokens! / maxTokens).clamp(0.02, 1.0) : 0.0;
    return ClipRRect(
      borderRadius: BorderRadius.circular(99),
      child: Container(
        height: 4,
        width: double.infinity,
        color: p.surface,
        alignment: Alignment.centerLeft,
        child: fraction > 0
            ? FractionallySizedBox(
                widthFactor: fraction,
                child: Container(color: p.link.withValues(alpha: 0.8)),
              )
            : unknownOnly
                ? Container(width: 24, color: p.warn.withValues(alpha: 0.65))
                : null,
      ),
    );
  }
}

class _BreakdownCaption extends StatelessWidget {
  const _BreakdownCaption({
    required this.invocationCount,
    required this.unknownInvocationCount,
    required this.totalTokens,
    required this.inputTokens,
    required this.outputTokens,
  });

  final int invocationCount;
  final int unknownInvocationCount;
  final int? totalTokens;
  final int? inputTokens;
  final int? outputTokens;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final callsLabel = '${formatThousands(invocationCount)} ${s.tr('次调用', 'calls')}';
    if (invocationCount <= 0) {
      return Row(
        children: <Widget>[
          Expanded(
            child: Text(
              s.tr('无调用', 'No calls'),
              style: theme.typography.caption,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
          ),
          const SizedBox(width: 8),
          Text(callsLabel, style: theme.typography.caption),
        ],
      );
    }

    final String detailText;
    if (totalTokens != null) {
      final inText = formatCompactTokens(inputTokens, s.unknown);
      final outText = formatCompactTokens(outputTokens, s.unknown);
      final base = s.tr('输入 $inText · 输出 $outText', 'In $inText · Out $outText');
      detailText = unknownInvocationCount > 0
          ? '$base · ${s.tr('含 $unknownInvocationCount 次未上报用量', 'incl. $unknownInvocationCount unreported')}'
          : base;
    } else {
      detailText = s.tr('含 $invocationCount 次未上报用量', 'incl. $invocationCount unreported');
    }

    return Row(
      children: <Widget>[
        Expanded(
          child: Text(
            detailText,
            style: theme.typography.caption.copyWith(fontFeatures: const <FontFeature>[FontFeature.tabularFigures()]),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
        ),
        const SizedBox(width: 8),
        Text(
          callsLabel,
          style: theme.typography.caption.copyWith(fontFeatures: const <FontFeature>[FontFeature.tabularFigures()]),
        ),
      ],
    );
  }
}

/// Chronological bucket bar chart supporting known tokens, unknown-only calls, and selection.
class UsageBucketBarPainter extends CustomPainter {
  UsageBucketBarPainter({
    required this.buckets,
    required this.maxTokens,
    required this.selectedIndex,
    required this.barColor,
    required this.selectedColor,
    required this.unknownColor,
    required this.emptyColor,
  });

  final List<PersonalUsagePeriodBucket> buckets;
  final int maxTokens;
  final int? selectedIndex;
  final Color barColor;
  final Color selectedColor;
  final Color unknownColor;
  final Color emptyColor;

  @override
  void paint(Canvas canvas, Size size) {
    if (buckets.isEmpty || size.width <= 0 || size.height <= 0) return;
    final n = buckets.length;
    final gap = n > 24 ? 2.0 : 3.0;
    final rawW = (size.width - gap * (n - 1)) / n;
    final barW = math.max(1.5, math.min(22.0, rawW));
    final slotW = size.width / n;

    // Baseline
    canvas.drawLine(
      Offset(0, size.height - 0.5),
      Offset(size.width, size.height - 0.5),
      Paint()
        ..color = emptyColor
        ..strokeWidth = 0.5,
    );

    for (var i = 0; i < n; i++) {
      final b = buckets[i];
      final isSelected = selectedIndex == i || (selectedIndex == null && i == n - 1 && b.invocationCount > 0);
      final hasCalls = b.invocationCount > 0;
      final hasKnown = b.totalTokens != null && b.totalTokens! > 0;
      final double barH;
      final Color fill;
      if (hasKnown && maxTokens > 0) {
        barH = math.max(6.0, (b.totalTokens! / maxTokens) * (size.height - 4));
        fill = isSelected ? selectedColor : barColor;
      } else if (hasCalls) {
        barH = 10.0;
        fill = unknownColor.withValues(alpha: isSelected ? 0.85 : 0.45);
      } else {
        barH = 2.0;
        fill = isSelected ? selectedColor.withValues(alpha: 0.4) : emptyColor;
      }

      final x = i * slotW + (slotW - barW) / 2;
      final rect = RRect.fromRectAndCorners(
        Rect.fromLTWH(x, size.height - 1 - barH, barW, barH),
        topLeft: Radius.circular(math.min(3.0, barW / 2)),
        topRight: Radius.circular(math.min(3.0, barW / 2)),
      );
      canvas.drawRRect(rect, Paint()..color = fill);
    }
  }

  @override
  bool shouldRepaint(UsageBucketBarPainter oldDelegate) =>
      oldDelegate.buckets != buckets ||
      oldDelegate.maxTokens != maxTokens ||
      oldDelegate.selectedIndex != selectedIndex ||
      oldDelegate.barColor != barColor ||
      oldDelegate.selectedColor != selectedColor;
}

/// Daily usage bars; the last bar (today) is highlighted.
class DailyUsageBarPainter extends CustomPainter {
  DailyUsageBarPainter({required this.values, required this.barColor, required this.highlightColor});

  final List<int> values;
  final Color barColor;
  final Color highlightColor;

  @override
  void paint(Canvas canvas, Size size) {
    if (values.isEmpty || size.width <= 0 || size.height <= 0) return;
    final maxV = values.reduce(math.max).toDouble();
    final n = values.length;
    final gap = n > 24 ? 2.0 : 3.0;
    final w = math.max(1.0, (size.width - gap * (n - 1)) / n);
    for (var i = 0; i < n; i++) {
      final ratio = maxV <= 0 ? 0.0 : values[i] / maxV;
      final h = math.max(2.0, size.height * ratio);
      final rect = RRect.fromRectAndRadius(
        Rect.fromLTWH(i * (w + gap), size.height - h, w, h),
        Radius.circular(math.min(3, w / 2)),
      );
      canvas.drawRRect(rect, Paint()..color = i == n - 1 ? highlightColor : barColor);
    }
  }

  @override
  bool shouldRepaint(DailyUsageBarPainter oldDelegate) =>
      oldDelegate.values != values || oldDelegate.barColor != barColor || oldDelegate.highlightColor != highlightColor;
}
