import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/account/account_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_settings_screen.dart';
import 'package:botseat_mobile/features/chat/chat_composer.dart';
import 'package:botseat_mobile/features/chat/chat_state.dart';
import 'package:botseat_mobile/features/settings/model_settings_screen.dart';
import 'package:botseat_mobile/features/settings/token_usage_screen.dart';
import 'package:botseat_mobile/features/tablet/tablet_popover_menu.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

const Size kIpad13Landscape = Size(1366, 1024);

void useIpadViewport(WidgetTester tester, [Size logical = kIpad13Landscape]) {
  tester.view.devicePixelRatio = 2;
  tester.view.physicalSize = logical * 2;
  tester.view.padding = const FakeViewPadding(top: 24 * 2, bottom: 20 * 2);
  tester.view.viewPadding = const FakeViewPadding(top: 24 * 2, bottom: 20 * 2);
  addTearDown(tester.view.reset);
}

void main() {
  testWidgets('showLiquidGlassSheet constrains width <= 560pt on iPad', (tester) async {
    useIpadViewport(tester);
    final controller = makeController();
    late BuildContext captured;

    await pumpScreen(
      tester,
      controller,
      GlassBudgetScope(
        child: Builder(
          builder: (context) {
            captured = context;
            return const SizedBox.expand();
          },
        ),
      ),
    );

    showLiquidGlassSheet<void>(
      context: captured,
      builder: (_) => const Center(child: Text('Tablet Sheet Content')),
    );
    await pumpFrames(tester);

    final sheetFinder = byKey('liquid-glass-sheet');
    expect(sheetFinder, findsOneWidget);
    final sheetSize = tester.getSize(sheetFinder);
    expect(sheetSize.width, lessThanOrEqualTo(560.0));
    expect(sheetSize.width, greaterThanOrEqualTo(500.0));
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    await disposeApp(tester, controller);
  });

  testWidgets('showAnchoredGlassMenu opens within viewport bounds and returns selection', (tester) async {
    useIpadViewport(tester);
    final controller = makeController();
    late BuildContext captured;
    String? picked;

    await pumpScreen(
      tester,
      controller,
      GlassBudgetScope(
        child: Builder(
          builder: (context) {
            captured = context;
            return const SizedBox.expand();
          },
        ),
      ),
    );

    showAnchoredGlassMenu<String>(
      context: captured,
      anchor: const Offset(1320, 990), // near bottom-right edge -> must clamp inside viewport
      items: const <AnchoredMenuItem<String>>[
        AnchoredMenuItem<String>(value: 'pin', label: 'Pin', icon: BotSeatIcons.pin),
        AnchoredMenuItem<String>(value: 'delete', label: 'Delete', icon: BotSeatIcons.trash, destructive: true),
      ],
    ).then((v) => picked = v);
    await pumpFrames(tester);

    final menuRect = tester.getRect(byKey('anchored-glass-menu'));
    expect(menuRect.right, lessThanOrEqualTo(kIpad13Landscape.width));
    expect(menuRect.bottom, lessThanOrEqualTo(kIpad13Landscape.height));
    expectGlassBudget(tester);

    await tester.tap(find.text('Pin'));
    await pumpFrames(tester);
    expect(picked, 'pin');

    await disposeApp(tester, controller);
  });

  testWidgets('Master-detail settings shows 2 columns and enforces enterprise space hiding', (tester) async {
    useIpadViewport(tester);
    final personal = makeController(enterprise: false);
    await pumpRoute(tester, personal, AppRoutes.directory);

    await tapAndPump(tester, byKey('tablet-sidebar-settings'));
    expect(byKey('tablet-settings-master-detail'), findsOneWidget);
    expect(byKey('settings-ai-models'), findsOneWidget);

    await tapAndPump(tester, byKey('settings-ai-models'));
    expect(find.byType(ModelSettingsScreen), findsOneWidget);
    expectGlassBudget(tester);
    await disposeApp(tester, personal);

    final enterprise = makeController(enterprise: true);
    await pumpRoute(tester, enterprise, AppRoutes.directory);
    await tapAndPump(tester, byKey('tablet-sidebar-settings'));
    expect(byKey('tablet-settings-master-detail'), findsOneWidget);
    expect(byKey('settings-ai-models'), findsNothing);
    expect(find.byType(TokenUsageScreen), findsOneWidget);
    expectGlassBudget(tester);
    await disposeApp(tester, enterprise);
  });

  testWidgets('Outcomes workspace uses top segmented bar inside tablet shell', (tester) async {
    useIpadViewport(tester);
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    await tapAndPump(tester, byKey('tablet-sidebar-outcomes'));
    expect(byKey('tablet-outcomes-top-bar'), findsOneWidget);
    expect(byKey('tablet-outcomes-seg'), findsOneWidget);
    expect(byKey('outcomes-bottom-bar'), findsNothing);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    await disposeApp(tester, controller);
  });

  testWidgets('Hardware keyboard shortcuts toggle sidebar, inspector, settings, outcomes, and adjacent chats',
      (tester) async {
    useIpadViewport(tester);
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    // Cmd + \ collapses then re-expands sidebar
    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.backslash);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.backslash);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await pumpFrames(tester);
    expect(byKey('tablet-sidebar-pane'), findsNothing);

    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.backslash);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.backslash);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await pumpFrames(tester);
    expect(byKey('tablet-sidebar-pane'), findsOneWidget);

    // Cmd + Shift + I opens right inspector; Escape closes it
    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.keyI);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.keyI);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await pumpFrames(tester);
    expect(byKey('tablet-inspector-pane'), findsOneWidget);

    await tester.sendKeyDownEvent(LogicalKeyboardKey.escape);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.escape);
    await pumpFrames(tester);
    expect(byKey('tablet-inspector-pane'), findsNothing);

    // Cmd + , opens settings
    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.comma);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.comma);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await pumpFrames(tester);
    expect(byKey('tablet-settings-master-detail'), findsOneWidget);

    // Cmd + ] switches to next conversation (and returns to chat)
    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.bracketRight);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.bracketRight);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await pumpFrames(tester);
    expect(byKey('tablet-settings-master-detail'), findsNothing);

    await disposeApp(tester, controller);
  });

  testWidgets('ChatComposer hardware Enter respects IME composing and Shift+Enter inserts newline', (tester) async {
    useIpadViewport(tester);
    final controller = makeController();
    final submissions = <ComposerSubmission>[];

    await pumpScreen(
      tester,
      controller,
      GlassBudgetScope(
        child: Align(
          alignment: Alignment.bottomCenter,
          child: ChatComposer(
            channelId: 'conv-ime-test',
            placeholder: 'Ask',
            onSend: submissions.add,
          ),
        ),
      ),
    );

    final editableFinder = find.descendant(
      of: byKey('composer-text-input'),
      matching: find.byType(EditableText),
    );
    await tester.tap(byKey('composer-input-area'));
    await pumpFrames(tester, frames: 3);

    final editable = tester.widget<EditableText>(editableFinder);
    // Simulate active Chinese IME composition ("nihao" composing range 0..5)
    editable.controller.value = const TextEditingValue(
      text: 'nihao',
      selection: TextSelection.collapsed(offset: 5),
      composing: TextRange(start: 0, end: 5),
    );
    await tester.pump();

    await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(submissions, isEmpty, reason: 'IME composing Enter must never prematurely submit');

    // Clear composition and test Shift+Enter inserts newline instead of submitting
    editable.controller.value = const TextEditingValue(
      text: '你好',
      selection: TextSelection.collapsed(offset: 2),
      composing: TextRange.empty,
    );
    await tester.pump();

    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
    expect(submissions, isEmpty);
    expect(editable.controller.text, '你好\n');

    // Plain Enter without composing submits the message
    await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await pumpFrames(tester, frames: 3);
    expect(submissions.length, 1);
    expect(submissions.single.text, '你好');

    await disposeApp(tester, controller);
  });

  testWidgets('Inspector BotSettings and BotMemory stay within glass budget and preserve shell', (tester) async {
    useIpadViewport(tester);
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    await tapAndPump(tester, byKey('chat-inspector-toggle'));
    await tapAndPump(tester, byKey('bot-details-settings-btn'));
    expect(find.byType(BotSettingsScreen), findsOneWidget);
    expect(byKey('tablet-workspace-shell'), findsOneWidget);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    // Back returns cleanly to BotDetails inside inspector
    await tapAndPump(tester, byKey('embedded-pane-back'));
    await tapAndPump(tester, byKey('bot-details-memory-btn'));
    expect(byKey('memory-add-btn'), findsOneWidget);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    await disposeApp(tester, controller);
  });

  testWidgets('Embedded Outcomes exposes Goals search, Calendar controls, persists tab, and Notes fits 768pt portrait',
      (tester) async {
    useIpadViewport(tester, const Size(768, 1024));
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    await tapAndPump(tester, byKey('tablet-sidebar-outcomes'));
    expect(byKey('goals-search-button'), findsOneWidget);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    // Switch to Calendar tab -> month title, Today, and Calendar settings remain accessible
    await tapAndPump(tester, find.text('日历'));
    expect(byKey('calendar-month-title'), findsOneWidget);
    expect(byKey('calendar-today'), findsOneWidget);
    expect(byKey('calendar-settings-button'), findsOneWidget);
    expect(tester.takeException(), isNull);

    // Switch to Chat and back to Outcomes -> Calendar tab is preserved
    await tapAndPump(tester, byKey('tablet-conv-row-conv-sales'));
    await tapAndPump(tester, byKey('tablet-sidebar-outcomes'));
    expect(byKey('calendar-month-title'), findsOneWidget);

    // Switch to Notes at 768pt with left sidebar open (canvas ~506pt) -> no overflow
    await tapAndPump(tester, find.text('笔记'));
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    await disposeApp(tester, controller);
  });

  testWidgets('Master-detail Settings opens AccountScreen in right pane without pushing fullscreen', (tester) async {
    useIpadViewport(tester);
    final controller = makeController();
    await pumpRoute(tester, controller, AppRoutes.directory);

    await tapAndPump(tester, byKey('tablet-sidebar-settings'));
    await tapAndPump(tester, byKey('settings-account-card-tap'));
    expect(find.byType(AccountScreen), findsOneWidget);
    expect(byKey('tablet-settings-master-detail'), findsOneWidget);
    expect(tester.takeException(), isNull);
    expectGlassBudget(tester);

    await disposeApp(tester, controller);
  });
}
