import 'package:botseat_mobile/features/outcomes/goals_tab.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_workspace_screen.dart';
import 'package:botseat_mobile/features/tablet/tablet_shell_controller.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('TabletShellController', () {
    test('resolves default conversation and switches section / conversation cleanly', () {
      final app = AppController();
      addTearDown(app.dispose);
      final shell = TabletShellController();
      addTearDown(shell.dispose);

      final first = shell.resolvedConversationId(app);
      expect(first, isNotNull);

      shell.selectConversation('conv-engineer');
      expect(shell.selectedConversationId, 'conv-engineer');
      expect(shell.activeSection, TabletWorkspaceSection.chat);

      shell.pushInspectorSubRoute(
        const InspectorSubRoute(kind: InspectorSubRouteKind.botMemory, botId: 'bot-engineer'),
      );
      expect(shell.inspectorOpen, isTrue);
      expect(shell.canPopInspector, isTrue);

      // Switching conversation clears stale inspector sub-route stack.
      shell.selectConversation('conv-researcher');
      expect(shell.canPopInspector, isFalse);

      // Switching away from chat closes inspector.
      shell.openOutcomes(tab: OutcomesTab.calendar);
      expect(shell.activeSection, TabletWorkspaceSection.outcomes);
      expect(shell.outcomesTab, OutcomesTab.calendar);
      expect(shell.inspectorOpen, isFalse);
    });

    test('syncFromRouteName mirrors compact routes and deep links', () {
      final shell = TabletShellController();
      addTearDown(shell.dispose);

      shell.syncFromRouteName('/chat/conv-sales');
      expect(shell.activeSection, TabletWorkspaceSection.chat);
      expect(shell.selectedConversationId, 'conv-sales');

      shell.syncFromRouteName('/outcomes?tab=needs-me');
      expect(shell.activeSection, TabletWorkspaceSection.outcomes);
      expect(shell.outcomesGoalsSegment, GoalsSegment.needsMe);

      shell.syncFromRouteName('/settings');
      expect(shell.activeSection, TabletWorkspaceSection.settings);

      shell.syncFromRouteName('/plugins');
      expect(shell.activeSection, TabletWorkspaceSection.plugins);
    });

    test('selectAdjacentConversation wraps cleanly and syncSpaceScope resets stale state', () {
      final app = AppController();
      addTearDown(app.dispose);
      final shell = TabletShellController();
      addTearDown(shell.dispose);

      final start = shell.resolvedConversationId(app)!;
      final next = shell.selectAdjacentConversation(app, delta: 1);
      expect(next, isNotNull);
      expect(next, isNot(start));

      final back = shell.selectAdjacentConversation(app, delta: -1);
      expect(back, start);

      shell.syncSpaceScope('space-personal');
      shell.setInspectorOpen(true);
      shell.syncSpaceScope('space-xinghe');
      expect(shell.selectedConversationId, isNull);
      expect(shell.inspectorOpen, isFalse);
    });
  });
}
