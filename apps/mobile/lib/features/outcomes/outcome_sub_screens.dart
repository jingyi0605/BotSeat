import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';
import 'goal_model.dart';
import 'note_editor_screen.dart';
import 'outcome_action_sheets.dart';
import 'outcomes_store.dart';
import 'widgets/workspace_kit.dart';

enum _CreateMode { auto, todo, standard }

/// `NewOutcomeScreen` — smart capture with optional attachment, multi-item
/// split preview, idempotent replay, and direct Goal/To-do creation in live mode.
class NewOutcomeScreen extends StatefulWidget {
  const NewOutcomeScreen({super.key});

  @override
  State<NewOutcomeScreen> createState() => _NewOutcomeScreenState();
}

class _NewOutcomeScreenState extends State<NewOutcomeScreen> {
  final TextEditingController _input = TextEditingController();
  final TextEditingController _detailInput = TextEditingController();
  _CreateMode _mode = _CreateMode.auto;
  String? _botId;
  DateTime? _dueAt;
  String? _attachment;
  IntakeDraft? _draft;
  String? _error;
  bool _submitting = false;

  @override
  void dispose() {
    _input.dispose();
    _detailInput.dispose();
    super.dispose();
  }

  String? _resolvedBotId(AppController app) {
    if (_botId != null && _botId!.isNotEmpty) return _botId;
    final primary = app.bots.where((b) => b.isPrimary).firstOrNull ?? app.bots.firstOrNull;
    return primary?.id;
  }

  void _analyze(OutcomesStore store) {
    final text = _input.text.trim();
    if (text.isEmpty && _attachment == null) return;
    setState(() {
      _error = null;
      _draft = store.submitIntake(text, attachmentName: _attachment);
    });
  }

  Future<void> _submitLive(AppController app, OutcomesStore store) async {
    final s = S.of(context);
    if (app.enterpriseFailClosed) {
      setState(() => _error = s.tr('企业连接已断开，操作已暂停', 'Enterprise connection lost — actions paused'));
      return;
    }
    final text = _input.text.trim();
    if (text.isEmpty) {
      setState(() => _error = s.tr('请输入内容', 'Please enter content'));
      return;
    }
    final live = LiveBackendService.maybeOf(app);
    if (live == null) {
      setState(() => _error = s.tr('当前未连接到服务器', 'Not connected to server'));
      return;
    }
    setState(() {
      _submitting = true;
      _error = null;
    });
    try {
      switch (_mode) {
        case _CreateMode.auto:
          await live.outcomes.submitIntake(
            store,
            text: text,
            botId: _botId,
            botSpecified: _botId != null && _botId!.isNotEmpty,
          );
        case _CreateMode.todo:
          await live.outcomes.createOutcome(
            store,
            kind: 'todo',
            title: text.split('\n').first.trim(),
            description: _detailInput.text.trim().isNotEmpty ? _detailInput.text.trim() : null,
            botId: _botId,
            dueAt: _dueAt,
          );
        case _CreateMode.standard:
          final botId = _resolvedBotId(app);
          if (botId == null || botId.isEmpty) {
            setState(() => _error = s.tr('创建目标需要选择一个负责机器人', 'Select a bot to create a goal'));
            return;
          }
          await live.outcomes.createOutcome(
            store,
            kind: 'standard',
            title: text.split('\n').first.trim(),
            description: _detailInput.text.trim().isNotEmpty ? _detailInput.text.trim() : text,
            botId: botId,
            dueAt: _dueAt,
            autoPlan: true,
          );
      }
      if (mounted) Navigator.of(context).pop();
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    } finally {
      if (mounted) setState(() => _submitting = false);
    }
  }

  Future<void> _confirm(AppController app, OutcomesStore store) async {
    final draft = _draft;
    if (draft == null) return;
    if (app.isLive) {
      await _submitLive(app, store);
      return;
    }
    try {
      store.confirmIntake(draft);
      Navigator.of(context).pop();
    } on OutcomeActionException catch (e) {
      setState(() => _error = e.message.resolve(S.of(context).locale));
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    final selectedBot = _botId == null ? null : app.botById(_botId!);
    final defaultBot = app.bots.where((b) => b.isPrimary).firstOrNull ?? app.bots.firstOrNull;
    final botDisplay = selectedBot != null
        ? s.text(selectedBot.name)
        : (_mode == _CreateMode.standard && defaultBot != null
            ? '${s.text(defaultBot.name)} (${s.tr("默认", "Default")})'
            : s.tr('自动分配', 'Auto assign'));

    return ShellPage(
      title: s.tr('智能收集', 'Smart Capture'),
      children: <Widget>[
        if (app.isLive)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
            child: GlassSegmentedControl<_CreateMode>(
              key: const ValueKey<String>('intake-mode-segment'),
              selected: _mode,
              segments: <GlassSegment<_CreateMode>>[
                GlassSegment<_CreateMode>(value: _CreateMode.auto, label: s.tr('智能收集', 'Smart')),
                GlassSegment<_CreateMode>(value: _CreateMode.todo, label: s.tr('待办', 'To-do')),
                GlassSegment<_CreateMode>(value: _CreateMode.standard, label: s.tr('目标', 'Goal')),
              ],
              onChanged: (m) => setState(() {
                _mode = m;
                _error = null;
              }),
            ),
          ),
        GroupedSection(
          header: _mode == _CreateMode.auto
              ? s.tr('描述目标或待办（换行 / 分号可自动拆分多条）', 'DESCRIBE GOALS OR TODOS')
              : _mode == _CreateMode.todo
                  ? s.tr('待办内容', 'TO-DO DETAILS')
                  : s.tr('目标标题与说明', 'GOAL TITLE & BRIEF'),
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: ShellTextField(
                fieldKey: const ValueKey<String>('intake-text-input'),
                controller: _input,
                maxLines: _mode == _CreateMode.auto ? 5 : 2,
                placeholder: _mode == _CreateMode.auto
                    ? s.tr(
                        '例如：\n整理三家 SSO 供应商对比报告；\n记得周五前把差旅报销发给财务',
                        'e.g. Compare 3 SSO vendors;\nRemind Finance about travel receipts',
                      )
                    : _mode == _CreateMode.todo
                        ? s.tr('输入待办标题', 'Enter to-do title')
                        : s.tr('输入目标标题', 'Enter goal title'),
              ),
            ),
            if (app.isLive && _mode != _CreateMode.auto)
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: ShellTextField(
                  fieldKey: const ValueKey<String>('intake-detail-input'),
                  controller: _detailInput,
                  maxLines: 4,
                  placeholder: s.tr('补充背景、验收标准或备注（可选）', 'Additional context or notes (optional)'),
                ),
              ),
            if (app.isLive && app.bots.isNotEmpty)
              GroupedRow(
                key: const ValueKey<String>('intake-bot-picker'),
                title: s.tr('负责机器人', 'Responsible bot'),
                value: botDisplay,
                icon: BotSeatIcons.person,
                showChevron: true,
                onTap: () async {
                  final picked = await pickOutcomeBotId(context, app, currentBotId: _botId);
                  if (picked != null && mounted) setState(() => _botId = picked);
                },
              ),
            if (app.isLive && _mode != _CreateMode.auto)
              GroupedRow(
                key: const ValueKey<String>('intake-due-picker'),
                title: s.tr('截止日期', 'Due date'),
                value: _dueAt == null ? s.tr('未设置', 'Not set') : goalDateKey(_dueAt!),
                icon: BotSeatIcons.calendar,
                showChevron: true,
                onTap: () async {
                  final picked = await showOutcomeDueSheet(
                    context,
                    title: s.tr('设置截止日期', 'Set due date'),
                    now: store.now,
                    currentDue: _dueAt,
                    allowClear: true,
                    postponeMode: false,
                  );
                  if (!mounted || picked == null) return;
                  setState(() {
                    switch (picked) {
                      case DueDateCleared():
                        _dueAt = null;
                      case DueDatePicked(:final date):
                        _dueAt = date;
                    }
                  });
                },
              ),
            if (!app.isLive)
              GroupedRow(
                title: _attachment ?? s.tr('附加文件（可选）', 'Attach file (optional)'),
                icon: BotSeatIcons.clip,
                trailing: _attachment == null
                    ? ChipPill(
                        label: s.tr('添加示例附件', 'Add sample'),
                        selected: false,
                        onTap: () => setState(() => _attachment = 'SSO-Quotes-2026.pdf'),
                      )
                    : ChipPill(
                        label: s.tr('移除', 'Remove'),
                        selected: false,
                        onTap: () => setState(() => _attachment = null),
                      ),
              ),
          ],
        ),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
            child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
          ),
        if (app.isLive)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 14, 16, 16),
            child: PrimaryActionPill(
              key: const ValueKey<String>('intake-submit-btn'),
              label: _submitting
                  ? s.tr('正在提交…', 'Submitting…')
                  : switch (_mode) {
                      _CreateMode.auto => s.tr('智能识别并创建', 'Smart Capture'),
                      _CreateMode.todo => s.tr('创建待办', 'Create To-do'),
                      _CreateMode.standard => s.tr('创建目标并规划', 'Create Goal & Plan'),
                    },
              onPressed: (_submitting || app.enterpriseFailClosed) ? null : () => unawaited(_submitLive(app, store)),
            ),
          )
        else ...<Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 14, 16, 8),
            child: PrimaryActionPill(
              key: const ValueKey<String>('intake-analyze-btn'),
              label: s.tr('智能拆分与规划草案', 'Split & Draft Plan'),
              onPressed: () => _analyze(store),
            ),
          ),
          if (_draft != null) ...<Widget>[
            GroupedSection(
              header: s.tr('识别结果（${_draft!.items.length} 条）', 'DETECTED ITEMS (${_draft!.items.length})'),
              children: <Widget>[
                for (final item in _draft!.items)
                  GroupedRow(
                    title: item.title,
                    subtitle: item.kind == IntakeKind.todo
                        ? s.tr('识别为：待办', 'Detected: Todo')
                        : s.tr('识别为：目标（自动规划 4 步）', 'Detected: Goal (4-step plan)'),
                    trailing: CapsuleToggle(
                      value: item.included,
                      onChanged: (v) => setState(() => item.included = v),
                    ),
                  ),
              ],
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 14, 16, 16),
              child: PrimaryActionPill(
                key: const ValueKey<String>('intake-confirm-btn'),
                label: s.tr('确认创建', 'Confirm & Create'),
                onPressed: () => unawaited(_confirm(app, store)),
              ),
            ),
          ],
        ],
      ],
    );
  }
}

/// `OutcomeDetailScreen` — full lifecycle screen for Goals (`standard`,
/// `tracked`, `scheduled_once`) and non-goal records (`todo`, `note`,
/// `explore_idea`): contract approval, planner feedback, pause/resume/recover,
/// criteria review, prereview adoption, acceptance/rework, work-item controls,
/// pending decisions, deliverables, and due-date editing.
class OutcomeDetailScreen extends StatefulWidget {
  const OutcomeDetailScreen({super.key, required this.outcomeId});

  final String outcomeId;

  @override
  State<OutcomeDetailScreen> createState() => _OutcomeDetailScreenState();
}

class _OutcomeDetailScreenState extends State<OutcomeDetailScreen> {
  final TextEditingController _reworkInput = TextEditingController();
  final TextEditingController _approvalCommentInput = TextEditingController();
  final TextEditingController _plannerMessageInput = TextEditingController();
  int _transcriptLimit = 6;
  String? _error;
  String? _notice;
  bool _loadingLive = false;
  bool _loadingThread = false;
  bool _busy = false;
  bool _liveFetched = false;
  bool _showThread = false;
  int? _loadedServerRevision;
  final Set<String> _expandedOutputs = <String>{};
  List<LibraryEntry> _linkedNotes = const <LibraryEntry>[];

  @override
  void initState() {
    super.initState();
    _approvalCommentInput.addListener(_onDraftChanged);
    _plannerMessageInput.addListener(_onDraftChanged);
  }

  void _onDraftChanged() {
    if (mounted) setState(() {});
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_liveFetched) {
      _liveFetched = true;
      final app = AppScope.of(context);
      final live = LiveBackendService.maybeOf(app);
      if (app.isLive && live != null) {
        unawaited(_refreshLive(app, live));
      }
    }
  }

  Future<void> _refreshLive(AppController app, LiveBackendService live) async {
    final store = OutcomesStore.of(app);
    _loadedServerRevision = store.outcomeById(widget.outcomeId)?.serverRevision ?? _loadedServerRevision;
    setState(() => _loadingLive = true);
    try {
      final rec = await live.outcomes.loadOutcomeDetail(store, widget.outcomeId);
      if (rec != null) {
        _loadedServerRevision = rec.serverRevision;
      }
      if (rec != null && rec.workItems.isNotEmpty) {
        final firstBot = rec.workItems.where((w) => !w.isHuman && !w.id.startsWith('plan:')).firstOrNull;
        if (firstBot != null) {
          await live.outcomes.loadWorkItemTranscript(store, widget.outcomeId, firstBot.id);
        }
      }
      try {
        final notes = await live.fetchLinkedNotesForOutcome(widget.outcomeId);
        if (mounted) setState(() => _linkedNotes = notes);
      } catch (_) {}
    } finally {
      if (mounted) setState(() => _loadingLive = false);
    }
  }

  @override
  void dispose() {
    _approvalCommentInput.removeListener(_onDraftChanged);
    _plannerMessageInput.removeListener(_onDraftChanged);
    _reworkInput.dispose();
    _approvalCommentInput.dispose();
    _plannerMessageInput.dispose();
    super.dispose();
  }

  Future<bool> _runAction(
    VoidCallback? previewFn,
    Future<void> Function(LiveBackendService live)? liveFn, {
    String? successNotice,
  }) async {
    final app = AppScope.of(context);
    final live = LiveBackendService.maybeOf(app);
    if (app.isLive && live != null && liveFn != null) {
      if (_busy) return false;
      setState(() {
        _busy = true;
        _error = null;
        _notice = null;
      });
      try {
        await liveFn(live);
        if (mounted && successNotice != null) {
          setState(() => _notice = successNotice);
        }
        return true;
      } catch (e) {
        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
        return false;
      } finally {
        if (mounted) setState(() => _busy = false);
      }
    }
    if (previewFn == null) return false;
    try {
      setState(() {
        _error = null;
        _notice = null;
      });
      previewFn();
      if (mounted && successNotice != null) {
        setState(() => _notice = successNotice);
      }
      return true;
    } on OutcomeActionException catch (e) {
      setState(() => _error = e.message.resolve(S.of(context).locale));
      return false;
    }
  }

  Future<void> _editDueDate(AppController app, OutcomesStore store, OutcomeRecord o, {required bool postponeMode}) async {
    final s = S.of(context);
    final result = await showOutcomeDueSheet(
      context,
      title: postponeMode ? s.tr('延期 / 改期', 'Postpone / due date') : s.tr('修改截止日期', 'Edit due date'),
      now: store.now,
      currentDue: o.due,
      allowClear: true,
      postponeMode: postponeMode,
    );
    if (!mounted || result == null) return;
    switch (result) {
      case DueDateCleared():
        await _runAction(
          null,
          (live) => live.outcomes.updateDueDate(store, o.id, null, reloadDetail: true),
          successNotice: s.tr('已清除截止日期', 'Cleared due date'),
        );
      case DueDatePicked(:final date, :final fromPreset):
        if (fromPreset && o.due != null && !date.isAfter(o.due!)) {
          setState(() => _notice = s.tr('原期限更晚，已保持不变', 'The current due date is later — kept unchanged'));
          return;
        }
        await _runAction(
          null,
          (live) => live.outcomes.updateDueDate(store, o.id, date, reloadDetail: true),
          successNotice: s.tr('已更新截止日期为 ${goalDateKey(date)}', 'Due date updated to ${goalDateKey(date)}'),
        );
    }
  }

  Future<void> _editMetadata(AppController app, OutcomesStore store, OutcomeRecord o) async {
    final s = S.of(context);
    final titleCtrl = TextEditingController(text: s.text(o.title));
    final descCtrl = TextEditingController(text: o.description ?? o.summary ?? '');
    var urgency = o.urgency ?? 'normal';
    bool? saved;
    late final String nextTitle;
    late final String nextDesc;
    try {
      saved = await showLiquidGlassSheet<bool>(
        context: context,
        detents: const <double>[0.65, 0.9],
        builder: (sheetCtx) => StatefulBuilder(
          builder: (sheetCtx, setSheetState) {
            final theme = BotSeatTheme.of(sheetCtx);
            return ListView(
              padding: const EdgeInsets.fromLTRB(6, 8, 6, 24),
              children: <Widget>[
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                  child: Text(s.tr('编辑信息', 'Edit details'), style: theme.typography.pageTitle),
                ),
                const SizedBox(height: 10),
                ShellTextField(
                  fieldKey: const ValueKey<String>('outcome-edit-title'),
                  controller: titleCtrl,
                  placeholder: s.tr('标题', 'Title'),
                  maxLines: 1,
                ),
                const SizedBox(height: 8),
                ShellTextField(
                  fieldKey: const ValueKey<String>('outcome-edit-desc'),
                  controller: descCtrl,
                  placeholder: s.tr('说明 / 背景', 'Description / summary'),
                  maxLines: 4,
                ),
                const SizedBox(height: 10),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                  child: GlassSegmentedControl<String>(
                    selected: urgency,
                    segments: <GlassSegment<String>>[
                      GlassSegment<String>(value: 'low', label: s.tr('低', 'Low')),
                      GlassSegment<String>(value: 'normal', label: s.tr('普通', 'Normal')),
                      GlassSegment<String>(value: 'high', label: s.tr('紧急', 'High')),
                    ],
                    onChanged: (v) => setSheetState(() => urgency = v),
                  ),
                ),
                const SizedBox(height: 14),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                  child: PrimaryActionPill(
                    key: const ValueKey<String>('outcome-edit-save-btn'),
                    label: s.tr('保存修改', 'Save'),
                    onPressed: () {
                      if (titleCtrl.text.trim().isEmpty) return;
                      Navigator.of(sheetCtx).pop(true);
                    },
                  ),
                ),
              ],
            );
          },
        ),
      );
      nextTitle = titleCtrl.text.trim();
      nextDesc = descCtrl.text.trim();
    } finally {
      titleCtrl.dispose();
      descCtrl.dispose();
    }
    if (saved != true || !mounted || nextTitle.isEmpty) return;
    await _runAction(
      null,
      (live) => live.outcomes.patchOutcome(
        store,
        o.id,
        expectedRevision: o.serverRevision,
        title: nextTitle,
        description: nextDesc,
        urgency: urgency,
      ),
      successNotice: s.tr('已保存修改', 'Saved changes'),
    );
  }

  Future<void> _convertOutcome(AppController app, OutcomesStore store, OutcomeRecord o, {required String targetKind}) async {
    final s = S.of(context);
    String? botId;
    if (targetKind == 'standard') {
      botId = await pickOutcomeBotId(
        context,
        app,
        currentBotId: o.botId,
        title: s.tr('选择负责机器人', 'Choose responsible bot'),
      );
      if (!mounted || botId == null || botId.isEmpty) return;
    }
    await _runAction(
      null,
      (live) => live.outcomes.convertOutcome(
        store,
        o.id,
        targetKind: targetKind,
        expectedRevision: o.serverRevision,
        botId: botId,
        autoPlan: targetKind == 'standard',
        reloadDetail: true,
      ),
      successNotice: targetKind == 'standard'
          ? s.tr('已转为目标并开始规划', 'Converted to goal')
          : s.tr('已转为待办', 'Converted to to-do'),
    );
  }

  Future<void> _confirmCancelRecord(AppController app, OutcomesStore store, OutcomeRecord o) async {
    final s = S.of(context);
    final kindLabel = s.text(outcomeKindLabel(o.kind));
    final confirmed = await showConfirmSheet(
      context,
      title: s.tr('取消$kindLabel', 'Cancel $kindLabel'),
      message: s.tr(
        '确定取消「${s.text(o.title)}」吗？之后仍可在全部记录中查看或恢复。',
        'Cancel "${s.text(o.title)}"? You can still view or restore it from All records.',
      ),
      confirmLabel: s.tr('取消$kindLabel', 'Cancel'),
      destructive: true,
    );
    if (!confirmed || !mounted) return;
    await _runAction(
      null,
      (live) => live.outcomes.performAction(
        store,
        o.id,
        'cancel',
        expectedRevision: o.serverRevision,
        reloadDetail: true,
      ),
      successNotice: s.tr('已取消$kindLabel', 'Cancelled'),
    );
  }

  Future<void> _confirmCancelGoal(AppController app, OutcomesStore store, OutcomeRecord o) async {
    final s = S.of(context);
    final confirmed = await showConfirmSheet(
      context,
      title: s.tr('结束目标', 'End goal'),
      message: s.tr(
        '确定结束「${s.text(o.title)}」吗？结束将停止所有进行中的工作项。',
        'End "${s.text(o.title)}"? All active work items will be stopped.',
      ),
      confirmLabel: s.tr('结束目标', 'End goal'),
      destructive: true,
    );
    if (!confirmed || !mounted) return;
    await _runAction(
      () => store.cancelRun(o.id),
      (live) => live.outcomes.performAction(
        store,
        o.id,
        'cancel',
        expectedRevision: o.serverRevision,
        reloadDetail: true,
      ),
      successNotice: s.tr('已结束目标', 'Goal ended'),
    );
  }

  Future<void> _scheduleWorkItem(AppController app, OutcomesStore store, OutcomeRecord o, WorkItemRecord wi) async {
    final s = S.of(context);
    final picked = await showCustomDateInputSheet(
      context,
      title: s.tr('调整排期：${s.text(wi.title)}', 'Schedule: ${s.text(wi.title)}'),
      initialDate: wi.scheduledAt ?? store.now.add(const Duration(hours: 1)),
      includeTime: true,
    );
    if (!mounted || picked == null) return;
    await _runAction(
      null,
      (live) => live.outcomes.scheduleWorkItem(store, o.id, wi.id, picked),
      successNotice: s.tr('已更新工作项排期', 'Work item schedule updated'),
    );
  }

  Future<void> _togglePlannerThread(AppController app, OutcomesStore store, OutcomeRecord o) async {
    setState(() => _showThread = !_showThread);
    if (_showThread && app.isLive) {
      final live = LiveBackendService.maybeOf(app);
      if (live != null && !_loadingThread) {
        setState(() => _loadingThread = true);
        try {
          await live.outcomes.loadOutcomeThread(store, o.id);
        } finally {
          if (mounted) setState(() => _loadingThread = false);
        }
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final o = store.outcomeById(widget.outcomeId);
        final live = LiveBackendService.maybeOf(app);
        if (o == null) {
          return ShellPage(
            title: s.tr('目标详情', 'Outcome'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.all(24),
                child: Text(
                  _loadingLive ? s.tr('正在加载目标详情…', 'Loading outcome…') : s.tr('未找到该目标', 'Outcome not found'),
                  style: theme.typography.body,
                ),
              ),
            ],
          );
        }

        if (app.isLive &&
            live != null &&
            !_loadingLive &&
            _loadedServerRevision != null &&
            o.serverRevision != _loadedServerRevision) {
          _loadedServerRevision = o.serverRevision;
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted && !_loadingLive) {
              unawaited(_refreshLive(app, live));
            }
          });
        }

        final isLiveRecord = app.isLive || store.hasLiveOutcomes;
        final canLiveWrite = app.isLive && live != null && !app.enterpriseFailClosed;

        final trailingButtons = <Widget>[
          if (canLiveWrite && !isFinishedOutcome(o))
            GlassIconCapsuleButton(
              key: const ValueKey<String>('outcome-detail-edit'),
              icon: BotSeatIcons.pencil,
              semanticLabel: s.tr('编辑', 'Edit'),
              onPressed: _busy ? null : () => unawaited(_editMetadata(app, store, o)),
            ),
          if (app.isLive && live != null)
            GlassIconCapsuleButton(
              key: const ValueKey<String>('outcome-detail-refresh'),
              icon: BotSeatIcons.refresh,
              semanticLabel: s.tr('刷新', 'Refresh'),
              onPressed: _loadingLive ? null : () => unawaited(_refreshLive(app, live)),
            ),
        ];

        // Non-goal records (todo, note, explore_idea) in live mode get dedicated direct actions.
        if (isLiveRecord && !isGoalOutcome(o)) {
          return _buildRecordDetail(context, app, store, o, trailingButtons, canLiveWrite);
        }

        return _buildGoalDetail(context, app, store, o, trailingButtons, isLiveRecord, canLiveWrite, theme, p);
      },
    );
  }

  Widget _buildRecordDetail(
    BuildContext context,
    AppController app,
    OutcomesStore store,
    OutcomeRecord o,
    List<Widget> trailingButtons,
    bool canLiveWrite,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final closed = isFinishedOutcome(o);
    final statusText = outcomeStatusLabel(o, recordView: true, now: store.now).resolve(s.locale);
    final statusTone = outcomeStatusTone(o, now: store.now);
    final dueText = o.due == null
        ? s.tr('未设置', 'Not set')
        : (formatOutcomeDateLabel(o.due, store.now, s, raw: o.dueAtRaw) ?? goalDateKey(o.due!));
    final bodyText = (o.description ?? o.summary ?? '').trim();

    return ShellPage(
      title: o.title.resolve(s.locale),
      trailing: trailingButtons,
      children: <Widget>[
        GroupedSection(
          header: s.text(outcomeKindLabel(o.kind)),
          children: <Widget>[
            GroupedRow(
              title: o.title.resolve(s.locale),
              subtitle: bodyText.isNotEmpty && bodyText != o.title.resolve(s.locale) ? bodyText : null,
              trailing: StatusPill(label: statusText, tone: statusTone),
            ),
            GroupedRow(
              key: const ValueKey<String>('outcome-due-row'),
              title: s.tr('截止日期', 'Due date'),
              value: dueText,
              icon: BotSeatIcons.calendar,
              showChevron: canLiveWrite && !closed,
              onTap: (canLiveWrite && !closed && !_busy)
                  ? () => unawaited(_editDueDate(app, store, o, postponeMode: o.kind == 'todo'))
                  : null,
            ),
            if (o.botId.isNotEmpty && app.botById(o.botId) != null)
              GroupedRow(
                title: s.tr('负责机器人', 'Bot'),
                value: s.text(app.botById(o.botId)!.name),
                icon: BotSeatIcons.person,
              ),
          ],
        ),
        if (_notice != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
            child: Text(_notice!, style: theme.typography.caption.copyWith(color: p.link)),
          ),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
            child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
          ),
        if (canLiveWrite)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 14, 16, 16),
            child: Wrap(
              spacing: 8,
              runSpacing: 8,
              children: <Widget>[
                if (o.kind == 'todo' && o.rawStatus == 'suggested') ...<Widget>[
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-todo-adopt-btn'),
                    label: s.tr('采纳待办', 'Adopt'),
                    onPressed: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.performAction(
                                store,
                                o.id,
                                'accept_todo',
                                expectedRevision: o.serverRevision,
                                reloadDetail: true,
                              ),
                              successNotice: s.tr('已采纳待办', 'Adopted to-do'),
                            )),
                  ),
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-todo-dismiss-btn'),
                    label: s.tr('忽略建议', 'Dismiss'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.performAction(
                                store,
                                o.id,
                                'dismiss',
                                expectedRevision: o.serverRevision,
                                reloadDetail: true,
                              ),
                              successNotice: s.tr('已忽略建议', 'Dismissed'),
                            )),
                  ),
                ],
                if (o.kind == 'todo' && (o.rawStatus == 'open' || o.rawStatus == 'waiting'))
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-todo-complete-btn'),
                    label: s.tr('标记完成', 'Mark done'),
                    onPressed: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.performAction(
                                store,
                                o.id,
                                'complete',
                                expectedRevision: o.serverRevision,
                                reloadDetail: true,
                              ),
                              successNotice: s.tr('已完成待办', 'Marked done'),
                            )),
                  ),
                if (o.kind == 'todo' && !closed)
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-todo-postpone-btn'),
                    label: s.tr('延期', 'Postpone'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_editDueDate(app, store, o, postponeMode: true)),
                  ),
                if (o.kind == 'todo' && (closed || o.rawStatus == 'waiting'))
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-todo-restore-btn'),
                    label: s.tr('恢复待办', 'Restore'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.performAction(
                                store,
                                o.id,
                                'restore',
                                expectedRevision: o.serverRevision,
                                reloadDetail: true,
                              ),
                              successNotice: s.tr('已恢复待办', 'Restored to-do'),
                            )),
                  ),
                if (o.kind == 'note' && o.triageStatus == 'failed' && !closed)
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-note-retry-btn'),
                    label: s.tr('重试整理', 'Retry triage'),
                    onPressed: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.requestPlan(
                                store,
                                o.id,
                                mode: 'triage',
                                expectedRevision: o.serverRevision,
                              ),
                              successNotice: s.tr('已重新提交整理', 'Triage queued'),
                            )),
                  ),
                if (o.kind == 'note')
                  PrimaryActionPill(
                    key: ValueKey<String>(closed ? 'detail-note-restore-btn' : 'detail-note-archive-btn'),
                    label: closed ? s.tr('恢复笔记', 'Restore') : s.tr('归档笔记', 'Archive'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.performAction(
                                store,
                                o.id,
                                closed ? 'restore' : 'archive',
                                expectedRevision: o.serverRevision,
                                reloadDetail: true,
                              ),
                              successNotice: closed ? s.tr('已恢复笔记', 'Note restored') : s.tr('已归档笔记', 'Note archived'),
                            )),
                  ),
                if (!closed && o.triageStatus != 'pending' && app.bots.isNotEmpty)
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-convert-goal-btn'),
                    label: s.tr('转为目标', 'Convert to goal'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_convertOutcome(app, store, o, targetKind: 'standard')),
                  ),
                if (!closed && (o.kind == 'note' || o.kind == 'explore_idea') && o.triageStatus != 'pending')
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-convert-todo-btn'),
                    label: s.tr('转为待办', 'Convert to to-do'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_convertOutcome(app, store, o, targetKind: 'todo')),
                  ),
                if (!closed && o.kind != 'note')
                  PrimaryActionPill(
                    key: const ValueKey<String>('detail-record-cancel-btn'),
                    label: s.tr('取消', 'Cancel'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_confirmCancelRecord(app, store, o)),
                  ),
              ],
            ),
          ),
      ],
    );
  }

  Widget _buildGoalDetail(
    BuildContext context,
    AppController app,
    OutcomesStore store,
    OutcomeRecord o,
    List<Widget> trailingButtons,
    bool isLiveRecord,
    bool canLiveWrite,
    BotSeatThemeData theme,
    BotSeatPalette p,
  ) {
    final s = S.of(context);
    final latest = o.revisions.last;
    final closed = isLiveRecord
        ? isFinishedOutcome(o)
        : (o.phase == OutcomePhase.accepted || o.phase == OutcomePhase.cancelled);
    final needsApproval = isLiveRecord
        ? outcomeNeedsApproval(o)
        : (o.phase == OutcomePhase.awaitingApproval || o.phase == OutcomePhase.planning);
    final approvalRev = isLiveRecord ? outcomeApprovalTarget(o) : latest.number;
    final isReviewStage = isLiveRecord
        ? (o.rawStatus == 'review_pending' || o.rawStatus == 'pending_acceptance')
        : o.phase == OutcomePhase.awaitingAcceptance;
    final isPlanningStage = isLiveRecord && !closed && !needsApproval && (o.rawStatus == 'draft' || o.rawStatus == 'planning');
    final isExecutionStage = !closed && !needsApproval && !isReviewStage && !isPlanningStage;
    final canSendPlannerMessage = canLiveWrite && !closed && o.kind == 'standard';

    // Compute acceptance blockers & unverified required criteria (matches desktop GoalDetail.tsx).
    final confirmedCriterionIds = <String>[];
    String? acceptanceBlocker;
    if (isLiveRecord && isReviewStage) {
      for (final c in o.criteria) {
        if (!c.required) continue;
        if (c.latestResult == 'FAIL') {
          acceptanceBlocker = s.tr('存在未通过的必选验收项，请先返工或重新核验', 'A required criterion failed');
        } else if (c.missingEvidence) {
          acceptanceBlocker = s.tr('部分必选验收项缺少确定性证据', 'Deterministic evidence is missing');
        } else if (c.latestResult == null || c.latestResult == 'UNVERIFIED') {
          confirmedCriterionIds.add(c.id);
        }
      }
    }

    final openDecisions = o.decisions.where((d) => d.status == DecisionStatus.open).toList(growable: false);
    final statusText = isLiveRecord
        ? outcomeStatusLabel(o, recordView: true, now: store.now).resolve(s.locale)
        : o.phase.label.resolve(s.locale);
    final statusTone = isLiveRecord ? outcomeStatusTone(o, now: store.now) : o.phase.tone;
    final subtitleParts = <String>[
      if (o.stepsTotal > 0) '${o.stepsDone}/${o.stepsTotal}',
      if (latest.summary.resolve(s.locale).trim().isNotEmpty) latest.summary.resolve(s.locale),
    ];
    final linkedNotes = app.isLive
        ? _linkedNotes
        : app.library
            .where((e) => e.kind == LibraryKind.note && !e.trashed && e.linkedOutcomes.any((l) => l.id == o.id))
            .toList(growable: false);
    final dueText = o.due == null
        ? s.tr('未设置', 'Not set')
        : (formatOutcomeDateLabel(o.due, store.now, s, raw: o.dueAtRaw) ?? goalDateKey(o.due!));

    return ShellPage(
      title: o.title.resolve(s.locale),
      trailing: trailingButtons,
      children: <Widget>[
        GroupedSection(
          header: s.tr('目标状态与合同 v${latest.number}', 'STATUS & CONTRACT v${latest.number}'),
          children: <Widget>[
            GroupedRow(
              title: o.title.resolve(s.locale),
              subtitle: subtitleParts.join(' · '),
              trailing: StatusPill(label: statusText, tone: statusTone),
            ),
            if (isLiveRecord)
              GroupedRow(
                key: const ValueKey<String>('outcome-due-row'),
                title: s.tr('截止日期', 'Due date'),
                value: dueText,
                icon: BotSeatIcons.calendar,
                showChevron: canLiveWrite && !closed,
                onTap: (canLiveWrite && !closed && !_busy)
                    ? () => unawaited(_editDueDate(app, store, o, postponeMode: false))
                    : null,
              ),
            for (final clause in latest.clauses) GroupedRow(title: '• ${clause.resolve(s.locale)}'),
          ],
        ),
        if (openDecisions.isNotEmpty)
          GroupedSection(
            key: const ValueKey<String>('outcome-decisions-section'),
            header: s.tr('待处理决策（${openDecisions.length}）', 'PENDING DECISIONS (${openDecisions.length})'),
            children: <Widget>[
              for (final dec in openDecisions)
                GroupedRow(
                  key: ValueKey<String>('outcome-decision-${dec.id}'),
                  icon: BotSeatIcons.warning,
                  title: dec.title.resolve(s.locale),
                  subtitle: dec.context.resolve(s.locale).isEmpty ? null : dec.context.resolve(s.locale),
                  trailing: InlinePill(
                    key: ValueKey<String>('outcome-decision-open-${dec.id}'),
                    label: s.tr('去决策', 'Decide'),
                    primary: true,
                    onTap: () => Navigator.of(context).push<void>(
                      SpatialDepthPageRoute<void>(builder: (_) => DecisionDetailScreen(decisionId: dec.id)),
                    ),
                  ),
                  onTap: () => Navigator.of(context).push<void>(
                    SpatialDepthPageRoute<void>(builder: (_) => DecisionDetailScreen(decisionId: dec.id)),
                  ),
                ),
            ],
          ),
        if (linkedNotes.isNotEmpty)
          GroupedSection(
            header: s.tr('关联笔记（${linkedNotes.length}）', 'LINKED NOTES (${linkedNotes.length})'),
            children: <Widget>[
              for (final note in linkedNotes)
                GroupedRow(
                  key: ValueKey<String>('outcome-linked-note-${note.id}'),
                  title: note.title.resolve(s.locale),
                  subtitle: note.preview?.resolve(s.locale),
                  icon: BotSeatIcons.doc,
                  trailing: const Icon(BotSeatIcons.chevronRight, size: 16),
                  onTap: () => Navigator.of(context).push<void>(
                    SpatialDepthPageRoute<void>(builder: (_) => NoteEditorScreen(entry: note)),
                  ),
                ),
            ],
          ),
        if (_notice != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
            child: Text(_notice!, style: theme.typography.caption.copyWith(color: p.link)),
          ),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
            child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
          ),
        if (needsApproval && isLiveRecord)
          GroupedSection(
            header: s.tr('方案审批与修改意见', 'CONTRACT APPROVAL'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 8),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    ShellTextField(
                      fieldKey: const ValueKey<String>('outcome-approval-comment'),
                      controller: _approvalCommentInput,
                      placeholder: s.tr('可选：填写批准备注，或输入修改意见发送给机器人', 'Optional approval note or feedback for the bot'),
                      maxLines: 2,
                    ),
                    if (o.revising || o.planningActive)
                      Padding(
                        padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 6, BotSeatMetrics.cardInset, 0),
                        child: Text(
                          s.tr('机器人正在修订方案，完成后即可批准', 'Bot is revising the plan — approval resumes once ready'),
                          style: theme.typography.caption.copyWith(color: p.muted),
                        ),
                      ),
                  ],
                ),
              ),
            ],
          ),
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
          child: Wrap(
            spacing: 8,
            runSpacing: 8,
            children: <Widget>[
              if (isPlanningStage && canLiveWrite && o.kind == 'standard' && !o.planningActive)
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-plan-btn'),
                  label: o.planningFailed ? s.tr('重新规划', 'Retry Plan') : s.tr('开始规划', 'Generate Plan'),
                  onPressed: _busy
                      ? null
                      : () => unawaited(_runAction(
                            null,
                            (live) => live.outcomes.requestPlan(
                              store,
                              o.id,
                              mode: 'contract_plan',
                              expectedRevision: o.serverRevision,
                            ),
                            successNotice: s.tr('已提交规划请求', 'Planning started'),
                          )),
                ),
              if (needsApproval) ...<Widget>[
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-approve-btn'),
                  label: s.tr('批准合同 v${approvalRev ?? latest.number}', 'Approve v${approvalRev ?? latest.number}'),
                  onPressed: (o.revising || _busy || (isLiveRecord && (!canLiveWrite || approvalRev == null)))
                      ? null
                      : () => unawaited(_runAction(
                            () => store.approveContract(o.id, latest.number),
                            (live) => live.outcomes.approveContract(
                              store,
                              o.id,
                              approvalRev!,
                              expectedRevision: o.serverRevision,
                              confirmationText: _approvalCommentInput.text,
                            ),
                            successNotice: s.tr('已批准合同', 'Contract approved'),
                          ).then((ok) {
                            if (ok && mounted) _approvalCommentInput.clear();
                          })),
                ),
                if (canSendPlannerMessage)
                  PrimaryActionPill(
                    key: const ValueKey<String>('outcome-request-changes-btn'),
                    label: s.tr('发给机器人修改', 'Send feedback'),
                    secondary: true,
                    onPressed: (_busy || _approvalCommentInput.text.trim().isEmpty)
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.sendThreadMessage(
                                store,
                                o.id,
                                text: _approvalCommentInput.text,
                              ),
                              successNotice: s.tr('已发送修改意见给机器人', 'Feedback sent to planner'),
                            ).then((ok) {
                              if (ok && mounted) _approvalCommentInput.clear();
                            })),
                  ),
              ],
              if ((!isLiveRecord && o.phase == OutcomePhase.approved) || (isLiveRecord && o.rawStatus == 'approved'))
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-start-btn'),
                  label: s.tr('启动运行', 'Start Run'),
                  onPressed: (_busy || (isLiveRecord && !canLiveWrite))
                      ? null
                      : () => unawaited(_runAction(
                            () => store.startRun(o.id),
                            (live) => live.outcomes.startRun(store, o.id, expectedRevision: o.serverRevision),
                            successNotice: s.tr('已启动运行', 'Run started'),
                          )),
                ),
              if (isLiveRecord && canLiveWrite && o.rawStatus == 'failed')
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-recover-btn'),
                  label: s.tr('恢复异常', 'Recover'),
                  onPressed: _busy
                      ? null
                      : () => unawaited(_runAction(
                            null,
                            (live) => live.outcomes.reconcileOutcome(store, o.id),
                            successNotice: s.tr('已触发异常恢复', 'Recovery triggered'),
                          )),
                ),
              if (isLiveRecord && canLiveWrite && o.rawStatus == 'paused')
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-resume-btn'),
                  label: s.tr('恢复执行', 'Resume'),
                  onPressed: _busy
                      ? null
                      : () => unawaited(_runAction(
                            null,
                            (live) => live.outcomes.performAction(
                              store,
                              o.id,
                              'resume',
                              expectedRevision: o.serverRevision,
                              reloadDetail: true,
                            ),
                            successNotice: s.tr('已恢复执行', 'Resumed'),
                          )),
                ),
              if (isLiveRecord &&
                  canLiveWrite &&
                  !closed &&
                  (o.kind == 'standard' || o.kind == 'scheduled_once') &&
                  o.rawStatus != 'paused' &&
                  isExecutionStage)
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-pause-btn'),
                  label: s.tr('暂停目标', 'Pause'),
                  secondary: true,
                  onPressed: _busy
                      ? null
                      : () => unawaited(_runAction(
                            null,
                            (live) => live.outcomes.performAction(
                              store,
                              o.id,
                              'pause',
                              expectedRevision: o.serverRevision,
                              reloadDetail: true,
                            ),
                            successNotice: s.tr('已暂停目标', 'Paused'),
                          )),
                ),
              if (isLiveRecord && canLiveWrite && !closed && o.kind == 'tracked')
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-close-tracked-btn'),
                  label: s.tr('完成跟踪', 'Complete tracked'),
                  onPressed: _busy
                      ? null
                      : () => unawaited(_runAction(
                            null,
                            (live) => live.outcomes.performAction(
                              store,
                              o.id,
                              'close_tracked',
                              expectedRevision: o.serverRevision,
                              reloadDetail: true,
                            ),
                            successNotice: s.tr('已结束跟踪目标', 'Tracked goal completed'),
                          )),
                ),
              if (isLiveRecord && canLiveWrite && !closed && o.kind == 'scheduled_once')
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-complete-scheduled-btn'),
                  label: s.tr('标记完成', 'Complete'),
                  onPressed: _busy
                      ? null
                      : () => unawaited(_runAction(
                            null,
                            (live) => live.outcomes.performAction(
                              store,
                              o.id,
                              'complete',
                              expectedRevision: o.serverRevision,
                              reloadDetail: true,
                            ),
                            successNotice: s.tr('已完成定时目标', 'Scheduled goal completed'),
                          )),
                ),
              if (isReviewStage)
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-accept-btn'),
                  label: s.tr('验收通过', 'Accept Deliverable'),
                  onPressed: (_busy || (isLiveRecord && !canLiveWrite) || acceptanceBlocker != null || o.planningActive)
                      ? null
                      : () => unawaited(_runAction(
                            () => store.acceptOutcome(o.id),
                            (live) => live.outcomes.acceptOutcome(
                              store,
                              o.id,
                              expectedRevision: o.serverRevision,
                              confirmedCriterionIds: confirmedCriterionIds,
                            ),
                            successNotice: s.tr('验收已通过', 'Accepted'),
                          )),
                ),
              if (!isLiveRecord && (o.phase == OutcomePhase.running || o.phase == OutcomePhase.waiting))
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-cancel-btn'),
                  label: s.tr('取消运行', 'Cancel Run'),
                  secondary: true,
                  onPressed: _busy
                      ? null
                      : () => unawaited(_runAction(
                            () => store.cancelRun(o.id),
                            (live) => live.outcomes.cancelRun(store, o.id),
                          )),
                ),
              if (isLiveRecord && canLiveWrite && !closed)
                PrimaryActionPill(
                  key: const ValueKey<String>('outcome-cancel-btn'),
                  label: s.tr('结束目标', 'End Goal'),
                  secondary: true,
                  onPressed: _busy ? null : () => unawaited(_confirmCancelGoal(app, store, o)),
                ),
            ],
          ),
        ),
        if (acceptanceBlocker != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 6, 18, 0),
            child: Text(acceptanceBlocker, style: theme.typography.caption.copyWith(color: p.danger)),
          ),
        if (_loadingLive)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 6, 18, 0),
            child: Text(s.tr('正在同步工作项与合同…', 'Syncing work items & contract…'), style: theme.typography.caption),
          ),
        if (isLiveRecord && o.criteria.isNotEmpty)
          GroupedSection(
            key: const ValueKey<String>('outcome-criteria-section'),
            header: s.tr('验收标准（${o.criteria.length}）', 'ACCEPTANCE CRITERIA (${o.criteria.length})'),
            children: <Widget>[
              for (final c in o.criteria)
                Padding(
                  key: ValueKey<String>('criterion-row-${c.id}'),
                  padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Expanded(child: Text(c.statement, style: theme.typography.body)),
                          if (c.latestResult != null) ...<Widget>[
                            const SizedBox(width: 8),
                            StatusPill(
                              label: c.latestResult!,
                              tone: c.latestResult == 'PASS'
                                  ? StatusTone.success
                                  : (c.latestResult == 'FAIL' ? StatusTone.overdue : StatusTone.neutral),
                            ),
                          ],
                        ],
                      ),
                      if (c.required || c.missingEvidence) ...<Widget>[
                        const SizedBox(height: 4),
                        Text(
                          <String>[
                            if (c.required) s.tr('必选', 'Required'),
                            if (c.missingEvidence) s.tr('缺少确定性证据', 'Evidence required'),
                          ].join(' · '),
                          style: theme.typography.caption.copyWith(color: c.missingEvidence ? p.danger : p.muted),
                        ),
                      ],
                      if (canLiveWrite && o.rawStatus == 'review_pending') ...<Widget>[
                        const SizedBox(height: 8),
                        Wrap(
                          spacing: 8,
                          children: <Widget>[
                            InlinePill(
                              key: ValueKey<String>('criterion-pass-${c.id}'),
                              label: s.tr('通过', 'Pass'),
                              primary: c.latestResult == 'PASS',
                              outlined: c.latestResult != 'PASS',
                              onTap: (_busy || c.missingEvidence)
                                  ? null
                                  : () => unawaited(_runAction(
                                        null,
                                        (live) => live.outcomes.submitCriterionReviews(
                                          store,
                                          o.id,
                                          expectedRevision: o.serverRevision,
                                          results: <Map<String, Object?>>[
                                            <String, Object?>{
                                              'criterionId': c.id,
                                              'result': 'PASS',
                                              if (c.evidenceIds.isNotEmpty) 'evidenceIds': c.evidenceIds,
                                              'userConfirmed': true,
                                            },
                                          ],
                                        ),
                                        successNotice: s.tr('已标记为通过', 'Marked PASS'),
                                      )),
                            ),
                            InlinePill(
                              key: ValueKey<String>('criterion-fail-${c.id}'),
                              label: s.tr('不通过', 'Fail'),
                              danger: true,
                              outlined: true,
                              onTap: _busy
                                  ? null
                                  : () => unawaited(_runAction(
                                        null,
                                        (live) => live.outcomes.submitCriterionReviews(
                                          store,
                                          o.id,
                                          expectedRevision: o.serverRevision,
                                          results: <Map<String, Object?>>[
                                            <String, Object?>{
                                              'criterionId': c.id,
                                              'result': 'FAIL',
                                              'userConfirmed': true,
                                            },
                                          ],
                                        ),
                                        successNotice: s.tr('已标记为不通过', 'Marked FAIL'),
                                      )),
                            ),
                          ],
                        ),
                      ],
                    ],
                  ),
                ),
              if (canLiveWrite && o.rawStatus == 'review_pending' && o.prereviewTurnId != null && o.prereviewTurnId!.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.fromLTRB(14, 8, 14, 12),
                  child: PrimaryActionPill(
                    key: const ValueKey<String>('outcome-adopt-prereview-btn'),
                    label: s.tr('采纳预审结果', 'Adopt prereview'),
                    secondary: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.adoptPrereview(store, o.id),
                              successNotice: s.tr('已采纳 AI 预审结果', 'Adopted prereview'),
                            )),
                  ),
                ),
            ],
          ),
        if (o.workItems.isNotEmpty)
          GroupedSection(
            key: const ValueKey<String>('outcome-work-items-section'),
            header: s.tr('工作项（${o.workItems.length}）', 'WORK ITEMS (${o.workItems.length})'),
            children: <Widget>[
              for (final wi in o.workItems) _buildWorkItemTile(context, app, store, o, wi, canLiveWrite, closed),
            ],
          ),
        if (o.outputs.isNotEmpty)
          GroupedSection(
            key: const ValueKey<String>('outcome-outputs-section'),
            header: s.tr('交付物（${o.outputs.length}）', 'DELIVERABLES (${o.outputs.length})'),
            children: <Widget>[
              for (final out in o.outputs)
                Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    GroupedRow(
                      key: ValueKey<String>('output-${out.id}'),
                      icon: BotSeatIcons.doc,
                      title: out.title,
                      trailing: Icon(
                        _expandedOutputs.contains(out.id) ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                        size: 16,
                        color: p.muted,
                      ),
                      onTap: () => setState(() {
                        if (!_expandedOutputs.remove(out.id)) {
                          _expandedOutputs.add(out.id);
                        }
                      }),
                    ),
                    if (_expandedOutputs.contains(out.id) && out.content != null && out.content!.trim().isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.fromLTRB(16, 0, 16, 12),
                        child: Text(out.content!.trim(), style: theme.typography.secondary),
                      ),
                  ],
                ),
            ],
          ),
        if (o.evidence.isNotEmpty)
          GroupedSection(
            header: s.tr('可信度证据评审（5 级）', 'EVIDENCE REVIEW (5 LEVELS)'),
            children: <Widget>[
              for (final ev in o.evidence)
                GroupedRow(
                  title: ev.title.resolve(s.locale),
                  subtitle: '${'★' * ev.level.stars} · ${ev.note.resolve(s.locale)}',
                  trailing: ev.adopted
                      ? StatusPill(label: s.tr('已采纳', 'Adopted'), tone: StatusTone.success)
                      : (!isLiveRecord
                          ? ChipPill(
                              label: s.tr('采纳', 'Adopt'),
                              selected: false,
                              onTap: _busy
                                  ? null
                                  : () => unawaited(_runAction(
                                        () => store.adoptEvidence(o.id, ev.id),
                                        null,
                                      )),
                            )
                          : StatusPill(label: s.text(ev.level.label), tone: ev.level.tone)),
                ),
            ],
          ),
        if (isReviewStage)
          GroupedSection(
            header: s.tr('退回返工', 'REQUEST REWORK'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 10),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    ShellTextField(
                      fieldKey: const ValueKey<String>('outcome-rework-input'),
                      controller: _reworkInput,
                      placeholder: s.tr('填写具体返工要求（提交失败时保留输入）', 'Describe rework needed'),
                      maxLines: 3,
                    ),
                    const SizedBox(height: 10),
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('outcome-rework-btn'),
                        label: s.tr('退回返工', 'Send for Rework'),
                        secondary: true,
                        onPressed: (_busy || (isLiveRecord && !canLiveWrite))
                            ? null
                            : () {
                                if (_reworkInput.text.trim().isEmpty) {
                                  setState(() => _error = s.tr('请填写返工原因', 'Please describe what to rework'));
                                  return;
                                }
                                final targetCriteria = o.criteria
                                    .where((c) =>
                                        c.latestResult == null ||
                                        c.latestResult == 'FAIL' ||
                                        c.latestResult == 'UNVERIFIED')
                                    .map((c) => c.id)
                                    .where((id) => id.isNotEmpty)
                                    .toList();
                                unawaited(_runAction(
                                  () => store.requestRework(o.id, _reworkInput.text),
                                  (live) => live.outcomes.requestRework(
                                    store,
                                    o.id,
                                    expectedRevision: o.serverRevision,
                                    comment: _reworkInput.text,
                                    criterionIds: targetCriteria,
                                  ),
                                  successNotice: s.tr('已退回返工', 'Sent for rework'),
                                ).then((ok) {
                                  if (ok && mounted) _reworkInput.clear();
                                }));
                              },
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        if (canSendPlannerMessage && !needsApproval && !isReviewStage)
          GroupedSection(
            header: s.tr('向规划师补充要求', 'MESSAGE PLANNER'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 10),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    ShellTextField(
                      fieldKey: const ValueKey<String>('outcome-thread-input'),
                      controller: _plannerMessageInput,
                      placeholder: s.tr('补充背景、调整要求或反馈…', 'Add context or request adjustments…'),
                      maxLines: 2,
                    ),
                    const SizedBox(height: 10),
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('outcome-thread-send-btn'),
                        label: s.tr('发送给机器人', 'Send to planner'),
                        secondary: true,
                        onPressed: (_busy || _plannerMessageInput.text.trim().isEmpty)
                            ? null
                            : () => unawaited(_runAction(
                                  null,
                                  (live) => live.outcomes.sendThreadMessage(
                                    store,
                                    o.id,
                                    text: _plannerMessageInput.text,
                                  ),
                                  successNotice: s.tr('已发送给规划师', 'Sent to planner'),
                                ).then((ok) {
                                  if (ok && mounted) _plannerMessageInput.clear();
                                })),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        if (isLiveRecord && o.kind == 'standard')
          GroupedSection(
            header: s.tr('规划记录', 'PLANNER HISTORY'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('outcome-load-thread-btn'),
                icon: BotSeatIcons.message,
                title: _showThread ? s.tr('收起规划对话', 'Hide planner history') : s.tr('查看规划对话', 'View planner history'),
                value: _loadingThread ? s.tr('加载中…', 'Loading…') : null,
                trailing: Icon(_showThread ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight, size: 16, color: p.muted),
                onTap: () => unawaited(_togglePlannerThread(app, store, o)),
              ),
              if (_showThread)
                if (o.plannerTurns.isEmpty && !_loadingThread)
                  GroupedRow(title: s.tr('暂无规划对话记录', 'No planner turns yet'))
                else
                  for (final turn in o.plannerTurns)
                    GroupedRow(
                      title: '#${turn.sequence} · ${turn.prompt?.trim().isNotEmpty == true ? turn.prompt!.trim() : turn.purpose}',
                      subtitle: turn.summary?.trim().isNotEmpty == true ? turn.summary!.trim() : turn.status,
                    ),
            ],
          ),
        GroupedSection(
          header: s.tr('执行日志 Transcript（${o.transcript.length}）', 'EXECUTION TRANSCRIPT (${o.transcript.length})'),
          children: <Widget>[
            for (final entry in o.transcript.take(_transcriptLimit))
              GroupedRow(
                title: entry.text.resolve(s.locale),
                value: '${entry.at.hour.toString().padLeft(2, '0')}:${entry.at.minute.toString().padLeft(2, '0')}',
              ),
            if (o.transcript.length > _transcriptLimit)
              GroupedRow(
                title: s.tr('加载更多日志…', 'Load more transcript…'),
                onTap: () => setState(() => _transcriptLimit += 10),
              ),
          ],
        ),
      ],
    );
  }

  Widget _buildWorkItemTile(
    BuildContext context,
    AppController app,
    OutcomesStore store,
    OutcomeRecord o,
    WorkItemRecord wi,
    bool canLiveWrite,
    bool closed,
  ) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final statusLabel = workItemStatusLabel(wi.displayState ?? wi.status).resolve(s.locale);
    final bot = (wi.botId != null && wi.botId!.isNotEmpty) ? app.botById(wi.botId!) : null;
    final actor = wi.isHuman
        ? s.tr('人工步骤', 'Human')
        : (bot != null ? s.text(bot.name) : s.tr('机器人执行', 'Bot'));
    final meta = <String>[
      actor,
      statusLabel,
      if (wi.scheduledAt != null)
        '${s.tr("计划", "Scheduled")} ${formatOutcomeDateLabel(wi.scheduledAt, store.now, s, raw: wi.scheduledAt!.toIso8601String())}',
      if (wi.summary.resolve(s.locale).trim().isNotEmpty) wi.summary.resolve(s.locale).trim(),
    ].join(' · ');

    final isPlanPreview = wi.id.startsWith('plan:');
    final canStopBot = canLiveWrite && !closed && !isPlanPreview && !wi.isHuman && wi.status == 'running';
    final canScheduleBot = canLiveWrite && !closed && !isPlanPreview && !wi.isHuman && wi.status == 'queued';
    final hasPendingReceipt = canLiveWrite && !isPlanPreview && wi.isHuman && wi.pendingReceiptId != null && wi.pendingReceiptId!.isNotEmpty;

    return Padding(
      key: ValueKey<String>('work-item-${wi.id}'),
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: isPlanPreview
                ? null
                : () {
                    if (wi.isHuman) {
                      Navigator.of(context).push<void>(
                        SpatialDepthPageRoute<void>(builder: (_) => HumanActionScreen(humanActionId: wi.id)),
                      );
                    } else {
                      final live = LiveBackendService.maybeOf(app);
                      if (app.isLive && live != null) {
                        unawaited(live.outcomes.loadWorkItemTranscript(store, o.id, wi.id));
                      }
                    }
                  },
            child: Row(
              children: <Widget>[
                Icon(wi.isHuman ? BotSeatIcons.person : BotSeatIcons.bolt, size: 18, color: p.muted),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(wi.title.resolve(s.locale), style: theme.typography.rowTitle.copyWith(fontSize: 14)),
                      const SizedBox(height: 2),
                      Text(meta, style: theme.typography.caption),
                      if (wi.prerequisites.isNotEmpty)
                        Text(
                          '${s.tr("前置步骤", "Prerequisites")}: ${wi.prerequisites.join("、")}',
                          style: theme.typography.caption.copyWith(color: p.faint),
                        ),
                    ],
                  ),
                ),
                if (!isPlanPreview) Icon(BotSeatIcons.chevronRight, size: 15, color: p.faint),
              ],
            ),
          ),
          if (wi.receipt != null && wi.receipt!.trim().isNotEmpty) ...<Widget>[
            const SizedBox(height: 6),
            Text(
              '${s.tr("提交回执：", "Receipt: ")}${wi.receipt!.trim()}',
              style: theme.typography.caption.copyWith(color: p.text),
            ),
          ],
          if (canStopBot || canScheduleBot || hasPendingReceipt) ...<Widget>[
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: <Widget>[
                if (canStopBot)
                  InlinePill(
                    key: ValueKey<String>('work-item-stop-${wi.id}'),
                    label: s.tr('停止任务', 'Stop'),
                    danger: true,
                    outlined: true,
                    onTap: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.stopWorkItem(store, o.id, wi.id),
                              successNotice: s.tr('已停止工作项', 'Work item stopped'),
                            )),
                  ),
                if (canScheduleBot)
                  InlinePill(
                    key: ValueKey<String>('work-item-schedule-${wi.id}'),
                    label: s.tr('调整排期', 'Schedule'),
                    icon: BotSeatIcons.clock,
                    outlined: true,
                    onTap: _busy ? null : () => unawaited(_scheduleWorkItem(app, store, o, wi)),
                  ),
                if (hasPendingReceipt) ...<Widget>[
                  InlinePill(
                    key: ValueKey<String>('receipt-accept-${wi.id}'),
                    label: s.tr('通过回执', 'Accept receipt'),
                    primary: true,
                    onTap: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.decideHumanReceipt(
                                store,
                                outcomeId: o.id,
                                workItemId: wi.id,
                                receiptId: wi.pendingReceiptId!,
                                decision: 'accept',
                              ),
                              successNotice: s.tr('已通过人工回执', 'Receipt accepted'),
                            )),
                  ),
                  InlinePill(
                    key: ValueKey<String>('receipt-reject-${wi.id}'),
                    label: s.tr('驳回回执', 'Reject receipt'),
                    danger: true,
                    outlined: true,
                    onTap: _busy
                        ? null
                        : () => unawaited(_runAction(
                              null,
                              (live) => live.outcomes.decideHumanReceipt(
                                store,
                                outcomeId: o.id,
                                workItemId: wi.id,
                                receiptId: wi.pendingReceiptId!,
                                decision: 'reject',
                              ),
                              successNotice: s.tr('已驳回人工回执', 'Receipt rejected'),
                            )),
                  ),
                ],
              ],
            ),
          ],
        ],
      ),
    );
  }
}

/// `DecisionDetailScreen` — resolve or withdraw a pending decision with rationale.
class DecisionDetailScreen extends StatefulWidget {
  const DecisionDetailScreen({super.key, required this.decisionId});

  final String decisionId;

  @override
  State<DecisionDetailScreen> createState() => _DecisionDetailScreenState();
}

class _DecisionDetailScreenState extends State<DecisionDetailScreen> {
  String? _selectedOption;
  final TextEditingController _rationale = TextEditingController();
  String? _error;
  bool _busy = false;
  bool _loadingLive = false;
  bool _liveFetched = false;

  @override
  void initState() {
    super.initState();
    _rationale.addListener(_onRationaleChanged);
  }

  void _onRationaleChanged() {
    if (mounted) setState(() {});
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_liveFetched) {
      _liveFetched = true;
      final app = AppScope.of(context);
      final live = LiveBackendService.maybeOf(app);
      if (app.isLive && live != null) {
        setState(() => _loadingLive = true);
        unawaited(live.outcomes.presentDecision(OutcomesStore.of(app), widget.decisionId).whenComplete(() {
          if (mounted) setState(() => _loadingLive = false);
        }));
      }
    }
  }

  @override
  void dispose() {
    _rationale.removeListener(_onRationaleChanged);
    _rationale.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final store = OutcomesStore.of(AppScope.of(context));
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);

    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final app = AppScope.of(context);
        final d = store.decisionById(widget.decisionId);
        if (d == null) {
          return ShellPage(
            title: s.tr('决策详情', 'Decision'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.all(24),
                child: Text(
                  _loadingLive ? s.tr('正在加载决策详情…', 'Loading decision…') : s.tr('未找到该决策', 'Decision not found'),
                  style: theme.typography.body,
                ),
              ),
            ],
          );
        }
        final failClosed = app.isLive && app.enterpriseFailClosed;
        final chosen = _selectedOption ?? d.chosenOptionId ?? (d.options.isEmpty ? null : d.options.first.id);
        return ShellPage(
          title: s.tr('决策裁决', 'Decision'),
          children: <Widget>[
            GroupedSection(
              header: d.title.resolve(s.locale),
              footer: d.context.resolve(s.locale),
              children: <Widget>[
                for (final opt in d.options)
                  GroupedRow(
                    title: opt.label.resolve(s.locale),
                    subtitle: opt.hint?.resolve(s.locale),
                    trailing: chosen == opt.id ? Icon(BotSeatIcons.check, size: 18, color: theme.palette.link) : null,
                    onTap: d.status == DecisionStatus.open ? () => setState(() => _selectedOption = opt.id) : null,
                  ),
              ],
            ),
            GroupedSection(
              header: s.tr('裁决说明', 'RATIONALE'),
              children: <Widget>[
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 8),
                  child: ShellTextField(
                    controller: _rationale,
                    placeholder: s.tr('可选：补充决策依据或约束条件', 'Optional rationale'),
                    maxLines: 3,
                  ),
                ),
              ],
            ),
            if (_error != null)
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
                child: Text(_error!, style: theme.typography.caption.copyWith(color: theme.palette.danger)),
              ),
            if (d.status == DecisionStatus.open)
              Padding(
                padding: const EdgeInsets.all(16),
                child: Row(
                  children: <Widget>[
                    Expanded(
                      child: PrimaryActionPill(
                        label: s.tr('撤回', 'Withdraw'),
                        secondary: true,
                        onPressed: (_busy || failClosed)
                            ? null
                            : () async {
                                final live = LiveBackendService.maybeOf(app);
                                if (app.isLive && live != null) {
                                  setState(() {
                                    _busy = true;
                                    _error = null;
                                  });
                                  try {
                                    await live.outcomes.withdrawDecision(store, d, reason: _rationale.text);
                                  } catch (e) {
                                    if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
                                  } finally {
                                    if (mounted) setState(() => _busy = false);
                                  }
                                  return;
                                }
                                try {
                                  store.withdrawDecision(d.id, _rationale.text);
                                } on OutcomeActionException catch (e) {
                                  setState(() => _error = e.message.resolve(s.locale));
                                }
                              },
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('decision-resolve-btn'),
                        label: s.tr('确认裁决', 'Resolve'),
                        onPressed: (chosen == null && _rationale.text.trim().isEmpty) || _busy || failClosed
                            ? null
                            : () async {
                                final live = LiveBackendService.maybeOf(app);
                                if (app.isLive && live != null) {
                                  setState(() {
                                    _busy = true;
                                    _error = null;
                                  });
                                  try {
                                    await live.outcomes.resolveDecision(
                                      store,
                                      d,
                                      optionId: chosen,
                                      customText: _rationale.text,
                                    );
                                  } catch (e) {
                                    if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
                                  } finally {
                                    if (mounted) setState(() => _busy = false);
                                  }
                                  return;
                                }
                                try {
                                  store.resolveDecision(d.id, chosen ?? '', _rationale.text);
                                } on OutcomeActionException catch (e) {
                                  setState(() => _error = e.message.resolve(s.locale));
                                }
                              },
                      ),
                    ),
                  ],
                ),
              ),
          ],
        );
      },
    );
  }
}

/// `HumanActionScreen` — start, pause, submit receipt, review pending receipt,
/// and search knowledge docs.
class HumanActionScreen extends StatefulWidget {
  const HumanActionScreen({super.key, required this.humanActionId});

  final String humanActionId;

  @override
  State<HumanActionScreen> createState() => _HumanActionScreenState();
}

class _HumanActionScreenState extends State<HumanActionScreen> {
  final TextEditingController _receipt = TextEditingController();
  final TextEditingController _knowledgeQuery = TextEditingController();
  String? _error;
  bool _busy = false;
  bool _loadingLive = false;
  bool _liveFetched = false;
  Timer? _knowledgeDebounce;
  List<KnowledgeDoc>? _liveDocs;

  @override
  void initState() {
    super.initState();
    _knowledgeQuery.addListener(_onKnowledgeQueryChanged);
  }

  void _onKnowledgeQueryChanged() {
    if (!mounted) return;
    setState(() {});
    _knowledgeDebounce?.cancel();
    final app = AppScope.read(context);
    final live = LiveBackendService.maybeOf(app);
    if (!app.isLive || live == null) return;
    final q = _knowledgeQuery.text.trim();
    if (q.isEmpty) {
      setState(() => _liveDocs = const <KnowledgeDoc>[]);
      return;
    }
    _knowledgeDebounce = Timer(const Duration(milliseconds: 250), () {
      if (!mounted) return;
      final h = OutcomesStore.of(app).humanActionById(widget.humanActionId);
      final oid = h?.outcomeId;
      if (oid == null || oid.isEmpty) return;
      unawaited(live.outcomes.searchOutcomeKnowledge(oid, q).then((hits) {
        if (mounted && _knowledgeQuery.text.trim() == q) {
          setState(() => _liveDocs = hits);
        }
      }));
    });
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_liveFetched) {
      _liveFetched = true;
      final app = AppScope.of(context);
      final live = LiveBackendService.maybeOf(app);
      if (app.isLive && live != null) {
        setState(() => _loadingLive = true);
        unawaited(live.outcomes.loadWorkItemDetail(OutcomesStore.of(app), widget.humanActionId).whenComplete(() {
          if (mounted) setState(() => _loadingLive = false);
        }));
      }
    }
  }

  @override
  void dispose() {
    _knowledgeDebounce?.cancel();
    _knowledgeQuery.removeListener(_onKnowledgeQueryChanged);
    _receipt.dispose();
    _knowledgeQuery.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);

    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final h = store.humanActionById(widget.humanActionId);
        if (h == null) {
          return ShellPage(
            title: s.tr('人工步骤', 'Human Action'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.all(24),
                child: Text(
                  _loadingLive ? s.tr('正在加载人工步骤…', 'Loading action…') : s.tr('未找到该人工步骤', 'Action not found'),
                  style: theme.typography.body,
                ),
              ),
            ],
          );
        }
        final live = LiveBackendService.maybeOf(app);
        final failClosed = app.isLive && app.enterpriseFailClosed;
        final docs = app.isLive ? (_liveDocs ?? h.knowledge) : store.searchKnowledge(h.id, _knowledgeQuery.text);
        final rawSt = (h.rawStatus ?? '').toLowerCase();
        final isTerminal = const <String>{'accepted', 'completed', 'cancelled', 'done'}.contains(rawSt);
        final isPendingReview = rawSt == 'submitted' || rawSt == 'review_pending';
        final isRejected = rawSt == 'rejected';
        final hasPendingReceipt = app.isLive && live != null && h.pendingReceiptId != null && h.pendingReceiptId!.isNotEmpty;
        final canStartOrPause = !isTerminal && !isPendingReview && !hasPendingReceipt;
        final canSubmitReceipt = !isTerminal && !isPendingReview && !hasPendingReceipt && !isRejected;
        return ShellPage(
          title: h.title.resolve(s.locale),
          children: <Widget>[
            GroupedSection(
              header: s.tr('任务说明', 'INSTRUCTIONS'),
              children: <Widget>[
                GroupedRow(
                  title: h.instructions.resolve(s.locale),
                  trailing: StatusPill(label: h.status.label.resolve(s.locale), tone: StatusTone.pendingDecision),
                ),
                if (h.receipt != null && h.receipt!.trim().isNotEmpty)
                  GroupedRow(
                    title: s.tr('最新回执', 'Latest receipt'),
                    subtitle: h.receipt!.trim(),
                  ),
              ],
            ),
            if (hasPendingReceipt)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
                child: Row(
                  children: <Widget>[
                    Expanded(
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('human-receipt-accept-btn'),
                        label: s.tr('通过回执', 'Accept receipt'),
                        onPressed: (_busy || failClosed)
                            ? null
                            : () async {
                                setState(() {
                                  _busy = true;
                                  _error = null;
                                });
                                try {
                                  await live.outcomes.decideHumanReceipt(
                                    store,
                                    outcomeId: h.outcomeId,
                                    workItemId: h.id,
                                    receiptId: h.pendingReceiptId!,
                                    decision: 'accept',
                                  );
                                } catch (e) {
                                  if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
                                } finally {
                                  if (mounted) setState(() => _busy = false);
                                }
                              },
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('human-receipt-reject-btn'),
                        label: s.tr('驳回回执', 'Reject receipt'),
                        secondary: true,
                        onPressed: (_busy || failClosed)
                            ? null
                            : () async {
                                setState(() {
                                  _busy = true;
                                  _error = null;
                                });
                                try {
                                  await live.outcomes.decideHumanReceipt(
                                    store,
                                    outcomeId: h.outcomeId,
                                    workItemId: h.id,
                                    receiptId: h.pendingReceiptId!,
                                    decision: 'reject',
                                  );
                                } catch (e) {
                                  if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
                                } finally {
                                  if (mounted) setState(() => _busy = false);
                                }
                              },
                      ),
                    ),
                  ],
                ),
              ),
            if (canStartOrPause)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
                child: Row(
                  children: <Widget>[
                    Expanded(
                      child: PrimaryActionPill(
                        label: h.status == HumanActionStatus.inProgress
                            ? s.tr('暂停', 'Pause')
                            : (isRejected ? s.tr('重新开始处理', 'Restart') : s.tr('开始处理', 'Start')),
                        secondary: !isRejected,
                        onPressed: (_busy || failClosed)
                            ? null
                            : () async {
                                if (app.isLive && live != null) {
                                  setState(() {
                                    _busy = true;
                                    _error = null;
                                  });
                                  try {
                                    if (h.status == HumanActionStatus.inProgress) {
                                      await live.outcomes.pauseHumanAction(store, h);
                                    } else {
                                      await live.outcomes.startHumanAction(store, h);
                                    }
                                  } catch (e) {
                                    if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
                                  } finally {
                                    if (mounted) setState(() => _busy = false);
                                  }
                                  return;
                                }
                                store.setHumanActionStatus(
                                  h.id,
                                  h.status == HumanActionStatus.inProgress ? HumanActionStatus.paused : HumanActionStatus.inProgress,
                                );
                              },
                      ),
                    ),
                  ],
                ),
              ),
            if (canSubmitReceipt)
              GroupedSection(
                header: s.tr('提交回执', 'SUBMIT RECEIPT'),
                children: <Widget>[
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 10),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: <Widget>[
                        ShellTextField(
                          controller: _receipt,
                          placeholder: s.tr('输入处理结果或回执编号', 'Enter completion receipt'),
                          maxLines: 3,
                        ),
                        Padding(
                          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: <Widget>[
                              if (_error != null) ...<Widget>[
                                const SizedBox(height: 6),
                                Text(_error!, style: theme.typography.caption.copyWith(color: theme.palette.danger)),
                              ],
                              const SizedBox(height: 10),
                              PrimaryActionPill(
                                label: s.tr('提交回执', 'Submit Receipt'),
                                onPressed: (_busy || failClosed)
                                    ? null
                                    : () async {
                                        if (app.isLive && live != null) {
                                          if (_receipt.text.trim().isEmpty) {
                                            setState(() => _error = s.tr('请填写回执内容', 'Please write a receipt'));
                                            return;
                                          }
                                          setState(() {
                                            _busy = true;
                                            _error = null;
                                          });
                                          try {
                                            await live.outcomes.submitHumanReceipt(store, h, text: _receipt.text);
                                            if (mounted) _receipt.clear();
                                          } catch (e) {
                                            if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
                                          } finally {
                                            if (mounted) setState(() => _busy = false);
                                          }
                                          return;
                                        }
                                        try {
                                          setState(() => _error = null);
                                          store.setHumanActionStatus(h.id, HumanActionStatus.submitted, receipt: _receipt.text);
                                        } on OutcomeActionException catch (e) {
                                          setState(() => _error = e.message.resolve(s.locale));
                                        }
                                      },
                              ),
                            ],
                          ),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            if (!canSubmitReceipt && _error != null)
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
                child: Text(_error!, style: theme.typography.caption.copyWith(color: theme.palette.danger)),
              ),
            GroupedSection(
              header: s.tr('参考知识检索', 'KNOWLEDGE REFERENCE'),
              children: <Widget>[
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: SearchPillField(
                    controller: _knowledgeQuery,
                    placeholder: s.tr('检索参考条款…', 'Search reference docs…'),
                  ),
                ),
                for (final doc in docs)
                  GroupedRow(
                    title: doc.title.resolve(s.locale),
                    subtitle: doc.body.resolve(s.locale),
                  ),
              ],
            ),
          ],
        );
      },
    );
  }
}

/// `EnterpriseCollabScreen` — full per-command Enterprise Delegations & Role
/// Templates workspace (`tasks.md` 3.4).
class EnterpriseCollabScreen extends StatefulWidget {
  const EnterpriseCollabScreen({super.key});

  @override
  State<EnterpriseCollabScreen> createState() => _EnterpriseCollabScreenState();
}

class _EnterpriseCollabScreenState extends State<EnterpriseCollabScreen> {
  int _tab = 0;
  String? _banner;

  Future<void> _createDelegationSheet(BuildContext context, OutcomesStore store) async {
    final s = S.of(context);
    final titleCtrl = TextEditingController();
    final assigneeCtrl = TextEditingController(text: '王明 · 研发部');
    final detailCtrl = TextEditingController();
    await showLiquidGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => Padding(
        padding: const EdgeInsets.fromLTRB(6, 8, 6, 24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
              child: Text(s.tr('发起企业委派', 'New Delegation'), style: BotSeatTheme.of(sheetCtx).typography.pageTitle),
            ),
            const SizedBox(height: 10),
            ShellTextField(
              fieldKey: const ValueKey<String>('delegation-title-input'),
              controller: titleCtrl,
              placeholder: s.tr('委派标题', 'Title'),
            ),
            const SizedBox(height: 8),
            ShellTextField(
              fieldKey: const ValueKey<String>('delegation-assignee-input'),
              controller: assigneeCtrl,
              placeholder: s.tr('接收同事', 'Assignee'),
            ),
            const SizedBox(height: 8),
            ShellTextField(
              fieldKey: const ValueKey<String>('delegation-detail-input'),
              controller: detailCtrl,
              placeholder: s.tr('具体要求', 'Details'),
              maxLines: 3,
            ),
            const SizedBox(height: 12),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
              child: PrimaryActionPill(
                key: const ValueKey<String>('delegation-send-btn'),
                label: s.tr('发送委派', 'Send Delegation'),
                onPressed: () {
                  try {
                    store.createDelegation(title: titleCtrl.text, assignee: assigneeCtrl.text, detail: detailCtrl.text);
                    Navigator.of(sheetCtx).pop();
                  } on OutcomeActionException catch (e) {
                    setState(() => _banner = e.message.resolve(s.locale));
                    Navigator.of(sheetCtx).pop();
                  }
                },
              ),
            ),
          ],
        ),
      ),
    );
    titleCtrl.dispose();
    assigneeCtrl.dispose();
    detailCtrl.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);

    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        return ShellPage(
          title: s.tr('企业协作', 'Enterprise Collab'),
          trailing: <Widget>[
            if (_tab == 0)
              GlassIconCapsuleButton(
                key: const ValueKey<String>('enterprise-new-delegation'),
                icon: BotSeatIcons.plus,
                semanticLabel: s.tr('发起委派', 'Create delegation'),
                onPressed: () => _createDelegationSheet(context, store),
              )
            else
              GlassTextCapsuleButton(
                key: const ValueKey<String>('enterprise-sync-templates'),
                label: s.tr('同步', 'Sync'),
                onPressed: () {
                  try {
                    final n = store.syncTemplates();
                    setState(() => _banner = s.tr('已同步企业模板（更新 $n 项）', 'Synced templates ($n updated)'));
                  } on OutcomeActionException catch (e) {
                    setState(() => _banner = e.message.resolve(s.locale));
                  }
                },
              ),
          ],
          children: <Widget>[
            if (app.isLive)
              ShellNotice(
                tone: NoticeTone.info,
                message: s.tr(
                  '企业委派与角色模板尚未接入实时企业 Hub，当前页面仅用于本地预览。',
                  'Enterprise delegation & role template sync are not yet connected to a live Hub (local preview only).',
                ),
              ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
              child: GlassSegmentedControl<int>(
                segments: <GlassSegment<int>>[
                  GlassSegment<int>(value: 0, label: s.tr('工作委派', 'Delegations'), count: store.delegations.length),
                  GlassSegment<int>(value: 1, label: s.tr('企业模板', 'Templates'), count: store.templates.length),
                ],
                selected: _tab,
                onChanged: (v) => setState(() => _tab = v),
              ),
            ),
            if (_banner != null)
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 0, 18, 8),
                child: Text(_banner!, style: theme.typography.caption.copyWith(color: theme.palette.link)),
              ),
            if (_tab == 0)
              GroupedSection(
                header: s.tr('企业委派单（支持接受 / 拒绝 / 进展 / 完成 / 取消）', 'DELEGATIONS'),
                children: <Widget>[
                  for (final d in store.delegations)
                    Padding(
                      key: ValueKey<String>('delegation-${d.id}'),
                      padding: const EdgeInsets.all(14),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Row(
                            children: <Widget>[
                              Expanded(child: Text(d.title, style: theme.typography.rowTitle)),
                              StatusPill(label: d.status.label.resolve(s.locale), tone: d.status.tone),
                            ],
                          ),
                          const SizedBox(height: 4),
                          Text('${d.counterpart} · ${d.detail}', style: theme.typography.caption),
                          if (d.progress.isNotEmpty) ...<Widget>[
                            const SizedBox(height: 6),
                            Text('${s.tr("最新进展", "Latest")}: ${d.progress.last}',
                                style: theme.typography.caption.copyWith(color: theme.palette.text)),
                          ],
                          const SizedBox(height: 8),
                          Wrap(
                            spacing: 6,
                            runSpacing: 6,
                            children: <Widget>[
                              if (d.status == DelegationStatus.pending && d.direction == DelegationDirection.incoming) ...<Widget>[
                                ChipPill(label: s.tr('接受', 'Accept'), selected: true, onTap: () => store.acceptDelegation(d.id)),
                                ChipPill(label: s.tr('拒绝', 'Reject'), selected: false, onTap: () => store.rejectDelegation(d.id, '排期冲突')),
                              ],
                              if (d.status == DelegationStatus.accepted || d.status == DelegationStatus.inProgress) ...<Widget>[
                                ChipPill(
                                  label: s.tr('汇报进展', 'Progress'),
                                  selected: false,
                                  onTap: () => store.submitDelegationProgress(d.id, '已完成阶段性核查'),
                                ),
                                ChipPill(label: s.tr('标记完成', 'Complete'), selected: true, onTap: () => store.completeDelegation(d.id)),
                              ],
                              if (d.status == DelegationStatus.pending ||
                                  d.status == DelegationStatus.accepted ||
                                  d.status == DelegationStatus.inProgress)
                                ChipPill(label: s.tr('取消', 'Cancel'), selected: false, onTap: () => store.cancelDelegation(d.id)),
                            ],
                          ),
                        ],
                      ),
                    ),
                ],
              )
            else
              GroupedSection(
                header: s.tr('企业角色模板（仅共享模板，实例化后由本人独占）', 'ENTERPRISE ROLE TEMPLATES'),
                children: <Widget>[
                  for (final t in store.templates)
                    GroupedRow(
                      key: ValueKey<String>('ent-tpl-${t.id}'),
                      title: t.name.resolve(s.locale),
                      subtitle: '${t.description.resolve(s.locale)} · v${t.version}',
                      leading: BotAvatar(spec: t.avatar, size: 36),
                      trailing: t.restricted
                          ? StatusPill(label: s.tr('受限', 'Policy'), tone: StatusTone.pendingDecision)
                          : ChipPill(
                              label: s.tr('实例化', 'Install'),
                              selected: true,
                              onTap: () {
                                try {
                                  store.instantiateTemplate(t.id);
                                  setState(() => _banner = s.tr('已创建个人独占机器人：${t.name.zh}', 'Created bot: ${t.name.en}'));
                                } on OutcomeActionException catch (e) {
                                  setState(() => _banner = e.message.resolve(s.locale));
                                }
                              },
                            ),
                      onTap: t.restricted
                          ? () {
                              try {
                                store.instantiateTemplate(t.id);
                              } on OutcomeActionException catch (e) {
                                setState(() => _banner = e.message.resolve(s.locale));
                              }
                            }
                          : null,
                    ),
                ],
              ),
          ],
        );
      },
    );
  }
}
