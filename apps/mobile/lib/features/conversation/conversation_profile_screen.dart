import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';
import 'conversation_layout_store.dart';

/// `/conversation/:id/profile` — group chat members, group mode, mute toggle,
/// and management actions (`tasks.md` 3.2).
class ConversationProfileScreen extends StatelessWidget {
  const ConversationProfileScreen({super.key, required this.conversationId});

  final String conversationId;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;

    return ConversationLayoutBuilder(
      builder: (context, controller, store) {
        final conv = controller.conversationById(conversationId);
        if (conv == null) {
          return ShellPage(
            title: s.tr('会话资料', 'Conversation'),
            children: <Widget>[
              Padding(
                padding: const EdgeInsets.all(24),
                child: Text(s.tr('未找到该会话', 'Conversation not found'), style: BotSeatTheme.of(context).typography.body),
              ),
            ],
          );
        }
        final mode = store.modeOf(conv.id);
        final members = conv.botIds.map(controller.botById).whereType<BotProfile>().toList();

        return ShellPage(
          title: conv.title.resolve(s.locale),
          children: <Widget>[
            GroupedSection(
              header: s.tr('成员（${members.length}）', 'MEMBERS (${members.length})'),
              children: <Widget>[
                for (final bot in members)
                  GroupedRow(
                    title: bot.name.resolve(s.locale),
                    subtitle: bot.description.resolve(s.locale),
                    leading: BotAvatar(spec: bot.avatar, size: 36),
                    showChevron: true,
                    onTap: () {
                      final route = AppRoutes.botDetailsPath(bot.id);
                      final host = EmbeddedPaneHost.maybeOf(context);
                      if (host?.onNavigate != null && host!.onNavigate!(route, null)) return;
                      Navigator.of(context).pushNamed(route);
                    },
                  ),
              ],
            ),
            if (conv.isGroup)
              GroupedSection(
                header: s.tr('群协作模式', 'GROUP MODE'),
                children: <Widget>[
                  for (final m in GroupChatMode.values)
                    GroupedRow(
                      title: m.label.resolve(s.locale),
                      subtitle: m.hint.resolve(s.locale),
                      trailing: mode == m ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                      onTap: () => store.setMode(conv.id, m),
                    ),
                ],
              ),
            GroupedSection(
              header: s.tr('通知与显示', 'PREFERENCES'),
              children: <Widget>[
                GroupedRow(
                  title: s.tr('消息免打扰', 'Mute notifications'),
                  icon: BotSeatIcons.bellOff,
                  trailing: CapsuleToggle(
                    value: conv.muted,
                    onChanged: (_) => controller.toggleConversationMute(conv.id),
                  ),
                ),
                GroupedRow(
                  title: s.tr('在首页隐藏', 'Hide from home'),
                  icon: BotSeatIcons.eyeOff,
                  trailing: CapsuleToggle(
                    value: store.isHidden(conv.id),
                    onChanged: (hidden) => store.setHidden(conv.id, hidden),
                  ),
                ),
              ],
            ),
            GroupedSection(
              margin: const EdgeInsets.only(top: 12),
              children: <Widget>[
                GroupedRow(
                  title: s.tr('清空聊天记录', 'Clear history'),
                  icon: BotSeatIcons.trash,
                  destructive: true,
                  iconColor: p.danger,
                  onTap: () => controller.applyMessages(conv.id, const <ChatMessage>[]),
                ),
                GroupedRow(
                  title: conv.isGroup ? s.tr('解散并删除群聊', 'Delete group') : s.tr('删除会话', 'Delete conversation'),
                  icon: BotSeatIcons.trash,
                  destructive: true,
                  iconColor: p.danger,
                  onTap: () {
                    ConversationMutations.remove(controller, conv.id);
                    Navigator.of(context).popUntil((r) => r.isFirst);
                  },
                ),
              ],
            ),
          ],
        );
      },
    );
  }
}
