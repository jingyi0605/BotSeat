import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../conversation/conversation_layout_store.dart';
import '../settings/shell_kit.dart';

/// `/sidebar` — independent sidebar ordering, pinning, and visibility manager
/// (`tasks.md` 3.2). Persists order/pins in [AppController] and hidden flags in
/// [ConversationLayoutStore].
class SidebarScreen extends StatelessWidget {
  const SidebarScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ConversationLayoutBuilder(
      builder: (context, controller, store) {
        final work = controller.conversationsIn(ConversationSection.work);
        final life = controller.conversationsIn(ConversationSection.life);
        return ShellPage(
          title: s.tr('侧边栏管理', 'Sidebar'),
          children: <Widget>[
            GroupedSection(
              header: s.tr('置顶机器人（首页顶部 5 列）', 'PINNED BOTS'),
              children: <Widget>[
                for (final bot in controller.bots)
                  GroupedRow(
                    key: ValueKey<String>('sidebar-pin-${bot.id}'),
                    title: bot.name.resolve(s.locale),
                    subtitle: bot.description.resolve(s.locale),
                    leading: BotAvatar(spec: bot.avatar, size: 32),
                    trailing: CapsuleToggle(
                      value: bot.pinned,
                      onChanged: (_) => controller.toggleBotPin(bot.id),
                    ),
                  ),
              ],
            ),
            _SectionOrderCard(
              title: s.tr('工作分组顺序与显示', 'WORK GROUP'),
              section: ConversationSection.work,
              items: work,
              controller: controller,
              store: store,
            ),
            _SectionOrderCard(
              title: s.tr('生活分组顺序与显示', 'LIFE GROUP'),
              section: ConversationSection.life,
              items: life,
              controller: controller,
              store: store,
            ),
          ],
        );
      },
    );
  }
}

class _SectionOrderCard extends StatelessWidget {
  const _SectionOrderCard({
    required this.title,
    required this.section,
    required this.items,
    required this.controller,
    required this.store,
  });

  final String title;
  final ConversationSection section;
  final List<ConversationSummary> items;
  final AppController controller;
  final ConversationLayoutStore store;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    return GroupedSection(
      header: title,
      children: <Widget>[
        for (var i = 0; i < items.length; i++)
          GroupedRow(
            key: ValueKey<String>('sidebar-conv-${items[i].id}'),
            title: items[i].title.resolve(s.locale),
            subtitle: store.isHidden(items[i].id) ? s.tr('已在首页隐藏', 'Hidden from home') : null,
            leading: items[i].isGroup
                ? StackedGroupAvatar(
                    members: items[i]
                        .botIds
                        .map((id) => controller.botById(id)?.avatar)
                        .whereType<BotAvatarSpec>()
                        .toList(),
                    size: 32,
                  )
                : BotAvatar(
                    spec: (items[i].botIds.isEmpty ? null : controller.botById(items[i].botIds.first)?.avatar) ??
                        const BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.round),
                    size: 32,
                  ),
            trailing: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                GestureDetector(
                  key: ValueKey<String>('sidebar-up-${items[i].id}'),
                  onTap: i == 0
                      ? null
                      : () {
                          playHaptic(HapticEffect.selection);
                          ConversationMutations.reorderSection(controller, section, i, i - 1);
                        },
                  child: Padding(
                    padding: const EdgeInsets.all(6),
                    child: Icon(
                      BotSeatIcons.arrowUp,
                      size: 15,
                      color: i == 0 ? p.faint.withValues(alpha: 0.35) : p.muted,
                    ),
                  ),
                ),
                GestureDetector(
                  key: ValueKey<String>('sidebar-down-${items[i].id}'),
                  onTap: i == items.length - 1
                      ? null
                      : () {
                          playHaptic(HapticEffect.selection);
                          ConversationMutations.reorderSection(controller, section, i, i + 2);
                        },
                  child: Padding(
                    padding: const EdgeInsets.all(6),
                    child: Icon(
                      BotSeatIcons.chevronDown,
                      size: 16,
                      color: i == items.length - 1 ? p.faint.withValues(alpha: 0.35) : p.muted,
                    ),
                  ),
                ),
                const SizedBox(width: 4),
                CapsuleToggle(
                  value: !store.isHidden(items[i].id),
                  onChanged: (visible) => store.setHidden(items[i].id, !visible),
                ),
              ],
            ),
          ),
      ],
    );
  }
}
