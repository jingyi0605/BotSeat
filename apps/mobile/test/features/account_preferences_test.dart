import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/device_appearance.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final storage = <String, String>{};

  AppController login(String id) {
    final app = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
    app.addSpace(SavedSpace(
        id: id, kind: SpaceKind.personal, name: AppController.defaultPersonalName, serverUrl: 'https://home.test'));
    addTearDown(app.dispose);
    return app;
  }

  DeviceAppearance device(AppController app) => DeviceAppearance(app,
      read: ({required key}) async => storage[key],
      write: ({required key, required value}) async {
        storage[key] = value;
      });

  test('local appearance survives restart and cannot carry server values to a second account', () async {
    final app = login('alice');
    expect(app.displayMode, DisplayMode.normal);
    app.applyAccountPreferences({'accent': 'green', 'streamBotReplies': false, 'spaceName': 'House'});
    expect(app.activeSpace!.name.en, 'House');
    expect(app.personalSpaceName, 'House');
    expect(app.accent, AccentColor.green);
    expect(app.settings.streamReplies, isFalse);
    app.themePreference = ThemePreference.dark;
    app.displayMode = DisplayMode.compact;
    app.locale = AppLocale.en;
    app.hapticsEnabled = false;
    app.reduceGlass = true;
    await device(app).save();
    expect(jsonDecode(storage['appearance.alice']!), {
      'theme': 'dark',
      'displayMode': 'compact',
      'locale': 'en',
      'haptics': false,
      'reduceGlass': true,
    });

    final restarted = login('alice');
    await device(restarted).restore();
    expect(restarted.themePreference, ThemePreference.dark);
    expect(restarted.displayMode, DisplayMode.compact);
    expect(restarted.locale, AppLocale.en);
    expect(restarted.hapticsEnabled, isFalse);
    expect(restarted.reduceGlass, isTrue);
    expect(restarted.accent, AccentColor.black);

    final second = login('bob');
    await device(second).restore();
    expect(second.themePreference, ThemePreference.system);
    expect(second.displayMode, DisplayMode.normal);
    expect(second.hapticsEnabled, isTrue);
    expect(second.reduceGlass, isFalse);
    expect(second.personalSpaceName, isEmpty);
    expect(second.settings.streamReplies, isTrue);
  });

  test('legacy persisted appearance without displayMode defaults to normal mode', () async {
    storage['appearance.legacy'] = jsonEncode({'theme': 'light', 'locale': 'zh', 'reduceGlass': false, 'haptics': true});
    final app = login('legacy');
    app.displayMode = DisplayMode.compact;
    await device(app).restore();
    expect(app.themePreference, ThemePreference.light);
    expect(app.displayMode, DisplayMode.normal);
  });

  test('late local hydration cannot overwrite a new selection', () async {
    final app = login('carol');
    final read = Completer<String?>();
    final store =
        DeviceAppearance(app, read: ({required key}) => read.future, write: ({required key, required value}) async {});
    final restoring = store.restore();
    await Future<void>.delayed(Duration.zero);
    app.themePreference = ThemePreference.light;
    await store.save();
    read.complete('{"theme":"dark"}');
    await restoring;
    expect(app.themePreference, ThemePreference.light);
  });
}
