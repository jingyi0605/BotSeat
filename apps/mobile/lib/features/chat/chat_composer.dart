import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../rich_media/media_widgets.dart';
import 'chat_attachments.dart';
import 'chat_state.dart';
import 'composer_storage_sheet.dart';

enum _VoicePhase { idle, starting, recording, transcribing }

/// Adaptive Liquid Glass composer capsule (`05-chat.html`, `tasks.md` 3.3):
/// automatically lifts above the virtual keyboard (`MediaQuery.viewInsets`),
/// contains the `+` attachment trigger inside the dialog capsule, connects the
/// `+` menu to real local pickers & backend cloud drives (`Spec 017`), wires
/// inline speech-to-text directly to `POST /api/v0/transcriptions` (inserting
/// directly into the text box and supporting direct send), and hides the mic
/// button whenever the text box has text.
class ChatComposer extends StatefulWidget {
  const ChatComposer({
    super.key,
    required this.channelId,
    required this.placeholder,
    required this.onSend,
    this.draftKey,
    this.legacyDraftKey,
    this.streaming = false,
    this.disabled = false,
    this.onStopGeneration,
    this.quote,
    this.onClearQuote,
    this.draftStore,
    this.mediaHooks = ChatMediaHooks.simulated,
    this.onManageStoragePlugins,
    this.aboveComposerPopup,
    this.aboveComposerLeading,
    this.aboveComposerCenter,
    this.aboveComposerTrailing,
  });

  final String channelId;
  final String placeholder;
  final ValueChanged<ComposerSubmission> onSend;

  /// Canonical Spec 023 draft key (`bot:<botId>`, `channel:<channelId>`, `task:<taskId>`).
  /// Falls back to [channelId] when omitted.
  final String? draftKey;

  /// Optional pre-Spec-023 draft key (e.g. raw primary DM channelId) checked on read/clear.
  final String? legacyDraftKey;
  final bool streaming;
  final bool disabled;
  final VoidCallback? onStopGeneration;
  final QuotedReply? quote;
  final VoidCallback? onClearQuote;
  final ChatDraftStore? draftStore;
  final ChatMediaHooks mediaHooks;
  final VoidCallback? onManageStoragePlugins;

  /// Optional upward-expanding list rendered directly above the above-composer bar.
  final Widget? aboveComposerPopup;

  /// Optional left-aligned controls sharing the row above the composer.
  final Widget? aboveComposerLeading;

  /// Optional horizontally centered floating glass control (e.g. the chat
  /// jump-to-bottom capsule) shown above the quote bar / attachments / input row.
  /// Shares the composer's backdrop group so it costs no extra blur slot.
  final Widget? aboveComposerCenter;

  /// Optional right-aligned floating glass control (e.g. the parallel tasks &
  /// temporary sessions activity capsule) shown above the composer's right edge.
  /// Shares the composer's backdrop group so it costs no extra blur slot.
  final Widget? aboveComposerTrailing;

  @override
  State<ChatComposer> createState() => _ChatComposerState();
}

class _ChatComposerState extends State<ChatComposer> {
  static const int _kMaxAttachments = 20;
  static const int _kMinVoiceMs = 400;
  static const int _kMaxVoiceMs = 5 * 60 * 1000;

  late final TextEditingController _textController;
  late final FocusNode _focusNode = FocusNode(onKeyEvent: _handleHardwareKeyEvent);
  final GlobalKey _attachBtnKey = GlobalKey();
  final List<ComposerAttachment> _attachments = <ComposerAttachment>[];
  bool _focused = false;
  bool _suppressDraftWrite = false;
  late String _lastDraftScope;
  String? _composerError;

  // Real connected cloud drives from `GET /api/v0/plugins/composer`.
  List<ComposerStorageConnection> _storageConnections = const <ComposerStorageConnection>[];
  bool _loadingStorage = false;

  // Inline speech-to-text state (`POST /api/v0/transcriptions`).
  _VoicePhase _voicePhase = _VoicePhase.idle;
  bool _voiceAutoSend = false;
  int _voiceSession = 0;
  int _voiceElapsedMs = 0;
  double _voiceAmplitude = 0;
  double _wavePhase = 0;
  DateTime? _voiceStartedAt;
  Timer? _voiceTimer;
  RecordedVoiceAudio? _pendingVoiceAudio;
  bool _pendingVoiceAutoSend = false;
  String? _voiceError;

  ChatDraftStore get _drafts => widget.draftStore ?? ChatDraftStore.instance;

  String get _effectiveDraftKey =>
      (widget.draftKey != null && widget.draftKey!.isNotEmpty) ? widget.draftKey! : widget.channelId;

  String? get _effectiveLegacyKey =>
      (widget.legacyDraftKey != null && widget.legacyDraftKey!.isNotEmpty && widget.legacyDraftKey != _effectiveDraftKey)
          ? widget.legacyDraftKey
          : null;

  ChatDraft _readMergedDraft(ChatDraftStore store, String key, String? legacyKey) {
    final primary = store.read(key);
    if (legacyKey == null || legacyKey == key) return primary;
    final legacy = store.read(legacyKey);
    if (legacy.isEmpty) return primary;
    if (primary.isEmpty) return legacy;
    if (primary.quote == null && legacy.quote != null) {
      return ChatDraft(
        text: primary.text.isNotEmpty ? primary.text : legacy.text,
        quote: legacy.quote,
        attachments: primary.attachments.isNotEmpty ? primary.attachments : legacy.attachments,
      );
    }
    return primary;
  }

  void _hydrateDraftKeys(ChatDraftStore store, String key, String? legacyKey) {
    unawaited(store.hydrate(key));
    if (legacyKey != null && legacyKey != key) {
      unawaited(store.hydrate(legacyKey));
    }
  }

  bool get _hasText => _textController.text.isNotEmpty;
  bool get _hasSendableContent => _textController.text.trim().isNotEmpty || _attachments.isNotEmpty;
  bool get _expanded => _focused || _hasSendableContent || widget.quote != null;
  bool get _voiceActive => _voicePhase != _VoicePhase.idle;

  @override
  void initState() {
    super.initState();
    _lastDraftScope = _drafts.activeScope;
    if (_effectiveLegacyKey != null) {
      _drafts.registerAlias(_effectiveLegacyKey!, _effectiveDraftKey);
    }
    final saved = _readMergedDraft(_drafts, _effectiveDraftKey, _effectiveLegacyKey);
    _attachments.addAll(saved.attachments);
    _textController = TextEditingController(text: saved.text);
    _textController.addListener(_handleTextChanged);
    _drafts.addListener(_handleDraftStoreChanged);
    _focusNode.addListener(_handleFocusChanged);
    _hydrateDraftKeys(_drafts, _effectiveDraftKey, _effectiveLegacyKey);
    unawaited(_refreshStorageConnections());
  }

  @override
  void didUpdateWidget(ChatComposer oldWidget) {
    super.didUpdateWidget(oldWidget);
    final oldStore = oldWidget.draftStore ?? ChatDraftStore.instance;
    final newStore = _drafts;
    final storeChanged = !identical(oldStore, newStore);
    final oldKey = (oldWidget.draftKey != null && oldWidget.draftKey!.isNotEmpty)
        ? oldWidget.draftKey!
        : oldWidget.channelId;
    if (storeChanged) {
      oldStore.removeListener(_handleDraftStoreChanged);
      newStore.addListener(_handleDraftStoreChanged);
    }
    if (oldKey != _effectiveDraftKey || oldWidget.channelId != widget.channelId || storeChanged) {
      unawaited(oldStore.flushChannel(oldKey));
      _lastDraftScope = newStore.activeScope;
      if (_effectiveLegacyKey != null) {
        newStore.registerAlias(_effectiveLegacyKey!, _effectiveDraftKey);
      }
      final saved = _readMergedDraft(newStore, _effectiveDraftKey, _effectiveLegacyKey);
      _setControllerTextSilently(saved.text);
      _attachments
        ..clear()
        ..addAll(saved.attachments);
      _composerError = null;
      _hydrateDraftKeys(newStore, _effectiveDraftKey, _effectiveLegacyKey);
    } else if (oldWidget.quote != widget.quote) {
      newStore.save(
        _effectiveDraftKey,
        ChatDraft(
          text: _textController.text,
          quote: widget.quote,
          attachments: List<ComposerAttachment>.unmodifiable(_attachments),
        ),
        immediate: true,
      );
    }
    if (oldWidget.mediaHooks != widget.mediaHooks) {
      unawaited(_refreshStorageConnections());
    }
    if (widget.disabled && _voiceActive) {
      unawaited(_cancelVoice());
    }
  }

  @override
  void dispose() {
    unawaited(_drafts.flushChannel(_effectiveDraftKey));
    _voiceSession++;
    _voiceTimer?.cancel();
    if (_voicePhase == _VoicePhase.recording || _voicePhase == _VoicePhase.starting) {
      unawaited(widget.mediaHooks.abortVoiceRecording());
    }
    _drafts.removeListener(_handleDraftStoreChanged);
    _textController.removeListener(_handleTextChanged);
    _textController.dispose();
    _focusNode.removeListener(_handleFocusChanged);
    _focusNode.dispose();
    super.dispose();
  }

  void _setControllerTextSilently(String nextText) {
    if (_textController.text == nextText) return;
    _suppressDraftWrite = true;
    try {
      _textController.value = TextEditingValue(
        text: nextText,
        selection: TextSelection.collapsed(offset: nextText.length),
      );
    } finally {
      _suppressDraftWrite = false;
    }
  }

  void _handleDraftStoreChanged() {
    if (!mounted) return;
    final saved = _readMergedDraft(_drafts, _effectiveDraftKey, _effectiveLegacyKey);
    if (_drafts.activeScope != _lastDraftScope) {
      _lastDraftScope = _drafts.activeScope;
      _setControllerTextSilently(saved.text);
      _attachments
        ..clear()
        ..addAll(saved.attachments);
      setState(() {});
      return;
    }
    var changed = false;
    if (_textController.text.isEmpty && saved.text.isNotEmpty) {
      _setControllerTextSilently(saved.text);
      changed = true;
    }
    if (_attachments.isEmpty && saved.attachments.isNotEmpty) {
      _attachments.addAll(saved.attachments);
      changed = true;
    }
    if (changed) {
      setState(() {});
    }
  }

  void _handleFocusChanged() {
    if (mounted && _focused != _focusNode.hasFocus) {
      setState(() => _focused = _focusNode.hasFocus);
    }
  }

  KeyEventResult _handleHardwareKeyEvent(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final key = event.logicalKey;
    if (key != LogicalKeyboardKey.enter && key != LogicalKeyboardKey.numpadEnter) {
      return KeyEventResult.ignored;
    }
    if (!mounted || !ResponsiveScope.of(context).isTablet) {
      return KeyEventResult.ignored;
    }
    // Never intercept Enter while an IME (Chinese Pinyin, Japanese, etc.) is composing text.
    final value = _textController.value;
    if (value.composing.isValid && !value.composing.isCollapsed) {
      return KeyEventResult.ignored;
    }
    final hw = HardwareKeyboard.instance;
    if (hw.isShiftPressed || hw.isAltPressed) {
      final sel = value.selection;
      final start = sel.isValid ? sel.start : value.text.length;
      final end = sel.isValid ? sel.end : value.text.length;
      final nextText = value.text.replaceRange(start, end, '\n');
      _textController.value = TextEditingValue(
        text: nextText,
        selection: TextSelection.collapsed(offset: start + 1),
      );
      return KeyEventResult.handled;
    }
    if (hw.isMetaPressed || hw.isControlPressed) {
      return KeyEventResult.ignored;
    }
    if (!widget.disabled && !widget.streaming && (_hasText || _attachments.isNotEmpty)) {
      _submit();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  void _handleTextChanged() {
    if (_suppressDraftWrite) return;
    _drafts.save(
      _effectiveDraftKey,
      ChatDraft(
        text: _textController.text,
        quote: widget.quote,
        attachments: List<ComposerAttachment>.unmodifiable(_attachments),
      ),
    );
    setState(() {});
  }

  Future<void> _refreshStorageConnections() async {
    if (_loadingStorage) return;
    _loadingStorage = true;
    try {
      final list = await widget.mediaHooks.storageConnections();
      if (mounted) {
        setState(() => _storageConnections = list);
      }
    } catch (_) {
      // Keep last known connections on transient failure.
    } finally {
      _loadingStorage = false;
    }
  }

  void _addAttachments(List<ComposerAttachment> incoming) {
    if (incoming.isEmpty) return;
    final s = S.of(context);
    final remaining = _kMaxAttachments - _attachments.length;
    if (remaining <= 0) {
      setState(() {
        _composerError = s.tr(
          '单条消息最多添加 $_kMaxAttachments 个附件',
          'Maximum $_kMaxAttachments attachments per message',
        );
      });
      return;
    }
    final accepted = incoming.take(remaining).toList();
    setState(() {
      _composerError = incoming.length > remaining
          ? s.tr('已达附件数量上限（最多 $_kMaxAttachments 个）', 'Attachment limit reached (max $_kMaxAttachments)')
          : null;
      _attachments.addAll(accepted);
    });
    _drafts.saveAttachments(_effectiveDraftKey, _attachments);
  }

  void _submit() {
    if (widget.disabled) return;
    final text = _textController.text.trim();
    if (text.isEmpty && _attachments.isEmpty) return;
    playHaptic(HapticEffect.mediumImpact);
    widget.onSend(
      ComposerSubmission(
        text: text,
        quote: widget.quote,
        attachments: List<ComposerAttachment>.of(_attachments),
      ),
    );
    _setControllerTextSilently('');
    _attachments.clear();
    _composerError = null;
    _voiceError = null;
    _pendingVoiceAudio = null;
    _drafts.clear(_effectiveDraftKey);
    final legacyKey = _effectiveLegacyKey;
    if (legacyKey != null) {
      _drafts.clear(legacyKey);
    }
    widget.onClearQuote?.call();
    setState(() {});
  }

  void _insertTranscriptIntoTextBox(String transcript) {
    final clean = transcript.trim();
    if (clean.isEmpty) return;
    final current = _textController.text;
    final sel = _textController.selection;
    final int start = sel.isValid && sel.start >= 0 && sel.start <= current.length ? sel.start : current.length;
    final int end = sel.isValid && sel.end >= start && sel.end <= current.length ? sel.end : start;
    final before = current.substring(0, start);
    final after = current.substring(end);
    final needsLeadSpace = before.isNotEmpty && !RegExp(r'\s$').hasMatch(before);
    final needsTrailSpace = after.isNotEmpty && !RegExp(r'^\s').hasMatch(after);
    final inserted = '${needsLeadSpace ? ' ' : ''}$clean${needsTrailSpace ? ' ' : ''}';
    final nextText = '$before$inserted$after';
    final nextCaret = before.length + inserted.length;
    _textController.value = TextEditingValue(
      text: nextText,
      selection: TextSelection.collapsed(offset: nextCaret),
    );
  }

  // ---------------------------------------------------------------------------
  // `+` Direct Floating Menu (no bottom drawer) + Independent Cloud Drive Modal
  // ---------------------------------------------------------------------------

  Future<void> _openAttachmentMenu() async {
    if (widget.disabled) return;
    _focusNode.unfocus();
    final s = S.of(context);
    final theme = BotSeatTheme.maybeOf(context);
    final quality = GlassQualityScope.dataOf(context);
    final registry = GlassBudgetScope.maybeOf(context);

    Rect? anchorRect;
    final btnCtx = _attachBtnKey.currentContext;
    if (btnCtx != null) {
      final box = btnCtx.findRenderObject();
      if (box is RenderBox && box.hasSize) {
        final offset = box.localToGlobal(Offset.zero);
        anchorRect = offset & box.size;
      }
    }

    var connections = _storageConnections;
    var loadingConnections = true;

    final action = await Navigator.of(context).push<Object?>(
      _ComposerAttachMenuRoute(
        anchorRect: anchorRect,
        capturedTheme: theme,
        capturedQuality: quality,
        budgetRegistry: registry,
        builder: (menuCtx) => StatefulBuilder(
          builder: (ctx, setMenuState) {
            if (loadingConnections) {
              loadingConnections = false;
              unawaited(widget.mediaHooks.storageConnections().then((fresh) {
                if (mounted) setState(() => _storageConnections = fresh);
                if (ctx.mounted) setMenuState(() => connections = fresh);
              }).catchError((_) {}));
            }
            final t = BotSeatTheme.of(ctx);
            final p = t.palette;
            return ConstrainedBox(
              constraints: const BoxConstraints(minWidth: 224, maxWidth: 280),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 6),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    _AttachMenuRow(
                      key: const ValueKey<String>('attach-photo'),
                      icon: BotSeatIcons.image,
                      title: s.tr('相册照片', 'Photo Library'),
                      onTap: () => Navigator.of(menuCtx).pop('photo'),
                    ),
                    _AttachMenuRow(
                      key: const ValueKey<String>('attach-camera'),
                      icon: BotSeatIcons.camera,
                      title: s.tr('相机拍照', 'Camera'),
                      onTap: () => Navigator.of(menuCtx).pop('camera'),
                    ),
                    _AttachMenuRow(
                      key: const ValueKey<String>('attach-file'),
                      icon: BotSeatIcons.folder,
                      title: s.tr('本地文件', 'Local Files'),
                      onTap: () => Navigator.of(menuCtx).pop('file'),
                    ),
                    if (connections.isNotEmpty) ...<Widget>[
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
                        child: SizedBox(height: 0.5, child: ColoredBox(color: p.hairline)),
                      ),
                      Padding(
                        padding: const EdgeInsets.fromLTRB(14, 2, 14, 4),
                        child: Text(
                          s.tr('已连接网盘', 'Connected Cloud Drive'),
                          style: t.typography.caption.copyWith(fontSize: 11, fontWeight: FontWeight.w600),
                        ),
                      ),
                      for (final conn in connections)
                        _AttachMenuRow(
                          key: ValueKey<String>('attach-storage-${conn.connectionId}'),
                          icon: BotSeatIcons.cloud,
                          title: conn.displayTitle(s.locale),
                          showChevron: true,
                          onTap: () => Navigator.of(menuCtx).pop(conn),
                        ),
                    ],
                    if (widget.onManageStoragePlugins != null) ...<Widget>[
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
                        child: SizedBox(height: 0.5, child: ColoredBox(color: p.hairline)),
                      ),
                      _AttachMenuRow(
                        key: const ValueKey<String>('attach-manage-storage'),
                        icon: BotSeatIcons.puzzle,
                        title: s.tr('管理网盘插件', 'Manage Cloud Storage'),
                        showChevron: true,
                        onTap: () => Navigator.of(menuCtx).pop('manage-storage'),
                      ),
                    ],
                  ],
                ),
              ),
            );
          },
        ),
      ),
    );

    if (!mounted || action == null) return;
    if (action == 'photo') {
      await _runPicker(() async {
        final picked = await widget.mediaHooks.photos();
        if (mounted) _addAttachments(picked);
      });
    } else if (action == 'camera') {
      await _runPicker(() async {
        final photo = await widget.mediaHooks.capture();
        if (mounted && photo != null) _addAttachments(<ComposerAttachment>[photo]);
      });
    } else if (action == 'file') {
      await _runPicker(() async {
        final files = await widget.mediaHooks.files();
        if (mounted) _addAttachments(files);
      });
    } else if (action == 'manage-storage') {
      widget.onManageStoragePlugins?.call();
    } else if (action is ComposerStorageConnection) {
      final imported = await showComposerStorageModal(
        context: context,
        connection: action,
        hooks: widget.mediaHooks,
        existingAttachmentCount: _attachments.length,
        onManagePlugins: widget.onManageStoragePlugins,
      );
      if (mounted && imported != null && imported.isNotEmpty) {
        _addAttachments(imported);
      }
    }
  }

  Future<void> _runPicker(Future<void> Function() action) async {
    final s = S.of(context);
    try {
      await action();
    } on PlatformException catch (err) {
      if (!mounted) return;
      final msg = switch (err.code) {
        'file_too_large' => s.tr('所选文件超过大小限制（单文件最大 25 MB）', 'Selected file exceeds the 25 MB limit'),
        'permission_denied' => s.tr('未获得访问权限，请在系统设置中开启', 'Permission denied. Please enable access in system settings.'),
        _ => err.message ?? s.tr('无法读取所选文件', 'Unable to read selected file'),
      };
      setState(() => _composerError = msg);
    } catch (err) {
      if (!mounted) return;
      setState(() => _composerError = err.toString());
    }
  }

  // ---------------------------------------------------------------------------
  // Inline Real Speech-to-Text (`POST /api/v0/transcriptions`)
  // ---------------------------------------------------------------------------

  Future<void> _startVoiceRecording() async {
    if (widget.disabled || _voiceActive) return;
    final s = S.of(context);
    final session = ++_voiceSession;
    _focusNode.unfocus();
    setState(() {
      _voicePhase = _VoicePhase.starting;
      _voiceAutoSend = false;
      _voiceError = null;
      _pendingVoiceAudio = null;
      _voiceElapsedMs = 0;
      _voiceAmplitude = 0;
      _wavePhase = 0;
    });

    try {
      if (widget.mediaHooks.isLive) {
        final ready = await widget.mediaHooks.isTranscriptionAvailable();
        if (!mounted || session != _voiceSession) return;
        if (!ready) {
          setState(() {
            _voicePhase = _VoicePhase.idle;
            _voiceError = s.tr(
              '服务端尚未启用语音转文字，请先在语音设置中配置',
              'Speech-to-text is not enabled on the server. Configure it in Voice settings.',
            );
          });
          return;
        }
      }

      await widget.mediaHooks.beginVoiceRecording();
      if (!mounted || session != _voiceSession) {
        unawaited(widget.mediaHooks.abortVoiceRecording());
        return;
      }

      playHaptic(HapticEffect.voicePulse);
      final startedAt = DateTime.now();
      _voiceStartedAt = startedAt;
      setState(() => _voicePhase = _VoicePhase.recording);

      _voiceTimer?.cancel();
      _voiceTimer = Timer.periodic(const Duration(milliseconds: 100), (_) {
        if (!mounted || session != _voiceSession || _voicePhase != _VoicePhase.recording) return;
        final elapsed = DateTime.now().difference(startedAt).inMilliseconds;
        unawaited(widget.mediaHooks.sampleVoiceAmplitude().then((level) {
          if (!mounted || session != _voiceSession || _voicePhase != _VoicePhase.recording) return;
          setState(() {
            _voiceElapsedMs = elapsed.clamp(0, _kMaxVoiceMs);
            _voiceAmplitude = level;
            _wavePhase += 0.12 + level * 0.28;
          });
        }).catchError((_) {}));
        if (elapsed >= _kMaxVoiceMs) {
          unawaited(_stopAndTranscribe(autoSend: false));
        }
      });
    } on PlatformException catch (err) {
      if (!mounted || session != _voiceSession) return;
      final msg = switch (err.code) {
        'permission_denied' => s.tr('未获得麦克风权限，请在系统设置中允许访问麦克风', 'Microphone permission denied'),
        _ => err.message ?? s.tr('无法启动录音', 'Failed to start microphone recording'),
      };
      setState(() {
        _voicePhase = _VoicePhase.idle;
        _voiceError = msg;
      });
    } catch (err) {
      if (!mounted || session != _voiceSession) return;
      setState(() {
        _voicePhase = _VoicePhase.idle;
        _voiceError = _cleanErrorMessage(err);
      });
    }
  }

  Future<void> _stopAndTranscribe({required bool autoSend}) async {
    if (_voicePhase != _VoicePhase.recording) return;
    final s = S.of(context);
    final session = _voiceSession;
    _voiceTimer?.cancel();
    _voiceTimer = null;
    final elapsedMs =
        _voiceStartedAt == null ? _voiceElapsedMs : DateTime.now().difference(_voiceStartedAt!).inMilliseconds;
    setState(() {
      _voicePhase = _VoicePhase.transcribing;
      _voiceAutoSend = autoSend;
      _voiceError = null;
    });

    try {
      final audio = await widget.mediaHooks.finishVoiceRecording(Duration(milliseconds: elapsedMs));
      if (!mounted || session != _voiceSession) return;
      if (audio == null || audio.bytes.length < 44) {
        setState(() {
          _voicePhase = _VoicePhase.idle;
          _voiceError = s.tr('录音内容为空，请重试', 'Recording was empty, please try again');
        });
        return;
      }
      if (widget.mediaHooks.isLive && audio.durationMs > 0 && audio.durationMs < _kMinVoiceMs) {
        setState(() {
          _voicePhase = _VoicePhase.idle;
          _voiceError = s.tr('录音时间太短，请按住说久一点', 'Recording is too short');
        });
        return;
      }
      await _transcribeRecordedAudio(audio, autoSend: autoSend, session: session);
    } catch (err) {
      if (!mounted || session != _voiceSession) return;
      setState(() {
        _voicePhase = _VoicePhase.idle;
        _voiceError = _cleanErrorMessage(err);
      });
    }
  }

  Future<void> _transcribeRecordedAudio(
    RecordedVoiceAudio audio, {
    required bool autoSend,
    required int session,
  }) async {
    final s = S.of(context);
    _pendingVoiceAudio = audio;
    _pendingVoiceAutoSend = autoSend;
    setState(() {
      _voicePhase = _VoicePhase.transcribing;
      _voiceAutoSend = autoSend;
      _voiceError = null;
    });
    try {
      final transcript = (await widget.mediaHooks.transcribeRecording(audio, s.locale)).trim();
      if (!mounted || session != _voiceSession) return;
      if (transcript.isEmpty) {
        setState(() {
          _voicePhase = _VoicePhase.idle;
          _voiceError = s.tr('未检测到有效语音内容', 'No speech detected in recording');
        });
        return;
      }
      _pendingVoiceAudio = null;
      _insertTranscriptIntoTextBox(transcript);
      setState(() {
        _voicePhase = _VoicePhase.idle;
        _voiceError = null;
      });
      if (autoSend) {
        _submit();
      } else {
        _focusNode.requestFocus();
      }
    } catch (err) {
      if (!mounted || session != _voiceSession) return;
      setState(() {
        _voicePhase = _VoicePhase.idle;
        _voiceError = _cleanErrorMessage(err);
      });
    }
  }

  Future<void> _retryPendingTranscription() async {
    final audio = _pendingVoiceAudio;
    if (audio == null || _voiceActive) return;
    final session = ++_voiceSession;
    await _transcribeRecordedAudio(audio, autoSend: _pendingVoiceAutoSend, session: session);
  }

  Future<void> _cancelVoice() async {
    _voiceSession++;
    _voiceTimer?.cancel();
    _voiceTimer = null;
    final wasRecording = _voicePhase == _VoicePhase.recording || _voicePhase == _VoicePhase.starting;
    setState(() {
      _voicePhase = _VoicePhase.idle;
      _voiceAutoSend = false;
      _voiceElapsedMs = 0;
      _voiceAmplitude = 0;
      _pendingVoiceAudio = null;
      _voiceError = null;
    });
    if (wasRecording) {
      await widget.mediaHooks.abortVoiceRecording();
    }
  }

  String _cleanErrorMessage(Object err) {
    final raw = err.toString();
    const prefix = 'Bad state: ';
    return raw.startsWith(prefix) ? raw.substring(prefix.length) : raw;
  }

  // ---------------------------------------------------------------------------
  // Build
  // ---------------------------------------------------------------------------

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final safe = MediaQuery.paddingOf(context);
    final keyboardInset = MediaQuery.viewInsetsOf(context).bottom;
    final bottomInset = math.max(keyboardInset, safe.bottom);

    return Padding(
      key: const ValueKey<String>('chat-composer-insets'),
      padding: EdgeInsets.fromLTRB(14, 6, 14, bottomInset + 10),
      child: GlassSharedBackdrop(
        debugLabel: 'chat-composer-bar',
        enabled: GlassQualityScope.of(context) != GlassQuality.solidAccessible,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            if (widget.aboveComposerPopup != null)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Align(
                  alignment: AlignmentDirectional.centerEnd,
                  child: widget.aboveComposerPopup,
                ),
              ),
            if (widget.aboveComposerLeading != null && widget.aboveComposerCenter != null) ...<Widget>[
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: Align(
                  alignment: Alignment.center,
                  child: widget.aboveComposerCenter!,
                ),
              ),
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.center,
                  children: <Widget>[
                    Expanded(child: widget.aboveComposerLeading!),
                    if (widget.aboveComposerTrailing != null) ...<Widget>[
                      const SizedBox(width: 8),
                      Padding(
                        padding: const EdgeInsetsDirectional.only(end: 2),
                        child: widget.aboveComposerTrailing!,
                      ),
                    ],
                  ],
                ),
              ),
            ] else if (widget.aboveComposerLeading != null ||
                widget.aboveComposerCenter != null ||
                widget.aboveComposerTrailing != null)
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: SizedBox(
                  width: double.infinity,
                  child: Stack(
                    alignment: Alignment.center,
                    children: <Widget>[
                      if (widget.aboveComposerLeading != null)
                        Align(
                          alignment: AlignmentDirectional.centerStart,
                          child: widget.aboveComposerLeading!,
                        ),
                      if (widget.aboveComposerCenter != null)
                        Align(
                          alignment: Alignment.center,
                          child: widget.aboveComposerCenter!,
                        ),
                      if (widget.aboveComposerTrailing != null)
                        Align(
                          alignment: AlignmentDirectional.centerEnd,
                          child: Padding(
                            padding: const EdgeInsetsDirectional.only(end: 2),
                            child: widget.aboveComposerTrailing!,
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            if (_voiceError != null || _composerError != null) _buildErrorBanner(context, s, theme),
            if (widget.quote != null)
              Container(
                key: const ValueKey<String>('composer-quote-bar'),
                margin: const EdgeInsets.only(bottom: 6),
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
                decoration: BoxDecoration(
                  color: p.surface,
                  borderRadius: BorderRadius.circular(12),
                  border: Border.all(color: p.hairline, width: 0.5),
                ),
                child: Row(
                  children: <Widget>[
                    Expanded(
                      child: Text(
                        '${widget.quote!.author}: ${widget.quote!.excerpt}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.caption,
                      ),
                    ),
                    GestureDetector(
                      onTap: widget.onClearQuote,
                      child: Icon(BotSeatIcons.close, size: 15, color: p.muted),
                    ),
                  ],
                ),
              ),
            if (_attachments.isNotEmpty)
              Container(
                height: 32,
                margin: const EdgeInsets.only(bottom: 6),
                child: ListView.separated(
                  scrollDirection: Axis.horizontal,
                  itemCount: _attachments.length,
                  separatorBuilder: (_, __) => const SizedBox(width: 6),
                  itemBuilder: (context, i) {
                    final att = _attachments[i];
                    final sizeStr = att.sizeLabel ?? (att.byteSize > 0 ? formatAttachmentSize(att.byteSize) : '');
                    return Container(
                      padding: const EdgeInsets.symmetric(horizontal: 10),
                      decoration: BoxDecoration(
                        color: p.surface,
                        borderRadius: BorderRadius.circular(16),
                        border: Border.all(color: p.hairline, width: 0.5),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Icon(
                            att.kind == ComposerAttachmentKind.cloud
                                ? BotSeatIcons.cloud
                                : (att.isImage ? BotSeatIcons.image : BotSeatIcons.doc),
                            size: 13,
                            color: p.muted,
                          ),
                          const SizedBox(width: 4),
                          ConstrainedBox(
                            constraints: const BoxConstraints(maxWidth: 150),
                            child: Text(
                              att.name,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: theme.typography.caption.copyWith(color: p.text),
                            ),
                          ),
                          if (sizeStr.isNotEmpty) ...<Widget>[
                            const SizedBox(width: 4),
                            Text(
                              sizeStr,
                              style: theme.typography.caption.copyWith(color: p.muted, fontSize: 10.5),
                            ),
                          ],
                          const SizedBox(width: 4),
                          GestureDetector(
                            onTap: () {
                              setState(() => _attachments.removeAt(i));
                              _drafts.saveAttachments(_effectiveDraftKey, _attachments);
                            },
                            child: Icon(BotSeatIcons.close, size: 13, color: p.muted),
                          ),
                        ],
                      ),
                    );
                  },
                ),
              ),
            LiquidGlassSurface(
              key: const ValueKey<String>('chat-composer-surface'),
              tier: GlassTier.floating,
              borderRadius: BorderRadius.circular(_expanded ? 22 : 24),
              debugLabel: 'chat-composer',
              padding: const EdgeInsets.fromLTRB(5, 5, 5, 5),
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 38),
                child: _voiceActive ? _buildInlineVoiceBar(context, s, theme) : _buildInputRow(context, s, theme),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildErrorBanner(BuildContext context, S s, BotSeatThemeData theme) {
    final p = theme.palette;
    final message = _voiceError ?? _composerError ?? '';
    final canRetryVoice = _voiceError != null && _pendingVoiceAudio != null;
    return Container(
      key: const ValueKey<String>('composer-error-banner'),
      margin: const EdgeInsets.only(bottom: 6),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: p.danger.withValues(alpha: 0.45), width: 0.5),
      ),
      child: Row(
        children: <Widget>[
          Expanded(
            child: Text(
              message,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(color: p.danger),
            ),
          ),
          if (canRetryVoice) ...<Widget>[
            const SizedBox(width: 8),
            GestureDetector(
              key: const ValueKey<String>('composer-voice-retry-btn'),
              onTap: _retryPendingTranscription,
              child: Text(
                s.tr('重试', 'Retry'),
                style: theme.typography.caption.copyWith(color: p.link, fontWeight: FontWeight.w600),
              ),
            ),
          ],
          const SizedBox(width: 8),
          GestureDetector(
            key: const ValueKey<String>('composer-error-dismiss'),
            onTap: () => setState(() {
              _voiceError = null;
              _composerError = null;
              _pendingVoiceAudio = null;
            }),
            child: Icon(BotSeatIcons.close, size: 15, color: p.muted),
          ),
        ],
      ),
    );
  }

  Widget _buildInputRow(BuildContext context, S s, BotSeatThemeData theme) {
    final p = theme.palette;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.end,
      children: <Widget>[
        KeyedSubtree(
          key: _attachBtnKey,
          child: GlassIconCapsuleButton(
            key: const ValueKey<String>('composer-attach-btn'),
            icon: BotSeatIcons.plus,
            embedded: true,
            size: 36,
            iconSize: 21,
            semanticLabel: s.tr('添加附件', 'Attach'),
            onPressed: widget.disabled ? null : _openAttachmentMenu,
          ),
        ),
        const SizedBox(width: 4),
        Expanded(
          // The whole input capsule (including the padding around the one-line text) focuses the
          // input and brings the keyboard back; taps on the text itself are handled by the input.
          child: GestureDetector(
            key: const ValueKey<String>('composer-input-area'),
            behavior: HitTestBehavior.opaque,
            onTap: widget.disabled ? null : () => BotSeatTextInput.requestKeyboard(_focusNode),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 11),
              child: Stack(
                alignment: Alignment.centerLeft,
                children: <Widget>[
                  ValueListenableBuilder<TextEditingValue>(
                    valueListenable: _textController,
                    builder: (context, value, _) => value.text.isEmpty
                        ? IgnorePointer(
                            child: Text(
                              widget.placeholder,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: theme.typography.body.copyWith(fontSize: 14.5, color: p.muted),
                            ),
                          )
                        : const SizedBox.shrink(),
                  ),
                  BotSeatTextInput(
                    key: const ValueKey<String>('composer-text-input'),
                    controller: _textController,
                    focusNode: _focusNode,
                    readOnly: widget.disabled,
                    maxLines: _expanded ? 5 : 1,
                    minLines: 1,
                    textInputAction: TextInputAction.send,
                    onSubmitted: (_) => _submit(),
                  ),
                ],
              ),
            ),
          ),
        ),
        const SizedBox(width: 4),
        if (widget.streaming)
          GestureDetector(
            key: const ValueKey<String>('composer-stop-btn'),
            onTap: widget.onStopGeneration,
            child: Container(
              width: 34,
              height: 34,
              margin: const EdgeInsets.symmetric(horizontal: 2, vertical: 5),
              decoration: BoxDecoration(color: p.danger, shape: BoxShape.circle),
              child: const Icon(BotSeatIcons.stop, size: 16, color: Color(0xFFFFFFFF)),
            ),
          )
        else ...<Widget>[
          if (!_hasText && !widget.disabled)
            GlassIconCapsuleButton(
              key: const ValueKey<String>('composer-mic-btn'),
              icon: BotSeatIcons.mic,
              embedded: true,
              size: 36,
              iconSize: 20,
              semanticLabel: s.tr('语音转文字', 'Speech to text'),
              onPressed: _startVoiceRecording,
            ),
          if (_hasSendableContent && !widget.disabled)
            GestureDetector(
              key: const ValueKey<String>('composer-send-btn'),
              onTap: _submit,
              child: Container(
                width: 34,
                height: 34,
                margin: const EdgeInsets.symmetric(horizontal: 2, vertical: 5),
                decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                child: Icon(BotSeatIcons.arrowUp, size: 18, color: p.onPrimary),
              ),
            ),
        ],
      ],
    );
  }

  Widget _buildInlineVoiceBar(BuildContext context, S s, BotSeatThemeData theme) {
    final p = theme.palette;
    final isTranscribing = _voicePhase == _VoicePhase.transcribing;
    final isStarting = _voicePhase == _VoicePhase.starting;

    return Padding(
      key: const ValueKey<String>('composer-voice-bar'),
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      child: Row(
        children: <Widget>[
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            decoration: BoxDecoration(
              color: p.surface.withValues(alpha: 0.72),
              borderRadius: BorderRadius.circular(14),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Container(
                  width: 7,
                  height: 7,
                  decoration: BoxDecoration(
                    color: isTranscribing ? p.link : p.danger,
                    shape: BoxShape.circle,
                  ),
                ),
                const SizedBox(width: 6),
                Text(
                  formatDuration(Duration(milliseconds: _voiceElapsedMs)),
                  style: theme.typography.caption.copyWith(
                    color: p.text,
                    fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: isTranscribing
                ? Text(
                    _voiceAutoSend ? s.tr('正在转写并发送…', 'Transcribing & sending…') : s.tr('正在转写语音…', 'Transcribing…'),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.secondary,
                  )
                : isStarting
                    ? Text(
                        s.tr('正在启动麦克风…', 'Starting microphone…'),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.secondary,
                      )
                    : SizedBox(
                        height: 28,
                        child: CustomPaint(
                          painter: WaveformPainter(
                            color: p.primary,
                            dimColor: p.hairline,
                            phase: _wavePhase + _voiceAmplitude,
                          ),
                          child: const SizedBox.expand(),
                        ),
                      ),
          ),
          const SizedBox(width: 6),
          GlassIconCapsuleButton(
            key: const ValueKey<String>('composer-voice-cancel-btn'),
            icon: isTranscribing ? BotSeatIcons.close : BotSeatIcons.trash,
            embedded: true,
            size: 34,
            iconSize: 17,
            color: p.muted,
            semanticLabel: s.tr('取消录音', 'Cancel recording'),
            onPressed: _cancelVoice,
          ),
          if (!isTranscribing && !isStarting) ...<Widget>[
            const SizedBox(width: 2),
            GlassIconCapsuleButton(
              key: const ValueKey<String>('composer-voice-to-text-btn'),
              icon: BotSeatIcons.check,
              embedded: true,
              size: 34,
              iconSize: 19,
              color: p.text,
              semanticLabel: s.tr('转写到输入框', 'Transcribe to text box'),
              onPressed: () => _stopAndTranscribe(autoSend: false),
            ),
            const SizedBox(width: 4),
            GestureDetector(
              key: const ValueKey<String>('composer-voice-send-btn'),
              onTap: () => _stopAndTranscribe(autoSend: true),
              child: Semantics(
                button: true,
                label: s.tr('转写并直接发送', 'Transcribe and send'),
                child: Container(
                  width: 34,
                  height: 34,
                  decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                  child: Icon(BotSeatIcons.arrowUp, size: 18, color: p.onPrimary),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _AttachMenuRow extends StatelessWidget {
  const _AttachMenuRow({
    super.key,
    required this.icon,
    required this.title,
    required this.onTap,
    this.showChevron = false,
  });

  final IconData icon;
  final String title;
  final VoidCallback onTap;
  final bool showChevron;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () {
        playHaptic(HapticEffect.lightTap);
        onTap();
      },
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Icon(icon, size: 18, color: p.text),
            const SizedBox(width: 11),
            Expanded(
              child: Text(
                title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: theme.typography.body.copyWith(fontSize: 14.5, color: p.text),
              ),
            ),
            if (showChevron) ...<Widget>[
              const SizedBox(width: 8),
              Icon(BotSeatIcons.chevronRight, size: 15, color: p.muted),
            ],
          ],
        ),
      ),
    );
  }
}

/// Floating Liquid Glass popover menu anchored directly above the `+` button
/// (replaces the bottom drawer sheet).
class _ComposerAttachMenuRoute extends PopupRoute<Object?> {
  _ComposerAttachMenuRoute({
    required this.builder,
    this.anchorRect,
    this.capturedTheme,
    this.capturedQuality,
    this.budgetRegistry,
  });

  final WidgetBuilder builder;
  final Rect? anchorRect;
  final BotSeatThemeData? capturedTheme;
  final GlassQualityData? capturedQuality;
  final GlassBudgetRegistry? budgetRegistry;

  @override
  Color? get barrierColor => const Color(0x00000000);

  @override
  bool get barrierDismissible => true;

  @override
  String? get barrierLabel => 'Dismiss';

  @override
  Duration get transitionDuration =>
      (capturedQuality?.reduceMotion ?? false) ? const Duration(milliseconds: 60) : const Duration(milliseconds: 160);

  @override
  Duration get reverseTransitionDuration =>
      (capturedQuality?.reduceMotion ?? false) ? const Duration(milliseconds: 60) : const Duration(milliseconds: 110);

  @override
  Widget buildPage(BuildContext context, Animation<double> animation, Animation<double> secondaryAnimation) {
    final size = MediaQuery.sizeOf(context);
    final safe = MediaQuery.paddingOf(context);
    final keyboardBottom = MediaQuery.viewInsetsOf(context).bottom;
    final left =
        anchorRect != null ? (anchorRect!.left - 6).clamp(14.0, math.max(14.0, size.width - 240.0)).toDouble() : 14.0;
    final bottomFromAnchor = anchorRect != null
        ? (size.height - anchorRect!.top + 10)
        : (math.max(keyboardBottom, safe.bottom) + BotSeatMetrics.bottomBarHeight + 18);
    final bottom = bottomFromAnchor
        .clamp(math.max(keyboardBottom, safe.bottom) + 16.0, math.max(16.0, size.height - safe.top - 120.0))
        .toDouble();
    final maxMenuHeight = math.max(160.0, size.height - bottom - safe.top - 16.0);

    Widget menu = Stack(
      children: <Widget>[
        Positioned(
          left: left,
          bottom: bottom,
          child: ConstrainedBox(
            constraints: BoxConstraints(maxHeight: maxMenuHeight, maxWidth: math.min(280, size.width - 28)),
            child: LiquidGlassSurface(
              key: const ValueKey<String>('composer-attach-menu'),
              tier: GlassTier.overlay,
              borderRadius: BorderRadius.circular(18),
              budgetRegistry: budgetRegistry,
              qualityOverride: capturedQuality?.quality,
              debugLabel: 'composer-attach-menu',
              child: SingleChildScrollView(
                child: Builder(builder: builder),
              ),
            ),
          ),
        ),
      ],
    );
    final theme = capturedTheme;
    if (theme != null) {
      menu = BotSeatTheme(data: theme, child: menu);
    }
    return menu;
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
        alignment: Alignment.bottomLeft,
        scale: Tween<double>(begin: 0.92, end: 1.0).animate(curved),
        child: child,
      ),
    );
  }
}
