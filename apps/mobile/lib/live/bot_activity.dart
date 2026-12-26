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
      title: title.isEmpty || title == origin ? _originLabel(origin) : LocalizedText.same(title),
      detail: detail.isEmpty ? label : LocalizedText('${label.zh} · $detail', '${label.en} · $detail'),
    );
  }
  return tasks.values.toList();
}

LocalizedText _originLabel(Object? origin) => switch (origin) {
      'user' => const LocalizedText('用户请求', 'User request'),
      'group' => const LocalizedText('群聊请求', 'Group request'),
      'greeting' => const LocalizedText('问候', 'Greeting'),
      'a2a' => const LocalizedText('机器人协作', 'Bot collaboration'),
      'routine' => const LocalizedText('例行任务', 'Routine'),
      'automation' => const LocalizedText('自动化任务', 'Automation'),
      'subagent' => const LocalizedText('子任务', 'Subtask'),
      _ => const LocalizedText('后台任务', 'Background task'),
    };
