import 'dart:convert';

import 'package:flutter/foundation.dart';

import '../bridge/api.dart' as ffi;
import '../l10n/app_strings.dart';
import '../state/app_state.dart';

@immutable
class PluginConnectionSummary {
  const PluginConnectionSummary({
    required this.id,
    required this.pluginKey,
    required this.accountLabel,
    required this.status,
    this.lastError,
  });

  final String id;
  final String pluginKey;
  final String accountLabel;
  final String status;
  final String? lastError;

  bool get isConnected => status == 'connected' || status == 'ready' || status == 'active';
}

@immutable
class PluginOAuthStartResult {
  const PluginOAuthStartResult({
    required this.authorizationUrl,
    required this.state,
    required this.codeChallengeMethod,
  });

  final String authorizationUrl;
  final String state;
  final String codeChallengeMethod;
}

@immutable
class PluginDeviceLinkState {
  const PluginDeviceLinkState({
    required this.status,
    required this.sessionId,
    required this.challengeGeneration,
    this.sessionExpiresAt,
    this.qrCodeDataUrl,
    this.qrPngBytes,
  });

  final String status;
  final String sessionId;
  final int challengeGeneration;
  final String? sessionExpiresAt;
  final String? qrCodeDataUrl;
  final Uint8List? qrPngBytes;

  bool get isLinked => status == 'linked' || status == 'connected' || status == 'completed';
  bool get isTerminal => isLinked || status == 'expired' || status == 'cancelled' || status == 'failed';
}

@immutable
class PluginToolTestResult {
  const PluginToolTestResult({
    required this.ok,
    required this.message,
  });

  final bool ok;
  final String message;
}

typedef OAuthStartInvoker = Future<PluginOAuthStartResult> Function({
  required String connectionId,
  required String authorizationEndpoint,
  String? tokenEndpoint,
  required String clientId,
  required String redirectUri,
  String? scope,
  required bool mobileHandoff,
});

typedef OAuthCallbackInvoker = Future<void> Function({
  required String connectionId,
  required String state,
  required String code,
});

typedef SecureKvGetter = Future<String?> Function(String key);
typedef SecureKvPutter = Future<void> Function(String key, String value);

@immutable
class _PendingOAuthStateRecord {
  const _PendingOAuthStateRecord({
    required this.connectionId,
    required this.createdAtMs,
  });

  final String connectionId;
  final int createdAtMs;

  Map<String, Object?> toJson() => <String, Object?>{
        'connectionId': connectionId,
        'createdAtMs': createdAtMs,
      };

  static _PendingOAuthStateRecord? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final cid = raw['connectionId']?.toString().trim() ?? '';
    final created = (raw['createdAtMs'] as num?)?.toInt();
    if (cid.isEmpty || created == null) return null;
    return _PendingOAuthStateRecord(connectionId: cid, createdAtMs: created);
  }
}

/// Real-server gateway for Spec 010 plugin catalog, installation, multi-account
/// OAuth 2.1 / manual-auth, QR `device-link` pairing, tool tests, storage bot
/// access, and custom MCP registration.
class LivePluginsGateway {
  LivePluginsGateway({
    required this.controller,
    this.startOAuthOverride,
    this.completeOAuthCallbackOverride,
    this.secureKvGetOverride,
    this.secureKvPutOverride,
    this.nowMsOverride,
  });

  /// Default mobile OAuth redirect URI captured directly by iOS `ASWebAuthenticationSession`
  /// and Android `ACTION_VIEW` deep-link intent filters.
  static const String mobileDirectRedirectUri = 'botseat://app/v1/oauth/callback';

  /// Rust encrypted KV key storing pending OAuth `state -> {connectionId, createdAtMs}`.
  static const String oauthStatesKvKey = 'plugin_oauth_states_v1';

  /// Client-side TTL for persisted pending OAuth states (~10 minutes).
  static const Duration oauthStateTtl = Duration(minutes: 10);

  /// Computes the server-hosted HTTPS OAuth callback relay URI for providers that only
  /// accept `https://` redirect URIs (or loopback `http://` in local dev).
  static String? httpsRelayRedirectUriForServer(String serverUrl) {
    final uri = Uri.tryParse(serverUrl.trim());
    if (uri == null || uri.host.isEmpty) return null;
    final scheme = uri.scheme.toLowerCase();
    final host = uri.host.toLowerCase();
    final isLoopback = host == 'localhost' || host == '127.0.0.1' || host == '::1';
    if (scheme == 'https' || (scheme == 'http' && isLoopback)) {
      return '${uri.origin}/api/v0/plugin-oauth/callback';
    }
    return null;
  }

  final AppController controller;
  OAuthStartInvoker? startOAuthOverride;
  OAuthCallbackInvoker? completeOAuthCallbackOverride;
  SecureKvGetter? secureKvGetOverride;
  SecureKvPutter? secureKvPutOverride;
  int Function()? nowMsOverride;

  final Map<String, List<PluginConnectionSummary>> _connectionsByPlugin = <String, List<PluginConnectionSummary>>{};
  final Map<String, _PendingOAuthStateRecord> _pendingOAuthStates = <String, _PendingOAuthStateRecord>{};

  int _nowMs() => nowMsOverride != null ? nowMsOverride!() : DateTime.now().millisecondsSinceEpoch;

  @visibleForTesting
  int get inMemoryPendingOAuthStateCount => _pendingOAuthStates.length;

  List<PluginConnectionSummary> connectionsFor(String pluginKey) =>
      List<PluginConnectionSummary>.unmodifiable(_connectionsByPlugin[pluginKey] ?? const <PluginConnectionSummary>[]);

  bool _isExpired(_PendingOAuthStateRecord record, int nowMs) =>
      nowMs - record.createdAtMs > oauthStateTtl.inMilliseconds;

  Future<Map<String, _PendingOAuthStateRecord>> _readPersistedOAuthStates() async {
    try {
      final raw = secureKvGetOverride != null
          ? await secureKvGetOverride!(oauthStatesKvKey)
          : await ffi.secureKvGet(key: oauthStatesKvKey);
      if (raw == null || raw.trim().isEmpty) {
        return <String, _PendingOAuthStateRecord>{};
      }
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return <String, _PendingOAuthStateRecord>{};
      final out = <String, _PendingOAuthStateRecord>{};
      for (final entry in decoded.entries) {
        final key = entry.key.toString().trim();
        final rec = _PendingOAuthStateRecord.fromJson(entry.value);
        if (key.isNotEmpty && rec != null) {
          out[key] = rec;
        }
      }
      return out;
    } catch (_) {
      return <String, _PendingOAuthStateRecord>{};
    }
  }

  Future<void> _writePersistedOAuthStates(Map<String, _PendingOAuthStateRecord> entries) async {
    final encoded = jsonEncode(<String, Object?>{
      for (final entry in entries.entries) entry.key: entry.value.toJson(),
    });
    try {
      if (secureKvPutOverride != null) {
        await secureKvPutOverride!(oauthStatesKvKey, encoded);
      } else {
        await ffi.secureKvPut(key: oauthStatesKvKey, value: encoded);
      }
    } catch (_) {
      // Ignore persistence error when Rust Core is not initialized in offline preview mode.
    }
  }

  /// Persists the active OAuth `state -> {connectionId, createdAtMs}` mapping in
  /// memory and in Rust encrypted KV (`secure_kv`) so callbacks survive cold starts.
  Future<void> registerPendingOAuthState(String state, String connectionId) async {
    final trimmedState = state.trim();
    final trimmedConn = connectionId.trim();
    if (trimmedState.isEmpty || trimmedConn.isEmpty) return;
    final now = _nowMs();
    final merged = await _readPersistedOAuthStates();
    merged.addAll(_pendingOAuthStates);
    merged.removeWhere((_, rec) => _isExpired(rec, now));
    final record = _PendingOAuthStateRecord(connectionId: trimmedConn, createdAtMs: now);
    merged[trimmedState] = record;
    _pendingOAuthStates
      ..clear()
      ..addAll(merged);
    await _writePersistedOAuthStates(merged);
  }

  /// Restores non-expired pending OAuth states from Rust encrypted KV into memory.
  Future<void> restorePendingOAuthStates() async {
    final now = _nowMs();
    final persisted = await _readPersistedOAuthStates();
    final beforeLen = persisted.length;
    persisted.removeWhere((_, rec) => _isExpired(rec, now));
    _pendingOAuthStates.addAll(persisted);
    if (persisted.length != beforeLen) {
      await _writePersistedOAuthStates(persisted);
    }
  }

  /// Syncs `GET /api/v0/plugins` and caches per-plugin connections.
  Future<List<PluginItem>> listPlugins() async {
    if (!controller.isLive) return controller.plugins;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugins');
    final decoded = jsonDecode(raw);
    final list = decoded is Map
        ? (decoded['plugins'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
        : (decoded is List ? decoded : const <dynamic>[]);

    final plugins = <PluginItem>[];
    _connectionsByPlugin.clear();

    for (final p in list.whereType<Map>()) {
      final key = (p['key'] ?? p['pluginKey'] ?? p['id'] ?? '').toString();
      if (key.isEmpty) continue;
      final connsRaw = p['connections'] as List? ?? const <dynamic>[];
      final conns = <PluginConnectionSummary>[
        for (final c in connsRaw.whereType<Map>())
          if ((c['id'] ?? '').toString().isNotEmpty)
            PluginConnectionSummary(
              id: (c['id'] ?? '').toString(),
              pluginKey: key,
              accountLabel: (c['accountLabel'] ?? c['account_label'] ?? 'Default').toString(),
              status: (c['status'] ?? 'configured').toString().toLowerCase(),
              lastError: (c['lastError'] ?? c['last_error'])?.toString(),
            ),
      ];
      _connectionsByPlugin[key] = conns;

      final installed = p['installed'] == true || conns.isNotEmpty;
      final connectedCount = conns.where((c) => c.isConnected).length;
      final needsAuth = conns.any((c) => c.status == 'needs_auth' || c.status == 'expired');
      final hasDeviceLink = p['authKind']?.toString() == 'device_link' ||
          key == 'wechat' ||
          key == 'whatsapp' ||
          key == 'signal';

      final PluginConnectionState state;
      if (!installed) {
        state = PluginConnectionState.notInstalled;
      } else if (connectedCount > 0 || p['connected'] == true) {
        state = PluginConnectionState.connected;
      } else if (needsAuth) {
        state = hasDeviceLink ? PluginConnectionState.needsScan : PluginConnectionState.expired;
      } else {
        state = hasDeviceLink ? PluginConnectionState.needsScan : PluginConnectionState.installed;
      }

      plugins.add(
        PluginItem(
          id: key,
          name: LocalizedText.same((p['name'] ?? key).toString()),
          description: LocalizedText.same((p['description'] ?? '').toString()),
          category: LocalizedText.same((p['category'] ?? 'Tools').toString()),
          state: state,
          accounts: conns.length,
          featured: p['featured'] == true,
          toolsCount: (p['toolsCount'] as num?)?.toInt() ?? (p['toolCount'] as num?)?.toInt(),
          publisher: p['publisher'] is String && (p['publisher'] as String).isNotEmpty
              ? LocalizedText.same(p['publisher'] as String)
              : null,
        ),
      );
    }

    controller.applyPlugins(plugins);
    controller.updateSettings(
      (cur) => cur.copyWith(
        installedPlugins: plugins.where((p) => p.state != PluginConnectionState.notInstalled).length,
      ),
    );
    return plugins;
  }

  /// Installs a plugin via `POST /api/v0/plugins/install` and reads back authoritative state.
  Future<void> installPlugin(String pluginKey) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/install',
      bodyJson: jsonEncode(<String, Object?>{'pluginKey': pluginKey}),
    );
    await listPlugins();
  }

  /// Uninstalls a plugin via `DELETE /api/v0/plugins/{key}` and reads back authoritative state.
  Future<void> uninstallPlugin(String pluginKey) async {
    await ffi.apiRequest(method: 'DELETE', apiPath: '/api/v0/plugins/$pluginKey');
    await listPlugins();
  }

  /// Creates an account connection for [pluginKey] via `POST /api/v0/plugins/{key}/connections`.
  Future<PluginConnectionSummary> createConnection(String pluginKey, {String accountLabel = 'Default'}) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/$pluginKey/connections',
      bodyJson: jsonEncode(<String, Object?>{'accountLabel': accountLabel}),
    );
    final decoded = jsonDecode(raw);
    final obj = decoded is Map
        ? (decoded['connection'] is Map ? decoded['connection'] as Map : decoded)
        : const <String, dynamic>{};
    final conn = PluginConnectionSummary(
      id: (obj['id'] ?? '').toString(),
      pluginKey: pluginKey,
      accountLabel: (obj['accountLabel'] ?? accountLabel).toString(),
      status: (obj['status'] ?? 'configured').toString().toLowerCase(),
      lastError: obj['lastError']?.toString(),
    );
    await listPlugins();
    return conn;
  }

  /// Returns an existing connection ID for [pluginKey], creating one if needed.
  Future<PluginConnectionSummary> ensureConnection(String pluginKey, {String accountLabel = 'Default'}) async {
    final existing = _connectionsByPlugin[pluginKey];
    if (existing != null && existing.isNotEmpty) return existing.first;
    await listPlugins();
    final refreshed = _connectionsByPlugin[pluginKey];
    if (refreshed != null && refreshed.isNotEmpty) return refreshed.first;
    return createConnection(pluginKey, accountLabel: accountLabel);
  }

  /// Starts OAuth 2.1 PKCE (`POST /api/v0/plugin-connections/{id}/authenticate`)
  /// and durably persists `state -> {connectionId, createdAtMs}` in Rust encrypted KV.
  Future<PluginOAuthStartResult> startOAuth(
    String connectionId, {
    required String authorizationEndpoint,
    String? tokenEndpoint,
    required String clientId,
    required String redirectUri,
    String? scope,
  }) async {
    final trimmedEndpoint = authorizationEndpoint.trim();
    final trimmedToken = tokenEndpoint?.trim();
    final trimmedClientId = clientId.trim();
    final trimmedRedirect = redirectUri.trim();
    final trimmedScope = scope?.trim();

    final PluginOAuthStartResult result;
    if (startOAuthOverride != null) {
      result = await startOAuthOverride!(
        connectionId: connectionId,
        authorizationEndpoint: trimmedEndpoint,
        tokenEndpoint: (trimmedToken != null && trimmedToken.isNotEmpty) ? trimmedToken : null,
        clientId: trimmedClientId,
        redirectUri: trimmedRedirect,
        scope: (trimmedScope != null && trimmedScope.isNotEmpty) ? trimmedScope : null,
        mobileHandoff: true,
      );
    } else {
      final raw = await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/plugin-connections/$connectionId/authenticate',
        bodyJson: jsonEncode(<String, Object?>{
          'authorizationEndpoint': trimmedEndpoint,
          if (trimmedToken != null && trimmedToken.isNotEmpty) 'tokenEndpoint': trimmedToken,
          'clientId': trimmedClientId,
          'redirectUri': trimmedRedirect,
          if (trimmedScope != null && trimmedScope.isNotEmpty) 'scope': trimmedScope,
          'mobileHandoff': true,
        }),
      );
      final map = jsonDecode(raw) as Map<String, dynamic>;
      result = PluginOAuthStartResult(
        authorizationUrl: (map['authorizationUrl'] ?? '').toString(),
        state: (map['state'] ?? '').toString(),
        codeChallengeMethod: (map['codeChallengeMethod'] ?? 'S256').toString(),
      );
    }
    await registerPendingOAuthState(result.state, connectionId);
    return result;
  }

  /// Completes an OAuth 2.1 callback received via `botseat://app/v1/oauth/callback`
  /// by calling `POST /api/v0/plugin-connections/{id}/authenticate/callback`.
  ///
  /// Fails closed client-side (making zero server requests) when [state] is unknown
  /// or expired (> 10 minutes), restoring from Rust encrypted KV on cold start.
  Future<void> completeOAuthCallback({
    required String state,
    required String code,
    String? connectionId,
  }) async {
    final trimmedState = state.trim();
    final trimmedCode = code.trim();
    if (trimmedState.isEmpty || trimmedCode.isEmpty) {
      throw StateError('OAuth callback missing state or code');
    }

    final now = _nowMs();
    String? targetId = connectionId?.trim();
    if (targetId == null || targetId.isEmpty) {
      var record = _pendingOAuthStates[trimmedState];
      if (record == null) {
        final persisted = await _readPersistedOAuthStates();
        final restoredRecord = persisted[trimmedState];
        if (restoredRecord != null) {
          record = restoredRecord;
          if (_isExpired(restoredRecord, now)) {
            persisted.removeWhere((_, r) => _isExpired(r, now));
            await _writePersistedOAuthStates(persisted);
            throw StateError('OAuth authorization expired. Please start OAuth sign-in again.');
          }
          persisted.removeWhere((_, r) => _isExpired(r, now));
          _pendingOAuthStates.addAll(persisted);
        }
      } else if (_isExpired(record, now)) {
        _pendingOAuthStates.remove(trimmedState);
        final persisted = await _readPersistedOAuthStates();
        persisted.remove(trimmedState);
        persisted.removeWhere((_, r) => _isExpired(r, now));
        await _writePersistedOAuthStates(persisted);
        throw StateError('OAuth authorization expired. Please start OAuth sign-in again.');
      }
      targetId = record?.connectionId;
    }

    if (targetId == null || targetId.isEmpty) {
      throw StateError('Unknown or expired OAuth state. Please start OAuth sign-in again from this device.');
    }

    if (completeOAuthCallbackOverride != null) {
      await completeOAuthCallbackOverride!(
        connectionId: targetId,
        state: trimmedState,
        code: trimmedCode,
      );
      _pendingOAuthStates.remove(trimmedState);
      final persisted = await _readPersistedOAuthStates();
      persisted.remove(trimmedState);
      persisted.removeWhere((_, r) => _isExpired(r, _nowMs()));
      await _writePersistedOAuthStates(persisted);
      return;
    }

    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-connections/$targetId/authenticate/callback',
      bodyJson: jsonEncode(<String, Object?>{
        'state': trimmedState,
        'code': trimmedCode,
      }),
    );
    _pendingOAuthStates.remove(trimmedState);
    final persisted = await _readPersistedOAuthStates();
    persisted.remove(trimmedState);
    persisted.removeWhere((_, r) => _isExpired(r, _nowMs()));
    await _writePersistedOAuthStates(persisted);
    await listPlugins();
  }

  /// Completes OAuth via pasted callback URL or manual token (`POST /api/v0/plugin-connections/{id}/authenticate/manual`).
  Future<void> submitManualAuth(
    String connectionId, {
    String? callbackUrl,
    String? accessToken,
    String? refreshToken,
  }) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-connections/$connectionId/authenticate/manual',
      bodyJson: jsonEncode(<String, Object?>{
        if (callbackUrl != null && callbackUrl.trim().isNotEmpty) 'callbackUrl': callbackUrl.trim(),
        if (accessToken != null && accessToken.trim().isNotEmpty) 'accessToken': accessToken.trim(),
        if (refreshToken != null && refreshToken.trim().isNotEmpty) 'refreshToken': refreshToken.trim(),
      }),
    );
    await listPlugins();
  }

  /// Drives QR device-link state machine (`POST /api/v0/plugin-connections/{id}/device-link/poll`).
  Future<PluginDeviceLinkState> pollDeviceLink(
    String connectionId, {
    required String action,
    String? sessionId,
  }) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-connections/$connectionId/device-link/poll',
      bodyJson: jsonEncode(<String, Object?>{
        'action': action,
        if (sessionId != null && sessionId.isNotEmpty) 'sessionId': sessionId,
      }),
    );
    final decoded = jsonDecode(raw);
    final map = decoded is Map
        ? (decoded['deviceLink'] is Map ? Map<String, dynamic>.from(decoded['deviceLink'] as Map) : Map<String, dynamic>.from(decoded))
        : const <String, dynamic>{};
    final dataUrl = map['qrCodeDataUrl']?.toString();
    final state = PluginDeviceLinkState(
      status: (map['status'] ?? 'pending').toString().toLowerCase(),
      sessionId: (map['sessionId'] ?? sessionId ?? '').toString(),
      challengeGeneration: (map['challengeGeneration'] as num?)?.toInt() ?? 1,
      sessionExpiresAt: map['sessionExpiresAt']?.toString(),
      qrCodeDataUrl: dataUrl,
      qrPngBytes: decodeDataUrlPng(dataUrl),
    );
    if (state.isLinked) {
      await listPlugins();
    }
    return state;
  }

  /// Cancels an active QR device-link session (`POST /api/v0/plugin-connections/{id}/device-link/cancel`).
  Future<void> cancelDeviceLink(String connectionId) async {
    try {
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/plugin-connections/$connectionId/device-link/cancel',
        bodyJson: jsonEncode(<String, Object?>{}),
      );
    } catch (_) {}
  }

  /// Tests tool connectivity (`POST /api/v0/plugin-connections/{id}/test`).
  /// Requires an explicit positive indicator (`ok == true`, `success == true`,
  /// or `status` in `ok`/`connected`/`healthy`) rather than treating `{}` as ok.
  Future<PluginToolTestResult> testConnection(String connectionId) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-connections/$connectionId/test',
      bodyJson: jsonEncode(<String, Object?>{}),
    );
    final decoded = jsonDecode(raw);
    if (decoded is Map) {
      final status = decoded['status']?.toString().toLowerCase();
      final ok = decoded['ok'] == true ||
          decoded['success'] == true ||
          status == 'ok' ||
          status == 'connected' ||
          status == 'healthy';
      final msg = (decoded['message'] ?? decoded['summary'] ?? decoded['error'] ?? (ok ? 'OK' : 'Test did not report success')).toString();
      return PluginToolTestResult(ok: ok, message: msg);
    }
    return const PluginToolTestResult(ok: false, message: 'Unexpected test response');
  }

  Future<void> disconnectConnection(String connectionId) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-connections/$connectionId/disconnect',
      bodyJson: jsonEncode(<String, Object?>{}),
    );
    await listPlugins();
  }

  Future<void> connectConnection(String connectionId) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-connections/$connectionId/connect',
      bodyJson: jsonEncode(<String, Object?>{}),
    );
    await listPlugins();
  }

  /// Registers a custom MCP server via `POST /api/v0/plugins/custom-mcp`.
  Future<void> addCustomMcp(String rawJson) async {
    final parsed = jsonDecode(rawJson);
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/custom-mcp',
      bodyJson: jsonEncode(parsed),
    );
    await listPlugins();
  }

  /// Reads cloud-drive per-bot access (`GET /api/v0/plugin-connections/{id}/storage/bot-access`).
  Future<Map<String, bool>> loadStorageBotAccess(String connectionId) async {
    try {
      final raw = await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/v0/plugin-connections/$connectionId/storage/bot-access',
      );
      final decoded = jsonDecode(raw);
      final out = <String, bool>{};
      if (decoded is Map) {
        final list = decoded['bots'] as List? ?? decoded['access'] as List? ?? const <dynamic>[];
        for (final entry in list.whereType<Map>()) {
          final bid = (entry['botId'] ?? entry['id'] ?? '').toString();
          if (bid.isNotEmpty) {
            out[bid] = entry['allowed'] == true || entry['enabled'] == true;
          }
        }
      }
      return out;
    } catch (_) {
      return const <String, bool>{};
    }
  }

  Future<void> saveStorageBotAccess(String connectionId, String botId, bool allowed) async {
    await ffi.apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/plugin-connections/$connectionId/storage/bot-access',
      bodyJson: jsonEncode(<String, Object?>{
        'botId': botId,
        'allowed': allowed,
      }),
    );
  }

  /// Decodes a `data:image/png;base64,...` QR payload safely.
  @visibleForTesting
  static Uint8List? decodeDataUrlPng(String? dataUrl) {
    if (dataUrl == null || dataUrl.isEmpty) return null;
    const prefix = 'data:image/png;base64,';
    if (!dataUrl.startsWith(prefix)) return null;
    try {
      final b64 = dataUrl.substring(prefix.length).trim();
      final bytes = base64Decode(b64);
      return bytes.isEmpty ? null : Uint8List.fromList(bytes);
    } catch (_) {
      return null;
    }
  }
}
