import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:botseat_mobile/features/settings/updates_sheet.dart'
    show BotSeatSemVer, parseSha256FromManifest;
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

const String _defaultGithubRepository = 'jingyi0605/BotSeat';
const MethodChannel appUpdateMethodChannel = MethodChannel('com.botseat.mobile/app_update');

enum AppUpdatePhase {
  idle,
  checking,
  available,
  downloading,
  ready,
  needsInstallPermission,
  installing,
  upToDate,
  noRelease,
  error,
}

/// An Android APK published on a GitHub release.
class AppReleaseCandidate {
  const AppReleaseCandidate({
    required this.version,
    required this.assetName,
    required this.downloadUrl,
    this.checksumsUrl,
    this.notes,
  });

  final String version;
  final String assetName;
  final String downloadUrl;
  final String? checksumsUrl;
  final String? notes;
}

/// Picks the newest release that ships an `*-android.apk` asset for [channel].
/// `stable` skips drafts, GitHub prereleases and SemVer prerelease tags.
AppReleaseCandidate? selectAndroidReleaseCandidate(List<Map<String, dynamic>> releases, String channel) {
  AppReleaseCandidate? best;
  BotSeatSemVer? bestVer;
  for (final rel in releases) {
    if (rel['draft'] == true) continue;
    final isPre = rel['prerelease'] == true;
    final parsed = BotSeatSemVer.parse(rel['tag_name']?.toString());
    if (parsed == null) continue;
    if (channel != 'beta' && (isPre || parsed.prerelease.isNotEmpty)) continue;
    final assets = (rel['assets'] as List?)?.whereType<Map>().toList() ?? const <Map>[];
    Map? apkAsset;
    String? sumsUrl;
    for (final a in assets) {
      final name = a['name']?.toString() ?? '';
      final url = a['browser_download_url']?.toString() ?? '';
      if (name == 'SHA256SUMS' && url.isNotEmpty) {
        sumsUrl = url;
      } else if (name.endsWith('-android.apk') && url.isNotEmpty) {
        apkAsset = a;
      }
    }
    if (apkAsset == null) continue;
    if (bestVer == null || parsed.compareTo(bestVer) > 0) {
      bestVer = parsed;
      best = AppReleaseCandidate(
        version: parsed.normalized,
        assetName: apkAsset['name'].toString(),
        downloadUrl: apkAsset['browser_download_url'].toString(),
        checksumsUrl: sumsUrl,
        notes: rel['body']?.toString(),
      );
    }
  }
  return best;
}

/// Extracts the SemVer part of a display version such as `0.1.0-beta.7 (68)`.
String? normalizeInstalledVersion(String? raw) {
  final head = raw?.trim().split(RegExp(r'[\s+]')).first ?? '';
  return BotSeatSemVer.parse(head)?.normalized;
}

/// Thrown when the release feed answers with an unexpected HTTP status.
class AppUpdateFeedException implements Exception {
  const AppUpdateFeedException(this.statusCode);
  final int statusCode;
  @override
  String toString() => 'GitHub HTTP $statusCode';
}

/// Fetches the GitHub release list for [channel]. Returns an empty list when the
/// stable channel has no published release yet (GitHub answers 404).
Future<List<Map<String, dynamic>>> fetchGithubReleases(String channel, String userAgentVersion) async {
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
  try {
    final uri = channel == 'beta'
        ? Uri.parse('https://api.github.com/repos/$_defaultGithubRepository/releases?per_page=10')
        : Uri.parse('https://api.github.com/repos/$_defaultGithubRepository/releases/latest');
    final req = await client.getUrl(uri);
    req.headers.set('Accept', 'application/vnd.github+json');
    req.headers.set('User-Agent', 'BotSeat-Android/$userAgentVersion');
    final resp = await req.close();
    final body = await resp.transform(utf8.decoder).join();
    if (resp.statusCode == 404 && channel != 'beta') return const <Map<String, dynamic>>[];
    if (resp.statusCode < 200 || resp.statusCode >= 300) throw AppUpdateFeedException(resp.statusCode);
    final decoded = jsonDecode(body);
    if (decoded is List) {
      return decoded.whereType<Map>().map((e) => Map<String, dynamic>.from(e)).toList();
    }
    if (decoded is Map) return <Map<String, dynamic>>[Map<String, dynamic>.from(decoded)];
    return const <Map<String, dynamic>>[];
  } finally {
    client.close(force: true);
  }
}

typedef ReleaseFetcher = Future<List<Map<String, dynamic>>> Function(String channel, String installedVersion);

/// Shared Android client update state: checked in the background (on launch and on
/// resume, at most once per [checkInterval], like OutcomeGo's `checkIfDue` on
/// `onStart`) and by the Updates sheet, and surfaced as the lower-left update dot
/// and tip bubble on the conversation list.
class MobileAppUpdateService extends ChangeNotifier {
  MobileAppUpdateService({
    bool? backgroundChecksSupported,
    ReleaseFetcher? fetchReleases,
    MethodChannel channel = appUpdateMethodChannel,
    DateTime Function()? now,
    String? installedVersion,
  })  : backgroundChecksSupported = backgroundChecksSupported ?? (!kIsWeb && Platform.isAndroid),
        _installedVersion = normalizeInstalledVersion(installedVersion),
        _fetchReleases = fetchReleases ?? fetchGithubReleases,
        _channel = channel,
        _now = now ?? DateTime.now;

  /// Matches OutcomeGo's `CHECK_INTERVAL_MS` (12 hours).
  static const Duration checkInterval = Duration(hours: 12);

  /// Background scheduling and the lower-left tag are Android-only: the APK feed is
  /// the only in-app distribution channel the mobile client has.
  final bool backgroundChecksSupported;
  final ReleaseFetcher _fetchReleases;
  final MethodChannel _channel;
  final DateTime Function() _now;

  AppUpdatePhase _phase = AppUpdatePhase.idle;
  AppReleaseCandidate? _release;
  int? _downloadPercent;
  String? _apkPath;
  String? _error;
  String? _installedVersion;
  DateTime? _lastCheckedAt;
  bool _releaseIsNewer = false;
  bool _checking = false;
  bool _disposed = false;
  bool _started = false;
  String Function()? _channelProvider;
  String Function()? _fallbackVersion;

  AppUpdatePhase get phase => _phase;
  AppReleaseCandidate? get release => _release;
  int? get downloadPercent => _downloadPercent;
  String? get error => _error;
  String? get installedVersion => _installedVersion;
  DateTime? get lastCheckedAt => _lastCheckedAt;

  /// True while a newer client is known (from detection until it is installed),
  /// including after a failed download that the user can retry.
  bool get hasUpdate => switch (_phase) {
        AppUpdatePhase.available ||
        AppUpdatePhase.downloading ||
        AppUpdatePhase.ready ||
        AppUpdatePhase.needsInstallPermission ||
        AppUpdatePhase.installing =>
          true,
        AppUpdatePhase.error => _releaseIsNewer,
        _ => false,
      };

  bool get _isActing => switch (_phase) {
        AppUpdatePhase.downloading ||
        AppUpdatePhase.ready ||
        AppUpdatePhase.needsInstallPermission ||
        AppUpdatePhase.installing =>
          true,
        _ => false,
      };

  /// Whether the lower-left tag should be visible.
  bool get showTag => backgroundChecksSupported && hasUpdate;

  /// Starts background checks. [channel] reads the current update channel and
  /// [fallbackVersion] the displayed app version when the platform cannot report one.
  /// [onInstalledVersion] receives the real installed version once the platform reports it.
  void start({
    required String Function() channel,
    String Function()? fallbackVersion,
    void Function(String version)? onInstalledVersion,
  }) {
    _channelProvider = channel;
    _fallbackVersion = fallbackVersion;
    if (!backgroundChecksSupported || _started) return;
    _started = true;
    _channel.setMethodCallHandler(_handleNativeCall);
    unawaited(_resolveInstalledVersion().then((version) {
      if (!_disposed && version.isNotEmpty) onInstalledVersion?.call(version);
    }));
    // Launch counts as "onStart": check right away when due.
    unawaited(checkIfDue());
  }

  /// Runs a background check when the last successful one is older than [checkInterval]
  /// and recovers from an install attempt that left the app (OutcomeGo `checkIfDue`).
  Future<void> checkIfDue() async {
    if (!backgroundChecksSupported || _channelProvider == null) return;
    final last = _lastCheckedAt;
    if (last == null || _now().difference(last) >= checkInterval) {
      await check(channel: _channelProvider!(), background: true);
    }
    await _restoreInstallStatus();
  }

  /// After returning from the system installer: a matching installed version means the
  /// update finished, otherwise the installer was dismissed and Install is offered again.
  Future<void> _restoreInstallStatus() async {
    if (_phase != AppUpdatePhase.installing) return;
    _installedVersion = null;
    final installed = await _resolveInstalledVersion();
    final target = BotSeatSemVer.parse(_release?.version);
    final current = BotSeatSemVer.parse(installed);
    if (target != null && current != null && current.compareTo(target) >= 0) {
      _releaseIsNewer = false;
      _apkPath = null;
      _phase = AppUpdatePhase.upToDate;
    } else {
      _phase = AppUpdatePhase.ready;
    }
    _notify();
  }

  /// Switching the update channel forgets the previous channel's result and the last
  /// check time so the next check runs immediately (OutcomeGo `setChannel`).
  void resetForChannelChange() {
    _lastCheckedAt = null;
    if (_isActing || _checking) return;
    _release = null;
    _releaseIsNewer = false;
    _error = null;
    _phase = AppUpdatePhase.idle;
    _notify();
  }

  Future<String> _resolveInstalledVersion() async {
    final known = _installedVersion;
    if (known != null) return known;
    String? resolved;
    if (!kIsWeb && Platform.isAndroid) {
      try {
        final info = await _channel.invokeMapMethod<String, dynamic>('getAppVersion');
        resolved = normalizeInstalledVersion(info?['versionName']?.toString());
      } catch (_) {
        // Older native shells without `getAppVersion` fall back to the displayed version.
      }
    }
    resolved ??= normalizeInstalledVersion(_fallbackVersion?.call());
    _installedVersion = resolved;
    return resolved ?? '';
  }

  /// Checks GitHub for a newer Android release. Background checks never surface
  /// errors and never hide an update an earlier check already found.
  Future<void> check({required String channel, bool background = false}) async {
    // Never discard a download in progress or an APK waiting to be installed.
    if (_checking || _isActing) return;
    _checking = true;
    final previous = _phase;
    if (!background) {
      _phase = AppUpdatePhase.checking;
      _error = null;
      _notify();
    }
    try {
      final installed = await _resolveInstalledVersion();
      final releases = await _fetchReleases(channel, installed);
      final best = selectAndroidReleaseCandidate(releases, channel);
      _lastCheckedAt = _now();
      final current = BotSeatSemVer.parse(installed);
      final bestVer = BotSeatSemVer.parse(best?.version);
      if (best == null || bestVer == null) {
        _releaseIsNewer = false;
        _phase = AppUpdatePhase.noRelease;
      } else if (current != null && bestVer.compareTo(current) <= 0) {
        _releaseIsNewer = false;
        _release = best;
        _phase = AppUpdatePhase.upToDate;
      } else {
        if (_release?.version != best.version) _apkPath = null;
        _releaseIsNewer = true;
        _release = best;
        _phase = AppUpdatePhase.available;
      }
      _error = null;
    } catch (err) {
      if (background) {
        _phase = previous;
      } else {
        _error = '$err';
        _phase = AppUpdatePhase.error;
      }
    } finally {
      _checking = false;
      _notify();
    }
  }

  Future<void> _handleNativeCall(MethodCall call) async {
    if (call.method == 'onDownloadProgress' && call.arguments is Map) {
      final pct = (call.arguments as Map)['percent'];
      if (_phase == AppUpdatePhase.downloading) {
        _downloadPercent = pct is num ? pct.toInt() : null;
        _notify();
      }
    }
  }

  Future<void> download() async {
    final candidate = _release;
    if (candidate == null || kIsWeb || !Platform.isAndroid) return;
    _channel.setMethodCallHandler(_handleNativeCall);
    _phase = AppUpdatePhase.downloading;
    _downloadPercent = null;
    _error = null;
    _notify();
    String? expectedSha256;
    if (candidate.checksumsUrl != null) {
      final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
      try {
        final req = await client.getUrl(Uri.parse(candidate.checksumsUrl!));
        final resp = await req.close();
        if (resp.statusCode >= 200 && resp.statusCode < 300) {
          final sums = await resp.transform(utf8.decoder).join();
          expectedSha256 = parseSha256FromManifest(sums, candidate.assetName);
        }
      } catch (_) {
        // Proceed if the manifest could not be fetched; the native bridge still checks integrity.
      } finally {
        client.close(force: true);
      }
    }
    try {
      final path = await _channel.invokeMethod<String>('downloadAndVerifyApk', <String, dynamic>{
        'url': candidate.downloadUrl,
        'version': candidate.version,
        'fileName': candidate.assetName,
        if (expectedSha256 != null) 'expectedSha256': expectedSha256,
      });
      if (path == null || path.isEmpty) throw StateError('Empty APK path returned');
      final canInstall = await _channel.invokeMethod<bool>('canInstallApk') ?? true;
      _apkPath = path;
      _phase = canInstall ? AppUpdatePhase.ready : AppUpdatePhase.needsInstallPermission;
    } catch (err) {
      _error = '$err';
      _phase = AppUpdatePhase.error;
    }
    _notify();
  }

  Future<void> install() async {
    final path = _apkPath;
    if (path == null || kIsWeb || !Platform.isAndroid) return;
    try {
      final allowed = await _channel.invokeMethod<bool>('canInstallApk') ?? false;
      if (!allowed) {
        await _channel.invokeMethod<bool>('openInstallPermissionSettings');
        _phase = AppUpdatePhase.needsInstallPermission;
        _notify();
        return;
      }
      _phase = AppUpdatePhase.installing;
      _notify();
      // Stay in `installing` until the system installer finishes; resume re-evaluates it.
      await _channel.invokeMethod<bool>('installApk', <String, dynamic>{'path': path});
    } catch (err) {
      _error = '$err';
      _phase = AppUpdatePhase.error;
    }
    _notify();
  }

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    if (backgroundChecksSupported) _channel.setMethodCallHandler(null);
    super.dispose();
  }
}
