import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/foundation.dart';

/// Outcome workspace domain state (Spec 019 surface) that is not part of the
/// shared [AppController]: todo due dates, contract revisions, transcripts,
/// evidence, decisions, human actions, plugin work, enterprise delegations and
/// templates, library trash. Preview mode seeds it locally; live mode will
/// replace the lists through the `apply*` hooks from the Rust Core FFI.
///
/// One store per [AppController] — obtain it with [OutcomesStore.of].
class OutcomesStore extends ChangeNotifier {
  OutcomesStore._(this.app) {
    if (!app.isLive) {
      _seed();
    }
  }

  static final Expando<OutcomesStore> _stores = Expando<OutcomesStore>('OutcomesStore');

  /// Shared store attached to [app].
  static OutcomesStore of(AppController app) => _stores[app] ??= OutcomesStore._(app);

  final AppController app;

  /// Reference "now". Preview data is anchored to the mockup date.
  DateTime get now => app.isLive ? DateTime.now() : DateTime(AppSeed.anchorDate.year, AppSeed.anchorDate.month, AppSeed.anchorDate.day, 9, 41);

  /// When true, the next write fails with a 409 conflict (tests / offline
  /// replay). Screens must keep the user's input intact on failure.
  bool simulateConflictOnce = false;

  String? _syncError;

  /// Latest live synchronization error (notifies listeners on change so GoalsTab rebuilds).
  String? get syncError => _syncError;

  void setSyncError(String? error) {
    if (_syncError == error) return;
    _syncError = error;
    notifyListeners();
  }

  // ---------------------------------------------------------------------------
  // Todos
  // ---------------------------------------------------------------------------

  final List<TodoEntry> _todos = <TodoEntry>[];
  List<TodoEntry> get todos => _todos.where((t) => !t.done).toList(growable: false);
  TodoEntry? todoById(String id) => _todos.where((t) => t.id == id).firstOrNull;

  /// Postpones [id]. The new due date is never earlier than the current one
  /// ("延期不提前原期限"). Returns the resulting due date.
  DateTime postponeTodo(String id, PostponeOption option) {
    final index = _todos.indexWhere((t) => t.id == id);
    if (index < 0) throw StateError('Unknown todo $id');
    final todo = _todos[index];
    final candidate = option.apply(now, todo.due);
    final next = candidate.isAfter(todo.due) ? candidate : todo.due;
    _todos[index] = todo.copyWith(due: next);
    notifyListeners();
    return next;
  }

  /// Restores a todo's due date (used to roll back an optimistic postpone on live failure).
  void setTodoDue(String id, DateTime due) {
    final index = _todos.indexWhere((t) => t.id == id);
    if (index < 0) return;
    _todos[index] = _todos[index].copyWith(due: due);
    notifyListeners();
  }

  void completeTodo(String id) {
    final index = _todos.indexWhere((t) => t.id == id);
    if (index < 0) return;
    _todos[index] = _todos[index].copyWith(done: true);
    app.resolveNeedsMe(id);
    notifyListeners();
  }

  /// Converts a todo into a draft outcome (`POST outcomes/{id}/convert`).
  OutcomeRecord convertTodo(String id) {
    final todo = todoById(id);
    if (todo == null) throw StateError('Unknown todo $id');
    _todos.removeWhere((t) => t.id == id);
    app.resolveNeedsMe(id);
    final record = _newOutcome(todo.title, due: todo.due, origin: OutcomeOrigin.todo);
    notifyListeners();
    return record;
  }

  // ---------------------------------------------------------------------------
  // Outcomes (detail records)
  // ---------------------------------------------------------------------------

  final List<OutcomeRecord> _outcomes = <OutcomeRecord>[];
  bool _hasLiveOutcomes = false;
  List<OutcomeRecord> get outcomes => List<OutcomeRecord>.unmodifiable(_outcomes);
  bool get hasLiveOutcomes => _hasLiveOutcomes;
  List<OutcomeRecord> get activeOutcomes =>
      _outcomes.where((o) => o.phase == OutcomePhase.running || o.phase == OutcomePhase.waiting).toList(growable: false);
  OutcomeRecord? outcomeById(String id) => _outcomes.where((o) => o.id == id).firstOrNull;

  /// Replaces the store's outcome list with authoritative server data.
  /// Clears local preview seed state on the first transition into live mode,
  /// and subsequently preserves hydrated decisions / human actions that belong
  /// to still-existing outcomes so active detail screens are never wiped mid-flow.
  void applyLiveOutcomes(List<OutcomeRecord> records) {
    final firstLive = !_hasLiveOutcomes;
    _hasLiveOutcomes = true;
    _outcomes
      ..clear()
      ..addAll(records);
    _todos.clear();
    if (firstLive) {
      _decisions.clear();
      _humanActions.clear();
    } else {
      final validIds = <String>{for (final r in records) r.id};
      _decisions.removeWhere((d) => d.outcomeId != null && d.outcomeId!.isNotEmpty && !validIds.contains(d.outcomeId));
      _humanActions.removeWhere((h) => h.outcomeId != null && h.outcomeId!.isNotEmpty && !validIds.contains(h.outcomeId));
    }
    notifyListeners();
  }

  /// Inserts or replaces one live outcome record (e.g. after `GET /api/v0/outcomes/{id}`).
  void upsertLiveOutcome(OutcomeRecord record) {
    _hasLiveOutcomes = true;
    final i = _outcomes.indexWhere((o) => o.id == record.id);
    if (i >= 0) {
      _outcomes[i] = record;
    } else {
      _outcomes.insert(0, record);
    }
    notifyListeners();
  }

  /// Replaces the store's plugin work list with authoritative `GET /api/v0/plugin-work` data.
  void applyLivePluginWork(List<PluginWorkItem> items) {
    _pluginWork
      ..clear()
      ..addAll(items);
    notifyListeners();
  }

  /// Outcome behind a NeedsMe item (approval / acceptance), if any.
  OutcomeRecord? outcomeForNeedsMe(String needsMeId) => _outcomes.where((o) => o.needsMeId == needsMeId).firstOrNull;

  /// Live-mode hydration hooks (replaces local lists cleanly without leaking preview data).
  void bindNeedsMeToOutcome(String outcomeId, String needsMeId) {
    final i = _outcomes.indexWhere((o) => o.id == outcomeId);
    if (i < 0) return;
    _outcomes[i] = _outcomes[i].copyWith(needsMeId: needsMeId);
    notifyListeners();
  }

  void applyWorkItemTranscript(String outcomeId, List<TranscriptEntry> entries) {
    final i = _outcomes.indexWhere((o) => o.id == outcomeId);
    if (i < 0) return;
    _outcomes[i] = _outcomes[i].copyWith(transcript: entries);
    notifyListeners();
  }

  void applyOutcomePlannerTurns(String outcomeId, List<OutcomePlannerTurn> turns) {
    final i = _outcomes.indexWhere((o) => o.id == outcomeId);
    if (i < 0) return;
    _outcomes[i] = _outcomes[i].copyWith(plannerTurns: turns);
    notifyListeners();
  }

  void applyLiveTodos(List<TodoEntry> entries) {
    _todos
      ..clear()
      ..addAll(entries);
    notifyListeners();
  }

  void applyLiveDecisions(List<DecisionRecord> records) {
    _decisions
      ..clear()
      ..addAll(records);
    notifyListeners();
  }

  void upsertLiveDecision(DecisionRecord record) {
    final i = _decisions.indexWhere((d) => d.id == record.id);
    if (i >= 0) {
      _decisions[i] = record;
    } else {
      _decisions.insert(0, record);
    }
    notifyListeners();
  }

  void mergeLiveHumanActions(List<HumanActionRecord> records) {
    for (final rec in records) {
      final i = _humanActions.indexWhere((h) => h.id == rec.id);
      if (i >= 0) {
        _humanActions[i] = rec;
      } else {
        _humanActions.add(rec);
      }
    }
    notifyListeners();
  }

  void _replaceOutcome(OutcomeRecord next) {
    final i = _outcomes.indexWhere((o) => o.id == next.id);
    if (i >= 0) _outcomes[i] = next;
    notifyListeners();
  }

  void _guardWrite() {
    if (app.enterpriseFailClosed) {
      throw const OutcomeActionException(503, LocalizedText('企业连接已断开，操作已暂停', 'Enterprise connection lost — actions paused'));
    }
    if (simulateConflictOnce) {
      simulateConflictOnce = false;
      throw const OutcomeActionException(409, LocalizedText('服务器状态已变化（409），请刷新后重试', 'Server state changed (409) — refresh and retry'));
    }
  }

  /// Approves exactly [revision]. Fails if the contract moved on or the bot
  /// is still revising it ("审批绑定合同版本与处理期间暂停批准").
  void approveContract(String outcomeId, int revision) {
    final o = outcomeById(outcomeId);
    if (o == null) throw StateError('Unknown outcome $outcomeId');
    if (o.revising) {
      throw const OutcomeActionException(423, LocalizedText('机器人正在修订合同，批准已暂停', 'The bot is revising the contract — approval paused'));
    }
    if (revision != o.latestRevision.number) {
      throw OutcomeActionException(409, LocalizedText('合同已更新到 v${o.latestRevision.number}，请重新查看', 'Contract moved to v${o.latestRevision.number} — review again'));
    }
    _guardWrite();
    _replaceOutcome(o.copyWith(approvedRevision: revision, phase: OutcomePhase.approved));
    if (o.needsMeId != null) app.resolveNeedsMe(o.needsMeId!);
  }

  /// Simulates the bot publishing a new revision (used by live sync / tests).
  void publishRevision(String outcomeId, ContractRevision revision) {
    final o = outcomeById(outcomeId);
    if (o == null) return;
    _replaceOutcome(o.copyWith(revisions: <ContractRevision>[...o.revisions, revision], revising: false));
  }

  void setRevising(String outcomeId, bool value) {
    final o = outcomeById(outcomeId);
    if (o == null) return;
    _replaceOutcome(o.copyWith(revising: value));
  }

  void startRun(String outcomeId) {
    final o = outcomeById(outcomeId)!;
    _guardWrite();
    _replaceOutcome(o.copyWith(
      phase: OutcomePhase.running,
      transcript: <TranscriptEntry>[
        ...o.transcript,
        TranscriptEntry(at: now, text: const LocalizedText('运行已启动', 'Run started'), kind: TranscriptKind.system),
      ],
    ));
  }

  void cancelRun(String outcomeId) {
    final o = outcomeById(outcomeId)!;
    _guardWrite();
    _replaceOutcome(o.copyWith(
      phase: OutcomePhase.cancelled,
      transcript: <TranscriptEntry>[
        ...o.transcript,
        TranscriptEntry(at: now, text: const LocalizedText('运行已取消', 'Run cancelled'), kind: TranscriptKind.system),
      ],
    ));
  }

  /// Marks the deliverables accepted (`POST outcomes/{id}/acceptance`).
  void acceptOutcome(String outcomeId, {String note = ''}) {
    final o = outcomeById(outcomeId)!;
    _guardWrite();
    _replaceOutcome(o.copyWith(phase: OutcomePhase.accepted, acceptanceNote: note));
    if (o.needsMeId != null) app.resolveNeedsMe(o.needsMeId!);
  }

  /// Sends the outcome back for rework. Requires a non-empty reason.
  void requestRework(String outcomeId, String reason) {
    final o = outcomeById(outcomeId)!;
    final trimmed = reason.trim();
    if (trimmed.isEmpty) {
      throw const OutcomeActionException(422, LocalizedText('请填写返工原因', 'Please describe what to rework'));
    }
    _guardWrite();
    _replaceOutcome(o.copyWith(
      phase: OutcomePhase.running,
      reworkCount: o.reworkCount + 1,
      transcript: <TranscriptEntry>[
        ...o.transcript,
        TranscriptEntry(at: now, text: LocalizedText('退回返工：$trimmed', 'Rework requested: $trimmed'), kind: TranscriptKind.user),
      ],
    ));
    if (o.needsMeId != null) app.resolveNeedsMe(o.needsMeId!);
  }

  /// Adopts the pre-review verdict for one evidence item.
  void adoptEvidence(String outcomeId, String evidenceId) {
    final o = outcomeById(outcomeId)!;
    _replaceOutcome(o.copyWith(
      evidence: <EvidenceItem>[for (final e in o.evidence) e.id == evidenceId ? e.copyWith(adopted: true) : e],
    ));
  }

  // ---------------------------------------------------------------------------
  // Smart intake (`POST outcomes/intake`, idempotent replay)
  // ---------------------------------------------------------------------------

  final Map<String, IntakeDraft> _intakeByKey = <String, IntakeDraft>{};
  int _seq = 0;

  /// Splits mixed content into several items. Replaying the same text +
  /// attachment returns the same draft (idempotency key).
  IntakeDraft submitIntake(String text, {String? attachmentName}) {
    final key = '${text.trim()}|${attachmentName ?? ''}';
    final existing = _intakeByKey[key];
    if (existing != null) return existing;
    final parts = text
        .split(RegExp(r'[\n；;]+'))
        .map((s) => s.trim().replaceFirst(RegExp(r'^[-•·\d.、)\s]+'), ''))
        .where((s) => s.isNotEmpty)
        .toList();
    if (parts.isEmpty && attachmentName != null) parts.add(attachmentName);
    final items = <IntakeItem>[
      for (final p in parts)
        IntakeItem(
          id: 'intake-${++_seq}',
          title: p,
          kind: _looksLikeTodo(p) ? IntakeKind.todo : IntakeKind.outcome,
          attachmentName: attachmentName,
        ),
    ];
    final draft = IntakeDraft(key: key, items: items);
    _intakeByKey[key] = draft;
    return draft;
  }

  int get intakeDraftCount => _intakeByKey.length;

  static bool _looksLikeTodo(String text) =>
      RegExp(r'(提醒|记得|发给|回复|打电话|买|remind|send|call|reply|buy)', caseSensitive: false).hasMatch(text) && text.length < 24;

  /// Planning draft (steps) for an intake item, computed by the planner.
  List<LocalizedText> planDraft(IntakeItem item) => <LocalizedText>[
        LocalizedText('明确目标与验收标准：${item.title}', 'Define goal & acceptance: ${item.title}'),
        const LocalizedText('收集资料与现状', 'Gather sources and current state'),
        const LocalizedText('产出初稿并自检', 'Draft deliverable and self-check'),
        const LocalizedText('提交你验收', 'Submit for your review'),
      ];

  /// Commits the reviewed draft: outcomes get a planning record, todos land
  /// in the todo list. Returns the created outcome ids.
  List<String> confirmIntake(IntakeDraft draft, {String? botId}) {
    _guardWrite();
    final created = <String>[];
    for (final item in draft.items.where((i) => i.included)) {
      if (item.kind == IntakeKind.todo) {
        _todos.add(TodoEntry(
          id: 'todo-${++_seq}',
          title: LocalizedText.same(item.title),
          due: DateTime(now.year, now.month, now.day + 1, 18),
        ));
      } else {
        final record = _newOutcome(
          LocalizedText.same(item.title),
          origin: OutcomeOrigin.intake,
          botId: botId,
          plan: planDraft(item),
          attachmentName: item.attachmentName,
        );
        created.add(record.id);
      }
    }
    _intakeByKey.remove(draft.key);
    notifyListeners();
    return created;
  }

  OutcomeRecord _newOutcome(
    LocalizedText title, {
    DateTime? due,
    required OutcomeOrigin origin,
    String? botId,
    List<LocalizedText>? plan,
    String? attachmentName,
  }) {
    final record = OutcomeRecord(
      id: 'oc-new-${++_seq}',
      title: title,
      botId: botId ?? 'bot-researcher',
      phase: OutcomePhase.planning,
      origin: origin,
      due: due ?? DateTime(now.year, now.month, now.day + 7),
      stepsDone: 0,
      stepsTotal: (plan ?? const <LocalizedText>[]).length.clamp(1, 9),
      revisions: <ContractRevision>[
        ContractRevision(
          number: 1,
          summary: const LocalizedText('规划草案', 'Planning draft'),
          clauses: plan ?? <LocalizedText>[title],
        ),
      ],
      attachmentName: attachmentName,
      transcript: <TranscriptEntry>[
        TranscriptEntry(at: now, text: const LocalizedText('已创建，正在生成规划草案', 'Created — drafting the plan'), kind: TranscriptKind.system),
      ],
    );
    _outcomes.insert(0, record);
    return record;
  }

  // ---------------------------------------------------------------------------
  // Decisions & human actions
  // ---------------------------------------------------------------------------

  final List<DecisionRecord> _decisions = <DecisionRecord>[];
  DecisionRecord? decisionById(String id) => _decisions.where((d) => d.id == id).firstOrNull;
  DecisionRecord? decisionForNeedsMe(String needsMeId) => _decisions.where((d) => d.needsMeId == needsMeId).firstOrNull;

  void resolveDecision(String id, String optionId, String rationale) {
    final d = decisionById(id)!;
    _guardWrite();
    _replaceDecision(d.copyWith(status: DecisionStatus.resolved, chosenOptionId: optionId, rationale: rationale.trim()));
    if (d.needsMeId != null) app.resolveNeedsMe(d.needsMeId!);
  }

  void withdrawDecision(String id, String rationale) {
    final d = decisionById(id)!;
    _guardWrite();
    _replaceDecision(d.copyWith(status: DecisionStatus.withdrawn, rationale: rationale.trim()));
    if (d.needsMeId != null) app.resolveNeedsMe(d.needsMeId!);
  }

  void _replaceDecision(DecisionRecord next) {
    final i = _decisions.indexWhere((d) => d.id == next.id);
    if (i >= 0) _decisions[i] = next;
    notifyListeners();
  }

  final List<HumanActionRecord> _humanActions = <HumanActionRecord>[];
  List<HumanActionRecord> get humanActions => List<HumanActionRecord>.unmodifiable(_humanActions);
  HumanActionRecord? humanActionById(String id) => _humanActions.where((h) => h.id == id).firstOrNull;
  HumanActionRecord? humanActionForEvent(String eventId) => _humanActions.where((h) => h.eventId == eventId).firstOrNull;

  void setHumanActionStatus(String id, HumanActionStatus status, {String? receipt}) {
    final i = _humanActions.indexWhere((h) => h.id == id);
    if (i < 0) return;
    if (status == HumanActionStatus.submitted) {
      if ((receipt ?? '').trim().isEmpty) {
        throw const OutcomeActionException(422, LocalizedText('请填写回执内容', 'Please write a receipt'));
      }
      _guardWrite();
    }
    _humanActions[i] = _humanActions[i].copyWith(status: status, receipt: receipt?.trim());
    notifyListeners();
  }

  /// Knowledge search over attached references (`knowledge/search`).
  List<KnowledgeDoc> searchKnowledge(String humanActionId, String query) {
    final h = humanActionById(humanActionId);
    if (h == null) return const <KnowledgeDoc>[];
    final q = query.trim().toLowerCase();
    if (q.isEmpty) return h.knowledge;
    return h.knowledge
        .where((k) => k.title.zh.toLowerCase().contains(q) || k.title.en.toLowerCase().contains(q) || k.body.zh.contains(q) || k.body.en.toLowerCase().contains(q))
        .toList(growable: false);
  }

  // ---------------------------------------------------------------------------
  // Plugin work (`GET plugin-work`, `POST plugin-work/{id}/acknowledge`)
  // ---------------------------------------------------------------------------

  final List<PluginWorkItem> _pluginWork = <PluginWorkItem>[];
  List<PluginWorkItem> get pluginWork => List<PluginWorkItem>.unmodifiable(_pluginWork);
  int get unacknowledgedPluginWork => _pluginWork.where((w) => w.needsAttention).length;

  void acknowledgePluginWork(String id) {
    final i = _pluginWork.indexWhere((w) => w.id == id);
    if (i < 0) return;
    _pluginWork[i] = _pluginWork[i].copyWith(acknowledgedRevision: _pluginWork[i].revision);
    notifyListeners();
  }

  // ---------------------------------------------------------------------------
  // Enterprise collaboration (delegations + role templates)
  // ---------------------------------------------------------------------------

  final List<DelegationRecord> _delegations = <DelegationRecord>[];
  List<DelegationRecord> get delegations => List<DelegationRecord>.unmodifiable(_delegations);
  DelegationRecord? delegationById(String id) => _delegations.where((d) => d.id == id).firstOrNull;

  DelegationRecord createDelegation({required String title, required String assignee, required String detail}) {
    if (title.trim().isEmpty || assignee.trim().isEmpty) {
      throw const OutcomeActionException(422, LocalizedText('请填写标题与接收人', 'Title and assignee are required'));
    }
    _guardWrite();
    final record = DelegationRecord(
      id: 'dl-${++_seq}',
      title: title.trim(),
      counterpart: assignee.trim(),
      detail: detail.trim(),
      direction: DelegationDirection.outgoing,
      status: DelegationStatus.pending,
      createdAt: now,
    );
    _delegations.insert(0, record);
    notifyListeners();
    return record;
  }

  void acceptDelegation(String id) => _transition(id, DelegationStatus.accepted, from: <DelegationStatus>{DelegationStatus.pending});
  void rejectDelegation(String id, String reason) =>
      _transition(id, DelegationStatus.rejected, from: <DelegationStatus>{DelegationStatus.pending}, note: reason);
  void completeDelegation(String id) =>
      _transition(id, DelegationStatus.completed, from: <DelegationStatus>{DelegationStatus.accepted, DelegationStatus.inProgress});
  void cancelDelegation(String id) => _transition(id, DelegationStatus.cancelled,
      from: <DelegationStatus>{DelegationStatus.pending, DelegationStatus.accepted, DelegationStatus.inProgress});

  void submitDelegationProgress(String id, String note) {
    if (note.trim().isEmpty) {
      throw const OutcomeActionException(422, LocalizedText('请填写进展内容', 'Please describe the progress'));
    }
    _transition(id, DelegationStatus.inProgress,
        from: <DelegationStatus>{DelegationStatus.accepted, DelegationStatus.inProgress}, note: note);
  }

  void _transition(String id, DelegationStatus to, {required Set<DelegationStatus> from, String? note}) {
    final i = _delegations.indexWhere((d) => d.id == id);
    if (i < 0) throw StateError('Unknown delegation $id');
    final d = _delegations[i];
    if (!from.contains(d.status)) {
      throw const OutcomeActionException(409, LocalizedText('委派状态已变化，无法执行该操作', 'Delegation state changed — action unavailable'));
    }
    _guardWrite();
    _delegations[i] = d.copyWith(
      status: to,
      progress: note == null || note.trim().isEmpty ? d.progress : <String>[...d.progress, note.trim()],
    );
    notifyListeners();
  }

  final List<EnterpriseTemplate> _templates = <EnterpriseTemplate>[];
  List<EnterpriseTemplate> get templates => List<EnterpriseTemplate>.unmodifiable(_templates);
  DateTime? templatesSyncedAt;

  /// `POST enterprise/templates/sync`.
  int syncTemplates() {
    _guardWrite();
    var updated = 0;
    for (var i = 0; i < _templates.length; i++) {
      final t = _templates[i];
      if (t.remoteVersion > t.version) {
        _templates[i] = t.copyWith(version: t.remoteVersion);
        updated++;
      }
    }
    templatesSyncedAt = now;
    notifyListeners();
    return updated;
  }

  /// One-tap instantiate: creates a single-owner bot for the current user.
  BotProfile instantiateTemplate(String templateId) {
    final t = _templates.firstWhere((t) => t.id == templateId);
    if (t.restricted) {
      throw const OutcomeActionException(403, LocalizedText('企业策略限制：该模板需管理员授权后才能实例化', 'Enterprise policy: an admin must allow this template first'));
    }
    _guardWrite();
    final bot = BotProfile(
      id: 'bot-tpl-${t.id}-${++_seq}',
      name: t.name,
      avatar: t.avatar,
      description: t.description,
      roleTag: const LocalizedText('企业', 'Org'),
      privateToOwner: true,
    );
    app.applyBots(<BotProfile>[...app.bots, bot]);
    final i = _templates.indexWhere((x) => x.id == templateId);
    _templates[i] = t.copyWith(instances: t.instances + 1);
    notifyListeners();
    return bot;
  }

  // ---------------------------------------------------------------------------
  // Library trash / forward
  // ---------------------------------------------------------------------------

  final Set<String> _trashed = <String>{};
  bool isTrashed(String id) => _trashed.contains(id);
  List<LibraryEntry> get trashedEntries => app.library.where((e) => _trashed.contains(e.id)).toList(growable: false);
  List<LibraryEntry> get visibleLibrary => app.library.where((e) => !_trashed.contains(e.id)).toList(growable: false);

  void trashEntry(String id) {
    _trashed.add(id);
    notifyListeners();
  }

  void restoreEntry(String id) {
    _trashed.remove(id);
    notifyListeners();
  }

  final List<String> forwardLog = <String>[];

  void forwardEntry(String entryId, String botId) {
    forwardLog.add('$entryId->$botId');
    notifyListeners();
  }

  // ---------------------------------------------------------------------------
  // Seed
  // ---------------------------------------------------------------------------

  void _seed() {
    final n = now;
    DateTime at(int dayOffset, int hour, [int minute = 0]) => DateTime(n.year, n.month, n.day + dayOffset, hour, minute);

    for (final t in app.todos) {
      _todos.add(TodoEntry(id: t.id, title: t.title, due: at(0, 18)));
    }

    // Records behind the seeded outcome summaries.
    for (final o in app.outcomes) {
      _outcomes.add(OutcomeRecord(
        id: o.id,
        title: o.title,
        botId: o.botId ?? 'bot-researcher',
        phase: o.id == 'oc-leads' ? OutcomePhase.waiting : OutcomePhase.running,
        origin: OutcomeOrigin.planner,
        due: at(6, 18),
        stepsDone: o.stepsDone,
        stepsTotal: o.stepsTotal,
        statusLine: o.status,
        approvedRevision: 1,
        revisions: <ContractRevision>[
          ContractRevision(number: 1, summary: const LocalizedText('初始合同', 'Initial contract'), clauses: <LocalizedText>[o.title]),
        ],
        transcript: _sampleTranscript(at, o.title),
      ));
    }

    _outcomes.add(OutcomeRecord(
      id: 'oc-vendor',
      needsMeId: 'nm-approval',
      title: const LocalizedText('Q1 供应商选型方案', 'Q1 vendor selection plan'),
      botId: 'bot-researcher',
      phase: OutcomePhase.awaitingApproval,
      origin: OutcomeOrigin.planner,
      due: at(0, 18),
      stepsDone: 0,
      stepsTotal: 5,
      budget: '¥1,500',
      revisions: const <ContractRevision>[
        ContractRevision(
          number: 1,
          summary: LocalizedText('初版：比较 3 家供应商', 'v1: compare 3 vendors'),
          clauses: <LocalizedText>[
            LocalizedText('比较 3 家 SSO 供应商', 'Compare 3 SSO vendors'),
            LocalizedText('预算上限 ¥1,000', 'Budget cap ¥1,000'),
            LocalizedText('交付对比表', 'Deliver a comparison table'),
          ],
        ),
        ContractRevision(
          number: 2,
          summary: LocalizedText('v2：增加 SAML 兼容性与预算调整', 'v2: SAML compatibility & budget change'),
          clauses: <LocalizedText>[
            LocalizedText('比较 3 家 SSO 供应商', 'Compare 3 SSO vendors'),
            LocalizedText('预算上限 ¥1,500', 'Budget cap ¥1,500'),
            LocalizedText('交付对比表', 'Deliver a comparison table'),
            LocalizedText('验证 SAML / OIDC 兼容性', 'Verify SAML / OIDC compatibility'),
          ],
        ),
      ],
      transcript: _sampleTranscript(at, const LocalizedText('Q1 供应商选型方案', 'Q1 vendor selection plan')),
    ));

    _outcomes.add(OutcomeRecord(
      id: 'oc-homepage',
      needsMeId: 'nm-acceptance',
      title: const LocalizedText('官网首页改版文案', 'Homepage redesign copy'),
      botId: 'bot-writer',
      phase: OutcomePhase.awaitingAcceptance,
      origin: OutcomeOrigin.planner,
      due: at(1, 12),
      stepsDone: 4,
      stepsTotal: 4,
      approvedRevision: 1,
      revisions: const <ContractRevision>[
        ContractRevision(
          number: 1,
          summary: LocalizedText('首页三段式文案', 'Three-section homepage copy'),
          clauses: <LocalizedText>[
            LocalizedText('主标题 + 副标题', 'Headline + subheadline'),
            LocalizedText('3 个卖点段落', 'Three value-prop paragraphs'),
            LocalizedText('行动号召按钮文案', 'Call-to-action copy'),
          ],
        ),
      ],
      evidence: const <EvidenceItem>[
        EvidenceItem(
          id: 'ev-1',
          title: LocalizedText('主标题与副标题', 'Headline & subheadline'),
          level: CredibilityLevel.verified,
          note: LocalizedText('已对照品牌指南逐条校验', 'Checked against the brand guide'),
        ),
        EvidenceItem(
          id: 'ev-2',
          title: LocalizedText('卖点段落引用数据', 'Value-prop statistics'),
          level: CredibilityLevel.sourced,
          note: LocalizedText('3 处数据附官方来源链接', '3 figures cite official sources'),
        ),
        EvidenceItem(
          id: 'ev-3',
          title: LocalizedText('行动号召 A/B 文案', 'CTA A/B variants'),
          level: CredibilityLevel.selfChecked,
          note: LocalizedText('机器人自检通过，未经外部验证', 'Bot self-check only'),
        ),
        EvidenceItem(
          id: 'ev-4',
          title: LocalizedText('竞品对比描述', 'Competitor comparison wording'),
          level: CredibilityLevel.inferred,
          note: LocalizedText('基于推断，建议人工确认', 'Inferred — please confirm'),
        ),
        EvidenceItem(
          id: 'ev-5',
          title: LocalizedText('用户评价引用', 'Customer quote'),
          level: CredibilityLevel.unverified,
          note: LocalizedText('来源未能核实', 'Source could not be verified'),
        ),
      ],
      transcript: _sampleTranscript(at, const LocalizedText('官网首页改版文案', 'Homepage redesign copy')),
    ));

    _decisions.add(const DecisionRecord(
      id: 'dec-acme',
      needsMeId: 'nm-decision',
      title: LocalizedText('是否续订 Acme 年度合同', 'Renew the Acme annual contract?'),
      context: LocalizedText(
        '合同将于 1 月 1 日到期。续订价上涨 8%，但包含 SSO 与 99.9% SLA。替代方案需要约 3 周迁移。',
        'The contract ends Jan 1. Renewal is 8% higher but includes SSO and a 99.9% SLA. Switching takes ~3 weeks.',
      ),
      botId: 'bot-ops',
      options: <DecisionOption>[
        DecisionOption(id: 'renew', label: LocalizedText('续订一年', 'Renew for a year'), hint: LocalizedText('推荐 · 风险最低', 'Recommended · lowest risk')),
        DecisionOption(id: 'renew-quarter', label: LocalizedText('先续订一个季度', 'Renew one quarter'), hint: LocalizedText('单价高 12%', '12% higher unit price')),
        DecisionOption(id: 'switch', label: LocalizedText('不续订，迁移到 Beta', 'Do not renew — migrate to Beta'), hint: LocalizedText('需 3 周迁移', 'Needs 3 weeks')),
      ],
    ));

    _humanActions.add(const HumanActionRecord(
      id: 'ha-acme',
      eventId: 'ev-acme',
      title: LocalizedText('确认 Acme 续约条款', 'Confirm Acme renewal terms'),
      instructions: LocalizedText(
        '与 Acme 客户经理电话确认第 7.2 条数据驻留与违约金上限，并把结论写入回执。',
        'Call the Acme account manager to confirm §7.2 data residency and the liability cap, then write the result in the receipt.',
      ),
      botId: 'bot-ops',
      knowledge: <KnowledgeDoc>[
        KnowledgeDoc(
          id: 'kd-1',
          title: LocalizedText('Acme 合同修订.docx', 'Acme contract redline.docx'),
          body: LocalizedText('第 7.2 条：客户数据须存储于中国大陆境内；违约金上限为年费的 100%。',
              '§7.2: customer data must stay in mainland China; liability cap is 100% of annual fees.'),
        ),
        KnowledgeDoc(
          id: 'kd-2',
          title: LocalizedText('续约报价单', 'Renewal quote'),
          body: LocalizedText('年度续约价 ¥86,400，上涨 8%，含 SSO 与 SLA 99.9%。',
              'Annual renewal ¥86,400 (+8%), includes SSO and a 99.9% SLA.'),
        ),
        KnowledgeDoc(
          id: 'kd-3',
          title: LocalizedText('通话话术', 'Call script'),
          body: LocalizedText('先确认数据驻留，再谈违约金上限，最后确认生效日期。',
              'Confirm data residency first, then the liability cap, then the effective date.'),
        ),
      ],
    ));
    _humanActions.add(const HumanActionRecord(
      id: 'ha-handover',
      eventId: 'ev-overdue-2',
      title: LocalizedText('签收云电脑交付清单', 'Sign off cloud computer handover'),
      instructions: LocalizedText('核对交付清单中的 6 项配置后签收。', 'Check the 6 configuration items, then sign off.'),
      botId: 'bot-engineer',
      knowledge: <KnowledgeDoc>[
        KnowledgeDoc(
          id: 'kd-4',
          title: LocalizedText('交付清单', 'Handover checklist'),
          body: LocalizedText('镜像版本、磁盘、网络白名单、VNC、备份策略、监控告警。',
              'Image version, disk, network allow-list, VNC, backup policy, monitoring.'),
        ),
      ],
    ));

    _pluginWork.addAll(<PluginWorkItem>[
      PluginWorkItem(
        id: 'pw-feishu',
        plugin: const LocalizedText('飞书', 'Feishu'),
        title: const LocalizedText('产品周会群：3 条新消息待确认', 'Product weekly group: 3 new messages'),
        revision: 3,
        acknowledgedRevision: 2,
        attention: 'question',
        state: 'working',
        history: <LocalizedText>[
          const LocalizedText('r1 · 同步会议纪要到资料库', 'r1 · synced meeting notes to Library'),
          const LocalizedText('r2 · 回复了 2 条提问', 'r2 · answered 2 questions'),
          const LocalizedText('r3 · 新增 3 条消息，等待你确认', 'r3 · 3 new messages awaiting you'),
        ],
        updatedAt: at(0, 9, 12),
      ),
      PluginWorkItem(
        id: 'pw-github',
        plugin: const LocalizedText.same('GitHub'),
        title: const LocalizedText('PR #482 评审意见已更新', 'PR #482 review updated'),
        revision: 2,
        acknowledgedRevision: 1,
        attention: 'question',
        state: 'working',
        history: <LocalizedText>[
          const LocalizedText('r1 · 提交了 5 条评审意见', 'r1 · left 5 review comments'),
          const LocalizedText('r2 · 作者已修复 4 条', 'r2 · author fixed 4 of them'),
        ],
        updatedAt: at(-1, 17, 40),
      ),
    ]);

    _delegations.addAll(<DelegationRecord>[
      DelegationRecord(
        id: 'dl-incoming',
        title: '整理华南区渠道报价',
        counterpart: '王敏 · 销售部',
        detail: '汇总 5 家渠道商最新报价并标注差异。',
        direction: DelegationDirection.incoming,
        status: DelegationStatus.pending,
        createdAt: at(-1, 15),
      ),
      DelegationRecord(
        id: 'dl-outgoing',
        title: '安全合规自查清单',
        counterpart: '李雷 · 安全部',
        detail: '按 ISO 27001 附录 A 完成自查。',
        direction: DelegationDirection.outgoing,
        status: DelegationStatus.inProgress,
        createdAt: at(-3, 10),
        progress: const <String>['已完成 A.5–A.8 共 4 章'],
      ),
    ]);

    _templates.addAll(const <EnterpriseTemplate>[
      EnterpriseTemplate(
        id: 'tpl-contract',
        name: LocalizedText('合同审阅官', 'Contract Reviewer'),
        description: LocalizedText('按企业法务规范逐条审阅合同并标注风险。', 'Reviews contracts clause by clause against company policy.'),
        avatar: BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.square),
        version: 3,
        remoteVersion: 4,
        publisher: LocalizedText('法务部', 'Legal'),
      ),
      EnterpriseTemplate(
        id: 'tpl-sales',
        name: LocalizedText('销售助理', 'Sales Assistant'),
        description: LocalizedText('跟进线索、生成报价与客户纪要。', 'Follows up leads, drafts quotes and call notes.'),
        avatar: BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.round),
        version: 2,
        remoteVersion: 2,
        publisher: LocalizedText('销售部', 'Sales'),
      ),
      EnterpriseTemplate(
        id: 'tpl-finance',
        name: LocalizedText('财务审计员', 'Finance Auditor'),
        description: LocalizedText('访问财务系统，需要管理员授权。', 'Accesses finance systems — admin approval required.'),
        avatar: BotAvatarSpec(BotAvatarColor.amber, BotAvatarShape.capsule),
        version: 1,
        remoteVersion: 1,
        restricted: true,
        publisher: LocalizedText('财务部', 'Finance'),
      ),
    ]);
  }

  static List<TranscriptEntry> _sampleTranscript(DateTime Function(int, int, [int]) at, LocalizedText title) {
    const steps = <LocalizedText>[
      LocalizedText('读取目标与验收标准', 'Read goal and acceptance criteria'),
      LocalizedText('检索资料库中的相关文档', 'Searched related library documents'),
      LocalizedText('调用浏览器打开 3 个页面', 'Opened 3 pages in the browser'),
      LocalizedText('整理要点并生成表格', 'Summarised findings into a table'),
      LocalizedText('自检：发现 1 处数据缺少来源', 'Self-check: 1 figure missing a source'),
      LocalizedText('补充来源链接', 'Added the missing source link'),
      LocalizedText('生成交付物草稿', 'Generated the deliverable draft'),
      LocalizedText('运行端到端测试 12/18 通过', 'E2E tests 12/18 passing'),
      LocalizedText('修复 2 个失败用例', 'Fixed 2 failing cases'),
      LocalizedText('重新运行测试', 'Re-ran the tests'),
      LocalizedText('更新进度到目标', 'Updated goal progress'),
      LocalizedText('等待下一步', 'Waiting for the next step'),
    ];
    return <TranscriptEntry>[
      TranscriptEntry(at: at(-1, 9), text: LocalizedText('开始：${title.zh}', 'Started: ${title.en}'), kind: TranscriptKind.system),
      for (var i = 0; i < steps.length; i++)
        TranscriptEntry(at: at(-1, 9 + i ~/ 2, (i % 2) * 30), text: steps[i], kind: i == 2 ? TranscriptKind.tool : TranscriptKind.bot),
    ];
  }
}

/// Error raised by write actions. Screens show [message] and keep input.
@immutable
class OutcomeActionException implements Exception {
  const OutcomeActionException(this.status, this.message);

  final int status;
  final LocalizedText message;

  @override
  String toString() => 'OutcomeActionException($status, ${message.en})';
}

// -----------------------------------------------------------------------------
// Models
// -----------------------------------------------------------------------------

enum PostponeOption { tomorrow, inThreeDays, nextWeek, nextMonth }

extension PostponeOptionX on PostponeOption {
  LocalizedText get label {
    switch (this) {
      case PostponeOption.tomorrow:
        return const LocalizedText('明天', 'Tomorrow');
      case PostponeOption.inThreeDays:
        return const LocalizedText('3 天后', 'In 3 days');
      case PostponeOption.nextWeek:
        return const LocalizedText('下周', 'Next week');
      case PostponeOption.nextMonth:
        return const LocalizedText('下月', 'Next month');
    }
  }

  /// Candidate due date relative to [now], keeping the original time of day.
  DateTime apply(DateTime now, DateTime currentDue) {
    final h = currentDue.hour;
    final m = currentDue.minute;
    switch (this) {
      case PostponeOption.tomorrow:
        return DateTime(now.year, now.month, now.day + 1, h, m);
      case PostponeOption.inThreeDays:
        return DateTime(now.year, now.month, now.day + 3, h, m);
      case PostponeOption.nextWeek:
        final daysToMonday = 8 - now.weekday;
        return DateTime(now.year, now.month, now.day + daysToMonday, h, m);
      case PostponeOption.nextMonth:
        final lastDayNextMonth = DateTime(now.year, now.month + 2, 0).day;
        final clampedDay = now.day > lastDayNextMonth ? lastDayNextMonth : now.day;
        return DateTime(now.year, now.month + 1, clampedDay, h, m);
    }
  }
}

@immutable
class TodoEntry {
  const TodoEntry({
    required this.id,
    required this.title,
    required this.due,
    this.done = false,
    this.serverRevision = 1,
  });

  final String id;
  final LocalizedText title;
  final DateTime due;
  final bool done;
  final int serverRevision;

  TodoEntry copyWith({DateTime? due, bool? done, int? serverRevision}) => TodoEntry(
        id: id,
        title: title,
        due: due ?? this.due,
        done: done ?? this.done,
        serverRevision: serverRevision ?? this.serverRevision,
      );
}

enum OutcomePhase { planning, awaitingApproval, approved, running, waiting, awaitingAcceptance, accepted, cancelled }

enum OutcomeOrigin { planner, intake, todo }

extension OutcomePhaseX on OutcomePhase {
  LocalizedText get label {
    switch (this) {
      case OutcomePhase.planning:
        return const LocalizedText('规划中', 'Planning');
      case OutcomePhase.awaitingApproval:
        return const LocalizedText('待批准', 'Awaiting approval');
      case OutcomePhase.approved:
        return const LocalizedText('已批准', 'Approved');
      case OutcomePhase.running:
        return const LocalizedText('执行中', 'Running');
      case OutcomePhase.waiting:
        return const LocalizedText('等待外部', 'Waiting');
      case OutcomePhase.awaitingAcceptance:
        return const LocalizedText('待验收', 'Awaiting review');
      case OutcomePhase.accepted:
        return const LocalizedText('已验收', 'Accepted');
      case OutcomePhase.cancelled:
        return const LocalizedText('已取消', 'Cancelled');
    }
  }

  StatusTone get tone {
    switch (this) {
      case OutcomePhase.awaitingApproval:
        return StatusTone.pendingApproval;
      case OutcomePhase.awaitingAcceptance:
        return StatusTone.pendingAcceptance;
      case OutcomePhase.accepted:
      case OutcomePhase.approved:
        return StatusTone.success;
      case OutcomePhase.cancelled:
        return StatusTone.overdue;
      case OutcomePhase.planning:
      case OutcomePhase.running:
      case OutcomePhase.waiting:
        return StatusTone.neutral;
    }
  }
}

@immutable
class ContractRevision {
  const ContractRevision({required this.number, required this.summary, required this.clauses});

  final int number;
  final LocalizedText summary;
  final List<LocalizedText> clauses;
}

/// Five-level credibility ladder used by the evidence review.
enum CredibilityLevel { verified, sourced, selfChecked, inferred, unverified }

extension CredibilityLevelX on CredibilityLevel {
  int get stars => 5 - index;

  LocalizedText get label {
    switch (this) {
      case CredibilityLevel.verified:
        return const LocalizedText('已验证', 'Verified');
      case CredibilityLevel.sourced:
        return const LocalizedText('有来源', 'Sourced');
      case CredibilityLevel.selfChecked:
        return const LocalizedText('自检通过', 'Self-checked');
      case CredibilityLevel.inferred:
        return const LocalizedText('推断', 'Inferred');
      case CredibilityLevel.unverified:
        return const LocalizedText('未核实', 'Unverified');
    }
  }

  StatusTone get tone {
    switch (this) {
      case CredibilityLevel.verified:
      case CredibilityLevel.sourced:
        return StatusTone.success;
      case CredibilityLevel.selfChecked:
        return StatusTone.pendingApproval;
      case CredibilityLevel.inferred:
        return StatusTone.pendingDecision;
      case CredibilityLevel.unverified:
        return StatusTone.overdue;
    }
  }
}

@immutable
class EvidenceItem {
  const EvidenceItem({
    required this.id,
    required this.title,
    required this.level,
    required this.note,
    this.adopted = false,
    this.criterionId,
  });

  final String id;
  final LocalizedText title;
  final CredibilityLevel level;
  final LocalizedText note;
  final bool adopted;
  final String? criterionId;

  EvidenceItem copyWith({bool? adopted}) => EvidenceItem(
        id: id,
        title: title,
        level: level,
        note: note,
        adopted: adopted ?? this.adopted,
        criterionId: criterionId,
      );
}

@immutable
class OutcomeCriterionRecord {
  const OutcomeCriterionRecord({
    required this.id,
    required this.statement,
    this.required = true,
    this.verificationMethod,
    this.latestResult,
    this.evidenceIds = const <String>[],
    this.missingEvidence = false,
  });

  final String id;
  final String statement;
  final bool required;
  final String? verificationMethod;
  final String? latestResult;
  final List<String> evidenceIds;
  final bool missingEvidence;
}

@immutable
class OutcomeOutputRecord {
  const OutcomeOutputRecord({
    required this.id,
    required this.title,
    this.workItemId,
    this.content,
    this.assetSha256,
  });

  final String id;
  final String title;
  final String? workItemId;
  final String? content;
  final String? assetSha256;
}

@immutable
class OutcomePlannerTurn {
  const OutcomePlannerTurn({
    required this.id,
    required this.sequence,
    required this.purpose,
    required this.status,
    this.prompt,
    this.summary,
    this.createdAt,
  });

  final String id;
  final int sequence;
  final String purpose;
  final String status;
  final String? prompt;
  final String? summary;
  final DateTime? createdAt;
}

@immutable
class WorkItemRecord {
  const WorkItemRecord({
    required this.id,
    required this.outcomeId,
    required this.title,
    required this.executorType,
    required this.status,
    required this.summary,
    this.dueAt,
    this.displayState,
    this.botId,
    this.scheduledAt,
    this.instructions,
    this.prerequisites = const <String>[],
    this.pendingReceiptId,
    this.receipt,
  });

  final String id;
  final String outcomeId;
  final LocalizedText title;
  final String executorType;
  final String status;
  final LocalizedText summary;
  final DateTime? dueAt;
  final String? displayState;
  final String? botId;
  final DateTime? scheduledAt;
  final String? instructions;
  final List<String> prerequisites;
  final String? pendingReceiptId;
  final String? receipt;

  bool get isHuman => executorType == 'human';

  WorkItemRecord copyWith({
    String? status,
    String? displayState,
    String? pendingReceiptId,
    String? receipt,
    DateTime? scheduledAt,
  }) =>
      WorkItemRecord(
        id: id,
        outcomeId: outcomeId,
        title: title,
        executorType: executorType,
        status: status ?? this.status,
        summary: summary,
        dueAt: dueAt,
        displayState: displayState ?? this.displayState,
        botId: botId,
        scheduledAt: scheduledAt ?? this.scheduledAt,
        instructions: instructions,
        prerequisites: prerequisites,
        pendingReceiptId: pendingReceiptId ?? this.pendingReceiptId,
        receipt: receipt ?? this.receipt,
      );
}

enum TranscriptKind { system, bot, tool, user }

@immutable
class TranscriptEntry {
  const TranscriptEntry({required this.at, required this.text, required this.kind});

  final DateTime at;
  final LocalizedText text;
  final TranscriptKind kind;
}

@immutable
class OutcomeRecord {
  const OutcomeRecord({
    required this.id,
    required this.title,
    required this.botId,
    required this.phase,
    required this.origin,
    this.due,
    required this.stepsDone,
    required this.stepsTotal,
    required this.revisions,
    this.needsMeId,
    this.statusLine,
    this.approvedRevision,
    this.revising = false,
    this.serverRevision = 1,
    this.contractRevision = 1,
    this.prereviewTurnId,
    this.workItems = const <WorkItemRecord>[],
    this.transcript = const <TranscriptEntry>[],
    this.evidence = const <EvidenceItem>[],
    this.budget,
    this.acceptanceNote,
    this.reworkCount = 0,
    this.attachmentName,
    this.kind = 'standard',
    this.rawStatus = 'running',
    this.dueAtRaw,
    this.scheduledAt,
    this.scheduledAtRaw,
    this.updatedAt,
    this.acceptedAt,
    this.summary,
    this.urgency,
    this.parentOutcomeId,
    this.triageStatus,
    this.currentContractRevision = 0,
    this.pendingContractRevision,
    this.contractRevisionStatus,
    this.planningActive = false,
    this.planningFailed = false,
    this.actionableHumanCount,
    this.tags = const <String>[],
    this.description,
    this.criteria = const <OutcomeCriterionRecord>[],
    this.outputs = const <OutcomeOutputRecord>[],
    this.decisions = const <DecisionRecord>[],
    this.plannerTurns = const <OutcomePlannerTurn>[],
    this.isDetailSnapshot = false,
  });

  final String id;
  final LocalizedText title;
  final String botId;
  final OutcomePhase phase;
  final OutcomeOrigin origin;
  final DateTime? due;
  final int stepsDone;
  final int stepsTotal;
  final List<ContractRevision> revisions;
  final String? needsMeId;
  final LocalizedText? statusLine;
  final int? approvedRevision;
  final bool revising;
  final int serverRevision;
  final int contractRevision;
  final String? prereviewTurnId;
  final List<WorkItemRecord> workItems;
  final List<TranscriptEntry> transcript;
  final List<EvidenceItem> evidence;
  final String? budget;
  final String? acceptanceNote;
  final int reworkCount;
  final String? attachmentName;
  final String kind;
  final String rawStatus;
  final String? dueAtRaw;
  final DateTime? scheduledAt;
  final String? scheduledAtRaw;
  final DateTime? updatedAt;
  final DateTime? acceptedAt;
  final String? summary;
  final String? urgency;
  final String? parentOutcomeId;
  final String? triageStatus;
  final int currentContractRevision;
  final int? pendingContractRevision;
  final String? contractRevisionStatus;
  final bool planningActive;
  final bool planningFailed;
  final int? actionableHumanCount;
  final List<String> tags;
  final String? description;
  final List<OutcomeCriterionRecord> criteria;
  final List<OutcomeOutputRecord> outputs;
  final List<DecisionRecord> decisions;
  final List<OutcomePlannerTurn> plannerTurns;
  final bool isDetailSnapshot;

  ContractRevision get latestRevision => revisions.last;
  ContractRevision? get previousRevision => revisions.length > 1 ? revisions[revisions.length - 2] : null;

  OutcomeRecord copyWith({
    OutcomePhase? phase,
    String? needsMeId,
    int? approvedRevision,
    bool? revising,
    int? serverRevision,
    int? contractRevision,
    String? prereviewTurnId,
    List<ContractRevision>? revisions,
    List<WorkItemRecord>? workItems,
    List<TranscriptEntry>? transcript,
    List<EvidenceItem>? evidence,
    String? acceptanceNote,
    int? reworkCount,
    String? rawStatus,
    DateTime? due,
    String? dueAtRaw,
    String? description,
    List<OutcomeCriterionRecord>? criteria,
    List<OutcomeOutputRecord>? outputs,
    List<DecisionRecord>? decisions,
    List<OutcomePlannerTurn>? plannerTurns,
    bool? isDetailSnapshot,
  }) {
    return OutcomeRecord(
      id: id,
      title: title,
      botId: botId,
      phase: phase ?? this.phase,
      origin: origin,
      due: due ?? this.due,
      stepsDone: stepsDone,
      stepsTotal: stepsTotal,
      revisions: revisions ?? this.revisions,
      needsMeId: needsMeId ?? this.needsMeId,
      statusLine: statusLine,
      approvedRevision: approvedRevision ?? this.approvedRevision,
      revising: revising ?? this.revising,
      serverRevision: serverRevision ?? this.serverRevision,
      contractRevision: contractRevision ?? this.contractRevision,
      prereviewTurnId: prereviewTurnId ?? this.prereviewTurnId,
      workItems: workItems ?? this.workItems,
      transcript: transcript ?? this.transcript,
      evidence: evidence ?? this.evidence,
      budget: budget,
      acceptanceNote: acceptanceNote ?? this.acceptanceNote,
      reworkCount: reworkCount ?? this.reworkCount,
      attachmentName: attachmentName,
      kind: kind,
      rawStatus: rawStatus ?? this.rawStatus,
      dueAtRaw: dueAtRaw ?? this.dueAtRaw,
      scheduledAt: scheduledAt,
      scheduledAtRaw: scheduledAtRaw,
      updatedAt: updatedAt,
      acceptedAt: acceptedAt,
      summary: summary,
      urgency: urgency,
      parentOutcomeId: parentOutcomeId,
      triageStatus: triageStatus,
      currentContractRevision: currentContractRevision,
      pendingContractRevision: pendingContractRevision,
      contractRevisionStatus: contractRevisionStatus,
      planningActive: planningActive,
      planningFailed: planningFailed,
      actionableHumanCount: actionableHumanCount,
      tags: tags,
      description: description ?? this.description,
      criteria: criteria ?? this.criteria,
      outputs: outputs ?? this.outputs,
      decisions: decisions ?? this.decisions,
      plannerTurns: plannerTurns ?? this.plannerTurns,
      isDetailSnapshot: isDetailSnapshot ?? this.isDetailSnapshot,
    );
  }
}

enum IntakeKind { outcome, todo }

class IntakeItem {
  IntakeItem({required this.id, required this.title, required this.kind, this.attachmentName, this.included = true});

  final String id;
  final String title;
  IntakeKind kind;
  final String? attachmentName;
  bool included;
}

class IntakeDraft {
  IntakeDraft({required this.key, required this.items});

  final String key;
  final List<IntakeItem> items;
}

enum DecisionStatus { open, resolved, withdrawn }

@immutable
class DecisionOption {
  const DecisionOption({required this.id, required this.label, this.hint});

  final String id;
  final LocalizedText label;
  final LocalizedText? hint;
}

@immutable
class DecisionRecord {
  const DecisionRecord({
    required this.id,
    required this.title,
    required this.context,
    required this.options,
    this.needsMeId,
    this.outcomeId,
    this.expectedContractRevision = 1,
    this.botId,
    this.status = DecisionStatus.open,
    this.chosenOptionId,
    this.rationale,
  });

  final String id;
  final LocalizedText title;
  final LocalizedText context;
  final List<DecisionOption> options;
  final String? needsMeId;
  final String? outcomeId;
  final int expectedContractRevision;
  final String? botId;
  final DecisionStatus status;
  final String? chosenOptionId;
  final String? rationale;

  DecisionRecord copyWith({DecisionStatus? status, String? chosenOptionId, String? rationale}) => DecisionRecord(
        id: id,
        title: title,
        context: context,
        options: options,
        needsMeId: needsMeId,
        outcomeId: outcomeId,
        expectedContractRevision: expectedContractRevision,
        botId: botId,
        status: status ?? this.status,
        chosenOptionId: chosenOptionId ?? this.chosenOptionId,
        rationale: rationale ?? this.rationale,
      );
}

enum HumanActionStatus { notStarted, inProgress, paused, submitted }

extension HumanActionStatusX on HumanActionStatus {
  LocalizedText get label {
    switch (this) {
      case HumanActionStatus.notStarted:
        return const LocalizedText('未开始', 'Not started');
      case HumanActionStatus.inProgress:
        return const LocalizedText('进行中', 'In progress');
      case HumanActionStatus.paused:
        return const LocalizedText('已暂停', 'Paused');
      case HumanActionStatus.submitted:
        return const LocalizedText('已提交回执', 'Receipt submitted');
    }
  }
}

@immutable
class KnowledgeDoc {
  const KnowledgeDoc({required this.id, required this.title, required this.body});

  final String id;
  final LocalizedText title;
  final LocalizedText body;
}

@immutable
class HumanActionRecord {
  const HumanActionRecord({
    required this.id,
    required this.title,
    required this.instructions,
    this.outcomeId,
    this.expectedContractRevision = 1,
    this.eventId,
    this.botId,
    this.status = HumanActionStatus.notStarted,
    this.receipt,
    this.knowledge = const <KnowledgeDoc>[],
    this.pendingReceiptId,
    this.rawStatus,
  });

  final String id;
  final LocalizedText title;
  final LocalizedText instructions;
  final String? outcomeId;
  final int expectedContractRevision;
  final String? eventId;
  final String? botId;
  final HumanActionStatus status;
  final String? receipt;
  final List<KnowledgeDoc> knowledge;
  final String? pendingReceiptId;
  final String? rawStatus;

  HumanActionRecord copyWith({
    HumanActionStatus? status,
    String? receipt,
    String? pendingReceiptId,
    String? rawStatus,
    bool clearPendingReceiptId = false,
  }) =>
      HumanActionRecord(
        id: id,
        title: title,
        instructions: instructions,
        outcomeId: outcomeId,
        expectedContractRevision: expectedContractRevision,
        eventId: eventId,
        botId: botId,
        status: status ?? this.status,
        receipt: receipt ?? this.receipt,
        knowledge: knowledge,
        pendingReceiptId: clearPendingReceiptId ? null : (pendingReceiptId ?? this.pendingReceiptId),
        rawStatus: rawStatus ?? this.rawStatus,
      );
}

@immutable
class PluginWorkItem {
  const PluginWorkItem({
    required this.id,
    required this.plugin,
    required this.title,
    required this.revision,
    required this.acknowledgedRevision,
    required this.history,
    required this.updatedAt,
    this.state = 'working',
    this.attention,
    this.needsMeVisible = true,
    this.detail,
    this.workspace,
    this.agentType,
    this.outcomeId,
    this.requestRunId,
    this.hasServerRevision = true,
  });

  final String id;
  final LocalizedText plugin;
  final LocalizedText title;
  final int revision;
  final int? acknowledgedRevision;
  final List<LocalizedText> history;
  final DateTime updatedAt;
  final String state;
  final String? attention;
  final bool needsMeVisible;
  final String? detail;
  final String? workspace;
  final String? agentType;
  final String? outcomeId;
  final String? requestRunId;
  final bool hasServerRevision;

  bool get acknowledged => acknowledgedRevision != null && acknowledgedRevision! >= revision;

  /// Matches desktop `PluginActivity.tsx` `needsAttention(item)`.
  bool get needsAttention =>
      attention != null &&
      attention!.isNotEmpty &&
      needsMeVisible &&
      (!hasServerRevision || revision != acknowledgedRevision);

  bool get isRunning => !needsAttention && state == 'working';

  bool get isCompleted =>
      !needsAttention && const <String>{'completed', 'ended', 'interrupted', 'failed'}.contains(state);

  PluginWorkItem copyWith({int? acknowledgedRevision}) => PluginWorkItem(
        id: id,
        plugin: plugin,
        title: title,
        revision: revision,
        acknowledgedRevision: acknowledgedRevision ?? this.acknowledgedRevision,
        history: history,
        updatedAt: updatedAt,
        state: state,
        attention: attention,
        needsMeVisible: needsMeVisible,
        detail: detail,
        workspace: workspace,
        agentType: agentType,
        outcomeId: outcomeId,
        requestRunId: requestRunId,
        hasServerRevision: hasServerRevision,
      );
}

enum DelegationDirection { incoming, outgoing }

enum DelegationStatus { pending, accepted, inProgress, completed, rejected, cancelled }

extension DelegationStatusX on DelegationStatus {
  LocalizedText get label {
    switch (this) {
      case DelegationStatus.pending:
        return const LocalizedText('待接受', 'Pending');
      case DelegationStatus.accepted:
        return const LocalizedText('已接受', 'Accepted');
      case DelegationStatus.inProgress:
        return const LocalizedText('进行中', 'In progress');
      case DelegationStatus.completed:
        return const LocalizedText('已完成', 'Completed');
      case DelegationStatus.rejected:
        return const LocalizedText('已拒绝', 'Rejected');
      case DelegationStatus.cancelled:
        return const LocalizedText('已取消', 'Cancelled');
    }
  }

  StatusTone get tone {
    switch (this) {
      case DelegationStatus.pending:
        return StatusTone.pendingDecision;
      case DelegationStatus.accepted:
      case DelegationStatus.inProgress:
        return StatusTone.pendingApproval;
      case DelegationStatus.completed:
        return StatusTone.success;
      case DelegationStatus.rejected:
      case DelegationStatus.cancelled:
        return StatusTone.neutral;
    }
  }
}

@immutable
class DelegationRecord {
  const DelegationRecord({
    required this.id,
    required this.title,
    required this.counterpart,
    required this.detail,
    required this.direction,
    required this.status,
    required this.createdAt,
    this.progress = const <String>[],
  });

  final String id;
  final String title;
  final String counterpart;
  final String detail;
  final DelegationDirection direction;
  final DelegationStatus status;
  final DateTime createdAt;
  final List<String> progress;

  DelegationRecord copyWith({DelegationStatus? status, List<String>? progress}) => DelegationRecord(
        id: id,
        title: title,
        counterpart: counterpart,
        detail: detail,
        direction: direction,
        status: status ?? this.status,
        createdAt: createdAt,
        progress: progress ?? this.progress,
      );
}

@immutable
class EnterpriseTemplate {
  const EnterpriseTemplate({
    required this.id,
    required this.name,
    required this.description,
    required this.avatar,
    required this.version,
    required this.remoteVersion,
    required this.publisher,
    this.restricted = false,
    this.instances = 0,
  });

  final String id;
  final LocalizedText name;
  final LocalizedText description;
  final BotAvatarSpec avatar;
  final int version;
  final int remoteVersion;
  final LocalizedText publisher;
  final bool restricted;
  final int instances;

  bool get hasUpdate => remoteVersion > version;

  EnterpriseTemplate copyWith({int? version, int? instances}) => EnterpriseTemplate(
        id: id,
        name: name,
        description: description,
        avatar: avatar,
        version: version ?? this.version,
        remoteVersion: remoteVersion,
        publisher: publisher,
        restricted: restricted,
        instances: instances ?? this.instances,
      );
}
