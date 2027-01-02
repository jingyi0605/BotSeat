import 'dart:math' as math;

import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../l10n/app_strings.dart';
import '../rich_media/media_models.dart';
import '../rich_media/media_widgets.dart';
import 'chat_state.dart';

/// Centered time stamp (mockup `.stamp`).
class ChatTimeDivider extends StatelessWidget {
  const ChatTimeDivider({super.key, required this.label});

  final String label;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.only(top: 2),
      child: Center(
          child: Text(label, style: theme.typography.caption.copyWith(fontSize: 11, color: theme.palette.faint))),
    );
  }
}

enum UserMessageStatus { sent, read, pending, sending, failed }

/// Position within a consecutive same-author message run (matching desktop `transcript.ts`).
enum MessageGroupPosition { single, first, middle, last }

/// Reply preview header placed above a bubble (matching desktop `.bs-message-reply-preview`).
class MessageReplyPreviewHeader extends StatelessWidget {
  const MessageReplyPreviewHeader({
    super.key,
    required this.excerpt,
    this.senderName,
    required this.alignRight,
  });

  final String excerpt;
  final String? senderName;
  final bool alignRight;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Align(
      alignment: alignRight ? Alignment.centerRight : Alignment.centerLeft,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(8, 0, 8, 3),
        child: ConstrainedBox(
          constraints: BoxConstraints(maxWidth: ResponsiveScope.of(context).richCardMaxWidth),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Icon(BotSeatIcons.reply, size: 12, color: p.muted),
              const SizedBox(width: 5),
              if (senderName != null && senderName!.isNotEmpty) ...<Widget>[
                Text(
                  senderName!,
                  style: theme.typography.caption.copyWith(
                    fontSize: 12,
                    fontWeight: FontWeight.w500,
                    color: p.muted,
                  ),
                ),
                const SizedBox(width: 5),
              ],
              Flexible(
                child: Text(
                  excerpt,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.caption.copyWith(fontSize: 12, color: p.muted),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Group chat sender header above the first message of a bot run (matching desktop `.bs-group-sender`).
class GroupBotSenderHeader extends StatelessWidget {
  const GroupBotSenderHeader({
    super.key,
    required this.name,
    this.avatar,
  });

  final String name;
  final Widget? avatar;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: const EdgeInsets.only(top: 6, bottom: 2),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          if (avatar != null) ...<Widget>[
            avatar!,
            const SizedBox(width: 8),
          ],
          Flexible(
            child: Text(
              name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: theme.typography.caption.copyWith(
                fontSize: 12,
                fontWeight: FontWeight.w500,
                color: p.text2,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// Right-aligned user bubble matching desktop `chat-transcript.css` and `attachments.css`:
/// uses the global accent color (`theme.accent.userBubble` / `userBubbleText`),
/// desktop bubble-group corner radii, optional combined [media] grid inside the
/// bubble above the caption, and subtle top specular sheen.
class UserMessageBubble extends StatelessWidget {
  const UserMessageBubble({
    super.key,
    required this.text,
    this.status = UserMessageStatus.sent,
    this.selected = false,
    this.groupPosition = MessageGroupPosition.single,
    this.media,
    this.quote,
    this.attachments = const <String>[],
    this.onRetry,
    this.onLongPress,
  });

  final String text;
  final UserMessageStatus status;
  final bool selected;
  final MessageGroupPosition groupPosition;
  final Widget? media;
  final QuotedReply? quote;
  final List<String> attachments;
  final VoidCallback? onRetry;
  final VoidCallback? onLongPress;

  BorderRadius _bubbleRadius() {
    const full = Radius.circular(19);
    const tail = Radius.circular(7);
    final topRight =
        (groupPosition == MessageGroupPosition.middle || groupPosition == MessageGroupPosition.last) ? tail : full;
    final bottomRight = (groupPosition == MessageGroupPosition.last) ? full : tail;
    return BorderRadius.only(
      topLeft: full,
      topRight: topRight,
      bottomLeft: full,
      bottomRight: bottomRight,
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final isDark = theme.isDark;
    final baseBg = theme.accent.userBubble;
    final bg = selected
        ? Color.lerp(baseBg, isDark ? const Color(0xFFFFFFFF) : const Color(0xFF000000), isDark ? 0.14 : 0.08)!
        : baseBg;
    final fg = theme.accent.userBubbleText;
    final sheenAlpha = theme.accent.accent == AccentColor.black ? (isDark ? 0.02 : 0.06) : (isDark ? 0.08 : 0.12);
    final hasMedia = media != null;

    final captionColumn = Column(
      crossAxisAlignment: hasMedia ? CrossAxisAlignment.end : CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        if (quote != null)
          Container(
            key: const ValueKey<String>('user-bubble-quote'),
            margin: const EdgeInsets.only(bottom: 6),
            padding: const EdgeInsets.only(left: 8),
            decoration: BoxDecoration(border: Border(left: BorderSide(color: fg.withValues(alpha: 0.45), width: 2.5))),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(quote!.author,
                    style: theme.typography.caption
                        .copyWith(color: fg.withValues(alpha: 0.8), fontWeight: uiWeight(FontWeight.w600))),
                Text(quote!.excerpt,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: theme.typography.caption.copyWith(color: fg.withValues(alpha: 0.7))),
              ],
            ),
          ),
        for (final a in attachments)
          Padding(
            padding: const EdgeInsets.only(bottom: 5),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Icon(BotSeatIcons.clip, size: 13, color: fg.withValues(alpha: 0.8)),
                const SizedBox(width: 4),
                Flexible(child: Text(a, style: theme.typography.secondary.copyWith(color: fg.withValues(alpha: 0.85)))),
              ],
            ),
          ),
        if (text.isNotEmpty)
          Text(
            text,
            style: theme.typography.body.copyWith(
              fontSize: 14.5,
              height: 1.44,
              letterSpacing: -0.1,
              color: fg,
            ),
          ),
      ],
    );

    final d = theme.density;
    final bubble = AnimatedContainer(
      duration: const Duration(milliseconds: 140),
      padding: hasMedia
          ? const EdgeInsets.all(4)
          : EdgeInsets.symmetric(horizontal: d.chatBubblePaddingH, vertical: d.chatBubblePaddingV),
      decoration: BoxDecoration(
        color: bg,
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[
            Color.alphaBlend(const Color(0xFFFFFFFF).withValues(alpha: sheenAlpha), bg),
            bg,
          ],
        ),
        borderRadius: _bubbleRadius(),
        boxShadow: isDark
            ? null
            : const <BoxShadow>[
                BoxShadow(color: Color(0x14000000), blurRadius: 8, offset: Offset(0, 2)),
              ],
      ),
      child: hasMedia
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.end,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                media!,
                if (text.isNotEmpty || quote != null || attachments.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(8, 6, 8, 4),
                    child: captionColumn,
                  ),
              ],
            )
          : captionColumn,
    );
    final statusRow = _statusLabel(context);
    return Align(
      alignment: Alignment.centerRight,
      child: FractionallySizedBox(
        widthFactor: 0.82,
        alignment: Alignment.centerRight,
        child: Align(
          alignment: Alignment.centerRight,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.end,
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              GestureDetector(onLongPress: onLongPress, child: bubble),
              if (statusRow != null) Padding(padding: const EdgeInsets.only(top: 3, right: 4), child: statusRow),
            ],
          ),
        ),
      ),
    );
  }

  Widget? _statusLabel(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final style = theme.typography.caption.copyWith(fontSize: 10.5);
    switch (status) {
      case UserMessageStatus.sent:
        return null;
      case UserMessageStatus.read:
        return Row(
          key: const ValueKey<String>('user-status-read'),
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Icon(BotSeatIcons.check, size: 11, color: p.muted),
            const SizedBox(width: 2),
            Text(context.tr('已读', 'Read'), style: style)
          ],
        );
      case UserMessageStatus.pending:
      case UserMessageStatus.sending:
        return Row(
          key: const ValueKey<String>('user-status-pending'),
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Icon(BotSeatIcons.clock, size: 11, color: p.muted),
            const SizedBox(width: 3),
            Text(
                status == UserMessageStatus.sending
                    ? context.tr('发送中…', 'Sending…')
                    : context.tr('等待网络 · 已存入发件箱', 'Waiting for network · in outbox'),
                style: style),
          ],
        );
      case UserMessageStatus.failed:
        return GestureDetector(
          key: const ValueKey<String>('user-status-failed'),
          behavior: HitTestBehavior.opaque,
          onTap: onRetry,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Icon(BotSeatIcons.info, size: 12, color: p.danger),
              const SizedBox(width: 3),
              Text(context.tr('发送失败 · 点按重试', 'Failed · tap to retry'), style: style.copyWith(color: p.danger)),
            ],
          ),
        );
    }
  }
}

/// Compact single-line tool call disclosure with favicon stack; expands to
/// show the tool detail.
class ToolCallRow extends StatefulWidget {
  const ToolCallRow({super.key, required this.summary, this.detail});

  final String summary;
  final String? detail;

  @override
  State<ToolCallRow> createState() => _ToolCallRowState();
}

class _ToolCallRowState extends State<ToolCallRow> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final detail =
        widget.detail ?? context.tr('来源：northstar.io、acme.com、orbit.dev', 'Sources: northstar.io, acme.com, orbit.dev');
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        GestureDetector(
          key: const ValueKey<String>('tool-call-row'),
          behavior: HitTestBehavior.opaque,
          onTap: () => setState(() => _open = !_open),
          child: SizedBox(
            height: 28,
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                const SizedBox(width: 4),
                SizedBox(
                  width: 34,
                  height: 14,
                  child: Stack(
                    children: <Widget>[
                      for (final (i, c)
                          in const <Color>[Color(0xFF7D8798), Color(0xFFB0855A), Color(0xFF5B8F7B)].indexed)
                        Positioned(
                          left: i * 11.0,
                          child: Container(
                            width: 14,
                            height: 14,
                            decoration: BoxDecoration(
                              color: c,
                              borderRadius: BorderRadius.circular(4),
                              border: Border.all(
                                  color: p.background, width: 1.5, strokeAlign: BorderSide.strokeAlignOutside),
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
                const SizedBox(width: 6),
                Flexible(
                    child: Text(widget.summary,
                        style: theme.typography.caption.copyWith(fontSize: 12),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis)),
                const SizedBox(width: 2),
                AnimatedRotation(
                  turns: _open ? 0.25 : 0,
                  duration: const Duration(milliseconds: 180),
                  child: Icon(BotSeatIcons.chevronRight, size: 14, color: p.muted),
                ),
              ],
            ),
          ),
        ),
        AnimatedSize(
          duration: const Duration(milliseconds: 200),
          curve: Curves.easeOutCubic,
          alignment: Alignment.topLeft,
          child: _open
              ? Container(
                  key: const ValueKey<String>('tool-call-detail'),
                  margin: const EdgeInsets.only(left: 4, top: 2),
                  padding: const EdgeInsets.all(9),
                  decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(10)),
                  child: Text(detail, style: theme.typography.mono.copyWith(fontSize: 11.5, color: p.text2)),
                )
              : const SizedBox(width: double.infinity),
        ),
      ],
    );
  }
}

/// Headline + body of a `Spec 016` presentation.
class PresentationHeadline extends StatelessWidget {
  const PresentationHeadline({super.key, required this.title, this.body});

  final String title;
  final String? body;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        Text(title, style: theme.typography.rowTitle.copyWith(fontSize: 14.5, fontWeight: uiWeight(FontWeight.w700))),
        if (body != null) ...<Widget>[
          const SizedBox(height: 6),
          Text(body!, style: theme.typography.body.copyWith(fontSize: 13.5, height: 1.45, color: theme.palette.text2)),
        ],
      ],
    );
  }
}

@immutable
class MetricItem {
  const MetricItem(this.value, this.label);
  final String value;
  final String label;
}

/// KPI cards grid (mockup `.metrics`, 3 columns).
class MetricCardsGrid extends StatelessWidget {
  const MetricCardsGrid({super.key, required this.items});

  final List<MetricItem> items;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final cols = math.min(3, math.max(1, items.length));
    final rows = <Widget>[];
    for (var r = 0; r < items.length; r += cols) {
      rows.add(Padding(
        padding: EdgeInsets.only(top: r == 0 ? 0 : 6),
        child: IntrinsicHeight(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              for (var c = 0; c < cols; c++) ...<Widget>[
                if (c > 0) const SizedBox(width: 6),
                Expanded(
                  child: r + c < items.length
                      ? Container(
                          key: ValueKey<String>('metric-card-${r + c}'),
                          padding: const EdgeInsets.fromLTRB(9, 7, 9, 7),
                          decoration: BoxDecoration(
                              color: p.card,
                              borderRadius: BorderRadius.circular(12),
                              boxShadow: <BoxShadow>[BoxShadow(color: p.hairline, spreadRadius: 0.5)]),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(items[r + c].value,
                                  style: theme.typography.statNumber.copyWith(
                                      fontSize: 15.5,
                                      letterSpacing: -0.35,
                                      fontFeatures: const <FontFeature>[FontFeature.tabularFigures()])),
                              const SizedBox(height: 1),
                              Text(items[r + c].label,
                                  style: theme.typography.caption.copyWith(fontSize: 10.5), maxLines: 2),
                            ],
                          ),
                        )
                      : const SizedBox.shrink(),
                ),
              ],
            ],
          ),
        ),
      ));
    }
    return Column(children: rows);
  }
}

@immutable
class ChartBar {
  const ChartBar(this.label, this.value, {this.highlight = false});
  final String label;
  final double value;
  final bool highlight;
}

/// Horizontal / vertical bar chart card drawn with a [CustomPainter].
class BarChartCard extends StatelessWidget {
  const BarChartCard(
      {super.key, required this.title, required this.bars, this.unit, this.vertical = false, this.valuePrefix = r'$'});

  final String title;
  final List<ChartBar> bars;
  final String? unit;
  final bool vertical;
  final String valuePrefix;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final labelStyle = theme.typography.caption.copyWith(fontSize: 11.5, color: p.text);
    final numStyle = theme.typography.caption
        .copyWith(fontSize: 11.5, fontFeatures: const <FontFeature>[FontFeature.tabularFigures()]);
    final maxV = bars.fold<double>(0, (m, b) => math.max(m, b.value));
    return Container(
      key: const ValueKey<String>('bar-chart-card'),
      padding: const EdgeInsets.fromLTRB(10, 9, 10, 8),
      decoration: BoxDecoration(
          color: p.card,
          borderRadius: BorderRadius.circular(12),
          boxShadow: <BoxShadow>[BoxShadow(color: p.hairline, spreadRadius: 0.5)]),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            children: <Widget>[
              Expanded(
                  child: Text(title,
                      style: theme.typography.caption
                          .copyWith(fontSize: 11.5, fontWeight: uiWeight(FontWeight.w600), color: p.text2))),
              if (unit != null)
                Text(unit!,
                    style: theme.typography.caption.copyWith(fontSize: 11.5, fontWeight: uiWeight(FontWeight.w600))),
            ],
          ),
          const SizedBox(height: 7),
          if (vertical)
            SizedBox(
              height: 110,
              child: CustomPaint(
                painter: BarChartPainter(
                    bars: bars, maxValue: maxV, primary: p.primary, dim: p.faint, track: p.surface, vertical: true),
                child: const SizedBox.expand(),
              ),
            )
          else
            for (final b in bars)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Row(
                  children: <Widget>[
                    SizedBox(
                        width: 64,
                        child: Text(b.label, style: labelStyle, maxLines: 1, overflow: TextOverflow.ellipsis)),
                    const SizedBox(width: 7),
                    Expanded(
                      child: SizedBox(
                        height: 8,
                        child: CustomPaint(
                          painter: BarChartPainter(
                              bars: <ChartBar>[b], maxValue: maxV, primary: p.primary, dim: p.faint, track: p.surface),
                        ),
                      ),
                    ),
                    const SizedBox(width: 7),
                    SizedBox(
                        width: 40,
                        child: Text('$valuePrefix${_fmt(b.value)}', textAlign: TextAlign.right, style: numStyle)),
                  ],
                ),
              ),
          if (vertical)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Row(
                children: <Widget>[
                  for (final b in bars)
                    Expanded(
                        child: Text('${b.label} ($valuePrefix${_fmt(b.value)})',
                            textAlign: TextAlign.center, style: theme.typography.caption.copyWith(fontSize: 10.5))),
                ],
              ),
            ),
        ],
      ),
    );
  }

  static String _fmt(double v) => v == v.roundToDouble() ? v.toInt().toString() : v.toStringAsFixed(1);
}

class BarChartPainter extends CustomPainter {
  BarChartPainter(
      {required this.bars,
      required this.maxValue,
      required this.primary,
      required this.dim,
      required this.track,
      this.vertical = false});

  final List<ChartBar> bars;
  final double maxValue;
  final Color primary;
  final Color dim;
  final Color track;
  final bool vertical;

  @override
  void paint(Canvas canvas, Size size) {
    if (bars.isEmpty || maxValue <= 0) return;
    if (!vertical) {
      final b = bars.first;
      final r = Radius.circular(size.height / 2);
      canvas.drawRRect(RRect.fromRectAndRadius(Offset.zero & size, r), Paint()..color = track);
      canvas.drawRRect(
        RRect.fromRectAndRadius(Rect.fromLTWH(0, 0, size.width * (b.value / maxValue), size.height), r),
        Paint()..color = b.highlight ? primary : dim,
      );
      return;
    }
    final slot = size.width / bars.length;
    final barW = slot * 0.62;
    for (var i = 0; i < bars.length; i++) {
      final b = bars[i];
      final h = size.height * (b.value / maxValue);
      final x = i * slot + (slot - barW) / 2;
      canvas.drawRRect(
        RRect.fromRectAndCorners(Rect.fromLTWH(x, size.height - h, barW, h),
            topLeft: const Radius.circular(4), topRight: const Radius.circular(4)),
        Paint()..color = b.highlight ? primary : dim,
      );
    }
    canvas.drawLine(
        Offset(0, size.height),
        Offset(size.width, size.height),
        Paint()
          ..color = track
          ..strokeWidth = 1);
  }

  @override
  bool shouldRepaint(BarChartPainter oldDelegate) =>
      oldDelegate.maxValue != maxValue ||
      oldDelegate.primary != primary ||
      oldDelegate.bars != bars ||
      oldDelegate.vertical != vertical;
}

/// `Spec 018` generated document attachment card. Tap → `/document-viewer`.
class AttachmentFileCard extends StatelessWidget {
  const AttachmentFileCard({super.key, required this.fileName, required this.meta, required this.kind, this.onTap});

  final String fileName;
  final String meta;
  final DocumentPreviewKind kind;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Semantics(
      button: true,
      label: fileName,
      child: GestureDetector(
        key: ValueKey<String>('attachment-card-$fileName'),
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
          decoration: BoxDecoration(
              color: p.card,
              borderRadius: BorderRadius.circular(13),
              boxShadow: <BoxShadow>[BoxShadow(color: p.hairline, spreadRadius: 0.5)]),
          child: Row(
            children: <Widget>[
              FileTypeIcon(kind: kind),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(fileName,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
                    Text(meta, maxLines: 1, overflow: TextOverflow.ellipsis, style: theme.typography.caption),
                  ],
                ),
              ),
              Icon(BotSeatIcons.chevronRight, size: 14, color: p.faint),
            ],
          ),
        ),
      ),
    );
  }
}

/// Image thumbnails row; tap opens `/media-viewer` at that index.
class ImageThumbnailStrip extends StatelessWidget {
  const ImageThumbnailStrip({super.key, required this.items, required this.onOpen, this.title});

  final List<MediaItem> items;
  final ValueChanged<int> onOpen;
  final String? title;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        if (title != null)
          Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: Text(title!, style: theme.typography.secondary.copyWith(color: theme.palette.text2))),
        Row(
          children: <Widget>[
            for (var i = 0; i < items.length; i++) ...<Widget>[
              if (i > 0) const SizedBox(width: 6),
              Expanded(
                child: GestureDetector(
                  key: ValueKey<String>('image-thumb-$i'),
                  onTap: () => onOpen(i),
                  child: AspectRatio(
                    aspectRatio: 1,
                    child: Hero(
                      tag: 'media-${items[i].id}',
                      child: MediaArtwork(item: items[i], borderRadius: BorderRadius.circular(12)),
                    ),
                  ),
                ),
              ),
            ],
          ],
        ),
      ],
    );
  }
}
