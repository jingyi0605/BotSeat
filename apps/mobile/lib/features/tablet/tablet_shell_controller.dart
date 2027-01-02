import 'package:botseat_mobile/features/outcomes/goals_tab.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_workspace_screen.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/widgets.dart';

/// Top-level main canvas sections hosted inside the desktop-style tablet shell.
enum TabletWorkspaceSection { chat, outcomes, settings, plugins }

/// Sub-pages that drill down inside the right inspector pane without replacing the main chat.
enum InspectorSubRouteKind {
  botMemory,
  botSettings,
  botLibrary,
  botRunDetail,
  memberBotDetails,
}

/// One entry in the right inspector's internal navigation stack.
@immutable
class InspectorSubRoute {
  const InspectorSubRoute({
    required this.kind,
    required this.botId,
    this.runId,
    this.initialTask,
    this.initialTab,
  });

  final InspectorSubRouteKind kind;
  final String botId;
  final String? runId;
  final ActivityRunRecord? initialTask;
  final String? initialTab;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is InspectorSubRoute &&
          other.kind == kind &&
          other.botId == botId &&
          other.runId == runId &&
          other.initialTab == initialTab;

  @override
  int get hashCode => Object.hash(kind, botId, runId, initialTab);
}

/// Persistent workspace navigation & pane state shared across viewport class transitions.
///
/// Hosted above the responsive boundary so dragging iPadOS Split View / Stage Manager
/// across `768pt` preserves the active conversation, section, and inspector state.
class TabletShellController extends ChangeNotifier {
  TabletWorkspaceSection _activeSection = TabletWorkspaceSection.chat;
  String? _selectedConversationId;
  bool _sidebarOpen = true;
  bool _inspectorOpen = false;
  String? _inspectorInitialTab;
  bool _inspectorInitialRunLog = false;
  OutcomesTab _outcomesTab = OutcomesTab.goals;
  GoalsSegment _outcomesGoalsSegment = GoalsSegment.overview;
  String? _selectedSettingsSection;
  String? _lastSpaceScopeId;
  VoidCallback? _activeStopGenerationHandler;
  final List<InspectorSubRoute> _inspectorStack = <InspectorSubRoute>[];

  /// Returns true if [routeName] maps to a primary section/panel hosted directly
  /// inside [TabletWorkspaceShell] (so tablet deep links should route inside the shell
  /// instead of pushing a duplicate fullscreen mobile route).
  static bool isShellHostedRoute(String? routeName) {
    final match = AppRoutes.match(routeName);
    if (match == null) return false;
    return switch (match.pattern) {
      AppRoutes.directory ||
      AppRoutes.chat ||
      AppRoutes.outcomes ||
      AppRoutes.settings ||
      AppRoutes.plugins ||
      AppRoutes.botDetails =>
        true,
      _ => false,
    };
  }

  /// Registers or clears the active embedded ChatScreen stop-generation callback
  /// so `Cmd+Shift+.` / `Esc` can interrupt streaming replies.
  void setStopGenerationHandler(VoidCallback? handler) {
    _activeStopGenerationHandler = handler;
  }

  /// Invokes the active stop-generation callback if a reply is currently streaming.
  bool invokeStopGeneration() {
    final handler = _activeStopGenerationHandler;
    if (handler == null) return false;
    handler();
    return true;
  }

  /// Persists the active Outcomes workspace tab across section switches and resizes.
  void setOutcomesTab(OutcomesTab tab) {
    if (_outcomesTab == tab) return;
    _outcomesTab = tab;
    _notifySafely();
  }

  TabletWorkspaceSection get activeSection => _activeSection;
  String? get selectedConversationId => _selectedConversationId;
  bool get sidebarOpen => _sidebarOpen;
  bool get inspectorOpen => _inspectorOpen;
  String? get inspectorInitialTab => _inspectorInitialTab;
  bool get inspectorInitialRunLog => _inspectorInitialRunLog;
  OutcomesTab get outcomesTab => _outcomesTab;
  GoalsSegment get outcomesGoalsSegment => _outcomesGoalsSegment;
  String? get selectedSettingsSection => _selectedSettingsSection;
  List<InspectorSubRoute> get inspectorStack => List<InspectorSubRoute>.unmodifiable(_inspectorStack);
  bool get canPopInspector => _inspectorStack.isNotEmpty;

  /// Resolves the conversation to display in the main chat canvas without mutating during build.
  String? resolvedConversationId(AppController controller) {
    final current = _selectedConversationId;
    if (current != null &&
        (controller.conversationById(current) != null || controller.sideChatByChannelId(current) != null)) {
      return current;
    }
    for (final bot in controller.pinnedBots) {
      final dm = controller.conversationForBot(bot.id);
      if (dm != null && !dm.hiddenFromSidebar) return dm.id;
    }
    for (final c in controller.conversations) {
      if (!c.hiddenFromSidebar) return c.id;
    }
    return controller.conversations.isNotEmpty ? controller.conversations.first.id : null;
  }

  /// Syncs workspace scope; clears stale selection & inspector stack when user switches space.
  /// Safe to call during build (mutates synchronously without triggering mid-build notifications).
  void syncSpaceScope(String? spaceScopeId, {bool notify = false}) {
    if (_lastSpaceScopeId == spaceScopeId) return;
    final hadPrevious = _lastSpaceScopeId != null;
    _lastSpaceScopeId = spaceScopeId;
    if (!hadPrevious) return;
    _selectedConversationId = null;
    _inspectorOpen = false;
    _inspectorStack.clear();
    _selectedSettingsSection = null;
    if (notify) _notifySafely();
  }

  void _notifySafely() {
    SchedulerPhase? phase;
    try {
      phase = SchedulerBinding.instance.schedulerPhase;
    } catch (_) {
      // Pure unit tests without WidgetsFlutterBinding initialized.
    }
    if (phase == SchedulerPhase.persistentCallbacks || phase == SchedulerPhase.midFrameMicrotasks) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!_disposed) notifyListeners();
      });
      return;
    }
    notifyListeners();
  }

  bool _disposed = false;

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }

  void selectConversation(
    String conversationId, {
    bool openChatSection = true,
    bool resetInspectorStack = true,
  }) {
    final changedConv = _selectedConversationId != conversationId;
    final changedSection = openChatSection && _activeSection != TabletWorkspaceSection.chat;
    final clearedStack = resetInspectorStack && changedConv && _inspectorStack.isNotEmpty;
    if (!changedConv && !changedSection && !clearedStack) return;
    _selectedConversationId = conversationId;
    if (openChatSection) _activeSection = TabletWorkspaceSection.chat;
    if (resetInspectorStack && changedConv) {
      _inspectorStack.clear();
      _inspectorInitialTab = null;
      _inspectorInitialRunLog = false;
    }
    notifyListeners();
  }

  void setSection(TabletWorkspaceSection section) {
    if (_activeSection == section) return;
    _activeSection = section;
    if (section != TabletWorkspaceSection.chat && _inspectorOpen) {
      _inspectorOpen = false;
      _inspectorStack.clear();
    }
    notifyListeners();
  }

  void openOutcomes({OutcomesTab? tab, GoalsSegment? goalsSegment}) {
    _activeSection = TabletWorkspaceSection.outcomes;
    if (tab != null) _outcomesTab = tab;
    if (goalsSegment != null) _outcomesGoalsSegment = goalsSegment;
    if (_inspectorOpen) {
      _inspectorOpen = false;
      _inspectorStack.clear();
    }
    notifyListeners();
  }

  void openSettings({String? sectionKey}) {
    _activeSection = TabletWorkspaceSection.settings;
    if (sectionKey != null) _selectedSettingsSection = sectionKey;
    if (_inspectorOpen) {
      _inspectorOpen = false;
      _inspectorStack.clear();
    }
    notifyListeners();
  }

  void selectSettingsSection(String sectionKey) {
    if (_selectedSettingsSection == sectionKey) return;
    _selectedSettingsSection = sectionKey;
    notifyListeners();
  }

  void openPlugins() => setSection(TabletWorkspaceSection.plugins);

  void setSidebarOpen(bool open) {
    if (_sidebarOpen == open) return;
    _sidebarOpen = open;
    notifyListeners();
  }

  void toggleSidebar() => setSidebarOpen(!_sidebarOpen);

  void setInspectorOpen(
    bool open, {
    String? initialTab,
    bool initialRunLog = false,
  }) {
    final tabChanged = initialTab != null && _inspectorInitialTab != initialTab;
    final runLogChanged = open && _inspectorInitialRunLog != initialRunLog;
    if (_inspectorOpen == open && !tabChanged && !runLogChanged) return;
    _inspectorOpen = open;
    if (open) {
      if (initialTab != null) _inspectorInitialTab = initialTab;
      _inspectorInitialRunLog = initialRunLog;
    } else {
      _inspectorStack.clear();
      _inspectorInitialTab = null;
      _inspectorInitialRunLog = false;
    }
    notifyListeners();
  }

  void toggleInspector({String? initialTab, bool initialRunLog = false}) {
    if (_inspectorOpen) {
      setInspectorOpen(false);
    } else {
      setInspectorOpen(true, initialTab: initialTab, initialRunLog: initialRunLog);
    }
  }

  void pushInspectorSubRoute(InspectorSubRoute route) {
    _inspectorOpen = true;
    _inspectorStack.add(route);
    notifyListeners();
  }

  bool popInspectorSubRoute() {
    if (_inspectorStack.isEmpty) return false;
    _inspectorStack.removeLast();
    notifyListeners();
    return true;
  }

  void clearInspectorStack() {
    if (_inspectorStack.isEmpty) return;
    _inspectorStack.clear();
    notifyListeners();
  }

  /// Moves selection to the previous (`delta = -1`) or next (`delta = 1`) visible conversation.
  String? selectAdjacentConversation(AppController controller, {required int delta}) {
    final ordered = _orderedVisibleConversations(controller);
    if (ordered.isEmpty) return null;
    final current = resolvedConversationId(controller);
    final idx = current == null ? -1 : ordered.indexWhere((c) => c.id == current);
    final nextIdx = idx < 0 ? 0 : (idx + delta) % ordered.length;
    final target = ordered[nextIdx < 0 ? nextIdx + ordered.length : nextIdx];
    selectConversation(target.id);
    controller.markConversationRead(target.id);
    return target.id;
  }

  List<ConversationSummary> _orderedVisibleConversations(AppController controller) {
    final out = <ConversationSummary>[];
    final seen = <String>{};
    for (final bot in controller.pinnedBots) {
      final dm = controller.conversationForBot(bot.id);
      if (dm != null && !dm.hiddenFromSidebar && seen.add(dm.id)) {
        out.add(dm);
      }
    }
    for (final c in controller.conversations) {
      if (!c.hiddenFromSidebar && seen.add(c.id)) {
        out.add(c);
      }
    }
    return out;
  }

  /// Mirrors navigation events from compact routes or deep links into shell state.
  /// Safe to invoke from [NavigatorObserver.didPush] during initial route build.
  void syncFromRouteName(String? routeName) {
    final match = AppRoutes.match(routeName);
    if (match == null) return;
    switch (match.pattern) {
      case AppRoutes.chat:
        final id = match.id;
        if (id != null && id.isNotEmpty) {
          _selectedConversationId = id;
          _activeSection = TabletWorkspaceSection.chat;
          _inspectorStack.clear();
          _notifySafely();
        }
      case AppRoutes.outcomes:
        final tabRaw = match.query['tab'];
        _activeSection = TabletWorkspaceSection.outcomes;
        _outcomesTab = OutcomesTabX.parse(tabRaw);
        _outcomesGoalsSegment = tabRaw == 'needs-me' ? GoalsSegment.needsMe : GoalsSegment.overview;
        _inspectorOpen = false;
        _inspectorStack.clear();
        _notifySafely();
      case AppRoutes.settings:
        _activeSection = TabletWorkspaceSection.settings;
        _inspectorOpen = false;
        _inspectorStack.clear();
        _notifySafely();
      case AppRoutes.plugins:
        _activeSection = TabletWorkspaceSection.plugins;
        _inspectorOpen = false;
        _inspectorStack.clear();
        _notifySafely();
      case AppRoutes.botDetails:
        final botId = match.id;
        if (botId != null && botId.isNotEmpty) {
          _inspectorOpen = true;
          _inspectorInitialTab = match.query['tab'];
          _inspectorInitialRunLog = match.query['runLog'] == '1';
          _notifySafely();
        }
      default:
        break;
    }
  }
}

/// Inherited notifier exposing [TabletShellController] to the workspace subtree.
class TabletShellScope extends InheritedNotifier<TabletShellController> {
  const TabletShellScope({
    super.key,
    required TabletShellController controller,
    required super.child,
  }) : super(notifier: controller);

  static TabletShellController of(BuildContext context) {
    final scope = context.dependOnInheritedWidgetOfExactType<TabletShellScope>();
    assert(scope != null, 'TabletShellScope.of() called without a TabletShellScope ancestor');
    return scope!.notifier!;
  }

  static TabletShellController? maybeOf(BuildContext context) {
    return context.dependOnInheritedWidgetOfExactType<TabletShellScope>()?.notifier;
  }
}
