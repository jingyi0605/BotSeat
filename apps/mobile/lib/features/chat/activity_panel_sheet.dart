import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../outbox/outbox_store.dart';

/// Opens the shared profile and chat activity panel.
Future<void> showActivityPanelSheet(
  BuildContext context, {
  String? botId,
  OutboxStore? outbox,
}) async {
  final controller = AppScope.read(context);
  final stop = botId == null ? null : LiveBackendService.maybeOf(controller)?.watchBotActivity(botId);
  final store = outbox ?? OutboxStore.instance;
  try {
    await showLiquidGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => ListenableBuilder(
        listenable: Listenable.merge([controller, store]),
        builder: (context, _) {
          final tasks = botId == null ? controller.tasks : controller.tasksFor(botId);
          final collaborations = tasks.where((task) => task.collaboration);
          final pending = controller.isLive ? controller.settings.outboxPending : store.count;
          final s = S.of(context);
          final theme = BotSeatTheme.of(context);
          return SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 24),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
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
                  ),
                for (final task in tasks.where((task) => !task.collaboration)) _TaskCard(task),
                if (collaborations.isNotEmpty) ...[
                  Text(s.tr('A2A 机器人协作', 'A2A Bot Collaboration'), style: theme.typography.groupHeader),
                  const SizedBox(height: 6),
                  for (final task in collaborations) _TaskCard(task),
                ],
                const SizedBox(height: 12),
                Row(
                  children: [
                    Expanded(
                      child: PrimaryActionPill(
                        label: s.tr('待我处理 (${controller.needsMeCount})', 'Needs Me (${controller.needsMeCount})'),
                        secondary: true,
                        expand: true,
                        onPressed: () => Navigator.of(sheetCtx).popAndPushNamed(AppRoutes.outcomes),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: PrimaryActionPill(
                        label: s.tr('离线发件箱 ($pending)', 'Outbox ($pending)'),
                        secondary: true,
                        expand: true,
                        onPressed: () => Navigator.of(sheetCtx).popAndPushNamed(AppRoutes.outbox),
                      ),
                    ),
                  ],
                ),
              ],
            ),
          );
        },
      ),
    );
  } finally {
    stop?.call();
  }
}

class _TaskCard extends StatelessWidget {
  const _TaskCard(this.task);

  final ActiveTask task;

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final bot = controller.botById(task.botId);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final locale = S.of(context).locale;
    final progress = task.progress;
    return Container(
      key: ValueKey('activity-task-${task.id}'),
      margin: const EdgeInsets.only(bottom: 10),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: p.hairline, width: 0.5),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              BotAvatar(
                spec: bot?.avatar ?? const BotAvatarSpec(BotAvatarColor.amber, BotAvatarShape.bulb),
                imageBytes: controller.avatarBytesFor(bot?.avatarUrl),
                size: 26,
              ),
              const SizedBox(width: 8),
              Expanded(child: Text(task.title.resolve(locale), style: theme.typography.rowTitle)),
              if (progress != null) Text('${task.step}/${task.totalSteps}', style: theme.typography.caption),
            ],
          ),
          const SizedBox(height: 6),
          Text(task.detail.resolve(locale), style: theme.typography.caption),
          if (progress != null) ...[
            const SizedBox(height: 8),
            Container(
              height: 4,
              alignment: Alignment.centerLeft,
              decoration: BoxDecoration(color: p.hairline, borderRadius: BorderRadius.circular(2)),
              child: FractionallySizedBox(
                widthFactor: progress,
                child: Container(
                  decoration: BoxDecoration(color: p.primary, borderRadius: BorderRadius.circular(2)),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }
}
