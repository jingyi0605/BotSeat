import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../bridge/api.dart' as ffi;
import '../bridge/types.dart' as ffi_types;
import '../state/app_state.dart';
import 'push_route.dart';

@immutable
class SharedFileItem {
  const SharedFileItem({
    required this.path,
    required this.name,
    required this.mimeType,
    this.byteSize = 0,
  });

  final String path;
  final String name;
  final String mimeType;
  final int byteSize;
}

@immutable
class SharedPayload {
  const SharedPayload({
    this.text = '',
    this.url,
    this.files = const <SharedFileItem>[],
  });

  final String text;
  final String? url;
  final List<SharedFileItem> files;

  bool get isEmpty => text.trim().isEmpty && (url == null || url!.trim().isEmpty) && files.isEmpty;

  /// Stable content fingerprint used to avoid re-pushing `/share` on app resume
  /// after the user has already dismissed the same staged payload in this session.
  String get signature =>
      '${text.trim()}|${url?.trim() ?? ''}|${files.map((f) => '${f.path}:${f.byteSize}').join(',')}';

  /// Composes only textual note/body/URL content. Attached files are uploaded
  /// separately via `POST /api/v0/assets` and passed as `LocalAttachmentRef`s
  /// rather than faked as plain text.
  String toComposedMessage({String extraNote = ''}) {
    final parts = <String>[];
    if (extraNote.trim().isNotEmpty) parts.add(extraNote.trim());
    if (text.trim().isNotEmpty) parts.add(text.trim());
    if (url != null && url!.trim().isNotEmpty && !text.contains(url!.trim())) {
      parts.add(url!.trim());
    }
    return parts.join('\n');
  }
}

@immutable
class PushRegistrationSnapshot {
  const PushRegistrationSnapshot({
    required this.installationId,
    required this.platform,
    required this.enabled,
    this.lastSeenAt,
  });

  final String installationId;
  final String platform;
  final bool enabled;
  final String? lastSeenAt;
}

typedef ShareFileUploader = Future<ffi_types.LocalAttachmentRef> Function(SharedFileItem file);
typedef ShareMessageSender = Future<void> Function({
  required String channelId,
  required String text,
  required List<ffi_types.LocalAttachmentRef> attachmentRefs,
});
typedef ApiRequestFn = Future<String> Function({
  required String method,
  required String apiPath,
  String? bodyJson,
});

/// Session credentials handed to Android native background code (keep-connection service).
/// Native code has no Flutter engine, so it needs its own copy of the server URL and bearer token.
/// Returns null when the credentials cannot be read (see `PushSyncState.needsCredentials`).
typedef NativeSessionCredentialsProvider =
    Future<({String serverUrl, String token, Map<String, String> headers})?> Function();

/// Default provider: reads the active space's server URL, session token and required headers
/// from Rust Core so native background push code can reach the server without Flutter.
Future<({String serverUrl, String token, Map<String, String> headers})?>
    rustCoreNativeCredentials() async {
  final creds = await ffi.nativePushCredentials();
  if (creds == null) return null;
  return (
    serverUrl: creds.serverUrl,
    token: creds.token,
    headers: {for (final h in creds.headers) h.name: h.value},
  );
}
typedef PendingShareClearer = Future<void> Function();
typedef PresenceSeqProvider = Future<int> Function();

/// Manages APNs/FCM push device registration (`/api/v0/notification-devices`),
/// persisted monotonic online presence (`/api/v0/notification-presence`), notification
/// preferences, external OAuth browser launch, and native share/deep-link handoff
/// via `com.botseat.mobile/push_and_share`.
class LivePushAndShareGateway {
  LivePushAndShareGateway({
    required this.controller,
    this.uploadFileOverride,
    this.sendMessageOverride,
    this.clearPendingOverride,
    this.nextPresenceSeqOverride,
    this.apiRequestOverride,
    this.nativeCredentialsProvider,
    this.pushChannelOverride,
    this.platformOverride,
  });

  static const MethodChannel _nativeChannel = MethodChannel('com.botseat.mobile/push_and_share');

  final AppController controller;
  final ShareFileUploader? uploadFileOverride;
  final ShareMessageSender? sendMessageOverride;
  PendingShareClearer? clearPendingOverride;
  final PresenceSeqProvider? nextPresenceSeqOverride;
  final ApiRequestFn? apiRequestOverride;
  final NativeSessionCredentialsProvider? nativeCredentialsProvider;

  /// Test hook replacing the Android `push_channel` MethodChannel.
  final Future<Object?> Function(String method, [Map<String, Object?>? args])? pushChannelOverride;

  /// Test hook: `'ios'` or `'android'` instead of `Platform`.
  final String? platformOverride;

  static const MethodChannel _androidPushChannel = MethodChannel('com.botseat.mobile/push_channel');

  /// Latest registration/route state, observed by the settings section.
  final ValueNotifier<PushSyncState?> syncState = ValueNotifier<PushSyncState?>(null);

  Future<String> _api(String method, String path, [String? body]) => apiRequestOverride != null
      ? apiRequestOverride!(method: method, apiPath: path, bodyJson: body)
      : ffi.apiRequest(method: method, apiPath: path, bodyJson: body);

  bool get _isIos => (platformOverride ?? (Platform.isIOS ? 'ios' : 'android')) == 'ios';

  Future<Object?> _androidCall(String method, [Map<String, Object?>? args]) {
    if (pushChannelOverride != null) return pushChannelOverride!(method, args);
    return _androidPushChannel.invokeMethod<Object?>(method, args);
  }

  PushRegistrationSnapshot? _lastRegistration;
  void Function(String rawUrl)? _onDeepLink;
  void Function(String pushToken)? _onPushToken;
  String? _dismissedShareSignature;

  PushRegistrationSnapshot? get lastRegistration => _lastRegistration;

  /// Returns `true` when [payload] is non-empty and was not already dismissed
  /// by the user during the current app session.
  bool shouldAutoOpenPendingShare(SharedPayload payload) =>
      !payload.isEmpty && _dismissedShareSignature != payload.signature;

  /// Marks [payload] as dismissed for the current session so backing out of
  /// `ShareTargetScreen` without sending does not re-push `/share` on every resume.
  void markShareDismissed(SharedPayload? payload) {
    if (payload == null || payload.isEmpty) {
      _dismissedShareSignature = null;
      return;
    }
    _dismissedShareSignature = payload.signature;
  }

  /// Clears any session-level share dismissal (e.g. when a new `/share` deep link arrives).
  void clearDismissedShare() {
    _dismissedShareSignature = null;
  }

  /// Explicitly discards the staged native `PendingShare` payload and clears temporary files.
  Future<void> discardPendingShare() async {
    _dismissedShareSignature = null;
    if (clearPendingOverride != null) {
      await clearPendingOverride!();
    } else {
      await clearPendingSharePayload();
    }
  }

  void _syncNativeMethodHandler() {
    if (_onDeepLink == null && _onPushToken == null) {
      _nativeChannel.setMethodCallHandler(null);
      return;
    }
    _nativeChannel.setMethodCallHandler((call) async {
      if (call.method == 'onDeepLink' && call.arguments is String) {
        final raw = (call.arguments as String).trim();
        if (raw.isNotEmpty) {
          _onDeepLink?.call(raw);
        }
      } else if (call.method == 'onPushToken' && call.arguments is String) {
        final token = (call.arguments as String).trim();
        if (token.isNotEmpty) {
          _onPushToken?.call(token);
        }
      }
      return null;
    });
  }

  /// Registers a callback for warm incoming deep links pushed from Android `onNewIntent`
  /// or iOS `SceneDelegate`/`AppDelegate`.
  void setOnDeepLinkHandler(void Function(String rawUrl)? handler) {
    _onDeepLink = handler;
    _syncNativeMethodHandler();
  }

  /// Registers a callback invoked when iOS `didRegisterForRemoteNotificationsWithDeviceToken`
  /// delivers a fresh APNs device token so registration happens immediately after grant.
  void setOnPushTokenHandler(void Function(String pushToken)? handler) {
    _onPushToken = handler;
    _syncNativeMethodHandler();
  }

  /// Registers an APNs (iOS) or FCM (Android) push token with the server
  /// (`POST /api/v0/notification-devices`).
  Future<PushRegistrationSnapshot> registerPushDevice({
    required String installationId,
    required String platform,
    required String provider,
    required String pushToken,
    required String notificationScope,
    String? apnsEnvironment,
    String? apnsTopic,
    String? timeZone,
    String? locale,
    String? payloadKey,
    int? payloadKeyVersion,
  }) async {
    final body = <String, Object?>{
      'installationId': installationId.trim(),
      'platform': platform,
      'provider': provider,
      'pushToken': pushToken.trim(),
      'notificationScope': notificationScope.trim(),
      if (apnsEnvironment != null) 'apnsEnvironment': apnsEnvironment,
      if (apnsTopic != null) 'apnsTopic': apnsTopic,
      if (timeZone != null && timeZone.isNotEmpty) 'timeZone': timeZone,
      if (locale != null && locale.isNotEmpty) 'locale': locale,
      if (payloadKey != null) 'payloadKey': payloadKey,
      if (payloadKey != null) 'payloadKeyVersion': payloadKeyVersion ?? 1,
    };
    final raw = await _api('POST', '/api/v0/notification-devices', jsonEncode(body));
    final map = jsonDecode(raw) as Map<String, dynamic>;
    final snap = PushRegistrationSnapshot(
      installationId: (map['installationId'] ?? installationId).toString(),
      platform: (map['platform'] ?? platform).toString(),
      enabled: map['enabled'] != false,
      lastSeenAt: map['lastSeenAt']?.toString(),
    );
    _lastRegistration = snap;
    return snap;
  }

  /// Requests OS notification permission (triggers `registerForRemoteNotifications()` on iOS).
  Future<bool> requestPushPermission() async {
    if (kIsWeb || (!Platform.isIOS && !Platform.isAndroid)) return false;
    try {
      return (await _nativeChannel.invokeMethod<bool>('requestPushPermission')) ?? false;
    } catch (_) {
      return false;
    }
  }

  /// Launches the system browser (`ASWebAuthenticationSession` on iOS / `ACTION_VIEW` on Android)
  /// for OAuth 2.1 PKCE authorization.
  Future<bool> openAuthUrl(String url) async {
    if (kIsWeb || (!Platform.isIOS && !Platform.isAndroid)) return false;
    try {
      return (await _nativeChannel.invokeMethod<bool>(
            'openAuthUrl',
            <String, Object?>{'url': url},
          )) ??
          false;
    } catch (_) {
      return false;
    }
  }

  /// Registers this device on its delivery channel (APNs on iOS; FCM / UnifiedPush / keep-connection
  /// on Android) and refreshes the server route. iOS always registers its APNs token with a payload
  /// key regardless of the route; the server decides whether anything is sent.
  Future<PushRegistrationSnapshot?> syncNativePushToken({
    required String installationId,
    required String notificationScope,
  }) async {
    if (!controller.isLive || kIsWeb) return null;
    if (platformOverride == null && !Platform.isIOS && !Platform.isAndroid) return null;
    try {
      final state = _isIos
          ? await _syncIos(installationId, notificationScope)
          : await _syncAndroid(installationId, notificationScope);
      syncState.value = state;
      return _lastRegistration;
    } catch (err) {
      debugPrint('[LivePushAndShareGateway] syncNativePushToken skipped: $err');
      return null;
    }
  }

  Future<PushSyncState> _syncIos(String installationId, String scope) async {
    final token = await _nativeChannel.invokeMethod<String>('getPushToken');
    PushRouteInfo? route;
    if (token != null && token.trim().length >= 20) {
      final key = await _nativeChannel.invokeMethod<Map<Object?, Object?>>(
        'getPayloadKey',
        <String, Object?>{'scope': scope},
      );
      await registerPushDevice(
        installationId: installationId,
        platform: 'ios',
        provider: 'apns',
        pushToken: token.trim(),
        notificationScope: scope,
        apnsEnvironment: kReleaseMode ? 'production' : 'development',
        apnsTopic: 'dev.botseat.mobile',
        timeZone: controller.settings.timeZoneId,
        locale: controller.locale.name,
        payloadKey: key?['key']?.toString(),
        payloadKeyVersion: (key?['version'] as num?)?.toInt(),
      );
    }
    route = await fetchRoute(installationId);
    return PushSyncState(channel: PushChannel.apns, route: route);
  }

  Future<PushSyncState> _syncAndroid(String installationId, String scope) async {
    final capsRaw = await _androidCall('capabilities') as Map<Object?, Object?>?;
    var caps = AndroidPushCapabilities.fromMap(capsRaw ?? const <Object?, Object?>{});
    final route = await fetchRoute(installationId);
    final previous = caps.channel;
    final chosen = chooseAndroidChannel(route: route, caps: caps);

    var needsCredentials = false;
    final creds = await nativeCredentialsProvider?.call();
    if (creds != null) {
      await _androidCall('configureCredentials', <String, Object?>{
        'serverUrl': creds.serverUrl,
        'token': creds.token,
        'headers': creds.headers,
        'installationId': installationId,
        'scope': scope,
      });
    } else if (chosen == PushChannel.keepConnection) {
      needsCredentials = true;
    }
    final manual = caps.channelManual && previous == chosen;
    await _androidCall('selectChannel', <String, Object?>{'channel': chosen.nativeName, 'manual': manual});

    final key = await _androidCall('getPayloadKey', <String, Object?>{'scope': scope}) as Map<Object?, Object?>?;
    String? pushToken;
    switch (chosen) {
      case PushChannel.fcm:
        pushToken = await _androidCall('getFcmToken') as String?;
      case PushChannel.unifiedPush:
        pushToken = (await _androidCall('getUnifiedPushEndpoint')) as String?;
      case PushChannel.keepConnection:
        pushToken = 'local-stream';
      case PushChannel.apns:
        break;
    }
    String? error;
    if (pushToken != null && pushToken.isNotEmpty) {
      await registerPushDevice(
        installationId: installationId,
        platform: 'android',
        provider: chosen.provider,
        pushToken: pushToken,
        notificationScope: scope,
        timeZone: controller.settings.timeZoneId,
        locale: controller.locale.name,
        payloadKey: key?['key']?.toString(),
        payloadKeyVersion: (key?['version'] as num?)?.toInt(),
      );
    } else {
      error = chosen == PushChannel.unifiedPush ? 'unifiedpush_endpoint_pending' : 'push_token_unavailable';
    }
    caps = AndroidPushCapabilities.fromMap(
      (await _androidCall('capabilities') as Map<Object?, Object?>?) ?? const <Object?, Object?>{},
    );
    final refreshed = await fetchRoute(installationId) ?? route;
    return PushSyncState(
      channel: chosen,
      route: refreshed,
      previousChannel: (previous != null && previous != chosen) ? previous : null,
      error: error,
      capabilities: caps,
      needsCredentials: needsCredentials,
    );
  }

  // ---- Server route (Spec 014.1 §2.3.1) ----

  Future<PushRouteInfo?> fetchRoute(String installationId) async {
    try {
      final raw = await _api(
        'GET',
        '/api/v0/notification-route?installationId=${Uri.encodeQueryComponent(installationId)}',
      );
      return PushRouteInfo.fromJson(jsonDecode(raw) as Map<String, dynamic>);
    } catch (err) {
      debugPrint('[LivePushAndShareGateway] fetchRoute failed: $err');
      return null;
    }
  }

  Future<OfficialTerms> fetchOfficialTerms() async {
    final raw = await _api('GET', '/api/v0/notification-route/official-terms');
    return OfficialTerms.fromJson(jsonDecode(raw) as Map<String, dynamic>);
  }

  /// `PUT /api/notification-route`. Throws on `terms_acceptance_required` etc.
  Future<void> putRoute({required PushRouteMode mode, String? relayUrl, int? acceptedTermsVersion}) async {
    await _api(
      'PUT',
      '/api/v0/notification-route',
      jsonEncode(<String, Object?>{
        'mode': mode.wire,
        if (relayUrl != null) 'relayUrl': relayUrl,
        if (acceptedTermsVersion != null) 'acceptedTermsVersion': acceptedTermsVersion,
      }),
    );
  }

  /// `POST /api/notification-devices/{id}/test` (202 → poll the route for `device.lastResult`).
  Future<void> sendTestPush(String installationId) async {
    await _api('POST', '/api/v0/notification-devices/${Uri.encodeComponent(installationId)}/test', '{}');
  }

  // ---- Android channel management ----

  Future<AndroidPushCapabilities?> androidCapabilities() async {
    if (_isIos) return null;
    final raw = await _androidCall('capabilities') as Map<Object?, Object?>?;
    return raw == null ? null : AndroidPushCapabilities.fromMap(raw);
  }

  /// Manual channel switch (Android). Returns false when the channel cannot be activated.
  Future<bool> switchAndroidChannel({
    required PushChannel channel,
    required String installationId,
    required String scope,
  }) async {
    await _androidCall('selectChannel', <String, Object?>{'channel': channel.nativeName, 'manual': true});
    if (channel == PushChannel.unifiedPush) {
      final ok = await _androidCall('registerUnifiedPush') as bool? ?? false;
      if (!ok) return false;
    }
    final state = await _syncAndroid(installationId, scope);
    syncState.value = state;
    return true;
  }

  Future<void> requestAndroidNotificationPermission() => _androidCall('requestNotificationPermission');
  Future<void> requestAndroidBatteryExemption() => _androidCall('requestBatteryExemption');
  Future<void> openAndroidAutoStartSettings() => _androidCall('openAutoStartSettings');
  Future<void> openUnifiedPushGuide() => _androidCall('openDistributorGuide');

  /// Deactivates the registered push device (`DELETE /api/v0/notification-devices/{id}`).
  Future<void> unregisterPushDevice(String installationId) async {
    if (!controller.isLive) return;
    try {
      await ffi.apiRequest(
        method: 'DELETE',
        apiPath: '/api/v0/notification-devices/${Uri.encodeComponent(installationId)}',
      );
      if (_lastRegistration?.installationId == installationId) {
        _lastRegistration = null;
      }
    } catch (err) {
      debugPrint('[LivePushAndShareGateway] unregisterPushDevice ignored: $err');
    }
  }

  /// Reports foreground/background presence (`POST /api/v0/notification-presence`)
  /// using a Rust-persisted strictly monotonic `sequence` (`max(prev + 1, nowMs)`)
  /// so restarts never regress `client_seq`.
  Future<bool> updatePresence({
    required String clientId,
    required bool active,
    String? activeChannelId,
  }) async {
    if (!controller.isLive) return false;
    final platform = _presencePlatform();
    try {
      // Inside the try: the sequence read fails while no space session is active yet (cold start).
      final int seq;
      if (nextPresenceSeqOverride != null) {
        seq = await nextPresenceSeqOverride!();
      } else {
        seq = (await ffi.nextPresenceSeq()).toInt();
      }
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/notification-presence',
        bodyJson: jsonEncode(<String, Object?>{
          'clientId': clientId,
          'sequence': seq,
          'platform': platform,
          'active': active,
          if (activeChannelId != null && activeChannelId.isNotEmpty) 'channelId': activeChannelId,
        }),
      );
      return true;
    } catch (err) {
      debugPrint('[LivePushAndShareGateway] updatePresence failed: $err');
      return false;
    }
  }

  /// Persists notification preferences via `PATCH /api/v0/notification-preferences`
  /// matching `PatchNotificationPreferencesRequest { smartEnabled, botMessageLevel }`.
  /// `botMessageLevel` must be `'every_message'` or `'final_only'`.
  /// Throws on failure so callers can revert optimistic UI and show errors.
  Future<void> updatePreferences({
    bool? smartEnabled,
    String? botMessageLevel,
  }) async {
    if (!controller.isLive) return;
    if (botMessageLevel != null &&
        botMessageLevel != 'every_message' &&
        botMessageLevel != 'final_only') {
      throw ArgumentError.value(
        botMessageLevel,
        'botMessageLevel',
        "botMessageLevel must be 'every_message' or 'final_only'",
      );
    }
    final body = <String, Object?>{
      if (smartEnabled != null) 'smartEnabled': smartEnabled,
      if (botMessageLevel != null) 'botMessageLevel': botMessageLevel,
    };
    if (body.isEmpty) return;
    await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/notification-preferences',
      bodyJson: jsonEncode(body),
    );
  }

  /// Uploads every staged file via Rust Core streaming `POST /api/v0/assets`,
  /// attaches the resulting `sha256` refs to the message, sends/persists via outbox,
  /// and ONLY clears pending share files AFTER upload & delivery succeed.
  Future<List<ffi_types.LocalAttachmentRef>> deliverSharedPayload({
    required String channelId,
    required SharedPayload payload,
    String extraNote = '',
    required ShareMessageSender defaultSend,
  }) async {
    final composed = payload.toComposedMessage(extraNote: extraNote);
    if (composed.trim().isEmpty && payload.files.isEmpty) {
      throw StateError('Shared payload is empty');
    }

    final uploaded = <ffi_types.LocalAttachmentRef>[];
    for (final file in payload.files) {
      final ref = uploadFileOverride != null
          ? await uploadFileOverride!(file)
          : await ffi.uploadAssetFile(
              filePath: file.path,
              fileName: file.name,
              mimeType: file.mimeType,
            );
      if (ref.sha256 == null || ref.sha256!.trim().isEmpty) {
        throw StateError('Uploaded asset missing sha256 for ${file.name}');
      }
      uploaded.add(ref);
    }

    final sender = sendMessageOverride ?? defaultSend;
    await sender(
      channelId: channelId,
      text: composed,
      attachmentRefs: uploaded,
    );

    _dismissedShareSignature = null;
    if (clearPendingOverride != null) {
      await clearPendingOverride!();
    } else {
      await clearPendingSharePayload();
    }
    return uploaded;
  }

  /// Reads any pending OS share payload (Android `ACTION_SEND` / iOS Share Extension App Group).
  Future<SharedPayload?> fetchPendingSharePayload() async {
    if (kIsWeb || (!Platform.isIOS && !Platform.isAndroid)) return null;
    try {
      final raw = await _nativeChannel.invokeMethod<Map<Object?, Object?>>('getPendingSharePayload');
      if (raw == null) return null;
      final text = (raw['text'] ?? '').toString();
      final url = raw['url']?.toString();
      final filesRaw = raw['files'] as List<Object?>? ?? const <Object?>[];
      final files = <SharedFileItem>[
        for (final entry in filesRaw.whereType<Map<Object?, Object?>>())
          if ((entry['path'] ?? '').toString().isNotEmpty)
            SharedFileItem(
              path: entry['path'].toString(),
              name: (entry['name'] ?? 'file').toString(),
              mimeType: (entry['mimeType'] ?? 'application/octet-stream').toString(),
              byteSize: (entry['byteSize'] as num?)?.toInt() ?? 0,
            ),
      ];
      final payload = SharedPayload(text: text, url: url, files: files);
      return payload.isEmpty ? null : payload;
    } catch (_) {
      return null;
    }
  }

  /// Clears native staged share payload and deletes temporary App Group / cache files.
  Future<void> clearPendingSharePayload() async {
    if (kIsWeb || (!Platform.isIOS && !Platform.isAndroid)) return;
    try {
      await _nativeChannel.invokeMethod<bool>('clearPendingSharePayload');
    } catch (_) {}
  }

  /// Consumes a cold-start or warm deep link (`botseat://...`) from native intent/URL handler.
  Future<String?> consumePendingDeepLink() async {
    if (kIsWeb || (!Platform.isIOS && !Platform.isAndroid)) return null;
    try {
      final link = await _nativeChannel.invokeMethod<String>('consumePendingDeepLink');
      return (link != null && link.trim().isNotEmpty) ? link.trim() : null;
    } catch (_) {
      return null;
    }
  }

  static String _presencePlatform() {
    if (kIsWeb) return 'macos';
    if (Platform.isIOS) return 'ios';
    if (Platform.isAndroid) return 'android';
    if (Platform.isWindows) return 'windows';
    return 'macos';
  }
}
