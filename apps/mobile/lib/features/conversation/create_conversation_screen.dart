import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/tablet/tablet_shell_controller.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';
import 'conversation_layout_store.dart';

/// `/conversation/create` — start a 1-on-1 bot chat or create a multi-bot group
/// chat with turn-taking mode selection (`tasks.md` 3.2).
class CreateConversationScreen extends StatefulWidget {
  const CreateConversationScreen({super.key});

  @override
  State<CreateConversationScreen> createState() => _CreateConversationScreenState();
}

class _CreateConversationScreenState extends State<CreateConversationScreen> {
  bool _isGroup = false;
  final Set<String> _selectedBotIds = <String>{'bot-researcher'};
  final TextEditingController _groupNameController = TextEditingController();
  GroupChatMode _mode = GroupChatMode.free;
  ConversationSection _section = ConversationSection.work;

  @override
  void dispose() {
    _groupNameController.dispose();
    super.dispose();
  }

  void _openCreatedConversation(AppController controller, String conversationId) {
    final shell = TabletShellScope.maybeOf(context);
    if (ResponsiveScope.of(context).isTablet && shell != null) {
      controller.markConversationRead(conversationId);
      shell.selectConversation(conversationId);
      Navigator.of(context).popUntil((r) => r.isFirst);
      return;
    }
    Navigator.of(context).pushReplacementNamed(AppRoutes.chatPath(conversationId));
  }

  void _create(AppController controller) {
    final s = S.of(context);
    if (_selectedBotIds.isEmpty) return;
    if (!_isGroup) {
      final botId = _selectedBotIds.first;
      final existing = controller.conversationForBot(botId);
      if (existing != null) {
        _openCreatedConversation(controller, existing.id);
        return;
      }
      final bot = controller.botById(botId)!;
      final conv = ConversationSummary(
        id: 'conv-${DateTime.now().millisecondsSinceEpoch}',
        title: bot.name,
        botIds: <String>[bot.id],
        lastMessage: const LocalizedText('已新建会话', 'Conversation created'),
        timeLabel: const LocalizedText('刚刚', 'Now'),
        section: _section,
      );
      ConversationMutations.insert(controller, conv);
      _openCreatedConversation(controller, conv.id);
      return;
    }

    final ids = _selectedBotIds.toList();
    final customTitle = _groupNameController.text.trim();
    final title = customTitle.isNotEmpty
        ? LocalizedText.same(customTitle)
        : LocalizedText(
            ids.map((id) => controller.botById(id)?.name.zh ?? id).take(3).join(' · '),
            ids.map((id) => controller.botById(id)?.name.en ?? id).take(3).join(' · '),
          );
    final conv = ConversationSummary(
      id: 'conv-group-${DateTime.now().millisecondsSinceEpoch}',
      title: title,
      botIds: ids,
      lastMessage: LocalizedText(s.tr('群聊已创建', 'Group created'), 'Group created'),
      timeLabel: const LocalizedText('刚刚', 'Now'),
      section: _section,
      subtitle: ConversationMutations.memberCount(ids.length),
    );
    ConversationMutations.insert(controller, conv);
    ConversationLayoutStore.of(controller).setMode(conv.id, _mode);
    _openCreatedConversation(controller, conv.id);
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final canSubmit = _isGroup ? _selectedBotIds.length >= 2 : _selectedBotIds.isNotEmpty;

    return ShellPage(
      title: s.tr('新建会话', 'New Chat'),
      trailing: <Widget>[
        GlassTextCapsuleButton(
          key: const ValueKey<String>('create-conv-submit'),
          label: s.tr('创建', 'Create'),
          prominent: true,
          onPressed: canSubmit ? () => _create(controller) : null,
        ),
      ],
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
          child: GlassSegmentedControl<bool>(
            segments: <GlassSegment<bool>>[
              GlassSegment<bool>(value: false, label: s.tr('单聊', 'Direct')),
              GlassSegment<bool>(value: true, label: s.tr('多机器人群聊', 'Group')),
            ],
            selected: _isGroup,
            onChanged: (v) {
              setState(() {
                _isGroup = v;
                if (!v && _selectedBotIds.length > 1) {
                  final first = _selectedBotIds.first;
                  _selectedBotIds
                    ..clear()
                    ..add(first);
                } else if (v && _selectedBotIds.length < 2 && controller.bots.length >= 2) {
                  _selectedBotIds.add(controller.bots[1].id);
                }
              });
            },
          ),
        ),
        if (_isGroup) ...<Widget>[
          ShellTextField(
            fieldKey: const ValueKey<String>('group-name-input'),
            controller: _groupNameController,
            label: s.tr('群聊名称', 'Group name'),
            placeholder: s.tr('留空则按成员自动生成', 'Leave blank to auto-name'),
          ),
          GroupedSection(
            header: s.tr('协作模式', 'GROUP MODE'),
            children: <Widget>[
              for (final mode in GroupChatMode.values)
                GroupedRow(
                  title: mode.label.resolve(s.locale),
                  subtitle: mode.hint.resolve(s.locale),
                  trailing: _mode == mode ? Icon(BotSeatIcons.check, size: 18, color: BotSeatTheme.of(context).palette.link) : null,
                  onTap: () => setState(() => _mode = mode),
                ),
            ],
          ),
        ],
        GroupedSection(
          header: s.tr('归属分组', 'SECTION'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('工作', 'Work'),
              trailing: _section == ConversationSection.work
                  ? Icon(BotSeatIcons.check, size: 18, color: BotSeatTheme.of(context).palette.link)
                  : null,
              onTap: () => setState(() => _section = ConversationSection.work),
            ),
            GroupedRow(
              title: s.tr('生活', 'Life'),
              trailing: _section == ConversationSection.life
                  ? Icon(BotSeatIcons.check, size: 18, color: BotSeatTheme.of(context).palette.link)
                  : null,
              onTap: () => setState(() => _section = ConversationSection.life),
            ),
          ],
        ),
        GroupedSection(
          header: _isGroup ? s.tr('选择群成员（至少 2 个）', 'MEMBERS (MIN 2)') : s.tr('选择机器人', 'SELECT BOT'),
          children: <Widget>[
            for (final bot in controller.bots)
              GroupedRow(
                key: ValueKey<String>('pick-bot-${bot.id}'),
                title: bot.name.resolve(s.locale),
                subtitle: bot.description.resolve(s.locale),
                leading: BotAvatar(spec: bot.avatar, size: 36),
                trailing: _selectedBotIds.contains(bot.id)
                    ? Icon(BotSeatIcons.check, size: 18, color: BotSeatTheme.of(context).palette.link)
                    : null,
                onTap: () {
                  setState(() {
                    if (_isGroup) {
                      if (_selectedBotIds.contains(bot.id)) {
                        _selectedBotIds.remove(bot.id);
                      } else {
                        _selectedBotIds.add(bot.id);
                      }
                    } else {
                      _selectedBotIds
                        ..clear()
                        ..add(bot.id);
                    }
                  });
                },
              ),
          ],
        ),
      ],
    );
  }
}
