import 'dart:convert';

import 'package:botseat_mobile/design_system/bot_avatar.dart';
import 'package:botseat_mobile/features/chat/a2a_exchange_sheet.dart';
import 'package:botseat_mobile/features/chat/a2a_timeline.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/chat/chat_state.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

void main() {
  group('A2A history parsing & timeline folding', () {
    test('parseChannelHistoryJson preserves fromAgent/toAgent metadata and orders chronologically across sequences', () {
      final serverHistoryJson = jsonEncode(<String, Object?>{
        'channelId': 'conv-duoduo',
        'messages': <Object?>[
          <String, Object?>{
            'id': 'dm-user-1',
            'sequence': 120,
            'channel_id': 'conv-duoduo',
            'sender_kind': 'user',
            'sender_bot_id': null,
            'content': '检查当前是否还有不正常的定期任务？让其他机器人也自检并上报',
            'metadata': <String, Object?>{},
            'created_at': '2027-01-02T04:10:00Z',
          },
          // Projected agent_dm messages carry their own lower sequence numbers (1, 2)
          // and must stay chronologically after dm-user-1 rather than jumping to the top.
          <String, Object?>{
            'id': 'a2a-out-1',
            'sequence': 1,
            'channel_id': 'conv-duoduo',
            'sender_kind': 'agent',
            'sender_bot_id': 'bot-duoduo',
            'senderName': '哆哆',
            'conversation_source': 'a2a',
            'content': '请列出你名下所有例程的当前状态，一两句话回报给哆哆即可。',
            'metadata': <String, Object?>{
              'toAgent': <String, Object?>{'id': 'bot-ledger', 'name': '财务助理', 'kind': 'agent'},
              'a2aChannelId': 'agent-dm-1',
            },
            'created_at': '2027-01-02T04:11:00Z',
          },
          <String, Object?>{
            'id': 'a2a-in-1',
            'sequence': 2,
            'channel_id': 'conv-duoduo',
            'sender_kind': 'agent',
            'sender_bot_id': 'bot-ledger',
            'senderName': '财务助理',
            'conversation_source': 'a2a',
            'content': '3 条例程正常。',
            'metadata': <String, Object?>{
              'fromAgent': <String, Object?>{'id': 'bot-ledger', 'name': '财务助理', 'kind': 'agent'},
              'a2aChannelId': 'agent-dm-1',
            },
            'created_at': '2027-01-02T04:11:15Z',
          },
          <String, Object?>{
            'id': 'dm-bot-2',
            'sequence': 121,
            'channel_id': 'conv-duoduo',
            'sender_kind': 'agent',
            'sender_bot_id': 'bot-duoduo',
            'content': '全部机器人已完成自检，目前均正常。',
            'metadata': <String, Object?>{},
            'created_at': '2027-01-02T04:12:00Z',
          },
        ],
      });

      final parsed = LiveBackendService.parseChannelHistoryJson('conv-duoduo', serverHistoryJson);
      expect(parsed.map((m) => m.id).toList(), <String>['dm-user-1', 'a2a-out-1', 'a2a-in-1', 'dm-bot-2']);

      expect(a2aProjectionFor(parsed[0]), isNull);
      expect(a2aProjectionFor(parsed[3]), isNull);

      final outProj = a2aProjectionFor(parsed[1]);
      expect(outProj, isNotNull);
      expect(outProj!.direction, A2ADirection.outgoing);
      expect(outProj.peerId, 'bot-ledger');
      expect(outProj.peerName, '财务助理');

      final inProj = a2aProjectionFor(parsed[2]);
      expect(inProj, isNotNull);
      expect(inProj!.direction, A2ADirection.incoming);
      expect(inProj.peerId, 'bot-ledger');
      expect(inProj.peerName, '财务助理');
    });

    test('collapseA2ATimeline folds adjacent same-peer messages and separates different peers or idle gaps', () {
      ChatMessage a2aMsg({
        required String id,
        required String createdAt,
        required bool outgoing,
        required String peerId,
        required String peerName,
      }) {
        return ChatMessage(
          id: id,
          conversationId: 'conv-1',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('msg-$id'),
          data: <String, Object?>{
            'createdAt': createdAt,
            outgoing ? 'toAgent' : 'fromAgent': <String, Object?>{'id': peerId, 'name': peerName},
          },
        );
      }

      final messages = <ChatMessage>[
        const ChatMessage(
          id: 'u-1',
          conversationId: 'conv-1',
          role: ChatRole.user,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('自检'),
          data: <String, Object?>{'createdAt': '2027-01-02T04:10:00Z'},
        ),
        a2aMsg(id: 'a-1', createdAt: '2027-01-02T04:11:00Z', outgoing: true, peerId: 'peer-a', peerName: '小A'),
        a2aMsg(id: 'a-2', createdAt: '2027-01-02T04:11:20Z', outgoing: false, peerId: 'peer-a', peerName: '小A'),
        a2aMsg(id: 'b-1', createdAt: '2027-01-02T04:11:25Z', outgoing: true, peerId: 'peer-b', peerName: '小B'),
        // >= 15 min gap splits same peer into a new folded entry
        a2aMsg(id: 'b-2', createdAt: '2027-01-02T04:30:00Z', outgoing: false, peerId: 'peer-b', peerName: '小B'),
      ];

      final timeline = collapseA2ATimeline(messages);
      expect(timeline, hasLength(4));
      expect(timeline[0], isA<ChatMessageEntry>());

      final firstA2a = timeline[1] as A2AActivityEntry;
      expect(firstA2a.peerId, 'peer-a');
      expect(firstA2a.messages, hasLength(2));
      expect(firstA2a.direction, A2ADirection.outgoing);

      final secondA2a = timeline[2] as A2AActivityEntry;
      expect(secondA2a.peerId, 'peer-b');
      expect(secondA2a.messages, hasLength(1));
      expect(secondA2a.direction, A2ADirection.outgoing);

      final thirdA2a = timeline[3] as A2AActivityEntry;
      expect(thirdA2a.peerId, 'peer-b');
      expect(thirdA2a.messages, hasLength(1));
      expect(thirdA2a.direction, A2ADirection.incoming);

      // selectA2AExchangeMessages gathers every message for peer-b across separate timeline entries.
      final peerBAll = selectA2AExchangeMessages(messages, peerId: 'peer-b');
      expect(peerBAll.map((m) => m.id).toList(), <String>['b-1', 'b-2']);
    });
  });

  group('ChatScreen A2A activity row & view-only exchange sheet', () {
    testWidgets('folds bot-to-bot private messages out of main chat and opens read-only exchange sheet on tap',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();

      final convId = 'conv-engineer';
      final botSelf = controller.botById('bot-engineer') ?? controller.bots.first;
      final botPeerA = controller.bots.firstWhere((b) => b.id != botSelf.id);
      final botPeerB = controller.bots.firstWhere((b) => b.id != botSelf.id && b.id != botPeerA.id);

      controller.applyMessages(convId, <ChatMessage>[
        ChatMessage(
          id: 'u-check',
          conversationId: convId,
          role: ChatRole.user,
          kind: ChatBlockKind.text,
          text: const LocalizedText.same('检查当前是否还有不正常的定期任务？让其他机器人也自检并上报'),
          data: const <String, Object?>{'createdAt': '2027-01-02T04:10:00Z'},
        ),
        ChatMessage(
          id: 'a2a-1',
          conversationId: convId,
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: const LocalizedText.same('私聊指令A：请列出你的全部例程状态'),
          data: <String, Object?>{
            'createdAt': '2027-01-02T04:11:00Z',
            'senderBotId': botSelf.id,
            'toAgent': <String, Object?>{'id': botPeerA.id, 'name': botPeerA.name.zh},
          },
        ),
        ChatMessage(
          id: 'a2a-2',
          conversationId: convId,
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: const LocalizedText.same('私聊回复A：4 条例程全部正常'),
          data: <String, Object?>{
            'createdAt': '2027-01-02T04:11:10Z',
            'senderBotId': botPeerA.id,
            'fromAgent': <String, Object?>{'id': botPeerA.id, 'name': botPeerA.name.zh},
          },
        ),
        ChatMessage(
          id: 'a2a-3',
          conversationId: convId,
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: const LocalizedText.same('私聊指令B：请同步今日异常告警'),
          data: <String, Object?>{
            'createdAt': '2027-01-02T04:11:20Z',
            'senderBotId': botSelf.id,
            'toAgent': <String, Object?>{'id': botPeerB.id, 'name': botPeerB.name.zh},
          },
        ),
        ChatMessage(
          id: 'bot-summary',
          conversationId: convId,
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: const LocalizedText.same('已完成全部机器人自检，无异常例程。'),
          data: <String, Object?>{
            'createdAt': '2027-01-02T04:12:00Z',
            'senderBotId': botSelf.id,
          },
        ),
      ]);

      await pumpScreen(
        tester,
        controller,
        ChatScreen(conversationId: convId, draftStore: ChatDraftStore()),
      );

      // Main chat shows user message and bot final summary, NOT the raw private bot-to-bot prompts!
      expect(find.textContaining('检查当前是否还有不正常的定期任务'), findsOneWidget);
      expect(find.textContaining('已完成全部机器人自检'), findsOneWidget);
      expect(find.textContaining('私聊指令A'), findsNothing);
      expect(find.textContaining('私聊回复A'), findsNothing);
      expect(find.textContaining('私聊指令B'), findsNothing);

      // Instead, two compact A2A activity rows appear with desktop-parity Chinese labels.
      expect(find.byType(A2AActivityRow), findsNWidgets(2));
      expect(find.text('与以下对象有 2 条消息：'), findsOneWidget);
      expect(find.text('已发消息给'), findsOneWidget);

      // Tap peer A's pill to open the read-only exchange sheet.
      await tester.tap(byKey('a2a-peer-pill-${botPeerA.id}'));
      await pumpFrames(tester, frames: 8);

      expect(byKey('a2a-exchange-sheet'), findsOneWidget);
      expect(find.text('此聊天为只读'), findsOneWidget);
      expect(find.text('关闭聊天'), findsOneWidget);
      expect(find.textContaining('私聊指令A'), findsOneWidget);
      expect(find.textContaining('私聊回复A'), findsOneWidget);
      // Peer B's private message is NOT mixed into Peer A's exchange sheet.
      expect(find.textContaining('私聊指令B'), findsNothing);

      // Live A2A updates flow into the open exchange sheet automatically.
      controller.applyMessages(convId, <ChatMessage>[
        ...controller.messagesFor(convId),
        ChatMessage(
          id: 'a2a-4',
          conversationId: convId,
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: const LocalizedText.same('私聊补充A：连接器均已授权'),
          data: <String, Object?>{
            'createdAt': '2027-01-02T04:12:30Z',
            'senderBotId': botPeerA.id,
            'fromAgent': <String, Object?>{'id': botPeerA.id, 'name': botPeerA.name.zh},
          },
        ),
      ]);
      await pumpFrames(tester, frames: 6);
      expect(find.textContaining('私聊补充A'), findsOneWidget);

      // Avatar stays vertically aligned with the bot name in the group-start header row,
      // and consecutive messages from the same bot (a2a-2 + a2a-4) do not render a second avatar.
      final peerHeader = byKey('a2a-exchange-sender-a2a-2');
      expect(peerHeader, findsOneWidget);
      expect(byKey('a2a-exchange-sender-a2a-4'), findsNothing);
      final peerAvatarFinder = find.descendant(of: peerHeader, matching: find.byType(BotAvatar));
      final peerNameFinder = find.descendant(of: peerHeader, matching: find.text(botPeerA.name.zh));
      expect(peerAvatarFinder, findsOneWidget);
      expect(peerNameFinder, findsOneWidget);
      expect(
        (tester.getCenter(peerAvatarFinder).dy - tester.getCenter(peerNameFinder).dy).abs(),
        lessThanOrEqualTo(2.0),
      );
      expect(
        find.descendant(of: byKey('a2a-exchange-msg-a2a-4'), matching: find.byType(BotAvatar)),
        findsNothing,
      );

      // Tapping "关闭聊天" dismisses the sheet and returns cleanly to the main chat.
      await tester.tap(byKey('a2a-exchange-close'));
      await pumpFrames(tester, frames: 8);
      expect(byKey('a2a-exchange-sheet'), findsNothing);
      expect(find.textContaining('已完成全部机器人自检'), findsOneWidget);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('uses desktop-parity English labels when locale is en', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      controller.locale = AppLocale.en;
      final botSelf = controller.bots.first;
      final botPeer = controller.bots[1];
      const convId = 'conv-a2a-en-test';
      controller.applyConversations(<ConversationSummary>[
        ...controller.conversations,
        ConversationSummary(
          id: convId,
          title: botSelf.name,
          botIds: <String>[botSelf.id],
          lastMessage: const LocalizedText.same(''),
          timeLabel: const LocalizedText.same('12:10'),
          section: ConversationSection.work,
        ),
      ]);

      controller.applyMessages(convId, <ChatMessage>[
        ChatMessage(
          id: 'a2a-en-1',
          conversationId: convId,
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: const LocalizedText.same('Peer report: all routines healthy'),
          data: <String, Object?>{
            'createdAt': '2027-01-02T04:11:00Z',
            'senderBotId': botPeer.id,
            'fromAgent': <String, Object?>{'id': botPeer.id, 'name': botPeer.name.en},
          },
        ),
      ]);

      await pumpScreen(
        tester,
        controller,
        ChatScreen(conversationId: convId, draftStore: ChatDraftStore()),
      );

      expect(find.text('Message from'), findsOneWidget);
      expect(find.textContaining('Peer report'), findsNothing);

      await tester.tap(byKey('a2a-peer-pill-${botPeer.id}'));
      await pumpFrames(tester, frames: 8);

      expect(find.text('This chat is view-only'), findsOneWidget);
      expect(find.text('Close Chat'), findsOneWidget);
      expect(find.textContaining('Peer report'), findsOneWidget);
      expect(find.text(botSelf.name.en), findsWidgets);

      await tester.tap(byKey('a2a-exchange-close'));
      await pumpFrames(tester, frames: 8);
      expect(byKey('a2a-exchange-sheet'), findsNothing);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });
}
