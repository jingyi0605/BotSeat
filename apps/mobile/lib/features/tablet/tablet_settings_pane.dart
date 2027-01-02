import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/account/account_screen.dart';
import 'package:botseat_mobile/features/routines/routines_screens.dart';
import 'package:botseat_mobile/features/settings/image_generation_screen.dart';
import 'package:botseat_mobile/features/settings/model_settings_screen.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/features/settings/sub_settings_screens.dart';
import 'package:botseat_mobile/features/settings/token_usage_screen.dart';
import 'package:botseat_mobile/features/settings/tool_management_screen.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'tablet_shell_controller.dart';

/// Master-Detail Settings container for iPad wide canvas:
/// - Left column (300pt): [SettingsScreen] categories & enterprise-aware toggles
/// - Right column (expanded): currently selected settings sub-screen
///
/// Mirrors `_SettingsRouteRefreshHost` by refreshing account preferences & routines
/// once on entry, and falls back cleanly to single-column Settings when narrow (< 680pt).
class TabletSettingsPane extends StatefulWidget {
  const TabletSettingsPane({
    super.key,
    required this.shell,
    this.leadingAccessory,
  });

  final TabletShellController shell;
  final Widget? leadingAccessory;

  @override
  State<TabletSettingsPane> createState() => _TabletSettingsPaneState();
}

class _TabletSettingsPaneState extends State<TabletSettingsPane> {
  bool _refreshed = false;

  static const Set<String> _embeddableRoutes = <String>{
    AppRoutes.settingsNotifications,
    AppRoutes.settingsTimezone,
    AppRoutes.calendarSettings,
    AppRoutes.settingsModels,
    AppRoutes.settingsImageGeneration,
    AppRoutes.settingsTools,
    AppRoutes.settingsTokenUsage,
    AppRoutes.routines,
    AppRoutes.settingsNetwork,
    AppRoutes.account,
    AppRoutes.settingsAppearance,
  };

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

  String _resolveSection(AppController controller) {
    final candidate = widget.shell.selectedSettingsSection;
    final enterprise = controller.isEnterprise;
    if (candidate != null &&
        _embeddableRoutes.contains(candidate) &&
        !(enterprise && AppRoutes.personalOnly.contains(candidate))) {
      return candidate;
    }
    return enterprise ? AppRoutes.settingsTokenUsage : AppRoutes.settingsNotifications;
  }

  Widget _buildDetailScreen(String route) {
    switch (route) {
      case AppRoutes.settingsModels:
        return const ModelSettingsScreen(key: ValueKey<String>('tablet-detail-models'));
      case AppRoutes.settingsImageGeneration:
        return const ImageGenerationScreen(key: ValueKey<String>('tablet-detail-image-gen'));
      case AppRoutes.settingsTools:
        return const ToolManagementScreen(key: ValueKey<String>('tablet-detail-tools'));
      case AppRoutes.settingsTokenUsage:
        return const TokenUsageScreen(key: ValueKey<String>('tablet-detail-token-usage'));
      case AppRoutes.settingsAppearance:
        return const AppearanceSettingsScreen(key: ValueKey<String>('tablet-detail-appearance'));
      case AppRoutes.settingsTimezone:
        return const TimezoneSettingsScreen(key: ValueKey<String>('tablet-detail-timezone'));
      case AppRoutes.calendarSettings:
        return const CalendarSettingsScreen(key: ValueKey<String>('tablet-detail-calendar'));
      case AppRoutes.routines:
        return const RoutinesScreen(key: ValueKey<String>('tablet-detail-routines'));
      case AppRoutes.settingsNetwork:
        return const NetworkSettingsScreen(key: ValueKey<String>('tablet-detail-network'));
      case AppRoutes.account:
        return const AccountScreen(key: ValueKey<String>('tablet-detail-account'));
      case AppRoutes.settingsNotifications:
      default:
        return const NotificationSettingsScreen(key: ValueKey<String>('tablet-detail-notifications'));
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final p = BotSeatTheme.of(context).palette;

    return LayoutBuilder(
      builder: (context, constraints) {
        final masterDetail = constraints.maxWidth >= 680;
        if (!masterDetail) {
          return EmbeddedPaneHost(
            embedded: true,
            showBack: false,
            applyTopSafeArea: true,
            leadingAccessory: widget.leadingAccessory,
            maxContentWidth: 640,
            child: const SettingsScreen(key: ValueKey<String>('tablet-settings-screen')),
          );
        }

        final activeDetailRoute = _resolveSection(controller);
        return Row(
          key: const ValueKey<String>('tablet-settings-master-detail'),
          children: <Widget>[
            SizedBox(
              width: 300,
              child: DecoratedBox(
                decoration: BoxDecoration(
                  border: Border(right: BorderSide(color: p.hairline, width: 0.75)),
                ),
                child: EmbeddedPaneHost(
                  embedded: true,
                  showBack: false,
                  applyTopSafeArea: true,
                  leadingAccessory: widget.leadingAccessory,
                  onNavigate: (route, _) {
                    final match = AppRoutes.match(route);
                    if (match != null && _embeddableRoutes.contains(match.pattern)) {
                      if (controller.isEnterprise && AppRoutes.personalOnly.contains(match.pattern)) {
                        widget.shell.selectSettingsSection(AppRoutes.settingsTokenUsage);
                      } else {
                        widget.shell.selectSettingsSection(match.pattern);
                      }
                      return true;
                    }
                    return false;
                  },
                  child: const SettingsScreen(key: ValueKey<String>('tablet-settings-screen')),
                ),
              ),
            ),
            Expanded(
              child: EmbeddedPaneHost(
                embedded: true,
                showBack: false,
                applyTopSafeArea: true,
                maxContentWidth: 680,
                child: _buildDetailScreen(activeDetailRoute),
              ),
            ),
          ],
        );
      },
    );
  }
}
