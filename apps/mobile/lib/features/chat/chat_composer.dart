import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../rich_media/media_widgets.dart';
import 'chat_state.dart';

/// Adaptive Liquid Glass composer capsule (`05-chat.html`, `tasks.md` 3.3):
/// folds cleanly when unfocused and empty, expands with multi-line input,
/// draft persistence, quoted reply chip, attachment menu (Photo/File/Camera/
/// Cloud Drive Spec 017), Voice Memo recording/transcription, and Stop button.
class ChatComposer extends StatefulWidget {
  const ChatComposer({
    super.key,
    required this.channelId,
    required this.placeholder,
    required this.onSend,
    this.streaming = false,
    this.onStopGeneration,
    this.quote,
    this.onClearQuote,
    this.draftStore,
    this.mediaHooks = ChatMediaHooks.simulated,
    this.aboveComposerTrailing,
  });

  final String channelId;
  final String placeholder;
  final ValueChanged<ComposerSubmission> onSend;
  final bool streaming;
  final VoidCallback? onStopGeneration;
  final QuotedReply? quote;
  final VoidCallback? onClearQuote;
  final ChatDraftStore? draftStore;
  final ChatMediaHooks mediaHooks;

  /// Optional floating glass control (e.g. the chat jump-to-bottom capsule)
  /// shown right-aligned above the quote bar / attachments / input row. It
  /// shares the composer's backdrop group so it costs no extra blur slot.
  final Widget? aboveComposerTrailing;

  @override
  State<ChatComposer> createState() => _ChatComposerState();
}

class _ChatComposerState extends State<ChatComposer> {
  late final TextEditingController _textController;
  final FocusNode _focusNode = FocusNode();
  final List<ComposerAttachment> _attachments = <ComposerAttachment>[];
  bool _focused = false;

  ChatDraftStore get _drafts => widget.draftStore ?? ChatDraftStore.instance;

  bool get _hasContent => _textController.text.trim().isNotEmpty || _attachments.isNotEmpty;
  bool get _expanded => _focused || _hasContent || widget.quote != null;

  @override
  void initState() {
    super.initState();
    final saved = _drafts.read(widget.channelId);
    _textController = TextEditingController(text: saved.text);
    _textController.addListener(_handleTextChanged);
    _focusNode.addListener(() {
      if (mounted && _focused != _focusNode.hasFocus) {
        setState(() => _focused = _focusNode.hasFocus);
      }
    });
  }

  @override
  void dispose() {
    _textController.removeListener(_handleTextChanged);
    _textController.dispose();
    _focusNode.dispose();
    super.dispose();
  }

  void _handleTextChanged() {
    _drafts.save(widget.channelId, ChatDraft(text: _textController.text, quote: widget.quote));
    setState(() {});
  }

  void _submit() {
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
    _textController.clear();
    _attachments.clear();
    _drafts.clear(widget.channelId);
    widget.onClearQuote?.call();
  }

  Future<void> _openAttachmentMenu() async {
    final s = S.of(context);
    await showLiquidGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => Padding(
        padding: const EdgeInsets.fromLTRB(16, 4, 16, 24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Text(s.tr('添加附件', 'Attach'), style: BotSeatTheme.of(sheetCtx).typography.pageTitle),
            const SizedBox(height: 12),
            GroupedSection(
              children: <Widget>[
                GroupedRow(
                  key: const ValueKey<String>('attach-photo'),
                  title: s.tr('相册照片', 'Photo Library'),
                  icon: BotSeatIcons.image,
                  onTap: () async {
                    Navigator.of(sheetCtx).pop();
                    final picked = await widget.mediaHooks.photos();
                    if (mounted) setState(() => _attachments.addAll(picked));
                  },
                ),
                GroupedRow(
                  key: const ValueKey<String>('attach-camera'),
                  title: s.tr('相机拍照', 'Camera'),
                  icon: BotSeatIcons.camera,
                  onTap: () async {
                    Navigator.of(sheetCtx).pop();
                    final photo = await widget.mediaHooks.capture();
                    if (mounted && photo != null) setState(() => _attachments.add(photo));
                  },
                ),
                GroupedRow(
                  key: const ValueKey<String>('attach-file'),
                  title: s.tr('本地文件', 'Files'),
                  icon: BotSeatIcons.folder,
                  onTap: () async {
                    Navigator.of(sheetCtx).pop();
                    final files = await widget.mediaHooks.files();
                    if (mounted) setState(() => _attachments.addAll(files));
                  },
                ),
                GroupedRow(
                  key: const ValueKey<String>('attach-cloud'),
                  title: s.tr('已连接网盘（Google Drive / 飞书云盘）', 'Connected Cloud Drive'),
                  subtitle: s.tr('支持多选导入与失败恢复', 'Multi-select import with retry'),
                  icon: BotSeatIcons.cloud,
                  showChevron: true,
                  onTap: () {
                    Navigator.of(sheetCtx).pop();
                    _openCloudDrivePicker();
                  },
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _openCloudDrivePicker() async {
    final s = S.of(context);
    final selected = <String>{'2027-Q1-Budget.xlsx'};
    await showLiquidGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => StatefulBuilder(
        builder: (ctx, setSheetState) {
          final files = <String>['2027-Q1-Budget.xlsx', 'Acme-Contract-v2.docx', 'SSO-Compare-Notes.md'];
          return Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 24),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Text(s.tr('从已连接网盘选择', 'Import from Cloud Drive'), style: BotSeatTheme.of(ctx).typography.pageTitle),
                const SizedBox(height: 10),
                GroupedSection(
                  children: <Widget>[
                    for (final f in files)
                      GroupedRow(
                        title: f,
                        subtitle: 'Google Drive',
                        icon: BotSeatIcons.doc,
                        trailing: selected.contains(f)
                            ? Icon(BotSeatIcons.check, size: 18, color: BotSeatTheme.of(ctx).palette.link)
                            : null,
                        onTap: () => setSheetState(() {
                          if (!selected.add(f)) selected.remove(f);
                        }),
                      ),
                  ],
                ),
                const SizedBox(height: 12),
                PrimaryActionPill(
                  label: s.tr('导入所选 (${selected.length})', 'Import (${selected.length})'),
                  onPressed: selected.isEmpty
                      ? null
                      : () {
                          Navigator.of(ctx).pop();
                          setState(() {
                            for (final f in selected) {
                              _attachments.add(
                                ComposerAttachment(
                                  id: ChatMediaHooks.nextId('cloud'),
                                  name: f,
                                  kind: ComposerAttachmentKind.cloud,
                                  source: 'Google Drive',
                                ),
                              );
                            }
                          });
                        },
                ),
              ],
            ),
          );
        },
      ),
    );
  }

  Future<void> _openVoiceMemoSheet() async {
    final s = S.of(context);
    var seconds = 3;
    String? transcript;
    Timer? timer;
    await showLiquidGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => StatefulBuilder(
        builder: (ctx, setSheetState) {
          timer ??= Timer.periodic(const Duration(seconds: 1), (_) {
            if (transcript == null && ctx.mounted) {
              setSheetState(() => seconds++);
            }
          });
          final p = BotSeatTheme.of(ctx).palette;
          return Padding(
            padding: const EdgeInsets.fromLTRB(20, 8, 20, 24),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Text(s.tr('语音备忘录', 'Voice Memo'), style: BotSeatTheme.of(ctx).typography.pageTitle),
                const SizedBox(height: 12),
                SizedBox(
                  height: 40,
                  child: CustomPaint(
                    painter: WaveformPainter(color: p.primary, dimColor: p.hairline, phase: seconds / 10),
                    child: const SizedBox.expand(),
                  ),
                ),
                const SizedBox(height: 8),
                Center(child: Text(formatDuration(Duration(seconds: seconds)), style: BotSeatTheme.of(ctx).typography.caption)),
                if (transcript != null) ...<Widget>[
                  const SizedBox(height: 12),
                  Container(
                    padding: const EdgeInsets.all(12),
                    decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(12)),
                    child: Text(transcript!, style: BotSeatTheme.of(ctx).typography.body),
                  ),
                ],
                const SizedBox(height: 16),
                if (transcript == null)
                  PrimaryActionPill(
                    key: const ValueKey<String>('voice-memo-transcribe'),
                    label: s.tr('停止并转写文字', 'Stop & Transcribe'),
                    onPressed: () async {
                      timer?.cancel();
                      final result = await widget.mediaHooks.transcribeMemo(Duration(seconds: seconds), s.locale);
                      if (ctx.mounted) setSheetState(() => transcript = result);
                    },
                  )
                else
                  PrimaryActionPill(
                    key: const ValueKey<String>('voice-memo-insert'),
                    label: s.tr('填入输入框', 'Insert into Composer'),
                    onPressed: () {
                      _textController.text = transcript!;
                      Navigator.of(ctx).pop();
                    },
                  ),
              ],
            ),
          );
        },
      ),
    );
    timer?.cancel();
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final safe = MediaQuery.paddingOf(context);

    return Padding(
      padding: EdgeInsets.fromLTRB(14, 6, 14, safe.bottom + 10),
      child: GlassSharedBackdrop(
        debugLabel: 'chat-composer-bar',
        enabled: GlassQualityScope.of(context) != GlassQuality.solidAccessible,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            if (widget.aboveComposerTrailing != null)
              Align(
                alignment: AlignmentDirectional.centerEnd,
                child: Padding(
                  padding: const EdgeInsetsDirectional.only(end: 2, bottom: 8),
                  child: widget.aboveComposerTrailing,
                ),
              ),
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
                    return Container(
                      padding: const EdgeInsets.symmetric(horizontal: 10),
                      decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(16)),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Icon(BotSeatIcons.doc, size: 13, color: p.muted),
                          const SizedBox(width: 4),
                          Text(att.name, style: theme.typography.caption.copyWith(color: p.text)),
                          const SizedBox(width: 4),
                          GestureDetector(
                            onTap: () => setState(() => _attachments.removeAt(i)),
                            child: Icon(BotSeatIcons.close, size: 13, color: p.muted),
                          ),
                        ],
                      ),
                    );
                  },
                ),
              ),
            Row(
              crossAxisAlignment: CrossAxisAlignment.end,
              children: <Widget>[
                GlassIconCapsuleButton(
                  key: const ValueKey<String>('composer-attach-btn'),
                  icon: BotSeatIcons.plus,
                  size: BotSeatMetrics.bottomBarHeight,
                  iconSize: 21,
                  semanticLabel: s.tr('添加附件', 'Attach'),
                  onPressed: _openAttachmentMenu,
                ),
                const SizedBox(width: BotSeatMetrics.bottomBarGap),
                Expanded(
                  child: LiquidGlassSurface(
                    key: const ValueKey<String>('chat-composer-surface'),
                    tier: GlassTier.floating,
                    borderRadius: BorderRadius.circular(_expanded ? 22 : 24),
                    debugLabel: 'chat-composer',
                    padding: const EdgeInsets.fromLTRB(15, 5, 5, 5),
                    child: ConstrainedBox(
                      constraints: const BoxConstraints(minHeight: 38),
                      child: Row(
                        crossAxisAlignment: CrossAxisAlignment.center,
                        children: <Widget>[
                          Expanded(
                            child: Padding(
                              padding: const EdgeInsets.symmetric(vertical: 5),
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
                                    maxLines: _expanded ? 4 : 1,
                                    minLines: 1,
                                    textInputAction: TextInputAction.send,
                                    onSubmitted: (_) => _submit(),
                                  ),
                                ],
                              ),
                            ),
                          ),
                          const SizedBox(width: 6),
                          if (widget.streaming)
                            GestureDetector(
                              key: const ValueKey<String>('composer-stop-btn'),
                              onTap: widget.onStopGeneration,
                              child: Container(
                                width: 34,
                                height: 34,
                                margin: const EdgeInsets.all(2),
                                decoration: BoxDecoration(color: p.danger, shape: BoxShape.circle),
                                child: Icon(BotSeatIcons.stop, size: 16, color: const Color(0xFFFFFFFF)),
                              ),
                            )
                          else if (_hasContent)
                            GestureDetector(
                              key: const ValueKey<String>('composer-send-btn'),
                              onTap: _submit,
                              child: Container(
                                width: 34,
                                height: 34,
                                margin: const EdgeInsets.all(2),
                                decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                                child: Icon(BotSeatIcons.arrowUp, size: 18, color: p.onPrimary),
                              ),
                            )
                          else
                            GlassIconCapsuleButton(
                              key: const ValueKey<String>('composer-mic-btn'),
                              icon: BotSeatIcons.mic,
                              embedded: true,
                              size: 38,
                              semanticLabel: s.tr('语音备忘录', 'Voice memo'),
                              onPressed: _openVoiceMemoSheet,
                            ),
                        ],
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
