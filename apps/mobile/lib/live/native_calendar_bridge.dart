import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Authorization state for accessing the device's system calendar.
enum NativeCalendarPermissionStatus {
  granted,
  denied,
  notDetermined,
  restricted,
}

/// Metadata describing a BotSeat-managed calendar inside the OS calendar store.
@immutable
class NativeCalendarInfo {
  const NativeCalendarInfo({
    required this.calendarId,
    required this.title,
    this.sourceTitle = '',
  });

  final String calendarId;
  final String title;
  final String sourceTitle;
}

/// Normalized representation of an event read from iOS EventKit or Android CalendarContract.
@immutable
class NativeCalendarEvent {
  const NativeCalendarEvent({
    required this.nativeId,
    this.syncUid,
    required this.title,
    this.notes,
    this.location,
    this.url,
    required this.startMs,
    required this.endMs,
    required this.allDay,
    this.allDayStartDate,
    this.allDayEndDateExclusive,
    this.lastModifiedMs,
    this.dirty = false,
  });

  final String nativeId;
  final String? syncUid;
  final String title;
  final String? notes;
  final String? location;
  final String? url;
  final int startMs;
  final int endMs;
  final bool allDay;
  final String? allDayStartDate;
  final String? allDayEndDateExclusive;
  final int? lastModifiedMs;
  final bool dirty;

  factory NativeCalendarEvent.fromMap(Map<Object?, Object?> raw) {
    final map = <String, dynamic>{};
    raw.forEach((k, v) {
      if (k != null) map[k.toString()] = v;
    });
    return NativeCalendarEvent(
      nativeId: (map['nativeId'] ?? '').toString(),
      syncUid: (map['syncUid'] as String?)?.trim().isEmpty == true ? null : map['syncUid'] as String?,
      title: (map['title'] ?? '').toString(),
      notes: map['notes'] as String?,
      location: map['location'] as String?,
      url: map['url'] as String?,
      startMs: (map['startMs'] as num?)?.toInt() ?? 0,
      endMs: (map['endMs'] as num?)?.toInt() ?? 0,
      allDay: map['allDay'] == true,
      allDayStartDate: map['allDayStartDate'] as String?,
      allDayEndDateExclusive: map['allDayEndDateExclusive'] as String?,
      lastModifiedMs: (map['lastModifiedMs'] as num?)?.toInt(),
      dirty: map['dirty'] == true,
    );
  }
}

/// Abstract platform contract for reading/writing the OS native calendar store.
abstract class NativeCalendarPlatform {
  Future<NativeCalendarPermissionStatus> getPermissionStatus();
  Future<bool> requestPermission();
  Future<NativeCalendarInfo> ensureCalendar({
    String? calendarId,
    required String title,
    required String accountName,
    required int colorArgb,
  });
  Future<bool> deleteCalendar({
    required String calendarId,
    required String accountName,
  });
  Future<List<NativeCalendarEvent>> listEvents({
    required String calendarId,
    required int fromMs,
    required int toMs,
  });
  Future<String> upsertEvent({
    required String calendarId,
    required String accountName,
    String? nativeId,
    String? syncUid,
    required String title,
    String? notes,
    String? location,
    String? url,
    required int startMs,
    required int endMs,
    required bool allDay,
    String? allDayStartDate,
    String? allDayEndDateExclusive,
  });
  Future<bool> deleteEvent({
    required String calendarId,
    required String accountName,
    required String nativeId,
  });
  Future<bool> saveSecret({required String key, required String value});
  Future<String?> readSecret({required String key});
  Future<bool> deleteSecret({required String key});
  Future<void> startObserving({required String calendarId});
  Future<void> stopObserving();
  Future<bool> openSystemCalendar();
  Future<bool> openAppSettings();
  void setChangeHandlers({
    VoidCallback? onCalendarChanged,
    Future<void> Function()? onBackgroundSync,
  });
}

/// Production [MethodChannel] implementation backed by iOS EventKit and Android CalendarContract.
class MethodChannelNativeCalendarPlatform implements NativeCalendarPlatform {
  MethodChannelNativeCalendarPlatform({MethodChannel? channel})
      : _channel = channel ?? const MethodChannel(channelName) {
    _channel.setMethodCallHandler(_handleIncomingCall);
  }

  static const String channelName = 'com.botseat.mobile/native_calendar';

  final MethodChannel _channel;
  VoidCallback? _onCalendarChanged;
  Future<void> Function()? _onBackgroundSync;

  Future<Object?> _handleIncomingCall(MethodCall call) async {
    switch (call.method) {
      case 'onCalendarChanged':
        _onCalendarChanged?.call();
        return true;
      case 'onBackgroundSync':
        final handler = _onBackgroundSync;
        if (handler != null) {
          await handler();
        }
        return true;
      default:
        return null;
    }
  }

  @override
  void setChangeHandlers({
    VoidCallback? onCalendarChanged,
    Future<void> Function()? onBackgroundSync,
  }) {
    _onCalendarChanged = onCalendarChanged;
    _onBackgroundSync = onBackgroundSync;
  }

  @override
  Future<NativeCalendarPermissionStatus> getPermissionStatus() async {
    try {
      final raw = await _channel.invokeMethod<String>('getPermissionStatus');
      return switch (raw) {
        'granted' => NativeCalendarPermissionStatus.granted,
        'denied' => NativeCalendarPermissionStatus.denied,
        'restricted' => NativeCalendarPermissionStatus.restricted,
        _ => NativeCalendarPermissionStatus.notDetermined,
      };
    } catch (_) {
      return NativeCalendarPermissionStatus.notDetermined;
    }
  }

  @override
  Future<bool> requestPermission() async {
    try {
      final granted = await _channel.invokeMethod<bool>('requestPermission');
      return granted == true;
    } catch (_) {
      return false;
    }
  }

  @override
  Future<NativeCalendarInfo> ensureCalendar({
    String? calendarId,
    required String title,
    required String accountName,
    required int colorArgb,
  }) async {
    final res = await _channel.invokeMapMethod<Object?, Object?>('ensureCalendar', <String, Object?>{
      if (calendarId != null && calendarId.isNotEmpty) 'calendarId': calendarId,
      'title': title,
      'accountName': accountName,
      'colorArgb': colorArgb,
    });
    if (res == null) {
      throw PlatformException(code: 'create_calendar_failed', message: 'Empty calendar response');
    }
    return NativeCalendarInfo(
      calendarId: (res['calendarId'] ?? '').toString(),
      title: (res['title'] ?? title).toString(),
      sourceTitle: (res['sourceTitle'] ?? '').toString(),
    );
  }

  @override
  Future<bool> deleteCalendar({
    required String calendarId,
    required String accountName,
  }) async {
    try {
      final ok = await _channel.invokeMethod<bool>('deleteCalendar', <String, Object?>{
        'calendarId': calendarId,
        'accountName': accountName,
      });
      return ok == true;
    } catch (_) {
      return false;
    }
  }

  @override
  Future<List<NativeCalendarEvent>> listEvents({
    required String calendarId,
    required int fromMs,
    required int toMs,
  }) async {
    final rawList = await _channel.invokeListMethod<Object?>('listEvents', <String, Object?>{
      'calendarId': calendarId,
      'fromMs': fromMs,
      'toMs': toMs,
    });
    if (rawList == null) return const <NativeCalendarEvent>[];
    return rawList
        .whereType<Map<Object?, Object?>>()
        .map(NativeCalendarEvent.fromMap)
        .where((e) => e.nativeId.isNotEmpty)
        .toList(growable: false);
  }

  @override
  Future<String> upsertEvent({
    required String calendarId,
    required String accountName,
    String? nativeId,
    String? syncUid,
    required String title,
    String? notes,
    String? location,
    String? url,
    required int startMs,
    required int endMs,
    required bool allDay,
    String? allDayStartDate,
    String? allDayEndDateExclusive,
  }) async {
    final res = await _channel.invokeMapMethod<Object?, Object?>('upsertEvent', <String, Object?>{
      'calendarId': calendarId,
      'accountName': accountName,
      if (nativeId != null && nativeId.isNotEmpty) 'nativeId': nativeId,
      if (syncUid != null && syncUid.isNotEmpty) 'syncUid': syncUid,
      'title': title,
      if (notes != null) 'notes': notes,
      if (location != null) 'location': location,
      if (url != null) 'url': url,
      'startMs': startMs,
      'endMs': endMs,
      'allDay': allDay,
      if (allDayStartDate != null) 'allDayStartDate': allDayStartDate,
      if (allDayEndDateExclusive != null) 'allDayEndDateExclusive': allDayEndDateExclusive,
    });
    final id = (res?['nativeId'] ?? '').toString();
    if (id.isEmpty) {
      throw PlatformException(code: 'save_event_failed', message: 'Native calendar did not return an event ID');
    }
    return id;
  }

  @override
  Future<bool> deleteEvent({
    required String calendarId,
    required String accountName,
    required String nativeId,
  }) async {
    try {
      final ok = await _channel.invokeMethod<bool>('deleteEvent', <String, Object?>{
        'calendarId': calendarId,
        'accountName': accountName,
        'nativeId': nativeId,
      });
      return ok == true;
    } catch (_) {
      return false;
    }
  }

  @override
  Future<bool> saveSecret({required String key, required String value}) async {
    try {
      return await _channel.invokeMethod<bool>('saveSecret', <String, Object?>{
            'key': key,
            'value': value,
          }) ==
          true;
    } catch (_) {
      return false;
    }
  }

  @override
  Future<String?> readSecret({required String key}) async {
    try {
      return await _channel.invokeMethod<String>('readSecret', <String, Object?>{'key': key});
    } catch (_) {
      return null;
    }
  }

  @override
  Future<bool> deleteSecret({required String key}) async {
    try {
      return await _channel.invokeMethod<bool>('deleteSecret', <String, Object?>{'key': key}) == true;
    } catch (_) {
      return false;
    }
  }

  @override
  Future<void> startObserving({required String calendarId}) async {
    try {
      await _channel.invokeMethod<bool>('startObserving', <String, Object?>{
        'calendarId': calendarId,
      });
    } catch (_) {}
  }

  @override
  Future<void> stopObserving() async {
    try {
      await _channel.invokeMethod<bool>('stopObserving');
    } catch (_) {}
  }

  @override
  Future<bool> openSystemCalendar() async {
    try {
      return await _channel.invokeMethod<bool>('openSystemCalendar') == true;
    } catch (_) {
      return false;
    }
  }

  @override
  Future<bool> openAppSettings() async {
    try {
      return await _channel.invokeMethod<bool>('openAppSettings') == true;
    } catch (_) {
      return false;
    }
  }
}
