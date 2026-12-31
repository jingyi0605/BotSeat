import 'dart:async';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/error.dart' as ffi_err;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/live_computer_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// `/bot/:id/computer` — Cloud Computer remote observation & generation-fenced
/// takeover view (`Spec 014` §7.3–7.4, task 4.3).
///
/// Transport note: renders periodic PNG screen frames (`/screen/frame`),
/// dispatches generation-fenced X11 actions (`/screen/actions`), and requests
/// short-lived one-time VNC tickets (`/screen/vnc-ticket`, zero credentials in
/// URLs). Live interactive RFB WebSocket frame streaming is not yet wired.
///
/// Security invariants:
/// - Defaults to strictly read-only observation mode: taps/drags are dropped
///   without sending any remote input until an exclusive control lease is held.
/// - Releases any active takeover lease automatically in `dispose()`.
/// - Immediately falls back to read-only if control is preempted (`409`) or
///   disconnected, never replaying queued inputs.
class ComputerViewerScreen extends StatefulWidget {
  const ComputerViewerScreen({super.key, required this.botId});

  final String botId;

  /// Maps a tap inside a [BoxFit.contain] container to remote desktop `(x, y)`,
  /// returning `null` if the tap landed on letterbox padding outside the image.
  @visibleForTesting
  static ({int x, int y})? mapTapToRemote({
    required Offset localPosition,
    required Size containerSize,
    required int remoteWidth,
    required int remoteHeight,
  }) {
    if (containerSize.width <= 0 ||
        containerSize.height <= 0 ||
        remoteWidth <= 0 ||
        remoteHeight <= 0) {
      return null;
    }
    final fitted = applyBoxFit(
      BoxFit.contain,
      Size(remoteWidth.toDouble(), remoteHeight.toDouble()),
      containerSize,
    );
    final imageRect = Alignment.center.inscribe(
      fitted.destination,
      Offset.zero & containerSize,
    );
    if (!imageRect.contains(localPosition) ||
        imageRect.width <= 0 ||
        imageRect.height <= 0) {
      return null;
    }
    final nx = (localPosition.dx - imageRect.left) / imageRect.width;
    final ny = (localPosition.dy - imageRect.top) / imageRect.height;
    return (
      x: (nx * remoteWidth).round().clamp(0, remoteWidth - 1),
      y: (ny * remoteHeight).round().clamp(0, remoteHeight - 1),
    );
  }

  @override
  State<ComputerViewerScreen> createState() => _ComputerViewerScreenState();
}

class _ComputerViewerScreenState extends State<ComputerViewerScreen> with WidgetsBindingObserver {
  final TextEditingController _textInputCtrl = TextEditingController();
  final String _viewerControlId = 'mob-ctl-${DateTime.now().microsecondsSinceEpoch}';

  ComputerScreenStatus? _status;
  Uint8List? _frameBytes;
  VncTicketInfo? _ticket;
  bool _hasControl = false;
  int _generation = 0;
  bool _loading = false;
  bool _busy = false;
  String? _error;
  Timer? _frameTimer;
  bool _started = false;
  LiveBackendService? _liveRef;
  bool _isLiveRef = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final controller = AppScope.of(context);
    _isLiveRef = controller.isLive;
    _liveRef = LiveBackendService.maybeOf(controller);
    if (!_started) {
      _started = true;
      if (controller.isLive) {
        unawaited(_refreshAll());
        _startPolling();
      }
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state != AppLifecycleState.resumed) {
      _stopPolling();
    } else if (mounted && AppScope.of(context).isLive) {
      _startPolling();
    }
  }

  void _startPolling() {
    _stopPolling();
    _frameTimer = Timer.periodic(const Duration(milliseconds: 1200), (_) {
      unawaited(_fetchLatestFrame());
    });
  }

  void _stopPolling() {
    _frameTimer?.cancel();
    _frameTimer = null;
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _stopPolling();
    if (_hasControl && _isLiveRef && _liveRef != null) {
      unawaited(
        _liveRef!.computer
            .setTakeover(
              widget.botId,
              active: false,
              controlId: _viewerControlId,
            )
            .catchError((_) => ComputerScreenStatus(botId: widget.botId, state: 'released')),
      );
    }
    _textInputCtrl.dispose();
    super.dispose();
  }

  Future<void> _refreshAll() async {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final st = await live.computer.getScreenStatus(widget.botId);
      final frame = st.isReady ? await live.computer.fetchFrame(widget.botId) : null;
      if (!mounted) return;
      setState(() {
        _status = st;
        if (frame != null) _frameBytes = frame;
        if (_hasControl && (st.controlId != _viewerControlId || !st.humanTakeover)) {
          _hasControl = false;
        }
        _generation = st.controlGeneration;
        _loading = false;
      });
    } catch (err) {
      if (mounted) {
        setState(() {
          _loading = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  Future<void> _fetchLatestFrame() async {
    if (!mounted) return;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    final bytes = await live.computer.fetchFrame(widget.botId);
    if (mounted && bytes != null) {
      setState(() => _frameBytes = bytes);
    }
  }

  Future<void> _toggleTakeover() async {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      setState(() {
        _hasControl = !_hasControl;
        if (_hasControl) _generation += 1;
      });
      playHaptic(HapticEffect.mediumImpact);
      return;
    }
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    final wantControl = !_hasControl;
    try {
      final st = await live.computer.setTakeover(
        widget.botId,
        active: wantControl,
        controlId: _viewerControlId,
        controllerName: controller.user?.displayName ?? 'BotSeat Mobile',
      );
      VncTicketInfo? ticket;
      if (wantControl && st.isReady) {
        try {
          ticket = await live.computer.requestVncTicket(
            widget.botId,
            controlId: _viewerControlId,
            generation: st.controlGeneration,
          );
        } catch (_) {
          // Preview frame + generation-fenced actions still work even if VNC socket is unavailable.
        }
      }
      if (!mounted) {
        if (wantControl) {
          // Viewer disposed while takeover request was in flight: release lease immediately.
          unawaited(
            live.computer
                .setTakeover(
                  widget.botId,
                  active: false,
                  controlId: _viewerControlId,
                )
                .catchError((_) => ComputerScreenStatus(botId: widget.botId, state: 'released')),
          );
        }
        return;
      }
      setState(() {
        _status = st;
        _hasControl = wantControl;
        _generation = st.controlGeneration;
        _ticket = ticket;
        _busy = false;
      });
      playHaptic(wantControl ? HapticEffect.success : HapticEffect.selection);
    } catch (err) {
      if (mounted) {
        setState(() {
          _hasControl = false;
          _busy = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  Future<void> _togglePause() async {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final nextPaused = !(_status?.agentInputPaused ?? false);
    if (!controller.isLive || live == null) {
      setState(() {
        _status = ComputerScreenStatus(
          botId: widget.botId,
          state: 'ready',
          agentInputPaused: nextPaused,
          humanTakeover: _hasControl,
          controlGeneration: _generation,
        );
      });
      return;
    }
    setState(() => _busy = true);
    try {
      final st = await live.computer.setPaused(widget.botId, paused: nextPaused);
      if (mounted) {
        setState(() {
          _status = st;
          _busy = false;
        });
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  Future<void> _dispatchAction({
    required String action,
    int? x,
    int? y,
    String? key,
    String? text,
    String? app,
  }) async {
    // Strictly drop all remote input when in read-only observation mode!
    if (!_hasControl) return;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    try {
      await live.computer.sendAction(
        widget.botId,
        action: action,
        controlId: _viewerControlId,
        generation: _generation,
        x: x,
        y: y,
        key: key,
        text: text,
        app: app,
      );
      unawaited(_fetchLatestFrame());
    } catch (err) {
      final isLeaseLost = err is ffi_err.MobileError &&
          (err.httpStatus == 409 ||
              err.code.contains('stale') ||
              err.code.contains('required'));
      final msg = FfiSignInDelegate.formatMobileError(err);
      if (mounted) {
        setState(() {
          // Preempted / stale generation -> immediately drop back to read-only without replay.
          if (isLeaseLost || msg.contains('409') || msg.contains('stale') || msg.contains('required')) {
            _hasControl = false;
          }
          _error = msg;
        });
      }
    }
  }

  void _onScreenTap(TapUpDetails details, BoxConstraints box) {
    if (!_hasControl) return;
    final remoteW = _status?.width ?? 1280;
    final remoteH = _status?.height ?? 800;
    final mapped = ComputerViewerScreen.mapTapToRemote(
      localPosition: details.localPosition,
      containerSize: Size(box.maxWidth, box.maxHeight),
      remoteWidth: remoteW,
      remoteHeight: remoteH,
    );
    if (mapped == null) return;
    playHaptic(HapticEffect.lightTap);
    unawaited(_dispatchAction(action: 'click', x: mapped.x, y: mapped.y));
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final bot = controller.botById(widget.botId);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final paused = _status?.agentInputPaused ?? false;

    return ShellPage(
      key: const ValueKey<String>('computer-viewer-screen'),
      title: bot == null ? s.tr('云电脑', 'Cloud Computer') : '${s.text(bot.name)} · ${s.tr("云电脑", "Computer")}',
      trailing: <Widget>[
        GlassIconCapsuleButton(
          key: const ValueKey<String>('computer-refresh-btn'),
          icon: BotSeatIcons.refresh,
          semanticLabel: s.tr('刷新画面', 'Refresh screen'),
          onPressed: _refreshAll,
        ),
      ],
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
          child: Row(
            children: <Widget>[
              StatusPill(
                key: const ValueKey<String>('computer-mode-pill'),
                label: _hasControl
                    ? s.tr('接管控制中 (g$_generation)', 'Controlling (g$_generation)')
                    : s.tr('只读观察模式', 'Read-only observer'),
                tone: _hasControl ? StatusTone.pendingApproval : StatusTone.neutral,
              ),
              const SizedBox(width: 8),
              if (paused)
                StatusPill(label: s.tr('已暂停 Bot 输入', 'Bot paused'), tone: StatusTone.pendingDecision),
              const Spacer(),
              if (_ticket != null)
                Text(s.tr('VNC 票据就绪', 'VNC ticket ready'), style: theme.typography.caption.copyWith(color: p.ok)),
            ],
          ),
        ),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
            child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
          ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14),
          child: ClipRRect(
            borderRadius: BorderRadius.circular(18),
            child: Container(
              height: 240,
              decoration: BoxDecoration(
                color: const Color(0xFF101114),
                border: Border.all(color: _hasControl ? p.link : p.hairline, width: _hasControl ? 1.5 : 0.8),
                borderRadius: BorderRadius.circular(18),
              ),
              child: LayoutBuilder(
                builder: (context, constraints) => InteractiveViewer(
                  minScale: 1.0,
                  maxScale: 4.0,
                  child: GestureDetector(
                    key: const ValueKey<String>('computer-screen-canvas'),
                    behavior: HitTestBehavior.opaque,
                    onTapUp: (d) => _onScreenTap(d, constraints),
                    child: _frameBytes != null
                        ? Image.memory(
                            _frameBytes!,
                            fit: BoxFit.contain,
                            gaplessPlayback: true,
                          )
                        : Center(
                            child: Column(
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                Icon(BotSeatIcons.display, size: 34, color: p.faint),
                                const SizedBox(height: 8),
                                Text(
                                  _loading
                                      ? s.tr('正在连接云电脑画面…', 'Connecting to cloud computer…')
                                      : (_status?.state == 'provisioning'
                                          ? s.tr('云电脑正在启动中…', 'Provisioning virtual desktop…')
                                          : s.tr('双指缩放观察 · 点击下方接管控制', 'Pinch to zoom · tap below to take control')),
                                  style: theme.typography.caption.copyWith(color: p.faint),
                                ),
                              ],
                            ),
                          ),
                  ),
                ),
              ),
            ),
          ),
        ),
        if (controller.enterpriseEffectivePolicy != null &&
            (!controller.enterpriseEffectivePolicy!.allowComputerControl ||
                !controller.enterpriseEffectivePolicy!.allowComputerTakeover))
          ShellNotice(
            tone: NoticeTone.info,
            message: s.tr(
              '当前处于企业只读模式：策略禁止在移动端接管或操作云电脑键鼠。',
              'Read-only mode: enterprise policy prohibits remote takeover on mobile.',
            ),
          ),
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
          child: Row(
            children: <Widget>[
              Expanded(
                child: PrimaryActionPill(
                  key: const ValueKey<String>('computer-takeover-btn'),
                  label: _hasControl ? s.tr('释放控制（回只读）', 'Release Control') : s.tr('接管控制', 'Take Over Control'),
                  secondary: _hasControl,
                  expand: true,
                  onPressed: (_busy ||
                          (!_hasControl &&
                              controller.enterpriseEffectivePolicy != null &&
                              (!controller.enterpriseEffectivePolicy!.allowComputerControl ||
                                  !controller.enterpriseEffectivePolicy!.allowComputerTakeover)))
                      ? null
                      : _toggleTakeover,
                ),
              ),
              const SizedBox(width: 10),
              PrimaryActionPill(
                key: const ValueKey<String>('computer-pause-btn'),
                label: paused ? s.tr('恢复 Bot', 'Resume') : s.tr('暂停 Bot', 'Pause'),
                secondary: true,
                onPressed: _busy ? null : _togglePause,
              ),
            ],
          ),
        ),
        if (_hasControl)
          GroupedSection(
            key: const ValueKey<String>('computer-virtual-keyboard'),
            header: s.tr('虚拟键盘与快捷键', 'VIRTUAL KEYBOARD & SHORTCUTS'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 8),
                child: Row(
                  children: <Widget>[
                    Expanded(
                      child: ShellTextField(
                        fieldKey: const ValueKey<String>('computer-text-input'),
                        controller: _textInputCtrl,
                        placeholder: s.tr('输入要发送到云电脑的文本', 'Type text to send to desktop'),
                      ),
                    ),
                    Padding(
                      padding: const EdgeInsets.only(right: 12),
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('computer-send-text-btn'),
                        label: s.tr('发送', 'Send'),
                        onPressed: () {
                          final txt = _textInputCtrl.text;
                          if (txt.isEmpty) return;
                          _textInputCtrl.clear();
                          unawaited(_dispatchAction(action: 'type', text: txt));
                        },
                      ),
                    ),
                  ],
                ),
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 0, 12, 12),
                child: Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: <Widget>[
                    for (final entry in const <(String, String)>[
                      ('Return', 'Enter'),
                      ('Escape', 'Esc'),
                      ('Tab', 'Tab'),
                      ('BackSpace', 'Backspace'),
                    ])
                      ChipPill(
                        label: entry.$2,
                        selected: false,
                        onTap: () => unawaited(_dispatchAction(action: 'key', key: entry.$1)),
                      ),
                    ChipPill(
                      label: s.tr('打开终端', 'Terminal'),
                      selected: false,
                      onTap: () => unawaited(_dispatchAction(action: 'open_app', app: 'terminal')),
                    ),
                  ],
                ),
              ),
            ],
          ),
      ],
    );
  }
}
