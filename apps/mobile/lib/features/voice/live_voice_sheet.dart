import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/bridge/voice.dart' as ffi_voice;
import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Opens the Liquid Glass Real-Time Voice sheet backed by Rust Core's native
/// `libopus` + lock-free SPSC C-ABI ring buffer (`botseat-voice.v1`).
/// Flutter/Dart consumes ONLY low-frequency state, RMS energy, and transcripts
/// — zero PCM audio bytes cross the Dart bridge (`Spec 014` §7.1–7.2).
Future<void> showLiveVoiceSheet(
  BuildContext context, {
  required String conversationId,
  required List<String> initialBotIds,
}) {
  return showLiquidGlassSheet<void>(
    context: context,
    detents: const <double>[0.78, 0.94],
    builder: (sheetCtx) => LiveVoiceSheet(
      conversationId: conversationId,
      initialBotIds: initialBotIds,
    ),
  );
}

typedef VoiceControlActionInvoker = Future<void> Function(String action, int? valueU32);

class LiveVoiceSheet extends StatefulWidget {
  const LiveVoiceSheet({
    super.key,
    required this.conversationId,
    required this.initialBotIds,
    this.initialSessionIdForTest,
    this.controlActionOverride,
  });

  final String conversationId;
  final List<String> initialBotIds;

  /// Test seam: starts the sheet in an active session state without opening real FFI audio.
  final String? initialSessionIdForTest;

  /// Test seam: intercepts Rust `voiceControlAction` calls for widget verification.
  final VoiceControlActionInvoker? controlActionOverride;

  @override
  State<LiveVoiceSheet> createState() => _LiveVoiceSheetState();
}

class _LiveVoiceSheetState extends State<LiveVoiceSheet> with WidgetsBindingObserver {
  static const List<int> _vadPresetsMs = <int>[500, 900, 1500, 2500];

  late final Set<String> _selectedBots = widget.initialBotIds.take(6).toSet();
  String _inputMode = 'open_mic';
  int _endSilenceMs = 900;
  bool _muted = false;
  bool _pttPressed = false;
  bool _starting = false;
  late String? _sessionId = widget.initialSessionIdForTest;
  bool _nativeOpus = false;
  late String _voiceState = widget.initialSessionIdForTest != null ? 'listening' : 'idle';
  double _rms = 0.0;
  String? _transcript;
  String? _error;
  StreamSubscription<ffi_voice.LiveVoiceEvent>? _sub;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (_sessionId == null) return;
    if (state == AppLifecycleState.paused || state == AppLifecycleState.inactive) {
      unawaited(ffi.voiceNotifyAudioInterruption(kind: 'began'));
    } else if (state == AppLifecycleState.resumed) {
      unawaited(ffi.voiceNotifyAudioInterruption(kind: 'ended_resume'));
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    unawaited(_sub?.cancel());
    final sid = _sessionId;
    if (sid != null && widget.initialSessionIdForTest == null) {
      unawaited(ffi.voiceStopSession(sessionId: sid));
    }
    super.dispose();
  }

  Future<void> _startSession(AppController controller) async {
    if (_starting || _sessionId != null) return;
    if (!controller.isLive) {
      setState(() {
        _sessionId = 'preview-voice-session';
        _voiceState = 'listening';
        _nativeOpus = true;
        _rms = 0.25;
      });
      playHaptic(HapticEffect.voicePulse);
      return;
    }

    setState(() {
      _starting = true;
      _error = null;
    });
    try {
      await _sub?.cancel();
      _sub = ffi.subscribeLiveVoice().listen(
        (ev) {
          if (!mounted) return;
          setState(() {
            _voiceState = ev.state;
            _rms = math.max(ev.uplinkRms, ev.downlinkRms).clamp(0.0, 1.0);
            if (ev.transcriptText != null && ev.transcriptText!.isNotEmpty) {
              _transcript = ev.transcriptText;
            }
            if (ev.errorMessage != null && ev.errorMessage!.isNotEmpty) {
              _error = ev.errorMessage;
            }
            if (ev.state == 'ended' || ev.state == 'error') {
              _sessionId = null;
            }
          });
        },
        onError: (Object err) {
          if (mounted) setState(() => _error = err.toString());
        },
      );

      final handle = await ffi.voiceStartSession(
        req: ffi_voice.StartLiveVoiceRequest(
          conversationId: widget.conversationId,
          botIds: _selectedBots.toList(),
          inputMode: _inputMode,
          endSilenceMs: _endSilenceMs,
        ),
      );
      if (!mounted) return;
      setState(() {
        _sessionId = handle.sessionId;
        _nativeOpus = handle.nativeLibopus;
        _voiceState = 'connecting';
        _starting = false;
      });
      playHaptic(HapticEffect.voicePulse);
    } catch (err) {
      if (mounted) {
        setState(() {
          _starting = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  Future<void> _stopSession(AppController controller) async {
    final sid = _sessionId;
    if (sid == null) return;
    setState(() {
      _sessionId = null;
      _voiceState = 'idle';
      _rms = 0.0;
    });
    await _sub?.cancel();
    _sub = null;
    if (controller.isLive) {
      try {
        await ffi.voiceStopSession(sessionId: sid);
      } catch (_) {}
    }
    playHaptic(HapticEffect.selection);
  }

  Future<void> _sendControl(AppController controller, String action, {int? valueU32}) async {
    if (_sessionId == null) return;
    if (widget.controlActionOverride != null) {
      try {
        await widget.controlActionOverride!(action, valueU32);
      } catch (err) {
        if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
      }
      return;
    }
    if (!controller.isLive) return;
    try {
      await ffi.voiceControlAction(action: action, valueU32: valueU32);
    } catch (err) {
      if (mounted) setState(() => _error = FfiSignInDelegate.formatMobileError(err));
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final active = _sessionId != null;
    final haloSize = 96.0 + (_rms * 34.0);

    return ShellSheetBody(
      key: const ValueKey<String>('live-voice-sheet'),
      title: s.tr('实时语音对话', 'Live Voice'),
      subtitle: active
          ? s.tr(
              'Opus 48k/24k · ${_nativeOpus ? "原生 libopus" : "待链接 libopus"} · $_voiceState',
              'Opus 48k/24k · ${_nativeOpus ? "Native libopus" : "libopus pending"} · $_voiceState',
            )
          : s.tr('低延迟全双工语音（Rust Core 环形缓冲直连）', 'Low-latency full-duplex Opus via Rust Core'),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('live-voice-toggle-btn'),
          label: active
              ? s.tr('结束通话', 'End Call')
              : (_starting ? s.tr('正在建立语音会话…', 'Starting voice session…') : s.tr('开始实时语音', 'Start Live Voice')),
          secondary: active,
          expand: true,
          onPressed: _starting ? null : () => active ? _stopSession(controller) : _startSession(controller),
        ),
      ],
      children: <Widget>[
        Center(
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 16),
            child: AnimatedContainer(
              duration: const Duration(milliseconds: 120),
              width: haloSize,
              height: haloSize,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: active ? p.link.withValues(alpha: 0.16) : p.surface,
                border: Border.all(
                  color: active ? p.link : p.hairline,
                  width: active ? 2.0 : 1.0,
                ),
              ),
              child: Icon(
                _muted ? BotSeatIcons.bellOff : BotSeatIcons.wave,
                size: 34,
                color: active ? p.link : p.muted,
              ),
            ),
          ),
        ),
        if (_transcript != null && _transcript!.isNotEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 10),
            child: Text(_transcript!, style: theme.typography.body, textAlign: TextAlign.center),
          ),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 10),
            child: Text(_error!, style: theme.typography.caption.copyWith(color: p.danger), textAlign: TextAlign.center),
          ),
        if (active)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 10),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: PrimaryActionPill(
                    key: const ValueKey<String>('live-voice-mute-btn'),
                    label: _muted ? s.tr('取消静音', 'Unmute') : s.tr('静音', 'Mute'),
                    secondary: true,
                    expand: true,
                    onPressed: () {
                      setState(() => _muted = !_muted);
                      unawaited(_sendControl(controller, _muted ? 'mute' : 'unmute'));
                    },
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: PrimaryActionPill(
                    key: const ValueKey<String>('live-voice-barge-in-btn'),
                    label: s.tr('立即打断', 'Barge In'),
                    secondary: true,
                    expand: true,
                    onPressed: () {
                      playHaptic(HapticEffect.voicePulse);
                      unawaited(_sendControl(controller, 'barge_in'));
                    },
                  ),
                ),
              ],
            ),
          ),
        if (active && _inputMode == 'push_to_talk')
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 10),
            child: GestureDetector(
              key: const ValueKey<String>('live-voice-ptt-btn'),
              onTapDown: (_) {
                setState(() => _pttPressed = true);
                playHaptic(HapticEffect.voicePulse);
                unawaited(_sendControl(controller, 'ptt_start'));
              },
              onTapUp: (_) {
                setState(() => _pttPressed = false);
                unawaited(_sendControl(controller, 'ptt_end'));
              },
              onTapCancel: () {
                setState(() => _pttPressed = false);
                unawaited(_sendControl(controller, 'ptt_end'));
              },
              child: Container(
                height: 48,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: _pttPressed ? p.link : p.surface,
                  borderRadius: BorderRadius.circular(999),
                  border: Border.all(color: p.link),
                ),
                child: Text(
                  _pttPressed ? s.tr('松开发送…', 'Release to send…') : s.tr('按住说话 (PTT)', 'Hold to Talk (PTT)'),
                  style: theme.typography.button.copyWith(color: _pttPressed ? const Color(0xFFFFFFFF) : p.link),
                ),
              ),
            ),
          ),
        GroupedSection(
          header: s.tr('收音模式与尾静音', 'INPUT MODE & VAD TAIL SILENCE'),
          footer: active
              ? s.tr(
                  '通话中可实时切换开放麦 / PTT；尾静音时长仅在开播前配置（协议不支持通话中动态修改）。',
                  'Open / PTT switches live mid-call; VAD tail silence is locked during an active call and applies to the next session.',
                )
              : null,
          children: <Widget>[
            GroupedRow(
              title: s.tr('输入方式', 'Input mode'),
              trailing: SizedBox(
                width: 172,
                child: GlassSegmentedControl<String>(
                  key: const ValueKey<String>('voice-input-mode-seg'),
                  selected: _inputMode,
                  segments: <GlassSegment<String>>[
                    GlassSegment<String>(value: 'open_mic', label: s.tr('开放麦', 'Open')),
                    GlassSegment<String>(value: 'push_to_talk', label: 'PTT'),
                  ],
                  onChanged: (v) {
                    if (v == _inputMode) return;
                    setState(() => _inputMode = v);
                    if (active) {
                      unawaited(
                        _sendControl(
                          controller,
                          v == 'push_to_talk' ? 'input_mode_hold' : 'input_mode_open',
                        ),
                      );
                    }
                  },
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 12, 12),
              child: Opacity(
                opacity: active ? 0.45 : 1.0,
                child: Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: <Widget>[
                    for (final ms in _vadPresetsMs)
                      ChipPill(
                        key: ValueKey<String>('voice-vad-$ms'),
                        label: '${ms}ms',
                        selected: _endSilenceMs == ms,
                        onTap: active ? null : () => setState(() => _endSilenceMs = ms),
                      ),
                  ],
                ),
              ),
            ),
          ],
        ),
        if (controller.bots.length > 1)
          GroupedSection(
            header: s.tr('参与语音的机器人（最多 6 个）', 'VOICE PARTICIPANTS (MAX 6)'),
            children: <Widget>[
              for (final b in controller.bots.take(8))
                GroupedRow(
                  leading: BotAvatar(spec: b.avatar, size: 28),
                  title: s.text(b.name),
                  trailing: CapsuleToggle(
                    value: _selectedBots.contains(b.id),
                    onChanged: active
                        ? null
                        : (v) => setState(() {
                              if (v && _selectedBots.length < 6) {
                                _selectedBots.add(b.id);
                              } else if (!v && _selectedBots.length > 1) {
                                _selectedBots.remove(b.id);
                              }
                            }),
                  ),
                ),
            ],
          ),
      ],
    );
  }
}
