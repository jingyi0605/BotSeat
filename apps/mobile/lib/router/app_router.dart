import 'dart:async';

import 'package:flutter/foundation.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart' show MaterialApp;
import 'package:flutter/widgets.dart';

import '../design_system/design_system.dart';
import '../dev/stage1_harness.dart';
import '../features/account/account_screen.dart';
import '../features/auth/sign_in_screen.dart';
import '../features/bot_details/bot_computer_viewer_screen.dart';
import '../features/bot_details/bot_details_screen.dart';
import '../features/bot_details/bot_memory_and_library_screens.dart';
import '../features/bot_details/bot_run_detail_screen.dart';
import '../features/bot_details/bot_settings_screen.dart';
import '../features/chat/chat_screen.dart';
import '../features/conversation/conversation_profile_screen.dart';
import '../features/conversation/create_conversation_screen.dart';
import '../features/directory/directory_screen.dart';
import '../features/outbox/outbox_screen.dart';
import '../features/outcomes/goals_tab.dart';
import '../features/outcomes/outcomes_workspace_screen.dart';
import '../features/plugins/plugins_screen.dart';
import '../features/rich_media/document_viewer_screen.dart';
import '../features/rich_media/media_models.dart';
import '../features/rich_media/media_viewer_screen.dart';
import '../features/routines/routines_screens.dart';
import '../features/search/message_search_screen.dart';
import '../features/settings/image_generation_screen.dart';
import '../features/settings/model_settings_screen.dart';
import '../features/settings/settings_screen.dart';
import '../features/settings/sub_settings_screens.dart';
import '../features/settings/token_usage_screen.dart';
import '../features/settings/tool_management_screen.dart';
import '../features/share/share_target_screen.dart';
import '../features/tablet/tablet_workspace_shell.dart';
import '../live/live_backend_service.dart';
import '../live/live_push_and_share_service.dart';
import '../state/app_state.dart';
import 'app_routes.dart';
import 'deep_link_router.dart';

/// Central route generator mapping every [AppRoutes] path to its Liquid Glass
/// screen using [SpatialDepthPageRoute] or [SymmetricDrawerPageRoute].
abstract final class AppRouter {
  /// Test override for [kDebugMode] when verifying release-mode route gating.
  @visibleForTesting
  static bool? debugModeOverride;

  static bool get isStage1HarnessAllowed => debugModeOverride ?? kDebugMode;

  static Route<dynamic> onGenerateRoute(RouteSettings settings) {
    final name = settings.name ?? AppRoutes.directory;
    final match = AppRoutes.match(name);
    final args = settings.arguments;

    if (match == null) {
      return SpatialDepthPageRoute<void>(
        settings: settings,
        builder: (_) => const ResponsiveWorkspaceHost(),
      );
    }

    switch (match.pattern) {
      case AppRoutes.login:
        final deepLink = args is DeepLinkResolution ? args : null;
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (context) {
            final controller = AppScope.maybeOf(context);
            final live = controller == null ? null : LiveBackendService.maybeOf(controller);
            return SignInScreen(
              delegate: live != null ? FfiSignInDelegate(live) : const PreviewSignInDelegate(),
              initialEnterpriseHubUrl: deepLink?.enterpriseHubUrl,
              initialEnterpriseInviteCode: deepLink?.enterpriseInviteCode,
            );
          },
        );

      case AppRoutes.directory:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const ResponsiveWorkspaceHost(),
        );

      case AppRoutes.settings:
        return SymmetricDrawerPageRoute<void>(
          settings: settings,
          side: DrawerSide.settings,
          builder: (_) => const _SettingsRouteRefreshHost(child: SettingsScreen()),
        );

      case AppRoutes.outcomes:
        return SymmetricDrawerPageRoute<void>(
          settings: settings,
          side: DrawerSide.outcomes,
          builder: (_) => OutcomesWorkspaceScreen(
            initialTab: OutcomesTabX.parse(match.query['tab']),
            initialGoalsSegment: match.query['tab'] == 'needs-me' ? GoalsSegment.needsMe : GoalsSegment.overview,
            deepLinkOutcomeId: match.query['outcome'],
            deepLinkDecisionId: match.query['decision'],
          ),
        );

      case AppRoutes.chat:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => ChatScreen(
            conversationId: match.id ?? 'conv-researcher',
            initialReply: args is ViewerReplyRequest ? args : null,
          ),
        );

      case AppRoutes.outbox:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const OutboxScreen(),
        );

      case AppRoutes.messageSearch:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const MessageSearchScreen(),
        );

      case AppRoutes.conversationCreate:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          fullscreenDialog: true,
          builder: (_) => const CreateConversationScreen(),
        );

      case AppRoutes.conversationProfile:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => ConversationProfileScreen(conversationId: match.id ?? 'conv-group-weekly'),
        );

      case AppRoutes.settingsModels:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const ModelSettingsScreen(),
        );

      case AppRoutes.settingsImageGeneration:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const ImageGenerationScreen(),
        );

      case AppRoutes.settingsTools:
        final panel = match.query['panel'];
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => ToolManagementScreen(
            initialSubTab: panel == 'permissions'
                ? ToolManagementSubTab.permissions
                : (panel == 'providers' ? ToolManagementSubTab.providers : null),
          ),
        );

      case AppRoutes.settingsTokenUsage:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const TokenUsageScreen(),
        );

      case AppRoutes.settingsAppearance:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const AppearanceSettingsScreen(),
        );

      case AppRoutes.settingsNotifications:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const NotificationSettingsScreen(),
        );

      case AppRoutes.settingsTimezone:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const TimezoneSettingsScreen(),
        );

      case AppRoutes.settingsNetwork:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const NetworkSettingsScreen(),
        );

      case AppRoutes.account:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const AccountScreen(),
        );

      case AppRoutes.plugins:
        final deepLink = args is DeepLinkResolution ? args : null;
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => PluginsScreen(
            oauthState: deepLink?.oauthState,
            oauthCode: deepLink?.oauthCode,
          ),
        );

      case AppRoutes.botDetails:
        if (match.query['tab'] == 'settings') {
          return SpatialDepthPageRoute<void>(
            settings: settings,
            builder: (_) => BotSettingsScreen(botId: match.id ?? 'bot-researcher'),
          );
        }
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => BotDetailsScreen(
            botId: match.id ?? 'bot-researcher',
            initialTab: match.query['tab'],
            initialRunLogOpen: match.query['runLog'] == '1',
          ),
        );

      case AppRoutes.botSettings:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => BotSettingsScreen(botId: match.id ?? 'bot-researcher'),
        );

      case AppRoutes.botMemory:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => BotMemoryScreen(botId: match.id ?? 'bot-researcher'),
        );

      case AppRoutes.botLibrary:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => BotLibraryScreen(botId: match.id ?? 'bot-researcher'),
        );

      case AppRoutes.botComputer:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => BotComputerViewerScreen(botId: match.id ?? 'bot-researcher'),
        );

      case AppRoutes.botRunDetail:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => BotRunDetailScreen(
            botId: match.id ?? 'bot-researcher',
            runId: match.params['runId'] ?? '',
            initialTask: args is ActivityRunRecord ? args : null,
          ),
        );

      case AppRoutes.routines:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const RoutinesScreen(),
        );

      case AppRoutes.routineEditor:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          fullscreenDialog: true,
          builder: (_) => RoutineEditorScreen(
            routineId: match.query['id'],
            botId: match.query['bot'],
          ),
        );

      case AppRoutes.calendarSettings:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const CalendarSettingsScreen(),
        );

      case AppRoutes.share:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          fullscreenDialog: true,
          builder: (_) => ShareTargetScreen(
            initialPayload: args is SharedPayload ? args : null,
          ),
        );

      case AppRoutes.mediaViewer:
        return SpatialDepthPageRoute<ViewerReplyRequest?>(
          settings: settings,
          fullscreenDialog: true,
          builder: (_) => MediaViewerScreen(args: args is MediaViewerArgs ? args : null),
        );

      case AppRoutes.documentViewer:
        return SpatialDepthPageRoute<ViewerReplyRequest?>(
          settings: settings,
          builder: (_) => DocumentViewerScreen(
            document: args is DocumentPreviewData ? args : null,
            libraryEntry: args is LibraryEntry ? args : null,
          ),
        );

      case AppRoutes.stage1Harness:
        if (!isStage1HarnessAllowed) {
          return SpatialDepthPageRoute<void>(
            settings: settings,
            builder: (_) => const DirectoryScreen(),
          );
        }
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const MaterialApp(
            debugShowCheckedModeBanner: false,
            home: Stage1HarnessPage(),
          ),
        );

      default:
        return SpatialDepthPageRoute<void>(
          settings: settings,
          builder: (_) => const ResponsiveWorkspaceHost(),
        );
    }
  }
}

/// Refreshes account preferences (including `streamBotReplies`) and all-bot
/// routines whenever `/settings` opens, without modifying `SettingsScreen`.
class _SettingsRouteRefreshHost extends StatefulWidget {
  const _SettingsRouteRefreshHost({required this.child});

  final Widget child;

  @override
  State<_SettingsRouteRefreshHost> createState() => _SettingsRouteRefreshHostState();
}

class _SettingsRouteRefreshHostState extends State<_SettingsRouteRefreshHost> {
  bool _refreshed = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_refreshed) return;
    _refreshed = true;
    final controller = AppScope.maybeOf(context);
    final live = controller == null ? null : LiveBackendService.maybeOf(controller);
    if (controller != null && controller.isLive && live != null) {
      unawaited(live.refreshPreferences());
      unawaited(live.refreshRoutines());
    }
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
