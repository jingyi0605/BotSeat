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

typedef OAuthCallbackInvoker = Future<void> Function({
  required String connectionId,
  required String state,
  required String code,
});

/// Real-server gateway for Spec 010 plugin catalog, installation, multi-account
/// OAuth 2.1 / manual-auth, QR `device-link` pairing, tool tests, storage bot
/// access, and custom MCP registration.
class LivePluginsGateway {
  LivePluginsGateway({
    required this.controller,
    this.completeOAuthCallbackOverride,
  });

  final AppController controller;
  OAuthCallbackInvoker? completeOAuthCallbackOverride;
  final Map<String, List<PluginConnectionSummary>> _connectionsByPlugin = <String, List<PluginConnectionSummary>>{};
  final Map<String, String> _connectionIdByOAuthState = <String, String>{};
  String? _lastOAuthConnectionId;

  List<PluginConnectionSummary> connectionsFor(String pluginKey) =>
      List<PluginConnectionSummary>.unmodifiable(_connectionsByPlugin[pluginKey] ?? const <PluginConnectionSummary>[]);

  /// Records the active OAuth state -> connection mapping so deep-link callbacks
  /// (`botseat://app/v1/oauth/callback?state=...&code=...`) target the exact connection.
  void registerPendingOAuthState(String state, String connectionId) {
    if (state.isNotEmpty && connectionId.isNotEmpty) {
      _connectionIdByOAuthState[state] = connectionId;
      _lastOAuthConnectionId = connectionId;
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

  /// Starts OAuth 2.1 PKCE (`POST /api/v0/plugin-connections/{id}/authenticate`).
  Future<PluginOAuthStartResult> startOAuth(
    String connectionId, {
    required String authorizationEndpoint,
    String? tokenEndpoint,
    required String clientId,
    required String redirectUri,
    String? scope,
  }) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-connections/$connectionId/authenticate',
      bodyJson: jsonEncode(<String, Object?>{
        'authorizationEndpoint': authorizationEndpoint.trim(),
        if (tokenEndpoint != null && tokenEndpoint.trim().isNotEmpty) 'tokenEndpoint': tokenEndpoint.trim(),
        'clientId': clientId.trim(),
        'redirectUri': redirectUri.trim(),
        if (scope != null && scope.trim().isNotEmpty) 'scope': scope.trim(),
      }),
    );
    final map = jsonDecode(raw) as Map<String, dynamic>;
    final result = PluginOAuthStartResult(
      authorizationUrl: (map['authorizationUrl'] ?? '').toString(),
      state: (map['state'] ?? '').toString(),
      codeChallengeMethod: (map['codeChallengeMethod'] ?? 'S256').toString(),
    );
    registerPendingOAuthState(result.state, connectionId);
    return result;
  }

  /// Completes an OAuth 2.1 callback received via `botseat://app/v1/oauth/callback`
  /// by calling `POST /api/v0/plugin-connections/{id}/authenticate/callback`.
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
    String? targetId = connectionId ?? _connectionIdByOAuthState[trimmedState] ?? _lastOAuthConnectionId;
    if (targetId == null && controller.isLive && completeOAuthCallbackOverride == null) {
      await listPlugins();
      for (final list in _connectionsByPlugin.values) {
        for (final c in list) {
          if (c.status == 'needs_auth') {
            targetId = c.id;
            break;
          }
        }
        if (targetId != null) break;
      }
    }
    if (targetId == null || targetId.isEmpty) {
      throw StateError('No pending OAuth plugin connection found for callback state');
    }
    if (completeOAuthCallbackOverride != null) {
      await completeOAuthCallbackOverride!(
        connectionId: targetId,
        state: trimmedState,
        code: trimmedCode,
      );
      _connectionIdByOAuthState.remove(trimmedState);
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
    _connectionIdByOAuthState.remove(trimmedState);
    if (_lastOAuthConnectionId == targetId) {
      _lastOAuthConnectionId = null;
    }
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
