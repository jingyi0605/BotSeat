import 'package:botseat_mobile/features/updates/app_update_service.dart';
import 'package:botseat_mobile/features/updates/update_indicator.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

Map<String, dynamic> _release(String tag, {bool prerelease = false, bool draft = false, bool apk = true}) =>
    <String, dynamic>{
      'tag_name': tag,
      'prerelease': prerelease,
      'draft': draft,
      'body': '## 中文\n- 修复\n## English\n- Fixes',
      'assets': <Map<String, dynamic>>[
        if (apk)
          <String, dynamic>{
            'name': 'BotSeat-${tag.substring(1)}-android.apk',
            'browser_download_url': 'https://example.invalid/$tag.apk',
          },
        <String, dynamic>{'name': 'SHA256SUMS', 'browser_download_url': 'https://example.invalid/$tag.sums'},
      ],
    };

final List<Map<String, dynamic>> _betaFeed = <Map<String, dynamic>>[
  _release('v0.1.0-beta.8', prerelease: true, draft: true),
  _release('v0.1.0-beta.7', prerelease: true),
  _release('v0.1.0-beta.6', prerelease: true),
  _release('v0.1.0-beta.5', prerelease: true, apk: false),
];

/// Exposes a downloading state without the Android download bridge.
class _DownloadingService extends MobileAppUpdateService {
  _DownloadingService()
      : super(
          backgroundChecksSupported: true,
          installedVersion: '0.1.0-beta.6',
          fetchReleases: (_, __) async => _betaFeed,
        );

  int? _percent;
  bool _downloading = false;

  void startDownloading(int percent) {
    _downloading = true;
    _percent = percent;
    notifyListeners();
  }

  @override
  AppUpdatePhase get phase => _downloading ? AppUpdatePhase.downloading : super.phase;

  @override
  int? get downloadPercent => _percent ?? super.downloadPercent;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('release selection', () {
    test('beta picks the newest published release with an APK; stable skips prereleases', () {
      expect(selectAndroidReleaseCandidate(_betaFeed, 'beta')?.version, '0.1.0-beta.7');
      expect(selectAndroidReleaseCandidate(_betaFeed, 'stable'), isNull);
      expect(
        selectAndroidReleaseCandidate(<Map<String, dynamic>>[_release('v0.2.0'), ..._betaFeed], 'stable')?.version,
        '0.2.0',
      );
    });

    test('installed version ignores the build suffix shown in settings', () {
      expect(normalizeInstalledVersion('0.1.0-beta.7 (68)'), '0.1.0-beta.7');
      expect(normalizeInstalledVersion('0.1.0-beta.7+68'), '0.1.0-beta.7');
      expect(normalizeInstalledVersion(''), isNull);
    });
  });

  group('MobileAppUpdateService', () {
    test('reports an update only when the release is newer than the installed client', () async {
      final older = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.6',
        fetchReleases: (_, __) async => _betaFeed,
      );
      await older.check(channel: 'beta');
      expect(older.phase, AppUpdatePhase.available);
      expect(older.showTag, isTrue);
      expect(older.release?.version, '0.1.0-beta.7');

      final current = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.7 (68)',
        fetchReleases: (_, __) async => _betaFeed,
      );
      await current.check(channel: 'beta');
      expect(current.phase, AppUpdatePhase.upToDate);
      expect(current.showTag, isFalse);
    });

    test('a failed background check keeps a known update; a manual failure still shows it', () async {
      var fail = false;
      final service = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.6',
        fetchReleases: (_, __) async {
          if (fail) throw const AppUpdateFeedException(503);
          return _betaFeed;
        },
      );
      await service.check(channel: 'beta');
      fail = true;
      await service.check(channel: 'beta', background: true);
      expect(service.phase, AppUpdatePhase.available);
      expect(service.error, isNull);

      await service.check(channel: 'beta');
      expect(service.phase, AppUpdatePhase.error);
      expect(service.error, contains('503'));
      expect(service.showTag, isTrue);
    });

    test('background checks run when due and then wait for the interval', () async {
      var now = DateTime(2026, 12, 28, 9);
      var calls = 0;
      final service = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.6',
        now: () => now,
        fetchReleases: (channel, _) async {
          calls++;
          expect(channel, 'beta');
          return _betaFeed;
        },
      );
      service.start(channel: () => 'beta');
      addTearDown(service.dispose);

      await service.checkIfDue();
      expect(calls, 1);
      expect(service.showTag, isTrue);

      now = now.add(const Duration(hours: 11));
      await service.checkIfDue();
      expect(calls, 1);

      now = now.add(const Duration(hours: 1));
      await service.checkIfDue();
      expect(calls, 2);
      expect(MobileAppUpdateService.checkInterval, const Duration(hours: 12));
    });

    test('switching channel clears the result and the last-check time so the next check runs', () async {
      var now = DateTime(2026, 12, 28, 9);
      var calls = 0;
      final service = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.6',
        now: () => now,
        fetchReleases: (_, __) async {
          calls++;
          return _betaFeed;
        },
      );
      service.start(channel: () => 'beta');
      addTearDown(service.dispose);
      await service.checkIfDue();
      expect(service.phase, AppUpdatePhase.available);
      expect(calls, greaterThanOrEqualTo(1));
      final before = calls;

      service.resetForChannelChange();
      expect(service.phase, AppUpdatePhase.idle);
      expect(service.hasUpdate, isFalse);
      await service.checkIfDue();
      expect(calls, before + 1);
    });

    test('never shows the tag where background checks are unsupported', () async {
      final service = MobileAppUpdateService(
        backgroundChecksSupported: false,
        installedVersion: '0.1.0-beta.6',
        fetchReleases: (_, __) async => _betaFeed,
      );
      await service.check(channel: 'beta');
      expect(service.hasUpdate, isTrue);
      expect(service.showTag, isFalse);
    });
  });

  group('update indicator', () {
    UpdateIndicatorState indicator({
      String phaseVersion = '0.1.0-beta.7',
      AppSettingsValues? settings,
      bool connected = false,
      MobileAppUpdateService? service,
    }) =>
        computeUpdateIndicator(
          appUpdates: service ?? MobileAppUpdateService(backgroundChecksSupported: true, installedVersion: '0.1.0-beta.6'),
          settings: settings ?? const AppSettingsValues(),
          serverConnected: connected,
        );

    test('copy matches OutcomeGo for app, server and combined updates', () async {
      final service = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.6',
        fetchReleases: (_, __) async => _betaFeed,
      );
      await service.check(channel: 'beta');
      final app = indicator(service: service);
      expect(app.hasAnyUpdate, isTrue);
      expect(app.tipLabel(isZh: true), '应用有新版本');
      expect(app.tipLabel(isZh: false), 'App update');
      expect(app.badgeLabel(isZh: true), '有更新');
      expect(app.badgeLabel(isZh: false), 'Update');
      expect(
        app.settingsSummary(currentAppVersion: '0.1.0-beta.6', currentServerVersion: null, isZh: false),
        'Android v0.1.0-beta.7 available',
      );
      expect(
        app.settingsSummary(currentAppVersion: '0.1.0-beta.6', currentServerVersion: null, isZh: true),
        '发现新版本 Android v0.1.0-beta.7',
      );

      final both = indicator(
        service: service,
        connected: true,
        settings: const AppSettingsValues(
          appVersion: '0.1.0-beta.6',
          serverVersion: '0.1.0-beta.5',
          serverUpdateVersion: '0.1.0-beta.6',
        ),
      );
      expect(both.hasServerUpdate, isTrue);
      expect(both.tipLabel(isZh: false), 'Updates available');
      expect(both.tipLabel(isZh: true), '应用与服务端有更新');
      expect(
        both.settingsSummary(currentAppVersion: '', currentServerVersion: null, isZh: false),
        'Android v0.1.0-beta.7 · Server v0.1.0-beta.6',
      );
      expect(both.tipKey, isNot(app.tipKey));
    });

    test('server-only updates count toward the indicator and idle summary shows versions', () {
      final updating = indicator(
        connected: true,
        settings: const AppSettingsValues(
          appVersion: '0.1.0-beta.6',
          serverVersion: '0.1.0-beta.5',
          serverUpdateVersion: '0.1.0-beta.6',
          serverUpdating: true,
        ),
      );
      expect(updating.isUpdating, isTrue);
      expect(updating.tipLabel(isZh: false), 'Updating server');
      expect(updating.badgeLabel(isZh: true), '更新中');
      expect(updating.settingsSummary(currentAppVersion: '', currentServerVersion: null, isZh: true), '正在更新服务端 v0.1.0-beta.6…');

      final required = indicator(
        connected: true,
        settings: const AppSettingsValues(appVersion: '0.3.0', serverVersion: '0.1.0'),
      );
      expect(required.serverUpdateRequired, isTrue);
      expect(required.tipLabel(isZh: true), '需更新服务端');

      final none = indicator();
      expect(none.hasAnyUpdate, isFalse);
      expect(
        none.settingsSummary(currentAppVersion: '0.1.0', currentServerVersion: '0.1.0', isZh: false),
        'App v0.1.0 · Server v0.1.0',
      );
      expect(
        none.settingsSummary(currentAppVersion: '0.1.0', currentServerVersion: null, isZh: true),
        '当前版本 v0.1.0',
      );
    });
  });

  group('lower-left update indication', () {
    testWidgets('shows a dot on the account capsule plus a dismissable tip that opens the sheet', (tester) async {
      useViewport(tester);
      final updates = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.6',
        fetchReleases: (_, __) async => _betaFeed,
      );
      final controller = AppController(appUpdates: updates);
      await pumpRoute(tester, controller, AppRoutes.directory);
      expect(find.byKey(const ValueKey<String>('directory-update-dot')), findsNothing);
      expect(find.byKey(const ValueKey<String>('directory-update-tip')), findsNothing);

      await updates.check(channel: 'beta');
      await pumpFrames(tester, frames: 2);
      expect(find.byKey(const ValueKey<String>('directory-settings')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('directory-update-dot')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('directory-update-tip')), findsOneWidget);
      expect(find.text('应用有新版本'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey<String>('directory-update-tip-label')));
      await pumpFrames(tester);
      expect(find.text('有可用更新'), findsOneWidget);
      expect(find.textContaining('0.1.0-beta.7'), findsWidgets);
    });

    testWidgets('dismissing the tip hides it until the tip key changes; the dot stays', (tester) async {
      useViewport(tester);
      final updates = _DownloadingService();
      final controller = AppController(appUpdates: updates);
      await pumpRoute(tester, controller, AppRoutes.directory);
      await updates.check(channel: 'beta');
      await pumpFrames(tester, frames: 2);
      expect(find.byKey(const ValueKey<String>('directory-update-tip')), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey<String>('directory-update-tip-dismiss')));
      await pumpFrames(tester, frames: 2);
      expect(find.byKey(const ValueKey<String>('directory-update-tip')), findsNothing);
      expect(find.byKey(const ValueKey<String>('directory-update-dot')), findsOneWidget);

      // A different state (download started) changes the tip key and shows the tip again.
      updates.startDownloading(10);
      await pumpFrames(tester, frames: 2);
      expect(find.byKey(const ValueKey<String>('directory-update-tip')), findsOneWidget);
      expect(find.text('正在更新应用'), findsOneWidget);
    });

    testWidgets('the Settings entry shows the OutcomeGo summary and badge', (tester) async {
      useViewport(tester);
      final updates = MobileAppUpdateService(
        backgroundChecksSupported: true,
        installedVersion: '0.1.0-beta.6',
        fetchReleases: (_, __) async => _betaFeed,
      );
      final controller = AppController(appUpdates: updates);
      await updates.check(channel: 'beta');
      await pumpRoute(tester, controller, AppRoutes.settings);
      await pumpFrames(tester, frames: 2);
      await tester.scrollUntilVisible(find.byKey(const ValueKey<String>('settings-updates')), 300);
      expect(find.text('发现新版本 Android v0.1.0-beta.7'), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('settings-updates-badge')), findsOneWidget);
      expect(find.text('有更新'), findsOneWidget);
    });

    testWidgets('the updates sheet shows the download percentage from the shared service', (tester) async {
      useViewport(tester);
      final updates = _DownloadingService();
      final controller = AppController(appUpdates: updates);
      await pumpRoute(tester, controller, AppRoutes.directory);
      await updates.check(channel: 'beta');
      updates.startDownloading(42);
      await pumpFrames(tester, frames: 2);
      await tester.tap(find.byKey(const ValueKey<String>('directory-update-tip-label')));
      await pumpFrames(tester);
      expect(find.text('42%'), findsWidgets);
      expect(find.text('正在下载更新'), findsOneWidget);
      expect(find.text('APK 会在安装前完成验证。'), findsOneWidget);
      expect(find.textContaining('Instance of'), findsNothing);
    });
  });
}
