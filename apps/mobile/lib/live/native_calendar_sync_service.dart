import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../bridge/rust_loader.dart';
import '../state/app_state.dart';
import 'ics_codec.dart';
import 'native_calendar_bridge.dart';

/// User-facing error categories mapped to plain-language UI guidance (no technical jargon).
enum NativeCalendarSyncErrorCode {
  permissionDenied,
  enterpriseDisabled,
  noCalendarSource,
  networkError,
  syncFailed,
}

/// Raw HTTP response returned by [CalDavHttpTransport].
@immutable
class CalDavHttpResponse {
  const CalDavHttpResponse({
    required this.statusCode,
    required this.body,
    this.etag,
  });

  final int statusCode;
  final String body;
  final String? etag;
}

/// Abstract HTTP transport for CalDAV requests so unit tests can run fully offline.
abstract class CalDavHttpTransport {
  Future<CalDavHttpResponse> send({
    required String method,
    required Uri uri,
    required String username,
    required String password,
    Map<String, String>? headers,
    String? body,
  });

  void close() {}
}

/// Production `dart:io` HTTP transport supporting WebDAV/CalDAV methods (`REPORT`, `PUT`, `DELETE`).
class DartIoCalDavHttpTransport implements CalDavHttpTransport {
  DartIoCalDavHttpTransport() : _client = HttpClient()..connectionTimeout = const Duration(seconds: 12);

  final HttpClient _client;

  @override
  Future<CalDavHttpResponse> send({
    required String method,
    required Uri uri,
    required String username,
    required String password,
    Map<String, String>? headers,
    String? body,
  }) async {
    final req = await _client.openUrl(method, uri).timeout(const Duration(seconds: 15));
    final auth = base64Encode(utf8.encode('$username:$password'));
    req.headers.set(HttpHeaders.authorizationHeader, 'Basic $auth');
    req.headers.set(HttpHeaders.acceptHeader, 'application/xml, text/calendar, */*');
    if (headers != null) {
      headers.forEach((k, v) => req.headers.set(k, v));
    }
    if (body != null && body.isNotEmpty) {
      final bytes = utf8.encode(body);
      req.contentLength = bytes.length;
      req.add(bytes);
    }
    final resp = await req.close().timeout(const Duration(seconds: 20));
    final respBody = await utf8.decodeStream(resp).timeout(const Duration(seconds: 15));
    final etag = resp.headers.value(HttpHeaders.etagHeader);
    return CalDavHttpResponse(
      statusCode: resp.statusCode,
      body: respBody,
      etag: etag,
    );
  }

  @override
  void close() {
    _client.close(force: true);
  }
}

/// Snapshot of a single event at the time of the last clean sync between BotSeat and the OS calendar.
@immutable
class SyncedEventRecord {
  const SyncedEventRecord({
    required this.uid,
    required this.href,
    required this.etag,
    required this.nativeId,
    this.botseatItemId,
    required this.title,
    this.notes,
    this.location,
    this.url,
    required this.startMs,
    required this.endMs,
    required this.allDay,
    this.allDayStartDate,
    this.allDayEndDateExclusive,
  });

  final String uid;
  final String href;
  final String etag;
  final String nativeId;
  final String? botseatItemId;
  final String title;
  final String? notes;
  final String? location;
  final String? url;
  final int startMs;
  final int endMs;
  final bool allDay;
  final String? allDayStartDate;
  final String? allDayEndDateExclusive;

  Map<String, Object?> toJson() => <String, Object?>{
        'uid': uid,
        'href': href,
        'etag': etag,
        'nativeId': nativeId,
        if (botseatItemId != null) 'botseatItemId': botseatItemId,
        'title': title,
        if (notes != null) 'notes': notes,
        if (location != null) 'location': location,
        if (url != null) 'url': url,
        'startMs': startMs,
        'endMs': endMs,
        'allDay': allDay,
        if (allDayStartDate != null) 'allDayStartDate': allDayStartDate,
        if (allDayEndDateExclusive != null) 'allDayEndDateExclusive': allDayEndDateExclusive,
      };

  factory SyncedEventRecord.fromJson(Map<String, dynamic> m) => SyncedEventRecord(
        uid: (m['uid'] ?? '').toString(),
        href: (m['href'] ?? '').toString(),
        etag: (m['etag'] ?? '').toString(),
        nativeId: (m['nativeId'] ?? '').toString(),
        botseatItemId: m['botseatItemId'] as String?,
        title: (m['title'] ?? '').toString(),
        notes: m['notes'] as String?,
        location: m['location'] as String?,
        url: m['url'] as String?,
        startMs: (m['startMs'] as num?)?.toInt() ?? 0,
        endMs: (m['endMs'] as num?)?.toInt() ?? 0,
        allDay: m['allDay'] == true,
        allDayStartDate: m['allDayStartDate'] as String?,
        allDayEndDateExclusive: m['allDayEndDateExclusive'] as String?,
      );
}

/// Persisted per-space native calendar sync configuration and ledger.
class _SpaceSyncState {
  _SpaceSyncState({
    this.enabled = false,
    this.calendarId = '',
    this.calendarTitle = 'BotSeat',
    this.accountName = 'BotSeat',
    this.sourceTitle = '',
    this.syncAccountId = '',
    this.caldavUrl = '',
    this.username = '',
    this.password = '',
    this.includeRoutines = false,
    this.lastSyncedAt,
    this.lastSyncedCount = 0,
    Map<String, SyncedEventRecord>? items,
  }) : items = items ?? <String, SyncedEventRecord>{};

  bool enabled;
  String calendarId;
  String calendarTitle;
  String accountName;
  String sourceTitle;
  String syncAccountId;
  String caldavUrl;
  String username;
  String password;
  bool includeRoutines;
  DateTime? lastSyncedAt;
  int lastSyncedCount;
  final Map<String, SyncedEventRecord> items;

  Map<String, Object?> toJson() => <String, Object?>{
        'enabled': enabled,
        'calendarId': calendarId,
        'calendarTitle': calendarTitle,
        'accountName': accountName,
        'sourceTitle': sourceTitle,
        'syncAccountId': syncAccountId,
        'caldavUrl': caldavUrl,
        'username': username,
        // Password is stored exclusively in OS Keychain / Android Keystore (never written to JSON).
        'includeRoutines': includeRoutines,
        'lastSyncedAt': lastSyncedAt?.toUtc().toIso8601String(),
        'lastSyncedCount': lastSyncedCount,
        'items': <String, Object?>{
          for (final entry in items.entries) entry.key: entry.value.toJson(),
        },
      };

  factory _SpaceSyncState.fromJson(Map<String, dynamic> m) {
    final rawItems = m['items'];
    final parsedItems = <String, SyncedEventRecord>{};
    if (rawItems is Map) {
      rawItems.forEach((k, v) {
        if (v is Map) {
          final rec = SyncedEventRecord.fromJson(Map<String, dynamic>.from(v));
          if (rec.uid.isNotEmpty) parsedItems[rec.uid] = rec;
        }
      });
    }
    return _SpaceSyncState(
      enabled: m['enabled'] == true,
      calendarId: (m['calendarId'] ?? '').toString(),
      calendarTitle: (m['calendarTitle'] ?? 'BotSeat').toString(),
      accountName: (m['accountName'] ?? 'BotSeat').toString(),
      sourceTitle: (m['sourceTitle'] ?? '').toString(),
      syncAccountId: (m['syncAccountId'] ?? '').toString(),
      caldavUrl: (m['caldavUrl'] ?? '').toString(),
      username: (m['username'] ?? '').toString(),
      password: '',
      includeRoutines: m['includeRoutines'] == true,
      lastSyncedAt: m['lastSyncedAt'] is String ? DateTime.tryParse(m['lastSyncedAt'] as String) : null,
      lastSyncedCount: (m['lastSyncedCount'] as num?)?.toInt() ?? parsedItems.length,
      items: parsedItems,
    );
  }
}

/// Callback contracts decoupling [NativeCalendarSyncService] from [LiveBackendService] for testing.
typedef CreateSyncAccountFn = Future<Map<String, dynamic>?> Function({
  required String label,
  required bool writable,
  required List<String> kinds,
});
typedef PatchSyncAccountFn = Future<void> Function(
  String accountId, {
  List<String>? kinds,
});
typedef DeleteSyncAccountFn = Future<void> Function(String accountId);
typedef ListSyncAccountsFn = Future<List<Map<String, dynamic>>> Function();

/// Shared one-step bidirectional system calendar sync engine for iOS (EventKit) and Android
/// (CalendarContract). Provisions and manages a hidden writable CalDAV sync account behind
/// the scenes so users never see URLs, credentials, or protocol jargon.
class NativeCalendarSyncService extends ChangeNotifier {
  NativeCalendarSyncService({
    required this.controller,
    required this.createSyncAccount,
    required this.patchSyncAccount,
    required this.deleteSyncAccount,
    required this.listSyncAccounts,
    this.onDidPushChanges,
    NativeCalendarPlatform? platform,
    CalDavHttpTransport? transport,
    Future<String> Function()? storageDirProvider,
    DateTime Function()? clock,
  })  : _platform = platform ?? MethodChannelNativeCalendarPlatform(),
        _transport = transport ?? DartIoCalDavHttpTransport(),
        _storageDirProvider = storageDirProvider ?? BotSeatRustLoader.getAppSupportDir,
        _clock = clock ?? (() => DateTime.now().toUtc()) {
    _platform.setChangeHandlers(
      onCalendarChanged: _handleNativeCalendarChanged,
      onBackgroundSync: _handleBackgroundSync,
    );
  }

  static const int _defaultCalendarColorArgb = 0xFF0A84FF;
  static const List<String> _baseKinds = <String>[
    'goal_due',
    'work_item',
    'human_task',
    'todo',
    'scheduled_once',
  ];

  final AppController controller;
  final CreateSyncAccountFn createSyncAccount;
  final PatchSyncAccountFn patchSyncAccount;
  final DeleteSyncAccountFn deleteSyncAccount;
  final ListSyncAccountsFn listSyncAccounts;
  final Future<void> Function()? onDidPushChanges;
  final NativeCalendarPlatform _platform;
  final CalDavHttpTransport _transport;
  final Future<String> Function() _storageDirProvider;
  final DateTime Function() _clock;
  final Random _random = Random.secure();

  _SpaceSyncState _state = _SpaceSyncState();
  String? _loadedSpaceKey;
  bool _busy = false;
  bool _syncing = false;
  bool _pendingResync = false;
  NativeCalendarPermissionStatus _permissionStatus = NativeCalendarPermissionStatus.notDetermined;
  NativeCalendarSyncErrorCode? _errorCode;
  String? _errorDetail;

  bool get enabled => _state.enabled;
  bool get busy => _busy;
  bool get syncing => _syncing;
  bool get includeRoutines => _state.includeRoutines;
  String get calendarTitle => _state.calendarTitle;
  String get sourceTitle => _state.sourceTitle;
  String? get managedSyncAccountId => _state.syncAccountId.isEmpty ? null : _state.syncAccountId;
  DateTime? get lastSyncedAt => _state.lastSyncedAt;
  int get syncedEventCount => _state.lastSyncedCount;
  NativeCalendarPermissionStatus get permissionStatus => _permissionStatus;
  NativeCalendarSyncErrorCode? get errorCode => _errorCode;
  String? get errorDetail => _errorDetail;

  static List<String> kindsFor({required bool includeRoutines}) =>
      includeRoutines ? <String>[..._baseKinds, 'routine_run'] : List<String>.from(_baseKinds);

  String _activeSpaceKey() {
    final activeId = controller.activeSpace?.id.trim() ?? '';
    if (activeId.isNotEmpty) return activeId;
    final url = controller.serverUrl.trim();
    if (url.isNotEmpty) return 'url_${url.hashCode.abs()}';
    return 'default';
  }

  String _defaultCalendarTitle() {
    if (controller.isEnterprise) {
      final ent = controller.enterpriseName?.trim() ?? '';
      if (ent.isNotEmpty) return 'BotSeat · $ent';
    }
    return 'BotSeat';
  }

  String _defaultAccountName() {
    final title = _defaultCalendarTitle();
    return title;
  }

  String _hiddenDeviceAccountLabel() {
    final os = Platform.isIOS ? 'iPhone' : (Platform.isAndroid ? 'Android' : 'Mobile');
    return 'BotSeat $os';
  }

  String _secretKey(String spaceKey) =>
      'caldav_pw_${spaceKey.replaceAll(RegExp(r'[^a-zA-Z0-9._-]'), '_')}';

  Future<File> _stateFileFor(String spaceKey) async {
    final baseDir = await _storageDirProvider();
    final safeKey = spaceKey.replaceAll(RegExp(r'[^a-zA-Z0-9._-]'), '_');
    final dir = Directory('$baseDir/native_calendar_sync');
    if (!await dir.exists()) {
      await dir.create(recursive: true);
    }
    return File('${dir.path}/$safeKey.json');
  }

  Future<void> _saveState(String spaceKey) async {
    try {
      if (_state.password.isNotEmpty) {
        await _platform.saveSecret(key: _secretKey(spaceKey), value: _state.password);
      }
      final file = await _stateFileFor(spaceKey);
      await file.writeAsString(jsonEncode(_state.toJson()), flush: true);
    } catch (err) {
      debugPrint('[NativeCalendarSync] saveState failed: $err');
    }
  }

  Future<void> _deleteStateAndSecret(String spaceKey) async {
    try {
      await _platform.deleteSecret(key: _secretKey(spaceKey));
    } catch (_) {}
    try {
      final file = await _stateFileFor(spaceKey);
      if (await file.exists()) {
        await file.delete();
      }
    } catch (err) {
      debugPrint('[NativeCalendarSync] deleteStateFile failed: $err');
    }
  }

  /// Stops observation and cleans up local sync state when signing out or removing a space.
  Future<void> handleSpaceSignOut(String? partitionKey, {required bool wipeLocal}) async {
    await _platform.stopObserving();
    final targetKey = (partitionKey ?? '').trim();
    if (wipeLocal && targetKey.isNotEmpty) {
      try {
        final file = await _stateFileFor(targetKey);
        if (await file.exists()) {
          final decoded = jsonDecode(await file.readAsString());
          if (decoded is Map) {
            final saved = _SpaceSyncState.fromJson(Map<String, dynamic>.from(decoded));
            if (saved.calendarId.isNotEmpty) {
              await _platform.deleteCalendar(
                calendarId: saved.calendarId,
                accountName: saved.accountName.isEmpty ? 'BotSeat' : saved.accountName,
              );
            }
          }
        }
      } catch (_) {}
      await _deleteStateAndSecret(targetKey);
    }
    if (targetKey.isEmpty || _loadedSpaceKey == targetKey) {
      _loadedSpaceKey = null;
      _state = _SpaceSyncState(
        calendarTitle: _defaultCalendarTitle(),
        accountName: _defaultAccountName(),
      );
      _errorCode = null;
      _errorDetail = null;
      notifyListeners();
    }
  }

  /// Loads persisted sync state for the currently active space and refreshes permission status.
  Future<void> loadForActiveSpace({bool syncIfDue = false}) async {
    final spaceKey = _activeSpaceKey();
    _permissionStatus = await _platform.getPermissionStatus();
    if (_permissionStatus == NativeCalendarPermissionStatus.granted &&
        _errorCode == NativeCalendarSyncErrorCode.permissionDenied) {
      _errorCode = null;
      _errorDetail = null;
    }
    if (_loadedSpaceKey != spaceKey) {
      _loadedSpaceKey = spaceKey;
      _errorCode = null;
      _errorDetail = null;
      try {
        final file = await _stateFileFor(spaceKey);
        if (await file.exists()) {
          final raw = await file.readAsString();
          final decoded = jsonDecode(raw);
          if (decoded is Map) {
            final map = Map<String, dynamic>.from(decoded);
            _state = _SpaceSyncState.fromJson(map);
            final storedSecret = await _platform.readSecret(key: _secretKey(spaceKey));
            if (storedSecret != null && storedSecret.isNotEmpty) {
              _state.password = storedSecret;
            } else if ((map['password'] as String?)?.isNotEmpty == true) {
              // One-time migration off legacy plaintext field if present.
              _state.password = map['password'] as String;
              await _saveState(spaceKey);
            }
          } else {
            _state = _SpaceSyncState(
              calendarTitle: _defaultCalendarTitle(),
              accountName: _defaultAccountName(),
            );
          }
        } else {
          _state = _SpaceSyncState(
            calendarTitle: _defaultCalendarTitle(),
            accountName: _defaultAccountName(),
          );
        }
      } catch (err) {
        debugPrint('[NativeCalendarSync] loadForActiveSpace failed: $err');
        _state = _SpaceSyncState(
          calendarTitle: _defaultCalendarTitle(),
          accountName: _defaultAccountName(),
        );
      }
    }

    if (_state.enabled &&
        _state.calendarId.isNotEmpty &&
        controller.isSignedIn &&
        _permissionStatus == NativeCalendarPermissionStatus.granted) {
      await _platform.startObserving(calendarId: _state.calendarId);
      if (syncIfDue && controller.isLive) {
        final last = _state.lastSyncedAt;
        if (last == null || _clock().difference(last) >= const Duration(minutes: 2)) {
          unawaited(syncNow(silent: true));
        }
      }
    } else {
      await _platform.stopObserving();
    }
    notifyListeners();
  }

  /// One-step activation: requests OS calendar access, creates the dedicated BotSeat calendar,
  /// silently provisions a writable backend sync account, and performs the initial two-way sync.
  /// Rolls back cleanly if any setup step (including enterprise policy check on `/caldav/`) fails.
  Future<bool> enableOneStep() async {
    if (_busy) return false;
    final spaceKey = _activeSpaceKey();
    if (_loadedSpaceKey != spaceKey) {
      await loadForActiveSpace();
    }
    _busy = true;
    _errorCode = null;
    _errorDetail = null;
    notifyListeners();

    final prevState = _state;
    String? newlyCreatedCalendarId;
    String? newlyCreatedAccountName;
    String? newlyCreatedSyncAccountId;

    Future<void> rollback() async {
      await _platform.stopObserving();
      final syncAccId = newlyCreatedSyncAccountId;
      if (syncAccId != null && syncAccId.isNotEmpty) {
        try {
          await deleteSyncAccount(syncAccId);
        } catch (_) {}
      }
      final calId = newlyCreatedCalendarId;
      if (calId != null && calId.isNotEmpty) {
        try {
          await _platform.deleteCalendar(
            calendarId: calId,
            accountName: newlyCreatedAccountName ?? _defaultAccountName(),
          );
        } catch (_) {}
      }
      await _deleteStateAndSecret(spaceKey);
      _state = _SpaceSyncState(
        calendarTitle: prevState.calendarTitle,
        accountName: prevState.accountName,
        includeRoutines: prevState.includeRoutines,
      );
      _loadedSpaceKey = spaceKey;
    }

    try {
      final granted = await _platform.requestPermission();
      _permissionStatus = granted
          ? NativeCalendarPermissionStatus.granted
          : await _platform.getPermissionStatus();
      if (!granted) {
        _errorCode = NativeCalendarSyncErrorCode.permissionDenied;
        return false;
      }

      final title = _defaultCalendarTitle();
      final accountName = _defaultAccountName();
      final hadCalendar = _state.calendarId.isNotEmpty;
      final calInfo = await _platform.ensureCalendar(
        calendarId: _state.calendarId.isEmpty ? null : _state.calendarId,
        title: title,
        accountName: accountName,
        colorArgb: _defaultCalendarColorArgb,
      );
      if (!hadCalendar) {
        newlyCreatedCalendarId = calInfo.calendarId;
        newlyCreatedAccountName = accountName;
      }

      final created = await createSyncAccount(
        label: _hiddenDeviceAccountLabel(),
        writable: true,
        kinds: kindsFor(includeRoutines: _state.includeRoutines),
      );
      if (created == null) {
        throw StateError('Sync account creation returned empty response');
      }
      final accountMap = created['account'] is Map
          ? Map<String, dynamic>.from(created['account'] as Map)
          : const <String, dynamic>{};
      final syncAccountId = (accountMap['id'] ?? '').toString();
      final username = (created['username'] ?? accountMap['username'] ?? '').toString();
      final password = (created['password'] ?? '').toString();
      final caldavPath = (created['caldavUrl'] ?? '/caldav/').toString();
      if (syncAccountId.isEmpty || username.isEmpty || password.isEmpty) {
        throw StateError('Incomplete sync credentials returned by server');
      }
      newlyCreatedSyncAccountId = syncAccountId;

      final resolvedCaldavUrl = _resolveCaldavBaseUrl(caldavPath);
      _state = _SpaceSyncState(
        enabled: true,
        calendarId: calInfo.calendarId,
        calendarTitle: calInfo.title,
        accountName: accountName,
        sourceTitle: calInfo.sourceTitle,
        syncAccountId: syncAccountId,
        caldavUrl: resolvedCaldavUrl,
        username: username,
        password: password,
        includeRoutines: _state.includeRoutines,
        items: <String, SyncedEventRecord>{},
      );
      _loadedSpaceKey = spaceKey;
      await _saveState(spaceKey);

      // Run initial bidirectional sync atomically before declaring setup complete.
      final ok = await _runSyncPass(spaceKey, allowReprovision: false);
      if (!ok) {
        await rollback();
        return false;
      }
      await _platform.startObserving(calendarId: _state.calendarId);
      return true;
    } catch (err) {
      _classifyError(err);
      await rollback();
      return false;
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  /// One-tap deactivation: removes the OS calendar, revokes the hidden backend sync account,
  /// and wipes local sync state + secret.
  Future<bool> disableAndCleanup() async {
    if (_busy) return false;
    final spaceKey = _activeSpaceKey();
    if (_loadedSpaceKey != spaceKey) {
      await loadForActiveSpace();
    }
    _busy = true;
    _errorCode = null;
    _errorDetail = null;
    notifyListeners();

    try {
      await _platform.stopObserving();
      if (_state.calendarId.isNotEmpty) {
        await _platform.deleteCalendar(
          calendarId: _state.calendarId,
          accountName: _state.accountName.isEmpty ? _defaultAccountName() : _state.accountName,
        );
      }
      if (_state.syncAccountId.isNotEmpty && controller.isLive) {
        try {
          await deleteSyncAccount(_state.syncAccountId);
        } catch (_) {
          // Best-effort cleanup if the server account was already revoked.
        }
      }
      await _deleteStateAndSecret(spaceKey);
      _state = _SpaceSyncState(
        calendarTitle: _defaultCalendarTitle(),
        accountName: _defaultAccountName(),
      );
      _loadedSpaceKey = spaceKey;
      return true;
    } catch (err) {
      _classifyError(err);
      return false;
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  /// Toggles whether recurring bot routines are included in the synced system calendar.
  Future<bool> setIncludeRoutines(bool value) async {
    final spaceKey = _activeSpaceKey();
    if (_loadedSpaceKey != spaceKey) {
      await loadForActiveSpace();
    }
    if (_state.includeRoutines == value) return true;
    _state.includeRoutines = value;
    _errorCode = null;
    _errorDetail = null;
    notifyListeners();

    if (!_state.enabled) {
      await _saveState(spaceKey);
      return true;
    }

    _busy = true;
    notifyListeners();
    try {
      if (_state.syncAccountId.isNotEmpty) {
        await patchSyncAccount(
          _state.syncAccountId,
          kinds: kindsFor(includeRoutines: value),
        );
      }
      await _saveState(spaceKey);
      await syncNow(silent: false);
      return true;
    } catch (err) {
      _state.includeRoutines = !value;
      _classifyError(err);
      return false;
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  /// Executes a full bidirectional sync pass (Device <-> BotSeat) with concurrency coalescing.
  Future<bool> syncNow({bool silent = false}) async {
    if (!controller.isLive) return false;
    final spaceKey = _activeSpaceKey();
    if (_loadedSpaceKey != spaceKey) {
      await loadForActiveSpace();
    }
    if (!_state.enabled) return false;
    if (_syncing) {
      _pendingResync = true;
      return true;
    }

    _syncing = true;
    if (!silent) {
      _errorCode = null;
      _errorDetail = null;
    }
    notifyListeners();

    var succeeded = false;
    try {
      _permissionStatus = await _platform.getPermissionStatus();
      if (_permissionStatus != NativeCalendarPermissionStatus.granted) {
        _errorCode = NativeCalendarSyncErrorCode.permissionDenied;
        return false;
      }

      final ok = await _runSyncPass(spaceKey, allowReprovision: true);
      succeeded = ok;
    } catch (err) {
      _classifyError(err);
      debugPrint('[NativeCalendarSync] syncNow failed: $err');
    } finally {
      _syncing = false;
      notifyListeners();
      if (_pendingResync) {
        _pendingResync = false;
        unawaited(syncNow(silent: true));
      }
    }
    return succeeded;
  }

  Future<bool> _runSyncPass(String spaceKey, {required bool allowReprovision}) async {
    // Ensure the OS calendar still exists (user might have manually removed it in system Calendar).
    final calInfo = await _platform.ensureCalendar(
      calendarId: _state.calendarId.isEmpty ? null : _state.calendarId,
      title: _state.calendarTitle.isEmpty ? _defaultCalendarTitle() : _state.calendarTitle,
      accountName: _state.accountName.isEmpty ? _defaultAccountName() : _state.accountName,
      colorArgb: _defaultCalendarColorArgb,
    );
    if (calInfo.calendarId != _state.calendarId) {
      // Calendar was re-created: clear stale nativeIds so all items re-populate cleanly.
      _state.calendarId = calInfo.calendarId;
      _state.items.clear();
    }

    final now = _clock();
    final fromMs = now.subtract(const Duration(days: 35)).millisecondsSinceEpoch;
    final toMs = now.add(const Duration(days: 185)).millisecondsSinceEpoch;
    final safeDeleteMinMs = now.subtract(const Duration(days: 30)).millisecondsSinceEpoch;
    final safeDeleteMaxMs = now.add(const Duration(days: 180)).millisecondsSinceEpoch;

    final reportResp = await _fetchRemoteReport();
    if ((reportResp.statusCode == 401 || reportResp.statusCode == 404) && allowReprovision) {
      final reprovisioned = await _tryReprovisionSyncAccount(spaceKey);
      if (reprovisioned) {
        return _runSyncPass(spaceKey, allowReprovision: false);
      }
    }
    if (reportResp.statusCode == 403) {
      _errorCode = NativeCalendarSyncErrorCode.enterpriseDisabled;
      return false;
    }
    if (reportResp.statusCode != 207 && reportResp.statusCode != 200) {
      throw HttpException('Calendar sync report failed (${reportResp.statusCode})');
    }

    var remoteItems = IcsCodec.parseMultistatusReport(reportResp.body);
    var remoteByUid = <String, CalDavReportItem>{
      for (final r in remoteItems) r.event.uid: r,
    };

    final localEvents = await _platform.listEvents(
      calendarId: _state.calendarId,
      fromMs: fromMs,
      toMs: toMs,
    );
    final localByNativeId = <String, NativeCalendarEvent>{
      for (final e in localEvents) e.nativeId: e,
    };
    final localBySyncUid = <String, NativeCalendarEvent>{
      for (final e in localEvents)
        if (e.syncUid != null && e.syncUid!.isNotEmpty) e.syncUid!: e,
    };

    final matchedNativeIds = <String>{};
    final createdInThisPass = <String>{};
    final accountName = _state.accountName.isEmpty ? _defaultAccountName() : _state.accountName;
    var pushedAny = false;

    // ------------------------------------------------------------------
    // Phase 1A: Push edits & deletions for previously synced items
    // ------------------------------------------------------------------
    final ledgerUids = _state.items.keys.toList(growable: false);
    for (final uid in ledgerUids) {
      if (_activeSpaceKey() != spaceKey) return false;
      final rec = _state.items[uid]!;
      final local = localByNativeId[rec.nativeId] ?? localBySyncUid[uid];
      final remote = remoteByUid[uid];

      if (local != null) {
        matchedNativeIds.add(local.nativeId);
      }

      if (local == null) {
        // Deleted locally (only propagate if inside the synced time window).
        final inWindow = rec.startMs >= safeDeleteMinMs && rec.startMs <= safeDeleteMaxMs;
        if (!inWindow) {
          _state.items.remove(uid);
          continue;
        }
        if (remote == null) {
          _state.items.remove(uid);
          continue;
        }
        final remoteUnchanged = remote.etag == rec.etag;
        if (remoteUnchanged) {
          final delUri = _resolveResourceUri(remote.href);
          final delResp = await _transport.send(
            method: 'DELETE',
            uri: delUri,
            username: _state.username,
            password: _state.password,
            headers: rec.etag.isNotEmpty ? <String, String>{'If-Match': rec.etag} : null,
          );
          if (delResp.statusCode == 200 || delResp.statusCode == 204 || delResp.statusCode == 404) {
            _state.items.remove(uid);
            remoteByUid.remove(uid);
            pushedAny = true;
            // Purge Android CalendarProvider soft-deleted tombstone row if present.
            if (rec.nativeId.isNotEmpty) {
              await _platform.deleteEvent(
                calendarId: _state.calendarId,
                accountName: accountName,
                nativeId: rec.nativeId,
              );
            }
          } else if (delResp.statusCode == 403 || delResp.statusCode == 412) {
            // Read-only item (403) or concurrent edit (412): let Phase 2 restore canonical state.
            _state.items.remove(uid);
          } else {
            // Transient server error (429/5xx/401): abort pass to preserve user's local deletion.
            throw HttpException('Calendar delete failed (${delResp.statusCode})');
          }
        } else {
          // Remote changed concurrently: server wins; Phase 2 will re-create locally.
          _state.items.remove(uid);
        }
        continue;
      }

      // Local still exists.
      if (remote == null) {
        // Server removed it: Phase 2 will clean it up locally.
        continue;
      }

      if (_localDiffersFromRecord(local, rec)) {
        final ics = IcsCodec.renderVEvent(
          uid: uid,
          summary: local.title.trim().isEmpty ? rec.title : local.title,
          description: local.notes,
          location: local.location,
          url: local.url ?? rec.url,
          startMs: local.startMs,
          endMs: local.endMs,
          allDay: local.allDay,
          allDayStartDate: local.allDayStartDate,
          allDayEndDateExclusive: local.allDayEndDateExclusive,
          dtStampUtc: now,
        );
        final putUri = _resolveResourceUri(remote.href);
        final putResp = await _transport.send(
          method: 'PUT',
          uri: putUri,
          username: _state.username,
          password: _state.password,
          headers: <String, String>{
            HttpHeaders.contentTypeHeader: 'text/calendar; charset=utf-8',
            if (rec.etag.isNotEmpty) 'If-Match': rec.etag,
          },
          body: ics,
        );
        if (putResp.statusCode == 200 || putResp.statusCode == 201 || putResp.statusCode == 204) {
          pushedAny = true;
          // Refresh local record baseline; Phase 2 refresh will sync authoritative server ETag.
          _state.items[uid] = SyncedEventRecord(
            uid: uid,
            href: remote.href,
            etag: putResp.etag ?? '',
            nativeId: local.nativeId,
            botseatItemId: rec.botseatItemId,
            title: local.title,
            notes: local.notes,
            location: local.location,
            url: local.url ?? rec.url,
            startMs: local.startMs,
            endMs: local.endMs,
            allDay: local.allDay,
            allDayStartDate: local.allDayStartDate,
            allDayEndDateExclusive: local.allDayEndDateExclusive,
          );
        } else if (putResp.statusCode == 403 || putResp.statusCode == 412) {
          // Read-only item (403) or concurrent server conflict (412): Phase 2 restores server state.
        } else {
          // Transient error (429/5xx/401): abort pass so local user edits are never overwritten.
          throw HttpException('Calendar update failed (${putResp.statusCode})');
        }
      }
    }

    // ------------------------------------------------------------------
    // Phase 1B: Push newly created local events (Device -> BotSeat Todo)
    // ------------------------------------------------------------------
    for (final local in localEvents) {
      if (_activeSpaceKey() != spaceKey) return false;
      if (matchedNativeIds.contains(local.nativeId)) continue;
      if (local.syncUid != null && remoteByUid.containsKey(local.syncUid)) continue;
      if (local.title.trim().isEmpty) continue;

      final newUid = _generateClientUid();
      final ics = IcsCodec.renderVEvent(
        uid: newUid,
        summary: local.title.trim(),
        description: local.notes,
        location: local.location,
        url: local.url,
        startMs: local.startMs,
        endMs: local.endMs,
        allDay: local.allDay,
        allDayStartDate: local.allDayStartDate,
        allDayEndDateExclusive: local.allDayEndDateExclusive,
        dtStampUtc: now,
      );
      final putUri = _eventsCollectionUri().resolve('$newUid.ics');
      final putResp = await _transport.send(
        method: 'PUT',
        uri: putUri,
        username: _state.username,
        password: _state.password,
        headers: const <String, String>{
          HttpHeaders.contentTypeHeader: 'text/calendar; charset=utf-8',
        },
        body: ics,
      );
      if (putResp.statusCode == 200 || putResp.statusCode == 201 || putResp.statusCode == 204) {
        pushedAny = true;
        createdInThisPass.add(newUid);
        _state.items[newUid] = SyncedEventRecord(
          uid: newUid,
          href: putUri.path,
          etag: putResp.etag ?? '',
          nativeId: local.nativeId,
          title: local.title.trim(),
          notes: local.notes,
          location: local.location,
          url: local.url,
          startMs: local.startMs,
          endMs: local.endMs,
          allDay: local.allDay,
          allDayStartDate: local.allDayStartDate,
          allDayEndDateExclusive: local.allDayEndDateExclusive,
        );
      } else if (putResp.statusCode != 403 && putResp.statusCode != 400) {
        throw HttpException('Calendar create failed (${putResp.statusCode})');
      }
    }

    // ------------------------------------------------------------------
    // Phase 2: Pull authoritative server state into OS calendar
    // ------------------------------------------------------------------
    if (_activeSpaceKey() != spaceKey) return false;
    if (pushedAny) {
      final refreshed = await _fetchRemoteReport();
      if (refreshed.statusCode == 207 || refreshed.statusCode == 200) {
        remoteItems = IcsCodec.parseMultistatusReport(refreshed.body);
        remoteByUid = <String, CalDavReportItem>{
          for (final r in remoteItems) r.event.uid: r,
        };
      }
    }

    for (final remote in remoteByUid.values) {
      if (_activeSpaceKey() != spaceKey) return false;
      final uid = remote.event.uid;
      final rec = _state.items[uid];
      final local = (rec != null ? localByNativeId[rec.nativeId] : null) ?? localBySyncUid[uid];

      final needsWrite = local == null ||
          rec == null ||
          rec.etag != remote.etag ||
          _localDiffersFromRemote(local, remote.event) ||
          local.dirty;

      String nativeId;
      if (needsWrite) {
        nativeId = await _platform.upsertEvent(
          calendarId: _state.calendarId,
          accountName: accountName,
          nativeId: local?.nativeId,
          syncUid: uid,
          title: remote.event.summary,
          notes: remote.event.description,
          location: remote.event.location,
          url: remote.event.url,
          startMs: remote.event.startMs,
          endMs: remote.event.endMs,
          allDay: remote.event.allDay,
          allDayStartDate: remote.event.allDayStartDate,
          allDayEndDateExclusive: remote.event.allDayEndDateExclusive,
        );
      } else {
        nativeId = local.nativeId;
      }

      _state.items[uid] = SyncedEventRecord(
        uid: uid,
        href: remote.href,
        etag: remote.etag,
        nativeId: nativeId,
        botseatItemId: remote.event.botseatItemId,
        title: remote.event.summary,
        notes: remote.event.description,
        location: remote.event.location,
        url: remote.event.url,
        startMs: remote.event.startMs,
        endMs: remote.event.endMs,
        allDay: remote.event.allDay,
        allDayStartDate: remote.event.allDayStartDate,
        allDayEndDateExclusive: remote.event.allDayEndDateExclusive,
      );
    }

    // Remove locally any previously synced events that no longer exist on server,
    // strictly inside the server's [-30d, +180d] window so outer-band creations aren't deleted.
    final staleUids = _state.items.keys.where((uid) => !remoteByUid.containsKey(uid)).toList(growable: false);
    for (final uid in staleUids) {
      final rec = _state.items[uid];
      if (rec == null) continue;
      final inServerWindow = rec.startMs >= safeDeleteMinMs && rec.startMs <= safeDeleteMaxMs;
      if (!inServerWindow || createdInThisPass.contains(uid)) {
        continue;
      }
      _state.items.remove(uid);
      if (rec.nativeId.isNotEmpty) {
        await _platform.deleteEvent(
          calendarId: _state.calendarId,
          accountName: accountName,
          nativeId: rec.nativeId,
        );
      }
    }

    if (_activeSpaceKey() != spaceKey) return false;
    _state.lastSyncedAt = _clock();
    _state.lastSyncedCount = _state.items.length;
    _errorCode = null;
    _errorDetail = null;
    await _saveState(spaceKey);

    if (pushedAny && onDidPushChanges != null) {
      unawaited(onDidPushChanges!());
    }
    return true;
  }

  Future<bool> _tryReprovisionSyncAccount(String spaceKey) async {
    try {
      final existing = await listSyncAccounts();
      final stillPresent = existing.any((a) => (a['id'] ?? '').toString() == _state.syncAccountId);
      if (stillPresent) return false;

      final created = await createSyncAccount(
        label: _hiddenDeviceAccountLabel(),
        writable: true,
        kinds: kindsFor(includeRoutines: _state.includeRoutines),
      );
      if (created == null) return false;
      final accountMap = created['account'] is Map
          ? Map<String, dynamic>.from(created['account'] as Map)
          : const <String, dynamic>{};
      final syncAccountId = (accountMap['id'] ?? '').toString();
      final username = (created['username'] ?? accountMap['username'] ?? '').toString();
      final password = (created['password'] ?? '').toString();
      final caldavPath = (created['caldavUrl'] ?? '/caldav/').toString();
      if (syncAccountId.isEmpty || username.isEmpty || password.isEmpty) return false;

      _state.syncAccountId = syncAccountId;
      _state.username = username;
      _state.password = password;
      _state.caldavUrl = _resolveCaldavBaseUrl(caldavPath);
      await _saveState(spaceKey);
      return true;
    } catch (_) {
      return false;
    }
  }

  Future<CalDavHttpResponse> _fetchRemoteReport() {
    return _transport.send(
      method: 'REPORT',
      uri: _eventsCollectionUri(),
      username: _state.username,
      password: _state.password,
      headers: const <String, String>{
        'Depth': '1',
        HttpHeaders.contentTypeHeader: 'application/xml; charset=utf-8',
      },
      body: IcsCodec.calendarQueryBody,
    );
  }

  String _resolveCaldavBaseUrl(String rawPathOrUrl) {
    final trimmed = rawPathOrUrl.trim();
    if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
      return trimmed.endsWith('/') ? trimmed : '$trimmed/';
    }
    final server = controller.serverUrl.trim().replaceAll(RegExp(r'/+$'), '');
    final path = trimmed.isEmpty ? '/caldav/' : (trimmed.startsWith('/') ? trimmed : '/$trimmed');
    final joined = '$server$path';
    return joined.endsWith('/') ? joined : '$joined/';
  }

  Uri _eventsCollectionUri() {
    final base = Uri.parse(_state.caldavUrl.endsWith('/') ? _state.caldavUrl : '${_state.caldavUrl}/');
    return base.resolve('calendars/${Uri.encodeComponent(_state.syncAccountId)}/events/');
  }

  Uri _resolveResourceUri(String href) {
    final base = Uri.parse(_state.caldavUrl);
    if (href.startsWith('http://') || href.startsWith('https://')) {
      return Uri.parse(href);
    }
    // Preserve reverse-proxy prefix (e.g. `https://host/botseat/caldav/` + `/caldav/...`).
    final basePath = base.path;
    final caldavIdx = basePath.indexOf('/caldav/');
    if (caldavIdx > 0 && href.startsWith('/caldav/')) {
      final prefix = basePath.substring(0, caldavIdx);
      return base.replace(path: '$prefix$href');
    }
    return base.resolve(href);
  }

  bool _localDiffersFromRecord(NativeCalendarEvent local, SyncedEventRecord rec) {
    if (local.title.trim() != rec.title.trim()) return true;
    if (local.allDay != rec.allDay) return true;
    if (local.allDay) {
      if ((local.allDayStartDate ?? '') != (rec.allDayStartDate ?? '')) return true;
      if ((local.allDayEndDateExclusive ?? '') != (rec.allDayEndDateExclusive ?? '')) return true;
    } else {
      if ((local.startMs - rec.startMs).abs() >= 60000) return true;
      if ((local.endMs - rec.endMs).abs() >= 60000) return true;
    }
    if ((local.notes ?? '').trim() != (rec.notes ?? '').trim()) return true;
    if ((local.location ?? '').trim() != (rec.location ?? '').trim()) return true;
    return false;
  }

  bool _localDiffersFromRemote(NativeCalendarEvent local, ParsedVEvent remote) {
    if (local.title.trim() != remote.summary.trim()) return true;
    if (local.allDay != remote.allDay) return true;
    if (local.allDay) {
      if ((local.allDayStartDate ?? '') != (remote.allDayStartDate ?? '')) return true;
      if ((local.allDayEndDateExclusive ?? '') != (remote.allDayEndDateExclusive ?? '')) return true;
    } else {
      if ((local.startMs - remote.startMs).abs() >= 60000) return true;
      if ((local.endMs - remote.endMs).abs() >= 60000) return true;
    }
    if ((local.notes ?? '').trim() != (remote.description ?? '').trim()) return true;
    if ((local.location ?? '').trim() != (remote.location ?? '').trim()) return true;
    return false;
  }

  String _generateClientUid() {
    final ts = _clock().millisecondsSinceEpoch.toRadixString(36);
    final rand = List<int>.generate(8, (_) => _random.nextInt(256))
        .map((b) => b.toRadixString(16).padLeft(2, '0'))
        .join();
    return 'bs-mob-$ts-$rand';
  }

  void _classifyError(Object err) {
    _errorDetail = err.toString();
    final msg = err.toString().toLowerCase();
    if (err is PlatformException) {
      if (err.code == 'permission_denied') {
        _errorCode = NativeCalendarSyncErrorCode.permissionDenied;
        return;
      }
      if (err.code == 'no_calendar_source') {
        _errorCode = NativeCalendarSyncErrorCode.noCalendarSource;
        return;
      }
    }
    if (msg.contains('403') || msg.contains('forbidden') || msg.contains('enterprise')) {
      _errorCode = NativeCalendarSyncErrorCode.enterpriseDisabled;
    } else if (err is SocketException ||
        err is TimeoutException ||
        msg.contains('socket') ||
        msg.contains('connection') ||
        msg.contains('timed out')) {
      _errorCode = NativeCalendarSyncErrorCode.networkError;
    } else {
      _errorCode = NativeCalendarSyncErrorCode.syncFailed;
    }
  }

  void _handleNativeCalendarChanged() {
    if (_state.enabled && controller.isLive && !_busy) {
      unawaited(syncNow(silent: true));
    }
  }

  Future<void> _handleBackgroundSync() async {
    if (_state.enabled && controller.isLive && !_busy) {
      await syncNow(silent: true);
    }
  }

  Future<bool> openSystemCalendar() => _platform.openSystemCalendar();

  Future<bool> openAppSettings() => _platform.openAppSettings();

  @override
  void dispose() {
    _platform.setChangeHandlers();
    unawaited(_platform.stopObserving());
    _transport.close();
    super.dispose();
  }
}
