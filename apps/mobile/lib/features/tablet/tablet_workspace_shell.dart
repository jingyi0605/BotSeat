import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/directory/directory_screen.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_workspace_screen.dart';
import 'package:botseat_mobile/features/plugins/plugins_screen.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'tablet_inspector_pane.dart';
import 'tablet_settings_pane.dart';
import 'tablet_shell_controller.dart';
import 'tablet_shortcuts.dart';
import 'tablet_sidebar_pane.dart';

/// Root responsive workspace host mounted at `/directory`.
///
/// Automatically switches between existing single-column [DirectoryScreen] on
/// compact viewports (`< 768pt`) and desktop-style [TabletWorkspaceShell] on
/// tablet / wide viewports (`>= 768pt`), sharing [TabletShellController] across
/// viewport transitions so active conversation & drafts stay intact.
class ResponsiveWorkspaceHost extends StatefulWidget {
  const ResponsiveWorkspaceHost({super.key});

  @override
  State<ResponsiveWorkspaceHost> createState() => _ResponsiveWorkspaceHostState();
}

class _ResponsiveWorkspaceHostState extends State<ResponsiveWorkspaceHost> {
  TabletShellController? _fallbackShell;
  bool? _wasCompact;

  @override
  void dispose() {
    _fallbackShell?.dispose();
    super.dispose();
  }

  TabletShellController _resolveShell(BuildContext context) {
    return TabletShellScope.maybeOf(context) ?? (_fallbackShell ??= TabletShellController());
  }

  @override
  Widget build(BuildContext context) {
    final layout = ResponsiveScope.of(context);
    final shell = _resolveShell(context);
    final isCompact = layout.isCompact;
    if (_wasCompact != null && _wasCompact != isCompact) {
      final transitionedToCompact = isCompact;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        final nav = Navigator.maybeOf(context);
        if (nav == null) return;
        if (!transitionedToCompact) {
          // Compact -> Tablet: converge redundant shell-hosted mobile routes back to root shell,
          // preserving fullscreen viewers (media/document/computer/share).
          if (nav.canPop()) {
            nav.popUntil((r) => r.isFirst || !TabletShellController.isShellHostedRoute(r.settings.name));
          }
        } else {
          // Tablet -> Compact: preserve explicitly selected chat if user was inside a conversation.
          final activeId = shell.selectedConversationId;
          if (shell.activeSection == TabletWorkspaceSection.chat && activeId != null && !nav.canPop()) {
            nav.pushNamed(AppRoutes.chatPath(activeId));
          }
        }
      });
    }
    _wasCompact = isCompact;
    if (isCompact) {
      return const DirectoryScreen();
    }
    return TabletWorkspaceShell(shell: shell);
  }
}

/// Desktop-style three-pane responsive shell for iPad and wide tablets:
/// - Collapsible Left Sidebar (`256-264pt`, docked on >= 768pt)
/// - Floating rounded Main Canvas (`12pt` radius, `6pt` outer gap)
/// - Collapsible Right Inspector (`360pt`, smartly docked when remaining canvas >= 560pt,
///   otherwise floated as a right-edge overlay drawer via a single GlobalKey instance).
class TabletWorkspaceShell extends StatefulWidget {
  const TabletWorkspaceShell({
    super.key,
    required this.shell,
  });

  final TabletShellController shell;

  @override
  State<TabletWorkspaceShell> createState() => _TabletWorkspaceShellState();
}

class _TabletWorkspaceShellState extends State<TabletWorkspaceShell> {
  /// Single inspector instance key so switching between docked and floating drawer
  /// preserves Cloud Computer preview state and activity timers.
  final GlobalKey _inspectorKey = GlobalKey(debugLabel: 'tablet-inspector-single');
  double _leftEdgeDragAccum = 0;
  double _rightEdgeDragAccum = 0;

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final layout = ResponsiveScope.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final reduceMotion = GlassQualityScope.reduceMotionOf(context);
    final animDuration = reduceMotion ? Duration.zero : const Duration(milliseconds: 240);

    return ListenableBuilder(
      listenable: Listenable.merge(<Listenable>[controller, widget.shell]),
      builder: (context, _) {
        widget.shell.syncSpaceScope(controller.activeSpace?.id);
        final shell = widget.shell;
        final convId = shell.resolvedConversationId(controller);
        final sidebarDocked = layout.canDockSidebar;
        final sidebarDockedAndOpen = sidebarDocked && shell.sidebarOpen;
        final inspectorActive = shell.activeSection == TabletWorkspaceSection.chat && shell.inspectorOpen;
        final inspectorDocked = inspectorActive &&
            layout.canDockInspector(sidebarDockedAndOpen: sidebarDockedAndOpen);
        final inspectorFloating = inspectorActive && !inspectorDocked;
        final sidebarFloating = !sidebarDocked && shell.sidebarOpen;

        final frameBg = p.isDark ? const Color(0xFF0E0E10) : p.settingsBackground;
        final margin = layout.canvasOuterMargin;
        final radius = layout.canvasCornerRadius;

        final Widget? collapsedSidebarExpandBtn = !shell.sidebarOpen
            ? GlassIconCapsuleButton(
                key: const ValueKey<String>('tablet-sidebar-expand'),
                icon: BotSeatIcons.sidebar,
                semanticLabel: s.tr('展开侧边栏', 'Expand sidebar'),
                onPressed: shell.toggleSidebar,
              )
            : null;

        final Widget inspectorWidget = TabletInspectorPane(
          key: _inspectorKey,
          shell: shell,
          conversationId: convId,
          width: layout.inspectorWidth,
          isFloatingOverlay: inspectorFloating,
        );

        final Widget mainCanvas = Container(
          key: const ValueKey<String>('tablet-main-canvas'),
          margin: EdgeInsets.fromLTRB(
            sidebarDockedAndOpen ? 0 : margin,
            margin,
            inspectorDocked ? 0 : margin,
            margin,
          ),
          decoration: BoxDecoration(
            color: p.background,
            borderRadius: BorderRadius.circular(radius),
            border: Border.all(color: p.hairline, width: 0.75),
          ),
          clipBehavior: Clip.antiAlias,
          child: _buildMainContent(
            context: context,
            controller: controller,
            shell: shell,
            convId: convId,
            collapsedSidebarExpandBtn: collapsedSidebarExpandBtn,
          ),
        );

        return TabletKeyboardShortcuts(
          shell: shell,
          controller: controller,
          onStopGeneration: () {
            if (!shell.invokeStopGeneration() && shell.inspectorOpen) {
              shell.setInspectorOpen(false);
            }
          },
          onDismissOverlay: () {
            if (shell.canPopInspector) {
              shell.popInspectorSubRoute();
            } else if (shell.inspectorOpen) {
              shell.setInspectorOpen(false);
            } else if (sidebarFloating) {
              shell.setSidebarOpen(false);
            } else {
              shell.invokeStopGeneration();
            }
          },
          child: GlassBudgetScope(
            child: ColoredBox(
              key: const ValueKey<String>('tablet-workspace-shell'),
              color: frameBg,
            child: Stack(
              children: <Widget>[
                // Docked multi-pane row
                Positioned.fill(
                  child: Row(
                    children: <Widget>[
                      if (sidebarDocked)
                        AnimatedContainer(
                          duration: animDuration,
                          curve: Curves.easeOutCubic,
                          width: shell.sidebarOpen ? layout.sidebarWidth : 0,
                          clipBehavior: Clip.hardEdge,
                          decoration: const BoxDecoration(),
                          child: IgnorePointer(
                            ignoring: !shell.sidebarOpen,
                            child: Visibility(
                              visible: shell.sidebarOpen,
                              maintainState: true,
                              child: OverflowBox(
                                alignment: Alignment.topLeft,
                                minWidth: layout.sidebarWidth,
                                maxWidth: layout.sidebarWidth,
                                child: TabletSidebarPane(
                                  shell: shell,
                                  width: layout.sidebarWidth,
                                ),
                              ),
                            ),
                          ),
                        ),
                      Expanded(child: mainCanvas),
                      if (inspectorDocked)
                        SizedBox(
                          width: layout.inspectorWidth,
                          child: inspectorWidget,
                        ),
                    ],
                  ),
                ),

                // Floating left sidebar drawer (when viewport cannot dock left sidebar)
                if (sidebarFloating) ...<Widget>[
                  Positioned.fill(
                    child: GestureDetector(
                      key: const ValueKey<String>('tablet-sidebar-scrim'),
                      behavior: HitTestBehavior.opaque,
                      onTap: () => shell.setSidebarOpen(false),
                      child: ColoredBox(color: Color.fromRGBO(0, 0, 0, p.isDark ? 0.42 : 0.18)),
                    ),
                  ),
                  Positioned(
                    top: 0,
                    bottom: 0,
                    left: 0,
                    width: layout.sidebarWidth,
                    child: TabletSidebarPane(
                      shell: shell,
                      width: layout.sidebarWidth,
                      isFloatingOverlay: true,
                      onAfterNavigate: () => shell.setSidebarOpen(false),
                    ),
                  ),
                ],

                // Floating right inspector drawer (when remaining canvas < 560pt)
                if (inspectorFloating) ...<Widget>[
                  Positioned.fill(
                    child: GestureDetector(
                      key: const ValueKey<String>('tablet-inspector-scrim'),
                      behavior: HitTestBehavior.opaque,
                      onTap: () => shell.setInspectorOpen(false),
                      child: ColoredBox(color: Color.fromRGBO(0, 0, 0, p.isDark ? 0.42 : 0.18)),
                    ),
                  ),
                  Positioned(
                    top: 0,
                    bottom: 0,
                    right: 0,
                    width: layout.inspectorWidth,
                    child: inspectorWidget,
                  ),
                ],

                // Left-edge swipe-in gesture when sidebar is collapsed
                if (!shell.sidebarOpen)
                  Positioned(
                    top: 0,
                    bottom: 0,
                    left: 0,
                    width: 24,
                    child: GestureDetector(
                      key: const ValueKey<String>('tablet-left-edge-gesture'),
                      behavior: HitTestBehavior.translucent,
                      onHorizontalDragStart: (_) => _leftEdgeDragAccum = 0,
                      onHorizontalDragUpdate: (d) => _leftEdgeDragAccum += d.delta.dx,
                      onHorizontalDragEnd: (d) {
                        if (_leftEdgeDragAccum > 36 || (d.primaryVelocity ?? 0) > 320) {
                          playHaptic(HapticEffect.selection);
                          shell.setSidebarOpen(true);
                        }
                      },
                    ),
                  ),

                // Right-edge swipe-in gesture when in chat and inspector is closed
                if (shell.activeSection == TabletWorkspaceSection.chat && !shell.inspectorOpen)
                  Positioned(
                    top: 0,
                    bottom: 0,
                    right: 0,
                    width: 24,
                    child: GestureDetector(
                      key: const ValueKey<String>('tablet-right-edge-gesture'),
                      behavior: HitTestBehavior.translucent,
                      onHorizontalDragStart: (_) => _rightEdgeDragAccum = 0,
                      onHorizontalDragUpdate: (d) => _rightEdgeDragAccum += d.delta.dx,
                      onHorizontalDragEnd: (d) {
                        if (_rightEdgeDragAccum < -36 || (d.primaryVelocity ?? 0) < -320) {
                          playHaptic(HapticEffect.selection);
                          shell.setInspectorOpen(true);
                        }
                      },
                    ),
                  ),
              ],
            ),
          ),
          ),
        );
      },
    );
  }

  Widget _buildMainContent({
    required BuildContext context,
    required AppController controller,
    required TabletShellController shell,
    required String? convId,
    required Widget? collapsedSidebarExpandBtn,
  }) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    final Widget? headerExpandBtn = !shell.sidebarOpen
        ? PaneHeaderIconButton(
            key: const ValueKey<String>('tablet-sidebar-expand-inline'),
            icon: BotSeatIcons.sidebar,
            semanticLabel: s.tr('展开侧边栏', 'Expand sidebar'),
            onPressed: shell.toggleSidebar,
          )
        : null;

    switch (shell.activeSection) {
      case TabletWorkspaceSection.chat:
        if (convId == null) {
          return Stack(
            children: <Widget>[
              Center(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Icon(BotSeatIcons.message, size: 42, color: p.faint),
                    const SizedBox(height: 12),
                    Text(s.tr('选择一个会话开始对话', 'Select a conversation to start'), style: theme.typography.rowTitle),
                    const SizedBox(height: 6),
                    Text(s.tr('或点击左上角 + 创建新对话', 'Or tap + to start a new conversation'),
                        style: theme.typography.secondary),
                    const SizedBox(height: 16),
                    PrimaryActionPill(
                      label: s.newConversation,
                      onPressed: () => Navigator.of(context).pushNamed(AppRoutes.conversationCreate),
                    ),
                  ],
                ),
              ),
              if (collapsedSidebarExpandBtn != null)
                Positioned(
                  top: MediaQuery.viewPaddingOf(context).top + BotSeatMetrics.topBarSafeGap,
                  left: BotSeatMetrics.barSideInset,
                  child: collapsedSidebarExpandBtn,
                ),
            ],
          );
        }
        return ChatScreen(
          key: ValueKey<String>('tablet-chat-$convId'),
          conversationId: convId,
          embeddedInShell: true,
          leadingAccessory: collapsedSidebarExpandBtn,
          inspectorOpen: shell.inspectorOpen,
          onToggleInspector: shell.toggleInspector,
          onOpenRunLog: (botId, runId) {
            if (runId != null && runId.isNotEmpty) {
              shell.pushInspectorSubRoute(
                InspectorSubRoute(kind: InspectorSubRouteKind.botRunDetail, botId: botId, runId: runId),
              );
            } else {
              shell.setInspectorOpen(true, initialTab: 'activity', initialRunLog: true);
            }
          },
          onOpenPlugins: shell.openPlugins,
        );

      case TabletWorkspaceSection.outcomes:
        return EmbeddedPaneHost(
          embedded: true,
          showBack: false,
          applyTopSafeArea: true,
          leadingAccessory: headerExpandBtn,
          child: OutcomesWorkspaceScreen(
            key: const ValueKey<String>('tablet-outcomes-workspace'),
            initialTab: shell.outcomesTab,
            initialGoalsSegment: shell.outcomesGoalsSegment,
            enableSwipeBack: false,
            onTabChanged: shell.setOutcomesTab,
          ),
        );

      case TabletWorkspaceSection.settings:
        return TabletSettingsPane(
          shell: shell,
          leadingAccessory: headerExpandBtn,
        );

      case TabletWorkspaceSection.plugins:
        return EmbeddedPaneHost(
          embedded: true,
          showBack: false,
          applyTopSafeArea: true,
          leadingAccessory: headerExpandBtn,
          maxContentWidth: 960,
          child: const PluginsScreen(key: ValueKey<String>('tablet-plugins-screen')),
        );
    }
  }
}
