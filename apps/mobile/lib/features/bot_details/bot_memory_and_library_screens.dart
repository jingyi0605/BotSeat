import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

/// `/bot/:id/memory` — scoped/tiered Bot Memory list + Spec 005.2 Memory
/// Curation & Dream Review (Auto / Review modes, accept/reject items, abandon).
class BotMemoryScreen extends StatefulWidget {
  const BotMemoryScreen({super.key, required this.botId});

  final String botId;

  @override
  State<BotMemoryScreen> createState() => _BotMemoryScreenState();
}

class _BotMemoryScreenState extends State<BotMemoryScreen> {
  MemoryKind? _kindFilter;
  bool _dreamReviewMode = true;
  final List<LocalizedText> _dreamProposals = <LocalizedText>[
    const LocalizedText(
      '合并 3 条关于「年付折扣与 SSO 合规优先」的长期采购偏好',
      'Merge 3 long-term procurement preferences about annual discounts and SSO compliance',
    ),
    const LocalizedText(
      '归档已过期的 2025 Q4 差旅预算约束（保留入梦前快照）',
      'Archive the expired 2025 Q4 travel budget constraint (pre-dream snapshot kept)',
    ),
  ];

  String _kindLabel(MemoryKind kind, S s) {
    switch (kind) {
      case MemoryKind.preference:
        return s.tr('偏好', 'Preference');
      case MemoryKind.fact:
        return s.tr('事实', 'Fact');
      case MemoryKind.rule:
        return s.tr('规则', 'Rule');
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final bot = controller.botById(widget.botId) ?? controller.bots.first;
    final items = controller.memoriesFor(bot.id).where((m) => _kindFilter == null || m.kind == _kindFilter).toList();

    return ShellPage(
      title: s.tr('${bot.name.zh} · 记忆', '${bot.name.en} · Memory'),
      children: <Widget>[
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
          child: Row(
            children: <Widget>[
              for (final entry in <(MemoryKind?, String)>[
                (null, s.tr('全部', 'All')),
                for (final kind in MemoryKind.values) (kind, _kindLabel(kind, s)),
              ]) ...<Widget>[
                ChipPill(
                  label: entry.$2,
                  selected: _kindFilter == entry.$1,
                  onTap: () => setState(() => _kindFilter = entry.$1),
                ),
                const SizedBox(width: 8),
              ],
            ],
          ),
        ),
        GroupedSection(
          header: s.tr('梦境复盘与记忆整理（Spec 005.2）', 'MEMORY CURATION & DREAM REVIEW'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('整理模式', 'Curation Mode'),
              subtitle: _dreamReviewMode ? s.tr('审阅模式：逐项采纳或放弃整场梦', 'Review mode: accept per item or abandon') : s.tr('自动模式：定时整理并保留入梦前快照', 'Auto mode with pre-dream snapshot'),
              trailing: CapsuleToggle(
                value: _dreamReviewMode,
                onChanged: (v) => setState(() => _dreamReviewMode = v),
              ),
            ),
            for (var i = 0; i < _dreamProposals.length; i++)
              Padding(
                key: ValueKey<String>('dream-proposal-$i'),
                padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(_dreamProposals[i].resolve(s.locale), style: theme.typography.body),
                    const SizedBox(height: 8),
                    Row(
                      children: <Widget>[
                        ChipPill(
                          key: ValueKey<String>('dream-accept-$i'),
                          label: s.tr('采纳', 'Accept'),
                          selected: true,
                          onTap: () => setState(() => _dreamProposals.removeAt(i)),
                        ),
                        const SizedBox(width: 8),
                        ChipPill(
                          key: ValueKey<String>('dream-reject-$i'),
                          label: s.tr('忽略', 'Reject'),
                          selected: false,
                          onTap: () => setState(() => _dreamProposals.removeAt(i)),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            if (_dreamProposals.isNotEmpty)
              GroupedRow(
                key: const ValueKey<String>('dream-abandon'),
                title: s.tr('放弃整场梦并回退快照', 'Abandon Dream & Restore Snapshot'),
                destructive: true,
                onTap: () => setState(() => _dreamProposals.clear()),
              ),
          ],
        ),
        GroupedSection(
          header: s.tr('已存储记忆（${items.length}）', 'STORED MEMORIES (${items.length})'),
          children: <Widget>[
            if (items.isEmpty)
              GroupedRow(title: s.tr('当前筛选下暂无记忆', 'No memories match filter'))
            else
              for (final m in items)
                GroupedRow(
                  key: ValueKey<String>('memory-${m.id}'),
                  title: m.text.resolve(s.locale),
                  subtitle: _kindLabel(m.kind, s),
                  trailing: GlassPressable(
                    semanticLabel: s.tr('删除记忆', 'Delete memory'),
                    onPressed: () => controller.removeMemory(m.id),
                    builder: (context, _) => Icon(BotSeatIcons.trash, size: 17, color: theme.palette.danger),
                  ),
                ),
          ],
        ),
      ],
    );
  }
}

/// `/bot/:id/library` — Bot-scoped library files list opening document/media viewer.
class BotLibraryScreen extends StatelessWidget {
  const BotLibraryScreen({super.key, required this.botId});

  final String botId;

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final bot = controller.botById(botId) ?? controller.bots.first;
    final entries = controller.libraryFor(bot.id);

    return ShellPage(
      title: s.tr('${bot.name.zh} · 资料库', '${bot.name.en} · Library'),
      children: <Widget>[
        GroupedSection(
          header: s.tr('关联文档与媒体（${entries.length}）', 'DOCUMENTS & MEDIA (${entries.length})'),
          children: <Widget>[
            if (entries.isEmpty)
              GroupedRow(title: s.tr('暂无关联资料', 'No library entries yet'))
            else
              for (final e in entries)
                GroupedRow(
                  title: e.title.resolve(s.locale),
                  subtitle: e.meta.resolve(s.locale),
                  icon: BotSeatIcons.doc,
                  showChevron: true,
                  onTap: () => Navigator.of(context).pushNamed(AppRoutes.documentViewer, arguments: e),
                ),
          ],
        ),
      ],
    );
  }
}
