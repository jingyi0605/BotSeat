import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../bridge/api.dart' as ffi;
import '../bridge/types.dart' as ffi_types;
import '../state/app_state.dart';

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
  });

  static const MethodChannel _nativeChannel = MethodChannel('com.botseat.mobile/push_and_share');

  final AppController controller;
  final ShareFileUploader? uploadFileOverride;
  final ShareMessageSender? sendMessageOverride;
  PendingShareClearer? clearPendingOverride;
  final PresenceSeqProvider? nextPresenceSeqOverride;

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
    };
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/notification-devices',
      bodyJson: jsonEncode(body),
    );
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

  /// Queries the native OS channel for a live APNs/FCM token and registers it
  /// if available. Returns null if the platform has no push token yet.
  Future<PushRegistrationSnapshot?> syncNativePushToken({
    required String installationId,
    required String notificationScope,
  }) async {
    if (!controller.isLive || kIsWeb) return null;
    if (!Platform.isIOS && !Platform.isAndroid) return null;
    try {
      final token = await _nativeChannel.invokeMethod<String>('getPushToken');
      if (token == null || token.trim().length < 20) return null;
      final isIos = Platform.isIOS;
      return await registerPushDevice(
        installationId: installationId,
        platform: isIos ? 'ios' : 'android',
        provider: isIos ? 'apns' : 'fcm',
        pushToken: token.trim(),
        notificationScope: notificationScope,
        apnsEnvironment: isIos ? (kReleaseMode ? 'production' : 'development') : null,
        apnsTopic: isIos ? 'dev.botseat.mobile' : null,
        timeZone: controller.settings.timeZoneId,
        locale: controller.locale.name,
      );
    } catch (err) {
      debugPrint('[LivePushAndShareGateway] syncNativePushToken skipped: $err');
      return null;
    }
  }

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
    final int seq;
    if (nextPresenceSeqOverride != null) {
      seq = await nextPresenceSeqOverride!();
    } else {
      seq = (await ffi.nextPresenceSeq()).toInt();
    }
    final platform = _presencePlatform();
    try {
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
