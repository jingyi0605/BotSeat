import 'dart:convert';
import 'dart:typed_data';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/chat/chat_attachments.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/chat/chat_state.dart';
import 'package:botseat_mobile/features/chat/html_preview_block.dart';
import 'package:botseat_mobile/features/chat/message_blocks.dart';
import 'package:botseat_mobile/features/chat/rich_content_blocks.dart';
import 'package:botseat_mobile/features/rich_media/media_viewer_screen.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

// 1x1 opaque PNG for deterministic real-image widget tests.
final Uint8List _kSamplePng = base64Decode(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=',
);

void main() {
  group('ChatScreen latest anchor, desktop styles & Spec 016 rich blocks', () {
    testWidgets('keyboard inset changes do not rebuild message widgets', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      controller.applyMessages('conv-engineer', <ChatMessage>[
        for (var i = 1; i <= 20; i++)
          ChatMessage(
            id: 'kb-$i',
            conversationId: 'conv-engineer',
            role: i.isOdd ? ChatRole.user : ChatRole.assistant,
            kind: ChatBlockKind.text,
            text: LocalizedText.same('Keyboard message $i'),
          ),
      ]);
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));
      final before = tester.widget(byKey('chat-msg-kb-20'));
      final paddingBefore = tester.widget<ListView>(byKey('chat-thread')).padding!.resolve(TextDirection.ltr).bottom;

      // Simulate a keyboard animation frame.
      tester.view.viewInsets = const FakeViewPadding(bottom: 300 * 3);
      await tester.pump();

      // The list follows the keyboard, but the message widgets are the same instances:
      // ChatScreen itself did not rebuild for the inset change.
      final paddingAfter = tester.widget<ListView>(byKey('chat-thread')).padding!.resolve(TextDirection.ltr).bottom;
      expect(paddingAfter, greaterThan(paddingBefore));
      expect(identical(tester.widget(byKey('chat-msg-kb-20')), before), isTrue);
      tester.view.resetViewInsets();
      await disposeApp(tester, controller);
    });

    testWidgets('tapping a focused composer brings the dismissed keyboard back', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));
      final input = byKey('composer-text-input');
      bool showRequested() => tester.testTextInput.log.any((call) => call.method == 'TextInput.show');

      await tester.tap(input);
      await tester.pump();
      expect(tester.testTextInput.hasAnyClients, isTrue);

      // The keyboard was dismissed by the platform (Android back) while the field kept focus. A tap on
      // the empty field does not move the caret, but must still ask for the keyboard again.
      tester.testTextInput.log.clear();
      await tester.tap(input);
      await tester.pump();
      expect(showRequested(), isTrue);

      // Taps on the capsule padding around the one-line text do the same.
      tester.testTextInput.log.clear();
      final text = tester.getRect(input);
      final area = tester.getRect(byKey('composer-input-area'));
      expect(text.top - area.top, greaterThan(4));
      await tester.tapAt(Offset(text.center.dx, (area.top + text.top) / 2));
      await tester.pump();
      expect(showRequested(), isTrue);
      await disposeApp(tester, controller);
    });

    testWidgets('opens directly at the latest messages instead of earliest', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      controller.applyMessages('conv-engineer', <ChatMessage>[
        for (var i = 1; i <= 40; i++)
          ChatMessage(
            id: 'hist-$i',
            conversationId: 'conv-engineer',
            role: i.isOdd ? ChatRole.user : ChatRole.assistant,
            kind: ChatBlockKind.text,
            text: LocalizedText.same('Message number $i — detailed line to ensure vertical scrolling'),
          ),
      ]);

      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));
      expect(byKey('chat-msg-hist-40'), findsOneWidget);
      expect(byKey('chat-msg-hist-39'), findsOneWidget);
      expect(byKey('chat-msg-hist-1'), findsNothing);

      // Top bar: bot capsule centered, computer icon removed, only live chat button shown.
      expect(byKey('chat-call-btn'), findsOneWidget);
      expect(byKey('chat-details-btn'), findsNothing);
      final pillCenterX = tester.getCenter(byKey('chat-title-pill')).dx;
      expect((pillCenterX - kTallViewport.width / 2).abs(), lessThanOrEqualTo(1.0));

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('user bubble uses global accent color; bot message is frameless until long-pressed', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      controller.accent = AccentColor.blue;
      controller.applyMessages('conv-engineer', const <ChatMessage>[
        ChatMessage(
          id: 'u1',
          conversationId: 'conv-engineer',
          role: ChatRole.user,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('用户强调色消息'),
        ),
        ChatMessage(
          id: 'b1',
          conversationId: 'conv-engineer',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('机器人默认无底色消息'),
        ),
      ]);

      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));

      // User bubble uses global accent (Blue light = 0xFF1769E0).
      final userContainers = tester.widgetList<AnimatedContainer>(
        find.descendant(of: find.byType(UserMessageBubble), matching: find.byType(AnimatedContainer)),
      );
      expect(userContainers, isNotEmpty);
      final userDec = userContainers.first.decoration as BoxDecoration;
      expect(userDec.color, AccentTokens.resolve(AccentColor.blue, BotSeatPalette.light).userBubble);

      // Bot message is transparent by default.
      final botFinder = find.descendant(of: byKey('chat-msg-b1'), matching: find.byType(AnimatedContainer));
      expect(botFinder, findsOneWidget);
      final idleDec = tester.widget<AnimatedContainer>(botFinder).decoration as BoxDecoration;
      expect(idleDec.color, const Color(0x00000000));

      // Long-pressing bot message highlights it in soft light gray and opens the action sheet.
      await tester.longPress(byKey('chat-msg-b1'));
      await pumpFrames(tester, frames: 8);
      final selectedDec = tester.widget<AnimatedContainer>(botFinder).decoration as BoxDecoration;
      expect(selectedDec.color, const Color(0x0F1C1C1C));
      expect(find.text('复制文本'), findsOneWidget);

      // Dismissing restores transparent background.
      await tapAndPump(tester, find.text('复制文本'), frames: 8);
      final restoredDec = tester.widget<AnimatedContainer>(botFinder).decoration as BoxDecoration;
      expect(restoredDec.color, const Color(0x00000000));

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('consecutive assistant messages show bottom action + time bars and wider spacing', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final t1 = DateTime(2026, 12, 31, 0, 34).toUtc().toIso8601String();
      final t2 = DateTime(2026, 12, 31, 0, 35).toUtc().toIso8601String();
      final t3 = DateTime(2026, 12, 31, 0, 36).toUtc().toIso8601String();
      controller.applyMessages('conv-engineer', <ChatMessage>[
        ChatMessage(
          id: 'sys-1',
          conversationId: 'conv-engineer',
          role: ChatRole.system,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('系统通知消息'),
          data: <String, Object?>{'createdAt': t1},
        ),
        ChatMessage(
          id: 'b-seq-1',
          conversationId: 'conv-engineer',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('第一条连续机器人回复'),
          data: <String, Object?>{'createdAt': t2},
        ),
        ChatMessage(
          id: 'b-seq-2',
          conversationId: 'conv-engineer',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('第二条连续机器人回复'),
          data: <String, Object?>{'createdAt': t3},
        ),
      ]);

      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));

      // System messages must not render the assistant action bar.
      expect(byKey('chat-msg-actions-sys-1'), findsNothing);

      final bar1 = byKey('chat-msg-actions-b-seq-1');
      final bar2 = byKey('chat-msg-actions-b-seq-2');
      expect(bar1, findsOneWidget);
      expect(bar2, findsOneWidget);
      expect(find.descendant(of: bar1, matching: find.text('00:35')), findsOneWidget);
      expect(find.descendant(of: bar2, matching: find.text('00:36')), findsOneWidget);

      // Consecutive assistant messages follow the active display density separation
      // (19px in default normal mode, 16px in compact mode).
      final assistantGapNormal =
          tester.getTopLeft(byKey('chat-msg-b-seq-2')).dy - tester.getBottomLeft(byKey('chat-msg-b-seq-1')).dy;
      expect(assistantGapNormal, BotSeatDensity.normal.chatSameAuthorAssistantGap);

      controller.displayMode = DisplayMode.compact;
      await pumpFrames(tester, frames: 4);
      final assistantGapCompact =
          tester.getTopLeft(byKey('chat-msg-b-seq-2')).dy - tester.getBottomLeft(byKey('chat-msg-b-seq-1')).dy;
      expect(assistantGapCompact, BotSeatDensity.compact.chatSameAuthorAssistantGap);
      controller.displayMode = DisplayMode.normal;
      await pumpFrames(tester, frames: 4);

      // Tapping reply on the first bot message quotes that specific message into the composer quote bar.
      await tapAndPump(
        tester,
        find.descendant(of: bar1, matching: find.byIcon(BotSeatIcons.reply)),
        frames: 4,
      );
      expect(byKey('composer-quote-bar'), findsOneWidget);
      expect(
        find.descendant(
          of: byKey('composer-quote-bar'),
          matching: find.textContaining('第一条连续机器人回复'),
        ),
        findsOneWidget,
      );

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('live server snake_case history renders user messages right-aligned with global accent bubble',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      controller.accent = AccentColor.purple;

      const serverHistoryJson = '''
{
  "channelId": "conv-engineer",
  "messages": [
    {
      "id": "live-u1",
      "sequence": 1,
      "channel_id": "conv-engineer",
      "sender_kind": "user",
      "sender_bot_id": null,
      "content": "记住每天早上8点搜索新闻，并推送给我",
      "metadata": {},
      "created_at": "2026-12-25T09:00:00Z"
    },
    {
      "id": "live-b1",
      "sequence": 2,
      "channel_id": "conv-engineer",
      "sender_kind": "agent",
      "sender_bot_id": "bot-1",
      "content": "明白，这件事我分三步处理了。",
      "metadata": {},
      "created_at": "2026-12-25T09:00:05Z"
    }
  ]
}
''';
      final parsed = LiveBackendService.parseChannelHistoryJson('conv-engineer', serverHistoryJson);
      expect(parsed, hasLength(2));
      expect(parsed[0].role, ChatRole.user);
      expect(parsed[1].role, ChatRole.assistant);
      expect(parsed[0].data['createdAt'], '2026-12-25T09:00:00Z');
      expect(parsed[1].data['senderBotId'], 'bot-1');

      controller.applyMessages('conv-engineer', parsed);
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));

      final userBubbleFinder = find.descendant(
        of: byKey('chat-msg-live-u1'),
        matching: find.byType(AnimatedContainer),
      );
      final botBubbleFinder = find.descendant(
        of: byKey('chat-msg-live-b1'),
        matching: find.byType(AnimatedContainer),
      );
      expect(userBubbleFinder, findsOneWidget);
      expect(botBubbleFinder, findsOneWidget);

      // User bubble uses global accent background and aligns to the right edge.
      final userDec = tester.widget<AnimatedContainer>(userBubbleFinder).decoration as BoxDecoration;
      expect(userDec.color, AccentTokens.resolve(AccentColor.purple, BotSeatPalette.light).userBubble);
      final userRect = tester.getRect(userBubbleFinder);
      final botRect = tester.getRect(botBubbleFinder);
      expect(userRect.right, greaterThan(kTallViewport.width - 24));
      expect(userRect.left, greaterThan(botRect.left));

      // AI message remains left-aligned and frameless.
      final botDec = tester.widget<AnimatedContainer>(botBubbleFinder).decoration as BoxDecoration;
      expect(botDec.color, const Color(0x00000000));

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('recognizes and renders chart, datatable, html-preview, html and presentation blocks', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      const richMarkdown = '''
以下是 Q4 对比分析：

```chart
{
  "type": "bar",
  "title": "季度营收对比",
  "unit": "万元",
  "data": [
    { "label": "Q1", "value": 120 },
    { "label": "Q2", "value": 180, "highlight": true },
    { "label": "Q3", "value": 150, },
  ]
}
```

```datatable
{
  "title": "渠道指标",
  "columns": [
    { "key": "name", "label": "渠道" },
    { "key": "rev", "label": "营收", "type": "currency", "currency": "¥" },
    { "key": "done", "label": "达成率", "type": "progress" },
    { "key": "status", "label": "状态", "type": "badge" }
  ],
  "rows": [
    { "name": "官网", "rev": 980, "done": 85, "status": { "label": "正常", "tone": "success" } }
  ]
}
```

```html-preview
<div style="padding:12px"><h3>实时卡片</h3><p>支持 <strong>HTML</strong> 渲染</p></div>
```
''';

      controller.applyMessages('conv-engineer', const <ChatMessage>[
        ChatMessage(
          id: 'rich-md',
          conversationId: 'conv-engineer',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same(richMarkdown),
        ),
        ChatMessage(
          id: 'rich-pres',
          conversationId: 'conv-engineer',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same(''),
          data: <String, Object?>{
            'presentation': <String, Object?>{
              'title': '结构化报告',
              'blocks': <Object?>[
                <String, Object?>{
                  'type': 'stat_tiles',
                  'items': <Object?>[
                    <String, Object?>{'label': '总收入', 'value': '450万', 'delta': '+18%', 'deltaTone': 'positive'},
                    <String, Object?>{'label': '转化率', 'value': '12.4%', 'delta': '+1.2%'},
                  ],
                },
              ],
            },
          },
        ),
      ]);

      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));
      expect(find.byType(RichPresentationView), findsOneWidget);
      expect(find.text('结构化报告'), findsOneWidget);
      expect(find.text('450万'), findsOneWidget);

      await tester.scrollUntilVisible(find.byType(HtmlPreviewBlock), -220, scrollable: find.byType(Scrollable).first);
      expect(find.byType(HtmlPreviewBlock), findsOneWidget);

      await tester.scrollUntilVisible(find.byType(RichDataTableBlock), -220, scrollable: find.byType(Scrollable).first);
      expect(find.byType(RichDataTableBlock), findsOneWidget);
      expect(find.text('渠道指标'), findsOneWidget);

      await tester.scrollUntilVisible(find.byType(RichChartBlock), -220, scrollable: find.byType(Scrollable).first);
      expect(find.byType(RichChartBlock), findsOneWidget);
      expect(find.text('季度营收对比'), findsOneWidget);

      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    test('attachment helpers match desktop sizing, caption stripping and row planning', () {
      expect(formatAttachmentSize(658), '658B');
      expect(formatAttachmentSize(74 * 1024), '74kB');
      expect(formatAttachmentSize(1258291), '1.2MB');
      expect(resolveFileGlyphVariant('report.pdf'), DesktopFileGlyphVariant.pdf);
      expect(resolveFileGlyphVariant('demo.mp4'), DesktopFileGlyphVariant.video);
      expect(resolveFileGlyphVariant('deck.pptx'), DesktopFileGlyphVariant.ppt);
      expect(resolveFileGlyphVariant('sheet.xlsx'), DesktopFileGlyphVariant.spreadsheet);
      expect(resolveFileGlyphVariant('photo.webp'), DesktopFileGlyphVariant.image);

      const att = <ChatAttachmentItem>[ChatAttachmentItem(id: 'a1', name: 'photo.png', mimeType: 'image/png')];
      expect(attachmentCaption('photo.png', att), isEmpty);
      expect(attachmentCaption('Check this out', att), 'Check this out');

      final rows = planImageRows(const <Size?>[Size(1200, 800), Size(800, 1200)], 300);
      expect(rows, hasLength(1));
      expect(rows.first.widths, hasLength(2));
      expect(rows.first.widths[0] + rows.first.widths[1] + 6, lessThanOrEqualTo(300));
    });

    testWidgets('aligns user/bot attachments, combined image+caption bubbles, video cards and grouping with desktop',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      controller.accent = AccentColor.blue;
      controller.putAssetBytes('sha-photo-1', _kSamplePng);
      controller.putAssetBytes('sha-photo-2', _kSamplePng);
      controller.putAssetBytes('sha-bot-img', _kSamplePng);

      controller.applyMessages('conv-engineer', <ChatMessage>[
        // 1) User image + caption -> image sits INSIDE right-aligned accent bubble above caption.
        const ChatMessage(
          id: 'u-img-cap',
          conversationId: 'conv-engineer',
          role: ChatRole.user,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('帮我看看这张截图'),
          data: <String, Object?>{
            'createdAt': '2026-12-25T10:00:00Z',
            'attachments': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'att-img-1',
                'name': 'shot.png',
                'mimeType': 'image/png',
                'byteSize': 42000,
                'sha256': 'sha-photo-1',
              },
            ],
          },
        ),
        // 2) User image-only (fallback filename caption suppressed -> standalone image, no UserMessageBubble).
        const ChatMessage(
          id: 'u-img-only',
          conversationId: 'conv-engineer',
          role: ChatRole.user,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('only.png'),
          data: <String, Object?>{
            'createdAt': '2026-12-25T10:01:00Z',
            'attachments': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'att-img-2',
                'name': 'only.png',
                'mimeType': 'image/png',
                'byteSize': 18000,
                'sha256': 'sha-photo-2',
              },
            ],
          },
        ),
        // 3) User video + PDF + caption -> paper-glyph file cards stack ABOVE right-aligned accent bubble.
        const ChatMessage(
          id: 'u-files-cap',
          conversationId: 'conv-engineer',
          role: ChatRole.user,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('附上录屏和合同'),
          data: <String, Object?>{
            'createdAt': '2026-12-25T10:02:00Z',
            'attachments': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'att-vid-1',
                'name': 'demo.mp4',
                'mimeType': 'video/mp4',
                'byteSize': 5242880,
              },
              <String, Object?>{
                'id': 'att-pdf-1',
                'name': 'contract.pdf',
                'mimeType': 'application/pdf',
                'byteSize': 102400,
              },
            ],
          },
        ),
        // 4) Bot reply with file card + image + caption -> file card stacks ABOVE frameless bot reply with image.
        const ChatMessage(
          id: 'b-mixed',
          conversationId: 'conv-engineer',
          role: ChatRole.assistant,
          kind: ChatBlockKind.text,
          text: LocalizedText.same('已分析完图表和附件。'),
          data: <String, Object?>{
            'createdAt': '2026-12-25T10:03:00Z',
            'attachments': <Map<String, Object?>>[
              <String, Object?>{
                'id': 'att-bot-img',
                'name': 'chart.png',
                'mimeType': 'image/png',
                'byteSize': 25000,
                'sha256': 'sha-bot-img',
              },
              <String, Object?>{
                'id': 'att-bot-xlsx',
                'name': 'summary.xlsx',
                'mimeType': 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
                'byteSize': 75776,
              },
            ],
          },
        ),
      ]);

      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore()));

      // User combined image + caption: image tile is inside UserMessageBubble above caption text.
      final combinedMsg = byKey('chat-msg-u-img-cap');
      final combinedBubble = find.descendant(of: combinedMsg, matching: find.byType(UserMessageBubble));
      final combinedTile = find.descendant(of: combinedBubble, matching: byKey('message-image-tile-att-img-1'));
      final combinedCaption = find.descendant(of: combinedBubble, matching: find.text('帮我看看这张截图'));
      expect(combinedTile, findsOneWidget);
      expect(combinedCaption, findsOneWidget);
      expect(tester.getTopLeft(combinedTile).dy, lessThan(tester.getTopLeft(combinedCaption).dy));

      // User image-only: no UserMessageBubble and filename text is stripped.
      final imgOnlyMsg = byKey('chat-msg-u-img-only');
      expect(find.descendant(of: imgOnlyMsg, matching: find.byType(UserMessageBubble)), findsNothing);
      expect(find.descendant(of: imgOnlyMsg, matching: byKey('message-image-tile-att-img-2')), findsOneWidget);
      expect(find.descendant(of: imgOnlyMsg, matching: find.text('only.png')), findsNothing);

      // User video + PDF + caption: DesktopFileAttachmentCards render ABOVE UserMessageBubble.
      final filesMsg = byKey('chat-msg-u-files-cap');
      final vidCard = find.descendant(of: filesMsg, matching: byKey('file-attachment-card-att-vid-1'));
      final pdfCard = find.descendant(of: filesMsg, matching: byKey('file-attachment-card-att-pdf-1'));
      final filesBubble = find.descendant(of: filesMsg, matching: find.byType(UserMessageBubble));
      expect(vidCard, findsOneWidget);
      expect(pdfCard, findsOneWidget);
      expect(filesBubble, findsOneWidget);
      expect(find.descendant(of: vidCard, matching: find.text('5MB')), findsOneWidget);
      expect(tester.getBottomLeft(pdfCard).dy, lessThan(tester.getTopLeft(filesBubble).dy));
      // Right-aligned user file cards sit near the right edge.
      expect(tester.getBottomRight(vidCard).dx, greaterThan(kTallViewport.width - 24));

      // Bot mixed attachments: spreadsheet card stacks ABOVE frameless bot image + caption.
      final botMsg = byKey('chat-msg-b-mixed');
      final botXlsxCard = find.descendant(of: botMsg, matching: byKey('file-attachment-card-att-bot-xlsx'));
      final botImgTile = find.descendant(of: botMsg, matching: byKey('message-image-tile-att-bot-img'));
      final botCaption = find.descendant(of: botMsg, matching: find.text('已分析完图表和附件。'));
      expect(botXlsxCard, findsOneWidget);
      expect(botImgTile, findsOneWidget);
      expect(botCaption, findsOneWidget);
      expect(tester.getBottomLeft(botXlsxCard).dy, lessThan(tester.getTopLeft(botImgTile).dy));
      expect(tester.getBottomLeft(botImgTile).dy, lessThan(tester.getTopLeft(botCaption).dy));
      // Left-aligned bot file card starts near left padding.
      expect(tester.getTopLeft(botXlsxCard).dx, lessThan(32));

      // Tapping video card opens MediaViewerScreen with video playback controls.
      await tapAndPump(tester, vidCard, frames: 10);
      expect(find.byType(MediaViewerScreen), findsOneWidget);
      expect(find.text('demo.mp4'), findsOneWidget);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('primary bot DM top capsule displays bot name instead of literal Bot DM channel title', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final botSelf = controller.bots.first;
      const convId = 'conv-primary-bot-dm-test';
      controller.applyConversations(<ConversationSummary>[
        ...controller.conversations,
        ConversationSummary(
          id: convId,
          title: const LocalizedText.same('Bot DM'),
          botIds: <String>[botSelf.id],
          lastMessage: const LocalizedText.same(''),
          timeLabel: const LocalizedText.same('12:49'),
          section: ConversationSection.work,
        ),
      ]);

      await pumpScreen(
        tester,
        controller,
        ChatScreen(conversationId: convId, draftStore: ChatDraftStore()),
      );

      expect(find.descendant(of: byKey('chat-title-pill'), matching: find.text(botSelf.name.zh)), findsOneWidget);
      expect(find.text('Bot DM'), findsNothing);
      expect(find.textContaining('询问 Bot DM'), findsNothing);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });
}
