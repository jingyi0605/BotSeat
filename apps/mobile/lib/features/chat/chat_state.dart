import 'dart:async';
import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import '../../l10n/app_strings.dart';
import '../../state/models.dart';

/// Resolves the canonical Spec 023 draft persistence key:
/// - Targeted task input: `task:<taskId>`
/// - Primary 1:1 bot DM: `bot:<botId>`
/// - Temporary session (`bot_side_chat`) or group chat: `channel:<channelId>`
String resolveChatDraftKey({
  String? botId,
  String? channelId,
  String? taskId,
  bool isSideChat = false,
  bool isGroup = false,
}) {
  if (taskId != null && taskId.isNotEmpty) return 'task:$taskId';
  if (!isSideChat && !isGroup && botId != null && botId.isNotEmpty) {
    return 'bot:$botId';
  }
  if (channelId != null && channelId.isNotEmpty) return 'channel:$channelId';
  if (botId != null && botId.isNotEmpty) return 'bot:$botId';
  return '';
}

/// Per-channel composer draft (text + quoted reply + pending attachments).
/// Secret values from the `process-secrets` card are NEVER written here.
@immutable
class ChatDraft {
  const ChatDraft({
    this.text = '',
    this.quote,
    this.attachments = const <ComposerAttachment>[],
  });

  final String text;
  final QuotedReply? quote;
  final List<ComposerAttachment> attachments;

  bool get isEmpty => text.isEmpty && quote == null && attachments.isEmpty;

  static bool _sameAttachments(List<ComposerAttachment> a, List<ComposerAttachment> b) {
    if (identical(a, b)) return true;
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      final x = a[i];
      final y = b[i];
      if (x.id != y.id ||
          x.name != y.name ||
          x.kind != y.kind ||
          x.mimeType != y.mimeType ||
          x.byteSize != y.byteSize ||
          x.sha256 != y.sha256 ||
          x.source != y.source ||
          x.bytes?.length != y.bytes?.length) {
        return false;
      }
    }
    return true;
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is ChatDraft &&
          text == other.text &&
          quote == other.quote &&
          _sameAttachments(attachments, other.attachments);

  @override
  int get hashCode => Object.hash(text, quote, attachments.length);
}

/// Pluggable persistence backend for [ChatDraftStore] (wired to Rust Core
/// encrypted SQLite `drafts` table in live mode).
class ChatDraftPersistence {
  const ChatDraftPersistence({
    required this.load,
    required this.save,
  });

  final Future<ChatDraft?> Function(String channelId) load;
  final Future<void> Function(String channelId, ChatDraft draft) save;
}

class _PendingDraftWrite {
  const _PendingDraftWrite({
    required this.scope,
    required this.channelId,
    required this.draft,
    required this.persistence,
  });

  final String scope;
  final String channelId;
  final ChatDraft draft;
  final ChatDraftPersistence persistence;
}

/// Space- and channel-isolated composer draft store backed by an optional
/// persistent adapter (Rust Core encrypted `drafts` table via FFI).
class ChatDraftStore extends ChangeNotifier {
  ChatDraftStore({
    this.saveDebounce = defaultSaveDebounce,
    ChatDraftPersistence? persistence,
  }) : _persistence = persistence;

  static const Duration defaultSaveDebounce = Duration(milliseconds: 200);

  /// Process-wide default store used when a screen is not given one.
  static final ChatDraftStore instance = ChatDraftStore();

  final Duration saveDebounce;
  ChatDraftPersistence? _persistence;
  String _activeScope = '';

  final Map<String, Map<String, ChatDraft>> _draftsByScope = <String, Map<String, ChatDraft>>{};
  final Map<String, String> _keyAliases = <String, String>{};
  final Map<String, int> _revisions = <String, int>{};
  final Set<String> _hydratedKeys = <String>{};
  final Map<String, Timer> _saveTimers = <String, Timer>{};
  final Map<String, _PendingDraftWrite> _pendingWrites = <String, _PendingDraftWrite>{};
  final Set<Future<void>> _inFlightWrites = <Future<void>>{};

  String get activeScope => _activeScope;

  String _scopedKey(String scope, String channelId) => '$scope\u0000$channelId';

  Map<String, ChatDraft> _scopeMap(String scope) =>
      _draftsByScope.putIfAbsent(scope, () => <String, ChatDraft>{});

  void bindPersistence(ChatDraftPersistence? persistence) {
    _persistence = persistence;
  }

  /// Switches the active space scope, flushing pending writes for the previous
  /// scope first so no draft ever lands in the wrong space partition.
  Future<void> setActiveScope(String scope, {bool flushPrevious = true}) async {
    if (scope == _activeScope) return;
    if (flushPrevious) {
      await flush();
    }
    _activeScope = scope;
    _hydratedKeys.removeWhere((k) => k.startsWith('$scope\u0000'));
    notifyListeners();
  }

  /// Drops cached drafts and cancels pending writes for a wiped space scope.
  void clearScope(String scope) {
    final prefix = '$scope\u0000';
    final timerKeys = _saveTimers.keys.where((k) => k.startsWith(prefix)).toList();
    for (final k in timerKeys) {
      _saveTimers.remove(k)?.cancel();
      _pendingWrites.remove(k);
    }
    _draftsByScope.remove(scope);
    _revisions.removeWhere((k, _) => k.startsWith(prefix));
    _hydratedKeys.removeWhere((k) => k.startsWith(prefix));
    if (scope == _activeScope) {
      notifyListeners();
    }
  }

  /// Maps a legacy raw channel ID (e.g. primary DM `channelId`) to its canonical
  /// Spec 023 key (`bot:<botId>`) so legacy readers remain consistent.
  void registerAlias(String legacyKey, String canonicalKey) {
    if (legacyKey.isEmpty || canonicalKey.isEmpty || legacyKey == canonicalKey) return;
    _keyAliases[legacyKey] = canonicalKey;
  }

  ChatDraft read(String channelId) {
    final map = _draftsByScope[_activeScope];
    if (map == null) return const ChatDraft();
    final direct = map[channelId];
    if (direct != null && !direct.isEmpty) return direct;
    final aliased = _keyAliases[channelId];
    if (aliased != null) {
      return map[aliased] ?? const ChatDraft();
    }
    return const ChatDraft();
  }

  List<ComposerAttachment> readAttachments(String channelId) =>
      List<ComposerAttachment>.of(read(channelId).attachments);

  void saveAttachments(String channelId, List<ComposerAttachment> attachments) {
    final current = read(channelId);
    save(
      channelId,
      ChatDraft(
        text: current.text,
        quote: current.quote,
        attachments: List<ComposerAttachment>.unmodifiable(attachments),
      ),
      immediate: true,
    );
  }

  void save(String channelId, ChatDraft draft, {bool immediate = false}) {
    final scope = _activeScope;
    final key = _scopedKey(scope, channelId);
    final map = _scopeMap(scope);
    final prev = map[channelId] ?? const ChatDraft();

    _revisions[key] = (_revisions[key] ?? 0) + 1;
    _hydratedKeys.add(key);

    var changed = false;
    if (draft.isEmpty) {
      changed = map.remove(channelId) != null;
    } else if (prev != draft) {
      map[channelId] = draft;
      changed = true;
    }

    if (changed) {
      notifyListeners();
    }

    final persistence = _persistence;
    if (persistence == null) return;
    if (!changed && prev.isEmpty && draft.isEmpty) return;

    _schedulePersist(
      key: key,
      write: _PendingDraftWrite(
        scope: scope,
        channelId: channelId,
        draft: draft,
        persistence: persistence,
      ),
      immediate: immediate || draft.isEmpty,
    );
  }

  void clear(String channelId) {
    save(channelId, const ChatDraft(), immediate: true);
  }

  void _schedulePersist({
    required String key,
    required _PendingDraftWrite write,
    required bool immediate,
  }) {
    _saveTimers.remove(key)?.cancel();
    _pendingWrites[key] = write;
    if (immediate || saveDebounce == Duration.zero) {
      unawaited(_executePendingKey(key));
      return;
    }
    _saveTimers[key] = Timer(saveDebounce, () {
      _saveTimers.remove(key);
      unawaited(_executePendingKey(key));
    });
  }

  Future<void> _executePendingKey(String key) {
    _saveTimers.remove(key)?.cancel();
    final pending = _pendingWrites.remove(key);
    if (pending == null) return Future<void>.value();
    final future = () async {
      try {
        await pending.persistence.save(pending.channelId, pending.draft);
      } catch (_) {
        // Keep in-memory copy intact if persistence transiently fails.
      }
    }();
    _inFlightWrites.add(future);
    future.whenComplete(() => _inFlightWrites.remove(future));
    return future;
  }

  /// Flushes any pending debounced write for [channelId] in the active scope.
  Future<void> flushChannel(String channelId) async {
    final key = _scopedKey(_activeScope, channelId);
    await _executePendingKey(key);
  }

  /// Flushes all pending debounced writes and waits for in-flight writes to settle.
  Future<void> flush() async {
    final keys = _pendingWrites.keys.toList();
    final tasks = <Future<void>>[
      for (final key in keys) _executePendingKey(key),
      ..._inFlightWrites,
    ];
    if (tasks.isEmpty) return;
    await Future.wait<void>(tasks);
  }

  /// Hydrates [channelId]'s draft from the bound persistence layer if it has not
  /// been edited locally in the current session.
  Future<ChatDraft> hydrate(String channelId, {bool force = false}) async {
    final persistence = _persistence;
    if (persistence == null) return read(channelId);
    final scope = _activeScope;
    final key = _scopedKey(scope, channelId);
    if (!force && _hydratedKeys.contains(key)) {
      return read(channelId);
    }
    final revBefore = _revisions[key] ?? 0;
    try {
      final loaded = await persistence.load(channelId);
      if (scope != _activeScope || (_revisions[key] ?? 0) != revBefore) {
        return read(channelId);
      }
      _hydratedKeys.add(key);
      if (loaded != null && !loaded.isEmpty) {
        final map = _scopeMap(scope);
        if (map[channelId] != loaded) {
          map[channelId] = loaded;
          notifyListeners();
        }
      }
    } catch (_) {
      // Best-effort hydration; leave in-memory state untouched.
    }
    return read(channelId);
  }

  /// Pre-hydrates drafts for all conversations in the active space.
  Future<void> hydrateAll(Iterable<String> channelIds) async {
    if (_persistence == null) return;
    final unique = channelIds.where((id) => id.isNotEmpty).toSet();
    if (unique.isEmpty) return;
    await Future.wait<void>(<Future<void>>[
      for (final id in unique) hydrate(id),
    ]);
  }

  /// Every persisted text across all spaces (tests assert secrets never land here).
  Iterable<String> get debugAllTexts sync* {
    for (final scopeMap in _draftsByScope.values) {
      for (final d in scopeMap.values) {
        yield d.text;
        final q = d.quote;
        if (q != null) yield q.excerpt;
      }
    }
  }

  @visibleForTesting
  void resetForTest() {
    for (final timer in _saveTimers.values) {
      timer.cancel();
    }
    _saveTimers.clear();
    _pendingWrites.clear();
    _inFlightWrites.clear();
    _draftsByScope.clear();
    _keyAliases.clear();
    _revisions.clear();
    _hydratedKeys.clear();
    _activeScope = '';
    _persistence = null;
  }
}

/// Minimal structured client log. Card submissions only record field NAMES /
/// counts, never values (process-secrets requirement).
class ChatEventLog {
  ChatEventLog({this.capacity = 200});

  static final ChatEventLog instance = ChatEventLog();

  final int capacity;
  final List<String> _lines = <String>[];

  List<String> get lines => List<String>.unmodifiable(_lines);

  void record(String line) {
    _lines.add(line);
    if (_lines.length > capacity) _lines.removeAt(0);
  }

  void clear() => _lines.clear();
}

/// Quoted message shown above the composer and on the sent bubble.
@immutable
class QuotedReply {
  const QuotedReply({required this.messageId, required this.author, required this.excerpt});

  final String messageId;
  final String author;
  final String excerpt;

  Map<String, Object?> toJson() => <String, Object?>{
        'messageId': messageId,
        'author': author,
        'excerpt': excerpt,
      };

  static QuotedReply? fromJson(Map<String, dynamic> json) {
    final messageId = json['messageId']?.toString() ?? '';
    final author = json['author']?.toString() ?? '';
    final excerpt = json['excerpt']?.toString() ?? '';
    if (messageId.isEmpty && author.isEmpty && excerpt.isEmpty) return null;
    return QuotedReply(messageId: messageId, author: author, excerpt: excerpt);
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is QuotedReply &&
          messageId == other.messageId &&
          author == other.author &&
          excerpt == other.excerpt;

  @override
  int get hashCode => Object.hash(messageId, author, excerpt);
}

enum ComposerAttachmentKind { photo, file, camera, cloud, voice }

/// Pending attachment chip in the composer.
@immutable
class ComposerAttachment {
  const ComposerAttachment({
    required this.id,
    required this.name,
    required this.kind,
    this.mimeType = 'application/octet-stream',
    this.byteSize = 0,
    this.bytes,
    this.sha256,
    this.sizeLabel,
    this.source,
  });

  final String id;
  final String name;
  final ComposerAttachmentKind kind;
  final String mimeType;
  final int byteSize;
  final Uint8List? bytes;

  /// Populated for pre-uploaded assets (e.g. Cloud Drive imports via `/storage/import`)
  /// or once a local asset is uploaded to `POST /api/v0/assets`.
  final String? sha256;
  final String? sizeLabel;

  /// Cloud drive / plugin name for `Spec 017` imports.
  final String? source;

  bool get isImage {
    if (mimeType.toLowerCase().startsWith('image/')) return true;
    final lower = name.toLowerCase();
    return lower.endsWith('.png') ||
        lower.endsWith('.jpg') ||
        lower.endsWith('.jpeg') ||
        lower.endsWith('.gif') ||
        lower.endsWith('.webp') ||
        lower.endsWith('.heic') ||
        lower.endsWith('.bmp');
  }

  ComposerAttachment copyWith({
    String? sha256,
    int? byteSize,
    String? mimeType,
    String? name,
  }) =>
      ComposerAttachment(
        id: id,
        name: name ?? this.name,
        kind: kind,
        mimeType: mimeType ?? this.mimeType,
        byteSize: byteSize ?? this.byteSize,
        bytes: bytes,
        sha256: sha256 ?? this.sha256,
        sizeLabel: sizeLabel,
        source: source,
      );
}

/// Capabilities declared by a connected cloud storage plugin (`GET /api/v0/plugins/composer`).
@immutable
class ComposerStorageCapabilities {
  const ComposerStorageCapabilities({
    this.search = false,
    this.multiRoot = false,
    this.thumbnails = false,
    this.exportableDocs = false,
  });

  final bool search;
  final bool multiRoot;
  final bool thumbnails;
  final bool exportableDocs;
}

/// A real connected cloud storage plugin returned by `GET /api/v0/plugins/composer`.
@immutable
class ComposerStorageConnection {
  const ComposerStorageConnection({
    required this.connectionId,
    required this.pluginKey,
    required this.pluginName,
    this.accountLabel,
    this.providerKind,
    this.capabilities = const ComposerStorageCapabilities(),
  });

  final String connectionId;
  final String pluginKey;
  final LocalizedText pluginName;
  final String? accountLabel;
  final String? providerKind;
  final ComposerStorageCapabilities capabilities;

  String displayTitle(AppLocale locale) {
    final name = pluginName.resolve(locale);
    final acc = accountLabel?.trim() ?? '';
    if (acc.isNotEmpty && acc != name && acc != pluginName.en && acc != pluginName.zh) {
      return '$name · $acc';
    }
    return name;
  }
}

/// Root folder / shared drive returned by `GET /api/v0/plugin-connections/{id}/storage/roots`.
@immutable
class StorageRootItem {
  const StorageRootItem({required this.id, required this.name, this.kind});

  final String id;
  final String name;
  final String? kind;
}

/// Alternative export format for cloud-native docs (e.g. Google Docs -> PDF/DOCX).
@immutable
class StorageExportFormat {
  const StorageExportFormat({required this.mimeType, required this.label, this.extension});

  final String mimeType;
  final String label;
  final String? extension;
}

/// File or directory entry returned by `GET /api/v0/plugin-connections/{id}/storage/entries`.
@immutable
class StorageEntryItem {
  const StorageEntryItem({
    required this.id,
    required this.rootId,
    required this.name,
    required this.isDir,
    this.path,
    this.mimeType,
    this.byteSize,
    this.modifiedAt,
    this.exportFormats = const <StorageExportFormat>[],
  });

  final String id;
  final String rootId;
  final String name;
  final bool isDir;
  final String? path;
  final String? mimeType;
  final int? byteSize;
  final String? modifiedAt;
  final List<StorageExportFormat> exportFormats;

  bool get isVideo {
    final m = (mimeType ?? '').toLowerCase();
    if (m.startsWith('video/')) return true;
    final lower = name.toLowerCase();
    return lower.endsWith('.mp4') ||
        lower.endsWith('.mov') ||
        lower.endsWith('.webm') ||
        lower.endsWith('.mkv') ||
        lower.endsWith('.m4v');
  }

  bool get isOversize {
    if (isDir || byteSize == null || byteSize! <= 0) return false;
    final limit = isVideo ? 200 * 1024 * 1024 : 25 * 1024 * 1024;
    return byteSize! > limit;
  }
}

/// Paginated folder listing returned by `GET /api/v0/plugin-connections/{id}/storage/entries`.
@immutable
class StorageListPage {
  const StorageListPage({
    required this.rootId,
    required this.parentId,
    required this.entries,
    this.nextCursor,
    this.hasMore = false,
  });

  final String rootId;
  final String parentId;
  final List<StorageEntryItem> entries;
  final String? nextCursor;
  final bool hasMore;
}

/// Single selected item sent to `POST /api/v0/plugin-connections/{id}/storage/import`.
@immutable
class StorageImportRequestItem {
  const StorageImportRequestItem({
    required this.clientItemId,
    required this.rootId,
    required this.itemId,
    required this.name,
    this.exportMimeType,
  });

  final String clientItemId;
  final String rootId;
  final String itemId;
  final String name;
  final String? exportMimeType;

  Map<String, Object?> toJson() => <String, Object?>{
        'clientItemId': clientItemId,
        'rootId': rootId,
        'itemId': itemId,
        'name': name,
        if (exportMimeType != null && exportMimeType!.isNotEmpty) 'exportMimeType': exportMimeType,
      };
}

@immutable
class StorageImportFailure {
  const StorageImportFailure({required this.request, required this.error});

  final StorageImportRequestItem request;
  final String error;
}

@immutable
class StorageImportBatchOutcome {
  const StorageImportBatchOutcome({
    required this.succeeded,
    this.failed = const <StorageImportFailure>[],
    this.authExpired = false,
  });

  final List<ComposerAttachment> succeeded;
  final List<StorageImportFailure> failed;
  final bool authExpired;
}

/// Recorded raw audio payload ready for `POST /api/v0/transcriptions`.
@immutable
class RecordedVoiceAudio {
  const RecordedVoiceAudio({
    required this.bytes,
    required this.mimeType,
    required this.durationMs,
  });

  final Uint8List bytes;
  final String mimeType;
  final int durationMs;
}

/// What the composer hands to the screen when the user taps send.
@immutable
class ComposerSubmission {
  const ComposerSubmission({required this.text, this.quote, this.attachments = const <ComposerAttachment>[]});

  final String text;
  final QuotedReply? quote;
  final List<ComposerAttachment> attachments;
}

/// Native capture, picker, cloud-storage, and speech-to-text hooks.
/// Live sessions inject real device + backend hooks via `buildLiveMediaHooks`;
/// [ChatMediaHooks.simulated] is reserved for offline preview & widget tests.
@immutable
class ChatMediaHooks {
  const ChatMediaHooks({
    this.isLive = false,
    this.pickPhotos,
    this.pickFiles,
    this.capturePhoto,
    this.transcribe,
    this.startVoiceRecording,
    this.readVoiceAmplitude,
    this.stopVoiceRecording,
    this.cancelVoiceRecording,
    this.checkTranscriptionAvailable,
    this.transcribeAudio,
    this.listStorageConnections,
    this.listStorageRoots,
    this.listStorageEntries,
    this.importStorageFiles,
  });

  final bool isLive;
  final Future<List<ComposerAttachment>> Function()? pickPhotos;
  final Future<List<ComposerAttachment>> Function()? pickFiles;
  final Future<ComposerAttachment?> Function()? capturePhoto;
  final Future<String> Function(Duration recorded)? transcribe;
  final Future<void> Function()? startVoiceRecording;
  final Future<double> Function()? readVoiceAmplitude;
  final Future<RecordedVoiceAudio?> Function()? stopVoiceRecording;
  final Future<void> Function()? cancelVoiceRecording;
  final Future<bool> Function()? checkTranscriptionAvailable;
  final Future<String> Function(RecordedVoiceAudio audio, AppLocale locale)? transcribeAudio;
  final Future<List<ComposerStorageConnection>> Function()? listStorageConnections;
  final Future<List<StorageRootItem>> Function(String connectionId)? listStorageRoots;
  final Future<StorageListPage> Function(
    String connectionId, {
    String? rootId,
    String? parentId,
    String? cursor,
    String? query,
  })? listStorageEntries;
  final Future<StorageImportBatchOutcome> Function(
    String connectionId,
    List<StorageImportRequestItem> items,
    String sourceLabel,
  )? importStorageFiles;

  static const ChatMediaHooks simulated = ChatMediaHooks();

  static int _seq = 0;
  static String nextId(String prefix) => '$prefix-${DateTime.now().microsecondsSinceEpoch}-${_seq++}';

  Future<List<ComposerAttachment>> photos() async {
    final hook = pickPhotos;
    if (hook != null) return hook();
    if (isLive) return const <ComposerAttachment>[];
    return <ComposerAttachment>[
      ComposerAttachment(
        id: nextId('photo'),
        name: 'IMG_2041.HEIC',
        kind: ComposerAttachmentKind.photo,
        mimeType: 'image/heic',
        sizeLabel: '2.4 MB',
      ),
    ];
  }

  Future<List<ComposerAttachment>> files() async {
    final hook = pickFiles;
    if (hook != null) return hook();
    if (isLive) return const <ComposerAttachment>[];
    return <ComposerAttachment>[
      ComposerAttachment(
        id: nextId('file'),
        name: 'Q1-budget.xlsx',
        kind: ComposerAttachmentKind.file,
        mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        sizeLabel: '96 KB',
      ),
    ];
  }

  Future<ComposerAttachment?> capture() async {
    final hook = capturePhoto;
    if (hook != null) return hook();
    if (isLive) return null;
    return ComposerAttachment(
      id: nextId('camera'),
      name: 'Camera_0925.JPG',
      kind: ComposerAttachmentKind.camera,
      mimeType: 'image/jpeg',
      sizeLabel: '3.1 MB',
    );
  }

  Future<bool> isTranscriptionAvailable() async {
    final hook = checkTranscriptionAvailable;
    if (hook != null) return hook();
    return true;
  }

  Future<void> beginVoiceRecording() async {
    final hook = startVoiceRecording;
    if (hook != null) {
      await hook();
    }
  }

  Future<double> sampleVoiceAmplitude() async {
    final hook = readVoiceAmplitude;
    if (hook != null) {
      return hook();
    }
    return 0.35;
  }

  Future<RecordedVoiceAudio?> finishVoiceRecording(Duration fallbackDuration) async {
    final hook = stopVoiceRecording;
    if (hook != null) {
      return hook();
    }
    return RecordedVoiceAudio(
      bytes: Uint8List(64),
      mimeType: 'audio/wav',
      durationMs: fallbackDuration.inMilliseconds,
    );
  }

  Future<void> abortVoiceRecording() async {
    final hook = cancelVoiceRecording;
    if (hook != null) {
      await hook();
    }
  }

  Future<String> transcribeRecording(RecordedVoiceAudio audio, AppLocale locale) async {
    final audioHook = transcribeAudio;
    if (audioHook != null) return audioHook(audio, locale);
    final legacyHook = transcribe;
    if (legacyHook != null) return legacyHook(Duration(milliseconds: audio.durationMs));
    if (isLive) {
      throw StateError('Speech-to-text backend is not connected');
    }
    return locale == AppLocale.zh
        ? '帮我把 Northstar 的报价发给财务确认，顺便问一下能不能按年付打九折。'
        : 'Send the Northstar quote to Finance for sign-off and ask whether annual billing gets 10% off.';
  }

  Future<List<ComposerStorageConnection>> storageConnections() async {
    final hook = listStorageConnections;
    if (hook != null) return hook();
    return const <ComposerStorageConnection>[];
  }

  Future<List<StorageRootItem>> storageRoots(String connectionId) async {
    final hook = listStorageRoots;
    if (hook != null) return hook(connectionId);
    return const <StorageRootItem>[];
  }

  Future<StorageListPage> storageEntries(
    String connectionId, {
    String? rootId,
    String? parentId,
    String? cursor,
    String? query,
  }) async {
    final hook = listStorageEntries;
    if (hook != null) {
      return hook(
        connectionId,
        rootId: rootId,
        parentId: parentId,
        cursor: cursor,
        query: query,
      );
    }
    return StorageListPage(
      rootId: rootId ?? 'root',
      parentId: parentId ?? '/',
      entries: const <StorageEntryItem>[],
    );
  }

  Future<StorageImportBatchOutcome> importFromStorage(
    String connectionId,
    List<StorageImportRequestItem> items,
    String sourceLabel,
  ) async {
    final hook = importStorageFiles;
    if (hook != null) return hook(connectionId, items, sourceLabel);
    return const StorageImportBatchOutcome(succeeded: <ComposerAttachment>[]);
  }
}

/// Simulated streaming generator for preview mode. Emits a reply chunk by
/// chunk until [stop] is called or the text completes.
class SimulatedStream {
  SimulatedStream(
      {required this.fullText,
      required this.onChunk,
      required this.onDone,
      this.tick = const Duration(milliseconds: 40),
      this.chunkSize = 6});

  final String fullText;
  final ValueChanged<String> onChunk;
  final VoidCallback onDone;
  final Duration tick;
  final int chunkSize;
  Timer? _timer;
  int _pos = 0;

  bool get isActive => _timer?.isActive ?? false;

  void start() {
    _timer = Timer.periodic(tick, (_) {
      _pos = (_pos + chunkSize).clamp(0, fullText.length);
      onChunk(fullText.substring(0, _pos));
      if (_pos >= fullText.length) {
        _timer?.cancel();
        onDone();
      }
    });
  }

  void stop() => _timer?.cancel();
}

/// Card ids carried in `ChatMessage.data['card']` for interactive rich cards.
abstract final class RichCardType {
  static const String question = 'question';
  static const String userForm = 'user-form';
  static const String processSecrets = 'process-secrets';
  static const String draftReview = 'draft-review';
  static const String screenTakeover = 'screen-takeover';
  static const String mediaMap = 'media-map';
  static const String markdown = 'markdown';
  static const String images = 'images';
  static const String webhookSecretApproval = 'routine-webhook-secret';
}

/// Extra preview transcripts that exercise every rich card. The researcher
/// conversation stays exactly as the approved `05-chat` mockup.
abstract final class ChatShowcase {
  static List<ChatMessage> extraFor(String conversationId) {
    switch (conversationId) {
      case 'conv-engineer':
        return _engineer;
      case 'conv-sales':
        return _sales;
      case 'conv-home':
        return _home;
      case 'conv-finance':
        return _finance;
      default:
        return const <ChatMessage>[];
    }
  }

  static const String _e = 'conv-engineer';
  static const List<ChatMessage> _engineer = <ChatMessage>[
    ChatMessage(
        id: 'e1',
        conversationId: _e,
        role: ChatRole.system,
        kind: ChatBlockKind.timeDivider,
        text: LocalizedText('今天 09:02', 'Today 09:02')),
    ChatMessage(
      id: 'e2',
      conversationId: _e,
      role: ChatRole.user,
      kind: ChatBlockKind.text,
      text: LocalizedText('移动端登录 E2E 跑一下，失败的话给我看日志。', 'Run the mobile sign-in E2E and show me logs if it fails.'),
    ),
    ChatMessage(
      id: 'e3',
      conversationId: _e,
      role: ChatRole.tool,
      kind: ChatBlockKind.toolSummary,
      text: LocalizedText('已运行 7 个测试用例 · 1.2s', 'Ran 7 test cases · 1.2s'),
      data: <String, Object?>{
        'detail_zh': 'flutter test integration_test/stage1_test.dart\n7 通过 · 0 失败',
        'detail_en': 'flutter test integration_test/stage1_test.dart\n7 passed · 0 failed',
      },
    ),
    ChatMessage(
      id: 'e4',
      conversationId: _e,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      data: <String, Object?>{'card': RichCardType.markdown},
      text: LocalizedText(
        '## 构建结果\n\n**全部通过**，已推送到 `staging`。关键改动：\n\n- 登录页改为 *液态玻璃* 胶囊\n- 发件箱补发去重\n\n```bash\nflutter test integration_test/stage1_test.dart\n```\n\n| 用例 | 耗时 |\n| --- | --- |\n| login | 0.4s |\n| reconcile | 0.8s |\n\n> 上线前还需要你登录一次测试账号。',
        '## Build result\n\n**All green**, pushed to `staging`. Key changes:\n\n- Sign-in page uses *liquid glass* capsules\n- Outbox resend de-duplication\n\n```bash\nflutter test integration_test/stage1_test.dart\n```\n\n| Case | Time |\n| --- | --- |\n| login | 0.4s |\n| reconcile | 0.8s |\n\n> I still need you to sign in to the test account once before go-live.',
      ),
    ),
    ChatMessage(
      id: 'e5',
      conversationId: _e,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('需要在云电脑里登录 Apple 开发者账号', 'Sign in to the Apple Developer account on the cloud computer'),
      data: <String, Object?>{
        'card': RichCardType.screenTakeover,
        'site': 'developer.apple.com',
        'detail_zh': '页面要求两步验证，我已停在登录页，等你接管输入验证码。',
        'detail_en': 'The page needs 2FA. I stopped on the sign-in page — take over to enter the code.',
      },
    ),
    ChatMessage(
      id: 'e6',
      conversationId: _e,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('需要 TestFlight 上传凭据', 'TestFlight upload credentials needed'),
      data: <String, Object?>{
        'card': RichCardType.processSecrets,
        'fields': <Map<String, String>>[
          <String, String>{'key': 'APP_STORE_CONNECT_KEY_ID', 'zh': '密钥 ID', 'en': 'Key ID'},
          <String, String>{'key': 'APP_STORE_CONNECT_PRIVATE_KEY', 'zh': '私钥', 'en': 'Private key'},
        ],
      },
    ),
  ];

  static const String _s = 'conv-sales';
  static const List<ChatMessage> _sales = <ChatMessage>[
    ChatMessage(
        id: 's1',
        conversationId: _s,
        role: ChatRole.system,
        kind: ChatBlockKind.timeDivider,
        text: LocalizedText('周二 16:40', 'Tue 16:40')),
    ChatMessage(
      id: 's2',
      conversationId: _s,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('给 Acme 采购负责人的跟进邮件', 'Follow-up email to the Acme buyer'),
      data: <String, Object?>{
        'card': RichCardType.draftReview,
        'channel': 'email',
        'to': 'lin.wei@acme.com',
        'subject_zh': 'Northstar 方案报价与 SSO 说明',
        'subject_en': 'Northstar quote and SSO details',
        'body_zh': '林经理您好：\n\n附上 Northstar 年度方案报价（含 SAML/OIDC），总价 144 美元/年。如需按年付折扣，我们可以周四电话沟通。\n\n祝好',
        'body_en':
            'Hi Lin,\n\nAttached is the Northstar annual quote (SAML/OIDC included) at \$144/year. Happy to discuss annual-billing discounts on Thursday.\n\nBest',
      },
    ),
  ];

  static const String _h = 'conv-home';
  static const List<ChatMessage> _home = <ChatMessage>[
    ChatMessage(
        id: 'h1',
        conversationId: _h,
        role: ChatRole.system,
        kind: ChatBlockKind.timeDivider,
        text: LocalizedText('周一 18:20', 'Mon 18:20')),
    ChatMessage(
      id: 'h2',
      conversationId: _h,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('盒马鲜生（滨江店）', 'Hema Fresh (Binjiang)'),
      data: <String, Object?>{
        'card': RichCardType.mediaMap,
        'address_zh': '滨江区江南大道 588 号 · 距家 1.6 km',
        'address_en': '588 Jiangnan Ave, Binjiang · 1.6 km from home',
        'eta_zh': '步行 18 分钟',
        'eta_en': '18 min walk',
      },
    ),
    ChatMessage(
      id: 'h3',
      conversationId: _h,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('客厅摄像头抓拍', 'Living room camera snapshots'),
      data: <String, Object?>{'card': RichCardType.images, 'count': 3},
    ),
  ];

  static const String _f = 'conv-finance';
  static const List<ChatMessage> _finance = <ChatMessage>[
    ChatMessage(
        id: 'f1',
        conversationId: _f,
        role: ChatRole.system,
        kind: ChatBlockKind.timeDivider,
        text: LocalizedText('周一 10:05', 'Mon 10:05')),
    ChatMessage(
      id: 'f2',
      conversationId: _f,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('补充差旅报销信息', 'Travel reimbursement details'),
      data: <String, Object?>{
        'card': RichCardType.userForm,
        'fields': <Map<String, Object>>[
          <String, Object>{'key': 'purpose', 'type': 'text', 'zh': '出差事由', 'en': 'Purpose', 'required': true},
          <String, Object>{'key': 'amount', 'type': 'number', 'zh': '金额（元）', 'en': 'Amount (CNY)', 'required': true},
          <String, Object>{
            'key': 'category',
            'type': 'select',
            'zh': '类别',
            'en': 'Category',
            'options': <String>['交通|Transport', '住宿|Lodging', '餐饮|Meals'],
            'required': true,
          },
          <String, Object>{'key': 'invoice', 'type': 'toggle', 'zh': '已取得发票', 'en': 'Invoice received'},
        ],
      },
    ),
  ];
}
