import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/chat/markdown_view.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:fleather/fleather.dart';
import 'package:flutter/widgets.dart';
import 'package:material_ui/material_ui.dart' show ColorScheme, Material, MaterialType, Theme, ThemeData;
import 'package:parchment/codecs.dart';

import 'outcome_sub_screens.dart';
import 'outcomes_store.dart';
import 'widgets/note_kit.dart';
import 'widgets/workspace_kit.dart';

const ParchmentMarkdownCodec _markdownCodec = ParchmentMarkdownCodec(unorderedListToken: '-');

ParchmentDocument _decodeMarkdownSafe(String markdown) {
  final trimmed = markdown.replaceAll('\r\n', '\n');
  if (trimmed.trim().isEmpty) return ParchmentDocument();
  try {
    return _markdownCodec.decode(trimmed);
  } catch (_) {
    final fallback = ParchmentDocument();
    fallback.insert(0, trimmed);
    return fallback;
  }
}

String _encodeMarkdownSafe(ParchmentDocument document) {
  try {
    final encoded = _markdownCodec.encode(document).trimRight();
    return encoded;
  } catch (_) {
    return document.toPlainText().trimRight();
  }
}

/// Spec 019.1 mobile WYSIWYG Markdown Note editor (`Fleather`) & collaboration screen inside Library.
class NoteEditorScreen extends StatefulWidget {
  const NoteEditorScreen({super.key, required this.entry});

  final LibraryEntry entry;

  @override
  State<NoteEditorScreen> createState() => _NoteEditorScreenState();
}

class _NoteEditorScreenState extends State<NoteEditorScreen> with NoticeState<NoteEditorScreen> {
  late LibraryEntry _entry = widget.entry;
  late final TextEditingController _titleCtrl = TextEditingController();
  late final TextEditingController _sourceCtrl = TextEditingController();
  late final TextEditingController _mentionCtrl = TextEditingController();
  final FocusNode _fleatherFocus = FocusNode();
  final FocusNode _titleFocus = FocusNode();
  FleatherController? _fleatherCtrl;
  StreamSubscription<ParchmentChange>? _docChangesSub;

  bool _initialized = false;
  bool _sourceMode = false;
  bool _wysiwygDirty = false;
  bool _saving = false;
  bool _busyAction = false;
  bool _syncingControllers = false;
  String? _selectedBotId;
  String _savedTitle = '';
  String _savedContent = '';
  bool _savedSyncToMemory = false;
  bool _syncToMemory = false;
  String _currentMarkdown = '';

  @override
  void initState() {
    super.initState();
    _sourceCtrl.addListener(_onSourceChanged);
    _titleCtrl.addListener(_onTitleChanged);
  }

  void _onTitleChanged() {
    if (mounted) setState(() {});
  }

  void _replaceFleatherController(String markdown) {
    final previous = _fleatherCtrl;
    _docChangesSub?.cancel();
    final next = FleatherController(document: _decodeMarkdownSafe(markdown));
    _fleatherCtrl = next;
    _wysiwygDirty = false;
    _docChangesSub = next.document.changes.listen(_onDocumentChanged);
    if (previous != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) => previous.dispose());
    }
  }

  void _onDocumentChanged(ParchmentChange _) {
    if (_syncingControllers || _sourceMode) return;
    final ctrl = _fleatherCtrl;
    if (ctrl == null) return;
    _wysiwygDirty = true;
    final encoded = _encodeMarkdownSafe(ctrl.document);
    if (encoded == _currentMarkdown) return;
    _currentMarkdown = encoded;
    _syncingControllers = true;
    _sourceCtrl.text = encoded;
    _syncingControllers = false;
    if (mounted) setState(() {});
  }

  void _onSourceChanged() {
    if (_syncingControllers || !_sourceMode) return;
    final next = _sourceCtrl.text;
    if (next == _currentMarkdown) return;
    _currentMarkdown = next;
    if (mounted) setState(() {});
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final s = S.of(context);
    final app = AppScope.read(context);
    _savedTitle = s.text(_entry.title);
    _savedContent = _entry.noteContent ?? (_entry.preview == null ? '' : s.text(_entry.preview!));
    _savedSyncToMemory = _entry.syncToMemory;
    _syncToMemory = _savedSyncToMemory;
    _currentMarkdown = _savedContent;
    _titleCtrl.text = _savedTitle;
    _syncingControllers = true;
    _sourceCtrl.text = _savedContent;
    _replaceFleatherController(_savedContent);
    _syncingControllers = false;
    _selectedBotId = app.bots.where((b) => b.isPrimary).firstOrNull?.id ?? app.bots.firstOrNull?.id;
    if (app.isLive) {
      unawaited(_hydrateLive(app));
    }
  }

  Future<void> _hydrateLive(AppController app) async {
    try {
      final fresh = await LiveBackendService.maybeOf(app)?.fetchLibraryEntry(_entry.id);
      if (!mounted || fresh == null) return;
      final freshTitle = fresh.title.resolve(S.of(context).locale);
      final freshContent = fresh.noteContent ?? fresh.preview?.resolve(S.of(context).locale) ?? '';
      final wasDirty = _isDirty;
      setState(() {
        _entry = fresh;
        _savedTitle = freshTitle;
        _savedContent = freshContent;
        _savedSyncToMemory = fresh.syncToMemory;
        if (!wasDirty) {
          _syncToMemory = fresh.syncToMemory;
          _currentMarkdown = freshContent;
          _titleCtrl.text = freshTitle;
          _syncingControllers = true;
          _sourceCtrl.text = freshContent;
          _replaceFleatherController(freshContent);
          _syncingControllers = false;
        }
      });
    } catch (_) {}
  }

  @override
  void dispose() {
    _sourceCtrl.removeListener(_onSourceChanged);
    _titleCtrl.removeListener(_onTitleChanged);
    _titleFocus.dispose();
    _docChangesSub?.cancel();
    _fleatherCtrl?.dispose();
    _fleatherFocus.dispose();
    _titleCtrl.dispose();
    _sourceCtrl.dispose();
    _mentionCtrl.dispose();
    super.dispose();
  }

  bool _isReadOnly(AppController app) => _entry.trashed || _entry.archived || app.enterpriseFailClosed;

  bool get _isDirty =>
      _titleCtrl.text != _savedTitle || _currentMarkdown != _savedContent || _syncToMemory != _savedSyncToMemory;

  LibraryEntry _mergePreservingNoteFields(LibraryEntry updated) => updated.copyWith(
        noteContent: updated.noteContent ?? _entry.noteContent ?? _currentMarkdown,
        syncToMemory: updated.syncToMemory || _entry.syncToMemory,
      );

  List<String> _extractUncheckedTodos(String md) {
    final out = <String>[];
    var inFence = false;
    for (final raw in md.split(RegExp(r'\r?\n'))) {
      final line = raw.trim();
      if (line.startsWith('```') || line.startsWith('~~~')) {
        inFence = !inFence;
        continue;
      }
      if (inFence) continue;
      final m = RegExp(r'^[-*+]\s+\[\s\]\s+(.+)$').firstMatch(line);
      if (m != null) {
        final t = m.group(1)!.trim();
        if (t.isNotEmpty) out.add(t);
      }
    }
    return out;
  }

  void _switchMode(bool toSource) {
    if (toSource == _sourceMode) return;
    _syncingControllers = true;
    if (toSource) {
      final ctrl = _fleatherCtrl;
      if (_wysiwygDirty && ctrl != null) {
        _currentMarkdown = _encodeMarkdownSafe(ctrl.document);
      }
      _sourceCtrl.text = _currentMarkdown;
    } else {
      _currentMarkdown = _sourceCtrl.text;
      _replaceFleatherController(_currentMarkdown);
    }
    _syncingControllers = false;
    setState(() => _sourceMode = toSource);
  }

  void _toggleInlineAttribute(AppController app, ParchmentAttribute<bool> attr) {
    final ctrl = _fleatherCtrl;
    if (_isReadOnly(app) || ctrl == null) return;
    final active = ctrl.getSelectionStyle().contains(attr);
    ctrl.formatSelection(active ? attr.unset : attr);
    _fleatherFocus.requestFocus();
  }

  void _toggleLineAttribute(AppController app, ParchmentAttribute<dynamic> attr) {
    final ctrl = _fleatherCtrl;
    if (_isReadOnly(app) || ctrl == null) return;
    final active = ctrl.getSelectionStyle().containsSame(attr);
    ctrl.formatSelection(active ? attr.unset : attr);
    _fleatherFocus.requestFocus();
  }

  Future<bool> _save({bool showToast = true}) async {
    final s = S.of(context);
    final app = AppScope.read(context);
    final title = _titleCtrl.text.trim();
    if (_isReadOnly(app) || _saving) return false;
    if (title.isEmpty) {
      showNotice(s.tr('请输入笔记标题', 'Please enter a note title'), error: true);
      return false;
    }
    final ctrl = _fleatherCtrl;
    if (!_sourceMode && _wysiwygDirty && ctrl != null) {
      _currentMarkdown = _encodeMarkdownSafe(ctrl.document);
    }
    setState(() => _saving = true);
    try {
      final body = _currentMarkdown;
      final syncChanged = _syncToMemory != _savedSyncToMemory;
      if (app.isLive && _entry.outcomeId != null) {
        final fresh = await LiveBackendService.maybeOf(app)?.saveLibraryNote(
          entryId: _entry.id,
          outcomeId: _entry.outcomeId!,
          title: title,
          description: body,
          expectedRevision: _entry.outcomeRevision ?? 1,
          syncToMemory: syncChanged ? _syncToMemory : null,
        );
        if (!mounted) return false;
        if (fresh != null) {
          setState(() {
            _entry = fresh;
            _savedTitle = title;
            _savedContent = body;
            _savedSyncToMemory = fresh.syncToMemory;
            _syncToMemory = fresh.syncToMemory;
            _wysiwygDirty = false;
          });
        }
      } else {
        final updated = _entry.copyWith(
          title: LocalizedText.same(title),
          preview: LocalizedText.same(body.trim()),
          noteContent: body,
          syncToMemory: _syncToMemory,
          outcomeRevision: (_entry.outcomeRevision ?? 1) + 1,
          updatedAt: DateTime.now(),
        );
        app.upsertLibraryEntry(updated);
        if (mounted) {
          setState(() {
            _entry = updated;
            _savedTitle = title;
            _savedContent = body;
            _savedSyncToMemory = _syncToMemory;
            _wysiwygDirty = false;
          });
        }
      }
      if (mounted && showToast) showNotice(s.tr('笔记已保存', 'Note saved'));
      return true;
    } catch (_) {
      if (mounted) showNotice(s.tr('保存失败，请重试', 'Save failed, please retry'), error: true);
      return false;
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  Future<bool> _ensureSaved() async {
    final ctrl = _fleatherCtrl;
    if (!_sourceMode && _wysiwygDirty && ctrl != null) {
      _currentMarkdown = _encodeMarkdownSafe(ctrl.document);
    }
    if (!_isDirty) return true;
    return _save(showToast: false);
  }

  Future<void> _mentionBot() async {
    final s = S.of(context);
    final app = AppScope.read(context);
    if (_isReadOnly(app) || _busyAction) return;
    final botId = _selectedBotId ?? app.bots.firstOrNull?.id;
    if (botId == null) {
      showNotice(s.tr('暂无可用机器人', 'No active bot available'), error: true);
      return;
    }
    setState(() => _busyAction = true);
    try {
      if (!await _ensureSaved()) return;
      if (!mounted) return;
      final prompt = _mentionCtrl.text.trim();
      String? channelId;
      if (app.isLive) {
        final res = await LiveBackendService.maybeOf(app)?.mentionBotFromLibraryNote(
          entryId: _entry.id,
          targetBotId: botId,
          prompt: prompt.isEmpty ? null : prompt,
        );
        channelId = res?.channelId;
      } else {
        channelId =
            app.conversationForBot(botId)?.id ?? app.botById(botId)?.dmChannelId ?? app.conversations.firstOrNull?.id;
      }
      if (!mounted || channelId == null || channelId.isEmpty) return;
      _mentionCtrl.clear();
      app.markConversationRead(channelId);
      await Navigator.of(context).pushNamed(AppRoutes.chatPath(channelId));
    } catch (_) {
      if (mounted) showNotice(s.tr('发送给机器人失败', 'Failed to mention bot'), error: true);
    } finally {
      if (mounted) setState(() => _busyAction = false);
    }
  }

  Future<void> _generateTodos({required String mode}) async {
    final s = S.of(context);
    final app = AppScope.read(context);
    if (_isReadOnly(app) || _busyAction) return;
    setState(() => _busyAction = true);
    try {
      if (!await _ensureSaved()) return;
      if (!mounted) return;
      final checklist = _extractUncheckedTodos(_currentMarkdown);
      final directItems = (mode == 'checklist' || mode == 'ai') && checklist.isNotEmpty
          ? checklist.map((t) => <String, Object?>{'title': t, 'description': _titleCtrl.text.trim()}).toList()
          : <Map<String, Object?>>[
              <String, Object?>{
                'title': _titleCtrl.text.trim(),
                'description': _currentMarkdown.trim(),
              },
            ];

      if (app.isLive) {
        final res = await LiveBackendService.maybeOf(app)?.generateLibraryNoteTodos(
          entryId: _entry.id,
          mode: mode == 'ai' ? 'ai' : 'direct',
          items: mode == 'ai' ? null : directItems,
          botId: _selectedBotId,
        );
        if (!mounted) return;
        if (res?.entry != null) {
          final merged = _mergePreservingNoteFields(res!.entry!);
          app.upsertLibraryEntry(merged);
          setState(() => _entry = merged);
        }
        showNotice(s.tr(
          '已保留原笔记并生成 ${res?.createdCount ?? 0} 条待办',
          'Kept note and created ${res?.createdCount ?? 0} to-do(s)',
        ));
      } else {
        final createdLinks = <LibraryLinkedOutcome>[
          for (final item in directItems)
            LibraryLinkedOutcome(
              id: 'todo-note-${DateTime.now().microsecondsSinceEpoch}-${item['title'].hashCode}',
              title: item['title'].toString(),
              kind: 'todo',
              status: 'open',
              relation: 'child',
              removable: false,
            ),
        ];
        final updated = _entry.copyWith(
          linkedOutcomes: <LibraryLinkedOutcome>[..._entry.linkedOutcomes, ...createdLinks],
        );
        app.upsertLibraryEntry(updated);
        if (mounted) {
          setState(() => _entry = updated);
          showNotice(s.tr(
            '已保留原笔记并生成 ${createdLinks.length} 条待办',
            'Kept note and created ${createdLinks.length} to-do(s)',
          ));
        }
      }
    } catch (_) {
      if (mounted) showNotice(s.tr('生成待办失败', 'Failed to generate to-dos'), error: true);
    } finally {
      if (mounted) setState(() => _busyAction = false);
    }
  }

  Future<void> _linkGoal() async {
    final s = S.of(context);
    final app = AppScope.read(context);
    if (_isReadOnly(app)) return;
    final store = OutcomesStore.of(app);
    final candidates = store.outcomes.where((o) => o.kind != 'note' && o.id != _entry.outcomeId).toList();
    if (candidates.isEmpty) {
      showNotice(s.tr('暂无可关联的目标', 'No goals available to link'));
      return;
    }
    final picked = await showOptionSheet<String>(
      context,
      title: s.tr('关联目标', 'Link Goal'),
      options: <SheetOption<String>>[
        for (final g in candidates) SheetOption<String>(value: g.id, label: s.text(g.title)),
      ],
    );
    if (picked == null || !mounted) return;
    if (app.isLive) {
      final updated = await LiveBackendService.maybeOf(app)?.addLibraryEntryLink(_entry.id, picked);
      if (updated != null && mounted) {
        final merged = _mergePreservingNoteFields(updated);
        app.upsertLibraryEntry(merged);
        setState(() => _entry = merged);
      }
    } else {
      final goal = candidates.firstWhere((g) => g.id == picked);
      final next = <LibraryLinkedOutcome>[
        ..._entry.linkedOutcomes.where((l) => l.id != goal.id),
        LibraryLinkedOutcome(
          id: goal.id,
          title: s.text(goal.title),
          kind: goal.kind,
          status: goal.rawStatus,
          relation: 'manual',
          removable: true,
        ),
      ];
      final updated = _entry.copyWith(linkedOutcomes: next, linkedGoals: next.where((l) => l.kind != 'todo').length);
      app.upsertLibraryEntry(updated);
      if (mounted) setState(() => _entry = updated);
    }
    if (mounted) showNotice(s.tr('已关联目标', 'Goal linked'));
  }

  Future<void> _unlinkGoal(String outcomeId) async {
    final s = S.of(context);
    final app = AppScope.read(context);
    if (_isReadOnly(app)) return;
    if (app.isLive) {
      final updated = await LiveBackendService.maybeOf(app)?.removeLibraryEntryLink(_entry.id, outcomeId);
      if (updated != null && mounted) {
        final merged = _mergePreservingNoteFields(updated);
        app.upsertLibraryEntry(merged);
        setState(() => _entry = merged);
      }
    } else {
      final next = _entry.linkedOutcomes.where((l) => !(l.id == outcomeId && l.removable)).toList();
      final updated = _entry.copyWith(linkedOutcomes: next, linkedGoals: next.where((l) => l.kind != 'todo').length);
      app.upsertLibraryEntry(updated);
      if (mounted) setState(() => _entry = updated);
    }
    if (mounted) showNotice(s.tr('已取消关联', 'Unlinked'));
  }

  void _openOutcome(String outcomeId) {
    Navigator.of(context).push<void>(
      SpatialDepthPageRoute<void>(builder: (_) => OutcomeDetailScreen(outcomeId: outcomeId)),
    );
  }

  FleatherThemeData _buildFleatherTheme(BotSeatThemeData theme) {
    final p = theme.palette;
    final baseStyle = theme.typography.body.copyWith(color: p.text, height: 1.55);
    const spacing = VerticalSpacing(top: 4, bottom: 8);
    return FleatherThemeData(
      bold: const TextStyle(fontWeight: FontWeight.w700),
      italic: const TextStyle(fontStyle: FontStyle.italic),
      underline: const TextStyle(decoration: TextDecoration.underline),
      strikethrough: const TextStyle(decoration: TextDecoration.lineThrough),
      inlineCode: InlineCodeThemeData(
        backgroundColor: p.background,
        radius: const Radius.circular(4),
        style: theme.typography.mono.copyWith(color: p.text, fontSize: 13),
      ),
      link: TextStyle(color: p.link, decoration: TextDecoration.underline),
      paragraph: TextBlockTheme(style: baseStyle, spacing: spacing),
      heading1: TextBlockTheme(
        style: baseStyle.copyWith(fontSize: 22, fontWeight: FontWeight.w700, height: 1.3),
        spacing: const VerticalSpacing(top: 10, bottom: 6),
      ),
      heading2: TextBlockTheme(
        style: baseStyle.copyWith(fontSize: 18.5, fontWeight: FontWeight.w700, height: 1.3),
        spacing: const VerticalSpacing(top: 8, bottom: 5),
      ),
      heading3: TextBlockTheme(
        style: baseStyle.copyWith(fontSize: 16, fontWeight: FontWeight.w600, height: 1.35),
        spacing: const VerticalSpacing(top: 6, bottom: 4),
      ),
      heading4: TextBlockTheme(
        style: baseStyle.copyWith(fontSize: 15, fontWeight: FontWeight.w600, color: p.text2),
        spacing: const VerticalSpacing(top: 6, bottom: 4),
      ),
      heading5: TextBlockTheme(
        style: baseStyle.copyWith(fontSize: 14, fontWeight: FontWeight.w600, color: p.text2),
        spacing: const VerticalSpacing(top: 4, bottom: 4),
      ),
      heading6: TextBlockTheme(
        style: baseStyle.copyWith(fontSize: 13.5, fontWeight: FontWeight.w600, color: p.muted),
        spacing: const VerticalSpacing(top: 4, bottom: 4),
      ),
      lists: TextBlockTheme(
        style: baseStyle,
        spacing: spacing,
        lineSpacing: const VerticalSpacing(bottom: 2),
      ),
      quote: TextBlockTheme(
        style: baseStyle.copyWith(color: p.text2),
        spacing: spacing,
        lineSpacing: const VerticalSpacing(top: 4, bottom: 2),
        decoration: BoxDecoration(
          border: BorderDirectional(start: BorderSide(width: 3, color: p.separator)),
        ),
      ),
      code: TextBlockTheme(
        style: theme.typography.mono.copyWith(color: p.text, fontSize: 12.5, height: 1.45),
        spacing: spacing,
        decoration: BoxDecoration(
          color: p.background,
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: p.separator),
        ),
      ),
      horizontalRule: HorizontalRuleThemeData(height: 16, thickness: 1, color: p.separator),
    );
  }

  Widget _formatButton({
    required BotSeatThemeData theme,
    String? label,
    IconData? icon,
    required String semanticLabel,
    required bool selected,
    required VoidCallback onTap,
    FontWeight fontWeight = FontWeight.w600,
    FontStyle fontStyle = FontStyle.normal,
  }) {
    final p = theme.palette;
    final fg = selected ? theme.accent.color : p.text2;
    return Semantics(
      button: true,
      selected: selected,
      label: semanticLabel,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.selection);
          onTap();
        },
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 160),
          curve: Curves.easeOutCubic,
          constraints: const BoxConstraints(minWidth: 34, minHeight: 32),
          padding: const EdgeInsets.symmetric(horizontal: 8),
          alignment: Alignment.center,
          decoration: BoxDecoration(
            color:
                selected ? theme.accent.color.withValues(alpha: theme.isDark ? 0.22 : 0.12) : const Color(0x00000000),
            borderRadius: BorderRadius.circular(9),
          ),
          child: icon != null
              ? Icon(icon, size: 16, color: fg)
              : Text(
                  label ?? '',
                  style: theme.typography.caption.copyWith(
                    fontSize: 13.5,
                    height: 1.1,
                    fontWeight: uiWeight(fontWeight),
                    fontStyle: fontStyle,
                    color: fg,
                  ),
                ),
        ),
      ),
    );
  }

  Widget _toolbarDivider(BotSeatPalette p) => Container(
        width: 0.75,
        height: 16,
        margin: const EdgeInsets.symmetric(horizontal: 4),
        color: p.separator,
      );

  Widget _quietActionButton({
    Key? key,
    required BotSeatThemeData theme,
    required String label,
    IconData? icon,
    bool accent = false,
    VoidCallback? onTap,
  }) {
    final p = theme.palette;
    final enabled = onTap != null;
    final fg = accent ? theme.accent.color : p.text2;
    return Semantics(
      button: true,
      enabled: enabled,
      label: label,
      child: GestureDetector(
        key: key,
        behavior: HitTestBehavior.opaque,
        onTap: onTap == null
            ? null
            : () {
                playHaptic(HapticEffect.lightTap);
                onTap();
              },
        child: AnimatedOpacity(
          duration: const Duration(milliseconds: 160),
          opacity: enabled ? 1.0 : 0.4,
          child: Container(
            constraints: const BoxConstraints(minHeight: 38),
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            decoration: BoxDecoration(
              color: accent ? theme.accent.color.withValues(alpha: theme.isDark ? 0.2 : 0.1) : p.surface,
              borderRadius: BorderRadius.circular(11),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              mainAxisAlignment: MainAxisAlignment.center,
              children: <Widget>[
                if (icon != null) ...<Widget>[
                  Icon(icon, size: 14, color: fg),
                  const SizedBox(width: 6),
                ],
                Flexible(
                  child: Text(
                    label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.caption.copyWith(
                      color: fg,
                      fontSize: 12.5,
                      fontWeight: uiWeight(accent ? FontWeight.w600 : FontWeight.w500),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  /// Save state dot + label, plus read-only / global-memory / pinned badges.
  Widget _statusStrip(BotSeatThemeData theme, S s, {required bool readOnly}) {
    final p = theme.palette;
    final Color dot;
    final String label;
    if (readOnly) {
      dot = p.faint;
      label = s.tr('仅可查看', 'View only');
    } else if (_saving) {
      dot = theme.accent.color;
      label = s.tr('正在保存…', 'Saving…');
    } else if (_isDirty) {
      dot = p.warn;
      label = s.tr('有未保存的更改', 'Unsaved changes');
    } else {
      dot = p.okBright;
      final rel = noteRelativeTime(_entry.updatedAt, s);
      label = rel.isEmpty ? s.tr('已保存', 'Saved') : s.tr('已保存 · $rel', 'Saved · $rel');
    }
    return Row(
      children: <Widget>[
        AnimatedContainer(
          key: const ValueKey<String>('note-save-state-dot'),
          duration: const Duration(milliseconds: 200),
          width: 7,
          height: 7,
          decoration: BoxDecoration(color: dot, shape: BoxShape.circle),
        ),
        const SizedBox(width: 6),
        Flexible(
          child: AnimatedSwitcher(
            duration: const Duration(milliseconds: 180),
            child: Text(
              label,
              key: ValueKey<String>('note-save-state-$label'),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(color: p.muted, fontWeight: uiWeight(FontWeight.w500)),
            ),
          ),
        ),
        const SizedBox(width: 8),
        const Spacer(),
        Wrap(
          spacing: 5,
          children: <Widget>[
            if (readOnly)
              NoteMetaBadge(
                key: const ValueKey<String>('note-readonly-badge'),
                icon: BotSeatIcons.lock,
                label: s.tr('只读', 'Read-only'),
                tone: StatusTone.pendingDecision,
              ),
            if (_entry.pinned)
              NoteMetaBadge(icon: BotSeatIcons.pin, label: s.tr('置顶', 'Pinned'), tone: StatusTone.pendingDecision),
            AnimatedSize(
              duration: const Duration(milliseconds: 200),
              curve: Curves.easeOutCubic,
              child: _syncToMemory
                  ? NoteMetaBadge(
                      key: const ValueKey<String>('note-memory-badge'),
                      icon: BotSeatIcons.brain,
                      label: s.tr('全局记忆', 'Global memory'),
                      accent: theme.accent.color,
                    )
                  : const SizedBox.shrink(),
            ),
          ],
        ),
      ],
    );
  }

  Widget _sectionHeader(
    BotSeatThemeData theme, {
    required IconData icon,
    required String title,
    String? caption,
    int? count,
    Widget? trailing,
  }) {
    final p = theme.palette;
    final accent = theme.accent.color;
    return Row(
      children: <Widget>[
        Container(
          width: 26,
          height: 26,
          alignment: Alignment.center,
          decoration: BoxDecoration(
            color: accent.withValues(alpha: theme.isDark ? 0.2 : 0.1),
            borderRadius: BorderRadius.circular(8),
          ),
          child: Icon(icon, size: 14, color: accent),
        ),
        const SizedBox(width: 10),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Row(
                children: <Widget>[
                  Flexible(
                    child: Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.rowTitle.copyWith(color: p.text, fontSize: 14),
                    ),
                  ),
                  if (count != null && count > 0) ...<Widget>[
                    const SizedBox(width: 6),
                    Text('$count',
                        style: theme.typography.caption.copyWith(color: p.faint, fontWeight: FontWeight.w600)),
                  ],
                ],
              ),
              if (caption != null)
                Text(caption, maxLines: 1, overflow: TextOverflow.ellipsis, style: theme.typography.caption),
            ],
          ),
        ),
        if (trailing != null) ...<Widget>[const SizedBox(width: 8), trailing],
      ],
    );
  }

  Widget _linkRow(
    BotSeatThemeData theme,
    S s, {
    required LibraryLinkedOutcome link,
    required bool readOnly,
    bool unlinkable = false,
  }) {
    final p = theme.palette;
    final isTodo = link.kind == 'todo';
    final done = isFinishedLinkStatus(link.status);
    return Semantics(
      button: true,
      label: link.title,
      child: GestureDetector(
        key: ValueKey<String>('note-link-row-${link.id}'),
        behavior: HitTestBehavior.opaque,
        onTap: () => _openOutcome(link.id),
        child: ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 42),
          child: Row(
            children: <Widget>[
              Icon(
                isTodo ? (done ? BotSeatIcons.checkCircle : BotSeatIcons.circle) : BotSeatIcons.target,
                size: 16,
                color: isTodo && done ? p.okBright : p.muted,
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  link.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.body.copyWith(
                    color: done ? p.muted : p.text,
                    decoration: isTodo && done ? TextDecoration.lineThrough : TextDecoration.none,
                    decorationColor: p.muted,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              LinkStatusPill(status: link.status, kind: link.kind),
              if (unlinkable && link.removable && !readOnly)
                Semantics(
                  button: true,
                  label: s.tr('取消关联', 'Unlink'),
                  child: GestureDetector(
                    key: ValueKey<String>('note-unlink-${link.id}'),
                    behavior: HitTestBehavior.opaque,
                    onTap: () => unawaited(_unlinkGoal(link.id)),
                    child: SizedBox(
                      width: 34,
                      height: 34,
                      child: Center(child: Icon(BotSeatIcons.close, size: 14, color: p.faint)),
                    ),
                  ),
                )
              else ...<Widget>[
                const SizedBox(width: 6),
                Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint),
              ],
            ],
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final app = AppScope.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final readOnly = _isReadOnly(app);
    final unchecked = _extractUncheckedTodos(_currentMarkdown);
    final linkedGoals = noteLinkedGoals(_entry);
    final linkedTodos = noteLinkedTodos(_entry);
    final openTodos = linkedTodos.where((t) => !isFinishedLinkStatus(t.status)).length;
    final busy = readOnly || _busyAction;
    final sectionHairline = Container(height: 0.75, color: p.hairline);

    return FeatureScaffold(
      key: const ValueKey<String>('mobile-note-editor'),
      title: Text(s.tr('笔记', 'Note'), style: theme.typography.pageTitle.copyWith(color: p.text)),
      leading: const GlassBackButton(),
      trailing: <Widget>[
        if (!readOnly)
          GlassIconCapsuleButton(
            key: const ValueKey<String>('note-sync-memory-toggle'),
            icon: BotSeatIcons.globe,
            color: _syncToMemory ? theme.accent.color : p.muted,
            semanticLabel: s.tr('同步到全局记忆（所有机器人私聊可见）', 'Sync to global memory (all bots in DM)'),
            onPressed: () {
              setState(() => _syncToMemory = !_syncToMemory);
              showNotice(
                _syncToMemory
                    ? s.tr('已开启同步到全局记忆（所有机器人私聊可见）', 'Global memory sync on (visible to all bots in DM)')
                    : s.tr('已关闭同步到全局记忆', 'Global memory sync off'),
              );
            },
          ),
        if (!readOnly)
          AnimatedOpacity(
            duration: const Duration(milliseconds: 180),
            opacity: _isDirty || _saving ? 1.0 : 0.45,
            child: InlinePill(
              key: const ValueKey<String>('note-save-btn'),
              label: _saving ? s.tr('保存中…', 'Saving…') : s.tr('保存', 'Save'),
              icon: _saving ? null : BotSeatIcons.check,
              primary: _isDirty && !_saving,
              onTap: _saving ? null : () => unawaited(_save()),
            ),
          ),
      ],
      children: <Widget>[
        if (readOnly)
          Padding(
            padding: const EdgeInsets.only(bottom: 10),
            child: FeatureCard(
              color: p.status(StatusTone.pendingDecision).background,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
                child: Row(
                  children: <Widget>[
                    Icon(BotSeatIcons.lock, size: 14, color: p.status(StatusTone.pendingDecision).foreground),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        s.tr('当前笔记为只读状态（回收站、已归档或企业空间已暂停）。',
                            'This note is read-only (trashed, archived, or enterprise paused).'),
                        style:
                            theme.typography.caption.copyWith(color: p.status(StatusTone.pendingDecision).foreground),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        noticeSlot(),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
          child: GlassSegmentedControl<bool>(
            key: const ValueKey<String>('note-mode-toggle'),
            segments: <GlassSegment<bool>>[
              GlassSegment<bool>(value: false, label: s.tr('所见即所得', 'WYSIWYG')),
              GlassSegment<bool>(value: true, label: s.tr('Markdown 源码', 'Markdown')),
            ],
            selected: _sourceMode,
            onChanged: _switchMode,
          ),
        ),
        const SizedBox(height: 12),
        // Calm writing canvas: status strip, display title, hairline, toolbar, body.
        FeatureCard(
          radius: 20,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(18, 14, 18, 16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                _statusStrip(theme, s, readOnly: readOnly),
                const SizedBox(height: 12),
                GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: readOnly ? null : () => _titleFocus.requestFocus(),
                  child: Stack(
                    children: <Widget>[
                      if (_titleCtrl.text.isEmpty)
                        Text(
                          s.tr('笔记标题', 'Note title'),
                          style: theme.typography.largeTitle.copyWith(fontSize: 23, color: p.faint, height: 1.3),
                        ),
                      BotSeatTextInput(
                        key: const ValueKey<String>('note-title-input'),
                        controller: _titleCtrl,
                        focusNode: _titleFocus,
                        readOnly: readOnly,
                        maxLines: null,
                        minLines: 1,
                        keyboardType: TextInputType.multiline,
                        style: theme.typography.largeTitle.copyWith(fontSize: 23, color: p.text, height: 1.3),
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: 12),
                Container(height: 0.75, color: p.hairline),
                if (!_sourceMode && !readOnly && _fleatherCtrl != null) ...<Widget>[
                  const SizedBox(height: 10),
                  Container(
                    key: const ValueKey<String>('note-format-toolbar'),
                    padding: const EdgeInsets.all(3),
                    decoration: BoxDecoration(
                      color: p.surface,
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: ListenableBuilder(
                      listenable: _fleatherCtrl!,
                      builder: (context, _) {
                        final style = _fleatherCtrl!.getSelectionStyle();
                        return SingleChildScrollView(
                          scrollDirection: Axis.horizontal,
                          child: Row(
                            children: <Widget>[
                              _formatButton(
                                theme: theme,
                                label: 'H2',
                                semanticLabel: s.tr('标题', 'Heading'),
                                fontWeight: FontWeight.w700,
                                selected: style.containsSame(ParchmentAttribute.h2),
                                onTap: () => _toggleLineAttribute(app, ParchmentAttribute.h2),
                              ),
                              _toolbarDivider(p),
                              _formatButton(
                                theme: theme,
                                label: 'B',
                                semanticLabel: s.tr('粗体', 'Bold'),
                                fontWeight: FontWeight.w800,
                                selected: style.contains(ParchmentAttribute.bold),
                                onTap: () => _toggleInlineAttribute(app, ParchmentAttribute.bold),
                              ),
                              _formatButton(
                                theme: theme,
                                label: 'I',
                                semanticLabel: s.tr('斜体', 'Italic'),
                                fontStyle: FontStyle.italic,
                                fontWeight: FontWeight.w500,
                                selected: style.contains(ParchmentAttribute.italic),
                                onTap: () => _toggleInlineAttribute(app, ParchmentAttribute.italic),
                              ),
                              _toolbarDivider(p),
                              _formatButton(
                                theme: theme,
                                icon: BotSeatIcons.list,
                                semanticLabel: s.tr('列表', 'Bullet list'),
                                selected: style.containsSame(ParchmentAttribute.block.bulletList),
                                onTap: () => _toggleLineAttribute(app, ParchmentAttribute.block.bulletList),
                              ),
                              _formatButton(
                                theme: theme,
                                icon: BotSeatIcons.checkCircle,
                                semanticLabel: s.tr('待办', 'Checklist'),
                                selected: style.containsSame(ParchmentAttribute.block.checkList),
                                onTap: () => _toggleLineAttribute(app, ParchmentAttribute.block.checkList),
                              ),
                              _toolbarDivider(p),
                              _formatButton(
                                theme: theme,
                                icon: BotSeatIcons.quote,
                                semanticLabel: s.tr('引用', 'Quote'),
                                selected: style.containsSame(ParchmentAttribute.block.quote),
                                onTap: () => _toggleLineAttribute(app, ParchmentAttribute.block.quote),
                              ),
                              _formatButton(
                                theme: theme,
                                icon: BotSeatIcons.code,
                                semanticLabel: s.tr('代码', 'Code'),
                                selected: style.containsSame(ParchmentAttribute.block.code),
                                onTap: () => _toggleLineAttribute(app, ParchmentAttribute.block.code),
                              ),
                            ],
                          ),
                        );
                      },
                    ),
                  ),
                ],
                const SizedBox(height: 8),
                AnimatedSwitcher(
                  duration: const Duration(milliseconds: 200),
                  switchInCurve: Curves.easeOutCubic,
                  child: _sourceMode
                      ? LayoutBuilder(
                          key: const ValueKey<String>('note-source-pane'),
                          builder: (context, constraints) {
                            final editor = TextAreaBox(
                              fieldKey: const ValueKey<String>('note-content-input'),
                              controller: _sourceCtrl,
                              minLines: 10,
                              readOnly: readOnly,
                              placeholder: s.tr('使用 Markdown 编写笔记内容…', 'Write note in Markdown…'),
                            );
                            if (constraints.maxWidth < 760) {
                              return Padding(
                                padding: const EdgeInsets.only(top: 4),
                                child: editor,
                              );
                            }
                            return Padding(
                              key: const ValueKey<String>('note-source-split-preview'),
                              padding: const EdgeInsets.only(top: 4),
                              child: Row(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: <Widget>[
                                  Expanded(child: editor),
                                  const SizedBox(width: 14),
                                  Expanded(
                                    child: Container(
                                      constraints: const BoxConstraints(minHeight: 240),
                                      padding: const EdgeInsets.all(14),
                                      decoration: BoxDecoration(
                                        color: theme.palette.surface,
                                        borderRadius: BorderRadius.circular(14),
                                        border: Border.all(color: theme.palette.hairline, width: 0.75),
                                      ),
                                      child: MarkdownView(data: _sourceCtrl.text),
                                    ),
                                  ),
                                ],
                              ),
                            );
                          },
                        )
                      : Container(
                          key: const ValueKey<String>('note-wysiwyg-editor'),
                          constraints: const BoxConstraints(minHeight: 240, maxHeight: 460),
                          child: Theme(
                            data: ThemeData(
                              brightness: theme.brightness,
                              colorScheme: ColorScheme.fromSeed(
                                seedColor: theme.accent.color,
                                brightness: theme.brightness,
                              ),
                            ),
                            child: Material(
                              type: MaterialType.transparency,
                              child: FleatherTheme(
                                data: _buildFleatherTheme(theme),
                                child: FleatherEditor(
                                  controller: _fleatherCtrl!,
                                  focusNode: _fleatherFocus,
                                  readOnly: readOnly,
                                  padding: const EdgeInsets.fromLTRB(2, 8, 2, 12),
                                  minHeight: 240,
                                  contextMenuBuilder: (_, __) => const SizedBox.shrink(),
                                ),
                              ),
                            ),
                          ),
                        ),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 14),
        // Unified synergy panel (hairline-divided sections).
        FeatureCard(
          radius: 20,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              // 1. @Bot compact composer
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 16),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    _sectionHeader(
                      theme,
                      icon: BotSeatIcons.message,
                      title: s.tr('@机器人', 'Ask @Bot'),
                      caption: s.tr('基于这篇笔记提问或交给机器人处理', 'Ask about this note or hand it to a bot'),
                    ),
                    const SizedBox(height: 12),
                    if (app.bots.isNotEmpty) ...<Widget>[
                      ChipRow(
                        padding: EdgeInsets.zero,
                        children: <Widget>[
                          for (final b in app.bots)
                            ChipPill(
                              label: '@${s.text(b.name)}',
                              selected: _selectedBotId == b.id,
                              onTap: readOnly ? null : () => setState(() => _selectedBotId = b.id),
                            ),
                        ],
                      ),
                      const SizedBox(height: 10),
                    ],
                    Row(
                      crossAxisAlignment: CrossAxisAlignment.end,
                      children: <Widget>[
                        Expanded(
                          child: TextAreaBox(
                            fieldKey: const ValueKey<String>('note-mention-input'),
                            controller: _mentionCtrl,
                            minLines: 1,
                            readOnly: readOnly,
                            placeholder: s.tr('基于笔记提问或下达指令…', 'Ask about this note…'),
                          ),
                        ),
                        const SizedBox(width: 8),
                        Semantics(
                          button: true,
                          label: s.tr('发给机器人并进入对话', 'Send to Bot Chat'),
                          child: GestureDetector(
                            key: const ValueKey<String>('note-mention-send-btn'),
                            onTap: busy
                                ? null
                                : () {
                                    playHaptic(HapticEffect.mediumImpact);
                                    unawaited(_mentionBot());
                                  },
                            child: AnimatedOpacity(
                              duration: const Duration(milliseconds: 160),
                              opacity: busy ? 0.35 : 1.0,
                              child: Container(
                                width: 44,
                                height: 44,
                                decoration: BoxDecoration(color: theme.accent.color, shape: BoxShape.circle),
                                alignment: Alignment.center,
                                child: Icon(BotSeatIcons.arrowUp, size: 18, color: theme.accent.onColor),
                              ),
                            ),
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
              sectionHairline,
              // 2. To-dos section
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    _sectionHeader(
                      theme,
                      icon: BotSeatIcons.checkCircle,
                      title: s.tr('待办', 'To-dos'),
                      count: linkedTodos.length,
                      caption: linkedTodos.isEmpty
                          ? s.tr('一键把笔记转为可跟踪的待办', 'Turn this note into trackable to-dos')
                          : s.tr('$openTodos 项未完成 · 共 ${linkedTodos.length} 项',
                              '$openTodos open · ${linkedTodos.length} total'),
                    ),
                    const SizedBox(height: 12),
                    if (unchecked.isNotEmpty) ...<Widget>[
                      _quietActionButton(
                        key: const ValueKey<String>('note-checklist-todos-btn'),
                        theme: theme,
                        icon: BotSeatIcons.check,
                        accent: true,
                        label: s.tr('从 ${unchecked.length} 个复选框生成待办', 'From ${unchecked.length} checkboxes'),
                        onTap: busy ? null : () => unawaited(_generateTodos(mode: 'checklist')),
                      ),
                      const SizedBox(height: 8),
                    ],
                    Row(
                      children: <Widget>[
                        Expanded(
                          child: _quietActionButton(
                            key: const ValueKey<String>('note-direct-todo-btn'),
                            theme: theme,
                            icon: BotSeatIcons.plus,
                            label: s.tr('转为待办', 'To-do'),
                            onTap: busy ? null : () => unawaited(_generateTodos(mode: 'direct')),
                          ),
                        ),
                        const SizedBox(width: 8),
                        Expanded(
                          child: _quietActionButton(
                            key: const ValueKey<String>('note-ai-todos-btn'),
                            theme: theme,
                            icon: BotSeatIcons.sparkle,
                            label: s.tr('AI 提取', 'AI Extract'),
                            onTap: busy ? null : () => unawaited(_generateTodos(mode: 'ai')),
                          ),
                        ),
                      ],
                    ),
                    AnimatedSize(
                      duration: const Duration(milliseconds: 240),
                      curve: Curves.easeOutCubic,
                      alignment: Alignment.topCenter,
                      child: linkedTodos.isEmpty
                          ? const SizedBox(width: double.infinity)
                          : Padding(
                              padding: const EdgeInsets.only(top: 8),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: <Widget>[
                                  for (final todo in linkedTodos) _linkRow(theme, s, link: todo, readOnly: readOnly),
                                ],
                              ),
                            ),
                    ),
                  ],
                ),
              ),
              sectionHairline,
              // 3. Linked Goals section
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 14),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    _sectionHeader(
                      theme,
                      icon: BotSeatIcons.target,
                      title: s.tr('关联目标', 'Linked Goals'),
                      count: linkedGoals.length,
                      caption:
                          linkedGoals.isEmpty ? s.tr('尚未关联目标，点击 + 建立连接', 'No linked goals yet — tap + to link') : null,
                      trailing: readOnly
                          ? null
                          : Semantics(
                              button: true,
                              label: s.tr('关联目标', 'Link Goal'),
                              child: GestureDetector(
                                key: const ValueKey<String>('note-link-goal-btn'),
                                behavior: HitTestBehavior.opaque,
                                onTap: () {
                                  playHaptic(HapticEffect.lightTap);
                                  unawaited(_linkGoal());
                                },
                                child: SizedBox(
                                  width: 40,
                                  height: 40,
                                  child: Center(
                                    child: Container(
                                      width: 30,
                                      height: 30,
                                      alignment: Alignment.center,
                                      decoration: BoxDecoration(color: p.surface, shape: BoxShape.circle),
                                      child: Icon(BotSeatIcons.plus, size: 15, color: p.text2),
                                    ),
                                  ),
                                ),
                              ),
                            ),
                    ),
                    AnimatedSize(
                      duration: const Duration(milliseconds: 240),
                      curve: Curves.easeOutCubic,
                      alignment: Alignment.topCenter,
                      child: linkedGoals.isEmpty
                          ? const SizedBox(width: double.infinity)
                          : Padding(
                              padding: const EdgeInsets.only(top: 6),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: <Widget>[
                                  for (final goal in linkedGoals)
                                    _linkRow(theme, s, link: goal, readOnly: readOnly, unlinkable: true),
                                ],
                              ),
                            ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}
