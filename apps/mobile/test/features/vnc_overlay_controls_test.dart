import 'package:botseat_mobile/features/computer/vnc_gesture_engine.dart';
import 'package:botseat_mobile/features/computer/vnc_overlay_controls.dart';
import 'package:botseat_mobile/features/computer/x11_keysyms.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

void main() {
  group('StickyModifiersController & X11Keysym', () {
    test('cycles armed -> auto-release, locked -> persistent, and releaseAll guarantees up', () {
      final emitted = <(int, bool)>[];
      final mods = StickyModifiersController(onEmitKey: (k, d) => emitted.add((k, d)));

      // Single tap Ctrl -> armed, then send 'c' -> auto releases Ctrl
      mods.toggle(VncModifierKey.ctrl);
      expect(mods.stateOf(VncModifierKey.ctrl), ModifierLatchState.armed);
      mods.sendKeyTap(0x63);
      expect(mods.stateOf(VncModifierKey.ctrl), ModifierLatchState.off);
      expect(emitted, <(int, bool)>[
        (X11Keysym.controlL, true),
        (0x63, true),
        (0x63, false),
        (X11Keysym.controlL, false),
      ]);
      emitted.clear();

      // Double tap Alt -> locked across multiple keys until releaseAll
      mods.toggle(VncModifierKey.alt);
      mods.toggle(VncModifierKey.alt);
      expect(mods.stateOf(VncModifierKey.alt), ModifierLatchState.locked);
      mods.sendKeyTap(X11Keysym.tab);
      expect(mods.stateOf(VncModifierKey.alt), ModifierLatchState.locked);
      mods.releaseAll();
      expect(mods.stateOf(VncModifierKey.alt), ModifierLatchState.off);
      expect(emitted.last, (X11Keysym.altL, false));
    });

    test('distinguishes pure ASCII from CJK IME text cleanly', () {
      expect(X11Keysym.isPureAsciiInput('ls -la /tmp\n'), isTrue);
      expect(X11Keysym.isPureAsciiInput('你好世界'), isFalse);
      expect(X11Keysym.isPureAsciiInput('hello 中文'), isFalse);
    });
  });

  testWidgets('VncFloatingControlCapsule expands and VncShortcutKeyBar dispatches combos',
      (tester) async {
    useViewport(tester, logical: const Size(420, 600));
    final controller = makeController();
    final keys = <(int, bool)>[];
    final mods = StickyModifiersController(onEmitKey: (k, d) => keys.add((k, d)));
    final ctrl = TextEditingController();
    final focus = FocusNode();
    var fullscreenToggled = false;
    var modeToggled = false;

    await pumpScreen(
      tester,
      controller,
      Stack(
        children: <Widget>[
          VncFloatingControlCapsule(
            boundsSize: const Size(420, 600),
            safePadding: EdgeInsets.zero,
            controlling: true,
            canTakeover: true,
            mode: VncInteractionMode.trackpad,
            keyboardBarVisible: true,
            zoomScale: 1.5,
            fullscreen: false,
            onToggleTakeover: () {},
            onToggleMode: () => modeToggled = true,
            onToggleKeyboardBar: () {},
            onResetZoom: () {},
            onToggleFullscreen: () => fullscreenToggled = true,
          ),
          Positioned(
            left: 0,
            right: 0,
            bottom: 0,
            child: VncShortcutKeyBar(
              modifiers: mods,
              textController: ctrl,
              focusNode: focus,
              clipBusy: false,
              onSubmitText: () {},
              onCopyFromBox: () {},
              onPasteToBox: () {},
            ),
          ),
        ],
      ),
    );

    // Expand floating capsule & trigger mode + fullscreen toggles
    await tester.tap(find.byKey(const ValueKey<String>('vnc-floating-capsule')));
    await tester.pump();
    expect(find.byKey(const ValueKey<String>('vnc-floating-capsule-panel')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey<String>('vnc-capsule-mode')));
    await tester.ensureVisible(find.byKey(const ValueKey<String>('vnc-capsule-fullscreen')));
    await tester.tap(find.byKey(const ValueKey<String>('vnc-capsule-fullscreen')));
    await tester.pump();
    expect(modeToggled, isTrue);
    expect(fullscreenToggled, isTrue);

    // Tap Ctrl+C combo in shortcut bar
    await tester.ensureVisible(find.byKey(const ValueKey<String>('vnc-combo-copy')));
    await tester.tap(find.byKey(const ValueKey<String>('vnc-combo-copy')));
    await tester.pump();
    expect(keys, <(int, bool)>[
      (X11Keysym.controlL, true),
      (0x63, true),
      (0x63, false),
      (X11Keysym.controlL, false),
    ]);

    ctrl.dispose();
    focus.dispose();
    await disposeApp(tester, controller);
  });
}
