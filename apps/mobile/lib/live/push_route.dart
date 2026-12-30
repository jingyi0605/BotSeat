import 'package:flutter/foundation.dart';

/// Server-side background push route (`GET /api/notification-route`, Spec 014.1 §2.3.1).
enum PushRouteMode {
  localOnly,
  relay,
  direct;

  static PushRouteMode parse(Object? raw) => switch (raw?.toString()) {
        'relay' => PushRouteMode.relay,
        'direct' => PushRouteMode.direct,
        _ => PushRouteMode.localOnly,
      };

  String get wire => switch (this) {
        PushRouteMode.localOnly => 'local_only',
        PushRouteMode.relay => 'relay',
        PushRouteMode.direct => 'direct',
      };
}

/// Delivery channel of this device.
enum PushChannel {
  apns,
  fcm,
  unifiedPush,
  keepConnection;

  /// `provider` value of `POST /api/notification-devices`.
  String get provider => switch (this) {
        PushChannel.apns => 'apns',
        PushChannel.fcm => 'fcm',
        PushChannel.unifiedPush => 'unifiedpush',
        PushChannel.keepConnection => 'local_stream',
      };

  /// Name persisted by the Android native store.
  String get nativeName => switch (this) {
        PushChannel.apns => 'apns',
        PushChannel.fcm => 'fcm',
        PushChannel.unifiedPush => 'unifiedpush',
        PushChannel.keepConnection => 'keep_connection',
      };

  static PushChannel? fromNative(String? raw) => switch (raw) {
        'apns' => PushChannel.apns,
        'fcm' => PushChannel.fcm,
        'unifiedpush' => PushChannel.unifiedPush,
        'keep_connection' => PushChannel.keepConnection,
        _ => null,
      };
}

@immutable
class PushDeviceInfo {
  const PushDeviceInfo({
    required this.provider,
    required this.active,
    required this.localOnlyRoute,
    this.lastResult,
    this.lastAt,
  });

  factory PushDeviceInfo.fromJson(Map<String, dynamic> j) => PushDeviceInfo(
        provider: (j['provider'] ?? '').toString(),
        active: j['active'] != false,
        localOnlyRoute: j['localOnlyRoute'] == true,
        lastResult: j['lastResult']?.toString(),
        lastAt: j['lastAt']?.toString(),
      );

  final String provider;
  final bool active;
  final bool localOnlyRoute;
  final String? lastResult;
  final String? lastAt;
}

@immutable
class PushRouteInfo {
  const PushRouteInfo({
    required this.mode,
    this.relayUrl,
    this.official = false,
    this.relayRegistered = false,
    this.termsAcceptedVersion,
    this.termsAcceptedAt,
    this.termsOutdated = false,
    this.canManage = false,
    this.managedByEnterprise = false,
    this.enterpriseRouteConfigured = false,
    this.device,
  });

  factory PushRouteInfo.fromJson(Map<String, dynamic> j) => PushRouteInfo(
        mode: PushRouteMode.parse(j['mode']),
        relayUrl: j['relayUrl']?.toString(),
        official: j['official'] == true,
        relayRegistered: j['relayRegistered'] == true,
        termsAcceptedVersion: (j['termsAcceptedVersion'] as num?)?.toInt(),
        termsAcceptedAt: j['termsAcceptedAt']?.toString(),
        termsOutdated: j['termsOutdated'] == true,
        canManage: j['canManage'] == true,
        managedByEnterprise: j['managedByEnterprise'] == true,
        enterpriseRouteConfigured: j['enterpriseRouteConfigured'] == true,
        device: j['device'] is Map<String, dynamic>
            ? PushDeviceInfo.fromJson(j['device'] as Map<String, dynamic>)
            : null,
      );

  final PushRouteMode mode;
  final String? relayUrl;
  final bool official;
  final bool relayRegistered;
  final int? termsAcceptedVersion;
  final String? termsAcceptedAt;
  final bool termsOutdated;
  final bool canManage;
  final bool managedByEnterprise;
  final bool enterpriseRouteConfigured;
  final PushDeviceInfo? device;

  bool get backgroundEnabled => mode != PushRouteMode.localOnly;

  /// Whether the "enable official push service" entry is shown (owners of personal servers only).
  bool get showOfficialEntry => canManage && !managedByEnterprise;
}

@immutable
class OfficialTerms {
  const OfficialTerms({
    required this.version,
    required this.summaryZh,
    required this.summaryEn,
    required this.termsUrl,
    required this.privacyUrl,
  });

  factory OfficialTerms.fromJson(Map<String, dynamic> j) {
    final summary = (j['summary'] as Map?)?.cast<String, dynamic>() ?? const <String, dynamic>{};
    return OfficialTerms(
      version: (j['version'] as num?)?.toInt() ?? 0,
      summaryZh: (summary['zh-CN'] ?? '').toString(),
      summaryEn: (summary['en-US'] ?? '').toString(),
      termsUrl: (j['termsUrl'] ?? '').toString(),
      privacyUrl: (j['privacyUrl'] ?? '').toString(),
    );
  }

  final int version;
  final String summaryZh;
  final String summaryEn;
  final String termsUrl;
  final String privacyUrl;

  String summaryFor({required bool zh}) => zh ? (summaryZh.isNotEmpty ? summaryZh : summaryEn) : (summaryEn.isNotEmpty ? summaryEn : summaryZh);
}

/// Android capabilities reported by `PushChannelBridge.capabilities`.
@immutable
class AndroidPushCapabilities {
  const AndroidPushCapabilities({
    this.fcmAvailable = false,
    this.unifiedPushDistributors = const <String>[],
    this.notificationsAllowed = false,
    this.batteryExempt = false,
    this.channel,
    this.channelManual = false,
    this.unifiedPushEndpoint,
  });

  factory AndroidPushCapabilities.fromMap(Map<Object?, Object?> m) => AndroidPushCapabilities(
        fcmAvailable: m['fcmAvailable'] == true,
        unifiedPushDistributors:
            ((m['unifiedPushDistributors'] as List?) ?? const <Object?>[]).map((e) => e.toString()).toList(),
        notificationsAllowed: m['notificationsAllowed'] == true,
        batteryExempt: m['batteryExempt'] == true,
        channel: PushChannel.fromNative(m['channel']?.toString()),
        channelManual: m['channelManual'] == true,
        unifiedPushEndpoint: m['unifiedPushEndpoint']?.toString(),
      );

  final bool fcmAvailable;
  final List<String> unifiedPushDistributors;
  final bool notificationsAllowed;
  final bool batteryExempt;
  final PushChannel? channel;
  final bool channelManual;
  final String? unifiedPushEndpoint;
}

/// Why the user sees no background push (settings explanations, `requirements.md` 需求 5/8).
enum PushNotice {
  none,
  enterpriseNotEnabled,
  serverNotEnabled,
}

PushNotice pushNoticeFor(PushRouteInfo? route) {
  if (route == null || route.backgroundEnabled) return PushNotice.none;
  if (route.managedByEnterprise && !route.enterpriseRouteConfigured) return PushNotice.enterpriseNotEnabled;
  if (route.managedByEnterprise) return PushNotice.none;
  return PushNotice.serverNotEnabled;
}

/// Android auto channel selection (`design.md` §3.3.8): FCM when the route reaches a relay/direct
/// sender and Google Play services + Firebase config exist, otherwise keep-connection. UnifiedPush
/// is chosen only manually. A manual choice stays while still usable.
PushChannel chooseAndroidChannel({
  required PushRouteInfo? route,
  required AndroidPushCapabilities caps,
}) {
  final current = caps.channel;
  if (caps.channelManual && current != null) {
    final usable = switch (current) {
      PushChannel.fcm => caps.fcmAvailable && (route?.backgroundEnabled ?? false),
      // UnifiedPush goes to a distributor the user chose, so it works under local_only too
      // (requirements 7.2); it only needs an installed distributor.
      PushChannel.unifiedPush => caps.unifiedPushDistributors.isNotEmpty || caps.unifiedPushEndpoint != null,
      PushChannel.keepConnection => true,
      PushChannel.apns => false,
    };
    if (usable) return current;
  }
  if ((route?.backgroundEnabled ?? false) && caps.fcmAvailable) return PushChannel.fcm;
  return PushChannel.keepConnection;
}

/// Result of one registration pass, shown in settings.
@immutable
class PushSyncState {
  const PushSyncState({
    required this.channel,
    this.route,
    this.previousChannel,
    this.error,
    this.capabilities,
    this.needsCredentials = false,
  });

  final PushChannel? channel;
  final PushRouteInfo? route;

  /// Set when the automatic selection switched channel, so the UI can tell the user.
  final PushChannel? previousChannel;
  final String? error;
  final AndroidPushCapabilities? capabilities;

  /// Keep-connection needs session credentials that native code could not obtain.
  final bool needsCredentials;

  bool get channelChanged => previousChannel != null && previousChannel != channel;
}
