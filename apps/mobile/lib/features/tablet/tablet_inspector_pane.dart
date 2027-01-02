import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/bot_details/bot_details_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_memory_and_library_screens.dart';
import 'package:botseat_mobile/features/bot_details/bot_run_detail_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_settings_screen.dart';
import 'package:botseat_mobile/features/conversation/conversation_profile_screen.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'tablet_shell_controller.dart';

/// Right collapsible contextual inspector pane (360pt) mirroring desktop `BotInspector`.
///
/// Mounted with a single [GlobalKey] by [TabletWorkspaceShell] so switching between
/// docked side-by-side mode and floating overlay drawer mode preserves Cloud Computer
/// preview state and activity timers without duplicate connections.
class TabletInspectorPane extends StatelessWidget {
  const TabletInspectorPane({
    super.key,
    required this.shell,
    required this.conversationId,
    required this.width,
    this.isFloatingOverlay = false,
  });

  final TabletShellController shell;
  final String? conversationId;
  final double width;
  final bool isFloatingOverlay;

  bool _interceptRoute(String route, Object? arguments) {
    final match = AppRoutes.match(route);
    if (match == null) return false;
    switch (match.pattern) {
      case AppRoutes.botMemory:
        final botId = match.id;
        if (botId == null) return false;
        shell.pushInspectorSubRoute(InspectorSubRoute(kind: InspectorSubRouteKind.botMemory, botId: botId));
        return true;
      case AppRoutes.botSettings:
        final botId = match.id;
        if (botId == null) return false;
        shell.pushInspectorSubRoute(InspectorSubRoute(kind: InspectorSubRouteKind.botSettings, botId: botId));
        return true;
      case AppRoutes.botLibrary:
        final botId = match.id;
        if (botId == null) return false;
        shell.pushInspectorSubRoute(InspectorSubRoute(kind: InspectorSubRouteKind.botLibrary, botId: botId));
        return true;
      case AppRoutes.botRunDetail:
        final botId = match.id;
        final runId = match.params['runId'];
        if (botId == null || runId == null) return false;
        shell.pushInspectorSubRoute(InspectorSubRoute(
          kind: InspectorSubRouteKind.botRunDetail,
          botId: botId,
          runId: runId,
          initialTask: arguments is ActivityRunRecord ? arguments : null,
        ));
        return true;
      case AppRoutes.botDetails:
        final botId = match.id;
        if (botId == null) return false;
        if (match.query['tab'] == 'settings') {
          shell.pushInspectorSubRoute(InspectorSubRoute(kind: InspectorSubRouteKind.botSettings, botId: botId));
        } else {
          shell.pushInspectorSubRoute(InspectorSubRoute(
            kind: InspectorSubRouteKind.memberBotDetails,
            botId: botId,
            initialTab: match.query['tab'],
          ));
        }
        return true;
      case AppRoutes.chat:
        final convId = match.id;
        if (convId == null) return false;
        shell.selectConversation(convId, openChatSection: true, resetInspectorStack: false);
        return true;
      default:
        // Fullscreen routes (botComputer, mediaViewer, documentViewer, routineEditor, etc.)
        // continue onto the root Navigator.
        return false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final safe = MediaQuery.viewPaddingOf(context);

    final Widget content = _buildBody(context, controller, s);
    final Widget hosted = EmbeddedPaneHost(
      embedded: true,
      showBack: shell.canPopInspector,
      onBack: shell.popInspectorSubRoute,
      onClose: () => shell.setInspectorOpen(false),
      onNavigate: _interceptRoute,
      child: content,
    );

    return GestureDetector(
      behavior: HitTestBehavior.translucent,
      onHorizontalDragEnd: (details) {
        if ((details.primaryVelocity ?? 0) > 360) {
          playHaptic(HapticEffect.selection);
          shell.setInspectorOpen(false);
        }
      },
      child: Container(
        key: const ValueKey<String>('tablet-inspector-pane'),
        width: width,
        padding: EdgeInsets.only(top: safe.top),
        decoration: BoxDecoration(
          color: p.background,
          border: Border(left: BorderSide(color: p.hairline, width: 0.75)),
          boxShadow: isFloatingOverlay
              ? const <BoxShadow>[
                  BoxShadow(color: Color(0x2A000000), blurRadius: 24, offset: Offset(-4, 0)),
                ]
              : null,
        ),
        child: hosted,
      ),
    );
  }

  Widget _buildBody(BuildContext context, AppController controller, S s) {
    final stack = shell.inspectorStack;
    if (stack.isNotEmpty) {
      final top = stack.last;
      switch (top.kind) {
        case InspectorSubRouteKind.botMemory:
          return BotMemoryScreen(
            key: ValueKey<String>('inspector-memory-${top.botId}'),
            botId: top.botId,
          );
        case InspectorSubRouteKind.botSettings:
          return BotSettingsScreen(
            key: ValueKey<String>('inspector-settings-${top.botId}'),
            botId: top.botId,
          );
        case InspectorSubRouteKind.botLibrary:
          return BotLibraryScreen(
            key: ValueKey<String>('inspector-library-${top.botId}'),
            botId: top.botId,
          );
        case InspectorSubRouteKind.botRunDetail:
          return BotRunDetailScreen(
            key: ValueKey<String>('inspector-run-${top.botId}-${top.runId}'),
            botId: top.botId,
            runId: top.runId ?? '',
            initialTask: top.initialTask,
          );
        case InspectorSubRouteKind.memberBotDetails:
          return BotDetailsScreen(
            key: ValueKey<String>('inspector-member-bot-${top.botId}'),
            botId: top.botId,
            initialTab: top.initialTab,
          );
      }
    }

    final convId = conversationId;
    if (convId == null) {
      return ShellPage(
        background: ShellBackground.plain,
        title: s.tr('详情', 'Details'),
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.all(24),
            child: Text(
              s.tr('选择一个会话查看详情', 'Select a conversation to view details'),
              style: BotSeatTheme.of(context).typography.secondary,
            ),
          ),
        ],
      );
    }

    final sideChat = controller.sideChatByChannelId(convId);
    if (sideChat != null) {
      return BotDetailsScreen(
        key: ValueKey<String>('inspector-bot-${sideChat.botId}'),
        botId: sideChat.botId,
        initialTab: shell.inspectorInitialTab,
        initialRunLogOpen: shell.inspectorInitialRunLog,
      );
    }

    final conv = controller.conversationById(convId);
    if (conv == null) {
      return ShellPage(
        background: ShellBackground.plain,
        title: s.tr('详情', 'Details'),
        children: const <Widget>[],
      );
    }
    if (conv.isGroup) {
      return ConversationProfileScreen(
        key: ValueKey<String>('inspector-group-${conv.id}'),
        conversationId: conv.id,
      );
    }
    final botId = conv.botIds.isNotEmpty ? conv.botIds.first : (controller.bots.firstOrNull?.id ?? 'bot-researcher');
    return BotDetailsScreen(
      key: ValueKey<String>('inspector-bot-$botId'),
      botId: botId,
      initialTab: shell.inspectorInitialTab,
      initialRunLogOpen: shell.inspectorInitialRunLog,
    );
  }
}
