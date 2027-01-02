import 'dart:convert';

import 'package:flutter/foundation.dart';

import '../bridge/api.dart' as ffi;
import '../features/outcomes/goal_model.dart';
import '../features/outcomes/outcomes_store.dart';
import '../l10n/app_strings.dart';
import '../state/app_state.dart';
import 'live_backend_service.dart';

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

typedef OutcomeApiRequestFn = Future<String> Function({
  required String method,
  required String apiPath,
  String? bodyJson,
});

// -----------------------------------------------------------------------------
// Live Outcome, Work Item, Decision Inbox & Activity Panel Gateway
// -----------------------------------------------------------------------------

/// Real-server gateway for Spec 006 Outcomes, Work Items, Decision Inbox,
/// Human Action Cards, Plugin Work, and Spec 004 Activity Panel.
class LiveOutcomeGateway {
  LiveOutcomeGateway({
    required this.controller,
    OutcomeApiRequestFn? request,
    Future<void> Function()? onRefreshWorkspace,
  })  : _request = request ?? ffi.apiRequest,
        _onRefreshWorkspace = onRefreshWorkspace;

  final AppController controller;
  final OutcomeApiRequestFn _request;
  final Future<void> Function()? _onRefreshWorkspace;
  int _reqCounter = 0;
  String? lastSyncError;

  String _nextClientRequestId(String prefix) {
    _reqCounter += 1;
    return 'mob-$prefix-${DateTime.now().microsecondsSinceEpoch}-$_reqCounter';
  }

  /// Syncs outcomes and plugin work via the single desktop-aligned pipeline so
  /// list and detail snapshots never diverge or overwrite each other with
  /// legacy defaults.
  Future<void> syncWorkspace(OutcomesStore store) async {
    if (!controller.isLive) return;
    lastSyncError = null;
    store.setSyncError(null);
    if (_onRefreshWorkspace != null) {
      await _onRefreshWorkspace();
      lastSyncError = store.syncError;
      return;
    }
    try {
      final rawItems = <Map>[];
      String? cursor;
      for (var page = 0; page < 50; page++) {
        final query = cursor == null || cursor.isEmpty
            ? 'includeArchived=true&limit=100'
            : 'includeArchived=true&limit=100&cursor=${Uri.encodeQueryComponent(cursor)}';
        final raw = await _request(method: 'GET', apiPath: '/api/v0/outcomes?$query');
        final decoded = jsonDecode(raw);
        final list = decoded is Map
            ? (decoded['items'] as List? ?? decoded['outcomes'] as List? ?? const <dynamic>[])
            : (decoded is List ? decoded : const <dynamic>[]);
        rawItems.addAll(list.whereType<Map>());
        final next = decoded is Map ? decoded['nextCursor']?.toString() : null;
        if (next == null || next.isEmpty) break;
        cursor = next;
      }
      final records = <OutcomeRecord>[
        for (final row in rawItems)
          (() {
            final id = (row['id'] ?? '').toString();
            final existing = id.isEmpty ? null : store.outcomeById(id);
            final rowRev = _asInt(row['revision']) ?? 1;
            final reusable = (existing != null && existing.serverRevision == rowRev) ? existing : null;
            return parseOutcomeRecordFromWire(row, existing: reusable);
          })(),
      ];
      List<PluginWorkItem> pluginWork = const <PluginWorkItem>[];
      if (!controller.enterpriseFailClosed) {
        try {
          final pwRaw = await _request(method: 'GET', apiPath: '/api/v0/plugin-work?includeAll=true');
          pluginWork = LiveBackendService.parsePluginWorkJson(pwRaw);
        } catch (_) {}
      }
      LiveBackendService.applyDesktopAlignedOutcomes(
        controller: controller,
        records: records,
        pluginWork: pluginWork,
      );
    } catch (err) {
      lastSyncError = err.toString();
      store.setSyncError(lastSyncError);
      debugPrint('[LiveOutcomeGateway] syncWorkspace failed: $err');
    }
  }

  /// Hydrates a single outcome's full contract revision, pending proposal,
  /// criteria, reviews, evidence, outputs, decisions, and work items
  /// (including pending human receipts), mirroring desktop `api-client.ts:getOutcome`.
  Future<OutcomeRecord?> loadOutcomeDetail(OutcomesStore store, String outcomeId) async {
    if (!controller.isLive) return store.outcomeById(outcomeId);
    final encodedId = Uri.encodeComponent(outcomeId);
    try {
      final rawDetail = await _request(method: 'GET', apiPath: '/api/v0/outcomes/$encodedId');
      final decoded = jsonDecode(rawDetail);
      if (decoded is! Map) return store.outcomeById(outcomeId);
      final detailMap = Map<String, dynamic>.from(decoded);
      final base = detailMap['outcome'] is Map
          ? Map<String, dynamic>.from(detailMap['outcome'] as Map)
          : detailMap;

      // Legacy server fallback: fetch newer proposal revision if omitted from detail.
      final revisionsCount = _asInt(base['revisionsCount']);
      final currentRevNum = (base['contractRevision'] is Map
              ? _asInt((base['contractRevision'] as Map)['revision'])
              : null) ??
          0;
      if (base['pendingContractRevision'] == null &&
          revisionsCount != null &&
          revisionsCount > currentRevNum) {
        try {
          final revRaw = await _request(
            method: 'GET',
            apiPath: '/api/v0/outcomes/$encodedId/revisions/$revisionsCount',
          );
          final revDecoded = jsonDecode(revRaw);
          if (revDecoded is Map && revDecoded['revision'] is Map) {
            final rev = Map<String, dynamic>.from(revDecoded['revision'] as Map);
            if (rev['status']?.toString() == 'pending_approval') {
              base['pendingContractRevision'] = rev['revision'];
              base['proposal'] = <String, Object?>{
                'id': rev['id'],
                'revision': rev['revision'],
                'status': rev['status'],
                'goalStatement': rev['goal_statement'] ?? rev['goalStatement'] ?? '',
                'deliverables': rev['deliverables'],
                'criteria': revDecoded['criteria'] ?? const <dynamic>[],
              };
            }
          }
        } catch (_) {}
      }

      final existing = store.outcomeById(outcomeId);
      var record = parseOutcomeRecordFromWire(base, existing: existing);

      // Hydrate pending human receipt details for submitted/review_pending human work items.
      final hydratedWorkItems = <WorkItemRecord>[];
      final humanActions = <HumanActionRecord>[];
      for (final wi in record.workItems) {
        var nextWi = wi;
        if (wi.isHuman &&
            (wi.status == 'submitted' || wi.status == 'review_pending') &&
            !wi.id.startsWith('plan:')) {
          try {
            final wiRaw = await _request(
              method: 'GET',
              apiPath: '/api/v0/work-items/${Uri.encodeComponent(wi.id)}',
            );
            final wiDecoded = jsonDecode(wiRaw);
            if (wiDecoded is Map) {
              final receipts = (wiDecoded['receipts'] as List? ?? const <dynamic>[])
                  .whereType<Map>()
                  .where((r) => r['status']?.toString() == 'submitted')
                  .toList()
                ..sort((a, b) => (_asInt(b['sequence']) ?? 0).compareTo(_asInt(a['sequence']) ?? 0));
              if (receipts.isNotEmpty) {
                final latest = receipts.first;
                final payload = latest['payload'] is Map ? latest['payload'] as Map : const <String, dynamic>{};
                final receiptText = (payload['text'] ?? payload['comment'])?.toString();
                nextWi = wi.copyWith(
                  pendingReceiptId: latest['id']?.toString(),
                  receipt: receiptText,
                );
              }
            }
          } catch (_) {}
        }
        hydratedWorkItems.add(nextWi);

        if (nextWi.isHuman && !nextWi.id.startsWith('plan:')) {
          humanActions.add(
            HumanActionRecord(
              id: nextWi.id,
              outcomeId: outcomeId,
              expectedContractRevision: record.currentContractRevision > 0
                  ? record.currentContractRevision
                  : record.contractRevision,
              title: nextWi.title,
              instructions: LocalizedText.same(
                (nextWi.instructions ?? nextWi.summary.zh).trim().isNotEmpty
                    ? (nextWi.instructions ?? nextWi.summary.zh).trim()
                    : nextWi.title.zh,
              ),
              botId: record.botId.isEmpty ? null : record.botId,
              status: _mapHumanStatus(nextWi.status),
              receipt: nextWi.receipt,
              pendingReceiptId: nextWi.pendingReceiptId,
              rawStatus: nextWi.status,
            ),
          );
        }
      }

      if (hydratedWorkItems.isNotEmpty) {
        record = record.copyWith(workItems: hydratedWorkItems);
      }
      if (humanActions.isNotEmpty) {
        store.mergeLiveHumanActions(humanActions);
      }
      for (final dec in record.decisions) {
        store.upsertLiveDecision(dec);
      }
      store.upsertLiveOutcome(record);
      return record;
    } catch (err) {
      lastSyncError = err.toString();
      store.setSyncError(lastSyncError);
      debugPrint('[LiveOutcomeGateway] loadOutcomeDetail($outcomeId) failed: $err');
      return store.outcomeById(outcomeId);
    }
  }

  /// Hydrates one human work item detail (`GET /api/v0/work-items/{wid}`),
  /// including its latest pending receipt so `HumanActionScreen` can be opened
  /// directly from Calendar or Notifications.
  Future<HumanActionRecord?> loadWorkItemDetail(OutcomesStore store, String workItemId) async {
    if (!controller.isLive) return store.humanActionById(workItemId);
    try {
      final raw = await _request(
        method: 'GET',
        apiPath: '/api/v0/work-items/${Uri.encodeComponent(workItemId)}',
      );
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return store.humanActionById(workItemId);
      final wi = decoded['workItem'] is Map
          ? Map<String, dynamic>.from(decoded['workItem'] as Map)
          : Map<String, dynamic>.from(decoded);
      final card = decoded['card'] is Map ? Map<String, dynamic>.from(decoded['card'] as Map) : null;
      final receipts = (decoded['receipts'] as List? ?? const <dynamic>[])
          .whereType<Map>()
          .toList()
        ..sort((a, b) => (_asInt(b['sequence']) ?? 0).compareTo(_asInt(a['sequence']) ?? 0));
      final pending = receipts.where((r) => r['status']?.toString() == 'submitted').firstOrNull;
      final latestReceipt = pending ?? receipts.firstOrNull;
      final payload = latestReceipt?['payload'] is Map ? latestReceipt!['payload'] as Map : const <String, dynamic>{};
      final existing = store.humanActionById(workItemId);
      final outcomeId = (wi['outcomeId'] ?? wi['outcome_id'] ?? existing?.outcomeId)?.toString();
      var outcome = (outcomeId == null || outcomeId.isEmpty) ? null : store.outcomeById(outcomeId);
      if (outcome == null && outcomeId != null && outcomeId.isNotEmpty) {
        outcome = await loadOutcomeDetail(store, outcomeId);
      }
      final rawStatus = (wi['status'] ?? existing?.rawStatus ?? 'pending').toString().toLowerCase();
      final title = (wi['title'] ?? card?['title'] ?? existing?.title.zh ?? '人工步骤').toString();
      final instructions = (card?['purpose'] ??
              card?['instructions'] ??
              wi['instructions'] ??
              wi['status_reason'] ??
              wi['statusReason'] ??
              existing?.instructions.zh ??
              title)
          .toString();

      final rec = HumanActionRecord(
        id: workItemId,
        outcomeId: outcomeId,
        expectedContractRevision: _asInt(wi['contractRevision'] ?? wi['contract_revision']) ??
            (outcome != null ? outcome.currentContractRevision : existing?.expectedContractRevision ?? 1),
        eventId: existing?.eventId,
        title: LocalizedText.same(title),
        instructions: LocalizedText.same(instructions),
        botId: (wi['botId'] ?? wi['bot_id'] ?? existing?.botId)?.toString(),
        status: _mapHumanStatus(rawStatus),
        receipt: (payload['text'] ?? payload['comment'] ?? existing?.receipt)?.toString(),
        pendingReceiptId: pending?['id']?.toString(),
        rawStatus: rawStatus,
        knowledge: existing?.knowledge ?? const <KnowledgeDoc>[],
      );
      store.mergeLiveHumanActions(<HumanActionRecord>[rec]);
      return rec;
    } catch (err) {
      debugPrint('[LiveOutcomeGateway] loadWorkItemDetail($workItemId) failed: $err');
      return store.humanActionById(workItemId);
    }
  }

  /// Loads planner conversation turns (`GET /api/v0/outcomes/{id}/thread`).
  Future<List<OutcomePlannerTurn>> loadOutcomeThread(OutcomesStore store, String outcomeId) async {
    if (!controller.isLive) return store.outcomeById(outcomeId)?.plannerTurns ?? const <OutcomePlannerTurn>[];
    try {
      final raw = await _request(
        method: 'GET',
        apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/thread',
      );
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return const <OutcomePlannerTurn>[];
      final turnsRaw = (decoded['plannerTurns'] as List? ?? const <dynamic>[]).whereType<Map>();
      final turns = <OutcomePlannerTurn>[];
      var idx = 0;
      for (final t in turnsRaw) {
        idx += 1;
        final payload = t['payload'] is Map ? t['payload'] as Map : const <String, dynamic>{};
        turns.add(
          OutcomePlannerTurn(
            id: (t['id'] ?? 'turn-$idx').toString(),
            sequence: _asInt(t['sequence']) ?? idx,
            purpose: (t['purpose'] ?? 'plan').toString(),
            status: (t['status'] ?? 'completed').toString(),
            prompt: (payload['text'] ?? payload['prompt'])?.toString(),
            summary: payload['summary']?.toString(),
            createdAt: _parseDateTime(t['created_at'] ?? t['createdAt']),
          ),
        );
      }
      store.applyOutcomePlannerTurns(outcomeId, turns);
      return turns;
    } catch (err) {
      debugPrint('[LiveOutcomeGateway] loadOutcomeThread($outcomeId) failed: $err');
      return store.outcomeById(outcomeId)?.plannerTurns ?? const <OutcomePlannerTurn>[];
    }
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
      final raw = await _request(
        method: 'GET',
        apiPath:
            '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/work-items/${Uri.encodeComponent(workItemId)}/transcript?limit=50',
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
  Future<void> submitIntake(
    OutcomesStore store, {
    required String text,
    String? botId,
    bool botSpecified = false,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/intake',
      bodyJson: jsonEncode(<String, Object?>{
        'text': text.trim(),
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        if (botSpecified) 'botSpecified': true,
        'clientRequestId': _nextClientRequestId('intake'),
      }),
    );
    await syncWorkspace(store);
  }

  /// Directly creates an outcome (`standard`, `todo`, `note`, etc.) via `POST /api/v0/outcomes`.
  Future<OutcomeRecord?> createOutcome(
    OutcomesStore store, {
    required String kind,
    required String title,
    String? description,
    String? botId,
    DateTime? dueAt,
    bool autoPlan = true,
  }) async {
    final raw = await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes',
      bodyJson: jsonEncode(<String, Object?>{
        'kind': kind,
        'title': title.trim(),
        if (description != null && description.trim().isNotEmpty) 'description': description.trim(),
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        if (dueAt != null) 'dueAt': dueAt.toUtc().toIso8601String(),
        if (kind == 'standard') 'autoPlan': autoPlan,
        'clientRequestId': _nextClientRequestId('create'),
      }),
    );
    OutcomeRecord? created;
    try {
      final decoded = jsonDecode(raw);
      if (decoded is Map) {
        created = parseOutcomeRecordFromWire(decoded);
        store.upsertLiveOutcome(created);
      }
    } catch (_) {}
    await syncWorkspace(store);
    return created;
  }

  /// Unified lifecycle action (`POST /api/v0/outcomes/{id}/actions`):
  /// `complete`, `accept_todo`, `dismiss`, `restore`, `pause`, `resume`,
  /// `archive`, `unarchive`, `cancel`, `close_tracked`, `handoff_to_bot`.
  Future<void> performAction(
    OutcomesStore store,
    String outcomeId,
    String action, {
    int? expectedRevision,
    String? botId,
    DateTime? snoozeUntil,
    bool reloadDetail = false,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/actions',
      bodyJson: jsonEncode(<String, Object?>{
        'action': action,
        if (expectedRevision != null) 'expectedRevision': expectedRevision,
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        if (snoozeUntil != null) 'snoozeUntil': snoozeUntil.toUtc().toIso8601String(),
        'clientRequestId': _nextClientRequestId('act-$action'),
      }),
    );
    if (reloadDetail) {
      await loadOutcomeDetail(store, outcomeId);
    }
    await syncWorkspace(store);
  }

  /// Converts an outcome in-place (`POST /api/v0/outcomes/{id}/convert`).
  Future<void> convertOutcome(
    OutcomesStore store,
    String outcomeId, {
    required String targetKind,
    required int expectedRevision,
    String? botId,
    bool autoPlan = true,
    bool reloadDetail = false,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/convert',
      bodyJson: jsonEncode(<String, Object?>{
        'targetKind': targetKind,
        'expectedRevision': expectedRevision,
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        if (targetKind == 'standard') 'autoPlan': autoPlan,
        'clientRequestId': _nextClientRequestId('convert'),
      }),
    );
    if (reloadDetail) {
      await loadOutcomeDetail(store, outcomeId);
    }
    await syncWorkspace(store);
  }

  /// Sets or clears an outcome's orthogonal due date (`PUT /api/v0/outcomes/{id}/due`).
  Future<void> updateDueDate(
    OutcomesStore store,
    String outcomeId,
    DateTime? dueAt, {
    bool reloadDetail = false,
  }) async {
    await _request(
      method: 'PUT',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/due',
      bodyJson: jsonEncode(<String, Object?>{
        'dueAt': dueAt?.toUtc().toIso8601String(),
        'clientRequestId': _nextClientRequestId('due'),
      }),
    );
    if (reloadDetail) {
      await loadOutcomeDetail(store, outcomeId);
    }
    await syncWorkspace(store);
  }

  /// Updates editable outcome metadata (`PATCH /api/v0/outcomes/{id}`).
  Future<void> patchOutcome(
    OutcomesStore store,
    String outcomeId, {
    required int expectedRevision,
    String? title,
    String? summary,
    String? description,
    String? urgency,
  }) async {
    await _request(
      method: 'PATCH',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}',
      bodyJson: jsonEncode(<String, Object?>{
        if (title != null) 'title': title.trim(),
        if (summary != null) 'summary': summary.trim(),
        if (description != null) 'description': description.trim(),
        if (urgency != null) 'urgency': urgency,
        'expectedRevision': expectedRevision,
        'clientRequestId': _nextClientRequestId('patch'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  /// Requests planning or note triage (`POST /api/v0/outcomes/{id}/plan`).
  Future<void> requestPlan(
    OutcomesStore store,
    String outcomeId, {
    required String mode,
    int? expectedRevision,
    bool reloadDetail = true,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/plan',
      bodyJson: jsonEncode(<String, Object?>{
        'mode': mode,
        if (expectedRevision != null) 'expectedRevision': expectedRevision,
        'clientRequestId': _nextClientRequestId('plan'),
      }),
    );
    if (reloadDetail) {
      await loadOutcomeDetail(store, outcomeId);
    }
    await syncWorkspace(store);
  }

  /// Sends owner feedback or follow-up instructions to the planner thread
  /// (`POST /api/v0/outcomes/{id}/thread/messages`).
  Future<void> sendThreadMessage(
    OutcomesStore store,
    String outcomeId, {
    required String text,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/thread/messages',
      bodyJson: jsonEncode(<String, Object?>{
        'text': text.trim(),
        'clientRequestId': _nextClientRequestId('msg'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await loadOutcomeThread(store, outcomeId);
    await syncWorkspace(store);
  }

  /// Reconciles stalled/failed outcome work items (`POST /api/v0/outcomes/{id}/reconcile`).
  Future<void> reconcileOutcome(OutcomesStore store, String outcomeId) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/reconcile',
      bodyJson: jsonEncode(<String, Object?>{
        'clientRequestId': _nextClientRequestId('reconcile'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> approveContract(
    OutcomesStore store,
    String outcomeId,
    int revision, {
    required int expectedRevision,
    String? confirmationText,
  }) async {
    final text = (confirmationText ?? '').trim();
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/revisions/$revision/approve',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedRevision': expectedRevision,
        'confirmationText': text.isNotEmpty ? text : 'approved',
        'clientRequestId': _nextClientRequestId('approve'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> startRun(OutcomesStore store, String outcomeId, {required int expectedRevision}) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/runs',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedRevision': expectedRevision,
        'clientRequestId': _nextClientRequestId('run'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> cancelRun(OutcomesStore store, String outcomeId, {String? reason}) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/cancel',
      bodyJson: jsonEncode(<String, Object?>{
        if (reason != null && reason.isNotEmpty) 'reason': reason,
        'clientRequestId': _nextClientRequestId('cancel'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  /// Submits per-criterion PASS/FAIL review verdicts (`POST /api/v0/outcomes/{id}/reviews`).
  Future<void> submitCriterionReviews(
    OutcomesStore store,
    String outcomeId, {
    required int expectedRevision,
    required List<Map<String, Object?>> results,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/reviews',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedRevision': expectedRevision,
        'results': results,
        'clientRequestId': _nextClientRequestId('review'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  /// Adopts a prereview verdict (`POST /api/v0/outcomes/{id}/reviews/adopt-prereview`).
  Future<void> adoptPrereview(
    OutcomesStore store,
    String outcomeId, [
    String? evidenceId,
  ]) async {
    var record = store.outcomeById(outcomeId);
    if (record == null || record.prereviewTurnId == null || record.prereviewTurnId!.isEmpty) {
      record = await loadOutcomeDetail(store, outcomeId);
    }
    final turnId = record?.prereviewTurnId;
    if (record == null || turnId == null || turnId.isEmpty) {
      throw StateError('No prereview turn available to adopt for this outcome');
    }
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/reviews/adopt-prereview',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedRevision': record.serverRevision,
        'turnId': turnId,
        'clientRequestId': _nextClientRequestId('adopt'),
      }),
    );
    if (evidenceId != null && evidenceId.isNotEmpty) {
      store.adoptEvidence(outcomeId, evidenceId);
    }
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> acceptOutcome(
    OutcomesStore store,
    String outcomeId, {
    required int expectedRevision,
    List<String> confirmedCriterionIds = const <String>[],
    String? note,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/acceptance',
      bodyJson: jsonEncode(<String, Object?>{
        'decision': 'approve',
        'expectedRevision': expectedRevision,
        if (confirmedCriterionIds.isNotEmpty) 'confirmedCriterionIds': confirmedCriterionIds,
        if (note != null && note.isNotEmpty) 'reason': note,
        'clientRequestId': _nextClientRequestId('accept'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> rejectAcceptance(
    OutcomesStore store,
    String outcomeId, {
    required int expectedRevision,
    required String reason,
  }) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/acceptance',
      bodyJson: jsonEncode(<String, Object?>{
        'decision': 'reject',
        'expectedRevision': expectedRevision,
        'reason': reason.trim(),
        'clientRequestId': _nextClientRequestId('reject'),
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
    if (criterionIds.isEmpty) {
      await rejectAcceptance(store, outcomeId, expectedRevision: expectedRevision, reason: comment);
      return;
    }
    await _request(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/rework',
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

  /// Stops a running bot work item (`POST /api/v0/outcomes/{id}/work-items/{wid}/stop`).
  Future<void> stopWorkItem(OutcomesStore store, String outcomeId, String workItemId) async {
    await _request(
      method: 'POST',
      apiPath:
          '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/work-items/${Uri.encodeComponent(workItemId)}/stop',
      bodyJson: jsonEncode(<String, Object?>{
        'clientRequestId': _nextClientRequestId('wi-stop'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  /// Updates a queued work item's scheduled start time
  /// (`PUT /api/v0/outcomes/{id}/work-items/{wid}/schedule`).
  Future<void> scheduleWorkItem(
    OutcomesStore store,
    String outcomeId,
    String workItemId,
    DateTime? scheduledAt,
  ) async {
    await _request(
      method: 'PUT',
      apiPath:
          '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/work-items/${Uri.encodeComponent(workItemId)}/schedule',
      bodyJson: jsonEncode(<String, Object?>{
        'scheduledAt': scheduledAt?.toUtc().toIso8601String(),
        'clientRequestId': _nextClientRequestId('wi-sched'),
      }),
    );
    await loadOutcomeDetail(store, outcomeId);
    await syncWorkspace(store);
  }

  Future<void> completeTodo(OutcomesStore store, TodoEntry todo) async {
    await performAction(store, todo.id, 'complete', expectedRevision: todo.serverRevision);
    store.completeTodo(todo.id);
  }

  Future<void> postponeTodo(OutcomesStore store, TodoEntry todo, DateTime nextDue) async {
    await updateDueDate(store, todo.id, nextDue);
  }

  Future<void> convertTodo(OutcomesStore store, TodoEntry todo, {String? botId}) async {
    await convertOutcome(
      store,
      todo.id,
      targetKind: 'standard',
      expectedRevision: todo.serverRevision,
      botId: botId,
      autoPlan: true,
    );
  }

  /// Presents a decision (`GET /api/v0/decisions/{id}`), returning full frozen options.
  Future<DecisionRecord?> presentDecision(OutcomesStore store, String decisionId) async {
    if (!controller.isLive) return store.decisionById(decisionId);
    try {
      final raw = await _request(
        method: 'GET',
        apiPath: '/api/v0/decisions/${Uri.encodeComponent(decisionId)}',
      );
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return store.decisionById(decisionId);
      final map = Map<String, dynamic>.from(decoded);
      final existing = store.decisionById(decisionId);
      final outcomeId = (map['outcomeId'] ?? map['outcome_id'] ?? existing?.outcomeId)?.toString();
      var outcome = (outcomeId == null || outcomeId.isEmpty) ? null : store.outcomeById(outcomeId);
      if (outcome == null && outcomeId != null && outcomeId.isNotEmpty) {
        outcome = await loadOutcomeDetail(store, outcomeId);
      }
      final expectedContractRev = _asInt(map['contractRevision'] ?? map['contract_revision']) ??
          (outcome != null ? outcome.currentContractRevision : existing?.expectedContractRevision ?? 1);
      final resolution = map['resolution'] is Map ? map['resolution'] as Map : null;
      final contextParts = <String>[
        for (final key in const <String>[
          'summary',
          'context',
          'prompt',
          'completed_summary',
          'completedSummary',
          'next_step_summary',
          'nextStepSummary',
          'recommendation',
        ])
          if (map[key] != null && map[key].toString().trim().isNotEmpty) map[key].toString().trim(),
      ];
      final contextText = contextParts.isNotEmpty ? contextParts.join('\n') : (existing?.context.zh ?? '');
      final record = DecisionRecord(
        id: decisionId,
        needsMeId: existing?.needsMeId ?? 'inbox-dec-$decisionId',
        outcomeId: outcomeId,
        expectedContractRevision: expectedContractRev,
        title: LocalizedText.same(
          (map['problem_summary'] ?? map['problemSummary'] ?? map['title'] ?? map['question'] ?? existing?.title.zh ?? '决策')
              .toString(),
        ),
        context: LocalizedText.same(contextText),
        botId: existing?.botId ?? (outcome != null && outcome.botId.isNotEmpty ? outcome.botId : null),
        options: _parseDecisionOptions(map['options']) ?? existing?.options ?? const <DecisionOption>[],
        status: _mapDecisionStatus((map['status'] ?? 'open').toString()),
        chosenOptionId: (resolution?['optionId'] ??
                resolution?['option_id'] ??
                map['resolvedOptionId'] ??
                map['resolved_option_id'])
            ?.toString(),
        rationale: (resolution?['customText'] ?? resolution?['custom_text'])?.toString(),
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
    await _request(
      method: 'POST',
      apiPath: '/api/v0/decisions/${Uri.encodeComponent(decision.id)}/resolve',
      bodyJson: jsonEncode(<String, Object?>{
        if (optionId != null && optionId.isNotEmpty) 'optionId': optionId,
        if (customText != null && customText.trim().isNotEmpty) 'customText': customText.trim(),
        'expectedContractRevision': decision.expectedContractRevision,
        'clientRequestId': _nextClientRequestId('dec-resolve'),
      }),
    );
    store.resolveDecision(decision.id, optionId ?? '', customText ?? '');
    if (decision.outcomeId != null && decision.outcomeId!.isNotEmpty) {
      await loadOutcomeDetail(store, decision.outcomeId!);
    }
    await syncWorkspace(store);
  }

  Future<void> withdrawDecision(OutcomesStore store, DecisionRecord decision, {String? reason}) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/decisions/${Uri.encodeComponent(decision.id)}/withdraw',
      bodyJson: jsonEncode(<String, Object?>{
        if (reason != null && reason.trim().isNotEmpty) 'reason': reason.trim(),
        'clientRequestId': _nextClientRequestId('dec-withdraw'),
      }),
    );
    store.withdrawDecision(decision.id, reason ?? '');
    if (decision.outcomeId != null && decision.outcomeId!.isNotEmpty) {
      await loadOutcomeDetail(store, decision.outcomeId!);
    }
    await syncWorkspace(store);
  }

  Future<void> startHumanAction(OutcomesStore store, HumanActionRecord action) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/work-items/${Uri.encodeComponent(action.id)}/start',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedContractRevision': action.expectedContractRevision,
        'clientRequestId': _nextClientRequestId('ha-start'),
      }),
    );
    store.setHumanActionStatus(action.id, HumanActionStatus.inProgress);
    if (action.outcomeId != null && action.outcomeId!.isNotEmpty) {
      await loadOutcomeDetail(store, action.outcomeId!);
    }
    await syncWorkspace(store);
  }

  Future<void> pauseHumanAction(OutcomesStore store, HumanActionRecord action, {String? reason}) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/work-items/${Uri.encodeComponent(action.id)}/pause',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedContractRevision': action.expectedContractRevision,
        if (reason != null) 'reason': reason,
        'clientRequestId': _nextClientRequestId('ha-pause'),
      }),
    );
    store.setHumanActionStatus(action.id, HumanActionStatus.paused);
    if (action.outcomeId != null && action.outcomeId!.isNotEmpty) {
      await loadOutcomeDetail(store, action.outcomeId!);
    }
    await syncWorkspace(store);
  }

  Future<void> submitHumanReceipt(OutcomesStore store, HumanActionRecord action, {required String text}) async {
    await _request(
      method: 'POST',
      apiPath: '/api/v0/work-items/${Uri.encodeComponent(action.id)}/receipts',
      bodyJson: jsonEncode(<String, Object?>{
        'expectedContractRevision': action.expectedContractRevision,
        'text': text.trim(),
        'autoAccept': true,
        'clientRequestId': _nextClientRequestId('ha-receipt'),
      }),
    );
    store.setHumanActionStatus(action.id, HumanActionStatus.submitted, receipt: text.trim());
    if (action.outcomeId != null && action.outcomeId!.isNotEmpty) {
      await loadOutcomeDetail(store, action.outcomeId!);
    }
    await syncWorkspace(store);
  }

  /// Accepts or rejects a submitted human receipt
  /// (`POST /api/v0/work-items/{wid}/receipts/{rid}/decide`).
  Future<void> decideHumanReceipt(
    OutcomesStore store, {
    String? outcomeId,
    required String workItemId,
    required String receiptId,
    required String decision,
    String? reviewComment,
  }) async {
    await _request(
      method: 'POST',
      apiPath:
          '/api/v0/work-items/${Uri.encodeComponent(workItemId)}/receipts/${Uri.encodeComponent(receiptId)}/decide',
      bodyJson: jsonEncode(<String, Object?>{
        'decision': decision,
        if (reviewComment != null && reviewComment.trim().isNotEmpty) 'reviewComment': reviewComment.trim(),
        'clientRequestId': _nextClientRequestId('ha-decide'),
      }),
    );
    await loadWorkItemDetail(store, workItemId);
    if (outcomeId != null && outcomeId.isNotEmpty) {
      await loadOutcomeDetail(store, outcomeId);
    }
    await syncWorkspace(store);
  }

  /// Searches read-only outcome knowledge via `POST /api/v0/outcomes/{id}/knowledge/search`.
  Future<List<KnowledgeDoc>> searchOutcomeKnowledge(String outcomeId, String query) async {
    final trimmed = query.trim();
    if (!controller.isLive || outcomeId.isEmpty || trimmed.isEmpty) return const <KnowledgeDoc>[];
    try {
      final raw = await _request(
        method: 'POST',
        apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/knowledge/search',
        bodyJson: jsonEncode(<String, Object?>{
          'text': trimmed,
          'limit': 20,
        }),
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
    await _request(
      method: 'POST',
      apiPath: '/api/v0/plugin-work/${Uri.encodeComponent(work.id)}/acknowledge',
      bodyJson: jsonEncode(<String, Object?>{'revision': work.revision}),
    );
    store.acknowledgePluginWork(work.id);
    await syncWorkspace(store);
  }

  // ---------------------------------------------------------------------------
  // Activity Panel (`GET /api/v0/activity/panel*`)
  // ---------------------------------------------------------------------------

  Future<ActivityPanelSnapshot> loadActivityPanel({String? botId}) async {
    if (!controller.isLive) {
      return const ActivityPanelSnapshot();
    }
    final overviewRaw = await _request(method: 'GET', apiPath: '/api/v0/activity/panel');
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
        final detailRaw = await _request(
          method: 'GET',
          apiPath: '/api/v0/activity/panel/bots/${Uri.encodeComponent(targetBotId)}',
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
    await _request(
      method: 'POST',
      apiPath: '/api/v0/activity/panel/tasks/${Uri.encodeComponent(taskId)}/dismiss',
    );
  }

  Future<void> decideActivityApproval(String approvalId, {required bool approve}) async {
    final verb = approve ? 'approve' : 'reject';
    await _request(
      method: 'POST',
      apiPath: '/api/v0/activity/panel/approvals/${Uri.encodeComponent(approvalId)}/$verb',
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
      case 'review_pending':
      case 'accepted':
        return HumanActionStatus.submitted;
      default:
        return HumanActionStatus.notStarted;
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
