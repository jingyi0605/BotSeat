import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../goal_model.dart';
import 'workspace_kit.dart';

/// Shared presentation helpers for the Notes tab and the note editor:
/// Markdown-stripped snippets, relative timestamps, metadata badges, localized
/// link-status pills and a lightweight read-only Markdown preview. Everything
/// here is static (zero live blur) so it is safe inside scrolling lists.

final RegExp _mdImage = RegExp(r'!\[([^\]]*)\]\([^)]*\)');
final RegExp _mdLink = RegExp(r'\[([^\]]+)\]\([^)]*\)');
final RegExp _mdEmphasis = RegExp(r'(\*\*|__|\*|_|~~)(?=\S)(.+?)(?<=\S)\1');
final RegExp _mdInlineCode = RegExp(r'`([^`]+)`');
final RegExp _mdLinePrefix = RegExp(r'^\s{0,3}(#{1,6}\s+|>\s?|[-*+]\s+\[[ xX]\]\s+|[-*+]\s+|\d+[.)]\s+)');

/// Strips inline Markdown markers (`**bold**`, `` `code` ``, links) from one line.
String stripInlineMarkdown(String text) => text
    .replaceAllMapped(_mdImage, (m) => m.group(1) ?? '')
    .replaceAllMapped(_mdLink, (m) => m.group(1) ?? '')
    .replaceAllMapped(_mdInlineCode, (m) => m.group(1) ?? '')
    .replaceAllMapped(_mdEmphasis, (m) => m.group(2) ?? '');

/// Plain-text, single-paragraph snippet of a Markdown note body. Fence markers,
/// headings, list / checkbox / quote prefixes and inline markers are removed.
/// When the body starts by repeating [title], the duplicate lead is dropped.
String noteSnippet(String markdown, {String? title}) {
  final parts = <String>[];
  for (final raw in markdown.replaceAll('\r\n', '\n').split('\n')) {
    final line = raw.trim();
    if (line.isEmpty || line.startsWith('```') || line.startsWith('~~~')) continue;
    if (RegExp(r'^(-{3,}|\*{3,}|_{3,})$').hasMatch(line)) continue;
    if (RegExp(r'^\|?[\s:|-]+\|?$').hasMatch(line) && line.contains('-')) continue;
    final cleaned = stripInlineMarkdown(line.replaceFirst(_mdLinePrefix, '')).replaceAll('|', ' ').trim();
    if (cleaned.isNotEmpty) parts.add(cleaned);
  }
  var out = parts.join(' ').replaceAll(RegExp(r'\s+'), ' ').trim();
  final t = title?.trim() ?? '';
  if (t.isNotEmpty && out.startsWith(t)) {
    out = out.substring(t.length).replaceFirst(RegExp(r'^[\s:：·\-—]+'), '').trim();
  }
  return out;
}

/// Raw note body (Markdown) for a library note entry.
String noteBody(LibraryEntry entry, S s) => entry.noteContent ?? (entry.preview == null ? '' : s.text(entry.preview!));

/// Compact relative timestamp (`刚刚`, `5 分钟前`, `3 天前`, `12 月 3 日`).
String noteRelativeTime(DateTime? at, S s, {DateTime? now}) {
  if (at == null) return '';
  final ref = now ?? DateTime.now();
  final local = at.toLocal();
  final diff = ref.difference(local);
  if (diff.inSeconds < 60) return s.tr('刚刚', 'Just now');
  if (diff.inMinutes < 60) return s.tr('${diff.inMinutes} 分钟前', '${diff.inMinutes}m ago');
  if (diff.inHours < 24) return s.tr('${diff.inHours} 小时前', '${diff.inHours}h ago');
  if (diff.inDays < 7) return s.tr('${diff.inDays} 天前', '${diff.inDays}d ago');
  final date = shortDate(local, s.locale);
  return local.year == ref.year ? date : '${local.year} · $date';
}

/// Linked to-dos attached to a note.
List<LibraryLinkedOutcome> noteLinkedTodos(LibraryEntry entry) =>
    entry.linkedOutcomes.where((l) => l.kind == 'todo').toList(growable: false);

/// Linked goals (non-self, non-todo, non-note) attached to a note.
List<LibraryLinkedOutcome> noteLinkedGoals(LibraryEntry entry) => entry.linkedOutcomes
    .where((l) => l.relation != 'self' && l.kind != 'todo' && l.kind != 'note')
    .toList(growable: false);

bool isFinishedLinkStatus(String raw) => kFinishedOutcomeStatuses.contains(raw);

/// Localized semantic status pill for a note-linked to-do or goal.
class LinkStatusPill extends StatelessWidget {
  const LinkStatusPill({super.key, required this.status, required this.kind});

  final String status;
  final String kind;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return StatusPill(
      label: s.text(outcomeRawStatusLabel(status)),
      tone: outcomeRawStatusTone(status, kind: kind),
    );
  }
}

/// Small icon + label metadata badge (pinned, global memory, link counts).
class NoteMetaBadge extends StatelessWidget {
  const NoteMetaBadge(
      {super.key, required this.icon, required this.label, this.tone = StatusTone.neutral, this.accent});

  final IconData icon;
  final String label;
  final StatusTone tone;

  /// Overrides the tone with the user accent (used for "global memory").
  final Color? accent;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final colors = theme.palette.status(tone);
    final fg = accent ?? colors.foreground;
    final bg = accent?.withValues(alpha: theme.isDark ? 0.2 : 0.11) ?? colors.background;
    return Container(
      height: 20,
      padding: const EdgeInsets.symmetric(horizontal: 7),
      decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(6)),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Icon(icon, size: 11, color: fg),
          const SizedBox(width: 3),
          Text(label, maxLines: 1, style: theme.typography.tag.copyWith(color: fg)),
        ],
      ),
    );
  }
}

/// The standard badge set for a note: pinned, global memory, to-do / goal counts.
List<Widget> noteMetaBadges(BuildContext context, LibraryEntry entry, {bool? syncToMemory, bool showPinned = true}) {
  final s = S.of(context);
  final theme = BotSeatTheme.of(context);
  final todos = noteLinkedTodos(entry);
  final openTodos = todos.where((t) => !isFinishedLinkStatus(t.status)).length;
  final goals = noteLinkedGoals(entry).length;
  return <Widget>[
    if (showPinned && entry.pinned)
      NoteMetaBadge(icon: BotSeatIcons.pin, label: s.tr('置顶', 'Pinned'), tone: StatusTone.pendingDecision),
    if (syncToMemory ?? entry.syncToMemory)
      NoteMetaBadge(icon: BotSeatIcons.brain, label: s.tr('全局记忆', 'Memory'), accent: theme.accent.color),
    if (todos.isNotEmpty)
      NoteMetaBadge(
        icon: BotSeatIcons.checkCircle,
        label: openTodos > 0
            ? s.tr('$openTodos/${todos.length} 待办', '$openTodos/${todos.length} to-do')
            : s.tr('${todos.length} 待办已完成', '${todos.length} done'),
        tone: openTodos > 0 ? StatusTone.todo : StatusTone.neutral,
      ),
    if (goals > 0)
      NoteMetaBadge(
          icon: BotSeatIcons.target,
          label: s.tr('$goals 目标', '$goals goal${goals == 1 ? '' : 's'}'),
          tone: StatusTone.pendingAcceptance),
  ];
}

/// Lightweight read-only Markdown renderer for note previews (headings, lists,
/// checklists, quotes, fenced code, rules). Inline markers are stripped.
class NoteMarkdownPreview extends StatelessWidget {
  const NoteMarkdownPreview({super.key, required this.markdown});

  final String markdown;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final body = theme.typography.body.copyWith(color: p.text, fontSize: 15, height: 1.65);
    final blocks = <Widget>[];
    final lines = markdown.replaceAll('\r\n', '\n').split('\n');
    var i = 0;
    var lastBlank = true;

    void gap(double h) => blocks.add(SizedBox(height: h));

    while (i < lines.length) {
      final raw = lines[i];
      final line = raw.trim();
      if (line.startsWith('```') || line.startsWith('~~~')) {
        final fence = line.substring(0, 3);
        final code = <String>[];
        i++;
        while (i < lines.length && !lines[i].trim().startsWith(fence)) {
          code.add(lines[i]);
          i++;
        }
        i++;
        gap(4);
        blocks.add(Container(
          width: double.infinity,
          padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
          decoration: BoxDecoration(
            color: p.surface,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(color: p.hairline, width: 0.75),
          ),
          child:
              Text(code.join('\n'), style: theme.typography.mono.copyWith(color: p.text, fontSize: 12.5, height: 1.5)),
        ));
        gap(8);
        lastBlank = false;
        continue;
      }
      i++;
      if (line.isEmpty) {
        if (!lastBlank) gap(6);
        lastBlank = true;
        continue;
      }
      lastBlank = false;
      if (RegExp(r'^(-{3,}|\*{3,}|_{3,})$').hasMatch(line)) {
        blocks.add(Padding(
          padding: const EdgeInsets.symmetric(vertical: 10),
          child: Container(height: 0.75, color: p.separator),
        ));
        continue;
      }
      final heading = RegExp(r'^(#{1,6})\s+(.*)$').firstMatch(line);
      if (heading != null) {
        final level = heading.group(1)!.length;
        final size = switch (level) { 1 => 21.0, 2 => 18.0, 3 => 16.0, _ => 15.0 };
        gap(level <= 2 ? 10 : 6);
        blocks.add(Text(
          stripInlineMarkdown(heading.group(2)!),
          style:
              body.copyWith(fontSize: size, fontWeight: uiWeight(FontWeight.w700), height: 1.35, letterSpacing: -0.2),
        ));
        gap(4);
        continue;
      }
      final check = RegExp(r'^[-*+]\s+\[([ xX])\]\s+(.*)$').firstMatch(line);
      if (check != null) {
        final done = check.group(1)!.toLowerCase() == 'x';
        blocks.add(_bulletRow(
          lead: Icon(done ? BotSeatIcons.checkCircle : BotSeatIcons.circle,
              size: 16, color: done ? theme.accent.color : p.faint),
          text: Text(
            stripInlineMarkdown(check.group(2)!),
            style: body.copyWith(
              color: done ? p.muted : p.text,
              decoration: done ? TextDecoration.lineThrough : TextDecoration.none,
              decorationColor: p.muted,
            ),
          ),
        ));
        continue;
      }
      final bullet = RegExp(r'^[-*+]\s+(.*)$').firstMatch(line);
      if (bullet != null) {
        blocks.add(_bulletRow(
          lead: Container(width: 5, height: 5, decoration: BoxDecoration(color: p.muted, shape: BoxShape.circle)),
          text: Text(stripInlineMarkdown(bullet.group(1)!), style: body),
        ));
        continue;
      }
      final ordered = RegExp(r'^(\d+)[.)]\s+(.*)$').firstMatch(line);
      if (ordered != null) {
        blocks.add(_bulletRow(
          lead:
              Text('${ordered.group(1)}.', style: body.copyWith(color: p.muted, fontWeight: uiWeight(FontWeight.w600))),
          text: Text(stripInlineMarkdown(ordered.group(2)!), style: body),
        ));
        continue;
      }
      if (line.startsWith('>')) {
        blocks.add(Container(
          margin: const EdgeInsets.symmetric(vertical: 3),
          padding: const EdgeInsets.only(left: 12),
          decoration: BoxDecoration(border: Border(left: BorderSide(color: p.separator, width: 3))),
          child:
              Text(stripInlineMarkdown(line.replaceFirst(RegExp(r'^>\s?'), '')), style: body.copyWith(color: p.text2)),
        ));
        continue;
      }
      blocks.add(Text(stripInlineMarkdown(line), style: body));
    }

    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: blocks);
  }

  Widget _bulletRow({required Widget lead, required Widget text}) => Padding(
        padding: const EdgeInsets.symmetric(vertical: 2),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            SizedBox(width: 22, height: 24, child: Align(alignment: Alignment.centerLeft, child: lead)),
            Expanded(child: text),
          ],
        ),
      );
}
