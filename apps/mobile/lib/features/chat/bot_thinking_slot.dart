import 'dart:async';
import 'dart:typed_data';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/state/models.dart';
import 'package:flutter/widgets.dart';

/// Desktop-parity bottom dynamic bot status row (`ChatTranscript.tsx:BotThinkingSlot`),
/// rendered at the bottom of the conversation thread right above the composer.
///
/// Shows the bot's animated avatar (or group workers + readers), a shimmering live
/// activity caption (`正在思考`, `正在搜索网络`, `正在执行命令`, ...), optional elapsed
/// minute badge, and a trailing chevron that opens the run log screen on tap.
class BotThinkingSlot extends StatefulWidget {
  const BotThinkingSlot({
    super.key,
    required this.text,
    this.bot,
    this.avatarBytesResolver,
    this.groupActivity,
    this.openLabel,
    this.onOpen,
  });

  final String text;
  final BotProfile? bot;
  final Uint8List? Function(String? avatarUrl)? avatarBytesResolver;
  final GroupChatActivityState? groupActivity;
  final String? openLabel;
  final VoidCallback? onOpen;

  @override
  State<BotThinkingSlot> createState() => _BotThinkingSlotState();
}

class _BotThinkingSlotState extends State<BotThinkingSlot> with SingleTickerProviderStateMixin {
  late final AnimationController _shimmer = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 2200),
  );
  Timer? _holdTimer;
  Timer? _clockTimer;
  Timer? _workerCycleTimer;
  late String _displayedText = widget.text;
  late DateTime _captionSince = DateTime.now();
  DateTime _now = DateTime.now();
  int _workerCycle = 0;

  bool get _isGroup => widget.groupActivity != null;
  Duration get _holdDuration => Duration(milliseconds: _isGroup ? 1200 : 800);

  @override
  void initState() {
    super.initState();
    _shimmer.repeat();
    if (!_isGroup) {
      _clockTimer = Timer.periodic(const Duration(seconds: 30), (_) {
        if (mounted) setState(() => _now = DateTime.now());
      });
    }
    _syncWorkerCycleTimer();
  }

  @override
  void didUpdateWidget(BotThinkingSlot oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.text != _displayedText) {
      _scheduleCaptionUpdate(widget.text);
    }
    if ((oldWidget.groupActivity?.workers.length ?? 0) != (widget.groupActivity?.workers.length ?? 0)) {
      _syncWorkerCycleTimer();
    }
  }

  void _syncWorkerCycleTimer() {
    _workerCycleTimer?.cancel();
    _workerCycleTimer = null;
    final count = widget.groupActivity?.workers.length ?? 0;
    if (count >= 2) {
      _workerCycleTimer = Timer.periodic(const Duration(seconds: 2), (_) {
        if (mounted) setState(() => _workerCycle++);
      });
    }
  }

  void _scheduleCaptionUpdate(String nextText) {
    _holdTimer?.cancel();
    final elapsed = DateTime.now().difference(_captionSince);
    final remaining = _holdDuration - elapsed;
    if (remaining <= Duration.zero) {
      setState(() {
        _displayedText = nextText;
        _captionSince = DateTime.now();
      });
      return;
    }
    _holdTimer = Timer(remaining, () {
      if (!mounted || widget.text == _displayedText) return;
      setState(() {
        _displayedText = widget.text;
        _captionSince = DateTime.now();
      });
    });
  }

  @override
  void dispose() {
    _holdTimer?.cancel();
    _clockTimer?.cancel();
    _workerCycleTimer?.cancel();
    _shimmer.dispose();
    super.dispose();
  }

  Widget _buildLeadingAvatar(BotProfile? targetBot, {double size = 22, bool active = true}) {
    final spec = targetBot?.avatar ?? const BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.round);
    final bytes = widget.avatarBytesResolver?.call(targetBot?.avatarUrl);
    return BotAvatar(
      spec: spec,
      size: size,
      active: active,
      imageBytes: bytes,
    );
  }

  Widget _buildGroupAvatars(GroupChatActivityState group) {
    final workers = group.workers;
    final readers = group.readers;
    final activeWorker = workers.isEmpty ? null : workers[_workerCycle % workers.length];
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        if (activeWorker != null) ...<Widget>[
          _buildLeadingAvatar(activeWorker, size: 22, active: true),
          const SizedBox(width: 8),
        ],
        if (readers.isNotEmpty) ...<Widget>[
          SizedBox(
            width: 18 + (readers.length - 1) * 14,
            height: 18,
            child: Stack(
              children: <Widget>[
                for (var i = 0; i < readers.length; i++)
                  Positioned(
                    left: i * 14.0,
                    top: 0,
                    child: Opacity(
                      opacity: 0.72,
                      child: _buildLeadingAvatar(readers[i], size: 18, active: false),
                    ),
                  ),
              ],
            ),
          ),
          const SizedBox(width: 8),
        ],
      ],
    );
  }

  Widget _buildShimmerCaption(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final isDark = theme.isDark;
    final reduceMotion = GlassQualityScope.reduceMotionOf(context);
    final baseColor = isDark ? const Color(0x66FCFCFC) : const Color(0x66141414);
    final highlightColor = isDark ? const Color(0xFFFCFCFC) : const Color(0xFF141414);
    final style = theme.typography.body.copyWith(
      fontSize: _isGroup ? 13 : 14,
      height: _isGroup ? 18 / 13 : 20 / 14,
      color: highlightColor,
    );

    final textWidget = Text(
      _displayedText,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: style,
    );

    if (reduceMotion) {
      return Text(
        _displayedText,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: style.copyWith(color: theme.palette.muted),
      );
    }

    return AnimatedBuilder(
      animation: _shimmer,
      child: textWidget,
      builder: (context, child) {
        // Sweep highlight band smoothly across the caption matching desktop `.bs-activity-shimmer`.
        final t = _shimmer.value;
        final beginX = 2.0 - t * 4.0;
        final endX = beginX + 2.0;
        return ShaderMask(
          blendMode: BlendMode.srcIn,
          shaderCallback: (bounds) => LinearGradient(
            begin: Alignment(beginX, 0),
            end: Alignment(endX, 0),
            colors: <Color>[baseColor, baseColor, highlightColor, baseColor, baseColor],
            stops: const <double>[0.0, 0.25, 0.55, 0.8, 1.0],
          ).createShader(bounds),
          child: child,
        );
      },
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final group = widget.groupActivity;
    final elapsed = _isGroup ? null : activityElapsedLabel(_captionSince, _now);

    final content = Row(
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        if (group != null)
          _buildGroupAvatars(group)
        else ...<Widget>[
          _buildLeadingAvatar(widget.bot, size: 22, active: true),
          const SizedBox(width: 8),
        ],
        Flexible(child: _buildShimmerCaption(context)),
        if (elapsed != null) ...<Widget>[
          const SizedBox(width: 6),
          Text(
            elapsed,
            style: theme.typography.caption.copyWith(fontSize: 12.5, color: p.muted),
          ),
        ],
        if (widget.onOpen != null) ...<Widget>[
          const SizedBox(width: 4),
          Icon(BotSeatIcons.chevronRight, size: 15, color: p.muted),
        ],
      ],
    );

    final semantic = widget.openLabel == null ? _displayedText : '$_displayedText · ${widget.openLabel}';

    return SizedBox(
      key: const ValueKey<String>('bot-thinking-slot'),
      height: 36,
      child: Align(
        alignment: Alignment.centerLeft,
        child: widget.onOpen != null
            ? Semantics(
                button: true,
                label: semantic,
                child: GestureDetector(
                  key: const ValueKey<String>('bot-thinking-open'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () {
                    playHaptic(HapticEffect.lightTap);
                    widget.onOpen!();
                  },
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 4, horizontal: 2),
                    child: content,
                  ),
                ),
              )
            : Semantics(
                liveRegion: true,
                label: _displayedText,
                child: content,
              ),
      ),
    );
  }
}
