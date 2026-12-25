import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../outbox/outbox_store.dart';

/// Opens the floating Liquid Glass Activity Panel sheet showing active tasks,
/// A2A bot collaboration events, NeedsMe summary, and Outbox shortcut.
Future<void> showActivityPanelSheet(
  BuildContext context, {
  String? botId,
  OutboxStore? outbox,
}) {
  final controller = AppScope.of(context);
  final outboxStore = outbox ?? OutboxStore.instance;
  return showLiquidGlassSheet<void>(
    context: context,
    builder: (sheetCtx) {
      final s = S.of(sheetCtx);
      final theme = BotSeatTheme.of(sheetCtx);
      final p = theme.palette;
      final tasks = botId == null ? controller.tasks : controller.tasksFor(botId);

      return SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 4, 16, 24),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Row(
              children: <Widget>[
                Text(s.tr('正在进行的工作', 'Active Work'), style: theme.typography.pageTitle),
                const Spacer(),
                StatusPill(label: '${tasks.length}', tone: StatusTone.success),
              ],
            ),
            const SizedBox(height: 12),
            if (tasks.isEmpty)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 20),
                child: Text(s.tr('当前没有运行中的后台任务', 'No active background tasks'), style: theme.typography.caption),
              )
            else
              for (final task in tasks)
                Container(
                  margin: const EdgeInsets.only(bottom: 10),
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: p.surface,
                    borderRadius: BorderRadius.circular(14),
                    border: Border.all(color: p.hairline, width: 0.5),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          BotAvatar(
                            spec: controller.botById(task.botId)?.avatar ??
                                const BotAvatarSpec(BotAvatarColor.amber, BotAvatarShape.bulb),
                            size: 26,
                          ),
                          const SizedBox(width: 8),
                          Expanded(child: Text(task.title.resolve(s.locale), style: theme.typography.rowTitle)),
                          Text(
                            task.queued
                                ? s.tr('排队中', 'Queued')
                                : (task.step != null && task.totalSteps != null ? '${task.step}/${task.totalSteps}' : ''),
                            style: theme.typography.caption,
                          ),
                        ],
                      ),
                      const SizedBox(height: 6),
                      Text(task.detail.resolve(s.locale), style: theme.typography.caption),
                      const SizedBox(height: 8),
                      Container(
                        height: 4,
                        alignment: Alignment.centerLeft,
                        decoration: BoxDecoration(color: p.hairline, borderRadius: BorderRadius.circular(2)),
                        child: FractionallySizedBox(
                          widthFactor: _progressOf(task).clamp(0.05, 1.0),
                          child: Container(
                            decoration: BoxDecoration(color: p.primary, borderRadius: BorderRadius.circular(2)),
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
            const SizedBox(height: 6),
            Text(s.tr('A2A 机器人协作', 'A2A Bot Collaboration'), style: theme.typography.groupHeader),
            const SizedBox(height: 6),
            Container(
              padding: const EdgeInsets.all(12),
              decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(14)),
              child: Text(
                s.tr(
                  '研究员 → 财务：已同步 3 家供应商报价明细，等待预算口径复核。',
                  'Researcher → Finance: synced 3 vendor quotes for budget review.',
                ),
                style: theme.typography.caption.copyWith(color: p.text),
              ),
            ),
            const SizedBox(height: 12),
            Row(
              children: <Widget>[
                Expanded(
                  child: PrimaryActionPill(
                    label: s.tr('待我处理 (${controller.needsMeCount})', 'Needs Me (${controller.needsMeCount})'),
                    secondary: true,
                    expand: true,
                    onPressed: () {
                      Navigator.of(sheetCtx).pop();
                      Navigator.of(context).pushNamed(AppRoutes.outcomes);
                    },
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: PrimaryActionPill(
                    label: s.tr('离线发件箱 (${outboxStore.count})', 'Outbox (${outboxStore.count})'),
                    secondary: true,
                    expand: true,
                    onPressed: () {
                      Navigator.of(sheetCtx).pop();
                      Navigator.of(context).pushNamed(AppRoutes.outbox);
                    },
                  ),
                ),
              ],
            ),
          ],
        ),
      );
    },
  );
}

/// Fractional progress of an active task (queued tasks report zero).
double _progressOf(ActiveTask task) {
  final step = task.step;
  final total = task.totalSteps;
  if (task.queued || step == null || total == null || total <= 0) return 0;
  return step / total;
}
