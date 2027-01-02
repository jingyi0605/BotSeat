import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:xml/xml.dart';

/// Parsed RFC 5545 `VEVENT` payload exchanged with BotSeat's CalDAV server.
@immutable
class ParsedVEvent {
  const ParsedVEvent({
    required this.uid,
    required this.summary,
    this.description,
    this.location,
    this.url,
    required this.startMs,
    required this.endMs,
    required this.allDay,
    this.allDayStartDate,
    this.allDayEndDateExclusive,
    this.botseatItemId,
  });

  final String uid;
  final String summary;
  final String? description;
  final String? location;
  final String? url;
  final int startMs;
  final int endMs;
  final bool allDay;
  final String? allDayStartDate;
  final String? allDayEndDateExclusive;
  final String? botseatItemId;
}

/// One resource entry returned by CalDAV `REPORT calendar-query`.
@immutable
class CalDavReportItem {
  const CalDavReportItem({
    required this.href,
    required this.etag,
    required this.event,
  });

  final String href;
  final String etag;
  final ParsedVEvent event;
}

/// Lightweight, RFC 5545 / RFC 4791 compliant iCalendar & CalDAV XML codec.
class IcsCodec {
  IcsCodec._();

  static const String calendarQueryBody =
      '<?xml version="1.0" encoding="utf-8"?>'
      '<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">'
      '<D:prop><D:getetag/><C:calendar-data/></D:prop>'
      '</C:calendar-query>';

  /// Parses a CalDAV `207 Multi-Status` XML response from `REPORT calendar-query`.
  static List<CalDavReportItem> parseMultistatusReport(String xmlBody) {
    if (xmlBody.trim().isEmpty) return const <CalDavReportItem>[];
    final doc = XmlDocument.parse(xmlBody);
    final results = <CalDavReportItem>[];

    for (final responseEl in doc.descendants.whereType<XmlElement>()) {
      if (responseEl.name.local.toLowerCase() != 'response') continue;

      String? href;
      String? etag;
      String? calData;

      for (final child in responseEl.childElements) {
        final local = child.name.local.toLowerCase();
        if (local == 'href') {
          href = child.innerText.trim();
        } else if (local == 'propstat') {
          final statusEl = child.childElements
              .where((e) => e.name.local.toLowerCase() == 'status')
              .firstOrNull;
          if (statusEl != null && !statusEl.innerText.contains(' 200 ')) {
            continue;
          }
          for (final propEl in child.descendants.whereType<XmlElement>()) {
            final pName = propEl.name.local.toLowerCase();
            if (pName == 'getetag') {
              etag = propEl.innerText.trim();
            } else if (pName == 'calendar-data') {
              calData = propEl.innerText;
            }
          }
        }
      }

      if (href == null || href.isEmpty || calData == null || calData.trim().isEmpty) {
        continue;
      }
      final parsed = parseVEvent(calData);
      if (parsed == null) continue;
      results.add(CalDavReportItem(
        href: href,
        etag: etag ?? '',
        event: parsed,
      ));
    }
    return results;
  }

  /// Unfolds RFC 5545 folded lines (`CRLF` / `LF` followed by single space or tab).
  static List<String> unfoldLines(String raw) {
    final normalized = raw.replaceAll('\r\n', '\n');
    final lines = <String>[];
    for (final line in normalized.split('\n')) {
      if (line.startsWith(' ') || line.startsWith('\t')) {
        if (lines.isNotEmpty) {
          lines[lines.length - 1] = lines.last + line.substring(1);
          continue;
        }
      }
      if (line.isNotEmpty) {
        lines.add(line);
      }
    }
    return lines;
  }

  /// Escapes text according to RFC 5545 §3.3.11.
  static String escapeText(String raw) {
    final buf = StringBuffer();
    for (var i = 0; i < raw.length; i++) {
      final ch = raw[i];
      switch (ch) {
        case r'\':
          buf.write(r'\\');
        case ';':
          buf.write(r'\;');
        case ',':
          buf.write(r'\,');
        case '\n':
          buf.write(r'\n');
        case '\r':
          break;
        default:
          buf.write(ch);
      }
    }
    return buf.toString();
  }

  /// Unescapes RFC 5545 §3.3.11 text values.
  static String unescapeText(String raw) {
    final buf = StringBuffer();
    var i = 0;
    while (i < raw.length) {
      if (raw[i] == r'\' && i + 1 < raw.length) {
        final next = raw[i + 1];
        switch (next) {
          case 'n':
          case 'N':
            buf.write('\n');
          case r'\':
            buf.write(r'\');
          case ';':
            buf.write(';');
          case ',':
            buf.write(',');
          default:
            buf.write(r'\');
            buf.write(next);
        }
        i += 2;
      } else {
        buf.write(raw[i]);
        i += 1;
      }
    }
    return buf.toString();
  }

  /// Folds a single RFC 5545 content line at 75 UTF-8 octets.
  static String foldLine(String line) {
    final rawBytes = utf8.encode(line);
    if (rawBytes.length <= 75) return line;
    final out = StringBuffer();
    var lineBytes = 0;
    var first = true;
    for (final rune in line.runes) {
      final ch = String.fromCharCode(rune);
      final chBytes = utf8.encode(ch).length;
      final limit = first ? 75 : 74;
      if (lineBytes + chBytes > limit && lineBytes > 0) {
        out.write('\r\n ');
        lineBytes = 0;
        first = false;
      }
      out.write(ch);
      lineBytes += chBytes;
    }
    return out.toString();
  }

  /// Parses the first `VEVENT` inside an iCalendar document.
  static ParsedVEvent? parseVEvent(String ics) {
    final lines = unfoldLines(ics);
    var inEvent = false;
    var nestedDepth = 0;

    String? uid;
    String? summary;
    String? description;
    String? location;
    String? url;
    String? botseatItemId;
    _ParsedIcalDate? start;
    _ParsedIcalDate? end;

    for (final line in lines) {
      final upper = line.toUpperCase();
      if (upper == 'BEGIN:VEVENT') {
        inEvent = true;
        continue;
      }
      if (upper == 'END:VEVENT') {
        break;
      }
      if (!inEvent) continue;
      if (upper.startsWith('BEGIN:')) {
        nestedDepth += 1;
        continue;
      }
      if (upper.startsWith('END:')) {
        if (nestedDepth > 0) nestedDepth -= 1;
        continue;
      }
      if (nestedDepth > 0) continue;

      final colon = _findUnquotedColon(line);
      if (colon <= 0) continue;
      final header = line.substring(0, colon);
      final value = line.substring(colon + 1);
      final semi = header.indexOf(';');
      final propName = (semi >= 0 ? header.substring(0, semi) : header).toUpperCase();
      final params = semi >= 0 ? header.substring(semi + 1).toUpperCase() : '';

      switch (propName) {
        case 'UID':
          uid = value.trim();
        case 'SUMMARY':
          summary = unescapeText(value);
        case 'DESCRIPTION':
          description = unescapeText(value);
        case 'LOCATION':
          location = unescapeText(value);
        case 'URL':
          url = value.trim();
        case 'X-BOTSEAT-ITEM-ID':
          botseatItemId = value.trim();
        case 'DTSTART':
          start = _parseIcalDate(value.trim(), params);
        case 'DTEND':
          end = _parseIcalDate(value.trim(), params);
      }
    }

    if (uid == null || uid.isEmpty || start == null) return null;

    if (start.allDay) {
      final startYmd = start.ymd!;
      String endYmd;
      int endMs;
      if (end != null && end.allDay && end.ymd != null && end.ymd!.compareTo(startYmd) > 0) {
        endYmd = end.ymd!;
        endMs = end.epochMs;
      } else {
        final nextDay = DateTime.utc(start.year, start.month, start.day + 1);
        endYmd = _formatYmd(nextDay);
        endMs = nextDay.millisecondsSinceEpoch;
      }
      return ParsedVEvent(
        uid: uid,
        summary: summary ?? '',
        description: description,
        location: location,
        url: url,
        startMs: start.epochMs,
        endMs: endMs,
        allDay: true,
        allDayStartDate: startYmd,
        allDayEndDateExclusive: endYmd,
        botseatItemId: botseatItemId,
      );
    }

    final startMs = start.epochMs;
    final endMs = (end != null && end.epochMs > startMs)
        ? end.epochMs
        : startMs + const Duration(minutes: 30).inMilliseconds;

    return ParsedVEvent(
      uid: uid,
      summary: summary ?? '',
      description: description,
      location: location,
      url: url,
      startMs: startMs,
      endMs: endMs,
      allDay: false,
      botseatItemId: botseatItemId,
    );
  }

  /// Renders a canonical RFC 5545 `VCALENDAR` containing a single `VEVENT` for CalDAV `PUT`.
  static String renderVEvent({
    required String uid,
    required String summary,
    String? description,
    String? location,
    String? url,
    required int startMs,
    required int endMs,
    required bool allDay,
    String? allDayStartDate,
    String? allDayEndDateExclusive,
    DateTime? dtStampUtc,
  }) {
    final stamp = (dtStampUtc ?? DateTime.now().toUtc());
    final lines = <String>[
      'BEGIN:VCALENDAR',
      'VERSION:2.0',
      'PRODID:-//BotSeat//MobileCalendarSync//EN',
      'CALSCALE:GREGORIAN',
      'BEGIN:VEVENT',
      'UID:$uid',
      'DTSTAMP:${_formatUtcDateTime(stamp)}',
    ];

    if (allDay) {
      final startYmd = _normalizeYmd(allDayStartDate) ??
          _formatYmd(DateTime.fromMillisecondsSinceEpoch(startMs, isUtc: true));
      final parsedStart = _parseYmdParts(startYmd);
      final rawEndYmd = _normalizeYmd(allDayEndDateExclusive);
      final endYmd = (rawEndYmd != null && rawEndYmd.compareTo(startYmd) > 0)
          ? rawEndYmd
          : _formatYmd(DateTime.utc(parsedStart.$1, parsedStart.$2, parsedStart.$3 + 1));
      lines.add('DTSTART;VALUE=DATE:${startYmd.replaceAll('-', '')}');
      lines.add('DTEND;VALUE=DATE:${endYmd.replaceAll('-', '')}');
    } else {
      final s = DateTime.fromMillisecondsSinceEpoch(startMs, isUtc: true);
      final safeEndMs = endMs > startMs ? endMs : startMs + const Duration(minutes: 30).inMilliseconds;
      final e = DateTime.fromMillisecondsSinceEpoch(safeEndMs, isUtc: true);
      lines.add('DTSTART:${_formatUtcDateTime(s)}');
      lines.add('DTEND:${_formatUtcDateTime(e)}');
    }

    lines.add('SUMMARY:${escapeText(summary)}');
    if (description != null && description.trim().isNotEmpty) {
      lines.add('DESCRIPTION:${escapeText(description)}');
    }
    if (location != null && location.trim().isNotEmpty) {
      lines.add('LOCATION:${escapeText(location)}');
    }
    if (url != null && url.trim().isNotEmpty) {
      lines.add('URL:${url.trim()}');
    }
    lines.add('END:VEVENT');
    lines.add('END:VCALENDAR');

    return '${lines.map(foldLine).join('\r\n')}\r\n';
  }

  static int _findUnquotedColon(String line) {
    var inQuotes = false;
    for (var i = 0; i < line.length; i++) {
      final ch = line[i];
      if (ch == '"') {
        inQuotes = !inQuotes;
      } else if (ch == ':' && !inQuotes) {
        return i;
      }
    }
    return -1;
  }

  static _ParsedIcalDate? _parseIcalDate(String raw, String params) {
    final value = raw.trim();
    if (params.contains('VALUE=DATE') && !params.contains('VALUE=DATE-TIME') || value.length == 8) {
      if (value.length < 8) return null;
      final y = int.tryParse(value.substring(0, 4));
      final m = int.tryParse(value.substring(4, 6));
      final d = int.tryParse(value.substring(6, 8));
      if (y == null || m == null || d == null) return null;
      final dt = DateTime.utc(y, m, d);
      return _ParsedIcalDate(
        epochMs: dt.millisecondsSinceEpoch,
        allDay: true,
        year: y,
        month: m,
        day: d,
        ymd: _formatYmd(dt),
      );
    }

    final match = RegExp(r'^(\d{4})(\d{2})(\d{2})T(\d{2})(\d{2})(\d{2})(Z)?$').firstMatch(value);
    if (match == null) return null;
    final y = int.parse(match.group(1)!);
    final mo = int.parse(match.group(2)!);
    final d = int.parse(match.group(3)!);
    final h = int.parse(match.group(4)!);
    final mi = int.parse(match.group(5)!);
    final s = int.parse(match.group(6)!);
    final isUtc = match.group(7) == 'Z';
    final dt = isUtc ? DateTime.utc(y, mo, d, h, mi, s) : DateTime(y, mo, d, h, mi, s).toUtc();
    return _ParsedIcalDate(
      epochMs: dt.millisecondsSinceEpoch,
      allDay: false,
      year: y,
      month: mo,
      day: d,
    );
  }

  static String _formatUtcDateTime(DateTime dt) {
    final u = dt.toUtc();
    return '${u.year.toString().padLeft(4, '0')}'
        '${u.month.toString().padLeft(2, '0')}'
        '${u.day.toString().padLeft(2, '0')}'
        'T'
        '${u.hour.toString().padLeft(2, '0')}'
        '${u.minute.toString().padLeft(2, '0')}'
        '${u.second.toString().padLeft(2, '0')}Z';
  }

  static String _formatYmd(DateTime dt) =>
      '${dt.year.toString().padLeft(4, '0')}-'
      '${dt.month.toString().padLeft(2, '0')}-'
      '${dt.day.toString().padLeft(2, '0')}';

  static String? _normalizeYmd(String? raw) {
    if (raw == null) return null;
    final trimmed = raw.trim();
    if (RegExp(r'^\d{4}-\d{2}-\d{2}$').hasMatch(trimmed)) return trimmed;
    if (RegExp(r'^\d{8}$').hasMatch(trimmed)) {
      return '${trimmed.substring(0, 4)}-${trimmed.substring(4, 6)}-${trimmed.substring(6, 8)}';
    }
    return null;
  }

  static (int, int, int) _parseYmdParts(String ymd) {
    final parts = ymd.split('-');
    return (int.parse(parts[0]), int.parse(parts[1]), int.parse(parts[2]));
  }
}

class _ParsedIcalDate {
  const _ParsedIcalDate({
    required this.epochMs,
    required this.allDay,
    required this.year,
    required this.month,
    required this.day,
    this.ymd,
  });

  final int epochMs;
  final bool allDay;
  final int year;
  final int month;
  final int day;
  final String? ymd;
}
