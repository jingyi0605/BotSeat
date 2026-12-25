import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';
import 'outbox_store.dart';

/// `/outbox` — offline durable outbox queue with UUIDv7 idempotency badges,
/// per-item retry/edit/delete, and Flush All (`tasks.md` 3.3).
class OutboxScreen extends StatelessWidget {
  const OutboxScreen({super.key, this.store});

  final OutboxStore? store;

  StatusTone _toneFor(OutboxStatus status) {
    switch (status) {
      case OutboxStatus.pending:
        return StatusTone.pendingApproval;
      case OutboxStatus.sending:
        return StatusTone.neutral;
      case OutboxStatus.deliveryUnconfirmed:
        return StatusTone.pendingDecision;
      case OutboxStatus.failed:
        return StatusTone.overdue;
    }
  }

  String _labelFor(OutboxStatus status, S s) {
    switch (status) {
      case OutboxStatus.pending:
        return s.tr('待发送', 'Pending');
      case OutboxStatus.sending:
        return s.tr('发送中…', 'Sending…');
      case OutboxStatus.deliveryUnconfirmed:
        return s.tr('对账确认中', 'Reconciling');
      case OutboxStatus.failed:
        return s.tr('发送失败', 'Failed');
    }
  }

  Future<void> _editItem(BuildContext context, OutboxStore outbox, OutboxItem item) async {
    final s = S.of(context);
    final controller = TextEditingController(text: item.text);
    await showLiquidGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => Padding(
        padding: const EdgeInsets.fromLTRB(20, 8, 20, 24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Text(s.tr('编辑待发消息', 'Edit Outbox Message'), style: BotSeatTheme.of(sheetCtx).typography.pageTitle),
            const SizedBox(height: 12),
            ShellTextField(controller: controller, placeholder: s.tr('消息内容', 'Message'), maxLines: 4, minLines: 2),
            const SizedBox(height: 14),
            PrimaryActionPill(
              label: s.save,
              onPressed: () {
                outbox.edit(item.clientId, controller.text);
                Navigator.of(sheetCtx).pop();
              },
            ),
          ],
        ),
      ),
    );
    controller.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final outbox = store ?? OutboxStore.instance;
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    return ListenableBuilder(
      listenable: outbox,
      builder: (context, _) {
        final grouped = outbox.grouped;
        return ShellPage(
          title: s.tr('离线发件箱', 'Outbox'),
          trailing: <Widget>[
            if (outbox.count > 0)
              GlassTextCapsuleButton(
                key: const ValueKey<String>('outbox-flush-all'),
                label: s.tr('全部补发', 'Flush All'),
                onPressed: outbox.flushAll,
              ),
          ],
          children: <Widget>[
            if (outbox.count == 0)
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 64),
                child: Column(
                  children: <Widget>[
                    Icon(BotSeatIcons.checkCircle, size: 36, color: p.status(StatusTone.success).foreground),
                    const SizedBox(height: 10),
                    Text(s.tr('发件箱已清空，所有消息均已送达', 'Outbox is empty — all messages delivered'),
                        style: theme.typography.body.copyWith(color: p.muted), textAlign: TextAlign.center),
                  ],
                ),
              )
            else
              for (final entry in grouped.entries)
                GroupedSection(
                  header: entry.value.first.channelTitle,
                  footer: s.tr(
                    '每条消息绑定 UUIDv7 clientId，网络恢复补发时与服务端对账防重复投递。',
                    'Each item carries a UUIDv7 clientId for idempotent server reconciliation.',
                  ),
                  children: <Widget>[
                    for (final item in entry.value)
                      Padding(
                        key: ValueKey<String>('outbox-item-${item.clientId}'),
                        padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Row(
                              children: <Widget>[
                                StatusPill(label: _labelFor(item.status, s), tone: _toneFor(item.status)),
                                const SizedBox(width: 8),
                                Text(
                                  UuidV7.short(item.clientId),
                                  style: theme.typography.caption.copyWith(fontFamily: 'monospace'),
                                ),
                                const Spacer(),
                                if (item.error != null)
                                  Text(item.error!, style: theme.typography.caption.copyWith(color: p.danger)),
                              ],
                            ),
                            const SizedBox(height: 8),
                            Text(item.text, style: theme.typography.body),
                            const SizedBox(height: 10),
                            Row(
                              children: <Widget>[
                                ChipPill(
                                  key: ValueKey<String>('outbox-retry-${item.clientId}'),
                                  label: s.tr('重试', 'Retry'),
                                  selected: true,
                                  onTap: () => outbox.retry(item.clientId),
                                ),
                                const SizedBox(width: 8),
                                ChipPill(
                                  label: s.tr('编辑', 'Edit'),
                                  selected: false,
                                  onTap: () => _editItem(context, outbox, item),
                                ),
                                const Spacer(),
                                GestureDetector(
                                  key: ValueKey<String>('outbox-delete-${item.clientId}'),
                                  onTap: () => outbox.delete(item.clientId),
                                  child: Padding(
                                    padding: const EdgeInsets.all(6),
                                    child: Icon(BotSeatIcons.trash, size: 17, color: p.danger),
                                  ),
                                ),
                              ],
                            ),
                          ],
                        ),
                      ),
                  ],
                ),
          ],
        );
      },
    );
  }
}
