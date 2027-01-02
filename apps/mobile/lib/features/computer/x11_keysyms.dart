import 'package:flutter/foundation.dart';

/// Standard X11 keysym constants used by RFB `KeyEvent (type=4)` (RFC 6143 §7.5.4).
abstract final class X11Keysym {
  static const int backSpace = 0xFF08;
  static const int tab = 0xFF09;
  static const int returnKey = 0xFF0D;
  static const int escape = 0xFF1B;
  static const int home = 0xFF50;
  static const int left = 0xFF51;
  static const int up = 0xFF52;
  static const int right = 0xFF53;
  static const int down = 0xFF54;
  static const int pageUp = 0xFF55;
  static const int pageDown = 0xFF56;
  static const int end = 0xFF57;
  static const int deleteKey = 0xFFFF;

  static const int shiftL = 0xFFE1;
  static const int controlL = 0xFFE3;
  static const int altL = 0xFFE9;
  static const int superL = 0xFFEB;

  static const int f1 = 0xFFBE;
  static const int f2 = 0xFFBF;
  static const int f3 = 0xFFC0;
  static const int f4 = 0xFFC1;
  static const int f5 = 0xFFC2;
  static const int f11 = 0xFFC8;
  static const int f12 = 0xFFC9;

  /// Returns `true` when [text] consists exclusively of printable ASCII characters
  /// (`0x20..=0x7E`) plus newline/tab, safe for direct low-latency RFB `KeyEvent`.
  /// Non-ASCII (CJK / emoji / IME) strings should route to `/screen/actions` `type`.
  static bool isPureAsciiInput(String text) {
    if (text.isEmpty) return false;
    for (final code in text.codeUnits) {
      final ok = (code >= 0x20 && code <= 0x7E) || code == 0x0A || code == 0x09;
      if (!ok) return false;
    }
    return true;
  }

  /// Maps an ASCII code unit to its X11 keysym (or `null` if non-ASCII).
  static int? asciiToKeysym(int codeUnit) {
    if (codeUnit == 0x0A) return returnKey;
    if (codeUnit == 0x09) return tab;
    if (codeUnit >= 0x20 && codeUnit <= 0x7E) return codeUnit;
    return null;
  }

  /// Whether sending an uppercase/shifted ASCII character needs Shift held on X11.
  static bool asciiNeedsShift(int codeUnit) {
    if (codeUnit >= 0x41 && codeUnit <= 0x5A) return true; // A-Z
    const shifted = '~!@#\$%^&*()_+{}|:"<>?';
    return shifted.codeUnits.contains(codeUnit);
  }
}

enum VncModifierKey { ctrl, alt, shift, superKey }

enum ModifierLatchState { off, armed, locked }

typedef VncKeyEmitter = void Function(int keysym, bool down);

/// Manages sticky desktop modifiers (`Ctrl`, `Alt`, `Shift`, `Win/Super`) (`Spec 014.3` §5.2, §6.4).
///
/// - Single tap: `off -> armed` (holds key down until the next regular key press, then auto-releases).
/// - Double tap (tap again while `armed`): `armed -> locked` (stays held across multiple keys).
/// - Tap while `locked`: `locked -> off` (releases key immediately).
/// - [releaseAll]: guaranteed to emit `down=false` for every held modifier on exit/release/preemption.
class StickyModifiersController extends ChangeNotifier {
  StickyModifiersController({required this.onEmitKey});

  final VncKeyEmitter onEmitKey;

  final Map<VncModifierKey, ModifierLatchState> _states = <VncModifierKey, ModifierLatchState>{
    VncModifierKey.ctrl: ModifierLatchState.off,
    VncModifierKey.alt: ModifierLatchState.off,
    VncModifierKey.shift: ModifierLatchState.off,
    VncModifierKey.superKey: ModifierLatchState.off,
  };

  static int keysymOf(VncModifierKey mod) => switch (mod) {
        VncModifierKey.ctrl => X11Keysym.controlL,
        VncModifierKey.alt => X11Keysym.altL,
        VncModifierKey.shift => X11Keysym.shiftL,
        VncModifierKey.superKey => X11Keysym.superL,
      };

  ModifierLatchState stateOf(VncModifierKey mod) => _states[mod] ?? ModifierLatchState.off;

  bool get hasAnyActive => _states.values.any((s) => s != ModifierLatchState.off);

  /// Cycles `off -> armed -> locked -> off` (emits `down=true` on `off -> armed`,
  /// `down=false` on `locked -> off`).
  void toggle(VncModifierKey mod) {
    final cur = stateOf(mod);
    switch (cur) {
      case ModifierLatchState.off:
        _states[mod] = ModifierLatchState.armed;
        onEmitKey(keysymOf(mod), true);
      case ModifierLatchState.armed:
        _states[mod] = ModifierLatchState.locked;
      case ModifierLatchState.locked:
        _states[mod] = ModifierLatchState.off;
        onEmitKey(keysymOf(mod), false);
    }
    notifyListeners();
  }

  /// Sends a single key press/release under current sticky modifiers, then auto-releases
  /// all `armed` (single-shot) modifiers while keeping `locked` modifiers held.
  void sendKeyTap(int keysym) {
    onEmitKey(keysym, true);
    onEmitKey(keysym, false);
    releaseArmed();
  }

  /// Sends a one-tap desktop shortcut combo (e.g. `Ctrl+C`, `Alt+Tab`) cleanly without
  /// leaving duplicate modifier press states behind.
  void sendCombo(List<VncModifierKey> mods, int mainKeysym) {
    final newlyPressed = <VncModifierKey>[];
    for (final m in mods) {
      if (stateOf(m) == ModifierLatchState.off) {
        onEmitKey(keysymOf(m), true);
        newlyPressed.add(m);
      }
    }
    onEmitKey(mainKeysym, true);
    onEmitKey(mainKeysym, false);
    for (final m in newlyPressed.reversed) {
      onEmitKey(keysymOf(m), false);
    }
    releaseArmed();
  }

  /// Types a pure ASCII string directly over RFB `KeyEvent` (handles Shift automatically).
  void sendAsciiText(String text) {
    final shiftHeldExternally = stateOf(VncModifierKey.shift) != ModifierLatchState.off;
    for (final unit in text.codeUnits) {
      final sym = X11Keysym.asciiToKeysym(unit);
      if (sym == null) continue;
      final needShift = !shiftHeldExternally && X11Keysym.asciiNeedsShift(unit);
      if (needShift) onEmitKey(X11Keysym.shiftL, true);
      onEmitKey(sym, true);
      onEmitKey(sym, false);
      if (needShift) onEmitKey(X11Keysym.shiftL, false);
    }
    releaseArmed();
  }

  /// Releases all single-shot (`armed`) modifiers while keeping double-tap (`locked`) modifiers held.
  /// Also invoked after mouse clicks so `Ctrl+Click` / `Shift+Click` auto-releases cleanly.
  void releaseArmed() {
    var changed = false;
    for (final mod in VncModifierKey.values) {
      if (_states[mod] == ModifierLatchState.armed) {
        _states[mod] = ModifierLatchState.off;
        onEmitKey(keysymOf(mod), false);
        changed = true;
      }
    }
    if (changed) notifyListeners();
  }

  /// Releases every `armed` and `locked` modifier immediately (`down=false`).
  void releaseAll({bool emit = true}) {
    var changed = false;
    for (final mod in VncModifierKey.values) {
      if (_states[mod] != ModifierLatchState.off) {
        _states[mod] = ModifierLatchState.off;
        if (emit) onEmitKey(keysymOf(mod), false);
        changed = true;
      }
    }
    if (changed) notifyListeners();
  }
}
