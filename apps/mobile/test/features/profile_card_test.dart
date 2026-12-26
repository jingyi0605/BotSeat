import 'package:botseat_mobile/router/app_routes.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

void main() {
  group('Account card profile editing', () {
    testWidgets('edits the username from the account page', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.account);

      // The account name stays visible but is not an edit target.
      expect(find.textContaining('@${controller.user!.username}'), findsOneWidget);
      await tapAndPump(tester, byKey('profile-name-row'), frames: 12);
      expect(byKey('profile-name-field'), findsOneWidget);

      await tester.enterText(find.descendant(of: byKey('profile-name-field'), matching: find.byType(EditableText)), '  Alice  ');
      await tapAndPump(tester, byKey('profile-name-save'), frames: 12);

      expect(controller.user?.displayName, 'Alice');
      expect(find.text('Alice'), findsWidgets);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('sets and clears the form of address bots use', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final displayBefore = controller.user!.displayName;
      await pumpRoute(tester, controller, AppRoutes.account);

      Future<void> enter(String text) async {
        await tapAndPump(tester, byKey('profile-address-row'), frames: 12);
        await tester.enterText(
            find.descendant(of: byKey('profile-name-field'), matching: find.byType(EditableText)), text);
        await tapAndPump(tester, byKey('profile-name-save'), frames: 12);
      }

      await enter('  Sam ');
      expect(controller.user?.addressName, 'Sam');
      expect(controller.user?.displayName, displayBefore);

      await enter('');
      expect(controller.user?.addressName, isNull);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('avatar opens the photo sheet and removes an existing avatar', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      controller.updateUserProfile(avatarUrl: '/api/v0/profile/avatar?v=abc');
      await pumpRoute(tester, controller, AppRoutes.account);

      await tapAndPump(tester, byKey('profile-avatar-row'), frames: 12);
      expect(find.text('从相册选择'), findsOneWidget);
      expect(find.text('移除头像'), findsOneWidget);
      await tapAndPump(tester, find.text('移除头像'), frames: 12);

      expect(controller.user?.avatarUrl, isNull);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('is hidden in enterprise spaces', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController(enterprise: true);
      await pumpRoute(tester, controller, AppRoutes.account);
      expect(byKey('profile-avatar-row'), findsNothing);
      await disposeApp(tester, controller);
    });
  });
}
