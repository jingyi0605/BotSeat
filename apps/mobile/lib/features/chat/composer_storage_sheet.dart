import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import 'chat_attachments.dart';
import 'chat_state.dart';

/// Opens an independent, high-area modal box for browsing and importing files
/// from a connected cloud storage plugin (`roots`, `entries`, `import`),
/// mirroring desktop `RemoteFilePickerModal.tsx`.
Future<List<ComposerAttachment>?> showComposerStorageModal({
  required BuildContext context,
  required ComposerStorageConnection connection,
  required ChatMediaHooks hooks,
  int existingAttachmentCount = 0,
  VoidCallback? onManagePlugins,
}) {
  final theme = BotSeatTheme.maybeOf(context);
  final quality = GlassQualityScope.dataOf(context);
  return Navigator.of(context).push<List<ComposerAttachment>>(
    _StorageModalRoute(
      capturedTheme: theme,
      capturedQuality: quality,
      builder: (modalCtx) => _ComposerStorageModalBody(
        connection: connection,
        hooks: hooks,
        existingAttachmentCount: existingAttachmentCount,
        onClose: () => Navigator.of(modalCtx).pop(),
        onImported: (files) => Navigator.of(modalCtx).pop(files),
        onManagePlugins: onManagePlugins == null
            ? null
            : () {
                Navigator.of(modalCtx).pop();
                onManagePlugins();
              },
      ),
    ),
  );
}

class _StorageModalRoute extends PopupRoute<List<ComposerAttachment>> {
  _StorageModalRoute({
    required this.builder,
    this.capturedTheme,
    this.capturedQuality,
  });

  final WidgetBuilder builder;
  final BotSeatThemeData? capturedTheme;
  final GlassQualityData? capturedQuality;

  @override
  Color? get barrierColor => (capturedTheme ?? BotSeatThemeData.fallback).glass.scrim;

  @override
  bool get barrierDismissible => true;

  @override
  String? get barrierLabel => 'Dismiss';

  @override
  Duration get transitionDuration =>
      (capturedQuality?.reduceMotion ?? false) ? const Duration(milliseconds: 80) : const Duration(milliseconds: 220);

  @override
  Duration get reverseTransitionDuration =>
      (capturedQuality?.reduceMotion ?? false) ? const Duration(milliseconds: 80) : const Duration(milliseconds: 180);

  @override
  Widget buildPage(BuildContext context, Animation<double> animation, Animation<double> secondaryAnimation) {
    final safe = MediaQuery.paddingOf(context);
    final keyboardBottom = MediaQuery.viewInsetsOf(context).bottom;
    final bottomPad = math.max(keyboardBottom, safe.bottom) + 12;
    final topPad = safe.top + 12;

    Widget content = Padding(
      padding: EdgeInsets.fromLTRB(10, topPad, 10, bottomPad),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 680),
          child: Builder(builder: builder),
        ),
      ),
    );
    final theme = capturedTheme;
    if (theme != null) {
      content = BotSeatTheme(data: theme, child: content);
    }
    return content;
  }

  @override
  Widget buildTransitions(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
    Widget child,
  ) {
    if (capturedQuality?.reduceMotion ?? false) {
      return FadeTransition(opacity: animation, child: child);
    }
    final curved = CurvedAnimation(parent: animation, curve: Curves.easeOutCubic, reverseCurve: Curves.easeInCubic);
    return FadeTransition(
      opacity: curved,
      child: ScaleTransition(
        scale: Tween<double>(begin: 0.96, end: 1.0).animate(curved),
        child: child,
      ),
    );
  }
}

class _BreadcrumbEntry {
  const _BreadcrumbEntry({required this.id, required this.label});

  final String id;
  final String label;
}

class _ComposerStorageModalBody extends StatefulWidget {
  const _ComposerStorageModalBody({
    required this.connection,
    required this.hooks,
    required this.existingAttachmentCount,
    required this.onClose,
    required this.onImported,
    this.onManagePlugins,
  });

  final ComposerStorageConnection connection;
  final ChatMediaHooks hooks;
  final int existingAttachmentCount;
  final VoidCallback onClose;
  final ValueChanged<List<ComposerAttachment>> onImported;
  final VoidCallback? onManagePlugins;

  @override
  State<_ComposerStorageModalBody> createState() => _ComposerStorageModalBodyState();
}

class _ComposerStorageModalBodyState extends State<_ComposerStorageModalBody> {
  static const int _kMaxAttachments = 20;

  final TextEditingController _searchController = TextEditingController();
  final FocusNode _searchFocus = FocusNode();

  List<StorageRootItem> _roots = const <StorageRootItem>[];
  String _activeRootId = 'root';
  List<_BreadcrumbEntry> _breadcrumbs = const <_BreadcrumbEntry>[];
  List<StorageEntryItem> _entries = const <StorageEntryItem>[];
  String? _nextCursor;
  bool _hasMore = false;

  bool _loading = true;
  bool _loadingMore = false;
  String? _error;
  bool _authExpired = false;
  String _activeQuery = '';

  final Map<String, StorageEntryItem> _selected = <String, StorageEntryItem>{};

  bool _importing = false;
  String? _importError;
  List<ComposerAttachment> _succeededAssets = const <ComposerAttachment>[];
  List<StorageImportFailure> _failedItems = const <StorageImportFailure>[];

  int get _maxSelectable => (_kMaxAttachments - widget.existingAttachmentCount).clamp(0, _kMaxAttachments);

  @override
  void initState() {
    super.initState();
    _bootstrap();
  }

  @override
  void dispose() {
    _searchController.dispose();
    _searchFocus.dispose();
    super.dispose();
  }

  String _itemKey(StorageEntryItem entry) => '${entry.rootId}::${entry.id}';

  Future<void> _bootstrap() async {
    setState(() {
      _loading = true;
      _error = null;
      _authExpired = false;
    });
    try {
      final roots = await widget.hooks.storageRoots(widget.connection.connectionId);
      if (!mounted) return;
      final firstRoot = roots.isNotEmpty ? roots.first.id : 'root';
      final firstLabel = roots.isNotEmpty ? roots.first.name : '/';
      setState(() {
        _roots = roots;
        _activeRootId = firstRoot;
        _breadcrumbs = <_BreadcrumbEntry>[_BreadcrumbEntry(id: '/', label: firstLabel)];
      });
      await _loadEntries(rootId: firstRoot, parentId: '/');
    } catch (err) {
      if (!mounted) return;
      final msg = err.toString();
      setState(() {
        _loading = false;
        _authExpired = msg.contains('424') || msg.contains('storage_auth_expired');
        _error = msg;
      });
    }
  }

  Future<void> _loadEntries({
    required String rootId,
    required String parentId,
    String? cursor,
    String? query,
    bool append = false,
  }) async {
    setState(() {
      if (append) {
        _loadingMore = true;
      } else {
        _loading = true;
      }
      _error = null;
    });
    try {
      final page = await widget.hooks.storageEntries(
        widget.connection.connectionId,
        rootId: rootId,
        parentId: parentId,
        cursor: cursor,
        query: query,
      );
      if (!mounted) return;
      setState(() {
        _activeRootId = page.rootId;
        _entries = append ? <StorageEntryItem>[..._entries, ...page.entries] : page.entries;
        _nextCursor = page.nextCursor;
        _hasMore = page.hasMore;
        _loading = false;
        _loadingMore = false;
      });
    } catch (err) {
      if (!mounted) return;
      final msg = err.toString();
      setState(() {
        _loading = false;
        _loadingMore = false;
        _authExpired = msg.contains('424') || msg.contains('storage_auth_expired');
        _error = msg;
      });
    }
  }

  void _selectRoot(StorageRootItem root) {
    _searchController.clear();
    _activeQuery = '';
    setState(() {
      _activeRootId = root.id;
      _breadcrumbs = <_BreadcrumbEntry>[_BreadcrumbEntry(id: '/', label: root.name)];
    });
    _loadEntries(rootId: root.id, parentId: '/');
  }

  void _enterFolder(StorageEntryItem folder) {
    final targetRoot = folder.rootId.isNotEmpty ? folder.rootId : _activeRootId;
    _activeQuery = '';
    _searchController.clear();
    setState(() {
      _breadcrumbs = <_BreadcrumbEntry>[
        ..._breadcrumbs,
        _BreadcrumbEntry(id: folder.id, label: folder.name),
      ];
    });
    _loadEntries(rootId: targetRoot, parentId: folder.id);
  }

  void _navigateUp() {
    if (_breadcrumbs.length <= 1) return;
    final nextCrumbs = _breadcrumbs.sublist(0, _breadcrumbs.length - 1);
    setState(() => _breadcrumbs = nextCrumbs);
    _loadEntries(rootId: _activeRootId, parentId: nextCrumbs.last.id, query: _activeQuery);
  }

  void _submitSearch(String raw) {
    final q = raw.trim();
    _activeQuery = q;
    final parentId = _breadcrumbs.isNotEmpty ? _breadcrumbs.last.id : '/';
    _loadEntries(rootId: _activeRootId, parentId: parentId, query: q);
  }

  void _toggleFile(StorageEntryItem entry) {
    if (entry.isDir || entry.isOversize) return;
    final key = _itemKey(entry);
    setState(() {
      if (_selected.containsKey(key)) {
        _selected.remove(key);
      } else if (_selected.length < _maxSelectable) {
        _selected[key] = entry;
      }
    });
  }

  Future<void> _runImport(
    List<StorageImportRequestItem> requests,
    List<ComposerAttachment> carrySucceeded,
  ) async {
    if (requests.isEmpty || _importing) return;
    final s = S.of(context);
    final sourceLabel = widget.connection.displayTitle(s.locale);
    setState(() {
      _importing = true;
      _importError = null;
    });
    try {
      final outcome = await widget.hooks.importFromStorage(
        widget.connection.connectionId,
        requests,
        sourceLabel,
      );
      if (!mounted) return;
      if (outcome.authExpired) {
        setState(() {
          _importing = false;
          _authExpired = true;
        });
        return;
      }
      final combined = <ComposerAttachment>[...carrySucceeded, ...outcome.succeeded];
      if (outcome.failed.isEmpty) {
        widget.onImported(combined);
        return;
      }
      setState(() {
        _importing = false;
        _succeededAssets = combined;
        _failedItems = outcome.failed;
      });
    } catch (err) {
      if (!mounted) return;
      final msg = err.toString();
      setState(() {
        _importing = false;
        _authExpired = msg.contains('424') || msg.contains('storage_auth_expired');
        _importError = msg;
      });
    }
  }

  void _confirmImport() {
    var idx = 0;
    final requests = <StorageImportRequestItem>[
      for (final entry in _selected.values)
        StorageImportRequestItem(
          clientItemId: 'mob-${idx++}-${entry.id}',
          rootId: entry.rootId.isNotEmpty ? entry.rootId : _activeRootId,
          itemId: entry.id,
          name: entry.name,
          exportMimeType: entry.exportFormats.isNotEmpty ? entry.exportFormats.first.mimeType : null,
        ),
    ];
    _runImport(requests, const <ComposerAttachment>[]);
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final isDark = theme.isDark;
    final title = widget.connection.displayTitle(s.locale);
    final currentParent = _breadcrumbs.isNotEmpty ? _breadcrumbs.last.id : '/';
    final modalBg = isDark ? const Color(0xFF1C1C1E) : const Color(0xFFFFFFFF);

    return Container(
      key: const ValueKey<String>('composer-storage-modal'),
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        color: modalBg,
        borderRadius: BorderRadius.circular(20),
        border: Border.all(color: p.hairline, width: 0.6),
        boxShadow: <BoxShadow>[
          BoxShadow(
            color: Color(isDark ? 0x66000000 : 0x26000000),
            blurRadius: 28,
            offset: const Offset(0, 10),
          ),
        ],
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          // Compact top header bar
          Padding(
            padding: const EdgeInsets.fromLTRB(14, 12, 10, 10),
            child: Row(
              children: <Widget>[
                if (_breadcrumbs.length > 1)
                  GestureDetector(
                    key: const ValueKey<String>('storage-picker-up'),
                    behavior: HitTestBehavior.opaque,
                    onTap: _navigateUp,
                    child: Padding(
                      padding: const EdgeInsets.only(right: 6),
                      child: SizedBox(
                        width: 30,
                        height: 30,
                        child: Center(child: Icon(BotSeatIcons.chevronLeft, size: 22, color: p.text)),
                      ),
                    ),
                  )
                else
                  Padding(
                    padding: const EdgeInsets.only(right: 8),
                    child: Icon(BotSeatIcons.cloud, size: 19, color: p.text),
                  ),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Text(title, style: theme.typography.pageTitle, maxLines: 1, overflow: TextOverflow.ellipsis),
                      if (_breadcrumbs.isNotEmpty)
                        Text(
                          _breadcrumbs.map((b) => b.label).join(' / '),
                          style: theme.typography.caption,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                    ],
                  ),
                ),
                GestureDetector(
                  key: const ValueKey<String>('storage-picker-refresh'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () => _loadEntries(rootId: _activeRootId, parentId: currentParent, query: _activeQuery),
                  child: SizedBox(
                    width: 34,
                    height: 34,
                    child: Center(child: Icon(BotSeatIcons.refresh, size: 18, color: p.muted)),
                  ),
                ),
                GestureDetector(
                  key: const ValueKey<String>('storage-picker-close'),
                  behavior: HitTestBehavior.opaque,
                  onTap: widget.onClose,
                  child: SizedBox(
                    width: 34,
                    height: 34,
                    child: Center(child: Icon(BotSeatIcons.close, size: 19, color: p.muted)),
                  ),
                ),
              ],
            ),
          ),
          // Optional multi-root strip
          if (_roots.length > 1)
            SizedBox(
              height: 34,
              child: ListView.separated(
                padding: const EdgeInsets.symmetric(horizontal: 14),
                scrollDirection: Axis.horizontal,
                itemCount: _roots.length,
                separatorBuilder: (_, __) => const SizedBox(width: 6),
                itemBuilder: (context, index) {
                  final root = _roots[index];
                  final selected = root.id == _activeRootId;
                  return GestureDetector(
                    onTap: () => _selectRoot(root),
                    child: Container(
                      padding: const EdgeInsets.symmetric(horizontal: 11),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: selected ? p.primary : p.surface,
                        borderRadius: BorderRadius.circular(15),
                        border: Border.all(color: selected ? p.primary : p.hairline, width: 0.5),
                      ),
                      child: Text(
                        root.name,
                        style: theme.typography.caption.copyWith(
                          color: selected ? p.onPrimary : p.text,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  );
                },
              ),
            ),
          // Optional search bar
          if (widget.connection.capabilities.search)
            Padding(
              padding: EdgeInsets.fromLTRB(14, _roots.length > 1 ? 8 : 0, 14, 8),
              child: Container(
                height: 36,
                padding: const EdgeInsets.symmetric(horizontal: 10),
                decoration: BoxDecoration(
                  color: p.surface,
                  borderRadius: BorderRadius.circular(10),
                  border: Border.all(color: p.hairline, width: 0.5),
                ),
                child: Row(
                  children: <Widget>[
                    Icon(BotSeatIcons.search, size: 15, color: p.muted),
                    const SizedBox(width: 7),
                    Expanded(
                      child: Stack(
                        alignment: Alignment.centerLeft,
                        children: <Widget>[
                          ValueListenableBuilder<TextEditingValue>(
                            valueListenable: _searchController,
                            builder: (_, value, __) => value.text.isEmpty
                                ? IgnorePointer(
                                    child: Text(
                                      s.tr('搜索云盘文件…', 'Search cloud files…'),
                                      style: theme.typography.body.copyWith(fontSize: 13.5, color: p.muted),
                                    ),
                                  )
                                : const SizedBox.shrink(),
                          ),
                          BotSeatTextInput(
                            key: const ValueKey<String>('storage-picker-search'),
                            controller: _searchController,
                            focusNode: _searchFocus,
                            maxLines: 1,
                            textInputAction: TextInputAction.search,
                            onSubmitted: _submitSearch,
                          ),
                        ],
                      ),
                    ),
                    if (_searchController.text.isNotEmpty)
                      GestureDetector(
                        onTap: () {
                          _searchController.clear();
                          _submitSearch('');
                          setState(() {});
                        },
                        child: Icon(BotSeatIcons.close, size: 15, color: p.muted),
                      ),
                  ],
                ),
              ),
            ),
          SizedBox(height: 0.5, child: ColoredBox(color: p.hairline)),
          // Inline alerts (auth expired / partial failure / import error)
          if (_authExpired)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 9),
              color: p.danger.withValues(alpha: 0.08),
              child: Row(
                children: <Widget>[
                  Expanded(
                    child: Text(
                      s.tr('网盘授权已过期，请在插件管理中重新授权。', 'Cloud drive authorization expired. Re-authorize in Plugins.'),
                      style: theme.typography.caption.copyWith(color: p.danger),
                    ),
                  ),
                  if (widget.onManagePlugins != null)
                    GestureDetector(
                      onTap: widget.onManagePlugins,
                      child: Padding(
                        padding: const EdgeInsets.only(left: 10),
                        child: Text(
                          s.tr('去重新授权', 'Re-authorize'),
                          style: theme.typography.caption.copyWith(color: p.link, fontWeight: FontWeight.w600),
                        ),
                      ),
                    ),
                ],
              ),
            ),
          if (_failedItems.isNotEmpty)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 9),
              color: p.surface,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(
                    s.tr('${_failedItems.length} 个文件导入失败', '${_failedItems.length} file(s) failed to import'),
                    style: theme.typography.caption.copyWith(color: p.danger, fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 3),
                  for (final fail in _failedItems.take(3))
                    Text(
                      '${fail.request.name}: ${fail.error}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.caption,
                    ),
                  const SizedBox(height: 6),
                  Row(
                    children: <Widget>[
                      GestureDetector(
                        key: const ValueKey<String>('storage-picker-retry-failed'),
                        onTap: _importing
                            ? null
                            : () => _runImport(
                                  _failedItems.map((f) => f.request).toList(),
                                  _succeededAssets,
                                ),
                        child: Text(
                          s.tr('重试失败项', 'Retry failed'),
                          style: theme.typography.caption.copyWith(color: p.link, fontWeight: FontWeight.w600),
                        ),
                      ),
                      if (_succeededAssets.isNotEmpty) ...<Widget>[
                        const SizedBox(width: 16),
                        GestureDetector(
                          key: const ValueKey<String>('storage-picker-use-succeeded'),
                          onTap: () => widget.onImported(_succeededAssets),
                          child: Text(
                            s.tr(
                              '仅使用已成功的 (${_succeededAssets.length})',
                              'Use succeeded (${_succeededAssets.length})',
                            ),
                            style: theme.typography.caption.copyWith(color: p.text, fontWeight: FontWeight.w600),
                          ),
                        ),
                      ],
                    ],
                  ),
                ],
              ),
            ),
          if (_importError != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 8, 14, 4),
              child: Text(_importError!, style: theme.typography.caption.copyWith(color: p.danger)),
            ),
          // Full-width flat file listing (no extra outer card wrappers)
          Expanded(
            child: _buildEntriesBody(s, theme),
          ),
          // Compact footer action bar
          SizedBox(height: 0.5, child: ColoredBox(color: p.hairline)),
          Padding(
            padding: const EdgeInsets.fromLTRB(14, 10, 14, 12),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    s.tr('已选 ${_selected.length} 项', '${_selected.length} selected'),
                    style: theme.typography.secondary,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: widget.onClose,
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                    child: Text(s.cancel, style: theme.typography.button.copyWith(color: p.muted, fontSize: 13.5)),
                  ),
                ),
                const SizedBox(width: 6),
                GestureDetector(
                  key: const ValueKey<String>('storage-picker-confirm'),
                  onTap: (_selected.isEmpty || _importing || _authExpired) ? null : _confirmImport,
                  child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 9),
                    decoration: BoxDecoration(
                      color: (_selected.isEmpty || _importing || _authExpired)
                          ? p.primary.withValues(alpha: 0.25)
                          : p.primary,
                      borderRadius: BorderRadius.circular(999),
                    ),
                    child: Text(
                      _importing
                          ? s.tr('导入中…', 'Importing…')
                          : s.tr('导入 (${_selected.length})', 'Import (${_selected.length})'),
                      style: theme.typography.button.copyWith(color: p.onPrimary, fontSize: 13.5),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildEntriesBody(S s, BotSeatThemeData theme) {
    final p = theme.palette;
    if (_loading) {
      return Center(
        child: Text(s.tr('正在加载网盘文件…', 'Loading cloud files…'), style: theme.typography.secondary),
      );
    }
    if (_error != null && _entries.isEmpty) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 20),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Text(
                s.tr('加载失败，请重试', 'Failed to load files'),
                style: theme.typography.body.copyWith(color: p.danger),
              ),
              const SizedBox(height: 6),
              Text(_error!, style: theme.typography.caption, textAlign: TextAlign.center, maxLines: 3),
              const SizedBox(height: 12),
              GestureDetector(
                onTap: _bootstrap,
                child: Text(
                  s.tr('重新加载', 'Retry'),
                  style: theme.typography.body.copyWith(color: p.link, fontWeight: FontWeight.w600),
                ),
              ),
            ],
          ),
        ),
      );
    }
    if (_entries.isEmpty) {
      return Center(
        child: Text(s.tr('当前目录暂无文件', 'No files in this folder'), style: theme.typography.secondary),
      );
    }

    final showLoadMore = _hasMore && _nextCursor != null;
    final totalCount = _entries.length + (showLoadMore ? 1 : 0);

    return ListView.separated(
      padding: const EdgeInsets.symmetric(vertical: 4),
      itemCount: totalCount,
      separatorBuilder: (_, index) => index >= _entries.length - 1
          ? const SizedBox.shrink()
          : Padding(
              padding: const EdgeInsets.only(left: 48),
              child: SizedBox(height: 0.5, child: ColoredBox(color: p.hairline)),
            ),
      itemBuilder: (context, index) {
        if (index >= _entries.length) {
          return Center(
            child: GestureDetector(
              key: const ValueKey<String>('storage-picker-load-more'),
              behavior: HitTestBehavior.opaque,
              onTap: _loadingMore
                  ? null
                  : () => _loadEntries(
                        rootId: _activeRootId,
                        parentId: _breadcrumbs.isNotEmpty ? _breadcrumbs.last.id : '/',
                        cursor: _nextCursor,
                        query: _activeQuery,
                        append: true,
                      ),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 12, horizontal: 20),
                child: Text(
                  _loadingMore ? s.tr('加载中…', 'Loading…') : s.tr('加载更多', 'Load more'),
                  style: theme.typography.caption.copyWith(color: p.link, fontWeight: FontWeight.w600),
                ),
              ),
            ),
          );
        }
        return _buildEntryRow(_entries[index], s, theme);
      },
    );
  }

  Widget _buildEntryRow(StorageEntryItem entry, S s, BotSeatThemeData theme) {
    final p = theme.palette;
    final key = _itemKey(entry);
    final selected = _selected.containsKey(key);
    final oversize = entry.isOversize;
    final sizeText = entry.byteSize != null && entry.byteSize! > 0 ? formatAttachmentSize(entry.byteSize!) : '';
    final subtitle = entry.isDir
        ? s.tr('文件夹', 'Folder')
        : oversize
            ? s.tr('$sizeText · 超过单文件大小限制', '$sizeText · Exceeds size limit')
            : sizeText.isNotEmpty
                ? sizeText
                : (entry.mimeType ?? '');

    return GestureDetector(
      key: ValueKey<String>('storage-entry-${entry.id}'),
      behavior: HitTestBehavior.opaque,
      onTap: entry.isDir ? () => _enterFolder(entry) : (oversize ? null : () => _toggleFile(entry)),
      child: Container(
        color: selected ? p.link.withValues(alpha: 0.08) : const Color(0x00000000),
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        child: Row(
          children: <Widget>[
            Icon(
              entry.isDir ? BotSeatIcons.folder : BotSeatIcons.doc,
              size: 20,
              color: entry.isDir ? p.text : p.muted,
            ),
            const SizedBox(width: 12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Text(
                    entry.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.body.copyWith(
                      fontSize: 14.5,
                      color: oversize ? p.muted : p.text,
                    ),
                  ),
                  if (subtitle.isNotEmpty) ...<Widget>[
                    const SizedBox(height: 1),
                    Text(
                      subtitle,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.caption,
                    ),
                  ],
                ],
              ),
            ),
            const SizedBox(width: 10),
            if (entry.isDir)
              Icon(BotSeatIcons.chevronRight, size: 17, color: p.muted)
            else if (selected)
              Icon(BotSeatIcons.checkCircle, size: 20, color: p.link)
            else
              Icon(BotSeatIcons.circle, size: 20, color: oversize ? p.hairline : p.muted),
          ],
        ),
      ),
    );
  }
}
