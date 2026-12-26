import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Personal token usage (`/settings/token-usage`,
/// mockup 03b-token-usage-enterprise.html).
///
/// Strictly the signed-in user's own usage: no enterprise total, no quota.
/// Missing values render as "未知 / Unknown", never as 0.
class TokenUsageScreen extends StatefulWidget {
  const TokenUsageScreen({super.key});

  @override
  State<TokenUsageScreen> createState() => _TokenUsageScreenState();
}

class _TokenUsageScreenState extends State<TokenUsageScreen> {
  bool _fetched = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_fetched) return;
    _fetched = true;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      unawaited(live.refreshTokenUsage());
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final usage = controller.tokenUsage;
    final enterprise = controller.isEnterprise;
    final orgName =
        controller.enterpriseName ?? (controller.activeSpace == null ? '' : s.text(controller.activeSpace!.name));
    final headerName = enterprise ? orgName : (controller.activeSpace?.name.resolve(s.locale) ?? s.personalSpace);
    final days = usage.dailyTotals;
    final today = DateTime.now();
    final firstDay = today.subtract(Duration(days: math.max(0, days.length - 1)));

    String fmt(int? v) => v == null ? s.unknown : formatThousands(v);

    return ShellPage(
      key: const ValueKey<String>('token-usage-screen'),
      title: s.tokenUsage,
      children: <Widget>[
        ShellCard(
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
                    Text(headerName, style: theme.typography.rowTitle),
                    Text(
                      enterprise
                          ? s.tr('企业空间 · 模型由企业统一提供', 'Enterprise space · models provided by your enterprise')
                          : s.tr('个人空间 · ${displayHost(controller.serverUrl)}',
                              'Personal space · ${displayHost(controller.serverUrl)}'),
                      style: theme.typography.caption,
                    ),
                  ],
                ),
              ),
              if (enterprise)
                Container(
                  key: const ValueKey<String>('token-usage-readonly'),
                  height: 20,
                  padding: const EdgeInsets.symmetric(horizontal: 6),
                  decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(5)),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Icon(BotSeatIcons.lock, size: 12, color: p.muted),
                      const SizedBox(width: 2),
                      Text(s.readOnly, style: theme.typography.tag.copyWith(color: p.muted)),
                    ],
                  ),
                ),
            ],
          ),
        ),
        const SizedBox(height: 10),
        ShellCard(
          key: const ValueKey<String>('token-usage-month'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Text(s.tr('本月我使用的 Token', 'My tokens this month'), style: theme.typography.secondary),
              const SizedBox(height: 4),
              Text.rich(
                TextSpan(
                  text: fmt(usage.monthTotal),
                  children: <InlineSpan>[
                    if (usage.monthTotal != null)
                      TextSpan(
                          text: ' tokens', style: theme.typography.secondary.copyWith(fontWeight: FontWeight.w500)),
                  ],
                ),
                key: const ValueKey<String>('token-usage-month-total'),
                style: theme.typography.statNumber.copyWith(fontSize: 30),
              ),
              const SizedBox(height: 2),
              Text(
                enterprise
                    ? s.tr('统计至今天 · 仅统计本人在当前企业', 'As of today · only your own usage in this enterprise')
                    : s.tr('统计至今天 · 仅统计本人', 'As of today · your own usage only'),
                style: theme.typography.caption,
              ),
              const SizedBox(height: 12),
              SizedBox(
                height: 72,
                width: double.infinity,
                child: days.isEmpty
                    ? Center(child: Text(s.unknown, style: theme.typography.caption))
                    : CustomPaint(
                        key: const ValueKey<String>('token-usage-chart'),
                        painter: DailyUsageBarPainter(
                          values: days,
                          barColor: p.text.withValues(alpha: p.isDark ? 0.28 : 0.16),
                          highlightColor: p.link,
                        ),
                      ),
              ),
              const SizedBox(height: 5),
              if (days.isNotEmpty)
                Row(
                  children: <Widget>[
                    Text(
                      s.tr('${firstDay.month} 月 ${firstDay.day} 日', '${_monthEn(firstDay.month)} ${firstDay.day}'),
                      style: theme.typography.caption,
                    ),
                    const Spacer(),
                    Text(s.tr('近 ${days.length} 天每日趋势', 'Daily, last ${days.length} days'),
                        style: theme.typography.caption),
                    const Spacer(),
                    Text(s.today, style: theme.typography.caption),
                  ],
                ),
            ],
          ),
        ),
        GroupedSection(
          key: const ValueKey<String>('token-usage-breakdown'),
          header: s.tr('周期明细', 'By period'),
          children: <Widget>[
            _periodRow(context, 'token-today', s.today, usage.today),
            _periodRow(context, 'token-week', s.tr('本周', 'This week'), usage.thisWeek),
            _periodRow(context, 'token-last-month', s.tr('上月', 'Last month'), usage.lastMonth),
          ],
        ),
        ShellNotice(
          margin: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 14, BotSeatMetrics.cardInset, 0),
          message: enterprise
              ? s.tr('模型由企业统一提供。企业空间隐藏全部 AI 模型、图片生成与实时语音模型配置。统计暂不可用时显示“未知”，不会显示为 0。',
                  'Models are provided by your enterprise. Model, image and voice settings are hidden in enterprise spaces. Unavailable stats show "Unknown", never 0.')
              : s.tr('仅统计你本人的用量。统计暂不可用时显示“未知”，不会显示为 0。',
                  'Only your own usage is counted. Unavailable stats show "Unknown", never 0.'),
        ),
      ],
    );
  }

  static String _monthEn(int m) => const <String>[
        'Jan',
        'Feb',
        'Mar',
        'Apr',
        'May',
        'Jun',
        'Jul',
        'Aug',
        'Sep',
        'Oct',
        'Nov',
        'Dec'
      ][(m - 1).clamp(0, 11)];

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
}

/// Daily usage bars; the last bar (today) is highlighted.
class DailyUsageBarPainter extends CustomPainter {
  DailyUsageBarPainter({required this.values, required this.barColor, required this.highlightColor});

  final List<int> values;
  final Color barColor;
  final Color highlightColor;

  @override
  void paint(Canvas canvas, Size size) {
    if (values.isEmpty) return;
    final maxV = values.reduce(math.max).toDouble();
    final n = values.length;
    const gap = 3.0;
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
