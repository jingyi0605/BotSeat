import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/live/live_push_and_share_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// `/share` — Liquid Glass system share target picker (Spec 014 §8.4, task 5.2).
///
/// Accepts shared text, links, and multi-file attachments from Android
/// `ACTION_SEND`/`ACTION_SEND_MULTIPLE` or the lightweight iOS Share Extension
/// (App Group staging) and sends them to any selected Bot or group conversation.
class ShareTargetScreen extends StatefulWidget {
  const ShareTargetScreen({super.key, this.initialPayload});

  final SharedPayload? initialPayload;

  @override
  State<ShareTargetScreen> createState() => _ShareTargetScreenState();
}

class _ShareTargetScreenState extends State<ShareTargetScreen> {
  final TextEditingController _noteCtrl = TextEditingController();
  SharedPayload? _payload;
  String? _selectedChannelId;
  bool _sending = false;
  bool _sent = false;
  bool _discarded = false;
  String? _error;
  bool _loadedNative = false;
  LiveBackendService? _liveRef;

  @override
  void initState() {
    super.initState();
    _payload = widget.initialPayload;
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final controller = AppScope.of(context);
    _liveRef = LiveBackendService.maybeOf(controller);
    if (_selectedChannelId == null && controller.conversations.isNotEmpty) {
      _selectedChannelId = controller.conversations.first.id;
    }
    if (!_loadedNative && _payload == null) {
      _loadedNative = true;
      final live = _liveRef;
      if (live != null) {
        unawaited(live.pushAndShare.fetchPendingSharePayload().then((pending) {
          if (mounted && pending != null) {
            setState(() => _payload = pending);
          }
        }));
      }
    }
  }

  @override
  void dispose() {
    // If the user backed out without sending or discarding, remember the dismissal
    // for this session so app resume does not endlessly re-push `/share` while
    // still preserving any staged files on disk (including after a failed send).
    if (!_sent && !_discarded && _payload != null && !_payload!.isEmpty) {
      _liveRef?.pushAndShare.markShareDismissed(_payload);
    }
    _noteCtrl.dispose();
    super.dispose();
  }

  Future<void> _discard(AppController controller) async {
    if (_sending) return;
    _discarded = true;
    final live = _liveRef ?? LiveBackendService.maybeOf(controller);
    await live?.pushAndShare.discardPendingShare();
    if (!mounted) return;
    setState(() {
      _payload = null;
      _error = null;
    });
    playHaptic(HapticEffect.selection);
    final nav = Navigator.of(context);
    if (nav.canPop()) {
      nav.pop();
    } else {
      nav.pushReplacementNamed(AppRoutes.directory);
    }
  }

  Future<void> _send(AppController controller) async {
    final targetId = _selectedChannelId;
    if (targetId == null || targetId.isEmpty || _sending) return;
    final payload = _payload ?? const SharedPayload();
    final composed = payload.toComposedMessage(extraNote: _noteCtrl.text);
    if (composed.trim().isEmpty && payload.files.isEmpty) return;

    setState(() {
      _sending = true;
      _error = null;
    });
    final live = LiveBackendService.maybeOf(controller);
    try {
      if (controller.isLive && live != null) {
        await live.pushAndShare.deliverSharedPayload(
          channelId: targetId,
          payload: payload,
          extraNote: _noteCtrl.text,
          defaultSend: ({required channelId, required text, required attachmentRefs}) async {
            final entry = await live.sendLiveMessage(
              channelId: channelId,
              text: text,
              attachmentRefs: attachmentRefs,
              rethrowOnError: true,
            );
            if (entry == null) {
              throw StateError('Failed to send shared message');
            }
          },
        );
      } else {
        final fallbackText = composed.trim().isNotEmpty
            ? composed
            : payload.files.map((f) => f.name).join(', ');
        controller.sendMessage(targetId, fallbackText);
      }
      if (!mounted) return;
      _sent = true;
      playHaptic(HapticEffect.success);
      Navigator.of(context).pushReplacementNamed(AppRoutes.chatPath(targetId));
    } catch (err) {
      if (mounted) {
        setState(() {
          _sending = false;
          _error = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final payload = _payload;

    return ShellPage(
      key: const ValueKey<String>('share-target-screen'),
      title: s.tr('分享到 BotSeat', 'Share to BotSeat'),
      bottomBarHeight: 54,
      bottomBar: FloatingBottomCapsuleBar(
        height: 54,
        children: <Widget>[
          PrimaryActionPill(
            key: const ValueKey<String>('share-discard-btn'),
            label: s.tr('放弃', 'Discard'),
            secondary: true,
            onPressed: _sending ? null : () => _discard(controller),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: PrimaryActionPill(
              key: const ValueKey<String>('share-send-btn'),
              label: _sending ? s.tr('正在发送…', 'Sending…') : s.tr('发送到选中会话', 'Send to Conversation'),
              expand: true,
              onPressed: _sending || _selectedChannelId == null ? null : () => _send(controller),
            ),
          ),
        ],
      ),
      children: <Widget>[
        GroupedSection(
          header: s.tr('分享内容', 'SHARED CONTENT'),
          children: <Widget>[
            if (payload == null || payload.isEmpty)
              GroupedRow(
                title: s.tr('暂无待投放分享内容', 'No pending shared content'),
                subtitle: s.tr('可在浏览器或相册中选择「分享 → BotSeat」，或下方直接输入附言发送。',
                    'Share from any browser or gallery, or type a note below.'),
              )
            else ...<Widget>[
              if (payload.text.trim().isNotEmpty)
                GroupedRow(
                  icon: BotSeatIcons.doc,
                  title: s.tr('文本内容', 'Text'),
                  subtitle: payload.text.trim(),
                ),
              if (payload.url != null && payload.url!.trim().isNotEmpty)
                GroupedRow(
                  icon: BotSeatIcons.globe,
                  title: s.tr('链接', 'Link'),
                  subtitle: payload.url!.trim(),
                ),
              for (final file in payload.files)
                GroupedRow(
                  icon: BotSeatIcons.clip,
                  title: file.name,
                  subtitle: '${file.mimeType} · ${file.byteSize} B',
                ),
            ],
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: ShellTextField(
                fieldKey: const ValueKey<String>('share-note-input'),
                controller: _noteCtrl,
                placeholder: s.tr('补充说明（可选）', 'Add a note (optional)'),
                maxLines: 3,
              ),
            ),
          ],
        ),
        GroupedSection(
          header: s.tr('选择目标会话', 'SELECT TARGET CONVERSATION'),
          children: <Widget>[
            if (controller.conversations.isEmpty)
              GroupedRow(title: s.tr('没有可用会话，请先登录并创建机器人', 'No conversations available yet'))
            else
              for (final conv in controller.conversations)
                GroupedRow(
                  key: ValueKey<String>('share-target-${conv.id}'),
                  title: s.text(conv.title),
                  subtitle: s.text(conv.lastMessage),
                  trailing: _selectedChannelId == conv.id
                      ? Icon(BotSeatIcons.check, size: 18, color: theme.palette.link)
                      : null,
                  onTap: () => setState(() => _selectedChannelId = conv.id),
                ),
          ],
        ),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 8, 18, 0),
            child: Text(_error!, style: theme.typography.caption.copyWith(color: theme.palette.danger)),
          ),
      ],
    );
  }
}
