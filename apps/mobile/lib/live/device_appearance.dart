import 'dart:convert';

import '../bridge/api.dart' as ffi;
import '../design_system/theme_tokens.dart';
import '../l10n/app_strings.dart';
import '../state/app_state.dart';

/// The Rust store is encrypted per active account partition. Include the
/// partition in the key too, so a late write can't change another login.
class DeviceAppearance {
  DeviceAppearance(this.controller, {this.read = ffi.secureKvGet, this.write = ffi.secureKvPut});

  final AppController controller;
  final Future<String?> Function({required String key}) read;
  final Future<void> Function({required String key, required String value}) write;
  int _revision = 0;
  Future<void> _pending = Future<void>.value();

  void _apply(Map<String, dynamic> values) {
    controller.themePreference =
        ThemePreference.values.where((t) => t.name == values['theme']).firstOrNull ?? ThemePreference.system;
    controller.displayMode =
        DisplayMode.values.where((m) => m.name == values['displayMode']).firstOrNull ?? DisplayMode.normal;
    controller.locale = values['locale'] == 'en' ? AppLocale.en : AppLocale.zh;
    controller.reduceGlass = values['reduceGlass'] == true;
    controller.hapticsEnabled = values['haptics'] != false;
  }

  void reset() {
    _revision++;
    _apply(const {});
  }

  Future<void> restore() async {
    reset();
    final partition = controller.activeSpace?.id;
    if (partition == null) return;
    final revision = _revision;
    try {
      await _pending;
      if (revision != _revision) return;
      final raw = await read(key: 'appearance.$partition');
      if (revision != _revision || partition != controller.activeSpace?.id || raw == null) return;
      final decoded = jsonDecode(raw);
      if (decoded is Map<String, dynamic>) _apply(decoded);
    } catch (_) {
      // A missing or unreadable device preference must not block sign-in.
    }
  }

  Future<void> save() {
    final partition = controller.activeSpace?.id;
    if (partition == null) return Future<void>.value();
    _revision++;
    final encoded = jsonEncode({
      'theme': controller.themePreference.name,
      'displayMode': controller.displayMode.name,
      'locale': controller.locale.name,
      'reduceGlass': controller.reduceGlass,
      'haptics': controller.hapticsEnabled,
    });
    final task = _pending.then((_) async {
      if (partition == controller.activeSpace?.id) {
        await write(key: 'appearance.$partition', value: encoded);
      }
    });
    _pending = task.catchError((Object _) {});
    return task;
  }
}
