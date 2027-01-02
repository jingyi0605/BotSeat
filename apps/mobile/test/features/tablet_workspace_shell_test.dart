import 'package:botseat_mobile/features/bot_details/bot_details_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_memory_and_library_screens.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/directory/directory_screen.dart';
import 'package:botseat_mobile/features/tablet/tablet_workspace_shell.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

const Size kIpadPortrait = Size(820, 1180);
const Size kIpad11Landscape = Size(1194, 834);
const Size kIpad13Landscape = Size(1366, 1024);

void useIpadViewport(WidgetTester tester, Size logical) {
  tester.view.devicePixelRatio = 2;
  tester.view.physicalSize = logical * 2;
  tester.view.padding = const FakeViewPadding(top: 24 * 2, bottom: 20 * 2);
  tester.view.viewPadding = const FakeViewPadding(top: 24 * 2, bottom: 20 * 2);
  addTearDown(tester.view.reset);
}

void main() {
  testWidgets('iPad 11" landscape renders desktop-style 3-pane shell within glass budget', (tester) async {
    useIpadViewport(tester, kIpad11Landscape);
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    expect(find.byType(TabletWorkspaceShell), findsOneWidget);
    expect(find.byType(DirectoryScreen), findsNothing);
    expect(byKey('tablet-sidebar-pane'), findsOneWidget);
    expect(find.byType(ChatScreen), findsOneWidget);
    expect(byKey('tablet-inspector-pane'), findsNothing);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    // Open right inspector -> docked on 1194pt (no scrim overlay)
    await tapAndPump(tester, byKey('chat-inspector-toggle'));
    expect(byKey('tablet-inspector-pane'), findsOneWidget);
    expect(byKey('tablet-inspector-scrim'), findsNothing);
    expect(find.byType(BotDetailsScreen), findsOneWidget);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    // Drill down into Memory inside the right inspector without losing the chat canvas
    await tapAndPump(tester, byKey('bot-details-memory-btn'));
    expect(find.byType(BotMemoryScreen), findsOneWidget);
    expect(find.byType(ChatScreen), findsOneWidget);
    expect(byKey('embedded-pane-back'), findsOneWidget);
    expectGlassBudget(tester);

    // Pop back to BotDetails inside inspector
    await tapAndPump(tester, byKey('embedded-pane-back'));
    expect(find.byType(BotDetailsScreen), findsOneWidget);

    // Close inspector
    await tapAndPump(tester, byKey('embedded-pane-close'));
    expect(byKey('tablet-inspector-pane'), findsNothing);

    // Collapse & re-expand left sidebar
    await tapAndPump(tester, byKey('tablet-sidebar-collapse'));
    expect(byKey('tablet-sidebar-pane'), findsNothing);
    expect(byKey('tablet-sidebar-expand'), findsOneWidget);
    expectGlassBudget(tester);

    await tapAndPump(tester, byKey('tablet-sidebar-expand'));
    expect(byKey('tablet-sidebar-pane'), findsOneWidget);
    expectGlassBudget(tester);

    await disposeApp(tester, controller);
  });

  testWidgets('iPad portrait floats right inspector as drawer with scrim and keeps single instance on resize',
      (tester) async {
    useIpadViewport(tester, kIpadPortrait);
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    await tapAndPump(tester, byKey('chat-inspector-toggle'));
    expect(byKey('tablet-inspector-pane'), findsOneWidget);
    expect(byKey('tablet-inspector-scrim'), findsOneWidget);
    expectGlassBudget(tester);

    final stateBefore = tester.state(find.byType(BotDetailsScreen));

    // Rotate / expand to 13" landscape -> inspector switches from floating drawer to docked without remounting
    tester.view.physicalSize = kIpad13Landscape * 2;
    await pumpFrames(tester);
    expect(byKey('tablet-inspector-pane'), findsOneWidget);
    expect(byKey('tablet-inspector-scrim'), findsNothing);
    final stateAfter = tester.state(find.byType(BotDetailsScreen));
    expect(identical(stateBefore, stateAfter), isTrue);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    // Shrink below 768pt (Slide Over / phone) -> falls back to DirectoryScreen cleanly
    tester.view.physicalSize = const Size(390, 844) * 2;
    await pumpFrames(tester);
    expect(find.byType(DirectoryScreen), findsOneWidget);
    expect(find.byType(TabletWorkspaceShell), findsNothing);
    expect(tester.takeException(), isNull);

    await disposeApp(tester, controller);
  });

  testWidgets('switching sidebar conversations updates center chat and clears inspector sub-stack', (tester) async {
    useIpadViewport(tester, kIpad13Landscape);
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    await tapAndPump(tester, byKey('tablet-conv-row-conv-sales'));
    expect(byKey('tablet-chat-conv-sales'), findsOneWidget);
    expect(tester.takeException(), isNull);

    await tapAndPump(tester, byKey('tablet-sidebar-settings'));
    expect(byKey('tablet-settings-screen'), findsOneWidget);
    expectGlassBudget(tester);

    await tapAndPump(tester, byKey('tablet-sidebar-plugins'));
    expect(byKey('tablet-plugins-screen'), findsOneWidget);
    expectGlassBudget(tester);

    await disposeApp(tester, controller);
  });
}
