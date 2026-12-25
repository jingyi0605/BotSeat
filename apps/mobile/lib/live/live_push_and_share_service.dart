import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../bridge/api.dart' as ffi;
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

  String toComposedMessage({String extraNote = ''}) {
    final parts = <String>[];
    if (extraNote.trim().isNotEmpty) parts.add(extraNote.trim());
    if (text.trim().isNotEmpty) parts.add(text.trim());
    if (url != null && url!.trim().isNotEmpty && !text.contains(url!.trim())) {
      parts.add(url!.trim());
    }
    if (files.isNotEmpty) {
      final names = files.map((f) => f.name).join(', ');
      parts.add('[Shared files: $names]');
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

/// Manages APNs/FCM push device registration (`/api/v0/notification-devices`),
/// monotonic online presence (`/api/v0/notification-presence`), notification
/// preferences, and native share handoff via `com.botseat.mobile/push_and_share`.
class LivePushAndShareGateway {
  LivePushAndShareGateway({required this.controller});

  static const MethodChannel _nativeChannel = MethodChannel('com.botseat.mobile/push_and_share');

  final AppController controller;
  int _presenceSeq = 0;
  PushRegistrationSnapshot? _lastRegistration;

  PushRegistrationSnapshot? get lastRegistration => _lastRegistration;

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
  /// with strictly monotonic `sequence` so active chats suppress duplicate pushes.
  Future<void> updatePresence({
    required String clientId,
    required bool active,
    String? activeChannelId,
  }) async {
    if (!controller.isLive) return;
    _presenceSeq += 1;
    final platform = _presencePlatform();
    try {
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/notification-presence',
        bodyJson: jsonEncode(<String, Object?>{
          'clientId': clientId,
          'sequence': _presenceSeq,
          'platform': platform,
          'active': active,
          if (activeChannelId != null && activeChannelId.isNotEmpty) 'channelId': activeChannelId,
        }),
      );
    } catch (err) {
      debugPrint('[LivePushAndShareGateway] updatePresence failed: $err');
    }
  }

  /// Persists notification preference toggles via `PATCH /api/v0/notification-preferences`.
  Future<void> updatePreferences({required bool enabled}) async {
    if (!controller.isLive) return;
    try {
      await ffi.apiRequest(
        method: 'PATCH',
        apiPath: '/api/v0/notification-preferences',
        bodyJson: jsonEncode(<String, Object?>{'enabled': enabled}),
      );
    } catch (err) {
      debugPrint('[LivePushAndShareGateway] updatePreferences failed: $err');
    }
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

  /// Clears pending OS share payload and deletes any staged App Group / cache temp files.
  Future<void> clearPendingSharePayload() async {
    if (kIsWeb || (!Platform.isIOS && !Platform.isAndroid)) return;
    try {
      await _nativeChannel.invokeMethod<void>('clearPendingSharePayload');
    } catch (_) {}
  }

  static String _presencePlatform() {
    if (kIsWeb) return 'macos';
    if (Platform.isIOS) return 'ios';
    if (Platform.isAndroid) return 'android';
    if (Platform.isWindows) return 'windows';
    return 'macos';
  }
}
