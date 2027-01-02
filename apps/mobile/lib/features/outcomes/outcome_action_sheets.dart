import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'goal_model.dart';
import 'outcomes_store.dart';
import 'widgets/workspace_kit.dart';

/// Result of [showOutcomeDueSheet]: distinguishes cancelling the sheet from
/// setting a new date or explicitly clearing the due date.
sealed class DueDatePickResult {
  const DueDatePickResult();
}

final class DueDatePicked extends DueDatePickResult {
  const DueDatePicked(this.date, {this.fromPreset = false});
  final DateTime date;
  final bool fromPreset;
}

final class DueDateCleared extends DueDatePickResult {
  const DueDateCleared();
}

/// Picks a responsible bot for converting or creating a goal. When only one
/// bot exists, returns it immediately without prompting.
Future<String?> pickOutcomeBotId(
  BuildContext context,
  AppController app, {
  String? currentBotId,
  String? title,
}) async {
  if (app.bots.isEmpty) return currentBotId;
  if (app.bots.length == 1) return app.bots.first.id;
  final s = S.of(context);
  final primary = app.bots.where((b) => b.isPrimary).firstOrNull;
  final ordered = <BotProfile>[
    if (primary != null) primary,
    ...app.bots.where((b) => b.id != primary?.id),
  ];
  final selectedId = currentBotId != null && currentBotId.isNotEmpty ? currentBotId : ordered.first.id;
  return showOptionSheet<String>(
    context,
    title: title ?? s.tr('选择负责机器人', 'Choose responsible bot'),
    options: <SheetOption<String>>[
      for (final b in ordered)
        SheetOption<String>(
          value: b.id,
          label: s.text(b.name),
          subtitle: b.isPrimary ? s.tr('默认主助手', 'Primary assistant') : s.text(b.description),
          selected: b.id == selectedId,
        ),
    ],
  );
}

/// Shows a postpone / due-date sheet with desktop-aligned presets
/// (明天 / 3 天后 / 下周 / 下月), custom date input, and optional clear.
Future<DueDatePickResult?> showOutcomeDueSheet(
  BuildContext context, {
  required String title,
  required DateTime now,
  DateTime? currentDue,
  bool allowClear = true,
  bool postponeMode = true,
}) async {
  final s = S.of(context);
  final choice = await showOptionSheet<String>(
    context,
    title: title,
    message: currentDue == null
        ? s.tr('当前未设置截止日期', 'No due date set')
        : s.tr(
            '当前期限：${formatOutcomeDateLabel(currentDue, now, s) ?? goalDateKey(currentDue)}',
            'Current due: ${formatOutcomeDateLabel(currentDue, now, s) ?? goalDateKey(currentDue)}',
          ),
    options: <SheetOption<String>>[
      for (final option in PostponeOption.values)
        SheetOption<String>(
          value: 'preset:${option.name}',
          label: s.text(option.label),
          subtitle: _presetSubtitle(now, option, currentDue, postponeMode, s),
          icon: BotSeatIcons.clock,
        ),
      SheetOption<String>(
        value: 'custom',
        label: s.tr('自定义日期…', 'Custom date…'),
        subtitle: s.tr('输入 YYYY-MM-DD 格式日期', 'Enter a YYYY-MM-DD date'),
        icon: BotSeatIcons.calendar,
      ),
      if (allowClear && currentDue != null)
        SheetOption<String>(
          value: 'clear',
          label: s.tr('清除截止日期', 'Clear due date'),
          icon: BotSeatIcons.close,
          destructive: true,
        ),
    ],
  );
  if (choice == null || !context.mounted) return null;
  if (choice == 'clear') return const DueDateCleared();
  if (choice.startsWith('preset:')) {
    final name = choice.substring('preset:'.length);
    final option = PostponeOption.values.firstWhere((o) => o.name == name);
    final next = postponeMode
        ? postponeDateForOption(now, option, currentDue)
        : option.apply(now, currentDue ?? DateTime(now.year, now.month, now.day, 23, 59, 59));
    return DueDatePicked(next, fromPreset: postponeMode);
  }
  if (choice == 'custom') {
    final picked = await showCustomDateInputSheet(
      context,
      title: s.tr('设置截止日期', 'Set due date'),
      initialDate: currentDue ?? shiftGoalDays(now, 1),
    );
    if (picked == null) return null;
    return DueDatePicked(picked);
  }
  return null;
}

String _presetSubtitle(DateTime now, PostponeOption option, DateTime? currentDue, bool postponeMode, S s) {
  final rawCandidate = option.apply(now, currentDue ?? DateTime(now.year, now.month, now.day, 23, 59, 59));
  final key = goalDateKey(rawCandidate);
  if (postponeMode && currentDue != null && !rawCandidate.isAfter(currentDue)) {
    return s.tr('$key（原期限更晚，将保持不变）', '$key (current due is later — kept unchanged)');
  }
  return key;
}

/// Prompts for a `YYYY-MM-DD` (or `YYYY-MM-DD HH:mm` when [includeTime] is true)
/// date value inside a Liquid Glass sheet.
Future<DateTime?> showCustomDateInputSheet(
  BuildContext context, {
  required String title,
  DateTime? initialDate,
  bool includeTime = false,
}) async {
  final s = S.of(context);
  final init = initialDate ?? DateTime.now().add(const Duration(days: 1));
  final initialText = includeTime
      ? '${goalDateKey(init)} ${init.hour.toString().padLeft(2, '0')}:${init.minute.toString().padLeft(2, '0')}'
      : goalDateKey(init);
  final ctrl = TextEditingController(text: initialText);
  String? validationError;

  try {
    return await showLiquidGlassSheet<DateTime>(
      context: context,
      detents: const <double>[0.45, 0.7],
      builder: (sheetCtx) => StatefulBuilder(
        builder: (sheetCtx, setSheetState) {
          final theme = BotSeatTheme.of(sheetCtx);
          return Padding(
            padding: const EdgeInsets.fromLTRB(6, 8, 6, 24),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                  child: Text(title, style: theme.typography.pageTitle),
                ),
                const SizedBox(height: 10),
                ShellTextField(
                  fieldKey: const ValueKey<String>('custom-date-input'),
                  controller: ctrl,
                  placeholder: includeTime ? 'YYYY-MM-DD HH:mm' : 'YYYY-MM-DD',
                  maxLines: 1,
                ),
                if (validationError != null)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 6, BotSeatMetrics.cardInset, 0),
                    child: Text(validationError!, style: theme.typography.caption.copyWith(color: theme.palette.danger)),
                  ),
                const SizedBox(height: 12),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
                  child: PrimaryActionPill(
                    key: const ValueKey<String>('custom-date-save-btn'),
                    label: s.tr('保存', 'Save'),
                    onPressed: () {
                      final parsed = _parseUserDateInput(ctrl.text, includeTime: includeTime);
                      if (parsed == null) {
                        setSheetState(() {
                          validationError = includeTime
                              ? s.tr('请输入有效时间，例如 2027-01-05 14:30', 'Enter a valid date/time, e.g. 2027-01-05 14:30')
                              : s.tr('请输入有效日期，例如 2027-01-05', 'Enter a valid date, e.g. 2027-01-05');
                        });
                        return;
                      }
                      Navigator.of(sheetCtx).pop(parsed);
                    },
                  ),
                ),
              ],
            ),
          );
        },
      ),
    );
  } finally {
    ctrl.dispose();
  }
}

DateTime? _parseUserDateInput(String raw, {required bool includeTime}) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return null;
  final dateOnly = RegExp(r'^(\d{4})-(\d{1,2})-(\d{1,2})$').firstMatch(trimmed);
  if (dateOnly != null) {
    final y = int.parse(dateOnly.group(1)!);
    final m = int.parse(dateOnly.group(2)!);
    final d = int.parse(dateOnly.group(3)!);
    final dt = DateTime(y, m, d, includeTime ? 9 : 23, includeTime ? 0 : 59, includeTime ? 0 : 59);
    if (dt.year == y && dt.month == m && dt.day == d) return dt;
    return null;
  }
  final dateTime = RegExp(r'^(\d{4})-(\d{1,2})-(\d{1,2})[ T](\d{1,2}):(\d{2})$').firstMatch(trimmed);
  if (dateTime != null) {
    final y = int.parse(dateTime.group(1)!);
    final m = int.parse(dateTime.group(2)!);
    final d = int.parse(dateTime.group(3)!);
    final hh = int.parse(dateTime.group(4)!);
    final mm = int.parse(dateTime.group(5)!);
    if (hh > 23 || mm > 59) return null;
    final dt = DateTime(y, m, d, hh, mm);
    if (dt.year == y && dt.month == m && dt.day == d) return dt;
    return null;
  }
  return DateTime.tryParse(trimmed)?.toLocal();
}

/// Shows a detail bottom sheet for a [PluginWorkItem] (DSH-WEB, CodexHost, etc.)
/// with workspace, agent type, synced time, detail/history, linked goal jump,
/// and acknowledge button when attention is required.
Future<void> showPluginWorkDetailSheet(
  BuildContext context, {
  required PluginWorkItem item,
  required DateTime now,
  String? linkedOutcomeTitle,
  VoidCallback? onOpenLinkedOutcome,
  Future<void> Function()? onAcknowledge,
}) async {
  final s = S.of(context);
  final syncedLabel = formatOutcomeDateLabel(item.updatedAt, now, s, raw: item.updatedAt.toIso8601String()) ?? '';
  final statusText = item.attention == 'permission'
      ? s.tr('待授权', 'Permission needed')
      : item.attention == 'question'
          ? s.tr('待回复', 'Question pending')
          : (item.attention == 'error' || item.state == 'failed')
              ? s.tr('异常', 'Failed')
              : item.state == 'completed'
                  ? s.tr('已完成', 'Completed')
                  : item.state == 'interrupted'
                      ? s.tr('已中断', 'Interrupted')
                      : item.state == 'ended'
                          ? s.tr('已结束', 'Ended')
                          : s.inProgress;

  await showLiquidGlassSheet<void>(
    context: context,
    detents: const <double>[0.55, 0.85],
    builder: (sheetCtx) => ListView(
      key: ValueKey<String>('plugin-detail-sheet-${item.id}'),
      padding: const EdgeInsets.only(bottom: 24),
      children: <Widget>[
        SheetTitle(
          title: s.text(item.title),
          message: <String>[
            s.text(item.plugin),
            if (item.workspace != null && item.workspace!.isNotEmpty) item.workspace!,
            if (item.agentType != null && item.agentType!.isNotEmpty) item.agentType!,
          ].join(' · '),
        ),
        GroupedSection(
          children: <Widget>[
            GroupedRow(title: s.tr('状态', 'Status'), value: statusText),
            if (syncedLabel.isNotEmpty) GroupedRow(title: s.tr('最近同步', 'Last synced'), value: syncedLabel),
            if (item.detail != null && item.detail!.trim().isNotEmpty)
              GroupedRow(title: s.tr('当前进展', 'Details'), subtitle: item.detail!.trim()),
            if (linkedOutcomeTitle != null && onOpenLinkedOutcome != null)
              GroupedRow(
                key: const ValueKey<String>('plugin-detail-open-outcome'),
                title: s.tr('关联目标', 'Linked goal'),
                subtitle: linkedOutcomeTitle,
                icon: BotSeatIcons.target,
                showChevron: true,
                onTap: () {
                  Navigator.of(sheetCtx).pop();
                  onOpenLinkedOutcome();
                },
              ),
          ],
        ),
        if (item.history.length > 1)
          GroupedSection(
            header: s.tr('更新记录', 'HISTORY'),
            children: <Widget>[
              for (final h in item.history) GroupedRow(title: s.text(h)),
            ],
          ),
        if (item.needsAttention && onAcknowledge != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 14, 16, 8),
            child: PrimaryActionPill(
              key: ValueKey<String>('plugin-detail-ack-${item.id}'),
              label: s.tr('确认已处理', 'Acknowledge'),
              onPressed: () async {
                Navigator.of(sheetCtx).pop();
                await onAcknowledge();
              },
            ),
          ),
      ],
    ),
  );
}
