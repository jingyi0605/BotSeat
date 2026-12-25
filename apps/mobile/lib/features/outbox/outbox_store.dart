import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';

/// Lifecycle of an offline outbox item (mirrors Rust Core `outbox_items`).
enum OutboxStatus {
  /// Waiting for network.
  pending,

  /// POST in flight.
  sending,

  /// POST timed out; reconciling `GET message-deliveries/{clientId}`.
  deliveryUnconfirmed,

  /// Server rejected / retries exhausted.
  failed,
}

/// UUIDv7 generator (RFC 9562): 48-bit unix ms timestamp, version 7,
/// variant 10, 74 random bits. Used as the idempotent `clientId`.
abstract final class UuidV7 {
  static final math.Random _rng = math.Random.secure();

  static String generate([DateTime? now]) {
    final ms = (now ?? DateTime.now()).millisecondsSinceEpoch;
    final bytes = List<int>.generate(16, (_) => _rng.nextInt(256));
    for (var i = 0; i < 6; i++) {
      bytes[i] = (ms >> (8 * (5 - i))) & 0xFF;
    }
    bytes[6] = (bytes[6] & 0x0F) | 0x70;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    final hex = bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();
    return '${hex.substring(0, 8)}-${hex.substring(8, 12)}-${hex.substring(12, 16)}-${hex.substring(16, 20)}-${hex.substring(20)}';
  }

  static final RegExp pattern = RegExp(r'^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$');

  static bool isValid(String id) => pattern.hasMatch(id);

  /// Short display form: `0193f2c1…a1c2`.
  static String short(String id) => id.length < 12 ? id : '${id.substring(0, 8)}…${id.substring(id.length - 4)}';
}

@immutable
class OutboxItem {
  const OutboxItem({
    required this.clientId,
    required this.channelId,
    required this.channelTitle,
    required this.text,
    required this.status,
    required this.createdAt,
    this.attempts = 0,
    this.error,
    this.attachments = const <String>[],
  });

  /// UUIDv7 idempotency key: the server delivers each clientId at most once.
  final String clientId;
  final String channelId;
  final String channelTitle;
  final String text;
  final OutboxStatus status;
  final DateTime createdAt;
  final int attempts;
  final String? error;
  final List<String> attachments;

  OutboxItem copyWith({String? text, OutboxStatus? status, int? attempts, String? error, bool clearError = false}) => OutboxItem(
        clientId: clientId,
        channelId: channelId,
        channelTitle: channelTitle,
        text: text ?? this.text,
        status: status ?? this.status,
        createdAt: createdAt,
        attempts: attempts ?? this.attempts,
        error: clearError ? null : (error ?? this.error),
        attachments: attachments,
      );
}

/// Delivery transport used when flushing. Preview mode simulates success;
/// Step 5 binds this to Rust Core `outbox_flush` (POST + reconcile).
typedef OutboxTransport = Future<bool> Function(OutboxItem item);

/// Reactive offline outbox. Items with the same clientId are never
/// duplicated; a delivered clientId is remembered so a re-flush after a
/// lost ACK is reconciled instead of re-posted.
class OutboxStore extends ChangeNotifier {
  OutboxStore({List<OutboxItem> items = const <OutboxItem>[], OutboxTransport? transport, this.sendDelay = const Duration(milliseconds: 600)})
      : _items = List<OutboxItem>.of(items),
        _transport = transport;

  /// Seeded store matching the settings badge (preview mode).
  factory OutboxStore.preview() {
    final now = DateTime(2026, 12, 25, 9, 30);
    return OutboxStore(items: <OutboxItem>[
      OutboxItem(
        clientId: UuidV7.generate(now.subtract(const Duration(minutes: 6))),
        channelId: 'conv-researcher',
        channelTitle: '研究员',
        text: '顺便把 Orbit 的企业版报价也查一下。',
        status: OutboxStatus.pending,
        createdAt: now.subtract(const Duration(minutes: 6)),
      ),
      OutboxItem(
        clientId: UuidV7.generate(now.subtract(const Duration(minutes: 4))),
        channelId: 'conv-researcher',
        channelTitle: '研究员',
        text: '报告里加一页迁移计划。',
        status: OutboxStatus.deliveryUnconfirmed,
        createdAt: now.subtract(const Duration(minutes: 4)),
        attempts: 1,
      ),
      OutboxItem(
        clientId: UuidV7.generate(now.subtract(const Duration(minutes: 2))),
        channelId: 'conv-engineer',
        channelTitle: '工程师',
        text: '确认上线，今晚 22:00 之后发布。',
        status: OutboxStatus.failed,
        createdAt: now.subtract(const Duration(minutes: 2)),
        attempts: 3,
        error: 'HTTP 503',
      ),
    ]);
  }

  static final OutboxStore instance = OutboxStore.preview();

  final Duration sendDelay;
  OutboxTransport? _transport;
  List<OutboxItem> _items;
  final Set<String> _delivered = <String>{};
  final Map<String, Timer> _timers = <String, Timer>{};

  set transport(OutboxTransport? value) => _transport = value;

  List<OutboxItem> get items => List<OutboxItem>.unmodifiable(_items);
  int get count => _items.length;
  List<OutboxItem> forChannel(String channelId) => _items.where((i) => i.channelId == channelId).toList(growable: false);

  /// Delivered clientIds (server-side dedupe ledger in preview mode).
  Set<String> get deliveredClientIds => Set<String>.unmodifiable(_delivered);

  /// Items grouped by channel, preserving first-seen order.
  Map<String, List<OutboxItem>> get grouped {
    final out = <String, List<OutboxItem>>{};
    for (final i in _items) {
      out.putIfAbsent(i.channelId, () => <OutboxItem>[]).add(i);
    }
    return out;
  }

  OutboxItem enqueue({required String channelId, required String channelTitle, required String text, List<String> attachments = const <String>[]}) {
    final item = OutboxItem(
      clientId: UuidV7.generate(),
      channelId: channelId,
      channelTitle: channelTitle,
      text: text,
      status: OutboxStatus.pending,
      createdAt: DateTime.now(),
      attachments: attachments,
    );
    _items = <OutboxItem>[..._items, item];
    notifyListeners();
    return item;
  }

  void edit(String clientId, String text) {
    final trimmed = text.trim();
    if (trimmed.isEmpty) return;
    _replace(clientId, (i) => i.copyWith(text: trimmed, status: i.status == OutboxStatus.failed ? OutboxStatus.pending : i.status, clearError: true));
  }

  void delete(String clientId) {
    _timers.remove(clientId)?.cancel();
    _items = _items.where((i) => i.clientId != clientId).toList();
    notifyListeners();
  }

  /// Retries one item: sending → delivered (removed) or failed.
  void retry(String clientId) {
    final item = _items.where((i) => i.clientId == clientId).firstOrNull;
    if (item == null || item.status == OutboxStatus.sending) return;
    _replace(clientId, (i) => i.copyWith(status: OutboxStatus.sending, attempts: i.attempts + 1, clearError: true));
    _timers[clientId]?.cancel();
    _timers[clientId] = Timer(sendDelay, () async {
      _timers.remove(clientId);
      final current = _items.where((i) => i.clientId == clientId).firstOrNull;
      if (current == null) return;
      // Idempotency: an already delivered clientId is reconciled, not re-posted.
      final ok = _delivered.contains(clientId) || await (_transport?.call(current) ?? Future<bool>.value(true));
      if (ok) {
        _delivered.add(clientId);
        _items = _items.where((i) => i.clientId != clientId).toList();
        notifyListeners();
      } else {
        _replace(clientId, (i) => i.copyWith(status: OutboxStatus.failed, error: 'HTTP 503'));
      }
    });
  }

  /// Flushes every non-sending item (network restored / "全部重发").
  void flushAll() {
    for (final i in List<OutboxItem>.of(_items)) {
      if (i.status != OutboxStatus.sending) retry(i.clientId);
    }
  }

  void _replace(String clientId, OutboxItem Function(OutboxItem) update) {
    _items = <OutboxItem>[for (final i in _items) i.clientId == clientId ? update(i) : i];
    notifyListeners();
  }

  @override
  void dispose() {
    for (final t in _timers.values) {
      t.cancel();
    }
    _timers.clear();
    super.dispose();
  }
}
