import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/outcomes/library_tab.dart' show openLibraryEntry;
import 'package:botseat_mobile/features/tablet/tablet_shell_controller.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../chat/a2a_timeline.dart';
import '../settings/shell_kit.dart';

enum _SearchScope { all, channels, messages, library }

/// `/message-search` — global full-text search across channels, messages, and
/// library documents with filter chips, highlighted snippets, empty/error
/// states, and jump-to-message navigation (`tasks.md` 3.2).
class MessageSearchScreen extends StatefulWidget {
  const MessageSearchScreen({super.key, this.initialQuery = '', this.simulateError = false});

  final String initialQuery;
  final bool simulateError;

  @override
  State<MessageSearchScreen> createState() => _MessageSearchScreenState();
}

class _MessageSearchScreenState extends State<MessageSearchScreen> {
  late final TextEditingController _queryController = TextEditingController(text: widget.initialQuery);
  _SearchScope _scope = _SearchScope.all;
  bool _hasError = false;

  @override
  void initState() {
    super.initState();
    _hasError = widget.simulateError;
    _queryController.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _queryController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final q = _queryController.text.trim().toLowerCase();

    final channelHits = _scope == _SearchScope.all || _scope == _SearchScope.channels
        ? controller.conversations.where((c) {
            if (q.isEmpty) return true;
            return c.title.zh.toLowerCase().contains(q) ||
                c.title.en.toLowerCase().contains(q) ||
                c.lastMessage.zh.toLowerCase().contains(q) ||
                c.lastMessage.en.toLowerCase().contains(q);
          }).toList()
        : const <ConversationSummary>[];

    final messageHits = _scope == _SearchScope.all || _scope == _SearchScope.messages
        ? <ChatMessage>[
            for (final c in controller.conversations)
              for (final m in controller.messagesFor(c.id))
                if (!isA2AMessage(m) &&
                    m.text.zh.isNotEmpty &&
                    (q.isEmpty || m.text.zh.toLowerCase().contains(q) || m.text.en.toLowerCase().contains(q)))
                  m,
          ]
        : const <ChatMessage>[];

    final libraryHits = _scope == _SearchScope.all || _scope == _SearchScope.library
        ? controller.library.where((e) {
            if (q.isEmpty) return true;
            return e.title.zh.toLowerCase().contains(q) ||
                e.title.en.toLowerCase().contains(q) ||
                e.meta.zh.toLowerCase().contains(q);
          }).toList()
        : const <LibraryEntry>[];

    final total = channelHits.length + messageHits.length + libraryHits.length;

    return ShellPage(
      title: s.tr('搜索', 'Search'),
      background: ShellBackground.plain,
      children: <Widget>[
        SearchPillField(
          key: const ValueKey<String>('global-search-input'),
          controller: _queryController,
          placeholder: s.tr('搜索会话、消息或资料...', 'Search channels, messages or library...'),
        ),
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: Row(
            children: <Widget>[
              for (final entry in <(_SearchScope, String)>[
                (_SearchScope.all, s.tr('全部', 'All')),
                (_SearchScope.channels, s.tr('会话', 'Channels')),
                (_SearchScope.messages, s.tr('消息', 'Messages')),
                (_SearchScope.library, s.tr('资料库', 'Library')),
              ]) ...<Widget>[
                ChipPill(
                  label: entry.$2,
                  selected: _scope == entry.$1,
                  onTap: () => setState(() => _scope = entry.$1),
                ),
                const SizedBox(width: 8),
              ],
            ],
          ),
        ),
        const SizedBox(height: 8),
        if (_hasError)
          Padding(
            padding: const EdgeInsets.all(24),
            child: Column(
              children: <Widget>[
                Icon(BotSeatIcons.shield, size: 32, color: p.danger),
                const SizedBox(height: 8),
                Text(s.tr('检索服务暂时不可用', 'Search temporarily unavailable'), style: theme.typography.rowTitle),
                const SizedBox(height: 10),
                PrimaryActionPill(
                  label: s.tr('重试', 'Retry'),
                  onPressed: () => setState(() => _hasError = false),
                ),
              ],
            ),
          )
        else if (total == 0)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 48),
            child: Column(
              children: <Widget>[
                Icon(BotSeatIcons.search, size: 32, color: p.faint),
                const SizedBox(height: 8),
                Text(
                  s.tr('未找到与「${_queryController.text.trim()}」匹配的内容', 'No matches for "${_queryController.text.trim()}"'),
                  style: theme.typography.body.copyWith(color: p.muted),
                  textAlign: TextAlign.center,
                ),
              ],
            ),
          )
        else ...<Widget>[
          if (channelHits.isNotEmpty)
            GroupedSection(
              header: s.tr('会话（${channelHits.length}）', 'CHANNELS (${channelHits.length})'),
              children: <Widget>[
                for (final c in channelHits)
                  GroupedRow(
                    key: ValueKey<String>('search-ch-${c.id}'),
                    title: c.title.resolve(s.locale),
                    subtitle: c.lastMessage.resolve(s.locale),
                    leading: BotAvatar(
                      spec: (c.botIds.isEmpty ? null : controller.botById(c.botIds.first)?.avatar) ??
                          const BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.round),
                      size: 34,
                    ),
                    showChevron: true,
                    onTap: () {
                      final shell = TabletShellScope.maybeOf(context);
                      if (ResponsiveScope.of(context).isTablet && shell != null) {
                        controller.markConversationRead(c.id);
                        shell.selectConversation(c.id);
                        Navigator.of(context).popUntil((r) => r.isFirst);
                        return;
                      }
                      Navigator.of(context).pushNamed(AppRoutes.chatPath(c.id));
                    },
                  ),
              ],
            ),
          if (messageHits.isNotEmpty)
            GroupedSection(
              header: s.tr('历史消息（${messageHits.length}）', 'MESSAGES (${messageHits.length})'),
              children: <Widget>[
                for (final m in messageHits.take(15))
                  GroupedRow(
                    key: ValueKey<String>('search-msg-${m.id}'),
                    title: controller.conversationById(m.conversationId)?.title.resolve(s.locale) ?? m.conversationId,
                    subtitle: m.text.resolve(s.locale),
                    icon: BotSeatIcons.message,
                    showChevron: true,
                    onTap: () {
                      final shell = TabletShellScope.maybeOf(context);
                      if (ResponsiveScope.of(context).isTablet && shell != null) {
                        controller.markConversationRead(m.conversationId);
                        shell.selectConversation(m.conversationId);
                        Navigator.of(context).popUntil((r) => r.isFirst);
                        return;
                      }
                      Navigator.of(context).pushNamed(
                        AppRoutes.chatPath(m.conversationId),
                        arguments: <String, Object?>{'highlightMessageId': m.id},
                      );
                    },
                  ),
              ],
            ),
          if (libraryHits.isNotEmpty)
            GroupedSection(
              header: s.tr('资料库（${libraryHits.length}）', 'LIBRARY (${libraryHits.length})'),
              children: <Widget>[
                for (final e in libraryHits)
                  GroupedRow(
                    key: ValueKey<String>('search-lib-${e.id}'),
                    title: e.title.resolve(s.locale),
                    subtitle: e.meta.resolve(s.locale),
                    icon: BotSeatIcons.doc,
                    showChevron: true,
                    onTap: () => unawaited(openLibraryEntry(context, e)),
                  ),
              ],
            ),
        ],
      ],
    );
  }
}
