import 'dart:convert';

import 'package:flutter/foundation.dart';

import '../bridge/api.dart' as ffi;
import '../features/outcomes/outcomes_store.dart';
import '../l10n/app_strings.dart';
import '../state/app_state.dart';

// -----------------------------------------------------------------------------
// Activity Panel Live Models (`GET /api/v0/activity/panel*`)
// -----------------------------------------------------------------------------

@immutable
class ActivityBotSummary {
  const ActivityBotSummary({
    required this.botId,
    required this.name,
    required this.headlineStatus,
    required this.headlineText,
    required this.pendingApprovals,
    required this.waitingTasks,
    required this.runningCount,
  });

  final String botId;
  final String name;
  final String headlineStatus;
  final String headlineText;
  final int pendingApprovals;
  final int waitingTasks;
  final int runningCount;
}

@immutable
class ActivityTaskView {
  const ActivityTaskView({
    required this.id,
    required this.botId,
    required this.status,
    required this.title,
    required this.detail,
    required this.origin,
    required this.unresolved,
  });

  final String id;
  final String botId;
  final String status;
  final String title;
  final String detail;
  final String origin;
  final bool unresolved;
}

@immutable
class ActivityApprovalView {
  const ActivityApprovalView({
    required this.id,
    required this.kind,
    required this.status,
    required this.title,
    required this.preview,
  });

  final String id;
  final String kind;
  final String status;
  final String title;
  final String preview;
}

@immutable
class ActivityPanelSnapshot {
  const ActivityPanelSnapshot({
    this.pendingTotal = 0,
    this.pendingApprovals = 0,
    this.waitingTasks = 0,
    this.bots = const <ActivityBotSummary>[],
    this.tasks = const <ActivityTaskView>[],
    this.approvals = const <ActivityApprovalView>[],
  });

  final int pendingTotal;
  final int pendingApprovals;
  final int waitingTasks;
  final List<ActivityBotSummary> bots;
  final List<ActivityTaskView> tasks;
  final List<ActivityApprovalView> approvals;
}

// -----------------------------------------------------------------------------
// Live Outcome, Work Item, Decision Inbox & Activity Panel Gateway
// -----------------------------------------------------------------------------

/// Real-server gateway for Spec 006 Outcomes, Work Items, Decision Inbox,
/// Human Action Cards, Plugin Work, and Spec 004 Activity Panel.
class LiveOutcomeGateway {
  LiveOutcomeGateway({required this.controller});

  final AppController controller;
  int _reqCounter = 0;
  String? lastSyncError;

  String _nextClientRequestId(String prefix) {
    _reqCounter += 1;
    return 'mob-$prefix-${DateTime.now().microsecondsSinceEpoch}-$_reqCounter';
  }

  /// Syncs outcomes, todos, pending decision/acceptance/human inbox items,
  /// and plugin work items from the live server into [AppController] and
  /// [OutcomesStore].
  Future<void> syncWorkspace(OutcomesStore store) async {
    if (!controller.isLive) return;
    lastSyncError = null;
    store.setSyncError(null);

    await Future.wait<void>(<Future<void>>[
      _syncOutcomesAndTodos(store),
      _syncOutcomeInbox(store),
      _syncPluginWork(store),
    ]);
    store.setSyncError(lastSyncError);
  }

  Future<void> _syncOutcomesAndTodos(OutcomesStore store) async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/outcomes?limit=100');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['outcomes'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);

      final summaries = <OutcomeSummary>[];
      final records = <OutcomeRecord>[];
      final todos = <TodoEntry>[];
      final now = DateTime.now();
      final weekEnd = now.add(const Duration(days: 7));
      var inProgress = 0;
      var dueThisWeek = 0;
      var doneThisWeek = 0;

      for (final rawItem in list.whereType<Map>()) {
        final item = Map<String, dynamic>.from(rawItem);
        final id = (item['id'] ?? '').toString();
        if (id.isEmpty) continue;
        final kind = (item['kind'] ?? 'goal').toString().toLowerCase();
        final status = (item['status'] ?? 'draft').toString().toLowerCase();
        final title = (item['title'] ?? '未命名目标').toString();
        final dueDt = _parseDateTime(item['dueAt'] ?? item['due_at'] ?? item['scheduledAt'] ?? item['scheduled_at']);
        final revision = _asInt(item['revision']) ?? 1;
        final contractRev = _asInt(item['currentContractRevision'] ?? item['current_contract_revision']) ?? 1;
        final botId = (item['leadBotId'] ?? item['lead_bot_id'] ?? item['botId'] ?? item['bot_id'])?.toString();

        if (kind == 'todo') {
          final done = status == 'completed' || status == 'done' || status == 'closed' || status == 'cancelled';
          todos.add(
            TodoEntry(
              id: id,
              title: LocalizedText.same(title),
              due: dueDt ?? now.add(const Duration(hours: 8)),
              done: done,
              serverRevision: revision,
            ),
          );
          if (done) doneThisWeek++;
          continue;
        }

        final phase = _mapOutcomePhase(status);
        if (phase == OutcomePhase.running || phase == OutcomePhase.waiting || phase == OutcomePhase.approved) {
          inProgress++;
        }
        if (phase == OutcomePhase.accepted) {
          doneThisWeek++;
        }
        if (dueDt != null && !dueDt.isAfter(weekEnd) && phase != OutcomePhase.accepted && phase != OutcomePhase.cancelled) {
          dueThisWeek++;
        }

        final completedSteps = _asInt(item['completedSteps'] ?? item['completed_steps']) ?? 0;
        final totalSteps = (_asInt(item['totalSteps'] ?? item['total_steps']) ?? 1).clamp(1, 99);
        final summaryText = (item['summary'] ?? status).toString();

        summaries.add(
          OutcomeSummary(
            id: id,
            title: LocalizedText.same(title),
            status: LocalizedText.same(summaryText),
            stepsDone: completedSteps,
            stepsTotal: totalSteps,
            due: _formatShortDate(dueDt),
            botId: botId,
          ),
        );

        final existing = store.outcomeById(id);
        records.add(
          OutcomeRecord(
            id: id,
            title: LocalizedText.same(title),
            botId: botId ?? (controller.bots.isNotEmpty ? controller.bots.first.id : ''),
            phase: phase,
            origin: OutcomeOrigin.planner,
            due: dueDt ?? now.add(const Duration(days: 7)),
            stepsDone: completedSteps,
            stepsTotal: totalSteps,
            statusLine: LocalizedText.same(summaryText),
            serverRevision: revision,
            contractRevision: contractRev,
            approvedRevision: phase == OutcomePhase.approved || phase == OutcomePhase.running || phase == OutcomePhase.accepted
                ? contractRev
                : existing?.approvedRevision,
            revisions: existing?.revisions ??
                <ContractRevision>[
                  ContractRevision(
                    number: contractRev,
                    summary: LocalizedText.same(summaryText),
                    clauses: <LocalizedText>[LocalizedText.same(title)],
                  ),
                ],
            workItems: existing?.workItems ?? const <WorkItemRecord>[],
            transcript: existing?.transcript ?? const <TranscriptEntry>[],
            evidence: existing?.evidence ?? const <EvidenceItem>[],
          ),
        );
      }

      store.applyLiveOutcomes(records);
      store.applyLiveTodos(todos);
      controller.applyOutcomes(
        summaries,
        OutcomeStats(
          needsMe: controller.needsMeCount + todos.where((t) => !t.done).length,
          inProgress: inProgress,
          dueThisWeek: dueThisWeek,
          doneThisWeek: doneThisWeek,
        ),
      );
    } catch (err) {
      lastSyncError = err.toString();
      store.setSyncError(lastSyncError);
      debugPrint('[LiveOutcomeGateway] _syncOutcomesAndTodos failed: $err');
    }
  }

  Future<void> _syncOutcomeInbox(OutcomesStore store) async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/outcome-inbox?status=pending&limit=50');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['items'] as List? ?? decoded['entries'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);

      final decisions = <DecisionRecord>[];
      final humanActions = <HumanActionRecord>[];
      final inboxNeedsMe = <NeedsMeItem>[];

      for (final rawItem in list.whereType<Map>()) {
        final item = Map<String, dynamic>.from(rawItem);
        final category = (item['category'] ?? item['kind'] ?? '').toString().toLowerCase();
        final title = (item['title'] ?? item['outcomeTitle'] ?? '待处理事项').toString();
        final summary = (item['summary'] ?? item['prompt'] ?? item['outcomeTitle'] ?? '').toString();
        final outcomeId = (item['outcomeId'] ?? item['outcome_id'])?.toString();
        final decisionId = (item['decisionId'] ?? item['decision_id'])?.toString();
        final workItemId = (item['workItemId'] ?? item['work_item_id'])?.toString();
        final contractRev = _asInt(item['contractRevision'] ?? item['contract_revision']) ?? 1;
        final botId = (item['botId'] ?? item['bot_id'])?.toString();

        if (category == 'decision_pending' || decisionId != null) {
          final id = decisionId ?? (item['id'] ?? '').toString();
          if (id.isEmpty) continue;
          final existing = store.decisionById(id);
          final opts = _parseDecisionOptions(item['options']) ?? existing?.options ?? const <DecisionOption>[];
          decisions.add(
            DecisionRecord(
              id: id,
              needsMeId: 'inbox-dec-$id',
              outcomeId: outcomeId,
              expectedContractRevision: contractRev,
              title: LocalizedText.same(title),
              context: LocalizedText.same(summary),
              botId: botId,
              options: opts,
              status: DecisionStatus.open,
            ),
          );
          inboxNeedsMe.add(
            NeedsMeItem(
              id: 'inbox-dec-$id',
              kind: NeedsMeKind.decision,
              title: LocalizedText.same(title),
              meta: LocalizedText.same(summary),
              botId: botId,
            ),
          );
        } else if (category == 'human_action_pending' || workItemId != null) {
          final wid = workItemId ?? (item['id'] ?? '').toString();
          if (wid.isEmpty) continue;
          humanActions.add(
            HumanActionRecord(
              id: wid,
              outcomeId: outcomeId,
              expectedContractRevision: contractRev,
              title: LocalizedText.same(title),
              instructions: LocalizedText.same(summary.isEmpty ? title : summary),
              botId: botId,
              status: _mapHumanStatus((item['status'] ?? 'pending').toString()),
            ),
          );
          inboxNeedsMe.add(
            NeedsMeItem(
              id: 'inbox-ha-$wid',
              kind: NeedsMeKind.todo,
              title: LocalizedText.same(title),
              meta: LocalizedText.same(summary),
              botId: botId,
            ),
          );
        } else if (category == 'acceptance_pending' && outcomeId != null) {
          inboxNeedsMe.add(
            NeedsMeItem(
              id: 'inbox-acc-$outcomeId',
              kind: NeedsMeKind.acceptance,
              title: LocalizedText.same(title),
              meta: LocalizedText.same(summary),
              botId: botId,
            ),
          );
          store.bindNeedsMeToOutcome(outcomeId, 'inbox-acc-$outcomeId');
        }
      }

      store.applyLiveDecisions(decisions);
      if (humanActions.isNotEmpty) {
        store.mergeLiveHumanActions(humanActions);
      }
      if (inboxNeedsMe.isNotEmpty) {
        final merged = <NeedsMeItem>[
          ...controller.needsMe.where((n) => !n.id.startsWith('inbox-')),
          ...inboxNeedsMe,
        ];
        controller.applyNeedsMe(merged);
      }
    } catch (err) {
      lastSyncError = err.toString();
      store.setSyncError(lastSyncError);
      debugPrint('[LiveOutcomeGateway] _syncOutcomeInbox failed: $err');
    }
  }

  Future<void> _syncPluginWork(OutcomesStore store) async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugin-work?includeAll=true');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['items'] as List? ?? decoded['work'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final items = <PluginWorkItem>[];
      for (final rawItem in list.whereType<Map>()) {
        final id = (rawItem['id'] ?? '').toString();
        if (id.isEmpty) continue;
        final rev = _asInt(rawItem['revision']) ?? 1;
        final ackRev = _asInt(rawItem['acknowledgedRevision'] ?? rawItem['acknowledged_revision']) ?? 0;
        final pluginName = (rawItem['pluginName'] ?? rawItem['pluginKey'] ?? rawItem['plugin'] ?? 'Plugin').toString();
        final title = (rawItem['title'] ?? rawItem['summary'] ?? pluginName).toString();
        final historyRaw = rawItem['history'] as List? ?? const <dynamic>[];
        final history = <LocalizedText>[
          for (final h in historyRaw)
            LocalizedText.same(h is Map ? (h['summary'] ?? h['text'] ?? h.toString()).toString() : h.toString()),
        ];
        items.add(
          PluginWorkItem(
            id: id,
            plugin: LocalizedText.same(pluginName),
            title: LocalizedText.same(title),
            revision: rev,
            acknowledgedRevision: ackRev,
            history: history,
            updatedAt: _parseDateTime(rawItem['updatedAt'] ?? rawItem['updated_at']) ?? DateTime.now(),
          ),
        );
      }
      store.applyLivePluginWork(items);
    } catch (err) {
      debugPrint('[LiveOutcomeGateway] _syncPluginWork failed: $err');
    }
  }

  /// Hydrates a single outcome's full contract revisions, criteria, evidence,
  /// and work items (`GET /api/v0/outcomes/{id}` + `GET /api/v0/outcomes/{id}/work-items`).
  Future<OutcomeRecord?> loadOutcomeDetail(OutcomesStore store, String outcomeId) async {
    if (!controller.isLive) return store.outcomeById(outcomeId);
    try {
      final results = await Future.wait<String>(<Future<String>>[
        ffi.apiRequest(method: 'GET', apiPath: '/api/v0/outcomes/$outcomeId'),
        ffi.apiRequest(method: 'GET', apiPath: '/api/v0/outcomes/$outcomeId/work-items'),
      ]);

      final detailRoot = jsonDecode(results[0]);
      final detailMap = detailRoot is Map ? Map<String, dynamic>.from(detailRoot) : const <String, dynamic>{};
      final outcomeObj = detailMap['outcome'] is Map
          ? Map<String, dynamic>.from(detailMap['outcome'] as Map)
          : detailMap;

      final title = (outcomeObj['title'] ?? '目标').toString();
      final status = (outcomeObj['status'] ?? 'draft').toString().toLowerCase();
      final serverRev = _asInt(outcomeObj['revision']) ?? 1;
      final contractRev = _asInt(outcomeObj['currentContractRevision'] ?? outcomeObj['current_contract_revision']) ?? 1;
      final prereviewTurnId = (detailMap['prereviewTurnId'] ??
              detailMap['prereview_turn_id'] ??
              outcomeObj['prereviewTurnId'] ??
              outcomeObj['prereview_turn_id'])
          ?.toString();
      final botId = (outcomeObj['leadBotId'] ?? outcomeObj['lead_bot_id'] ?? outcomeObj['botId'])?.toString() ?? '';
      final dueDt = _parseDateTime(outcomeObj['dueAt'] ?? outcomeObj['due_at']) ?? DateTime.now().add(const Duration(days: 7));

      // Parse contract revisions
      final revRaw = detailMap['revisions'] as List? ??
          (detailMap['contractRevision'] != null ? <dynamic>[detailMap['contractRevision']] : const <dynamic>[]);
      final criteriaRaw = detailMap['criteria'] as List? ?? const <dynamic>[];
      final revisions = <ContractRevision>[];
      for (final r in revRaw.whereType<Map>()) {
        final num = _asInt(r['revision']) ?? 1;
        final summary = (r['changeSummary'] ?? r['summary'] ?? r['goal'] ?? '合同 v$num').toString();
        final clauses = <LocalizedText>[];
        if (r['goal'] is String && (r['goal'] as String).isNotEmpty) {
          clauses.add(LocalizedText.same(r['goal'] as String));
        }
        for (final c in criteriaRaw.whereType<Map>()) {
          final stmt = (c['statement'] ?? c['title'] ?? '').toString().trim();
          if (stmt.isNotEmpty) clauses.add(LocalizedText.same(stmt));
        }
        if (clauses.isEmpty) clauses.add(LocalizedText.same(title));
        revisions.add(ContractRevision(number: num, summary: LocalizedText.same(summary), clauses: clauses));
      }
      if (revisions.isEmpty) {
        revisions.add(
          ContractRevision(
            number: contractRev,
            summary: LocalizedText.same((outcomeObj['summary'] ?? title).toString()),
            clauses: <LocalizedText>[
              for (final c in criteriaRaw.whereType<Map>())
                if ((c['statement'] ?? '').toString().isNotEmpty) LocalizedText.same(c['statement'].toString()),
              if (criteriaRaw.isEmpty) LocalizedText.same(title),
            ],
          ),
        );
      }

      // Parse evidence
      final evidenceRaw = detailMap['evidence'] as List? ?? const <dynamic>[];
      final evidence = <EvidenceItem>[
        for (final ev in evidenceRaw.whereType<Map>())
          EvidenceItem(
            id: (ev['id'] ?? '').toString(),
            criterionId: (ev['criterionId'] ?? ev['criterion_id'])?.toString(),
            title: LocalizedText.same((ev['contentSummary'] ?? ev['sourceType'] ?? '证据').toString()),
            level: _mapCredibility((ev['credibility'] ?? 'self_checked').toString()),
            note: LocalizedText.same((ev['sourceRef'] ?? ev['sourceType'] ?? '').toString()),
          ),
      ];

      // Parse work items
      final wiRoot = jsonDecode(results[1]);
      final wiList = wiRoot is Map
          ? (wiRoot['workItems'] as List? ?? wiRoot['items'] as List? ?? const <dynamic>[])
          : (wiRoot is List ? wiRoot : const <dynamic>[]);
      final workItems = <WorkItemRecord>[];
      final humanActions = <HumanActionRecord>[];
      var doneCount = 0;
      for (final rawWi in wiList.whereType<Map>()) {
        final wi = Map<String, dynamic>.from(rawWi);
        final wid = (wi['id'] ?? '').toString();
        if (wid.isEmpty) continue;
        final wiTitle = (wi['title'] ?? wi['workKey'] ?? '工作项').toString();
        final wiStatus = (wi['status'] ?? 'pending').toString().toLowerCase();
        final execType = (wi['executorType'] ?? wi['executor_type'] ?? 'bot').toString().toLowerCase();
        final wiSummary = (wi['description'] ?? wi['statusReason'] ?? wi['summary'] ?? '').toString();
        if (wiStatus == 'completed' || wiStatus == 'done' || wiStatus == 'accepted') {
          doneCount++;
        }
        workItems.add(
          WorkItemRecord(
            id: wid,
            outcomeId: outcomeId,
            title: LocalizedText.same(wiTitle),
            executorType: execType,
            status: wiStatus,
            summary: LocalizedText.same(wiSummary),
            dueAt: _parseDateTime(wi['dueAt'] ?? wi['due_at'] ?? wi['scheduledAt']),
          ),
        );
        if (execType == 'human') {
          humanActions.add(
            HumanActionRecord(
              id: wid,
              outcomeId: outcomeId,
              expectedContractRevision: contractRev,
              title: LocalizedText.same(wiTitle),
              instructions: LocalizedText.same(wiSummary.isEmpty ? wiTitle : wiSummary),
              botId: botId,
              status: _mapHumanStatus(wiStatus),
            ),
          );
        }
      }

      if (humanActions.isNotEmpty) {
        store.mergeLiveHumanActions(humanActions);
      }

      final existing = store.outcomeById(outcomeId);
      final record = OutcomeRecord(
        id: outcomeId,
        needsMeId: existing?.needsMeId,
        title: LocalizedText.same(title),
        botId: botId,
        phase: _mapOutcomePhase(status),
        origin: OutcomeOrigin.planner,
        due: dueDt,
        stepsDone: doneCount,
        stepsTotal: workItems.isEmpty ? 1 : workItems.length,
        serverRevision: serverRev,
        contractRevision: contractRev,
        prereviewTurnId: (prereviewTurnId != null && prereviewTurnId.isNotEmpty)
            ? prereviewTurnId
            : existing?.prereviewTurnId,
        revisions: revisions,
        workItems: workItems,
        evidence: evidence,
        transcript: existing?.transcript ?? const <TranscriptEntry>[],
      );
      store.upsertLiveOutcome(record);
      return record;
    } catch (err) {
      lastSyncError = err.toString();
      store.setSyncError(lastSyncError);
      debugPrint('[LiveOutcomeGateway] loadOutcomeDetail($outcomeId) failed: $err');
      return store.outcomeById(outcomeId);
    }
  }

  /// Adopts a prereview verdict (`POST /api/v0/outcomes/{id}/reviews/adopt-prereview`)
  /// matching server `AdoptPrereviewRequest { expectedRevision, turnId, clientRequestId }`.
  Future<void> adoptPrereview(
    OutcomesStore store,
    String outcomeId,
    String evidenceId,
  ) async {
    var record = store.outcomeById(outcomeId);
    if (record == null || record.prereviewTurnId == null || record.prereviewTurnId!.isEmpty) {
      record = await loadOutcomeDetail(store, outcomeId);
    }
    final turnId = record?.prereviewTurnId;
    if (record == null || turnId == null || turnId.isEmpty) {
      throw StateError('No prereview turn available to adopt for this outcome');
    }
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/$outcomeId/reviews/adopt-prereview',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedRevision': record.serverRevision,
        'turnId': turnId,
        'clientRequestId': _nextClientRequestId('adopt'),
      }),
    );
    store.adoptEvidence(outcomeId, evidenceId);
    await loadOutcomeDetail(store, outcomeId);
  }

  /// Fetches execution transcript for a specific work item
  /// (`GET /api/v0/outcomes/{outcomeId}/work-items/{workItemId}/transcript`).
  Future<List<TranscriptEntry>> loadWorkItemTranscript(
    OutcomesStore store,
    String outcomeId,
    String workItemId,
  ) async {
    if (!controller.isLive) return store.outcomeById(outcomeId)?.transcript ?? const <TranscriptEntry>[];
    try {
      final raw = await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/v0/outcomes/$outcomeId/work-items/$workItemId/transcript?limit=50',
      );
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['entries'] as List? ?? decoded['items'] as List? ?? decoded['transcript'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final entries = <TranscriptEntry>[
        for (final e in list.whereType<Map>())
          TranscriptEntry(
            at: _parseDateTime(e['createdAt'] ?? e['created_at'] ?? e['at']) ?? DateTime.now(),
            text: LocalizedText.same((e['summary'] ?? e['content'] ?? e['text'] ?? e['kind'] ?? '').toString()),
            kind: _mapTranscriptKind((e['kind'] ?? e['role'] ?? 'bot').toString()),
          ),
      ];
      store.applyWorkItemTranscript(outcomeId, entries);
      return entries;
    } catch (err) {
      debugPrint('[LiveOutcomeGateway] loadWorkItemTranscript failed: $err');
      return const <TranscriptEntry>[];
    }
  }

  /// Submits smart intake to `POST /api/v0/outcomes/intake`.
  Future<void> submitIntake(OutcomesStore store, {required String text, String? botId}) async {
    final res = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/intake',
      bodyJson: jsonEncode(<String, Object?>{
        'text': text.trim(),
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        'clientRequestId': _nextClientRequestId('intake'),
      }),
    );
    debugPrint('[LiveOutcomeGateway] intake response len=${res.length}');
    await syncWorkspace(store);
  }

  Future<void> approveContract(OutcomesStore store, String outcomeId, int revision, {required int expectedRevision}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/$outcomeId/revisions/$revision/approve',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedRevision': expectedRevision,
        'confirmationText': 'approved',
        'clientRequestId': _nextClientRequestId('approve'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> startRun(OutcomesStore store, String outcomeId, {required int expectedRevision}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/$outcomeId/runs',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedRevision': expectedRevision,
        'clientRequestId': _nextClientRequestId('run'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> cancelRun(OutcomesStore store, String outcomeId, {String? reason}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/$outcomeId/cancel',
      bodyJson: jsonEncode(<String, Object?>{
        if (reason != null && reason.isNotEmpty) 'reason': reason,
        'clientRequestId': _nextClientRequestId('cancel'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> acceptOutcome(OutcomesStore store, String outcomeId, {required int expectedRevision, String? note}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/$outcomeId/acceptance',
      bodyJson: jsonEncode(<String, Object?>{
        'decision': 'approve',
        'expectedRevision': expectedRevision,
        if (note != null && note.isNotEmpty) 'reason': note,
        'clientRequestId': _nextClientRequestId('accept'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> requestRework(
    OutcomesStore store,
    String outcomeId, {
    required int expectedRevision,
    required String comment,
    List<String> criterionIds = const <String>[],
  }) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/$outcomeId/rework',
      bodyJson: jsonEncode(<String, Object?>{
        'criterionIds': criterionIds,
        'comment': comment.trim(),
        'expectedRevision': expectedRevision,
        'clientRequestId': _nextClientRequestId('rework'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> completeTodo(OutcomesStore store, TodoEntry todo) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${todo.id}/actions',
      bodyJson: jsonEncode(<String, Object?>{
        'action': 'complete',
        'expectedRevision': todo.serverRevision,
        'clientRequestId': _nextClientRequestId('todo-done'),
      }),
    );
    store.completeTodo(todo.id);
    await syncWorkspace(store);
  }

  Future<void> postponeTodo(OutcomesStore store, TodoEntry todo, DateTime nextDue) async {
    await ffi.apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/outcomes/${todo.id}/due',
      bodyJson: jsonEncode(<String, Object?>{
        'dueAt': nextDue.toUtc().toIso8601String(),
        'clientRequestId': _nextClientRequestId('todo-due'),
      }),
    );
    await syncWorkspace(store);
  }

  Future<void> convertTodo(OutcomesStore store, TodoEntry todo) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${todo.id}/convert',
      bodyJson: jsonEncode(<String, Object?>{
        'targetKind': 'standard',
        'expectedRevision': todo.serverRevision,
        'autoPlan': true,
        'clientRequestId': _nextClientRequestId('todo-convert'),
      }),
    );
    await syncWorkspace(store);
  }

  /// Presents a decision (`GET /api/v0/decisions/{id}`), returning full frozen options.
  Future<DecisionRecord?> presentDecision(OutcomesStore store, String decisionId) async {
    if (!controller.isLive) return store.decisionById(decisionId);
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/decisions/$decisionId');
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return store.decisionById(decisionId);
      final map = Map<String, dynamic>.from(decoded);
      final existing = store.decisionById(decisionId);
      final record = DecisionRecord(
        id: decisionId,
        needsMeId: existing?.needsMeId ?? 'inbox-dec-$decisionId',
        outcomeId: (map['outcomeId'] ?? map['outcome_id'] ?? existing?.outcomeId)?.toString(),
        expectedContractRevision: _asInt(map['contractRevision'] ?? map['contract_revision']) ??
            existing?.expectedContractRevision ??
            1,
        title: LocalizedText.same((map['title'] ?? map['question'] ?? existing?.title.zh ?? '决策').toString()),
        context: LocalizedText.same((map['summary'] ?? map['context'] ?? map['prompt'] ?? existing?.context.zh ?? '').toString()),
        botId: existing?.botId,
        options: _parseDecisionOptions(map['options']) ?? existing?.options ?? const <DecisionOption>[],
        status: _mapDecisionStatus((map['status'] ?? 'open').toString()),
        chosenOptionId: (map['resolvedOptionId'] ?? map['resolved_option_id'])?.toString(),
      );
      store.upsertLiveDecision(record);
      return record;
    } catch (err) {
      debugPrint('[LiveOutcomeGateway] presentDecision($decisionId) failed: $err');
      return store.decisionById(decisionId);
    }
  }

  Future<void> resolveDecision(
    OutcomesStore store,
    DecisionRecord decision, {
    String? optionId,
    String? customText,
  }) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/decisions/${decision.id}/resolve',
      bodyJson: jsonEncode(<String, Object?>{
        if (optionId != null && optionId.isNotEmpty) 'optionId': optionId,
        if (customText != null && customText.trim().isNotEmpty) 'customText': customText.trim(),
        'expectedContractRevision': decision.expectedContractRevision,
        'clientRequestId': _nextClientRequestId('dec-resolve'),
      }),
    );
    store.resolveDecision(decision.id, optionId ?? '', customText ?? '');
    await syncWorkspace(store);
  }

  Future<void> withdrawDecision(OutcomesStore store, DecisionRecord decision, {String? reason}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/decisions/${decision.id}/withdraw',
      bodyJson: jsonEncode(<String, Object?>{
        if (reason != null && reason.trim().isNotEmpty) 'reason': reason.trim(),
        'clientRequestId': _nextClientRequestId('dec-withdraw'),
      }),
    );
    store.withdrawDecision(decision.id, reason ?? '');
    await syncWorkspace(store);
  }

  Future<void> startHumanAction(OutcomesStore store, HumanActionRecord action) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/work-items/${action.id}/start',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedContractRevision': action.expectedContractRevision,
        'clientRequestId': _nextClientRequestId('ha-start'),
      }),
    );
    store.setHumanActionStatus(action.id, HumanActionStatus.inProgress);
  }

  Future<void> pauseHumanAction(OutcomesStore store, HumanActionRecord action, {String? reason}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/work-items/${action.id}/pause',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedContractRevision': action.expectedContractRevision,
        if (reason != null) 'reason': reason,
        'clientRequestId': _nextClientRequestId('ha-pause'),
      }),
    );
    store.setHumanActionStatus(action.id, HumanActionStatus.paused);
  }

  Future<void> submitHumanReceipt(OutcomesStore store, HumanActionRecord action, {required String text}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/work-items/${action.id}/receipts',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedContractRevision': action.expectedContractRevision,
        'text': text.trim(),
        'autoAccept': true,
        'clientRequestId': _nextClientRequestId('ha-receipt'),
      }),
    );
    store.setHumanActionStatus(action.id, HumanActionStatus.submitted, receipt: text.trim());
    await syncWorkspace(store);
  }

  Future<List<KnowledgeDoc>> searchOutcomeKnowledge(String outcomeId, String query) async {
    if (!controller.isLive || outcomeId.isEmpty) return const <KnowledgeDoc>[];
    try {
      final raw = await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/v0/outcomes/$outcomeId/knowledge/search?q=${Uri.encodeQueryComponent(query.trim())}&limit=20',
      );
      final decoded = jsonDecode(raw);
      final hits = decoded is Map
          ? (decoded['hits'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      return <KnowledgeDoc>[
        for (final h in hits.whereType<Map>())
          KnowledgeDoc(
            id: (h['reference'] ?? h['id'] ?? '').toString(),
            title: LocalizedText.same((h['title'] ?? h['reference'] ?? '').toString()),
            body: LocalizedText.same((h['snippet'] ?? h['content'] ?? '').toString()),
          ),
      ];
    } catch (err) {
      debugPrint('[LiveOutcomeGateway] searchOutcomeKnowledge failed: $err');
      return const <KnowledgeDoc>[];
    }
  }

  Future<void> acknowledgePluginWork(OutcomesStore store, PluginWorkItem work) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-work/${work.id}/acknowledge',
      bodyJson: jsonEncode(<String, Object?>{'revision': work.revision}),
    );
    store.acknowledgePluginWork(work.id);
  }

  // ---------------------------------------------------------------------------
  // Activity Panel (`GET /api/v0/activity/panel*`)
  // ---------------------------------------------------------------------------

  Future<ActivityPanelSnapshot> loadActivityPanel({String? botId}) async {
    if (!controller.isLive) {
      return const ActivityPanelSnapshot();
    }
    final overviewRaw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/activity/panel');
    final overview = jsonDecode(overviewRaw);
    final overviewMap = overview is Map ? Map<String, dynamic>.from(overview) : const <String, dynamic>{};
    final global = overviewMap['global'] is Map
        ? Map<String, dynamic>.from(overviewMap['global'] as Map)
        : const <String, dynamic>{};
    final botsRaw = (overviewMap['bots'] as List? ?? const <dynamic>[]).whereType<Map>();
    final bots = <ActivityBotSummary>[
      for (final b in botsRaw)
        ActivityBotSummary(
          botId: (b['botId'] ?? '').toString(),
          name: (b['name'] ?? '').toString(),
          headlineStatus: (b['headlineStatus'] ?? 'idle').toString(),
          headlineText: (b['headlineText'] ?? '').toString(),
          pendingApprovals: _asInt(b['pendingApprovals']) ?? 0,
          waitingTasks: _asInt(b['waitingTasks']) ?? 0,
          runningCount: _asInt(b['runningCount']) ?? 0,
        ),
    ];

    final tasks = <ActivityTaskView>[];
    final approvals = <ActivityApprovalView>[];
    final targetBotId = botId ?? (bots.isNotEmpty ? bots.first.botId : null);
    if (targetBotId != null && targetBotId.isNotEmpty) {
      try {
        final detailRaw = await ffi.apiRequest(
          method: 'GET',
          apiPath: '/api/v0/activity/panel/bots/$targetBotId',
        );
        final detail = jsonDecode(detailRaw);
        if (detail is Map) {
          for (final bucket in <Object?>[detail['today'], detail['earlier']]) {
            if (bucket is! List) continue;
            for (final t in bucket.whereType<Map>()) {
              final id = (t['id'] ?? '').toString();
              if (id.isEmpty) continue;
              tasks.add(
                ActivityTaskView(
                  id: id,
                  botId: (t['botId'] ?? targetBotId).toString(),
                  status: (t['status'] ?? 'idle').toString(),
                  title: (t['title'] ?? '任务').toString(),
                  detail: (t['detail'] ?? '').toString(),
                  origin: (t['origin'] ?? 'user').toString(),
                  unresolved: t['unresolved'] == true,
                ),
              );
            }
          }
          for (final a in (detail['approvals'] as List? ?? const <dynamic>[]).whereType<Map>()) {
            final id = (a['id'] ?? '').toString();
            if (id.isEmpty) continue;
            approvals.add(
              ActivityApprovalView(
                id: id,
                kind: (a['kind'] ?? 'approval').toString(),
                status: (a['status'] ?? 'pending').toString(),
                title: (a['title'] ?? '待审批').toString(),
                preview: (a['preview'] ?? '').toString(),
              ),
            );
          }
        }
      } catch (err) {
        debugPrint('[LiveOutcomeGateway] loadActivityPanel bot detail failed: $err');
      }
    }

    return ActivityPanelSnapshot(
      pendingTotal: _asInt(global['pendingTotal']) ?? 0,
      pendingApprovals: _asInt(global['pendingApprovals']) ?? 0,
      waitingTasks: _asInt(global['waitingTasks']) ?? 0,
      bots: bots,
      tasks: tasks,
      approvals: approvals,
    );
  }

  Future<void> dismissActivityTask(String taskId) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/activity/panel/tasks/$taskId/dismiss',
    );
  }

  Future<void> decideActivityApproval(String approvalId, {required bool approve}) async {
    final verb = approve ? 'approve' : 'reject';
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/activity/panel/approvals/$approvalId/$verb',
    );
  }

  // ---------------------------------------------------------------------------
  // Parsing Helpers
  // ---------------------------------------------------------------------------

  static int? _asInt(Object? v) => v is num ? v.toInt() : int.tryParse(v?.toString() ?? '');

  static DateTime? _parseDateTime(Object? raw) {
    if (raw == null) return null;
    return DateTime.tryParse(raw.toString())?.toLocal();
  }

  static LocalizedText _formatShortDate(DateTime? dt) {
    if (dt == null) return const LocalizedText('未设期限', 'No due date');
    return LocalizedText('${dt.month}月${dt.day}日', '${dt.month}/${dt.day}');
  }

  static OutcomePhase _mapOutcomePhase(String status) {
    switch (status) {
      case 'draft':
      case 'planning':
        return OutcomePhase.planning;
      case 'contract_review':
      case 'awaiting_approval':
        return OutcomePhase.awaitingApproval;
      case 'approved':
        return OutcomePhase.approved;
      case 'running':
      case 'in_progress':
        return OutcomePhase.running;
      case 'waiting':
      case 'blocked':
      case 'paused':
        return OutcomePhase.waiting;
      case 'awaiting_acceptance':
      case 'review':
      case 'review_pending':
        return OutcomePhase.awaitingAcceptance;
      case 'accepted':
      case 'completed':
      case 'done':
        return OutcomePhase.accepted;
      case 'cancelled':
      case 'closed':
        return OutcomePhase.cancelled;
      default:
        return OutcomePhase.running;
    }
  }

  static DecisionStatus _mapDecisionStatus(String status) {
    switch (status.toLowerCase()) {
      case 'resolved':
        return DecisionStatus.resolved;
      case 'withdrawn':
      case 'expired':
        return DecisionStatus.withdrawn;
      default:
        return DecisionStatus.open;
    }
  }

  static HumanActionStatus _mapHumanStatus(String status) {
    switch (status.toLowerCase()) {
      case 'running':
      case 'in_progress':
        return HumanActionStatus.inProgress;
      case 'paused':
        return HumanActionStatus.paused;
      case 'completed':
      case 'submitted':
      case 'accepted':
        return HumanActionStatus.submitted;
      default:
        return HumanActionStatus.notStarted;
    }
  }

  static CredibilityLevel _mapCredibility(String raw) {
    switch (raw.toLowerCase()) {
      case 'human_confirmed':
      case 'system_verified':
      case 'verified':
        return CredibilityLevel.verified;
      case 'tool_verified':
      case 'sourced':
        return CredibilityLevel.sourced;
      case 'self_checked':
      case 'agent_verified':
        return CredibilityLevel.selfChecked;
      case 'inferred':
        return CredibilityLevel.inferred;
      default:
        return CredibilityLevel.unverified;
    }
  }

  static TranscriptKind _mapTranscriptKind(String raw) {
    final s = raw.toLowerCase();
    if (s.contains('tool')) return TranscriptKind.tool;
    if (s.contains('user') || s.contains('human')) return TranscriptKind.user;
    if (s.contains('system')) return TranscriptKind.system;
    return TranscriptKind.bot;
  }

  static List<DecisionOption>? _parseDecisionOptions(Object? raw) {
    if (raw is! List) return null;
    final out = <DecisionOption>[];
    for (final entry in raw.whereType<Map>()) {
      final id = (entry['optionId'] ?? entry['option_id'] ?? entry['id'] ?? '').toString();
      final label = (entry['label'] ?? entry['title'] ?? id).toString();
      final hint = (entry['description'] ?? entry['hint'] ?? entry['resolutionEffect'])?.toString();
      if (id.isEmpty) continue;
      out.add(
        DecisionOption(
          id: id,
          label: LocalizedText.same(label),
          hint: hint != null && hint.isNotEmpty ? LocalizedText.same(hint) : null,
        ),
      );
    }
    return out;
  }
}
