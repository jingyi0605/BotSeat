import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'note_editor_screen.dart';
import 'outcome_sub_screens.dart';
import 'outcomes_store.dart';
import 'outcomes_workspace_screen.dart';
import 'widgets/note_kit.dart';
import 'widgets/workspace_kit.dart';

const double _kWideBreakpoint = 720;
const double _kListPaneWidth = 304;
const double _kPaneGap = 16;
const double _kDetailMaxWidth = 820;
const Duration _kPaneDuration = Duration(milliseconds: 240);

/// Top-level Notes tab (`笔记`), sibling to Goals, Calendar, and Library.
/// On wide layouts (`width >= 720`), shows an animated collapsible notes list
/// on the left with an editorial read view on the right; on phone screens,
/// tapping a note opens [NoteEditorScreen].
class NotesTab extends StatefulWidget {
  const NotesTab({
    super.key,
    required this.bottomBar,
    required this.onOpenTab,
    required this.onAdd,
  });

  final Widget bottomBar;
  final ValueChanged<OutcomesTab> onOpenTab;
  final VoidCallback onAdd;

  @override
  State<NotesTab> createState() => _NotesTabState();
}

class _NotesTabState extends State<NotesTab> with NoticeState<NotesTab> {
  String _query = '';
  bool _listCollapsed = false;
  String? _selectedId;

  void _openEditor(LibraryEntry entry) {
    Navigator.of(context).push<void>(
      SpatialDepthPageRoute<void>(builder: (_) => NoteEditorScreen(entry: entry)),
    );
  }

  /// Pinned first, then most recently updated; store order breaks ties.
  List<LibraryEntry> _sorted(List<LibraryEntry> notes) {
    final indexed = <(int, LibraryEntry)>[for (var i = 0; i < notes.length; i++) (i, notes[i])];
    indexed.sort((a, b) {
      if (a.$2.pinned != b.$2.pinned) return a.$2.pinned ? -1 : 1;
      final ta = a.$2.updatedAt;
      final tb = b.$2.updatedAt;
      if (ta != null && tb != null && ta != tb) return tb.compareTo(ta);
      if (ta != null && tb == null) return -1;
      if (ta == null && tb != null) return 1;
      return a.$1.compareTo(b.$1);
    });
    return <LibraryEntry>[for (final e in indexed) e.$2];
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    final q = _query.trim().toLowerCase();
    final allNotes = store.visibleLibrary
        .where((e) => e.kind == LibraryKind.note && !e.trashed && !e.archived)
        .toList(growable: false);
    final notes = _sorted(allNotes.where((e) {
      if (q.isEmpty) return true;
      return s.text(e.title).toLowerCase().contains(q) || noteBody(e, s).toLowerCase().contains(q);
    }).toList());

    return LayoutBuilder(
      builder: (context, constraints) {
        final isWide = constraints.maxWidth >= _kWideBreakpoint;
        final selected = notes.where((n) => n.id == _selectedId).firstOrNull ?? notes.firstOrNull;
        final latest = _sorted(allNotes).where((n) => n.updatedAt != null).firstOrNull?.updatedAt;

        final header = _NotesHeader(total: allNotes.length, latest: latest);
        final newNoteButton = GlassIconCapsuleButton(
          key: const ValueKey<String>('outcomes-intake-button'),
          icon: BotSeatIcons.plus,
          semanticLabel: s.tr('新建笔记', 'New Note'),
          haptic: HapticEffect.mediumImpact,
          onPressed: widget.onAdd,
        );

        if (isWide) {
          final list = _NotesListColumn(
            notes: notes,
            query: q,
            selectedId: selected?.id,
            compact: true,
            onQueryChanged: (v) => setState(() => _query = v),
            onSelect: (entry) => setState(() => _selectedId = entry.id),
            onAdd: widget.onAdd,
          );
          return FeatureScaffold(
            wrapBudget: false,
            bottomBar: widget.bottomBar,
            leading: const GlassBackButton(),
            embeddedTrailing: <Widget>[
              PaneHeaderIconButton(
                key: const ValueKey<String>('notes-list-toggle-btn'),
                icon: BotSeatIcons.sidebar,
                active: !_listCollapsed,
                semanticLabel: _listCollapsed ? s.tr('展开笔记列表', 'Show notes list') : s.tr('收起笔记列表', 'Hide notes list'),
                onPressed: () => setState(() => _listCollapsed = !_listCollapsed),
              ),
            ],
            trailing: <Widget>[
              GlassIconCapsuleButton(
                key: const ValueKey<String>('notes-list-toggle-btn'),
                icon: BotSeatIcons.sidebar,
                color: _listCollapsed ? null : BotSeatTheme.of(context).accent.color,
                semanticLabel: _listCollapsed ? s.tr('展开笔记列表', 'Show notes list') : s.tr('收起笔记列表', 'Hide notes list'),
                onPressed: () => setState(() => _listCollapsed = !_listCollapsed),
              ),
              newNoteButton,
            ],
        children: <Widget>[
          noticeSlot(),
          header,
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                TweenAnimationBuilder<double>(
                  tween: Tween<double>(end: _listCollapsed ? 0 : 1),
                  duration: _kPaneDuration,
                  curve: Curves.easeOutCubic,
                  child: SizedBox(width: _kListPaneWidth, child: list),
                  builder: (context, t, child) => IgnorePointer(
                    key: const ValueKey<String>('notes-list-pane'),
                    ignoring: _listCollapsed,
                    child: ExcludeSemantics(
                      excluding: _listCollapsed,
                      child: ClipRect(
                        child: Align(
                          alignment: Alignment.topRight,
                          widthFactor: t.clamp(0.0, 1.0),
                          child: Opacity(
                            opacity: t.clamp(0.0, 1.0),
                            child: Padding(padding: const EdgeInsets.only(right: _kPaneGap), child: child),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
                Expanded(
                  child: Align(
                    alignment: Alignment.topCenter,
                    child: ConstrainedBox(
                      constraints: const BoxConstraints(maxWidth: _kDetailMaxWidth),
                      child: AnimatedSwitcher(
                        duration: const Duration(milliseconds: 200),
                        switchInCurve: Curves.easeOutCubic,
                        switchOutCurve: Curves.easeInCubic,
                        layoutBuilder: (current, previous) => Stack(
                          alignment: Alignment.topCenter,
                          children: <Widget>[...previous, if (current != null) current],
                        ),
                        child: selected == null
                            ? _NotesEmptyCard(
                                key: const ValueKey<String>('notes-detail-empty'),
                                searching: q.isNotEmpty,
                                onAdd: widget.onAdd,
                              )
                            : _NoteDetailPane(
                                key: ValueKey<String>('notes-detail-${selected.id}'),
                                entry: selected,
                                onEdit: () => _openEditor(selected),
                              ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      );
    }

        return FeatureScaffold(
          wrapBudget: false,
          bottomBar: widget.bottomBar,
          leading: const GlassBackButton(),
          trailing: <Widget>[newNoteButton],
          children: <Widget>[
            noticeSlot(),
            header,
            _NotesListColumn(
              notes: notes,
              query: q,
              selectedId: null,
              compact: false,
              onQueryChanged: (v) => setState(() => _query = v),
              onSelect: (entry) {
                setState(() => _selectedId = entry.id);
                _openEditor(entry);
              },
              onAdd: widget.onAdd,
            ),
          ],
        );
      },
    );
  }
}

/// Large editorial title with a quiet summary line.
class _NotesHeader extends StatelessWidget {
  const _NotesHeader({required this.total, required this.latest});

  final int total;
  final DateTime? latest;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final summary = <String>[
      s.tr('共 $total 篇', '$total note${total == 1 ? '' : 's'}'),
      if (latest != null) s.tr('最近更新 ${noteRelativeTime(latest, s)}', 'Updated ${noteRelativeTime(latest, s)}'),
    ].join(' · ');
    return Padding(
      padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX + 2, 4, BotSeatMetrics.pagePaddingX, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text(s.tr('笔记', 'Notes'), style: theme.typography.largeTitle.copyWith(color: p.text)),
          const SizedBox(height: 2),
          Text(summary, key: const ValueKey<String>('notes-summary'), style: theme.typography.secondary),
        ],
      ),
    );
  }
}

class _NotesListColumn extends StatelessWidget {
  const _NotesListColumn({
    required this.notes,
    required this.query,
    required this.selectedId,
    required this.compact,
    required this.onQueryChanged,
    required this.onSelect,
    required this.onAdd,
  });

  final List<LibraryEntry> notes;
  final String query;
  final String? selectedId;

  /// Wide split pane: no outer page insets (the split row owns them).
  final bool compact;
  final ValueChanged<String> onQueryChanged;
  final ValueChanged<LibraryEntry> onSelect;
  final VoidCallback onAdd;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final cardMargin = compact ? EdgeInsets.zero : null;
    final labelInset = compact ? 2.0 : BotSeatMetrics.pagePaddingX + 2;
    final pinned = query.isEmpty ? notes.where((n) => n.pinned).toList() : const <LibraryEntry>[];
    final rest = query.isEmpty ? notes.where((n) => !n.pinned).toList() : notes;

    Widget card(List<LibraryEntry> rows) => FeatureCard(
          margin: cardMargin,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              for (int i = 0; i < rows.length; i++) ...<Widget>[
                if (i > 0) _InsetHairline(),
                _NoteRow(
                  key: ValueKey<String>('notes-row-${rows[i].id}'),
                  entry: rows[i],
                  selected: rows[i].id == selectedId,
                  // The "Pinned" section header already conveys pinning.
                  showPinned: query.isNotEmpty,
                  onTap: () => onSelect(rows[i]),
                ),
              ],
            ],
          ),
        );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        SearchPillField(
          key: const ValueKey<String>('notes-search-input'),
          placeholder: s.tr('搜索笔记…', 'Search notes…'),
          onChanged: onQueryChanged,
          margin: compact ? EdgeInsets.zero : const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
        ),
        if (notes.isEmpty) ...<Widget>[
          const SizedBox(height: 12),
          if (compact)
            FeatureCard(
              margin: cardMargin,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 22),
                child: Text(
                  query.isEmpty ? s.tr('暂无笔记', 'No notes yet') : s.tr('没有匹配的笔记', 'No matching notes'),
                  textAlign: TextAlign.center,
                  style: BotSeatTheme.of(context).typography.secondary,
                ),
              ),
            )
          else
            _NotesEmptyCard(searching: query.isNotEmpty, onAdd: onAdd),
        ] else ...<Widget>[
          if (pinned.isNotEmpty) ...<Widget>[
            _SectionLabel(icon: BotSeatIcons.pin, title: s.tr('置顶', 'Pinned'), count: pinned.length, inset: labelInset),
            card(pinned),
          ],
          if (rest.isNotEmpty) ...<Widget>[
            _SectionLabel(
              icon: query.isEmpty ? BotSeatIcons.clock : BotSeatIcons.search,
              title: query.isNotEmpty
                  ? s.tr('搜索结果', 'Results')
                  : (pinned.isEmpty ? s.tr('最近编辑', 'Recently edited') : s.tr('其他笔记', 'Other notes')),
              count: rest.length,
              inset: labelInset,
            ),
            card(rest),
          ],
        ],
      ],
    );
  }
}

class _SectionLabel extends StatelessWidget {
  const _SectionLabel({required this.icon, required this.title, required this.count, required this.inset});

  final IconData icon;
  final String title;
  final int count;
  final double inset;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: EdgeInsets.fromLTRB(inset, 16, inset, 7),
      child: Row(
        children: <Widget>[
          Icon(icon, size: 12, color: p.muted),
          const SizedBox(width: 5),
          Text(title, style: theme.typography.sectionHeader.copyWith(color: p.text2)),
          const SizedBox(width: 6),
          Text('$count', style: theme.typography.caption.copyWith(color: p.faint, fontWeight: FontWeight.w500)),
        ],
      ),
    );
  }
}

class _InsetHairline extends StatelessWidget {
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(left: 16),
        child: Container(height: 0.75, color: BotSeatTheme.of(context).palette.hairline),
      );
}

/// One note in the list: bold title + relative time, 2-line plain snippet,
/// and a compact badge row. Press feedback and an accent rail when selected.
class _NoteRow extends StatefulWidget {
  const _NoteRow({
    super.key,
    required this.entry,
    required this.selected,
    required this.onTap,
    this.showPinned = true,
  });

  final LibraryEntry entry;
  final bool selected;
  final bool showPinned;
  final VoidCallback onTap;

  @override
  State<_NoteRow> createState() => _NoteRowState();
}

class _NoteRowState extends State<_NoteRow> {
  bool _pressed = false;

  void _setPressed(bool v) {
    if (_pressed != v) setState(() => _pressed = v);
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final entry = widget.entry;
    final title = s.text(entry.title).trim();
    final snippet = noteSnippet(noteBody(entry, s), title: title);
    final time = noteRelativeTime(entry.updatedAt, s);
    final badges = noteMetaBadges(context, entry, showPinned: widget.showPinned);
    final accent = theme.accent.color;
    final bg = widget.selected
        ? accent.withValues(alpha: theme.isDark ? 0.16 : 0.08)
        : (_pressed ? p.text.withValues(alpha: 0.05) : const Color(0x00000000));

    return Semantics(
      button: true,
      selected: widget.selected,
      label: title,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: (_) => _setPressed(true),
        onTapCancel: () => _setPressed(false),
        onTapUp: (_) => _setPressed(false),
        onTap: () {
          playHaptic(HapticEffect.lightTap);
          widget.onTap();
        },
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 160),
          curve: Curves.easeOutCubic,
          color: bg,
          child: Stack(
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 13, 14, 13),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    Text(
                      title.isEmpty ? s.tr('无标题笔记', 'Untitled note') : title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.rowTitle.copyWith(
                        color: p.text,
                        fontSize: 15,
                        fontWeight: uiWeight(FontWeight.w700),
                      ),
                    ),
                    const SizedBox(height: 4),
                    Row(
                      crossAxisAlignment: CrossAxisAlignment.center,
                      children: <Widget>[
                        if (time.isNotEmpty) ...<Widget>[
                          Builder(
                            builder: (context) {
                              final ageHours = entry.updatedAt == null
                                  ? 999
                                  : DateTime.now().difference(entry.updatedAt!).inHours;
                              final tone = ageHours < 24
                                  ? StatusTone.pendingAcceptance
                                  : (ageHours < 24 * 7 ? StatusTone.pendingDecision : StatusTone.todo);
                              final colors = p.status(tone);
                              return Container(
                                height: 19,
                                padding: const EdgeInsets.symmetric(horizontal: 7),
                                alignment: Alignment.center,
                                decoration: BoxDecoration(
                                  color: colors.background,
                                  borderRadius: BorderRadius.circular(999),
                                ),
                                child: Text(
                                  time,
                                  maxLines: 1,
                                  style: theme.typography.tag.copyWith(
                                    color: colors.foreground,
                                    fontSize: 10.5,
                                    fontWeight: uiWeight(FontWeight.w600),
                                  ),
                                ),
                              );
                            },
                          ),
                          const SizedBox(width: 7),
                        ],
                        Expanded(
                          child: Text(
                            snippet.isEmpty ? s.tr('暂无正文内容', 'No additional text') : snippet,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: theme.typography.secondary.copyWith(
                              color: snippet.isEmpty ? p.faint : p.muted,
                              fontSize: 13,
                              height: 1.4,
                            ),
                          ),
                        ),
                      ],
                    ),
                    if (badges.isNotEmpty) ...<Widget>[
                      const SizedBox(height: 9),
                      Wrap(spacing: 5, runSpacing: 5, children: badges),
                    ],
                  ],
                ),
              ),
              Positioned(
                left: 0,
                top: 12,
                bottom: 12,
                child: AnimatedOpacity(
                  duration: const Duration(milliseconds: 160),
                  opacity: widget.selected ? 1 : 0,
                  child: Container(
                    width: 3,
                    decoration: BoxDecoration(
                      color: accent,
                      borderRadius: const BorderRadius.horizontal(right: Radius.circular(3)),
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Icon + short guidance + quick create action.
class _NotesEmptyCard extends StatelessWidget {
  const _NotesEmptyCard({super.key, required this.searching, required this.onAdd});

  final bool searching;
  final VoidCallback onAdd;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final wide = MediaQuery.sizeOf(context).width >= _kWideBreakpoint;
    return FeatureCard(
      key: const ValueKey<String>('notes-empty-state'),
      margin: wide ? EdgeInsets.zero : null,
      radius: 20,
      child: EmptyStateCard(
        icon: searching ? BotSeatIcons.search : BotSeatIcons.doc,
        title: searching ? s.tr('没有匹配的笔记', 'No matching notes') : s.tr('还没有笔记', 'No notes yet'),
        message: searching
            ? s.tr('换个关键词试试，或直接新建一篇。', 'Try another keyword, or start a new note.')
            : s.tr('随手记录想法、会议与清单，之后可一键转为待办或交给机器人处理。',
                'Capture ideas, meetings and checklists — turn them into to-dos or hand them to a bot later.'),
        action: InlinePill(
          key: const ValueKey<String>('notes-empty-create'),
          label: s.tr('新建笔记', 'New note'),
          icon: BotSeatIcons.plus,
          primary: true,
          onTap: onAdd,
        ),
      ),
    );
  }
}

/// Editorial read view for the selected note on wide layouts.
class _NoteDetailPane extends StatelessWidget {
  const _NoteDetailPane({super.key, required this.entry, required this.onEdit});

  final LibraryEntry entry;
  final VoidCallback onEdit;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final body = noteBody(entry, s);
    final title = s.text(entry.title).trim();
    final time = noteRelativeTime(entry.updatedAt, s);
    final badges = noteMetaBadges(context, entry);
    final linked = <LibraryLinkedOutcome>[...noteLinkedTodos(entry), ...noteLinkedGoals(entry)];

    return FeatureCard(
      margin: EdgeInsets.zero,
      radius: 20,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(28, 24, 28, 28),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      if (time.isNotEmpty) ...<Widget>[
                        Row(
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            Icon(BotSeatIcons.clock, size: 12, color: p.faint),
                            const SizedBox(width: 4),
                            Text(s.tr('编辑于 $time', 'Edited $time'), style: theme.typography.caption),
                          ],
                        ),
                        const SizedBox(height: 6),
                      ],
                      Text(
                        title.isEmpty ? s.tr('无标题笔记', 'Untitled note') : title,
                        style: theme.typography.largeTitle.copyWith(color: p.text, fontSize: 24, height: 1.28),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 16),
                InlinePill(
                  key: const ValueKey<String>('notes-detail-edit'),
                  label: s.tr('编辑', 'Edit'),
                  icon: BotSeatIcons.pencil,
                  primary: true,
                  onTap: onEdit,
                ),
              ],
            ),
            if (badges.isNotEmpty) ...<Widget>[
              const SizedBox(height: 12),
              Wrap(spacing: 6, runSpacing: 6, children: badges),
            ],
            const SizedBox(height: 18),
            Container(height: 0.75, color: p.hairline),
            const SizedBox(height: 18),
            if (body.trim().isEmpty)
              Text(
                s.tr('暂无正文内容，点击「编辑」开始书写。', 'No content yet — tap Edit to start writing.'),
                style: theme.typography.body.copyWith(color: p.faint, fontStyle: FontStyle.italic),
              )
            else
              NoteMarkdownPreview(markdown: body),
            if (linked.isNotEmpty) ...<Widget>[
              const SizedBox(height: 26),
              Container(height: 0.75, color: p.hairline),
              const SizedBox(height: 14),
              Text(s.tr('待办与目标', 'To-dos & goals'), style: theme.typography.sectionHeader.copyWith(color: p.text2)),
              const SizedBox(height: 6),
              for (final link in linked)
                GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: () => Navigator.of(context).push<void>(
                    SpatialDepthPageRoute<void>(builder: (_) => OutcomeDetailScreen(outcomeId: link.id)),
                  ),
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(minHeight: 40),
                    child: Row(
                      children: <Widget>[
                        Icon(
                          link.kind == 'todo'
                              ? (isFinishedLinkStatus(link.status) ? BotSeatIcons.checkCircle : BotSeatIcons.circle)
                              : BotSeatIcons.target,
                          size: 15,
                          color: p.muted,
                        ),
                        const SizedBox(width: 10),
                        Expanded(
                          child: Text(
                            link.title,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: theme.typography.body.copyWith(color: p.text),
                          ),
                        ),
                        const SizedBox(width: 8),
                        LinkStatusPill(status: link.status, kind: link.kind),
                      ],
                    ),
                  ),
                ),
            ],
          ],
        ),
      ),
    );
  }
}
