import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';
import 'chat_state.dart';

/// Semantic accent color for a `BotTaskSummary.status`.
Color parallelTaskStatusColor(String status, BotSeatPalette p) {
  switch (status) {
    case 'running':
      return p.okBright;
    case 'queued':
      return p.link;
    case 'waiting_approval':
      return p.warn;
    case 'completed':
      return p.ok;
    case 'failed':
      return p.danger;
    case 'cancelled':
      return p.muted;
    default:
      return p.muted;
  }
}

/// Compact status glyph used in task rows and above-composer chips.
class ParallelTaskStatusDot extends StatelessWidget {
  const ParallelTaskStatusDot({super.key, required this.status, this.size = 8});

  final String status;
  final double size;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final color = parallelTaskStatusColor(status, p);
    if (status == 'completed') {
      return Icon(BotSeatIcons.checkCircle, size: size + 5, color: color);
    }
    if (status == 'failed') {
      return Icon(BotSeatIcons.close, size: size + 4, color: color);
    }
    if (status == 'waiting_approval') {
      return Container(
        width: size + 5,
        height: size + 5,
        alignment: Alignment.center,
        decoration: BoxDecoration(color: color.withValues(alpha: 0.16), shape: BoxShape.circle),
        child: Text(
          '!',
          style: TextStyle(
            inherit: false,
            fontSize: size + 1,
            fontWeight: FontWeight.w800,
            color: color,
            height: 1.0,
          ),
        ),
      );
    }
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: color,
        shape: BoxShape.circle,
        boxShadow: status == 'running'
            ? <BoxShadow>[BoxShadow(color: color.withValues(alpha: 0.28), spreadRadius: 2.5)]
            : null,
      ),
    );
  }
}

/// Opens the Targeted Task Bottom Sheet for [task].
///
/// Automatically loads fresh task detail (`GET .../tasks/{id}`) and marks
/// completed tasks with `hasUnreadResult == true` as viewed (`POST .../view`).
/// Uses independent draft key `task:<taskId>` in [draftStore] so primary DM and
/// temporary session drafts remain untouched.
Future<void> showParallelTaskBottomSheet(
  BuildContext context, {
  required String botId,
  required BotTaskSummary task,
  ChatDraftStore? draftStore,
  ValueChanged<String>? onOpenOriginChannel,
}) {
  return showLiquidGlassSheet<void>(
    context: context,
    detents: const <double>[0.78, 0.92],
    builder: (sheetCtx) => _ParallelTaskSheetBody(
      botId: botId,
      initialTask: task,
      draftStore: draftStore ?? ChatDraftStore.instance,
      onOpenOriginChannel: onOpenOriginChannel,
    ),
  );
}

class _ParallelTaskSheetBody extends StatefulWidget {
  const _ParallelTaskSheetBody({
    required this.botId,
    required this.initialTask,
    required this.draftStore,
    this.onOpenOriginChannel,
  });

  final String botId;
  final BotTaskSummary initialTask;
  final ChatDraftStore draftStore;
  final ValueChanged<String>? onOpenOriginChannel;

  @override
  State<_ParallelTaskSheetBody> createState() => _ParallelTaskSheetBodyState();
}

class _ParallelTaskSheetBodyState extends State<_ParallelTaskSheetBody> {
  late final TextEditingController _steerController;
  final FocusNode _steerFocus = FocusNode();
  bool _sending = false;
  bool _stopping = false;
  bool _sharing = false;
  bool _sharedSuccess = false;
  bool _loadingDetail = false;
  String? _errorText;
  String? _deliveryNotice;
  bool _markedViewed = false;

  String get _draftKey => resolveChatDraftKey(taskId: widget.initialTask.id);

  @override
  void initState() {
    super.initState();
    final saved = widget.draftStore.read(_draftKey);
    _steerController = TextEditingController(text: saved.text);
    _steerController.addListener(_onDraftChanged);
    unawaited(widget.draftStore.hydrate(_draftKey).then((loaded) {
      if (!mounted) return;
      if (_steerController.text.isEmpty && loaded.text.isNotEmpty) {
        _steerController.text = loaded.text;
        _steerController.selection = TextSelection.collapsed(offset: loaded.text.length);
      }
    }));
    WidgetsBinding.instance.addPostFrameCallback((_) => _loadAndMarkViewed());
  }

  @override
  void dispose() {
    unawaited(widget.draftStore.flushChannel(_draftKey));
    _steerController.removeListener(_onDraftChanged);
    _steerController.dispose();
    _steerFocus.dispose();
    super.dispose();
  }

  void _onDraftChanged() {
    widget.draftStore.save(_draftKey, ChatDraft(text: _steerController.text));
    if (mounted) setState(() {});
  }

  Future<void> _loadAndMarkViewed() async {
    if (!mounted) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (live == null) {
      if (widget.initialTask.hasUnreadResult && !_markedViewed) {
        _markedViewed = true;
        controller.upsertBotParallelTask(
          widget.initialTask.copyWith(
            hasUnreadResult: false,
            viewedGeneration: widget.initialTask.generation,
          ),
        );
      }
      return;
    }

    setState(() => _loadingDetail = true);
    try {
      final detail = await live.fetchBotParallelTaskDetail(widget.botId, widget.initialTask.id);
      if (!mounted) return;
      final latest = detail?.summary ?? widget.initialTask;
      if (!_markedViewed && latest.hasUnreadResult && (latest.isCompleted || latest.isFailed)) {
        _markedViewed = true;
        await live.markBotParallelTaskViewed(widget.botId, latest.id, generation: latest.generation);
      }
    } catch (err) {
      if (mounted) {
        setState(() => _errorText = err.toString());
      }
    } finally {
      if (mounted) setState(() => _loadingDetail = false);
    }
  }

  BotTaskSummary _resolveTask(AppController controller) {
    final detail = controller.parallelTaskDetailFor(widget.initialTask.id);
    if (detail != null) return detail.summary;
    return controller.parallelTasksFor(widget.botId).where((t) => t.id == widget.initialTask.id).firstOrNull ??
        widget.initialTask;
  }

  Future<void> _sendSteer(BotTaskSummary task) async {
    final text = _steerController.text.trim();
    if (text.isEmpty || _sending) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    setState(() {
      _sending = true;
      _errorText = null;
      _deliveryNotice = null;
    });
    try {
      if (live != null) {
        final res = await live.sendBotParallelTaskMessage(
          widget.botId,
          task.id,
          content: text,
          generation: task.generation,
        );
        if (!mounted) return;
        _steerController.clear();
        widget.draftStore.clear(_draftKey);
        setState(() {
          _deliveryNotice = switch (res.delivery) {
            'resumed' => s.tr('已唤醒任务继续执行', 'Task resumed with your instruction'),
            'waiting_approval' => s.tr('已排队，审批通过后将自动应用', 'Queued until approval completes'),
            _ => s.tr('已排队，将在下一步执行前应用', 'Queued for the next step'),
          };
        });
      } else {
        final now = DateTime.now().toUtc();
        final prevDetail = controller.parallelTaskDetailFor(task.id) ?? BotTaskDetail(summary: task);
        final msg = BotTaskMessage(
          id: 'local-tmsg-${now.microsecondsSinceEpoch}',
          subagentId: task.activeSubagentId ?? 'sub-${task.id}',
          taskId: task.id,
          senderKind: 'user_steer',
          clientId: 'local-${now.microsecondsSinceEpoch}',
          sequence: prevDetail.messages.length + 1,
          content: text,
          createdAt: now,
        );
        final resumed = task.isCompleted || task.isFailed;
        final nextTask = resumed
            ? task.copyWith(status: 'queued', generation: task.generation + 1, clearLastError: true, updatedAt: now)
            : task.copyWith(updatedAt: now);
        controller.applyBotParallelTaskDetail(
          prevDetail.copyWith(
            summary: nextTask,
            messages: <BotTaskMessage>[...prevDetail.messages, msg],
          ),
        );
        _steerController.clear();
        widget.draftStore.clear(_draftKey);
        setState(() {
          _deliveryNotice = resumed
              ? s.tr('已唤醒任务继续执行', 'Task resumed with your instruction')
              : s.tr('已排队，将在下一步执行前应用', 'Queued for the next step');
        });
      }
      playHaptic(HapticEffect.lightTap);
    } catch (err) {
      if (mounted) {
        setState(() => _errorText = err.toString());
      }
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  Future<void> _stopTask(BotTaskSummary task) async {
    if (_stopping) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    setState(() {
      _stopping = true;
      _errorText = null;
    });
    try {
      if (live != null) {
        await live.stopBotParallelTask(widget.botId, task.id, generation: task.generation);
      } else {
        final now = DateTime.now().toUtc();
        controller.upsertBotParallelTask(task.copyWith(status: 'cancelled', updatedAt: now, completedAt: now));
      }
      playHaptic(HapticEffect.warning);
    } catch (err) {
      if (mounted) setState(() => _errorText = err.toString());
    } finally {
      if (mounted) setState(() => _stopping = false);
    }
  }

  Future<void> _shareToOrigin(BotTaskSummary task) async {
    if (_sharing) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    setState(() {
      _sharing = true;
      _errorText = null;
    });
    try {
      if (live != null) {
        await live.shareBotParallelTaskResult(widget.botId, task.id, generation: task.generation);
      } else if (task.originChannelId.isNotEmpty) {
        final summary = task.resultSummary ?? task.title;
        controller.applyMessages(task.originChannelId, <ChatMessage>[
          ...controller.messagesFor(task.originChannelId),
          ChatMessage(
            id: 'shared-task-${task.id}-${DateTime.now().microsecondsSinceEpoch}',
            conversationId: task.originChannelId,
            role: ChatRole.assistant,
            kind: ChatBlockKind.text,
            text: LocalizedText.same('**${task.title}**\n\n$summary'),
          ),
        ]);
      }
      playHaptic(HapticEffect.lightTap);
      if (mounted) setState(() => _sharedSuccess = true);
    } catch (err) {
      if (mounted) setState(() => _errorText = err.toString());
    } finally {
      if (mounted) setState(() => _sharing = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final task = _resolveTask(controller);
    final detail = controller.parallelTaskDetailFor(task.id);
    final messages = detail?.messages ?? const <BotTaskMessage>[];
    final statusColor = parallelTaskStatusColor(task.status, p);
    final isSideOrigin = task.originChannelKind == 'bot_side_chat' ||
        controller.sideChatByChannelId(task.originChannelId) != null;
    final originLabel = isSideOrigin
        ? (task.originChannelName ??
            controller.sideChatByChannelId(task.originChannelId)?.name ??
            s.temporarySession)
        : s.primaryChat;
    final keyboardInset = MediaQuery.viewInsetsOf(context).bottom;
    final safeBottom = MediaQuery.paddingOf(context).bottom;
    final bottomPad = math.max(keyboardInset, safeBottom) + 10;

    return Column(
      key: ValueKey<String>('parallel-task-sheet-${task.id}'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        // Header
        Padding(
          padding: const EdgeInsets.fromLTRB(18, 2, 10, 8),
          child: Row(
            children: <Widget>[
              ParallelTaskStatusDot(status: task.status, size: 9),
              const SizedBox(width: 9),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Text(
                      task.title.isEmpty ? s.parallelTasks : task.title,
                      key: const ValueKey<String>('task-sheet-title'),
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.pageTitle.copyWith(fontSize: 16.5),
                    ),
                    const SizedBox(height: 3),
                    Wrap(
                      spacing: 6,
                      runSpacing: 4,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: <Widget>[
                        Container(
                          key: const ValueKey<String>('task-sheet-status-pill'),
                          padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
                          decoration: BoxDecoration(
                            color: statusColor.withValues(alpha: 0.14),
                            borderRadius: BorderRadius.circular(999),
                          ),
                          child: Text(
                            s.taskStatusLabel(task.status),
                            style: theme.typography.caption.copyWith(
                              fontSize: 11,
                              fontWeight: FontWeight.w600,
                              color: statusColor,
                            ),
                          ),
                        ),
                        GestureDetector(
                          key: const ValueKey<String>('task-sheet-origin-badge'),
                          onTap: widget.onOpenOriginChannel == null || task.originChannelId.isEmpty
                              ? null
                              : () {
                                  Navigator.of(context).pop();
                                  widget.onOpenOriginChannel!(task.originChannelId);
                                },
                          child: Container(
                            padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
                            decoration: BoxDecoration(
                              color: p.surface,
                              borderRadius: BorderRadius.circular(999),
                              border: Border.all(color: p.hairline, width: 0.5),
                            ),
                            child: Text(
                              '${s.tr('来源', 'From')} · $originLabel',
                              style: theme.typography.caption.copyWith(fontSize: 11, color: p.text2),
                            ),
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
              GlassIconCapsuleButton(
                key: const ValueKey<String>('task-sheet-close'),
                icon: BotSeatIcons.close,
                embedded: true,
                iconSize: 18,
                semanticLabel: s.close,
                onPressed: () => Navigator.of(context).maybePop(),
              ),
            ],
          ),
        ),

        // Scrollable content
        Expanded(
          child: ListView(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 16),
            children: <Widget>[
              if (_errorText != null)
                ShellNotice(
                  message: _errorText!,
                  tone: NoticeTone.danger,
                  margin: const EdgeInsets.only(bottom: 10),
                ),

              if (task.isWaitingApproval || task.pendingApprovalId != null)
                ShellNotice(
                  title: s.tr('等待你的审批', 'Waiting for your approval'),
                  message: s.tr(
                    '此任务在来源会话中发起了待审批操作，批准后将从断点自动继续。',
                    'This task requested approval in its origin session and will resume automatically once approved.',
                  ),
                  tone: NoticeTone.warning,
                  margin: const EdgeInsets.only(bottom: 10),
                  action: widget.onOpenOriginChannel == null || task.originChannelId.isEmpty
                      ? null
                      : InlineCapsuleButton(
                          key: const ValueKey<String>('task-sheet-approval-jump'),
                          label: s.goToApproval,
                          onPressed: () {
                            Navigator.of(context).pop();
                            widget.onOpenOriginChannel!(task.originChannelId);
                          },
                        ),
                ),

              if (task.resultSummary != null && task.resultSummary!.isNotEmpty) ...<Widget>[
                Padding(
                  padding: const EdgeInsets.only(left: 2, bottom: 5),
                  child: Text(s.tr('结果摘要', 'Result summary'), style: theme.typography.sectionHeader),
                ),
                Container(
                  key: const ValueKey<String>('task-sheet-result-summary'),
                  margin: const EdgeInsets.only(bottom: 12),
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: p.surface,
                    borderRadius: BorderRadius.circular(14),
                    border: Border.all(color: p.hairline, width: 0.5),
                  ),
                  child: Text(
                    task.resultSummary!,
                    style: theme.typography.body.copyWith(fontSize: 13.5, height: 1.45),
                  ),
                ),
              ],

              if (task.lastError != null && task.lastError!.isNotEmpty) ...<Widget>[
                Padding(
                  padding: const EdgeInsets.only(left: 2, bottom: 5),
                  child: Text(s.tr('失败原因', 'Error'), style: theme.typography.sectionHeader),
                ),
                Container(
                  key: const ValueKey<String>('task-sheet-last-error'),
                  margin: const EdgeInsets.only(bottom: 12),
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: p.danger.withValues(alpha: p.isDark ? 0.16 : 0.08),
                    borderRadius: BorderRadius.circular(14),
                    border: Border.all(color: p.danger.withValues(alpha: 0.3), width: 0.5),
                  ),
                  child: Text(
                    task.lastError!,
                    style: theme.typography.body.copyWith(fontSize: 13, color: p.danger),
                  ),
                ),
              ],

              // Action controls: Bring to chat & Stop this task
              if (task.isActive || task.isCompleted || (task.resultSummary?.isNotEmpty ?? false)) ...<Widget>[
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: <Widget>[
                    if (task.isCompleted || (task.resultSummary?.isNotEmpty ?? false))
                      GestureDetector(
                        key: const ValueKey<String>('task-sheet-share-btn'),
                        onTap: _sharing ? null : () => _shareToOrigin(task),
                        child: Container(
                          padding: const EdgeInsets.symmetric(horizontal: 13, vertical: 8),
                          decoration: BoxDecoration(
                            color: _sharedSuccess ? p.ok.withValues(alpha: 0.14) : p.primary,
                            borderRadius: BorderRadius.circular(999),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              Icon(
                                _sharedSuccess ? BotSeatIcons.check : BotSeatIcons.share,
                                size: 14,
                                color: _sharedSuccess ? p.ok : p.onPrimary,
                              ),
                              const SizedBox(width: 5),
                              Text(
                                _sharedSuccess ? s.broughtToChat : s.bringToChat,
                                style: theme.typography.secondary.copyWith(
                                  fontWeight: uiWeight(FontWeight.w600),
                                  color: _sharedSuccess ? p.ok : p.onPrimary,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    if (task.isActive)
                      GestureDetector(
                        key: const ValueKey<String>('task-sheet-stop-btn'),
                        onTap: _stopping ? null : () => _stopTask(task),
                        child: Container(
                          padding: const EdgeInsets.symmetric(horizontal: 13, vertical: 8),
                          decoration: BoxDecoration(
                            color: p.danger.withValues(alpha: 0.12),
                            borderRadius: BorderRadius.circular(999),
                            border: Border.all(color: p.danger.withValues(alpha: 0.3), width: 0.5),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              Icon(BotSeatIcons.stop, size: 14, color: p.danger),
                              const SizedBox(width: 5),
                              Text(
                                s.stopThisTask,
                                style: theme.typography.secondary.copyWith(
                                  fontWeight: uiWeight(FontWeight.w600),
                                  color: p.danger,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: 14),
              ],

              // Directed instructions / milestones
              Row(
                children: <Widget>[
                  Text(s.tr('定向指令与进展', 'Instructions & milestones'), style: theme.typography.sectionHeader),
                  const Spacer(),
                  if (_loadingDetail)
                    Text(s.tr('同步中…', 'Syncing…'), style: theme.typography.caption.copyWith(color: p.faint)),
                ],
              ),
              const SizedBox(height: 6),
              if (messages.isEmpty)
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 14),
                  decoration: BoxDecoration(
                    color: p.surface,
                    borderRadius: BorderRadius.circular(12),
                  ),
                  child: Text(
                    s.tr('暂无定向补充指令。你可以在下方直接补充要求，不会覆盖主私聊草稿。',
                        'No directed instructions yet. Send follow-ups below without touching your main chat draft.'),
                    style: theme.typography.caption,
                  ),
                )
              else
                for (final msg in messages)
                  Container(
                    key: ValueKey<String>('task-sheet-message-${msg.id}'),
                    margin: const EdgeInsets.only(bottom: 8),
                    padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
                    decoration: BoxDecoration(
                      color: p.surface,
                      borderRadius: BorderRadius.circular(12),
                      border: Border.all(color: p.hairline, width: 0.5),
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Text(
                              msg.senderKind == 'parent_agent'
                                  ? s.tr('机器人调度', 'Bot dispatch')
                                  : s.tr('我', 'Me'),
                              style: theme.typography.caption.copyWith(fontWeight: FontWeight.w600, color: p.text2),
                            ),
                            const Spacer(),
                            Container(
                              padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1.5),
                              decoration: BoxDecoration(
                                color: (msg.isConsumed ? p.ok : p.link).withValues(alpha: 0.14),
                                borderRadius: BorderRadius.circular(999),
                              ),
                              child: Text(
                                msg.isConsumed ? s.consumedLabel : s.queuedLabel,
                                style: theme.typography.caption.copyWith(
                                  fontSize: 10.5,
                                  fontWeight: FontWeight.w600,
                                  color: msg.isConsumed ? p.ok : p.link,
                                ),
                              ),
                            ),
                          ],
                        ),
                        const SizedBox(height: 4),
                        Text(msg.content, style: theme.typography.body.copyWith(fontSize: 13.5)),
                      ],
                    ),
                  ),
            ],
          ),
        ),

        // Targeted simultaneous input bar (draft key: task:<taskId>)
        if (!task.isCancelled)
          Container(
            padding: EdgeInsets.fromLTRB(14, 8, 14, bottomPad),
            decoration: BoxDecoration(
              border: Border(top: BorderSide(color: p.hairline, width: 0.5)),
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Padding(
                  padding: const EdgeInsets.only(left: 4, bottom: 5),
                  child: Text(
                    s.steerTargetLabel(task.title.isEmpty ? s.parallelTasks : task.title),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.caption.copyWith(fontWeight: FontWeight.w600, color: p.text2),
                  ),
                ),
                if (_deliveryNotice != null)
                  Padding(
                    padding: const EdgeInsets.only(left: 4, bottom: 5),
                    child: Text(
                      _deliveryNotice!,
                      style: theme.typography.caption.copyWith(color: p.ok),
                    ),
                  ),
                Row(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  children: <Widget>[
                    Expanded(
                      child: GestureDetector(
                        behavior: HitTestBehavior.opaque,
                        onTap: () => BotSeatTextInput.requestKeyboard(_steerFocus),
                        child: Container(
                          constraints: const BoxConstraints(minHeight: 40),
                          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                          decoration: BoxDecoration(
                            color: p.surface,
                            borderRadius: BorderRadius.circular(18),
                            border: Border.all(color: p.hairline, width: 0.5),
                          ),
                          child: Stack(
                            alignment: Alignment.centerLeft,
                            children: <Widget>[
                              if (_steerController.text.isEmpty)
                                IgnorePointer(
                                  child: Text(
                                    task.isCompleted || task.isFailed
                                        ? s.tr('继续追问或要求修订…', 'Follow up to resume this task…')
                                        : s.tr('输入补充指令…', 'Send a directed instruction…'),
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: theme.typography.body.copyWith(fontSize: 13.5, color: p.muted),
                                  ),
                                ),
                              BotSeatTextInput(
                                key: const ValueKey<String>('task-sheet-input'),
                                controller: _steerController,
                                focusNode: _steerFocus,
                                maxLines: 4,
                                minLines: 1,
                                textInputAction: TextInputAction.send,
                                onSubmitted: (_) => _sendSteer(task),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    GestureDetector(
                      key: const ValueKey<String>('task-sheet-send-btn'),
                      onTap: _steerController.text.trim().isEmpty || _sending ? null : () => _sendSteer(task),
                      child: Opacity(
                        opacity: _steerController.text.trim().isEmpty || _sending ? 0.4 : 1.0,
                        child: Container(
                          width: 36,
                          height: 36,
                          decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                          child: Icon(BotSeatIcons.arrowUp, size: 18, color: p.onPrimary),
                        ),
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
      ],
    );
  }
}

/// Opens a quick-create sheet to dispatch a new background parallel task.
Future<BotTaskSummary?> showCreateParallelTaskSheet(
  BuildContext context, {
  required String botId,
  String? originChannelId,
}) {
  return showLiquidGlassSheet<BotTaskSummary?>(
    context: context,
    detents: const <double>[0.58],
    builder: (sheetCtx) => _CreateParallelTaskSheetBody(
      botId: botId,
      originChannelId: originChannelId,
    ),
  );
}

class _CreateParallelTaskSheetBody extends StatefulWidget {
  const _CreateParallelTaskSheetBody({required this.botId, this.originChannelId});

  final String botId;
  final String? originChannelId;

  @override
  State<_CreateParallelTaskSheetBody> createState() => _CreateParallelTaskSheetBodyState();
}

class _CreateParallelTaskSheetBodyState extends State<_CreateParallelTaskSheetBody> {
  final TextEditingController _titleController = TextEditingController();
  final TextEditingController _promptController = TextEditingController();
  bool _submitting = false;
  String? _error;

  @override
  void dispose() {
    _titleController.dispose();
    _promptController.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    final prompt = _promptController.text.trim();
    if (prompt.isEmpty || _submitting) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final resolvedOrigin = widget.originChannelId ??
        controller.botById(widget.botId)?.dmChannelId ??
        controller.conversationForBot(widget.botId)?.id;
    setState(() {
      _submitting = true;
      _error = null;
    });
    try {
      final BotTaskSummary created;
      if (live != null) {
        created = await live.createBotParallelTask(
          widget.botId,
          prompt: prompt,
          title: _titleController.text.trim(),
          originChannelId: resolvedOrigin,
        );
      } else {
        final now = DateTime.now().toUtc();
        final title = _titleController.text.trim().isNotEmpty
            ? _titleController.text.trim()
            : (prompt.length > 36 ? '${prompt.substring(0, 36)}…' : prompt);
        created = BotTaskSummary(
          id: 'local-task-${now.microsecondsSinceEpoch}',
          botId: widget.botId,
          originChannelId: resolvedOrigin ?? '',
          originChannelKind: 'bot_dm',
          title: title,
          status: 'running',
          createdAt: now,
          updatedAt: now,
        );
        controller.upsertBotParallelTask(created);
      }
      playHaptic(HapticEffect.lightTap);
      if (mounted) Navigator.of(context).pop(created);
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _submitting = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ShellSheetBody(
      title: s.newParallelTask,
      subtitle: s.tr('在后台独立执行，不阻塞当前对话', 'Runs in the background without blocking chat'),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('create-task-cancel-btn'),
          label: s.cancel,
          secondary: true,
          expand: true,
          onPressed: () => Navigator.of(context).pop(),
        ),
        PrimaryActionPill(
          key: const ValueKey<String>('create-task-submit-btn'),
          label: _submitting ? s.tr('创建中…', 'Creating…') : s.confirm,
          expand: true,
          onPressed: _submitting ? null : _submit,
        ),
      ],
      children: <Widget>[
        if (_error != null) ShellNotice(message: _error!, tone: NoticeTone.danger),
        ShellTextField(
          controller: _titleController,
          fieldKey: const ValueKey<String>('create-task-title-input'),
          label: s.tr('标题（可选）', 'Title (optional)'),
          placeholder: s.tr('例如：竞品价格调研', 'e.g. Competitor pricing research'),
        ),
        const SizedBox(height: 6),
        ShellTextField(
          controller: _promptController,
          fieldKey: const ValueKey<String>('create-task-prompt-input'),
          label: s.tr('任务说明', 'Task prompt'),
          placeholder: s.tr('描述希望机器人在后台完成的事项…', 'Describe what the bot should work on in the background…'),
          maxLines: 5,
          minLines: 3,
        ),
      ],
    );
  }
}

/// Opens a rename sheet for a temporary session. Returns the new name if saved.
Future<String?> showRenameSideChatSheet(
  BuildContext context, {
  required String currentName,
}) {
  return showLiquidGlassSheet<String?>(
    context: context,
    detents: const <double>[0.42],
    builder: (sheetCtx) => _RenameSideChatSheetBody(currentName: currentName),
  );
}

class _RenameSideChatSheetBody extends StatefulWidget {
  const _RenameSideChatSheetBody({required this.currentName});

  final String currentName;

  @override
  State<_RenameSideChatSheetBody> createState() => _RenameSideChatSheetBodyState();
}

class _RenameSideChatSheetBodyState extends State<_RenameSideChatSheetBody> {
  late final TextEditingController _controller = TextEditingController(text: widget.currentName);

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  void _save() {
    final next = _controller.text.trim();
    if (next.isEmpty) return;
    Navigator.of(context).pop(next);
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ShellSheetBody(
      title: s.tr('重命名临时会话', 'Rename temporary session'),
      actions: <Widget>[
        PrimaryActionPill(
          label: s.cancel,
          secondary: true,
          expand: true,
          onPressed: () => Navigator.of(context).pop(),
        ),
        PrimaryActionPill(
          key: const ValueKey<String>('rename-side-chat-save-btn'),
          label: s.save,
          expand: true,
          onPressed: _save,
        ),
      ],
      children: <Widget>[
        ShellTextField(
          controller: _controller,
          fieldKey: const ValueKey<String>('rename-side-chat-input'),
          label: s.tr('会话名称', 'Session name'),
          placeholder: s.temporarySession,
          onSubmitted: (_) => _save(),
        ),
      ],
    );
  }
}

/// Action sheet for renaming, closing/reopening, or deleting a temporary session.
Future<void> showSideChatActionsSheet(
  BuildContext context, {
  required String botId,
  required SideChatSummary sideChat,
  VoidCallback? onDeleted,
  VoidCallback? onClosed,
  VoidCallback? onReopened,
}) async {
  final s = S.of(context);
  final action = await showLiquidGlassSheet<String>(
    context: context,
    detents: const <double>[0.40],
    builder: (sheetCtx) => ShellSheetBody(
      title: sideChat.name.isEmpty ? s.temporarySession : sideChat.name,
      children: <Widget>[
        GroupedSection(
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('side-chat-action-rename'),
              icon: BotSeatIcons.pencil,
              title: s.renameSession,
              onTap: () => Navigator.of(sheetCtx).pop('rename'),
            ),
            if (sideChat.isOpen)
              GroupedRow(
                key: const ValueKey<String>('side-chat-action-close'),
                icon: BotSeatIcons.eyeOff,
                title: s.closeSession,
                onTap: () => Navigator.of(sheetCtx).pop('close'),
              )
            else
              GroupedRow(
                key: const ValueKey<String>('side-chat-action-reopen'),
                icon: BotSeatIcons.refresh,
                title: s.reopenSession,
                onTap: () => Navigator.of(sheetCtx).pop('reopen'),
              ),
            GroupedRow(
              key: const ValueKey<String>('side-chat-action-delete'),
              icon: BotSeatIcons.trash,
              title: s.deleteSession,
              destructive: true,
              onTap: () => Navigator.of(sheetCtx).pop('delete'),
            ),
          ],
        ),
      ],
    ),
  );
  if (action == null || !context.mounted) return;
  final controller = AppScope.read(context);
  final live = LiveBackendService.maybeOf(controller);

  if (action == 'rename') {
    final nextName = await showRenameSideChatSheet(context, currentName: sideChat.name);
    if (nextName == null || nextName == sideChat.name || !context.mounted) return;
    if (live != null) {
      await live.updateBotSideChat(botId, sideChat.channelId, name: nextName);
    } else {
      controller.upsertBotSideChat(sideChat.copyWith(name: nextName, updatedAt: DateTime.now().toUtc()));
    }
  } else if (action == 'close') {
    if (live != null) {
      await live.updateBotSideChat(botId, sideChat.channelId, isOpen: false);
    } else {
      controller.upsertBotSideChat(sideChat.copyWith(isOpen: false, updatedAt: DateTime.now().toUtc()));
    }
    onClosed?.call();
  } else if (action == 'reopen') {
    if (live != null) {
      await live.updateBotSideChat(botId, sideChat.channelId, isOpen: true);
    } else {
      controller.upsertBotSideChat(sideChat.copyWith(isOpen: true, updatedAt: DateTime.now().toUtc()));
    }
    onReopened?.call();
  } else if (action == 'delete') {
    final confirmed = await showShellConfirmSheet(
      context,
      title: s.deleteSessionConfirmTitle,
      message: s.deleteSessionConfirmMessage,
      confirmLabel: s.delete,
      destructive: true,
    );
    if (!confirmed || !context.mounted) return;
    if (live != null) {
      await live.deleteBotSideChat(botId, sideChat.channelId);
    } else {
      controller.removeBotSideChat(botId, sideChat.channelId);
      ChatDraftStore.instance.clear('channel:${sideChat.channelId}');
    }
    onDeleted?.call();
  }
}
