import 'package:botseat_mobile/features/settings/updates_sheet.dart'
    show MobileServerCompatibility, evaluateMobileServerCompatibility;
import 'package:botseat_mobile/features/updates/app_update_service.dart';
import 'package:botseat_mobile/state/models.dart';

/// Aggregated app + server update state behind the lower-left update dot / tip bubble
/// and the Settings "App and server updates" row. Mirrors OutcomeGo's
/// `UpdateIndicatorState` (ServerUpdates.kt), including its copy.
class UpdateIndicatorState {
  const UpdateIndicatorState({
    this.hasAppUpdate = false,
    this.hasServerUpdate = false,
    this.clientUpdateRequired = false,
    this.serverUpdateRequired = false,
    this.appTargetVersion,
    this.serverTargetVersion,
    this.isAppReadyToInstall = false,
    this.isAppInProgress = false,
    this.isServerUpdating = false,
  });

  final bool hasAppUpdate;
  final bool hasServerUpdate;
  final bool clientUpdateRequired;
  final bool serverUpdateRequired;
  final String? appTargetVersion;
  final String? serverTargetVersion;
  final bool isAppReadyToInstall;
  final bool isAppInProgress;
  final bool isServerUpdating;

  bool get hasAnyUpdate => hasAppUpdate || hasServerUpdate;
  bool get isUpdating => isAppInProgress || isServerUpdating;

  /// Identity of the current tip; dismissing the bubble is remembered per key.
  String get tipKey => <Object>[
        hasAppUpdate,
        hasServerUpdate,
        clientUpdateRequired,
        serverUpdateRequired,
        appTargetVersion ?? '',
        serverTargetVersion ?? '',
        isAppReadyToInstall,
        isAppInProgress,
        isServerUpdating,
      ].join('|');

  String tipLabel({required bool isZh}) {
    String pick(String zh, String en) => isZh ? zh : en;
    if (hasAppUpdate && hasServerUpdate) return pick('应用与服务端有更新', 'Updates available');
    if (isAppReadyToInstall) return pick('应用更新待安装', 'Install update');
    if (isAppInProgress) return pick('正在更新应用', 'Updating app');
    if (hasAppUpdate) return pick('应用有新版本', 'App update');
    if (isServerUpdating) return pick('服务端更新中', 'Updating server');
    if (serverUpdateRequired) return pick('需更新服务端', 'Server update required');
    if (hasServerUpdate) return pick('服务端可更新', 'Server update');
    return '';
  }

  String badgeLabel({required bool isZh}) =>
      isUpdating ? (isZh ? '更新中' : 'Updating') : (isZh ? '有更新' : 'Update');

  String settingsSummary({
    required String currentAppVersion,
    required String? currentServerVersion,
    required bool isZh,
  }) {
    String pick(String zh, String en) => isZh ? zh : en;
    if (hasAppUpdate && hasServerUpdate) {
      final app = appTargetVersion != null ? 'v$appTargetVersion' : pick('新版本', 'new version');
      final server = serverTargetVersion != null ? 'v$serverTargetVersion' : pick('可更新', 'update');
      return pick('Android $app · 服务端 $server', 'Android $app · Server $server');
    }
    if (isAppReadyToInstall) {
      final ver = appTargetVersion != null ? ' v$appTargetVersion' : '';
      return pick('Android$ver 已下载，待安装', 'Android$ver ready to install');
    }
    if (isAppInProgress) return pick('正在更新 Android 应用…', 'Updating Android app…');
    if (hasAppUpdate) {
      final ver = appTargetVersion != null ? ' v$appTargetVersion' : '';
      return pick('发现新版本 Android$ver', 'Android$ver available');
    }
    if (isServerUpdating) {
      final ver = serverTargetVersion != null ? ' v$serverTargetVersion' : '';
      return pick('正在更新服务端$ver…', 'Updating server$ver…');
    }
    if (hasServerUpdate) {
      final ver = serverTargetVersion != null ? ' v$serverTargetVersion' : '';
      return pick('服务端可更新至$ver', 'Server update$ver available');
    }
    final app = currentAppVersion.trim().isNotEmpty ? 'v${currentAppVersion.trim()}' : null;
    final server = (currentServerVersion?.trim().isNotEmpty ?? false) ? 'v${currentServerVersion!.trim()}' : null;
    if (app != null && server != null) return pick('应用 $app · 服务端 $server', 'App $app · Server $server');
    if (app != null) return pick('当前版本 $app', 'Current version $app');
    return pick('检查应用与服务端版本', 'Check app and server versions');
  }
}

/// Combines the shared client-update service with the connected server's update state
/// (as last reported through [settings]). [serverConnected] is false for the offline
/// preview, where there is no server to compare with.
UpdateIndicatorState computeUpdateIndicator({
  required MobileAppUpdateService appUpdates,
  required AppSettingsValues settings,
  required bool serverConnected,
}) {
  final appActive = appUpdates.backgroundChecksSupported && appUpdates.hasUpdate;
  final phase = appUpdates.phase;
  final appTarget = appActive ? appUpdates.release?.version : null;

  var clientRequired = false;
  var serverRequired = false;
  if (serverConnected) {
    final client = normalizeInstalledVersion(settings.appVersion) ?? '';
    final server = normalizeInstalledVersion(settings.serverVersion);
    final policy = evaluateMobileServerCompatibility(clientVersion: client, serverVersion: server);
    clientRequired = policy.compatibility == MobileServerCompatibility.clientRequired;
    serverRequired = policy.compatibility == MobileServerCompatibility.serverRequired;
  }
  final serverTarget = serverConnected ? settings.serverUpdateVersion : null;
  final serverUpdating = serverConnected && settings.serverUpdating;
  return UpdateIndicatorState(
    hasAppUpdate: appActive || clientRequired,
    hasServerUpdate: serverUpdating || serverTarget != null || serverRequired,
    clientUpdateRequired: clientRequired,
    serverUpdateRequired: serverRequired,
    appTargetVersion: appTarget,
    serverTargetVersion: serverTarget,
    isAppReadyToInstall:
        appActive && (phase == AppUpdatePhase.ready || phase == AppUpdatePhase.needsInstallPermission),
    isAppInProgress: appActive && (phase == AppUpdatePhase.downloading || phase == AppUpdatePhase.installing),
    isServerUpdating: serverUpdating,
  );
}
