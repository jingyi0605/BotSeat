import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

/// Shared status icon matching `06c-bot-run-log.html`, `06d-bot-run-detail.html`
/// and desktop `BotActivityLog.tsx` (`StatusGlyph`):
/// - running: green spinning arc
/// - queued: muted clock
/// - completed: green check
/// - failed / error: red circle alert
/// - cancelled / interrupted: muted circle slash
class ActivityStatusGlyph extends StatefulWidget {
  const ActivityStatusGlyph({
    super.key,
    required this.status,
    this.kind,
    this.size = 20,
  });

  final String status;
  final String? kind;
  final double size;

  @override
  State<ActivityStatusGlyph> createState() => _ActivityStatusGlyphState();
}

class _ActivityStatusGlyphState extends State<ActivityStatusGlyph> with SingleTickerProviderStateMixin {
  AnimationController? _spin;

  bool get _isRunning => widget.status == 'running';

  @override
  void initState() {
    super.initState();
    if (_isRunning) _ensureSpinner();
  }

  @override
  void didUpdateWidget(ActivityStatusGlyph oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_isRunning) {
      _ensureSpinner();
    } else {
      _spin?.stop();
    }
  }

  void _ensureSpinner() {
    _spin ??= AnimationController(vsync: this, duration: const Duration(milliseconds: 950));
    if (!_spin!.isAnimating) _spin!.repeat();
  }

  @override
  void dispose() {
    _spin?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final reduceMotion = GlassQualityScope.reduceMotionOf(context);
    if (_isRunning) {
      final ctrl = _spin;
      if (ctrl == null || reduceMotion) {
        return SizedBox.square(
          dimension: widget.size,
          child: CustomPaint(
            painter: _ActivityGlyphPainter(
              kind: _GlyphKind.running,
              color: p.okBright,
              trackColor: p.text.withValues(alpha: 0.14),
              angle: 0,
            ),
          ),
        );
      }
      return SizedBox.square(
        dimension: widget.size,
        child: AnimatedBuilder(
          animation: ctrl,
          builder: (_, __) => CustomPaint(
            painter: _ActivityGlyphPainter(
              kind: _GlyphKind.running,
              color: p.okBright,
              trackColor: p.text.withValues(alpha: 0.14),
              angle: ctrl.value * 2 * math.pi,
            ),
          ),
        ),
      );
    }

    if (widget.status == 'queued') {
      return SizedBox.square(
        dimension: widget.size,
        child: CustomPaint(painter: _ActivityGlyphPainter(kind: _GlyphKind.queued, color: p.muted)),
      );
    }
    if (widget.status == 'failed' || widget.kind == 'error') {
      return SizedBox.square(
        dimension: widget.size,
        child: CustomPaint(painter: _ActivityGlyphPainter(kind: _GlyphKind.failed, color: p.danger)),
      );
    }
    if (widget.status == 'cancelled' || widget.status == 'interrupted') {
      return SizedBox.square(
        dimension: widget.size,
        child: CustomPaint(painter: _ActivityGlyphPainter(kind: _GlyphKind.stopped, color: p.muted)),
      );
    }
    return SizedBox.square(
      dimension: widget.size,
      child: CustomPaint(painter: _ActivityGlyphPainter(kind: _GlyphKind.completed, color: p.ok)),
    );
  }
}

enum _GlyphKind { running, queued, completed, failed, stopped }

class _ActivityGlyphPainter extends CustomPainter {
  const _ActivityGlyphPainter({
    required this.kind,
    required this.color,
    this.trackColor,
    this.angle = 0,
  });

  final _GlyphKind kind;
  final Color color;
  final Color? trackColor;
  final double angle;

  @override
  void paint(Canvas canvas, Size size) {
    final s = size.shortestSide / 24.0;
    canvas.save();
    canvas.scale(s);
    Paint stroke(Color c, double w) => Paint()
      ..color = c
      ..style = PaintingStyle.stroke
      ..strokeWidth = w
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;

    switch (kind) {
      case _GlyphKind.running:
        canvas.drawCircle(const Offset(12, 12), 8.5, stroke(trackColor ?? color.withValues(alpha: 0.14), 2.4));
        canvas.drawArc(
          Rect.fromCircle(center: const Offset(12, 12), radius: 8.5),
          -math.pi / 2 + angle,
          math.pi / 2,
          false,
          stroke(color, 2.4),
        );
      case _GlyphKind.queued:
        final p = stroke(color, 2.0);
        canvas.drawCircle(const Offset(12, 12), 8.4, p);
        final hand = Path()
          ..moveTo(12, 7.5)
          ..lineTo(12, 12)
          ..lineTo(15, 13.8);
        canvas.drawPath(hand, p);
      case _GlyphKind.completed:
        final check = Path()
          ..moveTo(5.5, 12.5)
          ..lineTo(9.8, 16.8)
          ..lineTo(18.7, 7.6);
        canvas.drawPath(check, stroke(color, 2.3));
      case _GlyphKind.failed:
        final p = stroke(color, 2.0);
        canvas.drawCircle(const Offset(12, 12), 8.4, p);
        canvas.drawLine(const Offset(12, 7.6), const Offset(12, 12.8), p);
        canvas.drawCircle(const Offset(12, 16.2), 1.1, Paint()..color = color);
      case _GlyphKind.stopped:
        final p = stroke(color, 2.0);
        canvas.drawCircle(const Offset(12, 12), 8.4, p);
        canvas.drawLine(const Offset(6.2, 17.8), const Offset(17.8, 6.2), p);
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_ActivityGlyphPainter oldDelegate) =>
      oldDelegate.kind != kind ||
      oldDelegate.color != color ||
      oldDelegate.trackColor != trackColor ||
      oldDelegate.angle != angle;
}

/// `/bot/:id/runs/:runId` — Independent Run Detail page (`06d-bot-run-detail.html`),
/// mirroring desktop `BotActivityLog.tsx` (`TaskModal` + `OpDetail`).
class BotRunDetailScreen extends StatefulWidget {
  const BotRunDetailScreen({
    super.key,
    required this.botId,
    required this.runId,
    this.initialTask,
  });

  final String botId;
  final String runId;
  final ActivityRunRecord? initialTask;

  @override
  State<BotRunDetailScreen> createState() => _BotRunDetailScreenState();
}

class _BotRunDetailScreenState extends State<BotRunDetailScreen> {
  String? _selectedOpId;
  bool _loading = false;
  bool _loadFailed = false;
  bool _inFlight = false;
  Timer? _pollTimer;
  Timer? _clockTimer;
  bool? _lastTimerIsLiveMode;
  bool? _lastTimerTaskLive;
  DateTime _now = DateTime.now();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _loadDetail();
    });
  }

  @override
  void didUpdateWidget(BotRunDetailScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.runId != widget.runId) {
      _selectedOpId = null;
      _loadFailed = false;
      _resetTimers();
      _loadDetail();
    }
  }

  void _resetTimers() {
    _pollTimer?.cancel();
    _pollTimer = null;
    _clockTimer?.cancel();
    _clockTimer = null;
    _lastTimerIsLiveMode = null;
    _lastTimerTaskLive = null;
  }

  @override
  void dispose() {
    _resetTimers();
    super.dispose();
  }

  ActivityRunRecord? _resolveTask(AppController controller, ActivityRunDetail? detail) {
    if (detail?.task != null) return detail!.task;
    for (final r in controller.runLogsFor(widget.botId)) {
      if (r.id == widget.runId) return r;
    }
    return widget.initialTask;
  }

  void _ensureTimersSynced({required bool isLiveMode, required bool taskLive}) {
    if (_lastTimerIsLiveMode == isLiveMode && _lastTimerTaskLive == taskLive) return;
    _lastTimerIsLiveMode = isLiveMode;
    _lastTimerTaskLive = taskLive;

    _pollTimer?.cancel();
    _pollTimer = null;
    _clockTimer?.cancel();
    _clockTimer = null;

    if (taskLive) {
      _clockTimer = Timer.periodic(const Duration(seconds: 1), (_) {
        if (mounted) setState(() => _now = DateTime.now());
      });
      if (isLiveMode) {
        _pollTimer = Timer.periodic(const Duration(milliseconds: 1500), (_) {
          if (mounted) _loadDetail(silent: true);
        });
      }
    }
  }

  Future<void> _loadDetail({bool silent = false}) async {
    if (_inFlight || !mounted) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      _ensureDefaultSelection(controller.runDetailFor(widget.runId));
      return;
    }
    _inFlight = true;
    if (!silent && controller.runDetailFor(widget.runId) == null) {
      setState(() {
        _loading = true;
        _loadFailed = false;
      });
    }
    try {
      final fetched = await live.fetchActivityTaskDetail(widget.runId);
      if (!mounted) return;
      _ensureDefaultSelection(fetched ?? controller.runDetailFor(widget.runId));
      setState(() {
        _loading = false;
        _loadFailed = false;
      });
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _loadFailed = controller.runDetailFor(widget.runId) == null;
      });
    } finally {
      _inFlight = false;
    }
  }

  void _ensureDefaultSelection(ActivityRunDetail? detail) {
    final ops = (detail?.ops ?? const <ActivityRunOp>[]).where((op) => op.kind != 'agent_message').toList();
    if (ops.isEmpty) return;
    if (_selectedOpId != null && ops.any((op) => op.id == _selectedOpId)) return;
    final nextId = defaultActivityOpId(ops);
    if (nextId != _selectedOpId && mounted) {
      setState(() => _selectedOpId = nextId);
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final detail = controller.runDetailFor(widget.runId);
    final task = _resolveTask(controller, detail);
    final bot = controller.botById(task?.botId ?? widget.botId);
    final botName = bot?.name.resolve(s.locale) ?? s.tr('机器人', 'Bot');

    final ops =
        (detail?.ops ?? const <ActivityRunOp>[]).where((op) => op.kind != 'agent_message').toList(growable: false);

    // Resolve active selection synchronously so first frame matches defaultOpId (failed > running > last).
    final effectiveSelectedId =
        (_selectedOpId != null && ops.any((o) => o.id == _selectedOpId)) ? _selectedOpId : defaultActivityOpId(ops);
    final selectedOp = ops.where((o) => o.id == effectiveSelectedId).firstOrNull;

    final title = task != null ? activityRunDisplayTitle(task, s.locale) : s.tr('运行详情', 'Run Detail');
    final statusText = task != null ? activityStatusLabel(task.status).resolve(s.locale) : '';
    final timeText = task != null ? formatActivityClockTime(task.startedAt, s.locale, now: _now) : '';
    final metaParts = <String>[
      botName,
      if (statusText.isNotEmpty) statusText,
      if (timeText.isNotEmpty) timeText,
    ];
    final isLive = task != null && isActivityLive(task.status);
    _ensureTimersSynced(isLiveMode: controller.isLive, taskLive: isLive);

    return ShellPage(
      background: ShellBackground.plain,
      title: s.tr('运行详情', 'Run Detail'),
      extraTopPadding: 6,
      children: <Widget>[
        // Header block (`.dh`)
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.pagePaddingX),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Text(
                title,
                key: const ValueKey<String>('run-detail-title'),
                style: theme.typography.largeTitle.copyWith(fontSize: 20, letterSpacing: -0.4, height: 1.25),
              ),
              const SizedBox(height: 4),
              Text(
                metaParts.join(' · '),
                key: const ValueKey<String>('run-detail-meta'),
                style: theme.typography.secondary.copyWith(fontSize: 12.5, color: p.muted),
              ),
            ],
          ),
        ),

        // Steps section header (`步骤` + count)
        Padding(
          padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 14, BotSeatMetrics.pagePaddingX, 6),
          child: Row(
            children: <Widget>[
              Text(s.tr('步骤', 'Steps'), style: theme.typography.sectionHeader),
              const Spacer(),
              Text(
                '${ops.length}',
                key: const ValueKey<String>('run-detail-steps-count'),
                style: theme.typography.caption.copyWith(fontSize: 11, fontWeight: FontWeight.w500, color: p.faint),
              ),
            ],
          ),
        ),

        // Steps card
        Container(
          key: const ValueKey<String>('run-detail-steps-card'),
          margin: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          clipBehavior: Clip.antiAlias,
          decoration: _runCardDecoration(p),
          child: _loading && detail == null
              ? Padding(
                  padding: const EdgeInsets.symmetric(vertical: 22),
                  child: Center(
                    child: Text(s.tr('正在加载步骤…', 'Loading steps…'), style: theme.typography.secondary),
                  ),
                )
              : _loadFailed && detail == null
                  ? Padding(
                      padding: const EdgeInsets.all(16),
                      child: Column(
                        children: <Widget>[
                          Text(s.tr('无法加载运行步骤', 'Could not load steps'), style: theme.typography.secondary),
                          const SizedBox(height: 10),
                          PrimaryActionPill(
                            key: const ValueKey<String>('run-detail-retry'),
                            label: s.tr('重试', 'Retry'),
                            compact: true,
                            secondary: true,
                            onPressed: _loadDetail,
                          ),
                        ],
                      ),
                    )
                  : ops.isEmpty
                      ? Padding(
                          key: const ValueKey<String>('run-detail-no-steps'),
                          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 18),
                          child: Text(
                            isLive
                                ? s.tr('思考', 'Thinking')
                                : s.tr('这次任务没有调用工具，直接完成了回复。', 'No tools were used; the bot replied directly.'),
                            style: theme.typography.secondary.copyWith(fontSize: 13),
                          ),
                        )
                      : Column(
                          mainAxisSize: MainAxisSize.min,
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: <Widget>[
                            for (var i = 0; i < ops.length; i++) ...<Widget>[
                              if (i > 0) SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
                              _StepRow(
                                op: ops[i],
                                selected: ops[i].id == effectiveSelectedId,
                                now: _now,
                                onTap: () {
                                  playHaptic(HapticEffect.selection);
                                  setState(() => _selectedOpId = ops[i].id);
                                },
                              ),
                            ],
                            if (detail?.truncated == true) ...<Widget>[
                              SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
                              Padding(
                                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
                                child: Text(
                                  s.tr('步骤过多，仅显示最近部分。', 'Too many steps; only the most recent are shown.'),
                                  style: theme.typography.caption,
                                ),
                              ),
                            ],
                          ],
                        ),
        ),

        // Step Detail section (`步骤详情`)
        if (selectedOp != null || (task != null && task.status == 'failed' && task.detail.isNotEmpty)) ...<Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(BotSeatMetrics.pagePaddingX, 14, BotSeatMetrics.pagePaddingX, 6),
            child: Text(s.tr('步骤详情', 'Step Detail'), style: theme.typography.sectionHeader),
          ),
          Container(
            key: const ValueKey<String>('run-detail-op-panel'),
            margin: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
            padding: const EdgeInsets.fromLTRB(13, 13, 13, 14),
            decoration: _runCardDecoration(p),
            child: selectedOp != null
                ? _OpDetailPanel(
                    key: ValueKey<String>('op-detail-${selectedOp.id}'),
                    op: selectedOp,
                    botName: botName,
                    now: _now,
                  )
                : Text(
                    task!.detail,
                    style: theme.typography.body.copyWith(fontSize: 13, color: p.danger, height: 1.45),
                  ),
          ),
        ],
      ],
    );
  }
}

BoxDecoration _runCardDecoration(BotSeatPalette p) {
  return BoxDecoration(
    color: p.card,
    borderRadius: BorderRadius.circular(BotSeatMetrics.cardRadius),
    boxShadow: <BoxShadow>[
      BoxShadow(color: p.hairline, spreadRadius: 0.5),
      if (!p.isDark) ...const <BoxShadow>[
        BoxShadow(color: Color(0x06000000), blurRadius: 2, offset: Offset(0, 1)),
        BoxShadow(color: Color(0x09000000), blurRadius: 14, offset: Offset(0, 5)),
      ],
    ],
  );
}

class _StepRow extends StatelessWidget {
  const _StepRow({
    required this.op,
    required this.selected,
    required this.now,
    required this.onTap,
  });

  final ActivityRunOp op;
  final bool selected;
  final DateTime now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final label = activityOpLabel(op, s.locale);
    final duration = activityOpDurationSeconds(op, now);
    final kindLabel = op.kind == 'tool' ? s.tr('调用工具', 'Tool call') : null;
    final subParts = <String>[
      if (kindLabel != null && kindLabel != label) kindLabel,
      if ((op.repeatCount ?? 1) > 1) s.tr('${op.repeatCount} 次', '${op.repeatCount} times'),
      if (duration != null && duration > 0) formatActivityDuration(duration),
    ];
    final created = op.createdAt.toLocal();
    final timeStr = '${created.hour.toString().padLeft(2, '0')}:${created.minute.toString().padLeft(2, '0')}';

    return Semantics(
      button: true,
      selected: selected,
      label: label,
      child: GestureDetector(
        key: ValueKey<String>('bot-run-step-${op.id}'),
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: ColoredBox(
          color: selected ? p.surface : const Color(0x00000000),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
            child: Row(
              children: <Widget>[
                ActivityStatusGlyph(status: op.status, kind: op.kind),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Text(
                        label,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.body.copyWith(
                          fontSize: 13.5,
                          fontWeight: selected ? uiWeight(FontWeight.w700) : FontWeight.w500,
                        ),
                      ),
                      if (subParts.isNotEmpty) ...<Widget>[
                        const SizedBox(height: 1),
                        Text(
                          subParts.join(' · '),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.caption.copyWith(fontSize: 11),
                        ),
                      ],
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                Text(
                  timeStr,
                  style: theme.typography.caption.copyWith(
                    fontSize: 11,
                    fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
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

class _OpDetailPanel extends StatelessWidget {
  const _OpDetailPanel({
    super.key,
    required this.op,
    required this.botName,
    required this.now,
  });

  final ActivityRunOp op;
  final String botName;
  final DateTime now;

  StatusTone _statusTone() {
    if (op.isFailed) return StatusTone.overdue;
    if (op.status == 'completed') return StatusTone.success;
    if (op.status == 'running') return StatusTone.todo;
    return StatusTone.neutral;
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final label = activityOpLabel(op, s.locale);
    final duration = activityOpDurationSeconds(op, now);
    final kindLabel = op.kind == 'tool' ? s.tr('调用工具', 'Tool call') : null;
    final metaParts = <String>[
      botName,
      formatActivityClockTime(op.createdAt, s.locale, now: now),
      if (kindLabel != null) kindLabel,
      if (duration != null) formatActivityDuration(duration),
    ];

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        Row(
          children: <Widget>[
            Flexible(
              child: Text(
                label,
                key: const ValueKey<String>('op-detail-title'),
                style: theme.typography.pageTitle
                    .copyWith(fontSize: 16, fontWeight: uiWeight(FontWeight.w700), letterSpacing: -0.2),
              ),
            ),
            const SizedBox(width: 8),
            StatusPill(
              label: activityStatusLabel(op.status).resolve(s.locale),
              tone: _statusTone(),
            ),
          ],
        ),
        const SizedBox(height: 4),
        Text(
          metaParts.join(' · '),
          style: theme.typography.caption.copyWith(fontSize: 11.5, height: 1.5),
        ),
        if (op.toolName != null && op.toolName!.trim().isNotEmpty) ...<Widget>[
          const SizedBox(height: 9),
          Row(
            children: <Widget>[
              Text(s.tr('工具原名', 'Tool'), style: theme.typography.secondary.copyWith(fontSize: 12)),
              const SizedBox(width: 6),
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
                decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(4)),
                child: Text(
                  op.toolName!.trim(),
                  key: const ValueKey<String>('op-detail-tool-name'),
                  style: theme.typography.mono.copyWith(fontSize: 11.5, color: p.text2),
                ),
              ),
            ],
          ),
        ],
        if (op.detail.trim().isNotEmpty) ...<Widget>[
          const SizedBox(height: 9),
          Text(
            op.detail.trim(),
            key: const ValueKey<String>('op-detail-text'),
            style: theme.typography.body.copyWith(
              fontSize: 13,
              color: op.isFailed ? p.danger : p.text2,
              height: 1.45,
            ),
          ),
        ],
        if (op.kind == 'reasoning' && op.detail.trim().isEmpty && op.command == null && op.output == null) ...<Widget>[
          const SizedBox(height: 9),
          Text(
            '${(op.repeatCount ?? 1) > 1 ? '${s.tr('${op.repeatCount} 次', '${op.repeatCount} times')} · ' : ''}'
            '${s.tr('思考过程只记录耗时，不单独保存内容。', 'Thinking is shown as time only; no separate content is stored.')}',
            style: theme.typography.body.copyWith(fontSize: 13, color: p.text2, height: 1.45),
          ),
        ],
        if (op.input != null && op.input!.isNotEmpty)
          _FoldCodeBlock(
            blockKey: 'op-block-input',
            label: s.tr('输入', 'Input'),
            hideLabel: s.tr('收起输入', 'Hide input'),
            showLabel: s.tr('展开输入', 'Show input'),
            text: op.input!,
            truncated: op.inputTruncated,
          ),
        if (op.command != null && op.command!.isNotEmpty)
          _FoldCodeBlock(
            blockKey: 'op-block-command',
            label: s.tr('运行命令', 'Run command'),
            hideLabel: s.tr('收起输入', 'Hide input'),
            showLabel: s.tr('展开输入', 'Show input'),
            text: op.command!,
            truncated: op.commandTruncated,
          ),
        if (op.output != null && op.output!.isNotEmpty)
          _FoldCodeBlock(
            blockKey: 'op-block-output',
            label: op.isFailed ? s.tr('错误', 'Error') : s.tr('输出', 'Output'),
            hideLabel: s.tr('收起输出', 'Hide output'),
            showLabel: s.tr('展开输出', 'Show output'),
            text: op.output!,
            truncated: op.outputTruncated,
            danger: op.isFailed,
          ),
      ],
    );
  }
}

class _FoldCodeBlock extends StatefulWidget {
  const _FoldCodeBlock({
    required this.blockKey,
    required this.label,
    required this.hideLabel,
    required this.showLabel,
    required this.text,
    this.truncated = false,
    this.danger = false,
  });

  final String blockKey;
  final String label;
  final String hideLabel;
  final String showLabel;
  final String text;
  final bool truncated;
  final bool danger;

  @override
  State<_FoldCodeBlock> createState() => _FoldCodeBlockState();
}

class _FoldCodeBlockState extends State<_FoldCodeBlock> {
  bool _open = true;
  bool _copied = false;

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: widget.text));
    playHaptic(HapticEffect.lightTap);
    if (!mounted) return;
    setState(() => _copied = true);
    Future<void>.delayed(const Duration(milliseconds: 1200), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final boxBg = widget.danger ? p.danger.withValues(alpha: p.isDark ? 0.14 : 0.08) : p.surface;
    final textColor = widget.danger ? p.danger : p.text2;

    return Padding(
      key: ValueKey<String>(widget.blockKey),
      padding: const EdgeInsets.only(top: 11),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          GestureDetector(
            key: ValueKey<String>('${widget.blockKey}-toggle'),
            behavior: HitTestBehavior.opaque,
            onTap: () => setState(() => _open = !_open),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 2),
              child: Row(
                children: <Widget>[
                  Icon(
                    _open ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                    size: 14,
                    color: p.text2,
                  ),
                  const SizedBox(width: 4),
                  Text(
                    _open ? widget.hideLabel : widget.showLabel,
                    style: theme.typography.secondary
                        .copyWith(fontSize: 12, fontWeight: uiWeight(FontWeight.w600), color: p.text2),
                  ),
                ],
              ),
            ),
          ),
          if (_open) ...<Widget>[
            const SizedBox(height: 6),
            Container(
              decoration: BoxDecoration(color: boxBg, borderRadius: BorderRadius.circular(11)),
              padding: const EdgeInsets.fromLTRB(11, 7, 11, 10),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: <Widget>[
                  Row(
                    children: <Widget>[
                      Text(
                        widget.label,
                        style: theme.typography.caption.copyWith(
                          fontSize: 11,
                          fontWeight: uiWeight(FontWeight.w600),
                          color: widget.danger ? p.danger.withValues(alpha: 0.8) : p.muted,
                        ),
                      ),
                      const Spacer(),
                      GestureDetector(
                        key: ValueKey<String>('${widget.blockKey}-copy'),
                        behavior: HitTestBehavior.opaque,
                        onTap: _copy,
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
                          child: _copied
                              ? Text(
                                  s.tr('已复制', 'Copied'),
                                  style: theme.typography.caption.copyWith(fontSize: 11, color: p.ok),
                                )
                              : Icon(BotSeatIcons.copy, size: 14, color: p.muted),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 5),
                  Text(
                    widget.text,
                    style: theme.typography.mono.copyWith(fontSize: 11, height: 1.5, color: textColor),
                  ),
                  if (widget.truncated) ...<Widget>[
                    const SizedBox(height: 6),
                    Text(
                      s.tr('内容过长，仅显示前面部分。', 'Too long; only the beginning is shown.'),
                      style: theme.typography.caption.copyWith(fontSize: 10.5),
                    ),
                  ],
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}
