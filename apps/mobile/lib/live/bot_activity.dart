import '../l10n/app_strings.dart';
import '../state/models.dart';

/// Bootstrap provides run identities and origins. The bot activity panel also
/// provides the server's masked task titles and summaries.
List<ActiveTask> activeTasksFromRuns(List runs, {String? botId}) {
  final tasks = <String, ActiveTask>{};
  for (final run in runs.whereType<Map>()) {
    final id = run['id'];
    final owner = run['botId'];
    if (id is! String || id.isEmpty || owner is! String || owner.isEmpty) continue;
    if (botId != null && owner != botId) continue;
    final status = run['status'];
    if (status != 'running' && status != 'queued') continue;
    final origin = run['origin'];
    if (origin == 'curation' || origin == 'voice_digest_silent') continue;

    final title = run['title']?.toString().trim() ?? '';
    final detail = run['detail']?.toString().trim() ?? '';
    final queued = status == 'queued';
    final label = queued ? const LocalizedText('排队中', 'Queued') : const LocalizedText('运行中', 'Running');
    tasks[id] = ActiveTask(
      id: id,
      botId: owner,
      queued: queued,
      collaboration: origin == 'a2a',
      title: title.isEmpty || title == origin ? _activeTaskOriginLabel(origin) : LocalizedText.same(title),
      detail: detail.isEmpty ? label : LocalizedText('${label.zh} · $detail', '${label.en} · $detail'),
    );
  }
  return tasks.values.toList();
}

LocalizedText _activeTaskOriginLabel(Object? origin) => switch (origin) {
      'user' => const LocalizedText('用户请求', 'User request'),
      'group' => const LocalizedText('群聊请求', 'Group request'),
      'greeting' => const LocalizedText('问候', 'Greeting'),
      'a2a' => const LocalizedText('机器人协作', 'Bot collaboration'),
      'routine' => const LocalizedText('例行任务', 'Routine'),
      'automation' => const LocalizedText('自动化任务', 'Automation'),
      'subagent' => const LocalizedText('子任务', 'Subtask'),
      _ => const LocalizedText('后台任务', 'Background task'),
    };

// ---------------------------------------------------------------------------
// Desktop-parity Bot Activity Log & Run Detail helpers (`BotActivityLog.tsx`)
// ---------------------------------------------------------------------------

const int kMaxActivityLogTasks = 30;

bool isActivityLive(String status) => status == 'running' || status == 'queued';

/// Desktop `originKey` localized labels (used when a run has no custom title or `title == origin`).
LocalizedText activityOriginLabel(String origin) => switch (origin) {
      'user' => const LocalizedText('回复你的消息', 'Replying to you'),
      'group' => const LocalizedText('群聊回复', 'Group reply'),
      'greeting' => const LocalizedText('主动打招呼', 'Saying hello'),
      'a2a' => const LocalizedText('与其他机器人协作', 'Working with another bot'),
      'routine' => const LocalizedText('定时任务', 'Scheduled task'),
      'automation' => const LocalizedText('自动化任务', 'Automation'),
      'curation' => const LocalizedText('做梦', 'Dreaming'),
      'voice_digest_silent' => const LocalizedText('语音记忆整理', 'Voice memory digest'),
      'subagent' => const LocalizedText('子任务', 'Subtask'),
      _ => const LocalizedText('后台任务', 'Background task'),
    };

/// Desktop `statusKey` localized labels.
LocalizedText activityStatusLabel(String status) => switch (status) {
      'running' => const LocalizedText('进行中', 'Running'),
      'queued' => const LocalizedText('排队中', 'Queued'),
      'failed' => const LocalizedText('失败', 'Failed'),
      'cancelled' => const LocalizedText('已停止', 'Stopped'),
      'interrupted' => const LocalizedText('已中断', 'Interrupted'),
      _ => const LocalizedText('已完成', 'Done'),
    };

/// Resolved display title for a run record (`task.title` unless empty or equal to `task.origin`).
String activityRunDisplayTitle(ActivityRunRecord task, AppLocale locale) {
  final trimmed = task.title.trim();
  if (trimmed.isNotEmpty && trimmed != task.origin) return trimmed;
  return activityOriginLabel(task.origin).resolve(locale);
}

/// Desktop `opLabelKey` localized step label; unknown tools fall back to raw name.
String activityOpLabel(ActivityRunOp op, AppLocale locale) {
  final mapped = _opLocalizedLabel(op.kind, op.toolName);
  if (mapped != null) return mapped.resolve(locale);
  if (op.toolName != null && op.toolName!.trim().isNotEmpty) return op.toolName!.trim();
  if (op.title.trim().isNotEmpty) return op.title.trim();
  return op.kind;
}

LocalizedText? _opLocalizedLabel(String kind, String? rawTool) {
  switch (kind) {
    case 'reasoning':
      return const LocalizedText('思考', 'Thinking');
    case 'agent_message':
      return const LocalizedText('回复', 'Reply');
    case 'command':
      return const LocalizedText('运行命令', 'Run command');
    case 'file_change':
      return const LocalizedText('修改文件', 'Change file');
    case 'compaction':
      return const LocalizedText('整理上下文', 'Organize context');
    case 'error':
      return const LocalizedText('出错', 'Error');
    default:
      break;
  }
  final tool = rawTool ?? '';
  if (RegExp(r'^(WebSearch|web_search)$').hasMatch(tool)) {
    return const LocalizedText('搜索网络', 'Search the web');
  }
  if (RegExp(r'^(WebFetch|web_fetch)$').hasMatch(tool)) {
    return const LocalizedText('读取网页', 'Read web page');
  }
  if (RegExp(r'^(read|Read|ReadFile|BoxRead)$').hasMatch(tool)) {
    return const LocalizedText('读取文件', 'Read file');
  }
  if (RegExp(r'^(write|edit|Write|Edit|BoxWrite|BoxEdit)$').hasMatch(tool)) {
    return const LocalizedText('编辑文件', 'Edit file');
  }
  if (RegExp(r'^(Shell|ExternalShell|bash|BoxShell)$').hasMatch(tool)) {
    return const LocalizedText('运行命令', 'Run command');
  }
  if (tool == 'SendToUser') return const LocalizedText('发送消息', 'Send message');
  if (tool == 'SendToAgent') return const LocalizedText('联系其他机器人', 'Message another bot');
  if (tool == 'CreateAgent') return const LocalizedText('创建机器人', 'Create bot');
  if (tool == 'UpdateAgent' || tool == 'UpdateProfile') return const LocalizedText('更新机器人', 'Update bot');
  if (tool == 'ListAgents') return const LocalizedText('查看机器人列表', 'List bots');
  if (tool == 'GetTokenUsage') return const LocalizedText('查询 Token 用量', 'Check token usage');
  if (tool == 'DiscoverTools' || tool == 'discover_tools') {
    return const LocalizedText('加载工具能力', 'Load tools');
  }
  if (tool == 'CreateChannel') return const LocalizedText('创建群聊', 'Create group');
  if (RegExp(r'Memory|memory_').hasMatch(tool)) return const LocalizedText('读写记忆', 'Memory');
  if (tool.contains('Todo')) return const LocalizedText('整理待办', 'Update to-dos');
  if (tool == 'Task') return const LocalizedText('分派子任务', 'Delegate subtask');
  if (RegExp(r'screen', caseSensitive: false).hasMatch(tool)) {
    return const LocalizedText('操作屏幕', 'Control screen');
  }
  return null;
}

/// Desktop `defaultOpId`: failed (`status == 'failed' || kind == 'error'`), then running/queued, then last step.
String? defaultActivityOpId(List<ActivityRunOp> ops) {
  if (ops.isEmpty) return null;
  for (final op in ops) {
    if (op.status == 'failed' || op.kind == 'error') return op.id;
  }
  for (final op in ops) {
    if (isActivityLive(op.status)) return op.id;
  }
  return ops.last.id;
}

/// Formats elapsed seconds matching desktop `formatDuration`: `8s`, `2m 05s`, `1h 3m`.
String formatActivityDuration(int totalSeconds) {
  final s = totalSeconds < 0 ? 0 : totalSeconds;
  if (s < 60) return '${s}s';
  final m = s ~/ 60;
  if (m < 60) return '${m}m ${(s % 60).toString().padLeft(2, '0')}s';
  return '${m ~/ 60}h ${m % 60}m';
}

/// Computes elapsed seconds for a run record.
int activityRunElapsedSeconds(ActivityRunRecord task, DateTime now) {
  final end = task.isLive ? now : task.updatedAt;
  final diff = end.difference(task.startedAt).inSeconds;
  return diff < 0 ? 0 : diff;
}

/// Computes elapsed seconds for a step operation (null if finished with no `endedAt`).
int? activityOpDurationSeconds(ActivityRunOp op, DateTime now) {
  if (op.isLive) {
    final diff = now.difference(op.createdAt).inSeconds;
    return diff < 0 ? 0 : diff;
  }
  if (op.endedAt == null) return null;
  final diff = op.endedAt!.difference(op.createdAt).inSeconds;
  return diff < 0 ? 0 : diff;
}

const List<String> _kEnMonths = <String>[
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
];

/// Same day -> `HH:mm`; other days -> `12月25日 17:42` (zh) / `Dec 25 17:42` (en).
String formatActivityClockTime(DateTime dt, AppLocale locale, {DateTime? now}) {
  final local = dt.toLocal();
  final ref = (now ?? DateTime.now()).toLocal();
  final hhmm = '${local.hour.toString().padLeft(2, '0')}:${local.minute.toString().padLeft(2, '0')}';
  final sameDay = local.year == ref.year && local.month == ref.month && local.day == ref.day;
  if (sameDay) return hhmm;
  if (locale == AppLocale.zh) {
    return '${local.month}月${local.day}日 $hhmm';
  }
  return '${_kEnMonths[(local.month - 1).clamp(0, 11)]} ${local.day} $hhmm';
}

/// Parses `today` + `earlier` arrays from `GET /api/v0/activity/panel/bots/{botId}`.
List<ActivityRunRecord> activityRunsFromPanel(Map panel, {String? botId}) {
  final rawList = <dynamic>[
    if (panel['today'] is List) ...(panel['today'] as List),
    if (panel['earlier'] is List) ...(panel['earlier'] as List),
  ];
  final seen = <String>{};
  final out = <ActivityRunRecord>[];
  for (final item in rawList.whereType<Map>()) {
    final parsed = parseActivityRunRecord(item);
    if (parsed == null) continue;
    if (botId != null && parsed.botId != botId) continue;
    if (!seen.add(parsed.id)) continue;
    out.add(parsed);
  }
  return out;
}

ActivityRunRecord? parseActivityRunRecord(Object? raw) {
  if (raw is! Map) return null;
  final id = raw['id']?.toString().trim() ?? '';
  final botId = (raw['botId'] ?? raw['bot_id'])?.toString().trim() ?? '';
  if (id.isEmpty || botId.isEmpty) return null;
  final now = DateTime.now().toUtc();
  final startedAt = DateTime.tryParse((raw['startedAt'] ?? raw['started_at'] ?? '').toString()) ?? now;
  final updatedAt = DateTime.tryParse((raw['updatedAt'] ?? raw['updated_at'] ?? '').toString()) ?? startedAt;
  return ActivityRunRecord(
    id: id,
    botId: botId,
    status: (raw['status'] ?? 'completed').toString(),
    origin: (raw['origin'] ?? 'other').toString(),
    title: (raw['title'] ?? '').toString(),
    detail: (raw['detail'] ?? '').toString(),
    startedAt: startedAt,
    updatedAt: updatedAt,
    channelId: (raw['channelId'] ?? raw['channel_id'])?.toString(),
    unresolved: raw['unresolved'] == true,
  );
}

ActivityRunOp? parseActivityRunOp(Object? raw) {
  if (raw is! Map) return null;
  final id = raw['id']?.toString().trim() ?? '';
  if (id.isEmpty) return null;
  final createdAt =
      DateTime.tryParse((raw['createdAt'] ?? raw['created_at'] ?? '').toString()) ?? DateTime.now().toUtc();
  final endedRaw = (raw['endedAt'] ?? raw['ended_at'])?.toString();
  final endedAt = (endedRaw != null && endedRaw.isNotEmpty) ? DateTime.tryParse(endedRaw) : null;
  return ActivityRunOp(
    id: id,
    sequence: (raw['sequence'] as num?)?.toInt() ?? 0,
    kind: (raw['kind'] ?? 'tool').toString(),
    status: (raw['status'] ?? 'completed').toString(),
    title: (raw['title'] ?? '').toString(),
    detail: (raw['detail'] ?? '').toString(),
    createdAt: createdAt,
    endedAt: endedAt,
    toolName: (raw['toolName'] ?? raw['tool_name'])?.toString(),
    input: raw['input']?.toString(),
    inputTruncated: raw['inputTruncated'] == true || raw['input_truncated'] == true,
    command: raw['command']?.toString(),
    commandTruncated: raw['commandTruncated'] == true || raw['command_truncated'] == true,
    output: raw['output']?.toString(),
    outputTruncated: raw['outputTruncated'] == true || raw['output_truncated'] == true,
    repeatCount: (raw['repeatCount'] ?? raw['repeat_count']) is num
        ? ((raw['repeatCount'] ?? raw['repeat_count']) as num).toInt()
        : null,
  );
}

ActivityRunDetail parseActivityTaskDetail(Map raw) {
  final task = parseActivityRunRecord(raw['task']);
  final opsRaw = raw['ops'] is List ? raw['ops'] as List : const <dynamic>[];
  final ops = <ActivityRunOp>[
    for (final item in opsRaw)
      if (parseActivityRunOp(item) case final op?) op,
  ];
  return ActivityRunDetail(
    task: task,
    ops: ops,
    truncated: raw['truncated'] == true,
  );
}
