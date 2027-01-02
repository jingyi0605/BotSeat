import 'package:flutter/foundation.dart' show immutable;
import 'package:flutter/painting.dart' show Color;

import '../../state/models.dart';

/// Direction of an agent-to-agent (A2A) message projected into a bot's DM timeline.
enum A2ADirection { incoming, outgoing }

/// Projected agent-to-agent peer metadata (`metadata.fromAgent` / `metadata.toAgent`),
/// matching desktop `apps/desktop/src/features/chat/transcript.ts`.
@immutable
class A2AProjection {
  const A2AProjection({
    required this.direction,
    this.peerId,
    this.peerName,
  });

  final A2ADirection direction;
  final String? peerId;
  final String? peerName;

  /// Stable grouping / selection key for this peer.
  String? get peerIdentity => peerId ?? peerName;

  @override
  bool operator ==(Object other) =>
      other is A2AProjection &&
      other.direction == direction &&
      other.peerId == peerId &&
      other.peerName == peerName;

  @override
  int get hashCode => Object.hash(direction, peerId, peerName);
}

/// Threshold (15 minutes) for inserting a new timestamp separator and breaking
/// consecutive A2A collapse buckets (matches desktop `IDLE_GAP_MS`).
const Duration kChatIdleGap = Duration(minutes: 15);

String? _nonEmpty(Object? value) {
  if (value == null) return null;
  final s = value.toString().trim();
  return s.isEmpty ? null : s;
}

/// Extracts A2A projection metadata from [message], supporting both normalized
/// `data['fromAgent']` / `data['toAgent']` and nested `data['metadata']`.
A2AProjection? a2aProjectionFor(ChatMessage message) {
  final rawMeta = message.data['metadata'];
  final meta = rawMeta is Map ? rawMeta : null;
  final fromAgent = message.data['fromAgent'] ??
      message.data['from_agent'] ??
      meta?['fromAgent'] ??
      meta?['from_agent'];
  final toAgent = message.data['toAgent'] ??
      message.data['to_agent'] ??
      meta?['toAgent'] ??
      meta?['to_agent'];

  final A2ADirection direction;
  final Object? rawPeer;
  if (fromAgent != null && fromAgent != false) {
    direction = A2ADirection.incoming;
    rawPeer = fromAgent;
  } else if (toAgent != null && toAgent != false) {
    direction = A2ADirection.outgoing;
    rawPeer = toAgent;
  } else {
    return null;
  }

  String? peerId;
  String? peerName;
  if (rawPeer is Map) {
    peerId = _nonEmpty(rawPeer['id'] ?? rawPeer['botId'] ?? rawPeer['bot_id']);
    peerName = _nonEmpty(rawPeer['name']);
  }
  return A2AProjection(direction: direction, peerId: peerId, peerName: peerName);
}

/// Returns true when [message] is a projected bot-to-bot private message.
bool isA2AMessage(ChatMessage message) => a2aProjectionFor(message) != null;

/// Returns true when two ISO timestamps are separated by at least [kChatIdleGap]
/// or cross a local calendar day boundary (matches desktop `shouldShowIdleGapTimestamp`).
bool shouldShowIdleGapTimestamps(String? previousCreatedAt, String? currentCreatedAt) {
  final curAt = DateTime.tryParse(currentCreatedAt ?? '');
  if (curAt == null) return false;
  if (previousCreatedAt == null || previousCreatedAt.isEmpty) return true;
  final prevAt = DateTime.tryParse(previousCreatedAt);
  if (prevAt == null) return false;
  if (curAt.difference(prevAt).abs() >= kChatIdleGap) return true;
  final pLocal = prevAt.toLocal();
  final cLocal = curAt.toLocal();
  return pLocal.year != cLocal.year || pLocal.month != cLocal.month || pLocal.day != cLocal.day;
}

/// Structured chat timeline entry after folding adjacent A2A exchanges.
sealed class ChatTimelineEntry {
  const ChatTimelineEntry({required this.id, this.createdAt});

  final String id;
  final String? createdAt;
}

final class ChatMessageEntry extends ChatTimelineEntry {
  ChatMessageEntry(this.message)
      : super(
          id: message.id,
          createdAt: _nonEmpty(message.data['createdAt']),
        );

  final ChatMessage message;
}

final class A2AActivityEntry extends ChatTimelineEntry {
  const A2AActivityEntry({
    required super.id,
    required super.createdAt,
    required this.messages,
    required this.direction,
    this.peerId,
    this.peerName,
  });

  final List<ChatMessage> messages;
  final A2ADirection direction;
  final String? peerId;
  final String? peerName;

  /// Stable key identifying the peer opened in the read-only exchange sheet.
  String? get peerKey => peerId ?? peerName;
}

/// Groups adjacent A2A messages with the same peer (within [kChatIdleGap] and
/// the same calendar day) into a single collapsed [A2AActivityEntry], matching
/// desktop `collapseA2ATimeline`.
List<ChatTimelineEntry> collapseA2ATimeline(List<ChatMessage> messages) {
  final timeline = <ChatTimelineEntry>[];
  String? openPeerKey;
  String? openLatestAt;
  List<ChatMessage>? openMessages;

  void closeBucket() {
    openPeerKey = null;
    openLatestAt = null;
    openMessages = null;
  }

  for (final msg in messages) {
    final proj = a2aProjectionFor(msg);
    if (proj == null) {
      closeBucket();
      timeline.add(ChatMessageEntry(msg));
      continue;
    }

    final createdAt = _nonEmpty(msg.data['createdAt']);
    final identity = proj.peerIdentity;
    final peerKey = identity != null ? 'peer:$identity' : 'message:${msg.id}';

    if (openMessages != null &&
        openPeerKey == peerKey &&
        !shouldShowIdleGapTimestamps(openLatestAt, createdAt)) {
      openMessages!.add(msg);
      if (createdAt != null) openLatestAt = createdAt;
      continue;
    }

    final bucket = <ChatMessage>[msg];
    final entry = A2AActivityEntry(
      id: 'a2a:${msg.id}',
      createdAt: createdAt,
      messages: bucket,
      peerId: proj.peerId,
      peerName: proj.peerName,
      direction: proj.direction,
    );
    openPeerKey = peerKey;
    openLatestAt = createdAt;
    openMessages = bucket;
    timeline.add(entry);
  }

  return timeline;
}

/// Selects all A2A messages in [messages] exchanged with the given peer
/// (matching desktop `selectA2AExchangeMessages`).
List<ChatMessage> selectA2AExchangeMessages(
  List<ChatMessage> messages, {
  String? peerId,
  String? peerName,
}) {
  final targetId = _nonEmpty(peerId);
  final targetName = _nonEmpty(peerName);
  if (targetId == null && targetName == null) return const <ChatMessage>[];
  return <ChatMessage>[
    for (final msg in messages)
      if (_matchesPeer(a2aProjectionFor(msg), targetId: targetId, targetName: targetName)) msg,
  ];
}

bool _matchesPeer(A2AProjection? proj, {String? targetId, String? targetName}) {
  if (proj == null) return false;
  if (targetId != null) return proj.peerId == targetId;
  return proj.peerName == targetName;
}

/// Theme-aware sender label palette matching desktop `groupSenderColors` in `transcript.ts`.
Color a2aSenderColor(String? tone, {required bool isDark}) {
  switch (tone) {
    case 'indigo':
      return isDark ? const Color(0xFF459FFE) : const Color(0xFF0C64C1);
    case 'amber':
      return isDark ? const Color(0xFFFF8838) : const Color(0xFFC24E00);
    case 'orchid':
      return isDark ? const Color(0xFFFF5EB1) : const Color(0xFFC22476);
    case 'teal':
      return isDark ? const Color(0xFF38CBBA) : const Color(0xFF008F7E);
    default:
      return isDark ? const Color(0xFFB7B7B7) : const Color(0xFF3D3D3D);
  }
}
