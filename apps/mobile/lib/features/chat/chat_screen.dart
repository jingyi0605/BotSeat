import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../outbox/outbox_store.dart';
import '../rich_media/media_models.dart';
import 'activity_panel_sheet.dart';
import 'chat_composer.dart';
import 'chat_state.dart';
import 'markdown_view.dart';
import 'message_blocks.dart';
import 'rich_cards.dart';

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
  final ScrollController _scrollController = ScrollController();
  QuotedReply? _quote;
  bool _followStream = true;
  bool _streaming = false;
  String _streamingText = '';
  SimulatedStream? _simStream;
  LiveBackendService? _liveRef;

  @override
  void initState() {
    super.initState();
    _scrollController.addListener(_onScroll);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        final controller = AppScope.read(context);
        controller.markConversationRead(widget.conversationId);
        final live = LiveBackendService.maybeOf(controller);
        _liveRef = live;
        if (controller.isLive && live != null) {
          live.loadChannelHistory(widget.conversationId);
          live.markChannelRead(widget.conversationId);
        }
        _scrollToBottom();
      }
    });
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
    if (!_scrollController.hasClients) return;
    final pos = _scrollController.position;
    final atBottom = (pos.maxScrollExtent - pos.pixels) < 36;
    if (_streaming && !atBottom && _followStream) {
      setState(() => _followStream = false);
    } else if (atBottom && !_followStream) {
      setState(() => _followStream = true);
    }
  }

  void _scrollToBottom() {
    if (!_scrollController.hasClients) return;
    _scrollController.jumpTo(_scrollController.position.maxScrollExtent);
  }

  void _handleSend(AppController controller, ConversationSummary? conv, ComposerSubmission submission) {
    final s = S.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final payloadText =
        submission.text.isEmpty ? submission.attachments.map((a) => '[${a.name}]').join(' ') : submission.text;

    if (controller.isLive && live != null) {
      setState(() {
        _quote = null;
        _followStream = true;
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

    controller.sendMessage(widget.conversationId, payloadText);
    setState(() {
      _quote = null;
      _streaming = true;
      _followStream = true;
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
      ...ChatShowcase.extraFor(widget.conversationId),
      ...controller.messagesFor(widget.conversationId),
    ];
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
                child: ListView(
                  key: const ValueKey<String>('chat-thread'),
                  controller: _scrollController,
                  padding: EdgeInsets.fromLTRB(
                    BotSeatMetrics.pagePaddingX,
                    BotSeatMetrics.contentTop(safe) + 8,
                    BotSeatMetrics.pagePaddingX,
                    BotSeatMetrics.contentBottom(safe) + 28,
                  ),
                  children: <Widget>[
                    ..._buildThread(context, messages, s),
                    if (_streaming && _streamingText.isNotEmpty) ...<Widget>[
                      _BotBubble(
                        key: const ValueKey<String>('chat-streaming-bubble'),
                        child: MarkdownView(data: _streamingText, streaming: true),
                      ),
                      const SizedBox(height: 10),
                    ],
                  ],
                ),
              ),
            ),
            if (!_followStream && _streaming)
              Positioned(
                right: 18,
                bottom: BotSeatMetrics.contentBottom(safe) + 8,
                child: GestureDetector(
                  key: const ValueKey<String>('chat-jump-bottom'),
                  onTap: () {
                    setState(() => _followStream = true);
                    _scrollToBottom();
                  },
                  child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
                    decoration: BoxDecoration(color: p.primary, borderRadius: BorderRadius.circular(18)),
                    child: Text(s.tr('回到底部 ↓', 'Latest ↓'), style: theme.typography.caption.copyWith(color: p.onPrimary)),
                  ),
                ),
              ),
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              child: FloatingTopCapsuleBar(
                scrollController: _scrollController,
                leading: GlassIconCapsuleButton(
                  key: const ValueKey<String>('chat-back'),
                  icon: BotSeatIcons.chevronLeft,
                  semanticLabel: s.back,
                  onPressed: () => Navigator.of(context).maybePop(),
                ),
                title: GestureDetector(
                  onLongPress: () => _openProfile(conv, bot),
                  child: GlassTitlePill(
                    key: const ValueKey<String>('chat-title-pill'),
                    title: title,
                    leading: bot == null ? null : BotAvatar(spec: bot.avatar, size: 28),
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
                    onPressed: () => showActivityPanelSheet(context, botId: bot?.id, outbox: widget.outboxStore),
                  ),
                ),
                trailing: <Widget>[
                  GlassCapsuleGroup(
                    children: <Widget>[
                      GlassIconCapsuleButton(
                        key: const ValueKey<String>('chat-call-btn'),
                        icon: BotSeatIcons.phone,
                        embedded: true,
                        semanticLabel: s.tr('实时语音', 'Voice call'),
                        onPressed: () => showActivityPanelSheet(context, botId: bot?.id, outbox: widget.outboxStore),
                      ),
                      GlassIconCapsuleButton(
                        key: const ValueKey<String>('chat-details-btn'),
                        icon: BotSeatIcons.display,
                        embedded: true,
                        semanticLabel: s.tr('机器人详情 / 云电脑', 'Bot details / Computer'),
                        onPressed: () => _openProfile(conv, bot),
                      ),
                    ],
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

  List<Widget> _buildThread(BuildContext context, List<ChatMessage> messages, S s) {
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
        out.add(_BotBubble(
          key: ValueKey<String>('chat-msg-${group.first.id}'),
          wide: true,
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
        out.add(const SizedBox(height: 10));
        continue;
      }
      out.add(KeyedSubtree(key: ValueKey<String>('chat-msg-${msg.id}'), child: _buildMessageWidget(context, msg, s)));
      out.add(SizedBox(height: msg.kind == ChatBlockKind.timeDivider ? 4 : 10));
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

  Widget _buildMessageWidget(BuildContext context, ChatMessage msg, S s) {
    final text = msg.text.resolve(s.locale);
    if (msg.kind == ChatBlockKind.timeDivider) return ChatTimeDivider(label: text);
    if (msg.role == ChatRole.user) {
      return UserMessageBubble(
        text: text,
        status: UserMessageStatus.read,
        onLongPress: () => setState(
          () => _quote = QuotedReply(messageId: msg.id, author: s.tr('我', 'Me'), excerpt: text),
        ),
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
    if (_isPresentationBlock(msg)) return _BotBubble(wide: true, child: _buildPresentationBlock(msg, s));
    final card = msg.data['card'];
    if (card is String && card != RichCardType.markdown) return _buildRichCard(msg, card, s);
    return GestureDetector(
      onLongPress: () => setState(
        () => _quote = QuotedReply(messageId: msg.id, author: s.tr('机器人', 'Bot'), excerpt: text),
      ),
      child: _BotBubble(wide: card == RichCardType.markdown, child: MarkdownView(data: text)),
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
          wide: true,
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

/// Assistant bubble (`05-chat.html` `.bub.bot`): surface fill, 19dp corners
/// with a 7dp bottom-left tail; `wide` stretches to 94% for presentations.
class _BotBubble extends StatelessWidget {
  const _BotBubble({super.key, required this.child, this.wide = false});

  final Widget child;
  final bool wide;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return LayoutBuilder(
      builder: (context, constraints) {
        final maxWidth = constraints.maxWidth * (wide ? 0.94 : 0.86);
        return Align(
          alignment: Alignment.centerLeft,
          child: ConstrainedBox(
            constraints: BoxConstraints(maxWidth: maxWidth, minWidth: wide ? maxWidth : 0),
            child: Container(
              padding: const EdgeInsets.fromLTRB(13, 9, 13, 9),
              decoration: BoxDecoration(
                color: p.surface,
                borderRadius: const BorderRadius.only(
                  topLeft: Radius.circular(19),
                  topRight: Radius.circular(19),
                  bottomRight: Radius.circular(19),
                  bottomLeft: Radius.circular(7),
                ),
              ),
              child: child,
            ),
          ),
        );
      },
    );
  }
}
