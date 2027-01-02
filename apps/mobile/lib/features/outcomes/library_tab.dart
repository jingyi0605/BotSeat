import 'dart:async';
import 'dart:typed_data';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../rich_media/media_models.dart';
import 'note_editor_screen.dart';
import 'outcomes_store.dart';
import 'outcomes_workspace_screen.dart';
import 'widgets/workspace_kit.dart';

/// Library type filter chips (mockup: 全部 / 文档 / 表格 / 图像 / 幻灯片 / 音视频 / 笔记).
enum LibraryTypeFilter { all, documents, sheets, images, slides, media, notes }

extension LibraryTypeFilterX on LibraryTypeFilter {
  LocalizedText get label {
    switch (this) {
      case LibraryTypeFilter.all:
        return const LocalizedText('全部', 'All');
      case LibraryTypeFilter.documents:
        return const LocalizedText('文档', 'Docs');
      case LibraryTypeFilter.sheets:
        return const LocalizedText('表格', 'Sheets');
      case LibraryTypeFilter.images:
        return const LocalizedText('图像', 'Images');
      case LibraryTypeFilter.slides:
        return const LocalizedText('幻灯片', 'Slides');
      case LibraryTypeFilter.media:
        return const LocalizedText('音视频', 'Audio & video');
      case LibraryTypeFilter.notes:
        return const LocalizedText('笔记', 'Notes');
    }
  }

  bool matches(LibraryKind kind) {
    switch (this) {
      case LibraryTypeFilter.all:
        return true;
      case LibraryTypeFilter.documents:
        return kind == LibraryKind.pdf || kind == LibraryKind.docx || kind == LibraryKind.json;
      case LibraryTypeFilter.sheets:
        return kind == LibraryKind.xlsx;
      case LibraryTypeFilter.images:
        return kind == LibraryKind.image;
      case LibraryTypeFilter.slides:
        return kind == LibraryKind.pptx;
      case LibraryTypeFilter.media:
        return kind == LibraryKind.video;
      case LibraryTypeFilter.notes:
        return kind == LibraryKind.note;
    }
  }
}

enum LibrarySort { recent, name, type }

/// Resolves the best conversation ID to jump to when the user taps "回复 / 追问"
/// or "针对此文档追问" from a library document/media viewer.
String? resolveLibraryReplyConversationId(
  AppController app,
  LibraryEntry entry, {
  String? fallbackBotId,
}) {
  final channelId = entry.channelId?.trim();
  if (channelId != null && channelId.isNotEmpty) {
    if (app.conversationById(channelId) != null) return channelId;
  }

  final botId = (entry.botId != null && entry.botId!.trim().isNotEmpty)
      ? entry.botId!.trim()
      : fallbackBotId?.trim();
  if (botId != null && botId.isNotEmpty) {
    final conv = app.conversationForBot(botId);
    if (conv != null) return conv.id;
    final dm = app.botById(botId)?.dmChannelId?.trim();
    if (dm != null && dm.isNotEmpty) return dm;
  }

  if (channelId != null && channelId.isNotEmpty && app.isLive) {
    return channelId;
  }

  final primaryBot = app.bots.where((b) => b.isPrimary).firstOrNull;
  if (primaryBot != null) {
    final primaryConv = app.conversationForBot(primaryBot.id);
    if (primaryConv != null) return primaryConv.id;
    final dm = primaryBot.dmChannelId?.trim();
    if (dm != null && dm.isNotEmpty) return dm;
  }

  final direct = app.conversations.where((c) => !c.isGroup).firstOrNull;
  if (direct != null) return direct.id;
  return app.conversations.firstOrNull?.id;
}

/// Opens a library entry in the right viewer (`/media-viewer` for images and
/// video, `/document-viewer` for everything else). When the user taps reply /
/// ask-bot inside the viewer, jumps directly to the matching bot chat with the
/// quoted document/media attached to the composer.
Future<void> openLibraryEntry(
  BuildContext context,
  LibraryEntry entry, {
  String? fallbackBotId,
}) async {
  final app = AppScope.read(context);
  final locale = S.of(context).locale;
  final navigator = Navigator.of(context);
  if (entry.kind == LibraryKind.note) {
    await navigator.push<void>(
      SpatialDepthPageRoute<void>(builder: (_) => NoteEditorScreen(entry: entry)),
    );
    return;
  }
  final media = entry.kind == LibraryKind.image || entry.kind == LibraryKind.video;

  final Object? result;
  if (!media) {
    result = await navigator.pushNamed(AppRoutes.documentViewer, arguments: entry);
  } else {
    final video = entry.kind == LibraryKind.video;
    final asset = entry.previewAsset;
    Uint8List? bytes;
    if (asset != null) {
      if (video) {
        final thumbKey = LiveBackendService.videoThumbnailCacheKey(asset.cacheKey);
        bytes = app.assetBytesFor(thumbKey) ??
            await LiveBackendService.maybeOf(app)?.fetchVideoThumbnailBytes(
              cacheKey: asset.cacheKey,
              apiPath: asset.apiPath,
              fileExtension: entry.fileExtension,
            );
      } else {
        bytes = app.assetBytesFor(asset.cacheKey) ??
            await LiveBackendService.maybeOf(app)?.openDocumentAsset(asset);
      }
    }
    if (!context.mounted) return;
    final targetConvId = resolveLibraryReplyConversationId(app, entry, fallbackBotId: fallbackBotId);
    result = await navigator.pushNamed(
      AppRoutes.mediaViewer,
      arguments: MediaViewerArgs(
        channelId: targetConvId,
        items: <MediaItem>[
          MediaItem(
            id: entry.id,
            title: entry.title.resolve(locale),
            kind: video ? MediaItemKind.video : MediaItemKind.image,
            colors: const <Color>[Color(0xFF23262E), Color(0xFF3A3F4B)],
            caption: entry.meta,
            imageBytes: bytes,
          ),
        ],
      ),
    );
  }

  if (!context.mounted || result is! ViewerReplyRequest) return;
  final targetConversationId = resolveLibraryReplyConversationId(app, entry, fallbackBotId: fallbackBotId);
  if (targetConversationId == null) return;
  app.markConversationRead(targetConversationId);
  await navigator.pushNamed(
    AppRoutes.chatPath(targetConversationId),
    arguments: result,
  );
}

/// Library tab (mockup `10-library.html`).
class LibraryTab extends StatefulWidget {
  const LibraryTab({super.key, required this.bottomBar, required this.onOpenTab, this.onAdd, this.enabled = true});

  final Widget bottomBar;
  final ValueChanged<OutcomesTab> onOpenTab;
  final VoidCallback? onAdd;

  /// False when `library/entries` is unavailable (404 / feature off).
  final bool enabled;

  @override
  State<LibraryTab> createState() => _LibraryTabState();
}

class _LibraryTabState extends State<LibraryTab> with NoticeState<LibraryTab> {
  String _query = '';
  LibraryTypeFilter _type = LibraryTypeFilter.all;
  LibrarySort _sort = LibrarySort.recent;
  String? _botFilter;
  bool _grid = true;

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final store = OutcomesStore.of(app);
    return ListenableBuilder(listenable: store, builder: (context, _) => _build(context, app, store));
  }

  List<LibraryEntry> _apply(List<LibraryEntry> entries, S s) {
    final q = _query.trim().toLowerCase();
    final out = entries.where((e) {
      if (!_type.matches(e.kind)) return false;
      if (_botFilter != null && e.botId != _botFilter) return false;
      if (q.isEmpty) return true;
      return e.title.zh.toLowerCase().contains(q) ||
          e.title.en.toLowerCase().contains(q) ||
          (e.preview?.zh.toLowerCase().contains(q) ?? false) ||
          (e.preview?.en.toLowerCase().contains(q) ?? false);
    }).toList();
    switch (_sort) {
      case LibrarySort.recent:
        break;
      case LibrarySort.name:
        out.sort((a, b) => s.text(a.title).compareTo(s.text(b.title)));
      case LibrarySort.type:
        out.sort((a, b) => a.kind.index.compareTo(b.kind.index));
    }
    return out;
  }

  String _sortLabel(S s) {
    switch (_sort) {
      case LibrarySort.recent:
        return s.tr('最近更新', 'Recently updated');
      case LibrarySort.name:
        return s.tr('名称', 'Name');
      case LibrarySort.type:
        return s.tr('类型', 'Type');
    }
  }

  Future<void> _chooseSort() async {
    final s = S.of(context);
    final choice = await showOptionSheet<LibrarySort>(
      context,
      title: s.tr('排序', 'Sort'),
      options: <SheetOption<LibrarySort>>[
        for (final v in LibrarySort.values)
          SheetOption<LibrarySort>(
            value: v,
            label: v == LibrarySort.recent
                ? s.tr('最近更新', 'Recently updated')
                : (v == LibrarySort.name ? s.tr('名称', 'Name') : s.tr('类型', 'Type')),
            selected: v == _sort,
          ),
      ],
    );
    if (choice != null && mounted) setState(() => _sort = choice);
  }

  Future<void> _chooseBot(AppController app) async {
    final s = S.of(context);
    final choice = await showOptionSheet<String>(
      context,
      title: s.tr('按机器人筛选', 'Filter by bot'),
      options: <SheetOption<String>>[
        SheetOption<String>(value: '', label: s.tr('全部机器人', 'All bots'), selected: _botFilter == null),
        for (final b in app.bots) SheetOption<String>(value: b.id, label: s.text(b.name), selected: _botFilter == b.id),
      ],
    );
    if (choice != null && mounted) setState(() => _botFilter = choice.isEmpty ? null : choice);
  }

  Future<void> _entryActions(AppController app, OutcomesStore store, LibraryEntry entry) async {
    final s = S.of(context);
    final choice = await showOptionSheet<String>(
      context,
      title: s.text(entry.title),
      message: s.text(entry.meta),
      options: <SheetOption<String>>[
        SheetOption<String>(value: 'open', label: s.open, icon: BotSeatIcons.doc),
        SheetOption<String>(
            value: 'pin', label: entry.pinned ? s.tr('取消置顶', 'Unpin') : s.pinned, icon: BotSeatIcons.pin),
        SheetOption<String>(value: 'forward', label: s.tr('转发给机器人', 'Forward to a bot'), icon: BotSeatIcons.forward),
        SheetOption<String>(
            value: 'trash', label: s.tr('移到回收站', 'Move to Trash'), icon: BotSeatIcons.trash, destructive: true),
      ],
    );
    if (!mounted || choice == null) return;
    switch (choice) {
      case 'open':
        openLibraryEntry(context, entry);
      case 'pin':
        app.toggleLibraryPin(entry.id);
        showNotice(entry.pinned ? s.tr('已取消置顶', 'Unpinned') : s.tr('已置顶', 'Pinned'));
      case 'forward':
        final botId = await showOptionSheet<String>(
          context,
          title: s.tr('转发给', 'Forward to'),
          options: <SheetOption<String>>[
            for (final b in app.bots) SheetOption<String>(value: b.id, label: s.text(b.name))
          ],
        );
        if (botId == null || !mounted) return;
        store.forwardEntry(entry.id, botId);
        showNotice(
            s.tr('已转发给 ${s.text(app.botById(botId)!.name)}', 'Forwarded to ${s.text(app.botById(botId)!.name)}'));
      case 'trash':
        store.trashEntry(entry.id);
        showNotice(s.tr('已移到回收站', 'Moved to Trash'));
    }
  }

  Future<void> _openTrash(OutcomesStore store) async {
    await showLiquidGlassSheet<void>(
      context: context,
      detents: const <double>[0.55, 0.9],
      builder: (sheetContext) => ListenableBuilder(
        listenable: store,
        builder: (sheetContext, _) {
          final s = S.of(sheetContext);
          final items = store.trashedEntries;
          return ListView(
            key: const ValueKey<String>('trash-sheet'),
            children: <Widget>[
              SheetTitle(title: s.tr('回收站', 'Trash'), message: s.tr('30 天后自动清除', 'Items are removed after 30 days')),
              if (items.isEmpty)
                EmptyStateCard(icon: BotSeatIcons.trash, title: s.tr('回收站是空的', 'Trash is empty'))
              else
                GroupedSection(
                  children: <Widget>[
                    for (final e in items)
                      GroupedRow(
                        title: s.text(e.title),
                        subtitle: s.text(e.meta),
                        icon: BotSeatIcons.doc,
                        trailing: InlinePill(
                          key: ValueKey<String>('restore-${e.id}'),
                          label: s.tr('恢复', 'Restore'),
                          onTap: () => store.restoreEntry(e.id),
                        ),
                      ),
                  ],
                ),
            ],
          );
        },
      ),
    );
  }

  Widget _build(BuildContext context, AppController app, OutcomesStore store) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    if (!widget.enabled) {
      return FeatureScaffold(
        wrapBudget: false,
        bottomBar: widget.bottomBar,
        bottomBarHeight: BotSeatMetrics.tabCapsuleHeight,
        leading: const GlassBackButton(),
        trailing: <Widget>[
          if (widget.onAdd != null)
            GlassIconCapsuleButton(
              key: const ValueKey<String>('outcomes-intake-button'),
              icon: BotSeatIcons.plus,
              semanticLabel: s.tr('智能收集', 'Smart capture'),
              haptic: HapticEffect.mediumImpact,
              onPressed: widget.onAdd,
            ),
        ],
        children: <Widget>[
          EmptyStateCard(
            key: const ValueKey<String>('library-disabled'),
            icon: BotSeatIcons.book,
            title: s.tr('服务器未启用资料库', 'Library is not enabled on this server'),
            message: s.tr('机器人交付的文件仍会出现在对话中。', 'Files delivered by bots still appear in chats.'),
            action: PrimaryActionPill(
                label: s.tr('返回目标', 'Back to Goals'),
                compact: true,
                onPressed: () => widget.onOpenTab(OutcomesTab.goals)),
          ),
        ],
      );
    }

    final visible = _apply(store.visibleLibrary, s);
    final pinned = visible.where((e) => e.pinned).toList();
    final recent = visible.where((e) => !e.pinned).toList();
    final botLabel = _botFilter == null
        ? s.tr('全部机器人', 'All bots')
        : s.text(app.botById(_botFilter!)?.name ?? const LocalizedText.same('?'));

    return FeatureScaffold(
      wrapBudget: false,
      scrollKey: const ValueKey<String>('library-scroll'),
      bottomBar: widget.bottomBar,
      bottomBarHeight: BotSeatMetrics.tabCapsuleHeight,
      leading: const GlassBackButton(),
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('library-filter-button'),
          icon: BotSeatIcons.filter,
          semanticLabel: s.tr('筛选', 'Filter'),
          onPressed: () => _chooseBot(app),
        ),
        if (widget.onAdd != null)
          GlassIconCapsuleButton(
            key: const ValueKey<String>('outcomes-intake-button'),
            icon: BotSeatIcons.plus,
            semanticLabel: s.tr('智能收集', 'Smart capture'),
            haptic: HapticEffect.mediumImpact,
            onPressed: widget.onAdd,
          ),
      ],
      children: <Widget>[
        SearchPillField(
          key: const ValueKey<String>('library-search'),
          placeholder: s.tr('搜索资料、笔记与交付物', 'Search files, notes and deliverables'),
          onChanged: (v) => setState(() => _query = v),
        ),
        ChipRow(
          children: <Widget>[
            for (final t in LibraryTypeFilter.values)
              ChipPill(
                key: ValueKey<String>('library-type-${t.name}'),
                label: s.text(t.label),
                selected: _type == t,
                onTap: () => setState(() => _type = t),
              ),
          ],
        ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
          child: Row(
            children: <Widget>[
              _SortButton(key: const ValueKey<String>('library-sort'), label: _sortLabel(s), onTap: _chooseSort),
              const SizedBox(width: 14),
              _SortButton(key: const ValueKey<String>('library-bot'), label: botLabel, onTap: () => _chooseBot(app)),
              const Spacer(),
              GlassIconCapsuleButton(
                key: const ValueKey<String>('library-layout-toggle'),
                icon: _grid ? BotSeatIcons.list : BotSeatIcons.grid,
                embedded: true,
                iconSize: 18,
                semanticLabel: _grid ? s.tr('列表视图', 'List view') : s.tr('网格视图', 'Grid view'),
                onPressed: () => setState(() => _grid = !_grid),
              ),
            ],
          ),
        ),
        noticeSlot(),
        if (pinned.isNotEmpty) ...<Widget>[
          FeatureSectionHeader(title: s.pinned, topPadding: 6),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                for (var i = 0; i < pinned.length && i < 2; i++) ...<Widget>[
                  if (i > 0) const SizedBox(width: 9),
                  Expanded(
                    child: LibraryEntryCard(
                      entry: pinned[i],
                      bot: pinned[i].botId == null ? null : app.botById(pinned[i].botId!),
                      hero: true,
                      onTap: () => openLibraryEntry(context, pinned[i]),
                      onLongPress: () => _entryActions(app, store, pinned[i]),
                    ),
                  ),
                ],
                if (pinned.length == 1) ...<Widget>[const SizedBox(width: 9), const Expanded(child: SizedBox.shrink())],
              ],
            ),
          ),
          if (pinned.length > 2)
            Padding(
              padding: const EdgeInsets.only(top: 9),
              child: _EntryGrid(
                  entries: pinned.sublist(2),
                  grid: _grid,
                  onTap: (e) => openLibraryEntry(context, e),
                  onLongPress: (e) => _entryActions(app, store, e)),
            ),
        ],
        FeatureSectionHeader(
          title: s.tr('最近', 'Recent'),
          more: s.tr('回收站', 'Trash'),
          onMore: () => _openTrash(store),
        ),
        if (recent.isEmpty)
          EmptyStateCard(icon: BotSeatIcons.folder, title: s.tr('没有匹配的资料', 'No matching files'))
        else
          _EntryGrid(
              entries: recent,
              grid: _grid,
              onTap: (e) => openLibraryEntry(context, e),
              onLongPress: (e) => _entryActions(app, store, e)),
        Padding(
          padding: const EdgeInsets.fromLTRB(24, 14, 24, 0),
          child: Text(
            s.tr('长按资料可置顶、转发或移到回收站', 'Long-press a file to pin, forward or trash it'),
            textAlign: TextAlign.center,
            style: theme.typography.caption.copyWith(color: p.faint),
          ),
        ),
      ],
    );
  }
}

class _SortButton extends StatelessWidget {
  const _SortButton({super.key, required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: SizedBox(
        height: 36,
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Text(label,
                style: theme.typography.secondary.copyWith(color: theme.palette.text2, fontWeight: FontWeight.w500)),
            Icon(BotSeatIcons.chevronDown, size: 14, color: theme.palette.muted),
          ],
        ),
      ),
    );
  }
}

class _EntryGrid extends StatelessWidget {
  const _EntryGrid({required this.entries, required this.grid, required this.onTap, required this.onLongPress});

  final List<LibraryEntry> entries;
  final bool grid;
  final ValueChanged<LibraryEntry> onTap;
  final ValueChanged<LibraryEntry> onLongPress;

  @override
  Widget build(BuildContext context) {
    final app = AppScope.of(context);
    final s = S.of(context);
    if (!grid) {
      return FeatureCard(
        child: DividedColumn(
          inset: 56,
          children: <Widget>[
            for (final e in entries)
              GestureDetector(
                key: ValueKey<String>('library-row-${e.id}'),
                behavior: HitTestBehavior.opaque,
                onTap: () => onTap(e),
                onLongPress: () => onLongPress(e),
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                  child: Row(
                    children: <Widget>[
                      SizedBox(
                          width: 34,
                          height: 40,
                          child: ClipRRect(
                              borderRadius: BorderRadius.circular(7), child: LibraryPreview(entry: e, compact: true))),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Text(s.text(e.title),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: BotSeatTheme.of(context).typography.rowTitle.copyWith(fontSize: 13.5)),
                            Text('${e.kind.badge} · ${s.text(e.meta)}',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: BotSeatTheme.of(context).typography.caption),
                          ],
                        ),
                      ),
                      if (e.pinned) Icon(BotSeatIcons.pin, size: 14, color: BotSeatTheme.of(context).palette.muted),
                    ],
                  ),
                ),
              ),
          ],
        ),
      );
    }
    return LayoutBuilder(
      builder: (context, constraints) {
        final cols = ResponsiveScope.of(context).gridColumnsFor(
          constraints.maxWidth,
          minTileWidth: 210,
          minCols: 2,
          maxCols: 4,
        );
        final rows = <Widget>[];
        for (var i = 0; i < entries.length; i += cols) {
          rows.add(Padding(
            padding: EdgeInsets.only(top: i == 0 ? 0 : 9),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                for (var j = i; j < i + cols; j++) ...<Widget>[
                  if (j > i) const SizedBox(width: 9),
                  Expanded(
                    child: j < entries.length
                        ? LibraryEntryCard(
                            entry: entries[j],
                            bot: entries[j].botId == null ? null : app.botById(entries[j].botId!),
                            onTap: () => onTap(entries[j]),
                            onLongPress: () => onLongPress(entries[j]),
                          )
                        : const SizedBox.shrink(),
                  ),
                ],
              ],
            ),
          ));
        }
        return Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: Column(children: rows),
        );
      },
    );
  }
}

/// Library card (`.pinc` hero / `.fc` grid card): preview + title footer.
class LibraryEntryCard extends StatelessWidget {
  const LibraryEntryCard({super.key, required this.entry, this.bot, this.hero = false, this.onTap, this.onLongPress});

  final LibraryEntry entry;
  final BotProfile? bot;
  final bool hero;
  final VoidCallback? onTap;
  final VoidCallback? onLongPress;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Semantics(
      button: true,
      label: s.text(entry.title),
      child: GestureDetector(
        key: ValueKey<String>('library-card-${entry.id}'),
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        onLongPress: onLongPress == null
            ? null
            : () {
                playHaptic(HapticEffect.heavyImpact);
                onLongPress!();
              },
        child: LiquidGlassSurface(
          tier: GlassTier.card,
          borderRadius: BorderRadius.circular(16),
          child: ClipRRect(
            borderRadius: BorderRadius.circular(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                SizedBox(
                  height: hero ? 108 : 96,
                  child: Stack(
                    children: <Widget>[
                      Positioned.fill(child: LibraryPreview(entry: entry)),
                      Positioned(left: 7, bottom: 7, child: _KindBadge(entry: entry)),
                      if (entry.pinned)
                        Positioned(
                          right: 7,
                          top: 7,
                          child: Container(
                            width: 22,
                            height: 22,
                            decoration:
                                BoxDecoration(color: const Color(0x73000000), borderRadius: BorderRadius.circular(11)),
                            child: const Icon(BotSeatIcons.pin, size: 13, color: Color(0xFFFFFFFF)),
                          ),
                        ),
                    ],
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(10, 7, 10, 9),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(s.text(entry.title),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.body.copyWith(fontSize: 13, fontWeight: uiWeight(FontWeight.w600))),
                      const SizedBox(height: 2),
                      Row(
                        children: <Widget>[
                          if (hero && bot != null) ...<Widget>[
                            BotAvatar(spec: bot!.avatar, size: 14),
                            const SizedBox(width: 5)
                          ],
                          Expanded(
                              child: Text(s.text(entry.meta),
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: theme.typography.caption.copyWith(fontSize: 11))),
                          if (!hero && entry.linkedGoals > 0) ...<Widget>[
                            Icon(BotSeatIcons.link, size: 12, color: p.link),
                            Text('${entry.linkedGoals}',
                                style: theme.typography.caption.copyWith(fontSize: 11, color: p.link)),
                          ],
                        ],
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _KindBadge extends StatelessWidget {
  const _KindBadge({required this.entry});

  final LibraryEntry entry;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    String label;
    Color bg;
    switch (entry.kind) {
      case LibraryKind.pdf:
        label = 'PDF';
        bg = const Color(0xFFD94A3A);
      case LibraryKind.xlsx:
        label = 'XLSX';
        bg = const Color(0xFF1F8A4C);
      case LibraryKind.image:
        label = s.tr('图像', 'Image');
        bg = const Color(0x73000000);
      case LibraryKind.pptx:
        label = 'PPTX';
        bg = const Color(0xFFD0632A);
      case LibraryKind.note:
        label = s.tr('笔记', 'Note');
        bg = const Color(0xFF8B6B2E);
      case LibraryKind.video:
        label = entry.sizeLabel == null ? 'MP4' : 'MP4 · ${entry.sizeLabel}';
        bg = const Color(0x73000000);
      case LibraryKind.docx:
        label = 'DOCX';
        bg = const Color(0xFF2B5CC8);
      case LibraryKind.json:
        label = 'JSON';
        bg = const Color(0xFF55555C);
    }
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1.5),
      decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(4)),
      child: Text(label,
          style: theme.typography.tag
              .copyWith(fontSize: 9.5, color: const Color(0xFFFFFFFF), fontWeight: uiWeight(FontWeight.w700))),
    );
  }
}

/// Static thumbnail art per library kind (no images needed).
class LibraryPreview extends StatelessWidget {
  const LibraryPreview({super.key, required this.entry, this.compact = false});

  final LibraryEntry entry;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    Widget line(double w, Color c, {double h = 2.5}) => FractionallySizedBox(
          widthFactor: w,
          alignment: Alignment.centerLeft,
          child: Container(
              height: h,
              margin: const EdgeInsets.only(top: 3.5),
              decoration: BoxDecoration(color: c, borderRadius: BorderRadius.circular(2))),
        );
    switch (entry.kind) {
      case LibraryKind.pdf:
      case LibraryKind.docx:
        return ColoredBox(
          color: const Color(0xFFF4F4F6),
          child: Padding(
            padding: EdgeInsets.fromLTRB(compact ? 5 : 16, compact ? 6 : 12, compact ? 5 : 16, 0),
            child: Container(
              padding: EdgeInsets.all(compact ? 3 : 8),
              color: const Color(0xFFFFFFFF),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  line(0.7, const Color(0xFF222222), h: 4.5),
                  line(1, const Color(0xFFDDDDDD)),
                  line(0.9, const Color(0xFFDDDDDD)),
                  if (!compact && entry.preview != null)
                    Padding(
                      padding: const EdgeInsets.only(top: 5),
                      child: Text(s.text(entry.preview!),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.caption.copyWith(fontSize: 8.5, color: const Color(0xFF444444))),
                    )
                  else
                    line(0.8, const Color(0xFFDDDDDD)),
                ],
              ),
            ),
          ),
        );
      case LibraryKind.xlsx:
        return ColoredBox(
          color: const Color(0xFFFFFFFF),
          child: Padding(
            padding: EdgeInsets.all(compact ? 4 : 8),
            child: Column(
              children: <Widget>[
                for (var r = 0; r < 5; r++)
                  Expanded(
                    child: Row(
                      children: <Widget>[
                        for (var c = 0; c < 4; c++)
                          Expanded(
                            child: Container(
                              margin: const EdgeInsets.all(0.5),
                              color: r == 0 ? const Color(0xFFE6F2EA) : const Color(0xFFF2F2F2),
                            ),
                          ),
                      ],
                    ),
                  ),
              ],
            ),
          ),
        );
      case LibraryKind.image:
        final app = AppScope.of(context);
        final asset = entry.previewAsset;
        final bytes = app.assetBytesFor(asset?.cacheKey);
        if (asset != null && bytes == null && app.isLive) {
          unawaited(LiveBackendService.maybeOf(app)?.fetchAssetBytes(cacheKey: asset.cacheKey, apiPath: asset.apiPath));
        }
        const fallback = DecoratedBox(
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: <Color>[Color(0xFF3B2F6B), Color(0xFF2A2140), Color(0xFF16122A)],
            ),
          ),
          child: Align(
            alignment: Alignment(0.55, -0.45),
            child: SizedBox.square(
                dimension: 14,
                child: DecoratedBox(decoration: BoxDecoration(color: Color(0xFFFFE2B0), shape: BoxShape.circle))),
          ),
        );
        if (bytes != null && bytes.isNotEmpty) {
          final pixelSize = ((compact ? 48 : 140) * MediaQuery.devicePixelRatioOf(context)).ceil();
          return Image(
            key: ValueKey<String>('library-image-thumb-${entry.id}'),
            image: ResizeImage(MemoryImage(bytes), width: pixelSize, height: pixelSize, policy: ResizeImagePolicy.fit),
            fit: BoxFit.cover,
            gaplessPlayback: true,
            errorBuilder: (_, __, ___) => fallback,
          );
        }
        return fallback;
      case LibraryKind.pptx:
        return DecoratedBox(
          decoration:
              const BoxDecoration(gradient: LinearGradient(colors: <Color>[Color(0xFFFFE8D6), Color(0xFFFFD2B0)])),
          child: compact
              ? const SizedBox.shrink()
              : Padding(
                  padding: const EdgeInsets.all(12),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(s.text(entry.title).replaceAll('.pptx', ''),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.caption.copyWith(
                              fontSize: 10, fontWeight: uiWeight(FontWeight.w700), color: const Color(0xFF7A3A12))),
                      const SizedBox(height: 8),
                      Row(
                        crossAxisAlignment: CrossAxisAlignment.end,
                        children: const <Widget>[
                          SizedBox(width: 10, height: 14, child: ColoredBox(color: Color(0xFFD0632A))),
                          SizedBox(width: 4),
                          SizedBox(width: 10, height: 24, child: ColoredBox(color: Color(0xFFD0632A))),
                          SizedBox(width: 4),
                          SizedBox(width: 10, height: 18, child: ColoredBox(color: Color(0xFFD0632A))),
                        ],
                      ),
                    ],
                  ),
                ),
        );
      case LibraryKind.note:
        return DecoratedBox(
          decoration: const BoxDecoration(
              gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: <Color>[Color(0xFFF7F1E3), Color(0xFFEFE4CC)])),
          child: compact
              ? const SizedBox.shrink()
              : Padding(
                  padding: const EdgeInsets.all(10),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(s.text(entry.title),
                          maxLines: 1,
                          style: theme.typography.caption.copyWith(
                              fontSize: 10, fontWeight: uiWeight(FontWeight.w700), color: const Color(0xFF5B4A2A))),
                      const SizedBox(height: 4),
                      if (entry.preview != null)
                        Text(s.text(entry.preview!),
                            maxLines: 3,
                            overflow: TextOverflow.ellipsis,
                            style: theme.typography.caption
                                .copyWith(fontSize: 9, color: const Color(0xFF6B5A3A), height: 1.4)),
                    ],
                  ),
                ),
        );
      case LibraryKind.video:
        final app = AppScope.of(context);
        final asset = entry.previewAsset;
        final thumbKey = asset == null ? null : LiveBackendService.videoThumbnailCacheKey(asset.cacheKey);
        final thumbBytes = app.assetBytesFor(thumbKey);
        if (asset != null && thumbBytes == null && app.isLive) {
          unawaited(
            LiveBackendService.maybeOf(app)?.fetchVideoThumbnailBytes(
              cacheKey: asset.cacheKey,
              apiPath: asset.apiPath,
              fileExtension: entry.fileExtension,
            ),
          );
        }
        const gradientFallback = DecoratedBox(
          decoration: BoxDecoration(
              gradient: LinearGradient(
                  begin: Alignment.topLeft,
                  end: Alignment.bottomRight,
                  colors: <Color>[Color(0xFF1F2937), Color(0xFF0B0F17)])),
        );
        final pixelSize = ((compact ? 48 : 140) * MediaQuery.devicePixelRatioOf(context)).ceil();
        return Stack(
          fit: StackFit.expand,
          children: <Widget>[
            if (thumbBytes != null && thumbBytes.isNotEmpty)
              Image(
                key: ValueKey<String>('library-video-thumb-${entry.id}'),
                image: ResizeImage(
                  MemoryImage(thumbBytes),
                  width: pixelSize,
                  height: pixelSize,
                  policy: ResizeImagePolicy.fit,
                ),
                fit: BoxFit.cover,
                gaplessPlayback: true,
                errorBuilder: (_, __, ___) => gradientFallback,
              )
            else
              gradientFallback,
            Center(
              child: Container(
                width: compact ? 16 : 34,
                height: compact ? 16 : 34,
                decoration: const BoxDecoration(color: Color(0x66000000), shape: BoxShape.circle),
                child: Icon(BotSeatIcons.play, size: compact ? 10 : 16, color: const Color(0xFFFFFFFF)),
              ),
            ),
          ],
        );
      case LibraryKind.json:
        return ColoredBox(
          color: const Color(0xFF1E1E22),
          child: compact
              ? const SizedBox.shrink()
              : Padding(
                  padding: const EdgeInsets.all(10),
                  child: Text(s.text(entry.preview ?? const LocalizedText.same('{ }')),
                      maxLines: 4,
                      style: theme.typography.mono.copyWith(fontSize: 9.5, color: const Color(0xFF9FE2B5))),
                ),
        );
    }
  }
}
