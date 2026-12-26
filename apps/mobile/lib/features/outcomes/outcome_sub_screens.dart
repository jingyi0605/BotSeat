import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';
import 'goal_model.dart';
import 'note_editor_screen.dart';
import 'outcomes_store.dart';

/// `NewOutcomeScreen` — smart capture with optional attachment, multi-item
/// split preview, idempotent replay, and planning draft confirmation.
class NewOutcomeScreen extends StatefulWidget {
  const NewOutcomeScreen({super.key});

  @override
  State<NewOutcomeScreen> createState() => _NewOutcomeScreenState();
}

class _NewOutcomeScreenState extends State<NewOutcomeScreen> {
  final TextEditingController _input = TextEditingController();
  String? _attachment;
  IntakeDraft? _draft;
  String? _error;

  @override
  void dispose() {
    _input.dispose();
    super.dispose();
  }

  void _analyze(OutcomesStore store) {
    final text = _input.text.trim();
    if (text.isEmpty && _attachment == null) return;
    setState(() {
      _error = null;
      _draft = store.submitIntake(text, attachmentName: _attachment);
    });
  }

  Future<void> _confirm(AppController app, OutcomesStore store) async {
    final draft = _draft;
    if (draft == null) return;
    if (app.isLive) {
      final live = LiveBackendService.maybeOf(app);
      if (live != null) {
        try {
          await live.submitOutcomeIntake(_input.text.trim());
          if (mounted) Navigator.of(context).pop();
        } catch (err) {
          if (mounted) setState(() => _error = err.toString());
        }
        return;
      }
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

    return ShellPage(
      title: s.tr('智能收集', 'Smart Capture'),
      children: <Widget>[
        GroupedSection(
          header: s.tr('描述目标或待办（换行 / 分号可自动拆分多条）', 'DESCRIBE GOALS OR TODOS'),
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: ShellTextField(
                fieldKey: const ValueKey<String>('intake-text-input'),
                controller: _input,
                maxLines: 5,
                placeholder: s.tr(
                  '例如：\n整理三家 SSO 供应商对比报告；\n记得周五前把差旅报销发给财务',
                  'e.g. Compare 3 SSO vendors;\nRemind Finance about travel receipts',
                ),
              ),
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
              onPressed: () => _confirm(app, store),
            ),
          ),
        ],
      ],
    );
  }
}

/// `OutcomeDetailScreen` — contract revision approval, run/cancel, paginated
/// transcript, 5-level credibility evidence review, accept & rework.
class OutcomeDetailScreen extends StatefulWidget {
  const OutcomeDetailScreen({super.key, required this.outcomeId});

  final String outcomeId;

  @override
  State<OutcomeDetailScreen> createState() => _OutcomeDetailScreenState();
}

class _OutcomeDetailScreenState extends State<OutcomeDetailScreen> {
  final TextEditingController _reworkInput = TextEditingController();
  int _transcriptLimit = 6;
  String? _error;
  bool _loadingLive = false;
  bool _busy = false;
  bool _liveFetched = false;
  List<LibraryEntry> _linkedNotes = const <LibraryEntry>[];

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
    setState(() => _loadingLive = true);
    try {
      final store = OutcomesStore.of(app);
      final rec = await live.outcomes.loadOutcomeDetail(store, widget.outcomeId);
      if (rec != null && rec.workItems.isNotEmpty) {
        final firstBot = rec.workItems.where((w) => !w.isHuman).firstOrNull ?? rec.workItems.first;
        await live.outcomes.loadWorkItemTranscript(store, widget.outcomeId, firstBot.id);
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
    _reworkInput.dispose();
    super.dispose();
  }

  Future<void> _runAction(VoidCallback previewFn, Future<void> Function(LiveBackendService live)? liveFn) async {
    final app = AppScope.of(context);
    final live = LiveBackendService.maybeOf(app);
    if (app.isLive && live != null && liveFn != null) {
      if (_busy) return;
      setState(() {
        _busy = true;
        _error = null;
      });
      try {
        await liveFn(live);
      } catch (e) {
        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(e));
      } finally {
        if (mounted) setState(() => _busy = false);
      }
      return;
    }
    try {
      setState(() => _error = null);
      previewFn();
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

    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final o = store.outcomeById(widget.outcomeId);
        if (o == null) {
          return ShellPage(
            title: s.tr('目标详情', 'Outcome'),
            children: <Widget>[
              Padding(padding: const EdgeInsets.all(24), child: Text(s.tr('未找到该目标', 'Outcome not found'), style: theme.typography.body)),
            ],
          );
        }
        final latest = o.revisions.last;
        final isLiveRecord = app.isLive || store.hasLiveOutcomes;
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
                .where(
                  (e) =>
                      e.kind == LibraryKind.note &&
                      !e.trashed &&
                      e.linkedOutcomes.any((l) => l.id == o.id),
                )
                .toList(growable: false);
        return ShellPage(
          title: o.title.resolve(s.locale),
          children: <Widget>[
            GroupedSection(
              header: s.tr('目标状态与合同 v${latest.number}', 'STATUS & CONTRACT v${latest.number}'),
              children: <Widget>[
                GroupedRow(
                  title: o.title.resolve(s.locale),
                  subtitle: subtitleParts.join(' · '),
                  trailing: StatusPill(label: statusText, tone: statusTone),
                ),
                for (final clause in latest.clauses) GroupedRow(title: '• ${clause.resolve(s.locale)}'),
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
            if (_error != null)
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
                child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
              ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
              child: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: <Widget>[
                  if (o.phase == OutcomePhase.awaitingApproval || o.phase == OutcomePhase.planning)
                    PrimaryActionPill(
                      key: const ValueKey<String>('outcome-approve-btn'),
                      label: s.tr('批准合同 v${latest.number}', 'Approve v${latest.number}'),
                      onPressed: o.revising || _busy
                          ? null
                          : () => _runAction(
                                () => store.approveContract(o.id, latest.number),
                                (live) => live.outcomes.approveContract(
                                  store,
                                  o.id,
                                  latest.number,
                                  expectedRevision: o.serverRevision,
                                ),
                              ),
                    ),
                  if (o.phase == OutcomePhase.approved)
                    PrimaryActionPill(
                      key: const ValueKey<String>('outcome-start-btn'),
                      label: s.tr('启动运行', 'Start Run'),
                      onPressed: _busy
                          ? null
                          : () => _runAction(
                                () => store.startRun(o.id),
                                (live) => live.outcomes.startRun(store, o.id, expectedRevision: o.serverRevision),
                              ),
                    ),
                  if (o.phase == OutcomePhase.running || o.phase == OutcomePhase.waiting)
                    PrimaryActionPill(
                      label: s.tr('取消运行', 'Cancel Run'),
                      secondary: true,
                      onPressed: _busy
                          ? null
                          : () => _runAction(
                                () => store.cancelRun(o.id),
                                (live) => live.outcomes.cancelRun(store, o.id),
                              ),
                    ),
                  if (o.phase == OutcomePhase.awaitingAcceptance)
                    PrimaryActionPill(
                      key: const ValueKey<String>('outcome-accept-btn'),
                      label: s.tr('验收通过', 'Accept Deliverable'),
                      onPressed: _busy
                          ? null
                          : () => _runAction(
                                () => store.acceptOutcome(o.id),
                                (live) => live.outcomes.acceptOutcome(store, o.id, expectedRevision: o.serverRevision),
                              ),
                    ),
                ],
              ),
            ),
            if (_loadingLive)
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 6, 18, 0),
                child: Text(s.tr('正在同步工作项与合同…', 'Syncing work items & contract…'), style: theme.typography.caption),
              ),
            if (o.workItems.isNotEmpty)
              GroupedSection(
                key: const ValueKey<String>('outcome-work-items-section'),
                header: s.tr('工作项（${o.workItems.length}）', 'WORK ITEMS (${o.workItems.length})'),
                children: <Widget>[
                  for (final wi in o.workItems)
                    GroupedRow(
                      key: ValueKey<String>('work-item-${wi.id}'),
                      icon: wi.isHuman ? BotSeatIcons.person : BotSeatIcons.bolt,
                      title: wi.title.resolve(s.locale),
                      subtitle: '${wi.isHuman ? s.tr("人工步骤", "Human") : s.tr("机器人执行", "Bot")} · ${wi.status}'
                          '${wi.summary.resolve(s.locale).isEmpty ? "" : " · ${wi.summary.resolve(s.locale)}"}',
                      showChevron: true,
                      onTap: () {
                        if (wi.isHuman) {
                          Navigator.of(context).push(
                            SpatialDepthPageRoute<void>(builder: (_) => HumanActionScreen(humanActionId: wi.id)),
                          );
                        } else {
                          final live = LiveBackendService.maybeOf(app);
                          if (app.isLive && live != null) {
                            unawaited(live.outcomes.loadWorkItemTranscript(store, o.id, wi.id));
                          }
                        }
                      },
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
                          : ChipPill(
                              label: s.tr('采纳', 'Adopt'),
                              selected: false,
                              onTap: _busy
                                  ? null
                                  : () => _runAction(
                                        () => store.adoptEvidence(o.id, ev.id),
                                        (live) => live.outcomes.adoptPrereview(store, o.id, ev.id),
                                      ),
                            ),
                    ),
                ],
              ),
            if (o.phase == OutcomePhase.awaitingAcceptance)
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
                            onPressed: _busy
                                ? null
                                : () => _runAction(
                                      () => store.requestRework(o.id, _reworkInput.text),
                                      (live) => live.outcomes.requestRework(
                                        store,
                                        o.id,
                                        expectedRevision: o.serverRevision,
                                        comment: _reworkInput.text,
                                        criterionIds: o.evidence
                                            .map((e) => e.criterionId)
                                            .whereType<String>()
                                            .toSet()
                                            .toList(),
                                      ),
                                    ),
                          ),
                        ),
                      ],
                    ),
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
      },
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
  bool _liveFetched = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_liveFetched) {
      _liveFetched = true;
      final app = AppScope.of(context);
      final live = LiveBackendService.maybeOf(app);
      if (app.isLive && live != null) {
        unawaited(live.outcomes.presentDecision(OutcomesStore.of(app), widget.decisionId));
      }
    }
  }

  @override
  void dispose() {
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
        final d = store.decisionById(widget.decisionId);
        if (d == null) {
          return ShellPage(
            title: s.tr('决策详情', 'Decision'),
            children: <Widget>[
              Padding(padding: const EdgeInsets.all(24), child: Text(s.tr('未找到该决策', 'Decision not found'), style: theme.typography.body))
            ],
          );
        }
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
                        onPressed: _busy
                            ? null
                            : () async {
                                final app = AppScope.of(context);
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
                        onPressed: (chosen == null && _rationale.text.trim().isEmpty) || _busy
                            ? null
                            : () async {
                                final app = AppScope.of(context);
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
                                  store.resolveDecision(d.id, chosen!, _rationale.text);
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

/// `HumanActionScreen` — start, pause, submit receipt, and search knowledge docs.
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
  List<KnowledgeDoc>? _liveDocs;

  @override
  void initState() {
    super.initState();
    _knowledgeQuery.addListener(() {
      setState(() {});
      final app = AppScope.maybeOf(context);
      final live = app == null ? null : LiveBackendService.maybeOf(app);
      if (app != null && app.isLive && live != null) {
        final h = OutcomesStore.of(app).humanActionById(widget.humanActionId);
        final oid = h?.outcomeId;
        if (oid != null && oid.isNotEmpty) {
          unawaited(live.outcomes.searchOutcomeKnowledge(oid, _knowledgeQuery.text).then((hits) {
            if (mounted) setState(() => _liveDocs = hits);
          }));
        }
      }
    });
  }

  @override
  void dispose() {
    _receipt.dispose();
    _knowledgeQuery.dispose();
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
        final h = store.humanActionById(widget.humanActionId);
        if (h == null) {
          return ShellPage(
            title: s.tr('人工步骤', 'Human Action'),
            children: <Widget>[
              Padding(padding: const EdgeInsets.all(24), child: Text(s.tr('未找到该人工步骤', 'Action not found'), style: theme.typography.body))
            ],
          );
        }
        final app = AppScope.of(context);
        final docs = app.isLive ? (_liveDocs ?? h.knowledge) : store.searchKnowledge(h.id, _knowledgeQuery.text);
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
              ],
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
              child: Row(
                children: <Widget>[
                  Expanded(
                    child: PrimaryActionPill(
                      label: h.status == HumanActionStatus.inProgress ? s.tr('暂停', 'Pause') : s.tr('开始处理', 'Start'),
                      secondary: true,
                      onPressed: _busy
                          ? null
                          : () async {
                              final live = LiveBackendService.maybeOf(app);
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
                              onPressed: _busy
                                  ? null
                                  : () async {
                                      final live = LiveBackendService.maybeOf(app);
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
        // ShellTextField already insets itself by BotSeatMetrics.cardInset, so
        // the sheet only adds the remainder; title and action align with it.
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
