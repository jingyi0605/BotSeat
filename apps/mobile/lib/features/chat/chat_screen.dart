import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../outbox/outbox_store.dart';
import '../rich_media/media_models.dart';
import '../settings/shell_kit.dart';
import 'activity_panel_sheet.dart';
import 'chat_attachments.dart';
import 'chat_composer.dart';
import 'chat_state.dart';
import 'markdown_view.dart';
import 'message_blocks.dart';
import 'rich_cards.dart';
import 'rich_content_blocks.dart';

/// `/chat/:id` — primary bot & group conversation canvas (`05-chat.html`,
/// `tasks.md` 3.3): floating top capsule bar, bottom-aligned reading flow with
/// streaming scroll-follow pause (`Spec 016.1`), presentation metrics/charts
/// (`Spec 016`), PDF/media cards (`Spec 018`), all 6 interactive rich cards
/// (including `process-secrets`), and adaptive Liquid Glass `ChatComposer`.
class ChatScreen extends StatefulWidget {
  const ChatScreen({
    super.key,
    required this.conversationId,
    this.draftStore,
    this.outboxStore,
    this.offlineMode = false,
  });

  final String conversationId;
  final ChatDraftStore? draftStore;
  final OutboxStore? outboxStore;
  final bool offlineMode;

  @override
  State<ChatScreen> createState() => _ChatScreenState();
}

class _ChatScreenState extends State<ChatScreen> {
  static const double _kAtBottomThreshold = 36;
  static const double _kScrollToBottomShowThreshold = 200;
  static const double _kScrollToBottomHideThreshold = 48;

  final ScrollController _scrollController = ScrollController();
  QuotedReply? _quote;
  String? _selectedMessageId;
  bool _followStream = true;
  bool _showScrollToBottom = false;
  bool _animatingToBottom = false;
  bool _streaming = false;
  String _streamingText = '';
  SimulatedStream? _simStream;
  LiveBackendService? _liveRef;

  @override
  void initState() {
    super.initState();
    _scrollController.addListener(_onScroll);
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      if (!mounted) return;
      final controller = AppScope.read(context);
      controller.markConversationRead(widget.conversationId);
      final live = LiveBackendService.maybeOf(controller);
      _liveRef = live;
      if (controller.isLive && live != null) {
        await live.loadChannelHistory(widget.conversationId);
        live.markChannelRead(widget.conversationId);
      }
      if (mounted) _scrollToBottom();
    });
  }

  @override
  void didUpdateWidget(ChatScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.conversationId != widget.conversationId) {
      _followStream = true;
      _showScrollToBottom = false;
      _animatingToBottom = false;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _scrollToBottom();
      });
    }
  }

  @override
  void dispose() {
    _liveRef?.clearActiveChannel(widget.conversationId);
    _simStream?.stop();
    _scrollController.removeListener(_onScroll);
    _scrollController.dispose();
    super.dispose();
  }

  void _onScroll() {
    if (_animatingToBottom || !_scrollController.hasClients) return;
    final pos = _scrollController.position;
    final distanceFromBottom = pos.pixels.clamp(0.0, double.infinity);
    final atBottom = distanceFromBottom < _kAtBottomThreshold;
    var nextFollow = _followStream;
    if (_streaming && !atBottom && _followStream) {
      nextFollow = false;
    } else if (atBottom && !_followStream) {
      nextFollow = true;
    }
    var nextShow = _showScrollToBottom;
    if (distanceFromBottom >= _kScrollToBottomShowThreshold) {
      nextShow = true;
    } else if (distanceFromBottom <= _kScrollToBottomHideThreshold) {
      nextShow = false;
    }
    if (nextFollow != _followStream || nextShow != _showScrollToBottom) {
      setState(() {
        _followStream = nextFollow;
        _showScrollToBottom = nextShow;
      });
    }
  }

  void _scrollToBottom() {
    if (!_scrollController.hasClients) return;
    _scrollController.jumpTo(0);
  }

  void _jumpToBottom() {
    setState(() {
      _followStream = true;
      _showScrollToBottom = false;
    });
    if (!_scrollController.hasClients) return;
    if (GlassQualityScope.reduceMotionOf(context)) {
      _scrollController.jumpTo(0);
      return;
    }
    _animatingToBottom = true;
    _scrollController
        .animateTo(
          0,
          duration: const Duration(milliseconds: 260),
          curve: Curves.easeOutCubic,
        )
        .whenComplete(() {
      _animatingToBottom = false;
      if (mounted) _onScroll();
    });
  }

  Future<void> _showMessageActions(
    BuildContext context, {
    required String messageId,
    required String author,
    required String copyText,
  }) async {
    playHaptic(HapticEffect.mediumImpact);
    setState(() => _selectedMessageId = messageId);
    final s = S.of(context);
    final action = await showLiquidGlassSheet<String>(
      context: context,
      detents: const <double>[0.32],
      builder: (sheetCtx) => ShellSheetBody(
        title: s.tr('消息操作', 'Message actions'),
        children: <Widget>[
          GroupedSection(
            children: <Widget>[
              GroupedRow(
                icon: BotSeatIcons.copy,
                title: s.tr('复制文本', 'Copy text'),
                onTap: () => Navigator.of(sheetCtx).pop('copy'),
              ),
              GroupedRow(
                icon: BotSeatIcons.message,
                title: s.tr('引用回复', 'Reply with quote'),
                onTap: () => Navigator.of(sheetCtx).pop('quote'),
              ),
            ],
          ),
        ],
      ),
    );
    if (!mounted) return;
    setState(() => _selectedMessageId = null);
    if (action == 'copy' && copyText.isNotEmpty) {
      await Clipboard.setData(ClipboardData(text: copyText));
      playHaptic(HapticEffect.lightTap);
    } else if (action == 'quote' && copyText.isNotEmpty) {
      setState(() => _quote = QuotedReply(messageId: messageId, author: author, excerpt: copyText));
    }
  }

  void _handleSend(AppController controller, ConversationSummary? conv, ComposerSubmission submission) {
    final s = S.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final payloadText =
        submission.text.isEmpty ? submission.attachments.map((a) => a.name).join('\n') : submission.text;
    final outgoingAttachments = <Map<String, Object?>>[
      for (final a in submission.attachments)
        <String, Object?>{
          'id': a.id,
          'name': a.name,
          'mimeType': a.kind == ComposerAttachmentKind.photo ? 'image/jpeg' : 'application/octet-stream',
          if (a.source != null) 'source': a.source,
        },
    ];
    final outgoingReply = submission.quote == null
        ? null
        : <String, Object?>{
            'id': submission.quote!.messageId,
            'senderName': submission.quote!.author,
            'excerpt': submission.quote!.excerpt,
          };

    if (controller.isLive && live != null) {
      setState(() {
        _quote = null;
        _followStream = true;
        _showScrollToBottom = false;
      });
      live.sendLiveMessage(
        channelId: widget.conversationId,
        text: payloadText,
        replyToMessageId: submission.quote?.messageId,
        offlineOnly: widget.offlineMode,
      );
      WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
      return;
    }

    if (widget.offlineMode) {
      (widget.outboxStore ?? OutboxStore.instance).enqueue(
        channelId: widget.conversationId,
        channelTitle: conv?.title.resolve(s.locale) ?? widget.conversationId,
        text: submission.text,
        attachments: submission.attachments.map((a) => a.name).toList(),
      );
      return;
    }

    controller.sendMessage(
      widget.conversationId,
      submission.text.isEmpty ? payloadText : submission.text,
      attachments: outgoingAttachments,
      replyTo: outgoingReply,
    );
    setState(() {
      _quote = null;
      _streaming = true;
      _followStream = true;
      _showScrollToBottom = false;
      _streamingText = '';
    });
    WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());

    final reply = s.tr(
      '已收到，我已结合当前上下文整理完毕：\n\n- 已核对最新报价与合规条款\n- 关键风险点已同步更新到资料库文档\n\n如需我直接推进审批或补充细节，请告诉我。',
      'Got it — I have updated the summary with the latest pricing and compliance clauses. Let me know if you want me to submit for approval.',
    );
    _simStream?.stop();
    _simStream = SimulatedStream(
      fullText: reply,
      onChunk: (chunk) {
        if (!mounted) return;
        setState(() => _streamingText = chunk);
        if (_followStream) {
          WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
        }
      },
      onDone: () {
        if (!mounted) return;
        _appendAssistant(controller, 'msg-bot', LocalizedText.same(reply));
        setState(() {
          _streaming = false;
          _streamingText = '';
        });
      },
    )..start();
  }

  void _appendAssistant(AppController controller, String idPrefix, LocalizedText text) {
    controller.applyMessages(widget.conversationId, <ChatMessage>[
      ...controller.messagesFor(widget.conversationId),
      ChatMessage(
        id: '$idPrefix-${DateTime.now().microsecondsSinceEpoch}',
        conversationId: widget.conversationId,
        role: ChatRole.assistant,
        kind: ChatBlockKind.text,
        text: text,
      ),
    ]);
  }

  void _stopGeneration() {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      live.stopGeneration(widget.conversationId);
    }
    _simStream?.stop();
    if (_streaming && _streamingText.isNotEmpty) {
      _appendAssistant(controller, 'msg-bot-stopped', LocalizedText.same(_streamingText));
    }
    setState(() {
      _streaming = false;
      _streamingText = '';
    });
  }

  Future<void> _openDocument(String fileName, {String? kind}) async {
    final s = S.of(context);
    final res = await Navigator.of(context).pushNamed(
      AppRoutes.documentViewer,
      arguments: DocumentSamples.forAttachment(fileName, kind, s.locale),
    );
    if (mounted && res is ViewerReplyRequest) {
      setState(() => _quote = QuotedReply(messageId: 'doc', author: res.title, excerpt: res.excerpt));
    }
  }

  Future<void> _openMedia(List<MediaItem> items, int index) async {
    final res = await Navigator.of(context).pushNamed(
      AppRoutes.mediaViewer,
      arguments: MediaViewerArgs(items: items, initialIndex: index, channelId: widget.conversationId),
    );
    if (mounted && res is ViewerReplyRequest) {
      setState(() => _quote = QuotedReply(messageId: 'media', author: res.title, excerpt: res.excerpt));
    }
  }

  void _openProfile(ConversationSummary? conv, BotProfile? bot) {
    if (conv != null && conv.isGroup) {
      Navigator.of(context).pushNamed(AppRoutes.conversationProfilePath(conv.id));
    } else if (bot != null) {
      Navigator.of(context).pushNamed(AppRoutes.botDetailsPath(bot.id));
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final safe = MediaQuery.paddingOf(context);
    final conv = controller.conversationById(widget.conversationId);
    final bot = conv == null || conv.botIds.isEmpty ? null : controller.botById(conv.botIds.first);
    final messages = <ChatMessage>[
      if (!controller.isLive) ...ChatShowcase.extraFor(widget.conversationId),
      ...controller.messagesFor(widget.conversationId),
    ];
    final threadItems = <Widget>[
      ..._buildThread(context, messages, s, conv, controller),
      if (_streaming && _streamingText.isNotEmpty) ...<Widget>[
        _BotBubble(
          key: const ValueKey<String>('chat-streaming-bubble'),
          child: MarkdownView(data: _streamingText, streaming: true, enableRichBlocks: true),
        ),
        const SizedBox(height: 10),
      ],
    ];
    final reversedItems = threadItems.reversed.toList(growable: false);
    final activeTasks = bot == null ? const <ActiveTask>[] : controller.tasksFor(bot.id);
    final title = conv?.title.resolve(s.locale) ?? bot?.name.resolve(s.locale) ?? s.tr('对话', 'Chat');
    final working = activeTasks.isNotEmpty || (bot?.working ?? false);
    final subtitle = activeTasks.isNotEmpty
        ? s.tr('正在执行 ${activeTasks.length} 个任务', 'Running ${activeTasks.length} tasks')
        : (conv?.isGroup ?? false
            ? s.tr('${conv!.botIds.length} 个机器人', '${conv.botIds.length} bots')
            : s.tr('在线', 'Online'));

    return GlassBudgetScope(
      child: ColoredBox(
        color: p.background,
        child: Stack(
          children: <Widget>[
            Positioned.fill(
              child: ScrollEdgeFeather.underBars(
                context,
                hasBottomBar: true,
                child: ListView.builder(
                  key: const ValueKey<String>('chat-thread'),
                  controller: _scrollController,
                  reverse: true,
                  padding: EdgeInsets.fromLTRB(
                    BotSeatMetrics.pagePaddingX + 2,
                    BotSeatMetrics.contentTop(safe) + 12,
                    BotSeatMetrics.pagePaddingX + 2,
                    BotSeatMetrics.contentBottom(safe) + 32,
                  ),
                  itemCount: reversedItems.length,
                  itemBuilder: (context, index) => reversedItems[index],
                ),
              ),
            ),
            // Soft ceramic top & bottom atmospheric fade matching `glass.css` `.edge-top` / `.edge-bottom`
            // (zero live-blur budget cost) so scrolled text dissolves gently beneath floating bars.
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              height: safe.top + BotSeatMetrics.topBarSafeGap + BotSeatMetrics.topBarHeight + 18,
              child: IgnorePointer(
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    gradient: LinearGradient(
                      begin: Alignment.topCenter,
                      end: Alignment.bottomCenter,
                      colors: <Color>[
                        p.background,
                        p.background.withValues(alpha: 0.92),
                        p.background.withValues(alpha: 0),
                      ],
                      stops: const <double>[0, 0.52, 1],
                    ),
                  ),
                ),
              ),
            ),
            Positioned(
              left: 0,
              right: 0,
              bottom: 0,
              height: safe.bottom + BotSeatMetrics.bottomBarSafeGap + BotSeatMetrics.bottomBarHeight + 26,
              child: IgnorePointer(
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    gradient: LinearGradient(
                      begin: Alignment.bottomCenter,
                      end: Alignment.topCenter,
                      colors: <Color>[
                        p.background,
                        p.background.withValues(alpha: 0.88),
                        p.background.withValues(alpha: 0),
                      ],
                      stops: const <double>[0, 0.55, 1],
                    ),
                  ),
                ),
              ),
            ),
            if (_showScrollToBottom || (!_followStream && _streaming))
              Positioned(
                right: BotSeatMetrics.barSideInset + 2,
                bottom: BotSeatMetrics.contentBottom(safe) + (_quote != null ? 46 : 10),
                child: GlassPressable(
                  key: const ValueKey<String>('chat-jump-bottom'),
                  semanticLabel: s.tr('回到底部', 'Scroll to bottom'),
                  onPressed: _jumpToBottom,
                  builder: (context, _) => Center(
                    child: Container(
                      width: 38,
                      height: 38,
                      decoration: BoxDecoration(
                        color: p.isDark ? p.settingsSurface.withValues(alpha: 0.94) : const Color(0xF5FFFFFF),
                        shape: BoxShape.circle,
                        border: Border.all(
                          color: p.isDark ? const Color(0x1FFFFFFF) : const Color(0x14000000),
                          width: 0.5,
                        ),
                        boxShadow: <BoxShadow>[
                          BoxShadow(
                            color: p.isDark ? const Color(0x4D000000) : const Color(0x12000000),
                            blurRadius: 12,
                            offset: const Offset(0, 4),
                          ),
                        ],
                      ),
                      child: Center(
                        child: Icon(BotSeatIcons.arrowDown, size: 18, color: p.text),
                      ),
                    ),
                  ),
                ),
              ),
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              child: FloatingTopCapsuleBar(
                scrollController: _scrollController,
                centerTitle: true,
                leading: GlassIconCapsuleButton(
                  key: const ValueKey<String>('chat-back'),
                  icon: BotSeatIcons.chevronLeft,
                  semanticLabel: s.back,
                  onPressed: () => Navigator.of(context).maybePop(),
                ),
                title: GestureDetector(
                  onLongPress: () => showActivityPanelSheet(context, botId: bot?.id, outbox: widget.outboxStore),
                  child: GlassTitlePill(
                    key: const ValueKey<String>('chat-title-pill'),
                    title: title,
                    leading: bot == null
                        ? null
                        : BotAvatar(
                            spec: bot.avatar,
                            size: 28,
                            imageBytes: controller.avatarBytesFor(bot.avatarUrl),
                          ),
                    subtitle: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        if (working) ...<Widget>[
                          Container(
                            width: 5.5,
                            height: 5.5,
                            decoration: BoxDecoration(color: p.okBright, shape: BoxShape.circle),
                          ),
                          const SizedBox(width: 4),
                        ],
                        Flexible(child: Text(subtitle, maxLines: 1, overflow: TextOverflow.ellipsis)),
                      ],
                    ),
                    onPressed: () => _openProfile(conv, bot),
                  ),
                ),
                trailing: <Widget>[
                  GlassIconCapsuleButton(
                    key: const ValueKey<String>('chat-call-btn'),
                    icon: BotSeatIcons.phone,
                    semanticLabel: s.tr('实时语音', 'Voice call'),
                    onPressed: () => showActivityPanelSheet(context, botId: bot?.id, outbox: widget.outboxStore),
                  ),
                ],
              ),
            ),
            Positioned(
              left: 0,
              right: 0,
              bottom: 0,
              child: ChatComposer(
                channelId: widget.conversationId,
                placeholder: s.tr('询问 $title', 'Ask $title'),
                streaming: _streaming,
                onStopGeneration: _stopGeneration,
                quote: _quote,
                onClearQuote: () => setState(() => _quote = null),
                draftStore: widget.draftStore,
                onSend: (sub) => _handleSend(controller, conv, sub),
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// Presentation blocks that the mockup merges into one wide bot bubble.
  static bool _isPresentationBlock(ChatMessage m) =>
      m.role == ChatRole.assistant &&
      (m.kind == ChatBlockKind.headline ||
          m.kind == ChatBlockKind.metrics ||
          m.kind == ChatBlockKind.barChart ||
          m.kind == ChatBlockKind.attachment);

  static const Duration _kIdleGap = Duration(minutes: 15);

  static bool _sameAuthorGroup(ChatMessage? prev, ChatMessage? next) {
    if (prev == null || next == null) return false;
    if (prev.kind == ChatBlockKind.timeDivider || next.kind == ChatBlockKind.timeDivider) return false;
    if (prev.role != next.role) return false;
    if (prev.role == ChatRole.assistant &&
        (prev.data['senderBotId']?.toString() ?? '') != (next.data['senderBotId']?.toString() ?? '')) {
      return false;
    }
    final prevAt = DateTime.tryParse(prev.data['createdAt']?.toString() ?? '');
    final nextAt = DateTime.tryParse(next.data['createdAt']?.toString() ?? '');
    if (prevAt != null && nextAt != null) {
      final diff = nextAt.difference(prevAt).abs();
      if (diff >= _kIdleGap) return false;
      final pLocal = prevAt.toLocal();
      final nLocal = nextAt.toLocal();
      if (pLocal.year != nLocal.year || pLocal.month != nLocal.month || pLocal.day != nLocal.day) {
        return false;
      }
    }
    return true;
  }

  static MessageGroupPosition _groupPosition(List<ChatMessage> messages, int index) {
    final withPrev = index > 0 && _sameAuthorGroup(messages[index - 1], messages[index]);
    final withNext = index + 1 < messages.length && _sameAuthorGroup(messages[index], messages[index + 1]);
    if (withPrev && withNext) return MessageGroupPosition.middle;
    if (withPrev) return MessageGroupPosition.last;
    if (withNext) return MessageGroupPosition.first;
    return MessageGroupPosition.single;
  }

  Future<void> _openChatAttachment(
    ChatAttachmentItem tapped,
    Uint8List? tappedBytes,
    List<ChatMessage> messages,
    AppController controller,
  ) async {
    if (tapped.isImage) {
      final gallery = <MediaItem>[];
      var initialIndex = 0;
      for (final msg in messages) {
        final atts = ChatAttachmentItem.parseList(msg.data['attachments']);
        for (final att in atts) {
          if (!att.isImage) continue;
          final resolved = att.bytes ?? controller.assetBytesFor(att.cacheKey);
          if (att.id == tapped.id && att.cacheKey == tapped.cacheKey) {
            initialIndex = gallery.length;
          }
          gallery.add(MediaItem(
            id: '${msg.id}:${att.id}',
            title: att.name,
            colors: const <Color>[Color(0xFF23262E), Color(0xFF3A3F4B)],
            kind: MediaItemKind.image,
            sha256: att.sha256,
            imageBytes: resolved,
          ));
        }
      }
      if (gallery.isEmpty) {
        gallery.add(MediaItem(
          id: tapped.id,
          title: tapped.name,
          colors: const <Color>[Color(0xFF23262E), Color(0xFF3A3F4B)],
          kind: MediaItemKind.image,
          sha256: tapped.sha256,
          imageBytes: tappedBytes,
        ));
      }
      await _openMedia(gallery, initialIndex);
      return;
    }
    if (tapped.isVideo) {
      await _openMedia(<MediaItem>[
        MediaItem(
          id: tapped.id,
          title: tapped.name,
          colors: const <Color>[Color(0xFF1A2232), Color(0xFF31415C)],
          kind: MediaItemKind.video,
          sha256: tapped.sha256,
          imageBytes: tappedBytes,
        ),
      ], 0);
      return;
    }
    await _openDocument(tapped.name);
  }

  ({String? senderName, String excerpt})? _resolveReplyPreview(
    ChatMessage msg,
    List<ChatMessage> messages,
    S s,
  ) {
    final raw = msg.data['replyTo'];
    if (raw is! Map) return null;
    final senderName = raw['senderName']?.toString();
    var excerpt = raw['excerpt']?.toString().trim() ?? '';
    if (excerpt.isEmpty) {
      final refId = raw['id']?.toString();
      if (refId != null && refId.isNotEmpty) {
        final target = messages.where((m) => m.id == refId).firstOrNull;
        if (target != null) {
          excerpt = target.text.resolve(s.locale).trim();
        }
      }
    }
    if (excerpt.isEmpty) return null;
    return (senderName: senderName, excerpt: excerpt);
  }

  static bool _shouldShowIdleGap(ChatMessage? prev, ChatMessage current) {
    if (current.kind == ChatBlockKind.timeDivider) return false;
    final curAt = DateTime.tryParse(current.data['createdAt']?.toString() ?? '');
    if (curAt == null) return false;
    if (prev == null) return true;
    if (prev.kind == ChatBlockKind.timeDivider) return false;
    final prevAt = DateTime.tryParse(prev.data['createdAt']?.toString() ?? '');
    if (prevAt == null) return false;
    if (curAt.difference(prevAt).abs() >= _kIdleGap) return true;
    final pLocal = prevAt.toLocal();
    final cLocal = curAt.toLocal();
    return pLocal.year != cLocal.year || pLocal.month != cLocal.month || pLocal.day != cLocal.day;
  }

  static String _formatIdleTimestamp(DateTime dt, S s) {
    final local = dt.toLocal();
    final now = DateTime.now();
    final hh = local.hour.toString().padLeft(2, '0');
    final mm = local.minute.toString().padLeft(2, '0');
    final time = '$hh:$mm';
    final today = DateTime(now.year, now.month, now.day);
    final target = DateTime(local.year, local.month, local.day);
    final diffDays = today.difference(target).inDays;
    if (diffDays == 0) return s.tr('今天 $time', 'Today $time');
    if (diffDays == 1) return s.tr('昨天 $time', 'Yesterday $time');
    if (local.year == now.year) {
      return s.tr('${local.month}月${local.day}日 $time', '${local.month}/${local.day} $time');
    }
    return '${local.year}/${local.month}/${local.day} $time';
  }

  List<Widget> _buildThread(
    BuildContext context,
    List<ChatMessage> messages,
    S s,
    ConversationSummary? conv,
    AppController controller,
  ) {
    final out = <Widget>[];
    var i = 0;
    while (i < messages.length) {
      final msg = messages[i];
      if (_isPresentationBlock(msg)) {
        final group = <ChatMessage>[];
        while (i < messages.length && _isPresentationBlock(messages[i])) {
          group.add(messages[i]);
          i++;
        }
        final groupId = group.first.id;
        out.add(_BotBubble(
          key: ValueKey<String>('chat-msg-$groupId'),
          selected: _selectedMessageId == groupId,
          onLongPress: () => _showMessageActions(
            context,
            messageId: groupId,
            author: s.tr('机器人', 'Bot'),
            copyText: group.map((g) => g.text.resolve(s.locale)).where((t) => t.isNotEmpty).join('\n'),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              for (var j = 0; j < group.length; j++) ...<Widget>[
                if (j > 0) const SizedBox(height: 9),
                _buildPresentationBlock(group[j], s),
              ],
            ],
          ),
        ));
        out.add(const SizedBox(height: 18));
        continue;
      }
      final prev = i > 0 ? messages[i - 1] : null;
      if (_shouldShowIdleGap(prev, msg)) {
        final dt = DateTime.tryParse(msg.data['createdAt']?.toString() ?? '');
        if (dt != null) {
          if (out.isNotEmpty) out.add(const SizedBox(height: 4));
          out.add(ChatTimeDivider(label: _formatIdleTimestamp(dt, s)));
          out.add(const SizedBox(height: 10));
        }
      }
      final groupPos = _groupPosition(messages, i);
      final continuesNext = i + 1 < messages.length && _sameAuthorGroup(msg, messages[i + 1]);
      out.add(KeyedSubtree(
        key: ValueKey<String>('chat-msg-${msg.id}'),
        child: _buildMessageWidget(
          context,
          msg,
          s,
          messages: messages,
          conv: conv,
          controller: controller,
          groupPosition: groupPos,
        ),
      ));
      out.add(SizedBox(
        height: msg.kind == ChatBlockKind.timeDivider ? 10 : (continuesNext ? 6 : 20),
      ));
      i++;
    }
    return out;
  }

  String _localized(ChatMessage msg, String key, S s) {
    final value = msg.data['${key}_${s.locale == AppLocale.zh ? 'zh' : 'en'}'] ?? msg.data[s.locale == AppLocale.zh ? 'zh' : 'en'];
    return value is String ? value : '';
  }

  String _pair(Map<dynamic, dynamic> raw, S s) => ((s.locale == AppLocale.zh ? raw['zh'] : raw['en']) as String?) ?? '';

  Widget _buildPresentationBlock(ChatMessage msg, S s) {
    final text = msg.text.resolve(s.locale);
    switch (msg.kind) {
      case ChatBlockKind.headline:
        final body = _localized(msg, 'body', s);
        return PresentationHeadline(title: text, body: body.isEmpty ? null : body);
      case ChatBlockKind.metrics:
        return MetricCardsGrid(
          items: <MetricItem>[
            for (final raw in ((msg.data['items'] as List?) ?? const <Object?>[]).whereType<Map>())
              MetricItem((raw['value'] as String?) ?? '', _pair(raw, s)),
          ],
        );
      case ChatBlockKind.barChart:
        final unit = _localized(msg, 'unit', s);
        return BarChartCard(
          title: text,
          unit: unit.isEmpty ? null : unit,
          bars: <ChartBar>[
            for (final raw in ((msg.data['bars'] as List?) ?? const <Object?>[]).whereType<Map>())
              ChartBar(
                (raw['label'] as String?) ?? '',
                ((raw['value'] as num?) ?? 0).toDouble(),
                highlight: raw['highlight'] == true,
              ),
          ],
        );
      case ChatBlockKind.attachment:
        final kind = msg.data['kind'] as String?;
        return AttachmentFileCard(
          key: ValueKey<String>('chat-attachment-${msg.id}'),
          fileName: text,
          meta: _pair(msg.data, s),
          kind: kind == 'pdf' ? DocumentPreviewKind.pdf : DocumentPreviewKindX.fromFileName(text),
          onTap: () => _openDocument(text, kind: kind),
        );
      case ChatBlockKind.text:
      case ChatBlockKind.toolSummary:
      case ChatBlockKind.question:
      case ChatBlockKind.timeDivider:
        return MarkdownView(data: text);
    }
  }

  Widget _buildMessageWidget(
    BuildContext context,
    ChatMessage msg,
    S s, {
    required List<ChatMessage> messages,
    required ConversationSummary? conv,
    required AppController controller,
    required MessageGroupPosition groupPosition,
  }) {
    final text = msg.text.resolve(s.locale);
    if (msg.kind == ChatBlockKind.timeDivider) return ChatTimeDivider(label: text);
    final attachments = ChatAttachmentItem.parseList(msg.data['attachments']);
    final caption = attachmentCaption(text, attachments);
    final replyPreview = _resolveReplyPreview(msg, messages, s);

    if (msg.role == ChatRole.user) {
      final copyText = caption.isNotEmpty ? caption : attachments.map((a) => a.name).join('\n');
      void handleLongPress() => _showMessageActions(
            context,
            messageId: msg.id,
            author: s.tr('我', 'Me'),
            copyText: copyText,
          );
      final Widget body;
      if (attachments.isNotEmpty) {
        body = MessageAttachmentsBlock(
          attachments: attachments,
          role: ChatRole.user,
          selected: _selectedMessageId == msg.id,
          onOpenAttachment: (att, bytes) => _openChatAttachment(att, bytes, messages, controller),
          onLongPress: handleLongPress,
          renderBubble: caption.isNotEmpty
              ? (media) => UserMessageBubble(
                    text: caption,
                    media: media,
                    groupPosition: groupPosition,
                    status: UserMessageStatus.sent,
                    selected: _selectedMessageId == msg.id,
                    onLongPress: handleLongPress,
                  )
              : null,
        );
      } else {
        body = UserMessageBubble(
          text: text,
          groupPosition: groupPosition,
          status: UserMessageStatus.sent,
          selected: _selectedMessageId == msg.id,
          onLongPress: handleLongPress,
        );
      }
      if (replyPreview == null) return body;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.end,
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          MessageReplyPreviewHeader(
            senderName: replyPreview.senderName,
            excerpt: replyPreview.excerpt,
            alignRight: true,
          ),
          body,
        ],
      );
    }
    if (msg.role == ChatRole.tool || msg.kind == ChatBlockKind.toolSummary) {
      final detail = _localized(msg, 'detail', s);
      return Align(
        alignment: Alignment.centerLeft,
        child: ToolCallRow(summary: text, detail: detail.isEmpty ? null : detail),
      );
    }
    if (msg.kind == ChatBlockKind.question) return _buildQuestion(msg, s);
    if (_isPresentationBlock(msg)) {
      return _BotBubble(
        selected: _selectedMessageId == msg.id,
        onLongPress: () => _showMessageActions(context, messageId: msg.id, author: s.tr('机器人', 'Bot'), copyText: text),
        child: _buildPresentationBlock(msg, s),
      );
    }
    final card = msg.data['card'];
    if (card is String && card != RichCardType.markdown) return _buildRichCard(msg, card, s);

    final rawPresentation = msg.data['presentation'];
    final hasPresentation = rawPresentation is Map;
    final hasBubbleContent = hasPresentation || caption.isNotEmpty;
    final copyText = caption.isNotEmpty ? caption : attachments.map((a) => a.name).join('\n');
    void handleBotLongPress() => _showMessageActions(
          context,
          messageId: msg.id,
          author: s.tr('机器人', 'Bot'),
          copyText: copyText,
        );

    Widget buildBotBody(Widget? media) {
      final children = <Widget>[
        if (media != null) media,
        if (media != null && hasBubbleContent) const SizedBox(height: 8),
        if (hasPresentation)
          RichPresentationView(presentation: Map<String, dynamic>.from(rawPresentation))
        else if (caption.isNotEmpty)
          MarkdownView(data: caption, enableRichBlocks: true),
      ];
      return _BotBubble(
        selected: _selectedMessageId == msg.id,
        onLongPress: handleBotLongPress,
        child: children.length == 1
            ? children.first
            : Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                mainAxisSize: MainAxisSize.min,
                children: children,
              ),
      );
    }

    final Widget mainContent = attachments.isNotEmpty
        ? MessageAttachmentsBlock(
            attachments: attachments,
            role: ChatRole.assistant,
            selected: _selectedMessageId == msg.id,
            onOpenAttachment: (att, bytes) => _openChatAttachment(att, bytes, messages, controller),
            onLongPress: handleBotLongPress,
            renderBubble: hasBubbleContent ? buildBotBody : null,
          )
        : buildBotBody(null);

    final startsGroup = groupPosition == MessageGroupPosition.single || groupPosition == MessageGroupPosition.first;
    final showGroupSender = (conv?.isGroup ?? false) && startsGroup;
    BotProfile? senderBot;
    if (showGroupSender) {
      final senderBotId = msg.data['senderBotId']?.toString();
      if (senderBotId != null && senderBotId.isNotEmpty) {
        senderBot = controller.botById(senderBotId);
      }
      senderBot ??= (conv != null && conv.botIds.isNotEmpty) ? controller.botById(conv.botIds.first) : null;
    }

    if (!showGroupSender && replyPreview == null) return mainContent;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        if (showGroupSender && senderBot != null)
          GroupBotSenderHeader(
            name: senderBot.name.resolve(s.locale),
            avatar: BotAvatar(
              spec: senderBot.avatar,
              size: 22,
              imageBytes: controller.avatarBytesFor(senderBot.avatarUrl),
            ),
          ),
        if (replyPreview != null)
          MessageReplyPreviewHeader(
            senderName: replyPreview.senderName,
            excerpt: replyPreview.excerpt,
            alignRight: false,
          ),
        mainContent,
      ],
    );
  }

  Widget _buildQuestion(ChatMessage msg, S s) {
    final options = <String>[
      for (final raw in ((msg.data['options'] as List?) ?? const <Object?>[]).whereType<Map>()) _pair(raw, s),
    ];
    final hint = _localized(msg, 'hint', s);
    return Align(
      alignment: Alignment.centerLeft,
      child: QuestionCard(
        key: ValueKey<String>('question-${msg.id}'),
        prompt: msg.text.resolve(s.locale),
        options: options,
        hint: hint.isEmpty ? null : hint,
        onSubmit: (selected, custom) {
          ChatEventLog.instance.record('question.submitted:${msg.id}');
          final answer = (custom != null && custom.trim().isNotEmpty) ? custom.trim() : selected.join('、');
          if (answer.isNotEmpty) AppScope.of(context).sendMessage(widget.conversationId, answer);
        },
      ),
    );
  }

  Widget _buildRichCard(ChatMessage msg, String card, S s) {
    final title = msg.text.resolve(s.locale);
    final Widget child;
    switch (card) {
      case RichCardType.userForm:
        child = UserFormCard(
          key: ValueKey<String>('form-${msg.id}'),
          title: title,
          fields: <FormFieldSpec>[
            for (final raw in ((msg.data['fields'] as List?) ?? const <Object?>[]).whereType<Map>())
              FormFieldSpec(
                key: (raw['key'] as String?) ?? '',
                label: _pair(raw, s),
                type: FormFieldType.values.firstWhere(
                  (t) => t.name == raw['type'],
                  orElse: () => FormFieldType.text,
                ),
                required: raw['required'] == true,
                options: <String>[
                  for (final o in ((raw['options'] as List?) ?? const <Object?>[]).whereType<String>())
                    () {
                      final parts = o.split('|');
                      return s.locale == AppLocale.zh || parts.length < 2 ? parts.first : parts[1];
                    }(),
                ],
              ),
          ],
          // Only field keys are logged; values never leave the card here.
          onSubmit: (values) => ChatEventLog.instance.record('form.submitted:${values.keys.join(',')}'),
        );
      case RichCardType.processSecrets:
        child = SecretCredentialCard(
          key: ValueKey<String>('secrets-${msg.id}'),
          title: title,
          fields: <SecretFieldSpec>[
            for (final raw in ((msg.data['fields'] as List?) ?? const <Object?>[]).whereType<Map>())
              SecretFieldSpec(key: (raw['key'] as String?) ?? '', label: _pair(raw, s)),
          ],
          log: ChatEventLog.instance,
          // Secret values go straight to the transport; never logged or drafted.
          onSubmit: (secrets) => ChatEventLog.instance.record('secrets.submitted:${secrets.length}'),
        );
      case RichCardType.draftReview:
        child = DraftReviewCard(
          key: ValueKey<String>('draft-${msg.id}'),
          title: title,
          channel: (msg.data['channel'] as String?) ?? 'email',
          recipient: (msg.data['to'] as String?) ?? '',
          subject: _localized(msg, 'subject', s),
          body: _localized(msg, 'body', s),
          onApprove: (_) => ChatEventLog.instance.record('draft.approved:${msg.id}'),
          onReject: () => ChatEventLog.instance.record('draft.rejected:${msg.id}'),
        );
      case RichCardType.screenTakeover:
        child = ScreenTakeoverCard(
          key: ValueKey<String>('takeover-${msg.id}'),
          title: title,
          site: (msg.data['site'] as String?) ?? '',
          detail: _localized(msg, 'detail', s),
          onTakeover: () => ChatEventLog.instance.record('screen.takeover:${msg.id}'),
          onDone: () => ChatEventLog.instance.record('screen.released:${msg.id}'),
        );
      case RichCardType.mediaMap:
        final eta = _localized(msg, 'eta', s);
        child = MediaMapCard(
          key: ValueKey<String>('map-${msg.id}'),
          title: title,
          address: _localized(msg, 'address', s),
          eta: eta.isEmpty ? null : eta,
        );
      case RichCardType.images:
        final items = MediaSamples.snapshots();
        child = _BotBubble(
          child: ImageThumbnailStrip(
            key: ValueKey<String>('images-${msg.id}'),
            title: title,
            items: items,
            onOpen: (i) => _openMedia(items, i),
          ),
        );
      default:
        child = _BotBubble(child: MarkdownView(data: title));
    }
    return Align(alignment: Alignment.centerLeft, child: child);
  }
}

/// Frameless assistant message container matching desktop `chat-transcript.css`:
/// completely transparent with zero bubble background by default, smoothly
/// highlighting in soft light gray ONLY while long-pressed & selected.
class _BotBubble extends StatelessWidget {
  const _BotBubble({
    super.key,
    required this.child,
    this.selected = false,
    this.onLongPress,
  });

  final Widget child;
  final bool selected;
  final VoidCallback? onLongPress;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final selectedBg = theme.isDark ? const Color(0x14F5F5F5) : const Color(0x0F1C1C1C);
    final content = AnimatedContainer(
      duration: const Duration(milliseconds: 140),
      width: double.infinity,
      padding: selected
          ? const EdgeInsets.fromLTRB(10, 8, 10, 8)
          : const EdgeInsets.symmetric(vertical: 4),
      decoration: BoxDecoration(
        color: selected ? selectedBg : const Color(0x00000000),
        borderRadius: BorderRadius.circular(12),
      ),
      child: child,
    );
    if (onLongPress == null) return content;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onLongPress: onLongPress,
      child: content,
    );
  }
}
