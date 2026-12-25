import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/live_outcomes_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../outbox/outbox_store.dart';

/// Opens the floating Liquid Glass Activity Panel sheet showing active tasks,
/// live `/api/v0/activity/panel` bot summaries, pending approvals with
/// approve/reject actions, NeedsMe summary, and Outbox shortcut.
Future<void> showActivityPanelSheet(
  BuildContext context, {
  String? botId,
  OutboxStore? outbox,
}) {
  final controller = AppScope.of(context);
  final outboxStore = outbox ?? OutboxStore.instance;
  return showLiquidGlassSheet<void>(
    context: context,
    builder: (sheetCtx) => _ActivityPanelBody(
      parentContext: context,
      controller: controller,
      botId: botId,
      outboxStore: outboxStore,
    ),
  );
}

class _ActivityPanelBody extends StatefulWidget {
  const _ActivityPanelBody({
    required this.parentContext,
    required this.controller,
    required this.botId,
    required this.outboxStore,
  });

  final BuildContext parentContext;
  final AppController controller;
  final String? botId;
  final OutboxStore outboxStore;

  @override
  State<_ActivityPanelBody> createState() => _ActivityPanelBodyState();
}

class _ActivityPanelBodyState extends State<_ActivityPanelBody> {
  ActivityPanelSnapshot? _snapshot;
  bool _loading = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    if (widget.controller.isLive) {
      unawaited(_refresh());
    }
  }

  Future<void> _refresh() async {
    final live = LiveBackendService.maybeOf(widget.controller);
    if (live == null) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final snap = await live.outcomes.loadActivityPanel(botId: widget.botId);
      if (mounted) {
        setState(() {
          _snapshot = snap;
          _loading = false;
        });
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _error = FfiSignInDelegate.formatMobileError(err);
          _loading = false;
        });
      }
    }
  }

  Future<void> _dismissTask(String taskId) async {
    final live = LiveBackendService.maybeOf(widget.controller);
    if (live == null) return;
    try {
      await live.outcomes.dismissActivityTask(taskId);
      await _refresh();
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    }
  }

  Future<void> _decideApproval(String approvalId, {required bool approve}) async {
    final live = LiveBackendService.maybeOf(widget.controller);
    if (live == null) return;
    try {
      await live.outcomes.decideActivityApproval(approvalId, approve: approve);
      await _refresh();
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = widget.controller;
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final tasks = widget.botId == null ? controller.tasks : controller.tasksFor(widget.botId!);
    final snap = _snapshot;
    final liveMode = controller.isLive;

    final badgeCount = liveMode ? (snap?.pendingTotal ?? tasks.length) : tasks.length;

    return SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(16, 4, 16, 24),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Row(
            children: <Widget>[
              Text(s.tr('正在进行的工作', 'Active Work'), style: theme.typography.pageTitle),
              const Spacer(),
              StatusPill(label: '$badgeCount', tone: StatusTone.success),
            ],
          ),
          if (_loading)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Text(s.tr('正在同步活动面板…', 'Syncing activity panel…'), style: theme.typography.caption),
            ),
          if (_error != null)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
            ),
          const SizedBox(height: 12),
          if (liveMode && snap != null && snap.approvals.isNotEmpty) ...<Widget>[
            Text(s.tr('待审批请求 (${snap.approvals.length})', 'Pending Approvals (${snap.approvals.length})'),
                style: theme.typography.groupHeader),
            const SizedBox(height: 6),
            for (final approval in snap.approvals)
              Container(
                key: ValueKey<String>('activity-approval-${approval.id}'),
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
                    Text(approval.title, style: theme.typography.rowTitle),
                    if (approval.preview.isNotEmpty) ...<Widget>[
                      const SizedBox(height: 4),
                      Text(approval.preview, style: theme.typography.caption),
                    ],
                    const SizedBox(height: 8),
                    Row(
                      children: <Widget>[
                        Expanded(
                          child: PrimaryActionPill(
                            label: s.tr('拒绝', 'Reject'),
                            secondary: true,
                            expand: true,
                            onPressed: () => _decideApproval(approval.id, approve: false),
                          ),
                        ),
                        const SizedBox(width: 8),
                        Expanded(
                          child: PrimaryActionPill(
                            label: s.tr('批准', 'Approve'),
                            expand: true,
                            onPressed: () => _decideApproval(approval.id, approve: true),
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
          ],
          if (liveMode && snap != null) ...<Widget>[
            if (snap.tasks.isEmpty)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 14),
                child: Text(s.tr('当前没有运行中的后台任务', 'No active background tasks'), style: theme.typography.caption),
              )
            else
              for (final task in snap.tasks)
                Container(
                  key: ValueKey<String>('activity-task-${task.id}'),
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
                          Expanded(child: Text(task.title, style: theme.typography.rowTitle)),
                          StatusPill(label: task.status, tone: StatusTone.neutral),
                        ],
                      ),
                      if (task.detail.isNotEmpty) ...<Widget>[
                        const SizedBox(height: 6),
                        Text(task.detail, style: theme.typography.caption),
                      ],
                      if (task.unresolved) ...<Widget>[
                        const SizedBox(height: 8),
                        GestureDetector(
                          onTap: () => _dismissTask(task.id),
                          child: Text(s.tr('忽略此任务', 'Dismiss task'),
                              style: theme.typography.caption.copyWith(color: p.link)),
                        ),
                      ],
                    ],
                  ),
                ),
            if (snap.bots.isNotEmpty) ...<Widget>[
              const SizedBox(height: 6),
              Text(s.tr('机器人状态概览', 'Bot Activity Overview'), style: theme.typography.groupHeader),
              const SizedBox(height: 6),
              for (final b in snap.bots)
                Container(
                  key: ValueKey<String>('activity-bot-${b.botId}'),
                  margin: const EdgeInsets.only(bottom: 6),
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
                  decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(12)),
                  child: Row(
                    children: <Widget>[
                      Expanded(child: Text(b.name, style: theme.typography.rowTitle)),
                      Text(
                        b.headlineText.isNotEmpty ? b.headlineText : b.headlineStatus,
                        style: theme.typography.caption,
                      ),
                    ],
                  ),
                ),
            ],
          ] else ...<Widget>[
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
          ],
          const SizedBox(height: 12),
          Row(
            children: <Widget>[
              Expanded(
                child: PrimaryActionPill(
                  label: s.tr('待我处理 (${controller.needsMeCount})', 'Needs Me (${controller.needsMeCount})'),
                  secondary: true,
                  expand: true,
                  onPressed: () {
                    Navigator.of(context).pop();
                    Navigator.of(widget.parentContext).pushNamed(AppRoutes.outcomes);
                  },
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: PrimaryActionPill(
                  label: s.tr('离线发件箱 (${widget.outboxStore.count})', 'Outbox (${widget.outboxStore.count})'),
                  secondary: true,
                  expand: true,
                  onPressed: () {
                    Navigator.of(context).pop();
                    Navigator.of(widget.parentContext).pushNamed(AppRoutes.outbox);
                  },
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

/// Fractional progress of an active task (queued tasks report zero).
double _progressOf(ActiveTask task) {
  final step = task.step;
  final total = task.totalSteps;
  if (task.queued || step == null || total == null || total <= 0) return 0;
  return step / total;
}
