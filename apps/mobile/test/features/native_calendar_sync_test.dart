import 'dart:io';

import 'package:botseat_mobile/features/routines/routines_screens.dart';
import 'package:botseat_mobile/live/ics_codec.dart';
import 'package:botseat_mobile/live/native_calendar_bridge.dart';
import 'package:botseat_mobile/live/native_calendar_sync_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeNativeCalendarPlatform implements NativeCalendarPlatform {
  NativeCalendarPermissionStatus status = NativeCalendarPermissionStatus.notDetermined;
  bool grantOnRequest = true;
  bool observing = false;
  int nextCalId = 1;
  int nextEventId = 100;

  final Map<String, NativeCalendarInfo> calendars = <String, NativeCalendarInfo>{};
  final Map<String, Map<String, NativeCalendarEvent>> eventsByCalendar =
      <String, Map<String, NativeCalendarEvent>>{};
  final Map<String, String> secrets = <String, String>{};

  VoidCallback? onCalendarChanged;
  Future<void> Function()? onBackgroundSync;

  @override
  void setChangeHandlers({
    VoidCallback? onCalendarChanged,
    Future<void> Function()? onBackgroundSync,
  }) {
    this.onCalendarChanged = onCalendarChanged;
    this.onBackgroundSync = onBackgroundSync;
  }

  @override
  Future<NativeCalendarPermissionStatus> getPermissionStatus() async => status;

  @override
  Future<bool> requestPermission() async {
    status = grantOnRequest
        ? NativeCalendarPermissionStatus.granted
        : NativeCalendarPermissionStatus.denied;
    return grantOnRequest;
  }

  @override
  Future<NativeCalendarInfo> ensureCalendar({
    String? calendarId,
    required String title,
    required String accountName,
    required int colorArgb,
  }) async {
    if (calendarId != null && calendars.containsKey(calendarId)) {
      return calendars[calendarId]!;
    }
    final id = 'cal-${nextCalId++}';
    final info = NativeCalendarInfo(calendarId: id, title: title, sourceTitle: 'TestOS');
    calendars[id] = info;
    eventsByCalendar[id] = <String, NativeCalendarEvent>{};
    return info;
  }

  @override
  Future<bool> deleteCalendar({
    required String calendarId,
    required String accountName,
  }) async {
    calendars.remove(calendarId);
    eventsByCalendar.remove(calendarId);
    return true;
  }

  @override
  Future<List<NativeCalendarEvent>> listEvents({
    required String calendarId,
    required int fromMs,
    required int toMs,
  }) async {
    final map = eventsByCalendar[calendarId] ?? const <String, NativeCalendarEvent>{};
    return map.values.toList(growable: false);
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
    final map = eventsByCalendar.putIfAbsent(calendarId, () => <String, NativeCalendarEvent>{});
    final id = (nativeId != null && map.containsKey(nativeId)) ? nativeId : 'ev-${nextEventId++}';
    map[id] = NativeCalendarEvent(
      nativeId: id,
      syncUid: syncUid,
      title: title,
      notes: notes,
      location: location,
      url: url,
      startMs: startMs,
      endMs: endMs,
      allDay: allDay,
      allDayStartDate: allDayStartDate,
      allDayEndDateExclusive: allDayEndDateExclusive,
      dirty: false,
    );
    return id;
  }

  @override
  Future<bool> deleteEvent({
    required String calendarId,
    required String accountName,
    required String nativeId,
  }) async {
    eventsByCalendar[calendarId]?.remove(nativeId);
    return true;
  }

  @override
  Future<bool> saveSecret({required String key, required String value}) async {
    secrets[key] = value;
    return true;
  }

  @override
  Future<String?> readSecret({required String key}) async => secrets[key];

  @override
  Future<bool> deleteSecret({required String key}) async {
    secrets.remove(key);
    return true;
  }

  @override
  Future<void> startObserving({required String calendarId}) async {
    observing = true;
  }

  @override
  Future<void> stopObserving() async {
    observing = false;
  }

  @override
  Future<bool> openSystemCalendar() async => true;

  @override
  Future<bool> openAppSettings() async => true;
}

class _ServerEvent {
  _ServerEvent({
    required this.uid,
    required this.href,
    required this.etag,
    required this.ics,
    this.readOnly = false,
  });

  final String uid;
  final String href;
  String etag;
  String ics;
  bool readOnly;
}

class _FakeCalDavTransport implements CalDavHttpTransport {
  final Map<String, _ServerEvent> resources = <String, _ServerEvent>{};
  final List<({String method, Uri uri, String? ifMatch})> requests = <({String method, Uri uri, String? ifMatch})>[];
  int etagSeq = 1;
  int? forcedReportStatus;
  int? forcedPutStatus;
  bool excludeOuterBandInReport = false;
  DateTime clockNow = DateTime.utc(2027, 1, 2, 12, 0);

  String nextEtag() => '"etag-${etagSeq++}"';

  void putServerEvent({
    required String accountId,
    required String uid,
    required String summary,
    required int startMs,
    required int endMs,
    bool allDay = false,
    String? allDayStartDate,
    String? allDayEndDateExclusive,
    bool readOnly = false,
  }) {
    final href = '/caldav/calendars/$accountId/events/$uid.ics';
    final ics = IcsCodec.renderVEvent(
      uid: uid,
      summary: summary,
      startMs: startMs,
      endMs: endMs,
      allDay: allDay,
      allDayStartDate: allDayStartDate,
      allDayEndDateExclusive: allDayEndDateExclusive,
      dtStampUtc: DateTime.utc(2027, 1, 2, 12, 0),
    );
    resources[uid] = _ServerEvent(
      uid: uid,
      href: href,
      etag: nextEtag(),
      ics: ics,
      readOnly: readOnly,
    );
  }

  @override
  Future<CalDavHttpResponse> send({
    required String method,
    required Uri uri,
    required String username,
    required String password,
    Map<String, String>? headers,
    String? body,
  }) async {
    requests.add((method: method, uri: uri, ifMatch: headers?['If-Match']));

    if (method == 'REPORT') {
      if (forcedReportStatus != null) {
        return CalDavHttpResponse(statusCode: forcedReportStatus!, body: '');
      }
      final minMs = clockNow.subtract(const Duration(days: 30)).millisecondsSinceEpoch;
      final maxMs = clockNow.add(const Duration(days: 180)).millisecondsSinceEpoch;
      final buf = StringBuffer()
        ..write('<?xml version="1.0" encoding="utf-8"?>')
        ..write('<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">');
      for (final res in resources.values) {
        if (excludeOuterBandInReport) {
          final parsed = IcsCodec.parseVEvent(res.ics);
          if (parsed != null && (parsed.startMs < minMs || parsed.startMs > maxMs)) {
            continue;
          }
        }
        final escapedIcs = res.ics
            .replaceAll('&', '&amp;')
            .replaceAll('<', '&lt;')
            .replaceAll('>', '&gt;');
        final escapedEtag = res.etag.replaceAll('"', '&quot;');
        buf.write(
          '<D:response>'
          '<D:href>${res.href}</D:href>'
          '<D:propstat><D:prop>'
          '<D:getetag>$escapedEtag</D:getetag>'
          '<C:calendar-data>$escapedIcs</C:calendar-data>'
          '</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>'
          '</D:response>',
        );
      }
      buf.write('</D:multistatus>');
      return CalDavHttpResponse(statusCode: 207, body: buf.toString());
    }

    if (method == 'PUT') {
      if (forcedPutStatus != null) {
        return CalDavHttpResponse(statusCode: forcedPutStatus!, body: '');
      }
      final parsed = IcsCodec.parseVEvent(body ?? '');
      if (parsed == null) return const CalDavHttpResponse(statusCode: 400, body: '');
      final existing = resources[parsed.uid];
      if (existing != null) {
        if (existing.readOnly) {
          return const CalDavHttpResponse(statusCode: 403, body: '');
        }
        final ifMatch = headers?['If-Match'];
        if (ifMatch != null && ifMatch != existing.etag) {
          return const CalDavHttpResponse(statusCode: 412, body: '');
        }
        existing.ics = body!;
        existing.etag = nextEtag();
        return CalDavHttpResponse(statusCode: 204, body: '', etag: existing.etag);
      }
      final etag = nextEtag();
      resources[parsed.uid] = _ServerEvent(
        uid: parsed.uid,
        href: uri.path,
        etag: etag,
        ics: body!,
      );
      return CalDavHttpResponse(statusCode: 201, body: '', etag: etag);
    }

    if (method == 'DELETE') {
      final target = resources.values.where((r) => r.href == uri.path).firstOrNull;
      if (target == null) return const CalDavHttpResponse(statusCode: 404, body: '');
      if (target.readOnly) return const CalDavHttpResponse(statusCode: 403, body: '');
      final ifMatch = headers?['If-Match'];
      if (ifMatch != null && ifMatch != target.etag) {
        return const CalDavHttpResponse(statusCode: 412, body: '');
      }
      resources.remove(target.uid);
      return const CalDavHttpResponse(statusCode: 204, body: '');
    }

    return const CalDavHttpResponse(statusCode: 405, body: '');
  }

  @override
  void close() {}
}

void main() {
  group('IcsCodec', () {
    test('parses multistatus REPORT and round-trips timed and all-day events', () {
      final startMs = DateTime.utc(2027, 1, 10, 9, 30).millisecondsSinceEpoch;
      final endMs = DateTime.utc(2027, 1, 10, 10, 30).millisecondsSinceEpoch;
      final timedIcs = IcsCodec.renderVEvent(
        uid: 'todo-1@botseat',
        summary: 'Design review, Q1; wrap-up',
        description: 'Line 1\nLine 2\\path',
        location: 'Room A',
        startMs: startMs,
        endMs: endMs,
        allDay: false,
        dtStampUtc: DateTime.utc(2027, 1, 2, 12, 0),
      );

      final parsedTimed = IcsCodec.parseVEvent(timedIcs);
      expect(parsedTimed, isNotNull);
      expect(parsedTimed!.uid, 'todo-1@botseat');
      expect(parsedTimed.summary, 'Design review, Q1; wrap-up');
      expect(parsedTimed.description, 'Line 1\nLine 2\\path');
      expect(parsedTimed.location, 'Room A');
      expect(parsedTimed.allDay, isFalse);
      expect(parsedTimed.startMs, startMs);
      expect(parsedTimed.endMs, endMs);

      final allDayIcs = IcsCodec.renderVEvent(
        uid: 'goal-1@botseat',
        summary: 'Launch Day',
        startMs: DateTime.utc(2027, 1, 15).millisecondsSinceEpoch,
        endMs: DateTime.utc(2027, 1, 17).millisecondsSinceEpoch,
        allDay: true,
        allDayStartDate: '2027-01-15',
        allDayEndDateExclusive: '2027-01-17',
        dtStampUtc: DateTime.utc(2027, 1, 2, 12, 0),
      );
      final parsedAllDay = IcsCodec.parseVEvent(allDayIcs);
      expect(parsedAllDay, isNotNull);
      expect(parsedAllDay!.allDay, isTrue);
      expect(parsedAllDay.allDayStartDate, '2027-01-15');
      expect(parsedAllDay.allDayEndDateExclusive, '2027-01-17');

      final xml = '''<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response>
    <D:href>/caldav/calendars/acc-1/events/todo-1.ics</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>&quot;abc123&quot;</D:getetag>
        <C:calendar-data>${timedIcs.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')}</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>''';

      final report = IcsCodec.parseMultistatusReport(xml);
      expect(report, hasLength(1));
      expect(report.first.href, '/caldav/calendars/acc-1/events/todo-1.ics');
      expect(report.first.etag, '"abc123"');
      expect(report.first.event.summary, 'Design review, Q1; wrap-up');
    });

    test('handles quoted colons in parameters and nested VALARM blocks', () {
      const ics = 'BEGIN:VCALENDAR\r\n'
          'VERSION:2.0\r\n'
          'BEGIN:VEVENT\r\n'
          'UID:quoted-1\r\n'
          'DTSTART:20270110T090000Z\r\n'
          'DTEND:20270110T100000Z\r\n'
          'SUMMARY:Sync test\r\n'
          'DESCRIPTION;ALTREP="https://example.com/a:b":Real description\r\n'
          'BEGIN:VALARM\r\n'
          'ACTION:DISPLAY\r\n'
          'DESCRIPTION:Alarm text should be ignored\r\n'
          'END:VALARM\r\n'
          'END:VEVENT\r\n'
          'END:VCALENDAR\r\n';
      final parsed = IcsCodec.parseVEvent(ics);
      expect(parsed, isNotNull);
      expect(parsed!.description, 'Real description');
    });
  });

  group('NativeCalendarSyncService', () {
    late Directory tempDir;
    late AppController controller;
    late _FakeNativeCalendarPlatform platform;
    late _FakeCalDavTransport transport;
    late List<String> deletedAccounts;
    late List<List<String>> patchedKinds;
    late int didPushCount;
    late bool failAccountCreate;

    NativeCalendarSyncService createService() {
      return NativeCalendarSyncService(
        controller: controller,
        platform: platform,
        transport: transport,
        storageDirProvider: () async => tempDir.path,
        clock: () => DateTime.utc(2027, 1, 2, 12, 0),
        createSyncAccount: ({required String label, required bool writable, required List<String> kinds}) async {
          if (failAccountCreate) throw StateError('403 forbidden');
          expect(writable, isTrue);
          return <String, dynamic>{
            'account': <String, dynamic>{
              'id': 'acc-1',
              'username': 'bs_testuser',
              'label': label,
              'writable': true,
            },
            'username': 'bs_testuser',
            'password': 'secret-password-123',
            'caldavUrl': '/caldav/',
          };
        },
        patchSyncAccount: (String accountId, {List<String>? kinds}) async {
          if (kinds != null) patchedKinds.add(kinds);
        },
        deleteSyncAccount: (String accountId) async {
          deletedAccounts.add(accountId);
        },
        listSyncAccounts: () async => <Map<String, dynamic>>[
          <String, dynamic>{'id': 'acc-1'},
        ],
        onDidPushChanges: () async {
          didPushCount += 1;
        },
      );
    }

    setUp(() async {
      tempDir = await Directory.systemTemp.createTemp('botseat_cal_sync_test_');
      controller = AppController(
        seed: AppSeed.empty(),
        signedIn: true,
        connectionMode: ConnectionMode.liveBackend,
      );
      controller.signIn(
        user: const AppUser(id: 'u1', displayName: 'Alice', username: 'alice'),
        serverUrl: 'https://botseat.example.com',
        mode: ConnectionMode.liveBackend,
      );
      platform = _FakeNativeCalendarPlatform();
      transport = _FakeCalDavTransport();
      deletedAccounts = <String>[];
      patchedKinds = <List<String>>[];
      didPushCount = 0;
      failAccountCreate = false;
    });

    tearDown(() async {
      if (await tempDir.exists()) {
        await tempDir.delete(recursive: true);
      }
      controller.dispose();
    });

    test('one-step enable creates calendar, pulls events, and supports full two-way write-back', () async {
      final startMs = DateTime.utc(2027, 1, 5, 10, 0).millisecondsSinceEpoch;
      final endMs = DateTime.utc(2027, 1, 5, 11, 0).millisecondsSinceEpoch;
      transport.putServerEvent(
        accountId: 'acc-1',
        uid: 'todo-remote-1',
        summary: 'Prepare Q1 roadmap',
        startMs: startMs,
        endMs: endMs,
      );
      transport.putServerEvent(
        accountId: 'acc-1',
        uid: 'routine-ro-1',
        summary: 'Daily bot digest',
        startMs: startMs + 3600000,
        endMs: endMs + 3600000,
        readOnly: true,
      );

      final service = createService();
      addTearDown(service.dispose);

      // 1. One-step enable
      final ok = await service.enableOneStep();
      expect(ok, isTrue);
      expect(service.enabled, isTrue);
      expect(service.syncedEventCount, 2);
      expect(platform.calendars.length, 1);
      expect(platform.observing, isTrue);
      expect(platform.secrets.values, contains('secret-password-123'));

      // Verify password is NEVER persisted in plaintext JSON on disk
      final stateFiles = Directory('${tempDir.path}/native_calendar_sync').listSync().whereType<File>().toList();
      expect(stateFiles, hasLength(1));
      expect(await stateFiles.first.readAsString(), isNot(contains('secret-password-123')));

      final calId = platform.calendars.keys.first;
      final nativeEvents = platform.eventsByCalendar[calId]!;
      expect(nativeEvents.length, 2);

      // 2. Edit an event in system calendar -> pushes PUT back to server
      final roadmapLocal = nativeEvents.values.firstWhere((e) => e.title == 'Prepare Q1 roadmap');
      nativeEvents[roadmapLocal.nativeId] = NativeCalendarEvent(
        nativeId: roadmapLocal.nativeId,
        syncUid: roadmapLocal.syncUid,
        title: 'Prepare Q1 roadmap (Updated)',
        startMs: startMs + 7200000,
        endMs: endMs + 7200000,
        allDay: false,
      );

      // 3. Create a brand-new event in system calendar -> pushes PUT to create BotSeat todo
      nativeEvents['local-new-1'] = NativeCalendarEvent(
        nativeId: 'local-new-1',
        title: 'Dentist appointment',
        startMs: DateTime.utc(2027, 1, 6, 15, 0).millisecondsSinceEpoch,
        endMs: DateTime.utc(2027, 1, 6, 16, 0).millisecondsSinceEpoch,
        allDay: false,
      );

      // 4. Try deleting a read-only routine locally -> 403 -> restored cleanly on pull
      final roLocal = nativeEvents.values.firstWhere((e) => e.title == 'Daily bot digest');
      nativeEvents.remove(roLocal.nativeId);

      final synced = await service.syncNow();
      expect(synced, isTrue);
      expect(didPushCount, 1);

      // Server received the edit and the brand-new todo, while preserving the read-only routine
      expect(transport.resources.length, 3);
      final updatedServer = IcsCodec.parseVEvent(transport.resources['todo-remote-1']!.ics)!;
      expect(updatedServer.summary, 'Prepare Q1 roadmap (Updated)');
      expect(updatedServer.startMs, startMs + 7200000);
      expect(
        transport.resources.values.any((r) => IcsCodec.parseVEvent(r.ics)?.summary == 'Dentist appointment'),
        isTrue,
      );
      // Read-only routine was restored back to the OS calendar
      expect(nativeEvents.values.any((e) => e.title == 'Daily bot digest'), isTrue);

      // 5. Delete a writable event locally -> pushes DELETE back to server
      final editableNow = nativeEvents.values.firstWhere((e) => e.title == 'Prepare Q1 roadmap (Updated)');
      nativeEvents.remove(editableNow.nativeId);
      await service.syncNow();
      expect(transport.resources.containsKey('todo-remote-1'), isFalse);

      // 6. Toggle includeRoutines -> patches sync account kinds
      await service.setIncludeRoutines(true);
      expect(service.includeRoutines, isTrue);
      expect(patchedKinds, hasLength(1));
      expect(patchedKinds.first, contains('routine_run'));

      // 7. One-tap disable & cleanup
      final disabled = await service.disableAndCleanup();
      expect(disabled, isTrue);
      expect(service.enabled, isFalse);
      expect(platform.calendars, isEmpty);
      expect(platform.secrets, isEmpty);
      expect(platform.observing, isFalse);
      expect(deletedAccounts, contains('acc-1'));
    });

    test('rolls back atomically when enterprise policy returns 403 on initial REPORT', () async {
      transport.forcedReportStatus = 403;
      final service = createService();
      addTearDown(service.dispose);

      final ok = await service.enableOneStep();
      expect(ok, isFalse);
      expect(service.enabled, isFalse);
      expect(service.errorCode, NativeCalendarSyncErrorCode.enterpriseDisabled);
      expect(platform.calendars, isEmpty);
      expect(platform.secrets, isEmpty);
      expect(platform.observing, isFalse);
      expect(deletedAccounts, contains('acc-1'));
    });

    test('preserves local edits on transient 429/500 and resolves 412 conflicts cleanly', () async {
      final startMs = DateTime.utc(2027, 1, 5, 10, 0).millisecondsSinceEpoch;
      final endMs = DateTime.utc(2027, 1, 5, 11, 0).millisecondsSinceEpoch;
      transport.putServerEvent(
        accountId: 'acc-1',
        uid: 'todo-1',
        summary: 'Original title',
        startMs: startMs,
        endMs: endMs,
      );

      final service = createService();
      addTearDown(service.dispose);
      expect(await service.enableOneStep(), isTrue);

      final calId = platform.calendars.keys.first;
      final nativeEvents = platform.eventsByCalendar[calId]!;
      final local = nativeEvents.values.first;
      nativeEvents[local.nativeId] = NativeCalendarEvent(
        nativeId: local.nativeId,
        syncUid: local.syncUid,
        title: 'User local edit',
        startMs: startMs,
        endMs: endMs,
        allDay: false,
      );

      // Transient 500 -> aborts pass and keeps local edit intact!
      transport.forcedPutStatus = 500;
      expect(await service.syncNow(), isFalse);
      expect(nativeEvents[local.nativeId]!.title, 'User local edit');

      // 412 conflict -> server wins cleanly and updates device copy
      transport.forcedPutStatus = 412;
      expect(await service.syncNow(), isTrue);
      expect(nativeEvents[local.nativeId]!.title, 'Original title');
    });

    test('does not delete newly created local events in outer 5-day band', () async {
      transport.excludeOuterBandInReport = true;
      final service = createService();
      addTearDown(service.dispose);
      expect(await service.enableOneStep(), isTrue);

      final calId = platform.calendars.keys.first;
      final nativeEvents = platform.eventsByCalendar[calId]!;
      final outerStart = DateTime.utc(2027, 1, 2, 12, 0).add(const Duration(days: 182)).millisecondsSinceEpoch;
      nativeEvents['outer-1'] = NativeCalendarEvent(
        nativeId: 'outer-1',
        title: 'Far future reminder',
        startMs: outerStart,
        endMs: outerStart + 3600000,
        allDay: false,
      );

      expect(await service.syncNow(), isTrue);
      expect(nativeEvents.containsKey('outer-1'), isTrue);
    });

    test('handleSpaceSignOut wipes state, secret, and OS calendar when wipeLocal is true', () async {
      final service = createService();
      addTearDown(service.dispose);
      expect(await service.enableOneStep(), isTrue);

      final spaceKey = controller.activeSpace?.id.isNotEmpty == true
          ? controller.activeSpace!.id
          : 'url_${controller.serverUrl.trim().hashCode.abs()}';
      await service.handleSpaceSignOut(spaceKey, wipeLocal: true);

      expect(service.enabled, isFalse);
      expect(platform.observing, isFalse);
      expect(platform.calendars, isEmpty);
      expect(platform.secrets, isEmpty);
    });

    test('rolls back newly created calendar when backend rejects setup', () async {
      failAccountCreate = true;
      final service = createService();
      addTearDown(service.dispose);

      final ok = await service.enableOneStep();
      expect(ok, isFalse);
      expect(service.enabled, isFalse);
      expect(service.errorCode, NativeCalendarSyncErrorCode.enterpriseDisabled);
      expect(platform.calendars, isEmpty);
    });

    test('handles denied calendar permission cleanly without calling backend', () async {
      platform.grantOnRequest = false;
      final service = createService();
      addTearDown(service.dispose);

      final ok = await service.enableOneStep();
      expect(ok, isFalse);
      expect(service.errorCode, NativeCalendarSyncErrorCode.permissionDenied);
      expect(platform.calendars, isEmpty);
    });
  });

  group('CalendarSettingsScreen widget', () {
    testWidgets('hides iCal/CalDAV jargon by default and supports one-tap enable', (tester) async {
      final controller = AppController();
      addTearDown(controller.dispose);

      await tester.pumpWidget(
        AppScope(
          controller: controller,
          child: Directionality(
            textDirection: TextDirection.ltr,
            child: AppDesignHost(
              controller: controller,
              child: const CalendarSettingsScreen(),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Main view shows one-step button and zero protocol jargon
      expect(find.byKey(const ValueKey<String>('calendar-enable-one-step')), findsOneWidget);
      expect(find.textContaining('CalDAV'), findsNothing);
      expect(find.textContaining('iCal'), findsNothing);

      // One-tap enable transitions to active two-way synced controls
      await tester.tap(find.byKey(const ValueKey<String>('calendar-enable-one-step')));
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey<String>('calendar-active-status')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('calendar-sync-now')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('calendar-open-system')), findsOneWidget);
      expect(find.byKey(const ValueKey<String>('calendar-disable-sync')), findsOneWidget);

      // Collapsed "Other devices" section expands when tapped
      await tester.tap(find.byKey(const ValueKey<String>('calendar-other-devices-toggle')));
      await tester.pumpAndSettle();
      expect(find.textContaining('只读订阅'), findsOneWidget);
    });
  });
}
