import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../l10n/app_strings.dart';

/// Block-level markdown node produced by [parseMarkdown].
@immutable
class MdBlock {
  const MdBlock(this.type, {this.text = '', this.level = 0, this.items = const <String>[], this.rows = const <List<String>>[], this.lang = '', this.ordered = false, this.closed = true});

  /// `h`, `p`, `code`, `list`, `quote`, `table`, `hr`, `math`.
  final String type;
  final String text;
  final int level;
  final List<String> items;
  final List<List<String>> rows;
  final String lang;
  final bool ordered;

  /// False for a code fence still being streamed.
  final bool closed;
}

final RegExp _orderedItem = RegExp(r'^\d+[.)]\s+');
final RegExp _bulletItem = RegExp(r'^[-*•]\s+');
final RegExp _tableSep = RegExp(r'^\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?$');

/// Streaming-tolerant markdown block parser (headings, paragraphs, fenced
/// code, lists, quotes, tables, rules and `$$` math blocks).
List<MdBlock> parseMarkdown(String source) {
  final lines = source.replaceAll('\r\n', '\n').split('\n');
  final blocks = <MdBlock>[];
  var i = 0;
  while (i < lines.length) {
    final raw = lines[i];
    final line = raw.trimRight();
    final trimmed = line.trimLeft();
    if (trimmed.isEmpty) {
      i++;
      continue;
    }
    if (trimmed.startsWith('```')) {
      final lang = trimmed.substring(3).trim();
      final body = <String>[];
      i++;
      var closed = false;
      while (i < lines.length) {
        if (lines[i].trimLeft().startsWith('```')) {
          closed = true;
          i++;
          break;
        }
        body.add(lines[i]);
        i++;
      }
      blocks.add(MdBlock('code', text: body.join('\n'), lang: lang, closed: closed));
      continue;
    }
    if (trimmed.startsWith(r'$$')) {
      final body = <String>[];
      final rest = trimmed.substring(2);
      if (rest.endsWith(r'$$') && rest.length > 2) {
        blocks.add(MdBlock('math', text: rest.substring(0, rest.length - 2).trim()));
        i++;
        continue;
      }
      if (rest.isNotEmpty) body.add(rest);
      i++;
      while (i < lines.length && !lines[i].trim().startsWith(r'$$')) {
        body.add(lines[i].trim());
        i++;
      }
      i++;
      blocks.add(MdBlock('math', text: body.join(' ')));
      continue;
    }
    final heading = RegExp(r'^(#{1,6})\s+(.*)$').firstMatch(trimmed);
    if (heading != null) {
      blocks.add(MdBlock('h', level: heading.group(1)!.length, text: heading.group(2)!));
      i++;
      continue;
    }
    if (RegExp(r'^(-{3,}|\*{3,})$').hasMatch(trimmed)) {
      blocks.add(const MdBlock('hr'));
      i++;
      continue;
    }
    if (trimmed.startsWith('|')) {
      final rows = <List<String>>[];
      while (i < lines.length && lines[i].trimLeft().startsWith('|')) {
        final row = lines[i].trim();
        if (!_tableSep.hasMatch(row)) {
          var cells = row.split('|');
          if (cells.isNotEmpty && cells.first.trim().isEmpty) cells = cells.sublist(1);
          if (cells.isNotEmpty && cells.last.trim().isEmpty) cells = cells.sublist(0, cells.length - 1);
          rows.add(cells.map((c) => c.trim()).toList());
        }
        i++;
      }
      blocks.add(MdBlock('table', rows: rows));
      continue;
    }
    if (trimmed.startsWith('>')) {
      final body = <String>[];
      while (i < lines.length && lines[i].trimLeft().startsWith('>')) {
        body.add(lines[i].trimLeft().substring(1).trimLeft());
        i++;
      }
      blocks.add(MdBlock('quote', text: body.join('\n')));
      continue;
    }
    if (_bulletItem.hasMatch(trimmed) || _orderedItem.hasMatch(trimmed)) {
      final ordered = _orderedItem.hasMatch(trimmed);
      final items = <String>[];
      while (i < lines.length) {
        final t = lines[i].trim();
        if (ordered ? _orderedItem.hasMatch(t) : _bulletItem.hasMatch(t)) {
          items.add(t.replaceFirst(ordered ? _orderedItem : _bulletItem, ''));
          i++;
        } else {
          break;
        }
      }
      blocks.add(MdBlock('list', items: items, ordered: ordered));
      continue;
    }
    final para = <String>[];
    while (i < lines.length) {
      final t = lines[i].trim();
      if (t.isEmpty || t.startsWith('```') || t.startsWith('#') || t.startsWith('|') || t.startsWith('>') || _bulletItem.hasMatch(t) || _orderedItem.hasMatch(t) || t.startsWith(r'$$')) {
        break;
      }
      para.add(t);
      i++;
    }
    blocks.add(MdBlock('p', text: para.join('\n')));
  }
  return blocks;
}

/// Inline styled run.
@immutable
class _Run {
  const _Run(this.text, {this.bold = false, this.italic = false, this.code = false, this.link = false, this.math = false});
  final String text;
  final bool bold;
  final bool italic;
  final bool code;
  final bool link;
  final bool math;
}

final RegExp _inline = RegExp(r'(\*\*[^*]+\*\*|__[^_]+__|`[^`]+`|\[[^\]]+\]\([^)]+\)|\$[^$\n]+\$|\*[^*\n]+\*|_[^_\n]+_)');

List<_Run> _parseInline(String text) {
  final runs = <_Run>[];
  var last = 0;
  for (final m in _inline.allMatches(text)) {
    if (m.start > last) runs.add(_Run(text.substring(last, m.start)));
    final s = m.group(0)!;
    if (s.startsWith('**') || s.startsWith('__')) {
      runs.add(_Run(s.substring(2, s.length - 2), bold: true));
    } else if (s.startsWith('`')) {
      runs.add(_Run(s.substring(1, s.length - 1), code: true));
    } else if (s.startsWith('[')) {
      final close = s.indexOf('](');
      runs.add(_Run(s.substring(1, close), link: true));
    } else if (s.startsWith(r'$')) {
      runs.add(_Run(s.substring(1, s.length - 1), math: true));
    } else {
      runs.add(_Run(s.substring(1, s.length - 1), italic: true));
    }
    last = m.end;
  }
  if (last < text.length) runs.add(_Run(text.substring(last)));
  return runs;
}

/// Splits [text] into spans, tinting every case-insensitive match of
/// [highlight] (document-viewer search).
List<InlineSpan> highlightSpans(String text, TextStyle style, String? highlight, Color highlightColor) {
  final q = highlight?.trim() ?? '';
  if (q.isEmpty) return <InlineSpan>[TextSpan(text: text, style: style)];
  final lower = text.toLowerCase();
  final needle = q.toLowerCase();
  final spans = <InlineSpan>[];
  var start = 0;
  while (true) {
    final idx = lower.indexOf(needle, start);
    if (idx < 0) break;
    if (idx > start) spans.add(TextSpan(text: text.substring(start, idx), style: style));
    spans.add(TextSpan(text: text.substring(idx, idx + needle.length), style: style.copyWith(backgroundColor: highlightColor)));
    start = idx + needle.length;
  }
  if (start < text.length) spans.add(TextSpan(text: text.substring(start), style: style));
  return spans;
}

/// Builds inline spans for markdown text with the theme typography.
TextSpan markdownInline(BuildContext context, String text, TextStyle base, {String? highlight}) {
  final theme = BotSeatTheme.of(context);
  final p = theme.palette;
  final hl = const Color(0x66FFD60A);
  final children = <InlineSpan>[];
  for (final r in _parseInline(text)) {
    var style = base;
    if (r.bold) style = style.copyWith(fontWeight: FontWeight.w700);
    if (r.italic) style = style.copyWith(fontStyle: FontStyle.italic);
    if (r.link) style = style.copyWith(color: p.link);
    if (r.code || r.math) {
      style = theme.typography.mono.copyWith(
        fontSize: (base.fontSize ?? 14) - 1,
        color: r.math ? p.text2 : p.text,
        fontStyle: r.math ? FontStyle.italic : FontStyle.normal,
        backgroundColor: p.surface,
      );
    }
    children.addAll(highlightSpans(r.code ? '\u2009${r.text}\u2009' : r.text, style, highlight, hl));
  }
  return TextSpan(style: base, children: children);
}

/// Full-width markdown renderer used for assistant replies (no bubble),
/// markdown documents and streaming output.
class MarkdownView extends StatelessWidget {
  const MarkdownView({super.key, required this.data, this.baseStyle, this.highlight, this.streaming = false});

  final String data;
  final TextStyle? baseStyle;
  final String? highlight;

  /// Shows a blinking-free caret block at the end while streaming.
  final bool streaming;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final body = baseStyle ?? theme.typography.body.copyWith(fontSize: 14.5, height: 1.45, letterSpacing: -0.1);
    final blocks = parseMarkdown(data);
    final children = <Widget>[];
    for (var i = 0; i < blocks.length; i++) {
      final b = blocks[i];
      if (i > 0) children.add(const SizedBox(height: 8));
      switch (b.type) {
        case 'h':
          final size = b.level <= 1 ? 19.0 : (b.level == 2 ? 16.5 : 15.0);
          children.add(Text.rich(
            markdownInline(context, b.text, body.copyWith(fontSize: size, fontWeight: FontWeight.w700, letterSpacing: -0.3, height: 1.3), highlight: highlight),
          ));
        case 'p':
          children.add(Text.rich(markdownInline(context, b.text, body, highlight: highlight)));
        case 'code':
          children.add(CodeBlockCard(code: b.text, language: b.lang, streaming: !b.closed));
        case 'math':
          children.add(Container(
            width: double.infinity,
            padding: const EdgeInsets.symmetric(vertical: 8, horizontal: 10),
            decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(10)),
            child: Text(b.text, textAlign: TextAlign.center, style: theme.typography.mono.copyWith(fontStyle: FontStyle.italic, fontSize: 14)),
          ));
        case 'list':
          children.add(Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              for (var j = 0; j < b.items.length; j++)
                Padding(
                  padding: const EdgeInsets.only(bottom: 3),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      SizedBox(
                        width: 20,
                        child: Text(b.ordered ? '${j + 1}.' : '•', style: body.copyWith(color: p.muted)),
                      ),
                      Expanded(child: Text.rich(markdownInline(context, b.items[j], body, highlight: highlight))),
                    ],
                  ),
                ),
            ],
          ));
        case 'quote':
          children.add(Container(
            padding: const EdgeInsets.only(left: 10),
            decoration: BoxDecoration(border: Border(left: BorderSide(color: p.separator, width: 3))),
            child: Text.rich(markdownInline(context, b.text, body.copyWith(color: p.text2), highlight: highlight)),
          ));
        case 'table':
          children.add(MarkdownTable(rows: b.rows, baseStyle: body, highlight: highlight));
        case 'hr':
          children.add(Container(height: 0.5, color: p.separator));
      }
    }
    if (streaming) {
      children.add(Padding(
        padding: const EdgeInsets.only(top: 2),
        child: Container(
          key: const ValueKey<String>('stream-caret'),
          width: 8,
          height: 15,
          decoration: BoxDecoration(color: p.text.withValues(alpha: 0.65), borderRadius: BorderRadius.circular(2)),
        ),
      ));
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: children);
  }
}

/// Horizontally scrollable markdown table.
class MarkdownTable extends StatelessWidget {
  const MarkdownTable({super.key, required this.rows, required this.baseStyle, this.highlight});

  final List<List<String>> rows;
  final TextStyle baseStyle;
  final String? highlight;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    if (rows.isEmpty) return const SizedBox.shrink();
    final cols = rows.map((r) => r.length).reduce((a, b) => a > b ? a : b);
    final small = baseStyle.copyWith(fontSize: 13);
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Container(
        decoration: BoxDecoration(
          color: p.card,
          borderRadius: BorderRadius.circular(12),
          boxShadow: <BoxShadow>[BoxShadow(color: p.hairline, spreadRadius: 0.5)],
        ),
        clipBehavior: Clip.antiAlias,
        child: Table(
          defaultColumnWidth: const IntrinsicColumnWidth(),
          border: TableBorder(horizontalInside: BorderSide(color: p.separator, width: 0.5)),
          children: <TableRow>[
            for (var r = 0; r < rows.length; r++)
              TableRow(
                decoration: r == 0 ? BoxDecoration(color: p.surface) : null,
                children: <Widget>[
                  for (var c = 0; c < cols; c++)
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 7),
                      child: Text.rich(markdownInline(
                        context,
                        c < rows[r].length ? rows[r][c] : '',
                        r == 0 ? small.copyWith(fontWeight: FontWeight.w600, color: p.text2) : small,
                        highlight: highlight,
                      )),
                    ),
                ],
              ),
          ],
        ),
      ),
    );
  }
}

/// Fenced code block with language label and copy button.
class CodeBlockCard extends StatefulWidget {
  const CodeBlockCard({super.key, required this.code, this.language = '', this.streaming = false});

  final String code;
  final String language;
  final bool streaming;

  @override
  State<CodeBlockCard> createState() => _CodeBlockCardState();
}

class _CodeBlockCardState extends State<CodeBlockCard> {
  bool _copied = false;

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: widget.code));
    playHaptic(HapticEffect.success);
    if (mounted) setState(() => _copied = true);
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Container(
      width: double.infinity,
      decoration: BoxDecoration(
        color: p.isDark ? const Color(0xFF1E1E20) : const Color(0xFFF5F5F7),
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: p.hairline, width: 0.5),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(11, 2, 2, 0),
            child: Row(
              children: <Widget>[
                Expanded(child: Text(widget.language.isEmpty ? 'code' : widget.language, style: theme.typography.caption)),
                GestureDetector(
                  key: const ValueKey<String>('code-copy'),
                  behavior: HitTestBehavior.opaque,
                  onTap: _copy,
                  child: SizedBox(
                    height: 32,
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Icon(_copied ? BotSeatIcons.check : BotSeatIcons.copy, size: 14, color: p.muted),
                          const SizedBox(width: 4),
                          Text(_copied ? context.tr('已复制', 'Copied') : context.strings.copy, style: theme.typography.caption),
                        ],
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.fromLTRB(11, 0, 11, 10),
            child: Text(widget.code, style: theme.typography.mono.copyWith(height: 1.5)),
          ),
        ],
      ),
    );
  }
}
