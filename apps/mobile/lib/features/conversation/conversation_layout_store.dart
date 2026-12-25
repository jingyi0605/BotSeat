import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Group chat turn-taking mode (`/conversation/create`, profile screen).
enum GroupChatMode { free, roundRobin, moderator }

extension GroupChatModeX on GroupChatMode {
  LocalizedText get label {
    switch (this) {
      case GroupChatMode.free:
        return const LocalizedText('自由讨论', 'Free');
      case GroupChatMode.roundRobin:
        return const LocalizedText('轮流发言', 'Round-robin');
      case GroupChatMode.moderator:
        return const LocalizedText('主持人', 'Moderator');
    }
  }

  LocalizedText get hint {
    switch (this) {
      case GroupChatMode.free:
        return const LocalizedText('被提及或相关的机器人都可以回复', 'Any mentioned or relevant bot may reply');
      case GroupChatMode.roundRobin:
        return const LocalizedText('机器人按成员顺序依次回复', 'Bots reply one after another in member order');
      case GroupChatMode.moderator:
        return const LocalizedText('由第一位成员统筹并分派给其他机器人', 'The first member coordinates and delegates');
    }
  }

  /// `PATCH groups/:id` wire value.
  String get wire => switch (this) {
        GroupChatMode.free => 'free',
        GroupChatMode.roundRobin => 'round_robin',
        GroupChatMode.moderator => 'moderator',
      };
}

/// Per-[AppController] sidebar layout state that the shared domain model does
/// not carry yet: hidden conversations (`settings/sidebar`) and group modes.
/// Ordering and pinning persist directly in [AppController]
/// (`applyConversations` / `toggleBotPin`). Step 5 can sync this store to
/// `PATCH settings/sidebar` and `PATCH groups/:id` without touching widgets.
class ConversationLayoutStore extends ChangeNotifier {
  ConversationLayoutStore._();

  static final Expando<ConversationLayoutStore> _stores = Expando<ConversationLayoutStore>('conversation-layout');

  /// The store attached to [controller] (created on first use).
  static ConversationLayoutStore of(AppController controller) =>
      _stores[controller] ??= ConversationLayoutStore._();

  final Set<String> _hidden = <String>{};
  final Map<String, GroupChatMode> _modes = <String, GroupChatMode>{};

  Set<String> get hiddenIds => Set<String>.unmodifiable(_hidden);
  bool isHidden(String conversationId) => _hidden.contains(conversationId);

  void setHidden(String conversationId, bool hidden) {
    final changed = hidden ? _hidden.add(conversationId) : _hidden.remove(conversationId);
    if (changed) notifyListeners();
  }

  GroupChatMode modeOf(String conversationId) => _modes[conversationId] ?? GroupChatMode.free;

  void setMode(String conversationId, GroupChatMode mode) {
    if (_modes[conversationId] == mode) return;
    _modes[conversationId] = mode;
    notifyListeners();
  }

  /// Visible conversations of [section], in controller order.
  List<ConversationSummary> visibleIn(AppController controller, ConversationSection section) =>
      controller.conversationsIn(section).where((c) => !_hidden.contains(c.id)).toList(growable: false);
}

/// Conversation mutations shared by create / profile / sidebar screens. All
/// changes go through [AppController.applyConversations] so every listening
/// screen rebuilds immediately.
abstract final class ConversationMutations {
  static ConversationSummary rebuild(
    ConversationSummary c, {
    LocalizedText? title,
    List<String>? botIds,
    LocalizedText? subtitle,
    LocalizedText? lastMessage,
    ConversationSection? section,
  }) {
    return ConversationSummary(
      id: c.id,
      title: title ?? c.title,
      botIds: botIds ?? c.botIds,
      lastMessage: lastMessage ?? c.lastMessage,
      timeLabel: c.timeLabel,
      section: section ?? c.section,
      unread: c.unread,
      typing: c.typing,
      muted: c.muted,
      tag: c.tag,
      subtitle: subtitle ?? c.subtitle,
    );
  }

  static void replace(AppController controller, ConversationSummary updated) {
    controller.applyConversations(<ConversationSummary>[
      for (final c in controller.conversations) c.id == updated.id ? updated : c,
    ]);
  }

  static void remove(AppController controller, String id) {
    controller.applyConversations(controller.conversations.where((c) => c.id != id).toList());
    controller.applyMessages(id, const <ChatMessage>[]);
  }

  /// Inserts [conversation] at the top of its section.
  static void insert(AppController controller, ConversationSummary conversation) {
    controller.applyConversations(<ConversationSummary>[conversation, ...controller.conversations]);
  }

  /// Reorders inside one section; other sections keep their relative order.
  static void reorderSection(AppController controller, ConversationSection section, int oldIndex, int newIndex) {
    final inSection = controller.conversationsIn(section).toList();
    if (oldIndex < 0 || oldIndex >= inSection.length) return;
    var target = newIndex;
    if (target > oldIndex) target -= 1;
    target = target.clamp(0, inSection.length - 1);
    if (target == oldIndex) return;
    final moved = inSection.removeAt(oldIndex);
    inSection.insert(target, moved);
    final others = controller.conversations.where((c) => c.section != section);
    final ordered = section == ConversationSection.work
        ? <ConversationSummary>[...inSection, ...others]
        : <ConversationSummary>[...others, ...inSection];
    controller.applyConversations(ordered);
  }

  static LocalizedText memberCount(int n) => LocalizedText('$n 个机器人', '$n bots');
}

/// Rebuilds when either the [AppController] or its [ConversationLayoutStore]
/// changes.
class ConversationLayoutBuilder extends StatelessWidget {
  const ConversationLayoutBuilder({super.key, required this.builder});

  final Widget Function(BuildContext context, AppController controller, ConversationLayoutStore store) builder;

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final store = ConversationLayoutStore.of(controller);
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) => builder(context, controller, store),
    );
  }
}
