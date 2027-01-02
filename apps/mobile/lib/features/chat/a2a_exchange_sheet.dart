import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../l10n/app_strings.dart';
import '../../state/app_state.dart';
import 'a2a_timeline.dart';
import 'chat_attachments.dart';
import 'markdown_view.dart';
import 'message_blocks.dart';
import 'rich_content_blocks.dart';

/// Resolves a desktop-parity [BotAvatarSpec] for a known [bot] or an unknown peer [fallbackName].
BotAvatarSpec _resolveBotAvatarSpec(BotProfile? bot, String fallbackName) {
  if (bot != null) return bot.avatar;
  return BotAvatarSpec.fromServer(fallbackName: fallbackName);
}

/// Understated inline row shown in the main chat timeline for one or more folded
/// bot-to-bot private messages, matching desktop `A2AActivityRow` in `ChatTranscript.tsx`.
class A2AActivityRow extends StatefulWidget {
  const A2AActivityRow({
    super.key,
    required this.count,
    required this.direction,
    required this.peerName,
    this.peerId,
    this.peer,
    this.peerImageBytes,
    this.onOpen,
  });

  final int count;
  final A2ADirection direction;
  final String peerName;
  final String? peerId;
  final BotProfile? peer;
  final Uint8List? peerImageBytes;
  final VoidCallback? onOpen;

  @override
  State<A2AActivityRow> createState() => _A2AActivityRowState();
}

class _A2AActivityRowState extends State<A2AActivityRow> {
  bool _pressed = false;

  void _handleTap() {
    final onOpen = widget.onOpen;
    if (onOpen == null) return;
    playHaptic(HapticEffect.lightTap);
    onOpen();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final isDark = theme.isDark;
    final s = S.of(context);

    final displayName = widget.peer?.name.resolve(s.locale) ??
        (widget.peerName.trim().isNotEmpty ? widget.peerName.trim() : s.tr('另一个智能体', 'another agent'));
    final leadText = widget.count == 1
        ? (widget.direction == A2ADirection.incoming
            ? s.tr('来自', 'Message from')
            : s.tr('已发消息给', 'Messaged'))
        : s.tr('与以下对象有 ${widget.count} 条消息：', '${widget.count} messages with');

    final mutedColor = isDark ? const Color(0xFF9A9A9A) : p.muted;
    final pressedBg = isDark ? const Color(0xFF1B1B1B) : const Color(0xFFEFEFEF);
    final restingBg = widget.onOpen != null
        ? (isDark ? const Color(0x14FFFFFF) : const Color(0x0D000000))
        : const Color(0x00000000);

    final pill = AnimatedContainer(
      duration: const Duration(milliseconds: 120),
      curve: Curves.easeOut,
      constraints: const BoxConstraints(minHeight: 24, maxWidth: 220),
      padding: const EdgeInsets.fromLTRB(4, 2, 8, 2),
      decoration: BoxDecoration(
        color: _pressed ? pressedBg : restingBg,
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          BotAvatar(
            spec: _resolveBotAvatarSpec(widget.peer, displayName),
            size: 16,
            imageBytes: widget.peerImageBytes,
          ),
          const SizedBox(width: 4),
          Flexible(
            child: Text(
              displayName,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(
                fontSize: 12,
                height: 1.35,
                color: mutedColor,
              ),
            ),
          ),
        ],
      ),
    );

    final row = Row(
      mainAxisSize: MainAxisSize.min,
      mainAxisAlignment: MainAxisAlignment.center,
      children: <Widget>[
        Flexible(
          child: Text(
            leadText,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: theme.typography.caption.copyWith(
              fontSize: 12,
              height: 1.35,
              color: mutedColor,
            ),
          ),
        ),
        const SizedBox(width: 6),
        pill,
      ],
    );

    final interactive = widget.onOpen != null
        ? Semantics(
            button: true,
            label: s.tr('打开与 $displayName 的 A2A 对话', 'Open A2A exchange with $displayName'),
            child: GestureDetector(
              key: ValueKey<String>('a2a-peer-pill-${widget.peerId ?? displayName}'),
              behavior: HitTestBehavior.opaque,
              onTapDown: (_) => setState(() => _pressed = true),
              onTapCancel: () => setState(() => _pressed = false),
              onTapUp: (_) => setState(() => _pressed = false),
              onTap: _handleTap,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                child: row,
              ),
            ),
          )
        : Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            child: row,
          );

    return Center(
      child: Padding(
        padding: const EdgeInsets.only(top: 4),
        child: interactive,
      ),
    );
  }
}

/// Full-pane read-only overlay displaying the bot-to-bot private exchange between
/// the active bot and one colleague bot, matching desktop `A2AExchangeSheet` in
/// `ChatTranscript.tsx` and `ChatView.tsx`.
class A2AExchangeSheet extends StatefulWidget {
  const A2AExchangeSheet({
    super.key,
    required this.selfName,
    required this.peerName,
    required this.messages,
    required this.controller,
    required this.formatIdleTimestamp,
    required this.onClose,
    this.selfBot,
    this.peerBot,
    this.closing = false,
    this.onExitCompleted,
    this.embeddedInShell = false,
    this.maxContentWidth = double.infinity,
    this.onOpenAttachment,
  });

  final BotProfile? selfBot;
  final String selfName;
  final BotProfile? peerBot;
  final String peerName;
  final List<ChatMessage> messages;
  final AppController controller;
  final String Function(DateTime dt, S s) formatIdleTimestamp;
  final VoidCallback onClose;
  final bool closing;
  final VoidCallback? onExitCompleted;
  final bool embeddedInShell;
  final double maxContentWidth;
  final Future<void> Function(ChatAttachmentItem tapped, Uint8List? bytes, List<ChatMessage> galleryMessages)?
      onOpenAttachment;

  @override
  State<A2AExchangeSheet> createState() => _A2AExchangeSheetState();
}

class _A2AExchangeSheetState extends State<A2AExchangeSheet> with SingleTickerProviderStateMixin {
  static const double _kAtBottomThreshold = 36;

  late final AnimationController _animController = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 300),
    reverseDuration: const Duration(milliseconds: 260),
  );
  final ScrollController _scrollController = ScrollController();

  bool _atBottom = true;
  bool _didInitialJump = false;

  @override
  void initState() {
    super.initState();
    _scrollController.addListener(_handleScroll);
    _animController.addStatusListener(_handleAnimationStatus);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final reduceMotion = GlassQualityScope.reduceMotionOf(context);
      if (reduceMotion) {
        _animController.value = widget.closing ? 0.0 : 1.0;
        if (widget.closing) widget.onExitCompleted?.call();
      } else {
        if (widget.closing) {
          _animController.reverse();
        } else {
          _animController.forward();
        }
      }
      _jumpToBottomImmediate();
    });
  }

  @override
  void didUpdateWidget(covariant A2AExchangeSheet oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.closing && !oldWidget.closing) {
      final reduceMotion = GlassQualityScope.reduceMotionOf(context);
      if (reduceMotion) {
        _animController.value = 0.0;
        widget.onExitCompleted?.call();
      } else {
        _animController.reverse();
      }
    } else if (!widget.closing && oldWidget.closing) {
      final reduceMotion = GlassQualityScope.reduceMotionOf(context);
      if (reduceMotion) {
        _animController.value = 1.0;
      } else {
        _animController.forward();
      }
      _atBottom = true;
      WidgetsBinding.instance.addPostFrameCallback((_) => _jumpToBottomImmediate());
    }

    final contentChanged = widget.messages.length != oldWidget.messages.length ||
        (widget.messages.isNotEmpty &&
            oldWidget.messages.isNotEmpty &&
            (widget.messages.last.id != oldWidget.messages.last.id ||
                widget.messages.last.text != oldWidget.messages.last.text));
    if (contentChanged && _atBottom) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _jumpToBottomImmediate());
    }
  }

  @override
  void dispose() {
    _animController.removeStatusListener(_handleAnimationStatus);
    _animController.dispose();
    _scrollController.removeListener(_handleScroll);
    _scrollController.dispose();
    super.dispose();
  }

  void _handleAnimationStatus(AnimationStatus status) {
    if (status == AnimationStatus.dismissed && widget.closing) {
      widget.onExitCompleted?.call();
    }
  }

  void _handleScroll() {
    if (!_scrollController.hasClients) return;
    final pos = _scrollController.position;
    _atBottom = (pos.maxScrollExtent - pos.pixels) <= _kAtBottomThreshold;
  }

  void _jumpToBottomImmediate() {
    if (!mounted || !_scrollController.hasClients) return;
    final target = _scrollController.position.maxScrollExtent;
    if (!_didInitialJump || (_scrollController.position.pixels - target).abs() > 1) {
      _scrollController.jumpTo(target);
      _didInitialJump = true;
      _atBottom = true;
    }
  }

  String _senderIdentityKey(ChatMessage msg) {
    final senderBotId = msg.data['senderBotId']?.toString().trim() ?? '';
    if (senderBotId.isNotEmpty) return 'bot:$senderBotId';
    final proj = a2aProjectionFor(msg);
    if (proj?.direction == A2ADirection.outgoing) return 'self:${widget.selfBot?.id ?? widget.selfName}';
    return 'peer:${widget.peerBot?.id ?? proj?.peerIdentity ?? widget.peerName}';
  }

  bool _sameExchangeRun(ChatMessage prev, ChatMessage next) {
    if (_senderIdentityKey(prev) != _senderIdentityKey(next)) return false;
    return !shouldShowIdleGapTimestamps(
      prev.data['createdAt']?.toString(),
      next.data['createdAt']?.toString(),
    );
  }

  MessageGroupPosition _exchangeGroupPosition(List<ChatMessage> messages, int index) {
    final withPrev = index > 0 && _sameExchangeRun(messages[index - 1], messages[index]);
    final withNext = index + 1 < messages.length && _sameExchangeRun(messages[index], messages[index + 1]);
    if (withPrev && withNext) return MessageGroupPosition.middle;
    if (withPrev) return MessageGroupPosition.last;
    if (withNext) return MessageGroupPosition.first;
    return MessageGroupPosition.single;
  }

  ({BotProfile? bot, String name}) _resolveSender(ChatMessage msg, S s) {
    final senderBotId = msg.data['senderBotId']?.toString().trim() ?? '';
    if (senderBotId.isNotEmpty) {
      final found = widget.controller.botById(senderBotId);
      if (found != null) return (bot: found, name: found.name.resolve(s.locale));
    }
    final proj = a2aProjectionFor(msg);
    final rawSenderName = msg.data['senderName']?.toString().trim() ?? '';
    if (proj?.direction == A2ADirection.outgoing) {
      return (
        bot: widget.selfBot,
        name: widget.selfBot?.name.resolve(s.locale) ?? (rawSenderName.isNotEmpty ? rawSenderName : widget.selfName),
      );
    }
    return (
      bot: widget.peerBot,
      name: widget.peerBot?.name.resolve(s.locale) ??
          (rawSenderName.isNotEmpty ? rawSenderName : (proj?.peerName ?? widget.peerName)),
    );
  }

  Widget _buildExchangeMessageRow(
    BuildContext context,
    ChatMessage msg,
    MessageGroupPosition groupPosition,
    S s,
  ) {
    final theme = BotSeatTheme.of(context);
    final sender = _resolveSender(msg, s);
    final startsGroup = groupPosition == MessageGroupPosition.single || groupPosition == MessageGroupPosition.first;

    final text = msg.text.resolve(s.locale);
    final attachments = ChatAttachmentItem.parseList(msg.data['attachments']);
    final caption = attachmentCaption(text, attachments);
    final rawPresentation = msg.data['presentation'];
    final hasPresentation = rawPresentation is Map;
    final hasBubbleContent = hasPresentation || caption.isNotEmpty;

    Widget buildBody(Widget? media) {
      final children = <Widget>[
        if (media != null) media,
        if (media != null && hasBubbleContent) const SizedBox(height: 8),
        if (hasPresentation)
          RichPresentationView(presentation: Map<String, dynamic>.from(rawPresentation))
        else if (caption.isNotEmpty)
          MarkdownView(data: caption, enableRichBlocks: true),
      ];
      return children.length == 1
          ? children.first
          : Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              mainAxisSize: MainAxisSize.min,
              children: children,
            );
    }

    final Widget content = attachments.isNotEmpty
        ? MessageAttachmentsBlock(
            attachments: attachments,
            role: ChatRole.assistant,
            onOpenAttachment: (att, bytes) {
              final handler = widget.onOpenAttachment;
              if (handler != null) {
                handler(att, bytes, widget.messages);
              }
            },
            renderBubble: hasBubbleContent ? buildBody : null,
          )
        : buildBody(null);

    final nameColor = a2aSenderColor(sender.bot?.avatar.robotColor, isDark: theme.isDark);

    return Column(
      key: ValueKey<String>('a2a-exchange-msg-${msg.id}'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        if (startsGroup)
          Padding(
            padding: const EdgeInsets.only(top: 8, bottom: 4),
            child: Row(
              key: ValueKey<String>('a2a-exchange-sender-${msg.id}'),
              crossAxisAlignment: CrossAxisAlignment.center,
              children: <Widget>[
                BotAvatar(
                  spec: _resolveBotAvatarSpec(sender.bot, sender.name),
                  size: 22,
                  imageBytes: widget.controller.avatarBytesFor(sender.bot?.avatarUrl),
                ),
                const SizedBox(width: 8),
                Flexible(
                  child: Text(
                    sender.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.caption.copyWith(
                      fontSize: 12,
                      height: 1.33,
                      fontWeight: FontWeight.w500,
                      color: nameColor,
                    ),
                  ),
                ),
              ],
            ),
          ),
        Padding(
          // Aligned with sender name start: 22px avatar + 8px gap = 30px (matches desktop).
          padding: const EdgeInsets.only(left: 30),
          child: content,
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final safe = MediaQuery.paddingOf(context);
    final topPad = widget.embeddedInShell ? 0.0 : safe.top;
    final bottomPad = math.max(14.0, safe.bottom + 10.0);
    final d = theme.density;

    final rows = <Widget>[];
    for (var i = 0; i < widget.messages.length; i++) {
      final msg = widget.messages[i];
      final prevCreatedAt = i > 0 ? widget.messages[i - 1].data['createdAt']?.toString() : null;
      final curCreatedAt = msg.data['createdAt']?.toString();
      if (shouldShowIdleGapTimestamps(prevCreatedAt, curCreatedAt)) {
        final dt = DateTime.tryParse(curCreatedAt ?? '');
        if (dt != null) {
          if (rows.isNotEmpty) rows.add(const SizedBox(height: 6));
          rows.add(ChatTimeDivider(label: widget.formatIdleTimestamp(dt, s)));
          rows.add(const SizedBox(height: 10));
        }
      }
      final groupPos = _exchangeGroupPosition(widget.messages, i);
      final continuesNext = i + 1 < widget.messages.length && _sameExchangeRun(msg, widget.messages[i + 1]);
      rows.add(_buildExchangeMessageRow(context, msg, groupPos, s));
      rows.add(SizedBox(height: continuesNext ? d.chatSameAuthorAssistantGap : d.chatMessageGap));
    }

    final headerPair = Row(
      children: <Widget>[
        BotAvatar(
          spec: _resolveBotAvatarSpec(widget.selfBot, widget.selfName),
          size: 18,
          imageBytes: widget.controller.avatarBytesFor(widget.selfBot?.avatarUrl),
        ),
        const SizedBox(width: 6),
        Flexible(
          child: Text(
            widget.selfName,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: theme.typography.secondary.copyWith(
              fontSize: 13.5,
              fontWeight: uiWeight(FontWeight.w600),
              color: p.text,
            ),
          ),
        ),
        const SizedBox(width: 8),
        Flexible(
          child: AnimatedBuilder(
            animation: _animController,
            builder: (context, child) {
              final t = Curves.easeOutCubic.transform(_animController.value.clamp(0.0, 1.0));
              return Opacity(
                opacity: t,
                child: Transform.translate(
                  offset: Offset(-6.0 * (1.0 - t), 0),
                  child: child,
                ),
              );
            },
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Icon(BotSeatIcons.swapHoriz, size: 15, color: p.muted),
                const SizedBox(width: 8),
                BotAvatar(
                  spec: _resolveBotAvatarSpec(widget.peerBot, widget.peerName),
                  size: 18,
                  imageBytes: widget.controller.avatarBytesFor(widget.peerBot?.avatarUrl),
                ),
                const SizedBox(width: 6),
                Flexible(
                  child: Text(
                    widget.peerName,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.secondary.copyWith(
                      fontSize: 13.5,
                      fontWeight: uiWeight(FontWeight.w600),
                      color: p.text,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ],
    );

    return Semantics(
      label: s.tr(
        '${widget.selfName} ↔ ${widget.peerName} 智能体交流',
        '${widget.selfName} ↔ ${widget.peerName} agent exchange',
      ),
      child: AnimatedBuilder(
        animation: _animController,
        builder: (context, child) {
          final t = Curves.easeOutCubic.transform(_animController.value.clamp(0.0, 1.0));
          return Opacity(
            opacity: t,
            child: Transform.translate(
              offset: Offset(0, 24.0 * (1.0 - t)),
              child: child,
            ),
          );
        },
        child: ColoredBox(
          key: const ValueKey<String>('a2a-exchange-sheet'),
          color: p.background,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Container(
                padding: EdgeInsets.fromLTRB(16, topPad, 16, 0),
                decoration: BoxDecoration(
                  color: p.background,
                  border: Border(bottom: BorderSide(color: p.hairline, width: 0.75)),
                ),
                child: SizedBox(
                  height: 46,
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: headerPair,
                  ),
                ),
              ),
              Expanded(
                child: LayoutBuilder(
                  builder: (context, constraints) {
                    final baseSide = BotSeatMetrics.pagePaddingX + 2;
                    final extraSide = widget.maxContentWidth.isFinite && constraints.maxWidth > widget.maxContentWidth
                        ? (constraints.maxWidth - widget.maxContentWidth) / 2
                        : 0.0;
                    final sidePad = baseSide + extraSide;
                    return ListView(
                      key: const ValueKey<String>('a2a-exchange-scroll'),
                      controller: _scrollController,
                      padding: EdgeInsets.fromLTRB(sidePad, 12, sidePad, 20),
                      children: rows,
                    );
                  },
                ),
              ),
              Container(
                padding: EdgeInsets.fromLTRB(20, 10, 20, bottomPad),
                decoration: BoxDecoration(
                  color: p.background,
                  border: Border(top: BorderSide(color: p.hairline, width: 0.75)),
                ),
                child: Wrap(
                  alignment: WrapAlignment.center,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: 10,
                  runSpacing: 6,
                  children: <Widget>[
                    Row(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Icon(BotSeatIcons.lock, size: 13.5, color: p.muted),
                        const SizedBox(width: 6),
                        Flexible(
                          child: Text(
                            s.tr('此聊天为只读', 'This chat is view-only'),
                            style: theme.typography.caption.copyWith(
                              fontSize: 12,
                              color: p.muted,
                            ),
                          ),
                        ),
                      ],
                    ),
                    GestureDetector(
                      key: const ValueKey<String>('a2a-exchange-close'),
                      behavior: HitTestBehavior.opaque,
                      onTap: () {
                        playHaptic(HapticEffect.lightTap);
                        widget.onClose();
                      },
                      child: Container(
                        height: 30,
                        padding: const EdgeInsets.symmetric(horizontal: 14),
                        decoration: BoxDecoration(
                          color: p.surface,
                          borderRadius: BorderRadius.circular(999),
                          border: Border.all(color: p.hairline, width: 0.75),
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            Text(
                              s.tr('关闭聊天', 'Close Chat'),
                              style: theme.typography.caption.copyWith(
                                fontSize: 12,
                                fontWeight: uiWeight(FontWeight.w500),
                                color: p.text,
                              ),
                            ),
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
      ),
    );
  }
}
