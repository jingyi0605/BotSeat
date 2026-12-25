import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/auth/sign_in_screen.dart';
import 'package:botseat_mobile/features/directory/directory_screen.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

const PreviewSignInDelegate _fast = PreviewSignInDelegate(latency: Duration(milliseconds: 20));

Finder _key(String key) => find.byKey(ValueKey<String>(key));

/// Step is mounted, no overflow / build errors, and the glass budget holds.
void _expectCleanStep(WidgetTester tester, SignInStep step) {
  final finder = _key('sign-in-${step.name}');
  expect(finder, findsOneWidget);
  expect(tester.takeException(), isNull);
  final registry = GlassBudgetScope.maybeOf(tester.element(finder));
  expect(registry, isNotNull);
  expect(registry!.activeCount, lessThanOrEqualTo(kMaxLiveGlassSurfaces));
}

Future<void> _tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.pump();
  await tester.tap(_key(key));
  await pumpFrames(tester);
}

Future<void> _enter(WidgetTester tester, String key, String text) async {
  await tester.ensureVisible(_key(key));
  await tester.enterText(_key(key), text);
  await tester.pump();
}

void main() {
  const viewports = <String, Size>{'412x915': kPixel9ProXl, '440x956': kIphoneProMax};
  const brightnesses = <Brightness>[Brightness.light, Brightness.dark];

  for (final viewport in viewports.entries) {
    for (final brightness in brightnesses) {
      testWidgets('sign-in walks all four steps cleanly (${viewport.key}, ${brightness.name})', (tester) async {
        useViewport(tester, logical: viewport.value);
        final controller = makeController(brightness: brightness);
        await pumpScreen(tester, controller, const SignInScreen(delegate: _fast));

        // Welcome: hero + bottom-anchored CTA.
        _expectCleanStep(tester, SignInStep.welcome);
        final cta = tester.getRect(_key('sign-in-start'));
        expect(cta.top, greaterThan(viewport.value.height * 0.65), reason: 'CTA anchors to the bottom');
        expect(cta.bottom, lessThanOrEqualTo(viewport.value.height));
        await _tap(tester, 'sign-in-start');

        // Server.
        _expectCleanStep(tester, SignInStep.server);
        expect(_key('sign-in-enterprise-check'), findsOneWidget);
        await _enter(tester, 'sign-in-server-field', 'https://botseat.example.com');
        await _tap(tester, 'sign-in-probe');

        // Credentials.
        _expectCleanStep(tester, SignInStep.credentials);
        expect(_key('sign-in-space-badge'), findsOneWidget);
        await _enter(tester, 'sign-in-username', 'alice');
        await _enter(tester, 'sign-in-password', 'secret-pass');
        await _tap(tester, 'sign-in-submit');

        // AI setup (personal only).
        _expectCleanStep(tester, SignInStep.aiSetup);
        for (final provider in <String>['Anthropic', 'OpenAI', 'DeepSeek', 'Ollama']) {
          expect(_key('ai-setup-provider-$provider'), findsOneWidget);
        }
        await _tap(tester, 'ai-setup-provider-DeepSeek');
        await _enter(tester, 'ai-setup-key', 'sk-test-12345678');
        await _tap(tester, 'ai-setup-test');
        expect(_key('ai-setup-ok'), findsOneWidget);
        _expectCleanStep(tester, SignInStep.aiSetup);
        await _tap(tester, 'ai-setup-done');

        expect(find.byType(DirectoryScreen), findsOneWidget);
        expect(controller.isSignedIn, isTrue);
        await disposeApp(tester, controller);
      });
    }
  }

  testWidgets('form steps stay scrollable with the keyboard open', (tester) async {
    useViewport(tester, logical: kPixel9ProXl);
    tester.view.viewInsets = const FakeViewPadding(bottom: 336 * 3);
    final controller = makeController(brightness: Brightness.dark);
    await pumpScreen(tester, controller, const SignInScreen(delegate: _fast, initialStep: SignInStep.server));

    _expectCleanStep(tester, SignInStep.server);
    await _enter(tester, 'sign-in-server-field', 'https://botseat.example.com');
    await _tap(tester, 'sign-in-probe');
    _expectCleanStep(tester, SignInStep.credentials);
    // The submit button sits above the keyboard once scrolled into view.
    await tester.ensureVisible(_key('sign-in-submit'));
    await tester.pump();
    expect(tester.getRect(_key('sign-in-submit')).bottom, lessThanOrEqualTo(915 - 336));
    await disposeApp(tester, controller);
  });

  testWidgets('enterprise toggle connects to Hub and skips AI setup', (tester) async {
    useViewport(tester);
    final controller = makeController();
    await pumpScreen(tester, controller, const SignInScreen(delegate: _fast, initialStep: SignInStep.server));

    final toggle = tester.getSemantics(_key('sign-in-enterprise-check'));
    expect(toggle, isSemantics(hasToggledState: true, isToggled: false));
    await _tap(tester, 'sign-in-enterprise-check');
    expect(tester.getSemantics(_key('sign-in-enterprise-check')), isSemantics(hasToggledState: true, isToggled: true));

    await _enter(tester, 'sign-in-server-field', 'https://hub.xinghe.example.com');
    await _tap(tester, 'sign-in-probe');
    _expectCleanStep(tester, SignInStep.credentials);
    await _enter(tester, 'sign-in-username', 'bob');
    await _enter(tester, 'sign-in-password', 'secret-pass');
    await _tap(tester, 'sign-in-submit');

    expect(_key('sign-in-aiSetup'), findsNothing);
    expect(find.byType(DirectoryScreen), findsOneWidget);
    await disposeApp(tester, controller);
  });

  testWidgets('probe and credential errors surface inline', (tester) async {
    useViewport(tester, logical: kPixel9ProXl);
    final controller = makeController();
    await pumpScreen(tester, controller, const SignInScreen(delegate: _fast, initialStep: SignInStep.server));

    await _enter(tester, 'sign-in-server-field', 'not a url');
    await _tap(tester, 'sign-in-probe');
    expect(_key('sign-in-error'), findsOneWidget);
    _expectCleanStep(tester, SignInStep.server);

    await _enter(tester, 'sign-in-server-field', 'https://botseat.example.com');
    await _tap(tester, 'sign-in-probe');
    expect(_key('sign-in-error'), findsNothing);
    await _enter(tester, 'sign-in-username', 'alice');
    await _enter(tester, 'sign-in-password', 'wrong');
    await _tap(tester, 'sign-in-submit');
    expect(_key('sign-in-error'), findsOneWidget);
    _expectCleanStep(tester, SignInStep.credentials);

    // Back returns to the server step and clears the error.
    await _tap(tester, 'shell-back');
    _expectCleanStep(tester, SignInStep.server);
    expect(_key('sign-in-error'), findsNothing);
    await disposeApp(tester, controller);
  });

  testWidgets('enterprise invite link opens the server step pre-filled', (tester) async {
    useViewport(tester);
    final controller = makeController(brightness: Brightness.dark);
    await pumpScreen(
      tester,
      controller,
      const SignInScreen(
        delegate: _fast,
        inviteLink: 'botseat://app/v1/enterprise/join?hub=https://hub.xinghe.example.com&invite=ABC123',
      ),
    );

    _expectCleanStep(tester, SignInStep.server);
    expect(_key('sign-in-invite-banner'), findsOneWidget);
    expect(tester.getSemantics(_key('sign-in-enterprise-check')), isSemantics(hasToggledState: true, isToggled: true));
    final field = tester.widget<EditableText>(
      find.descendant(of: _key('sign-in-server-field'), matching: find.byType(EditableText)),
    );
    expect(field.controller.text, 'https://hub.xinghe.example.com');
    await disposeApp(tester, controller);
  });

  testWidgets('password visibility toggle reveals and hides the password', (tester) async {
    useViewport(tester);
    final controller = makeController();
    await pumpScreen(tester, controller, const SignInScreen(delegate: _fast, initialStep: SignInStep.credentials));

    EditableText password() => tester.widget<EditableText>(
          find.descendant(of: _key('sign-in-password'), matching: find.byType(EditableText)),
        );
    expect(password().obscureText, isTrue);
    await _tap(tester, 'sign-in-password-visibility');
    expect(password().obscureText, isFalse);
    await _tap(tester, 'sign-in-password-visibility');
    expect(password().obscureText, isTrue);
    await disposeApp(tester, controller);
  });
}
