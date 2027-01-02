import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';

import 'outcomes_store.dart';

/// Shared goal domain rules ported directly from desktop's
/// `apps/desktop/src/features/outcomes/goal-model.ts` and
/// `apps/desktop/src/lib/outcome-wire.ts` so mobile and desktop present
/// identical counts, groupings, and status labels.

const Set<String> kGoalKinds = <String>{'standard', 'tracked', 'scheduled_once'};

const Set<String> kFinishedOutcomeStatuses = <String>{
  'cancelled',
  'accepted',
  'archived',
  'completed',
  'done',
};

const Set<String> kNeedsActionOutcomeStatuses = <String>{
  'review_pending',
  'pending_acceptance',
  'decision_pending',
  'human_action_pending',
  'suggested',
  'failed',
  'paused',
};

const Set<String> kWorkingOutcomeStatuses = <String>{
  'planning',
  'approved',
  'running',
  'executing',
  'exploring',
  'preparing',
  'rework',
};

bool isGoalOutcome(OutcomeRecord o) => kGoalKinds.contains(o.kind);

bool isFinishedOutcome(OutcomeRecord o) => kFinishedOutcomeStatuses.contains(o.rawStatus);

bool isPlanningOutcome(OutcomeRecord o) => o.planningActive || o.rawStatus == 'planning';

bool outcomeNeedsApproval(OutcomeRecord o) {
  if (const <String>{'cancelled', 'accepted', 'archived'}.contains(o.rawStatus)) return false;
  if ((o.pendingContractRevision ?? 0) > 0) return true;
  if (o.contractRevisionStatus != null) {
    return o.contractRevisionStatus == 'pending_approval';
  }
  return const <String>{'contract_review', 'pending_approval'}.contains(o.rawStatus);
}

String goalDateKey(DateTime date) =>
    '${date.year}-${date.month.toString().padLeft(2, '0')}-${date.day.toString().padLeft(2, '0')}';

DateTime shiftGoalDays(DateTime date, int days) => DateTime(date.year, date.month, date.day + days);

DateTime? parseOutcomeDate(String? raw) {
  if (raw == null) return null;
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return null;
  if (trimmed.length == 10 && RegExp(r'^\d{4}-\d{2}-\d{2}$').hasMatch(trimmed)) {
    return DateTime.tryParse('${trimmed}T00:00:00');
  }
  return DateTime.tryParse(trimmed)?.toLocal();
}

/// Canonical relevant date string for sorting / display (matches desktop `when(o)`).
String? outcomeWhenRaw(OutcomeRecord o) {
  if (o.kind == 'todo') return o.dueAtRaw;
  return o.scheduledAtRaw ?? o.dueAtRaw;
}

DateTime? outcomeWhenDate(OutcomeRecord o) {
  if (o.kind == 'todo') return o.due;
  return o.scheduledAt ?? o.due;
}

/// Comparison timestamp matching desktop `timestamp(o)`: date-only values
/// (`YYYY-MM-DD`) expire at local end-of-day (`23:59:59.999`).
DateTime? outcomeWhenTimestamp(OutcomeRecord o) {
  final raw = outcomeWhenRaw(o);
  final dt = outcomeWhenDate(o);
  if (dt == null) return null;
  if (raw != null && raw.trim().length == 10) {
    return DateTime(dt.year, dt.month, dt.day, 23, 59, 59, 999);
  }
  return dt;
}

bool isOutcomeLate(OutcomeRecord o, DateTime now) {
  if (isFinishedOutcome(o)) return false;
  final ts = outcomeWhenTimestamp(o);
  return ts != null && ts.isBefore(now);
}

bool outcomeNeedsAction(OutcomeRecord o, DateTime now) {
  if (outcomeNeedsApproval(o) ||
      kNeedsActionOutcomeStatuses.contains(o.rawStatus) ||
      o.triageStatus == 'failed' ||
      o.planningFailed) {
    return true;
  }
  if (o.kind == 'todo' && o.due != null) {
    return goalDateKey(o.due!).compareTo(goalDateKey(now)) <= 0;
  }
  return false;
}

/// Grouped dashboard slices matching desktop `GoalDashboard.tsx` & `groupGoals`.
class GroupedOutcomes {
  const GroupedOutcomes({
    required this.needsMe,
    required this.inProgress,
    required this.upcoming,
    required this.done,
    required this.recentDone,
    required this.goals,
    required this.acceptedGoalsCount,
  });

  final List<OutcomeRecord> needsMe;
  final List<OutcomeRecord> inProgress;
  final List<OutcomeRecord> upcoming;
  final List<OutcomeRecord> done;
  final List<OutcomeRecord> recentDone;
  final List<OutcomeRecord> goals;
  final int acceptedGoalsCount;
}

GroupedOutcomes groupOutcomesLikeDesktop(List<OutcomeRecord> rows, DateTime now) {
  final needsMe = <OutcomeRecord>[];
  final inProgress = <OutcomeRecord>[];

  for (final item in rows) {
    if (isFinishedOutcome(item)) continue;
    if (outcomeNeedsAction(item, now)) {
      needsMe.add(item);
    } else if (kWorkingOutcomeStatuses.contains(item.rawStatus) ||
        (item.kind == 'tracked' && item.rawStatus == 'active')) {
      inProgress.add(item);
    }
  }

  int priority(OutcomeRecord o) => isOutcomeLate(o, now) ? 0 : (o.urgency == 'high' ? 1 : 2);
  int compareWhen(OutcomeRecord a, OutcomeRecord b) {
    final ta = outcomeWhenTimestamp(a);
    final tb = outcomeWhenTimestamp(b);
    if (ta == null && tb == null) return 0;
    if (ta == null) return 1;
    if (tb == null) return -1;
    return ta.compareTo(tb);
  }

  needsMe.sort((a, b) {
    final p = priority(a).compareTo(priority(b));
    return p != 0 ? p : compareWhen(a, b);
  });

  DateTime recencyTime(OutcomeRecord o) => o.updatedAt ?? outcomeWhenDate(o) ?? DateTime.fromMillisecondsSinceEpoch(0);
  inProgress.sort((a, b) => recencyTime(b).compareTo(recencyTime(a)));

  final attendingIds = needsMe.map((o) => o.id).toSet();
  final upcoming = rows.where((o) {
    if (isFinishedOutcome(o) || attendingIds.contains(o.id)) return false;
    final ts = outcomeWhenTimestamp(o);
    return ts != null && !ts.isBefore(now);
  }).toList()
    ..sort(compareWhen);

  DateTime completionTime(OutcomeRecord o) => o.acceptedAt ?? o.updatedAt ?? DateTime.fromMillisecondsSinceEpoch(0);

  final done = rows
      .where((o) => o.rawStatus == 'accepted' || o.rawStatus == 'completed')
      .toList()
    ..sort((a, b) => completionTime(b).compareTo(completionTime(a)));

  final weekAgo = shiftGoalDays(now, -7);
  final recentDone = done.where((o) {
    final dt = o.acceptedAt ?? o.updatedAt;
    return dt == null || !dt.isBefore(weekAgo);
  }).toList(growable: false);

  final goals = rows.where(isGoalOutcome).toList(growable: false);
  final acceptedGoalsCount = goals.where((o) => o.rawStatus == 'accepted').length;

  return GroupedOutcomes(
    needsMe: List<OutcomeRecord>.unmodifiable(needsMe),
    inProgress: List<OutcomeRecord>.unmodifiable(inProgress),
    upcoming: List<OutcomeRecord>.unmodifiable(upcoming),
    done: List<OutcomeRecord>.unmodifiable(done),
    recentDone: List<OutcomeRecord>.unmodifiable(recentDone),
    goals: goals,
    acceptedGoalsCount: acceptedGoalsCount,
  );
}

/// Localized status label matching desktop `goal-model.ts` (`status(item)` / `recordStatuses`).
LocalizedText outcomeStatusLabel(OutcomeRecord item, {bool recordView = false, DateTime? now, bool upcoming = false}) {
  if (!recordView) {
    final overdue = now != null && isOutcomeLate(item, now);
    final isTodo = item.kind == 'todo';
    final canComplete = isTodo && (item.rawStatus == 'open' || item.rawStatus == 'waiting');
    if (overdue && isTodo) return const LocalizedText('已逾期', 'Overdue');
    if (upcoming) return const LocalizedText('即将到期', 'Upcoming');
    if (canComplete && now != null) {
      final ts = outcomeWhenTimestamp(item);
      if (ts != null && ts.isBefore(shiftGoalDays(now, 1))) {
        return const LocalizedText('今天到期', 'Due today');
      }
    }
    if (item.kind == 'tracked' && item.rawStatus == 'active') {
      return const LocalizedText('跟踪中', 'Tracked');
    }
    if (isPlanningOutcome(item) && (item.rawStatus == 'draft' || outcomeNeedsApproval(item))) {
      return const LocalizedText('规划中', 'Planning');
    }
    if (outcomeNeedsApproval(item) &&
        const <String>{'running', 'executing', 'approved', 'rework', 'draft'}.contains(item.rawStatus)) {
      return const LocalizedText('待批准', 'Needs approval');
    }
    if (item.kind == 'note' && item.rawStatus == 'active') {
      if (item.triageStatus == 'pending') return const LocalizedText('整理中', 'Triaging');
      if (item.triageStatus == 'failed') return const LocalizedText('整理失败', 'Triage failed');
      if (item.triageStatus == 'split') return const LocalizedText('已拆分', 'Split');
    }
  }

  return outcomeRawStatusLabel(item.rawStatus, recordView: recordView);
}

/// Localized label for a raw outcome wire status (`open`, `running`, …) when
/// only the status string is known (e.g. note-linked to-dos and goals).
/// Never surface the raw English wire value to users.
LocalizedText outcomeRawStatusLabel(String rawStatus, {bool recordView = true}) {
  return switch (rawStatus) {
    'planning' => const LocalizedText('规划中', 'Planning'),
    'draft' => const LocalizedText('草稿', 'Draft'),
    'pending_approval' => const LocalizedText('待批准', 'Needs approval'),
    'contract_review' => const LocalizedText('合同待批准', 'Contract review'),
    'approved' => const LocalizedText('已就绪', 'Ready'),
    'executing' => const LocalizedText('执行中', 'Executing'),
    'running' => const LocalizedText('进行中', 'In progress'),
    'decision_pending' => const LocalizedText('待决策', 'Decision'),
    'human_action_pending' => const LocalizedText('需要我处理', 'Needs me'),
    'pending_acceptance' => const LocalizedText('待终验', 'Pending acceptance'),
    'review_pending' => const LocalizedText('待验收', 'Pending review'),
    'paused' => const LocalizedText('已暂停', 'Paused'),
    'failed' => const LocalizedText('异常', 'Failed'),
    'accepted' => recordView ? const LocalizedText('已验收', 'Accepted') : const LocalizedText('已完成', 'Done'),
    'cancelled' => const LocalizedText('已取消', 'Cancelled'),
    'rework' => const LocalizedText('打回返工', 'Rework'),
    'open' => recordView ? const LocalizedText('未完成', 'Open') : const LocalizedText('待办事项', 'To-do'),
    'completed' || 'done' => const LocalizedText('已完成', 'Done'),
    'suggested' => const LocalizedText('建议', 'Suggested'),
    'waiting' => const LocalizedText('等待中', 'Waiting'),
    'scheduled' => const LocalizedText('定时任务', 'Scheduled'),
    'preparing' => const LocalizedText('稍后开始', 'Preparing'),
    'archived' => const LocalizedText('已归档', 'Archived'),
    'active' => recordView ? const LocalizedText('活跃', 'Active') : const LocalizedText('笔记', 'Note'),
    'exploring' => const LocalizedText('探索中', 'Exploring'),
    _ => const LocalizedText('等待中', 'Waiting'),
  };
}

/// Semantic tone for a raw outcome wire status, mirroring [outcomeStatusTone]
/// for rows that only carry `kind` + `status` (note-linked outcomes).
StatusTone outcomeRawStatusTone(String rawStatus, {String kind = 'standard'}) {
  if (rawStatus == 'failed') return StatusTone.overdue;
  if (rawStatus == 'pending_approval' || rawStatus == 'contract_review') return StatusTone.pendingApproval;
  if (rawStatus == 'decision_pending' || rawStatus == 'human_action_pending') return StatusTone.pendingDecision;
  if (rawStatus == 'review_pending' || rawStatus == 'pending_acceptance') return StatusTone.pendingAcceptance;
  if (rawStatus == 'accepted' || rawStatus == 'completed' || rawStatus == 'done') return StatusTone.success;
  if (kind == 'todo' && !kFinishedOutcomeStatuses.contains(rawStatus)) return StatusTone.todo;
  return StatusTone.neutral;
}

StatusTone outcomeStatusTone(OutcomeRecord item, {DateTime? now}) {
  final overdue = now != null && isOutcomeLate(item, now);
  if (item.rawStatus == 'failed' || (overdue && item.kind == 'todo')) {
    return StatusTone.overdue;
  }
  if (outcomeNeedsApproval(item)) return StatusTone.pendingApproval;
  if (item.rawStatus == 'decision_pending' || item.rawStatus == 'human_action_pending') {
    return StatusTone.pendingDecision;
  }
  if (item.rawStatus == 'review_pending' || item.rawStatus == 'pending_acceptance') {
    return StatusTone.pendingAcceptance;
  }
  if (item.rawStatus == 'accepted' || item.rawStatus == 'completed' || item.rawStatus == 'done') {
    return StatusTone.success;
  }
  if (item.kind == 'todo' && !isFinishedOutcome(item)) {
    return StatusTone.todo;
  }
  return StatusTone.neutral;
}

LocalizedText outcomeKindLabel(String kind) => switch (kind) {
      'standard' => const LocalizedText('目标', 'Goal'),
      'tracked' => const LocalizedText('跟踪中', 'Tracked'),
      'scheduled_once' => const LocalizedText('定时任务', 'Scheduled'),
      'todo' => const LocalizedText('待办', 'To-do'),
      'explore_idea' => const LocalizedText('想法', 'Idea'),
      'note' => const LocalizedText('笔记', 'Note'),
      _ => const LocalizedText('目标', 'Goal'),
    };

/// Sorts plugin work items newest-first by `updatedAt DESC` so "In progress"
/// and "Recently completed" always show the latest activity at the top.
List<PluginWorkItem> sortPluginWorkLatestFirst(Iterable<PluginWorkItem> items) {
  final list = items.toList(growable: false)
    ..sort((a, b) => b.updatedAt.compareTo(a.updatedAt));
  return list;
}

/// Verified contract revision awaiting approval (matches desktop `approvalTarget`).
/// Returns `null` when the planner is still revising or no proposal is pending.
int? outcomeApprovalTarget(OutcomeRecord o) {
  if (isPlanningOutcome(o)) return null;
  if (o.isDetailSnapshot) {
    if (o.contractRevisionStatus != 'pending_approval') return null;
    if (o.pendingContractRevision != null && o.pendingContractRevision != o.latestRevision.number) {
      return null;
    }
    return o.latestRevision.number;
  }
  if ((o.pendingContractRevision ?? 0) > 0) return o.pendingContractRevision;
  if (o.contractRevisionStatus == 'pending_approval') return o.latestRevision.number;
  if (const <String>{'contract_review', 'pending_approval'}.contains(o.rawStatus)) {
    return o.latestRevision.number;
  }
  return null;
}

/// Computes the next due date for a postpone preset without ever moving an
/// existing later due date earlier ("延期不提前原期限").
DateTime postponeDateForOption(DateTime now, PostponeOption option, DateTime? currentDue) {
  final base = currentDue ?? DateTime(now.year, now.month, now.day, 23, 59, 59);
  final candidate = option.apply(now, base);
  if (currentDue == null) return candidate;
  return candidate.isAfter(currentDue) ? candidate : currentDue;
}

/// Localized work-item status label matching desktop `workStatuses`.
LocalizedText workItemStatusLabel(String rawStatus) {
  return switch (rawStatus.toLowerCase()) {
    'queued' || 'pending' => const LocalizedText('稍后开始', 'Queued'),
    'ready' => const LocalizedText('已就绪', 'Ready'),
    'todo' => const LocalizedText('待办', 'To-do'),
    'running' || 'in_progress' => const LocalizedText('进行中', 'In progress'),
    'submitted' || 'review_pending' => const LocalizedText('待审核', 'Pending review'),
    'paused' => const LocalizedText('已暂停', 'Paused'),
    'failed' => const LocalizedText('异常', 'Failed'),
    'rejected' => const LocalizedText('已驳回', 'Rejected'),
    'cancelled' => const LocalizedText('已取消', 'Cancelled'),
    'completed' || 'accepted' || 'done' => const LocalizedText('已完成', 'Done'),
    'scheduled' => const LocalizedText('定时开始', 'Scheduled'),
    'waiting_dependency' || 'waiting_human' => const LocalizedText('等待前置', 'Waiting'),
    _ => const LocalizedText('等待中', 'Waiting'),
  };
}

/// Whether a human work item can submit a receipt (`'receipt'`) or be restarted
/// (`'restart'`) right now (matches desktop `humanActionMode`).
String? workItemHumanActionMode(OutcomeRecord o, WorkItemRecord wi) {
  if (!wi.isHuman) return null;
  if (wi.pendingReceiptId != null && wi.pendingReceiptId!.isNotEmpty) return null;
  if (const <String>{'completed', 'accepted', 'cancelled', 'done'}.contains(wi.status)) {
    return null;
  }
  final effective = (wi.displayState ?? wi.status).toLowerCase();
  return switch (effective) {
    'ready' || 'pending' || 'in_progress' || 'paused' => 'receipt',
    'rejected' => 'restart',
    _ => null,
  };
}

/// Maps a server `GET /api/v0/outcomes` summary or `GET /api/v0/outcomes/{id}`
/// detail JSON object to [OutcomeRecord], matching desktop's `outcomeRecord` +
/// `resolveHumanAttention` + `criterionReview`.
OutcomeRecord parseOutcomeRecordFromWire(Map o, {OutcomeRecord? existing}) {
  final id = (o['id'] ?? '').toString();
  final kind = (o['kind'] ?? 'standard').toString();
  final rawTitle = (o['title'] ?? '未命名目标').toString();
  final description = o['description']?.toString();
  final summary = o['summary']?.toString() ?? description;
  final botId = (o['botId'] ?? o['leadBotId'] ?? '').toString();
  final currentContractRev = (o['currentContractRevision'] as num?)?.toInt() ?? 0;
  final pendingContractRev = (o['pendingContractRevision'] as num?)?.toInt();
  final serverRev = (o['revision'] as num?)?.toInt() ?? 1;
  final actionableHumanCount = (o['actionableHumanCount'] as num?)?.toInt();
  final planningActive = o['planningActive'] == true;
  final planningFailed = o['planningFailed'] == true;
  final triageStatus = o['triageStatus']?.toString();
  final urgency = o['urgency']?.toString();
  final parentOutcomeId = o['parentOutcomeId']?.toString();
  final prereviewTurnId = (o['prereviewTurnId'] ?? o['prereview_turn_id'])?.toString();
  final isDetailSnapshot = o.containsKey('revisionsCount') || o.containsKey('workItems') || o.containsKey('criteria');
  final tags = (o['tags'] as List? ?? const <dynamic>[]).map((e) => e.toString()).where((e) => e.isNotEmpty).toList();

  // Resolve active vs awaiting proposal revision (matches desktop `withProposal`).
  final rawContractRev = o['contractRevision'] is Map ? o['contractRevision'] as Map : null;
  final rawProposal = o['proposal'] is Map ? o['proposal'] as Map : null;
  final useProposal = rawProposal != null && rawProposal['id'] != rawContractRev?['id'];
  final effectiveRev = useProposal ? rawProposal : rawContractRev;
  final contractRevStatus = effectiveRev?['status']?.toString();

  final rawWorkItems = (o['workItems'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
  final effectiveRevId = effectiveRev?['id']?.toString();
  final revWorkItems = effectiveRevId == null
      ? rawWorkItems
      : rawWorkItems.where((w) => w['contractRevisionId']?.toString() == effectiveRevId).toList();

  var status = (o['status'] ?? 'open').toString();
  var scheduledAtRaw = o['scheduledAt']?.toString();
  if (kind == 'standard' && pendingContractRev == null && (status == 'running' || status == 'human_action_pending')) {
    final openWork =
        revWorkItems.where((w) => !const <String>{'completed', 'accepted', 'cancelled'}.contains(w['status'])).toList();
    final humanWork = openWork.where((w) => w['executorType'] == 'human').toList();
    if (revWorkItems.isEmpty && status == 'running' && scheduledAtRaw != null && scheduledAtRaw.isNotEmpty) {
      status = 'scheduled';
    } else if (openWork.isNotEmpty &&
        openWork.length == humanWork.length &&
        humanWork.every((w) => w['displayState'] == 'scheduled' && (w['scheduledAt']?.toString().isNotEmpty ?? false))) {
      final times = humanWork.map((w) => w['scheduledAt'].toString()).toList()
        ..sort((a, b) => (DateTime.tryParse(a) ?? DateTime(9999)).compareTo(DateTime.tryParse(b) ?? DateTime(9999)));
      scheduledAtRaw = times.first;
      status = 'scheduled';
    }
  }

  // Match desktop `resolveHumanAttention`.
  if (kind == 'standard' &&
      status == 'human_action_pending' &&
      pendingContractRev == null &&
      contractRevStatus != 'pending_approval') {
    bool ready;
    if (revWorkItems.isNotEmpty) {
      ready = revWorkItems.any((w) {
        if (w['executorType'] != 'human') return false;
        final st = (w['status'] ?? '').toString();
        if (const <String>{'completed', 'accepted', 'cancelled', 'done'}.contains(st)) return false;
        if (st == 'submitted' || st == 'review_pending') return true;
        final display = (w['displayState'] ?? st).toString();
        return const <String>{'ready', 'pending', 'in_progress', 'paused'}.contains(display);
      });
    } else {
      ready = actionableHumanCount != 0;
    }
    if (!ready) {
      status = (scheduledAtRaw != null && scheduledAtRaw.isNotEmpty) ? 'scheduled' : 'running';
    }
  }

  final dueAtRaw = o['dueAt']?.toString();
  final due = parseOutcomeDate(dueAtRaw);
  final scheduledAt = parseOutcomeDate(scheduledAtRaw);
  final updatedAt = parseOutcomeDate(o['updatedAt']?.toString());
  final acceptedAt = parseOutcomeDate(o['acceptedAt']?.toString());

  // Parse work items (plus owner-created proposal `deliverables.plan` fallback).
  final planKeyToTitle = <String, String>{};
  for (final w in revWorkItems) {
    final pk = w['planKey']?.toString();
    final t = w['title']?.toString();
    if (pk != null && pk.isNotEmpty && t != null && t.isNotEmpty) {
      planKeyToTitle[pk] = t;
    }
  }
  final parsedWorkItems = <WorkItemRecord>[];
  for (final w in revWorkItems) {
    final wid = (w['id'] ?? '').toString();
    if (wid.isEmpty) continue;
    final deps = (w['dependsOn'] as List? ?? const <dynamic>[])
        .map((k) => planKeyToTitle[k.toString()] ?? k.toString())
        .where((s) => s.isNotEmpty)
        .toList(growable: false);
    final wiTitle = (w['title'] ?? w['planKey'] ?? '工作项').toString();
    final wiInstructions = w['instructions']?.toString();
    final wiSummary = (w['statusReason'] ?? wiInstructions ?? '').toString();
    final prevWi = existing?.workItems.where((x) => x.id == wid).firstOrNull;
    parsedWorkItems.add(
      WorkItemRecord(
        id: wid,
        outcomeId: id,
        title: LocalizedText.same(wiTitle),
        executorType: (w['executorType'] ?? w['executor_type'] ?? 'bot').toString().toLowerCase(),
        status: (w['status'] ?? 'pending').toString().toLowerCase(),
        displayState: w['displayState']?.toString().toLowerCase(),
        botId: w['botId']?.toString(),
        summary: LocalizedText.same(wiSummary),
        dueAt: parseOutcomeDate(w['dueAt']?.toString()),
        scheduledAt: parseOutcomeDate(w['scheduledAt']?.toString()),
        instructions: wiInstructions,
        prerequisites: deps,
        pendingReceiptId: prevWi?.pendingReceiptId,
        receipt: prevWi?.receipt,
      ),
    );
  }
  if (parsedWorkItems.isEmpty && contractRevStatus == 'pending_approval') {
    final deliverables = effectiveRev?['deliverables'];
    final plan = deliverables is Map ? deliverables['plan'] : null;
    if (plan is List) {
      final planTitles = <String, String>{};
      for (final t in plan.whereType<Map>()) {
        final k = t['key']?.toString();
        final title = t['title']?.toString();
        if (k != null && k.isNotEmpty && title != null && title.isNotEmpty) {
          planTitles[k] = title;
        }
      }
      for (final t in plan.whereType<Map>()) {
        final key = (t['key'] ?? '').toString();
        final title = (t['title'] ?? '').toString();
        if (key.isEmpty || title.isEmpty) continue;
        final deps = (t['dependsOn'] as List? ?? const <dynamic>[])
            .map((k) => planTitles[k.toString()] ?? k.toString())
            .where((s) => s.isNotEmpty)
            .toList(growable: false);
        parsedWorkItems.add(
          WorkItemRecord(
            id: 'plan:$key',
            outcomeId: id,
            title: LocalizedText.same(title),
            executorType: (t['executorType'] ?? 'bot').toString().toLowerCase(),
            status: 'todo',
            botId: t['botId']?.toString(),
            summary: LocalizedText.same((t['instructions'] ?? '').toString()),
            dueAt: parseOutcomeDate(t['dueAt']?.toString()),
            scheduledAt: parseOutcomeDate(t['startAt']?.toString()),
            instructions: t['instructions']?.toString(),
            prerequisites: deps,
          ),
        );
      }
    }
  }

  final totalWork = revWorkItems.length;
  final doneWork = revWorkItems
      .where((w) => const <String>{'completed', 'accepted', 'cancelled', 'done'}.contains(w['status']))
      .length;
  final stepsTotal = totalWork > 0 ? totalWork : ((o['totalSteps'] as num?)?.toInt() ?? 0);
  final stepsDone = totalWork > 0 ? doneWork : ((o['completedSteps'] as num?)?.toInt() ?? 0);

  // Build contract revision summary for detail view.
  final revNumber = (effectiveRev?['revision'] as num?)?.toInt() ??
      ((pendingContractRev != null && pendingContractRev > currentContractRev) ? pendingContractRev : currentContractRev);
  final goalStatement = effectiveRev?['goalStatement']?.toString() ?? summary ?? '';
  final rawCriteria = (useProposal
          ? (effectiveRev?['criteria'] as List? ?? const <dynamic>[])
          : (o['criteria'] as List? ?? effectiveRev?['criteria'] as List? ?? const <dynamic>[]))
      .whereType<Map>()
      .toList();
  final rawReviews = useProposal ? const <Map>[] : (o['reviews'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
  final rawEvidence =
      useProposal ? const <Map>[] : (o['evidence'] as List? ?? const <dynamic>[]).whereType<Map>().toList();

  final clauses = <LocalizedText>[];
  final parsedCriteria = <OutcomeCriterionRecord>[];
  for (final c in rawCriteria) {
    final cid = (c['id'] ?? '').toString();
    final stmt = (c['statement'] ?? '').toString().trim();
    if (stmt.isNotEmpty) clauses.add(LocalizedText.same(stmt));
    if (cid.isEmpty && stmt.isEmpty) continue;
    final matchingReviews = rawReviews
        .where((r) => (r['criterion_id'] ?? r['criterionId'])?.toString() == cid)
        .toList()
      ..sort((a, b) => ((b['sequence'] as num?)?.toInt() ?? 0).compareTo((a['sequence'] as num?)?.toInt() ?? 0));
    final latestResult = matchingReviews.isNotEmpty ? matchingReviews.first['result']?.toString() : null;
    final evIds = rawEvidence
        .where((e) {
          final ecid = (e['criterion_id'] ?? e['criterionId'])?.toString();
          final cred = (e['credibility'] ?? '').toString();
          return ecid == cid &&
              const <String>{'human_confirmed', 'deterministic_check', 'external_record'}.contains(cred);
        })
        .map((e) => (e['id'] ?? '').toString())
        .where((s) => s.isNotEmpty)
        .toList(growable: false);
    final req = c['required'] != false;
    final method = (c['verification_method'] ?? c['verificationMethod'])?.toString();
    final missingEvidence = req &&
        method == 'deterministic_check' &&
        evIds.isEmpty &&
        latestResult != 'WAIVED_BY_APPROVED_CHANGE';
    parsedCriteria.add(
      OutcomeCriterionRecord(
        id: cid,
        statement: stmt,
        required: req,
        verificationMethod: method,
        latestResult: latestResult,
        evidenceIds: evIds,
        missingEvidence: missingEvidence,
      ),
    );
  }
  if (clauses.isEmpty && goalStatement.trim().isNotEmpty && goalStatement.trim() != rawTitle.trim()) {
    clauses.add(LocalizedText.same(goalStatement.trim()));
  }
  final revisions = <ContractRevision>[
    ContractRevision(
      number: revNumber > 0 ? revNumber : 1,
      summary: LocalizedText.same(goalStatement.isNotEmpty ? goalStatement : rawTitle),
      clauses: clauses.isNotEmpty ? clauses : <LocalizedText>[LocalizedText.same(rawTitle)],
    ),
  ];

  // Map evidence items if present in detail payload.
  final evidence = <EvidenceItem>[];
  for (final e in rawEvidence) {
    final cred = (e['credibility'] ?? '').toString();
    final level = switch (cred) {
      'deterministic_check' => CredibilityLevel.verified,
      'human_confirmed' || 'external_record' => CredibilityLevel.sourced,
      'agent_report' => CredibilityLevel.selfChecked,
      'ai_prereview' => CredibilityLevel.inferred,
      _ => CredibilityLevel.unverified,
    };
    evidence.add(
      EvidenceItem(
        id: (e['id'] ?? 'ev-${evidence.length}').toString(),
        criterionId: (e['criterion_id'] ?? e['criterionId'])?.toString(),
        title: LocalizedText.same((e['source_type'] ?? e['sourceType'] ?? '证据').toString()),
        level: level,
        note: LocalizedText.same((e['content_summary'] ?? e['contentSummary'] ?? '').toString()),
      ),
    );
  }

  // Map deliverables / outputs if present in detail payload.
  final outputs = <OutcomeOutputRecord>[];
  for (final out in (o['outputs'] as List? ?? const <dynamic>[]).whereType<Map>()) {
    final oid = (out['id'] ?? 'out-${outputs.length}').toString();
    outputs.add(
      OutcomeOutputRecord(
        id: oid,
        workItemId: (out['work_item_id'] ?? out['workItemId'])?.toString(),
        title: (out['title'] ?? '交付物 #${outputs.length + 1}').toString(),
        content: out['content']?.toString(),
        assetSha256: (out['asset_sha256'] ?? out['assetSha256'])?.toString(),
      ),
    );
  }

  // Map decisions if present in detail payload.
  final decisions = <DecisionRecord>[];
  for (final d in (o['decisions'] as List? ?? const <dynamic>[]).whereType<Map>()) {
    final did = (d['id'] ?? '').toString();
    if (did.isEmpty) continue;
    final rawStatus = (d['status'] ?? 'open').toString().toLowerCase();
    final dStatus = switch (rawStatus) {
      'resolved' => DecisionStatus.resolved,
      'withdrawn' || 'expired' => DecisionStatus.withdrawn,
      _ => DecisionStatus.open,
    };
    final optsRaw = d['options'] as List? ?? const <dynamic>[];
    final opts = <DecisionOption>[
      for (final opt in optsRaw.whereType<Map>())
        if ((opt['optionId'] ?? opt['option_id'] ?? opt['id'] ?? '').toString().isNotEmpty)
          DecisionOption(
            id: (opt['optionId'] ?? opt['option_id'] ?? opt['id']).toString(),
            label: LocalizedText.same((opt['label'] ?? opt['title'] ?? opt['optionId'] ?? '').toString()),
            hint: (opt['description'] ?? opt['hint'] ?? opt['resolutionEffect'])?.toString().trim().isNotEmpty == true
                ? LocalizedText.same((opt['description'] ?? opt['hint'] ?? opt['resolutionEffect']).toString().trim())
                : null,
          ),
    ];
    final res = d['resolution'] is Map ? d['resolution'] as Map : null;
    final problem = (d['problem_summary'] ?? d['problemSummary'] ?? d['title'] ?? rawTitle).toString();
    final contextText = _buildDecisionContextText(d);
    decisions.add(
      DecisionRecord(
        id: did,
        outcomeId: id,
        expectedContractRevision: currentContractRev,
        title: LocalizedText.same(problem),
        context: LocalizedText.same(contextText),
        botId: botId.isEmpty ? null : botId,
        options: opts,
        status: dStatus,
        chosenOptionId: (res?['optionId'] ?? res?['option_id'] ?? d['resolvedOptionId'] ?? d['resolved_option_id'])?.toString(),
        rationale: (res?['customText'] ?? res?['custom_text'])?.toString(),
      ),
    );
  }

  final preserveDetail = !isDetailSnapshot && existing != null && existing.isDetailSnapshot;
  final mergedContractRevStatus = preserveDetail ? (contractRevStatus ?? existing.contractRevisionStatus) : contractRevStatus;
  final mergedRevisions = preserveDetail ? existing.revisions : revisions;
  final mergedStepsDone = preserveDetail && totalWork == 0 ? existing.stepsDone : stepsDone;
  final mergedStepsTotal = preserveDetail && totalWork == 0 ? existing.stepsTotal : stepsTotal;
  final mergedContractRev = preserveDetail
      ? existing.contractRevision
      : (revNumber > 0 ? revNumber : (currentContractRev > 0 ? currentContractRev : 1));
  final phase = _phaseFromWireStatus(
    status,
    pendingContractRev: pendingContractRev,
    contractRevStatus: mergedContractRevStatus,
  );

  return OutcomeRecord(
    id: id,
    needsMeId: existing?.needsMeId,
    title: LocalizedText.same(rawTitle),
    botId: botId,
    phase: phase,
    origin: kind == 'todo' ? OutcomeOrigin.todo : OutcomeOrigin.planner,
    due: due,
    stepsDone: mergedStepsDone,
    stepsTotal: mergedStepsTotal,
    revisions: mergedRevisions,
    statusLine: summary != null && summary.trim().isNotEmpty ? LocalizedText.same(summary.trim()) : null,
    approvedRevision: currentContractRev > 0 ? currentContractRev : null,
    revising: planningActive,
    contractRevision: mergedContractRev,
    prereviewTurnId: (prereviewTurnId != null && prereviewTurnId.isNotEmpty) ? prereviewTurnId : existing?.prereviewTurnId,
    workItems: isDetailSnapshot ? parsedWorkItems : (preserveDetail ? existing.workItems : parsedWorkItems),
    transcript: existing?.transcript ?? const <TranscriptEntry>[],
    evidence: isDetailSnapshot ? evidence : (preserveDetail ? existing.evidence : evidence),
    kind: kind,
    rawStatus: status,
    dueAtRaw: dueAtRaw,
    scheduledAt: scheduledAt,
    scheduledAtRaw: scheduledAtRaw,
    updatedAt: updatedAt,
    acceptedAt: acceptedAt,
    summary: summary,
    description: description,
    urgency: urgency,
    parentOutcomeId: parentOutcomeId,
    triageStatus: triageStatus,
    currentContractRevision: currentContractRev,
    pendingContractRevision: pendingContractRev,
    contractRevisionStatus: mergedContractRevStatus,
    planningActive: planningActive,
    planningFailed: planningFailed,
    actionableHumanCount: actionableHumanCount,
    serverRevision: serverRev,
    tags: tags,
    criteria: isDetailSnapshot ? parsedCriteria : (preserveDetail ? existing.criteria : parsedCriteria),
    outputs: isDetailSnapshot ? outputs : (preserveDetail ? existing.outputs : outputs),
    decisions: isDetailSnapshot ? decisions : (preserveDetail ? existing.decisions : decisions),
    plannerTurns: existing?.plannerTurns ?? const <OutcomePlannerTurn>[],
    isDetailSnapshot: isDetailSnapshot || preserveDetail,
  );
}

String _buildDecisionContextText(Map d) {
  final direct = (d['context'] ?? d['summary'] ?? d['prompt'])?.toString().trim();
  if (direct != null && direct.isNotEmpty) return direct;
  final parts = <String>[
    for (final key in const <String>[
      'completed_summary',
      'completedSummary',
      'next_step_summary',
      'nextStepSummary',
      'recommendation',
    ])
      if (d[key] != null && d[key].toString().trim().isNotEmpty) d[key].toString().trim(),
  ];
  return parts.join('\n');
}

OutcomePhase _phaseFromWireStatus(
  String status, {
  int? pendingContractRev,
  String? contractRevStatus,
}) {
  if ((pendingContractRev ?? 0) > 0 || contractRevStatus == 'pending_approval') {
    return OutcomePhase.awaitingApproval;
  }
  return switch (status) {
    'planning' || 'draft' || 'preparing' || 'exploring' => OutcomePhase.planning,
    'pending_approval' || 'contract_review' => OutcomePhase.awaitingApproval,
    'approved' => OutcomePhase.approved,
    'running' || 'executing' || 'rework' || 'active' => OutcomePhase.running,
    'waiting' || 'scheduled' || 'paused' || 'open' || 'suggested' => OutcomePhase.waiting,
    'pending_acceptance' || 'review_pending' || 'decision_pending' || 'human_action_pending' =>
      OutcomePhase.awaitingAcceptance,
    'accepted' || 'completed' || 'done' || 'archived' => OutcomePhase.accepted,
    'cancelled' || 'failed' => OutcomePhase.cancelled,
    _ => OutcomePhase.waiting,
  };
}

String? formatOutcomeDateLabel(DateTime? dt, DateTime now, S s, {String? raw}) {
  if (dt == null) return null;
  final today = DateTime(now.year, now.month, now.day);
  final day = DateTime(dt.year, dt.month, dt.day);
  final diff = day.difference(today).inDays;
  final hasClock = raw != null && raw.trim().length > 10;
  final clock = hasClock ? ' ${dt.hour.toString().padLeft(2, '0')}:${dt.minute.toString().padLeft(2, '0')}' : '';
  if (diff == 0) return '${s.today}$clock';
  if (diff == 1) return '${s.tr('明天', 'Tomorrow')}$clock';
  if (dt.year == now.year) return '${dt.month}/${dt.day}$clock';
  return '${dt.year}/${dt.month}/${dt.day}$clock';
}
