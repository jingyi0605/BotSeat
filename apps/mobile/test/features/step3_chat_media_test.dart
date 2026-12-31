import 'dart:typed_data';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/bot_details/bot_details_screen.dart';
import 'package:botseat_mobile/features/bot_details/bot_run_detail_screen.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/chat/chat_state.dart';
import 'package:botseat_mobile/features/chat/rich_cards.dart';
import 'package:botseat_mobile/features/outbox/outbox_screen.dart';
import 'package:botseat_mobile/features/outbox/outbox_store.dart';
import 'package:botseat_mobile/features/rich_media/document_viewer_screen.dart';
import 'package:botseat_mobile/features/rich_media/media_models.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

Finder get _composerInput => find.descendant(of: byKey('composer-text-input'), matching: find.byType(EditableText));

String _composerText(WidgetTester tester) => tester.widget<EditableText>(_composerInput).controller.text;

/// Root screen that pushes [route] and records what the viewer pops.
class _Launcher extends StatefulWidget {
  const _Launcher({required this.route, this.arguments, required this.onResult});

  final String route;
  final Object? arguments;
  final ValueChanged<Object?> onResult;

  @override
  State<_Launcher> createState() => _LauncherState();
}

class _LauncherState extends State<_Launcher> {
  @override
  Widget build(BuildContext context) {
    return Center(
      child: GestureDetector(
        key: const ValueKey<String>('launch'),
        onTap: () async {
          final result = await Navigator.of(context).pushNamed(widget.route, arguments: widget.arguments);
          widget.onResult(result);
        },
        child: const SizedBox(width: 120, height: 60, child: Text('open')),
      ),
    );
  }
}

void main() {
  group('ChatScreen (05)', () {
    testWidgets('renders seeded headline, metrics, bar chart, PDF card and question', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final drafts = ChatDraftStore();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-researcher', draftStore: drafts));

      for (final id in <String>['m1', 'm2', 'm3', 'm7', 'm11']) {
        await tester.scrollUntilVisible(byKey('chat-msg-$id'), 300, scrollable: find.byType(Scrollable).first);
        expect(byKey('chat-msg-$id'), findsOneWidget, reason: id);
      }
      await tester.scrollUntilVisible(byKey('bar-chart-card'), 300, scrollable: find.byType(Scrollable).first);
      for (var i = 0; i < 3; i++) {
        expect(byKey('metric-card-$i'), findsOneWidget);
      }
      expect(find.text(r'$144'), findsWidgets);
      expect(byKey('bar-chart-card'), findsOneWidget);
      expect(byKey('chat-attachment-m10'), findsOneWidget);
      expect(find.text('供应商对比报告.pdf'), findsWidgets);
      await tester.scrollUntilVisible(byKey('question-m11'), 300, scrollable: find.byType(Scrollable).first);
      expect(find.byType(QuestionCard), findsOneWidget);

      // Opening the PDF attachment and asking about it quotes it in the composer.
      await tapAndPump(tester, byKey('chat-attachment-m10'), frames: 10);
      expect(find.byType(DocumentViewerScreen), findsOneWidget);
      await tapAndPump(tester, byKey('doc-viewer-ask-bot'), frames: 10);
      expect(find.byType(DocumentViewerScreen), findsNothing);
      expect(byKey('composer-quote-bar'), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('sends a message, streams the reply and stops generation', (tester) async {
      useViewport(tester);
      final controller = makeController();
      final drafts = ChatDraftStore();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-researcher', draftStore: drafts));

      // 1) Full streamed reply.
      final start = controller.messagesFor('conv-researcher').length;
      await tester.enterText(_composerInput, '帮我比较三家报价');
      await tester.pump();
      expect(byKey('composer-mic-btn'), findsNothing);
      await tapAndPump(tester, byKey('composer-send-btn'), frames: 3);
      expect(controller.messagesFor('conv-researcher').length, start + 1);
      expect(controller.messagesFor('conv-researcher').last.text.zh, '帮我比较三家报价');
      expect(_composerText(tester), isEmpty);
      expect(byKey('chat-streaming-bubble'), findsOneWidget);
      expect(byKey('composer-stop-btn'), findsOneWidget);
      await pumpFrames(tester, frames: 60);
      expect(byKey('chat-streaming-bubble'), findsNothing);
      expect(byKey('composer-stop-btn'), findsNothing);
      expect(controller.messagesFor('conv-researcher').length, start + 2);
      expect(controller.messagesFor('conv-researcher').last.role, ChatRole.assistant);

      // 2) Stop Generation keeps the partial text and ends streaming.
      await tester.enterText(_composerInput, '再写一版摘要');
      await tester.pump();
      await tapAndPump(tester, byKey('composer-send-btn'), frames: 3);
      expect(byKey('composer-stop-btn'), findsOneWidget);
      await tester.tap(byKey('composer-stop-btn'));
      await pumpFrames(tester, frames: 5);
      expect(byKey('composer-stop-btn'), findsNothing);
      expect(byKey('chat-streaming-bubble'), findsNothing);
      final messages = controller.messagesFor('conv-researcher');
      expect(messages.length, start + 4);
      expect(messages.last.id, startsWith('msg-bot-stopped'));
      // Nothing else arrives after stopping.
      await pumpFrames(tester, frames: 30);
      expect(controller.messagesFor('conv-researcher').length, start + 4);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('shows return-to-bottom button after scrolling up and jumps back on tap', (tester) async {
      useViewport(tester);
      final controller = makeController();
      final drafts = ChatDraftStore();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-researcher', draftStore: drafts));

      final listView = tester.widget<ListView>(byKey('chat-thread'));
      final scrollController = listView.controller!;

      // At the bottom initially: button is hidden.
      expect(scrollController.offset, 0);
      expect(byKey('chat-jump-bottom'), findsNothing);

      // Scrolling up slightly below threshold keeps the button hidden.
      scrollController.jumpTo(120);
      await tester.pump();
      expect(byKey('chat-jump-bottom'), findsNothing);

      // Scrolling up past threshold reveals the button horizontally centered within the glass budget.
      scrollController.jumpTo(320);
      await tester.pump();
      expect(byKey('chat-jump-bottom'), findsOneWidget);
      final jumpCenterX = tester.getCenter(byKey('chat-jump-bottom')).dx;
      final screenCenterX = tester.getCenter(find.byType(ChatScreen)).dx;
      expect(jumpCenterX, closeTo(screenCenterX, 2.0));
      // The jump button is real floating Liquid Glass: a live BackdropFilter
      // inside a LiquidGlassSurface, still within the 3-surface budget
      // (top bar + composer + jump button).
      final jumpGlass = find.descendant(of: byKey('chat-jump-bottom'), matching: find.byType(LiquidGlassSurface));
      expect(jumpGlass, findsOneWidget);
      expect(find.descendant(of: jumpGlass, matching: find.byType(BackdropFilter)), findsOneWidget);
      expect(tester.widget<LiquidGlassSurface>(jumpGlass).tier, GlassTier.floating);
      expectGlassBudget(tester);

      // Scrolling back near the bottom hides the button.
      scrollController.jumpTo(20);
      await tester.pump();
      expect(byKey('chat-jump-bottom'), findsNothing);

      // Scrolling up again and tapping the button smoothly returns to offset 0 and hides it.
      scrollController.jumpTo(360);
      await tester.pump();
      expect(byKey('chat-jump-bottom'), findsOneWidget);
      await tapAndPump(tester, byKey('chat-jump-bottom'), frames: 25);
      expect(scrollController.offset, closeTo(0, 1));
      expect(byKey('chat-jump-bottom'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('hides status in top capsule, renders dynamic status at bottom, and opens run log on tap',
        (tester) async {
      useViewport(tester);
      final controller = makeController();
      var pollCount = 0;
      await pumpScreen(
        tester,
        controller,
        ChatScreen(
          conversationId: 'conv-researcher',
          draftStore: ChatDraftStore(),
          activityLoader: (_) async {
            pollCount++;
            return const <ChannelActivityRun>[
              ChannelActivityRun(
                runId: 'run-export-pdf',
                botId: 'bot-researcher',
                status: 'running',
                channelId: 'conv-researcher',
                activity: ChannelActivityItem(kind: 'tool', toolName: 'WebSearch'),
              ),
            ];
          },
        ),
      );
      await pumpFrames(tester, frames: 4);

      expect(pollCount, greaterThan(0));
      // Top capsule shows only the bot name without status subtitle ("在线" / "正在执行 ...").
      final topPill = byKey('chat-title-pill');
      expect(topPill, findsOneWidget);
      expect(find.descendant(of: topPill, matching: find.textContaining('在线')), findsNothing);
      expect(find.descendant(of: topPill, matching: find.textContaining('正在执行')), findsNothing);

      // Dynamic desktop-parity status row renders at the bottom of the thread above the composer.
      expect(byKey('bot-thinking-slot'), findsOneWidget);
      expect(byKey('bot-thinking-open'), findsOneWidget);
      expect(find.descendant(of: byKey('bot-thinking-slot'), matching: find.text('正在搜索网络')), findsOneWidget);
      expect(find.descendant(of: byKey('bot-thinking-slot'), matching: find.byType(BotAvatar)), findsOneWidget);
      expect(find.descendant(of: byKey('bot-thinking-slot'), matching: find.byType(ActivePulseRing)), findsNothing);
      final slotBottom = tester.getBottomLeft(byKey('bot-thinking-slot')).dy;
      final composerTop = tester.getTopLeft(byKey('chat-composer-surface')).dy;
      expect(slotBottom, lessThanOrEqualTo(composerTop + 16));
      expectGlassBudget(tester);

      // Tapping the status component navigates directly to the run log detail screen.
      await tapAndPump(tester, byKey('bot-thinking-open'), frames: 12);
      expect(find.byType(BotRunDetailScreen), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);

      // Fallback without runId opens BotDetailsScreen with Run Log expanded.
      final c2 = makeController();
      await pumpScreen(
        tester,
        c2,
        ChatScreen(
          conversationId: 'conv-researcher',
          draftStore: ChatDraftStore(),
          activityLoader: (_) async => const <ChannelActivityRun>[
            ChannelActivityRun(
              runId: '',
              botId: 'bot-researcher',
              status: 'running',
              channelId: 'conv-researcher',
              activity: ChannelActivityItem(kind: 'reasoning'),
            ),
          ],
        ),
      );
      await pumpFrames(tester, frames: 4);
      expect(find.descendant(of: byKey('bot-thinking-slot'), matching: find.text('正在思考')), findsOneWidget);
      await tapAndPump(tester, byKey('bot-thinking-open'), frames: 12);
      expect(find.byType(BotDetailsScreen), findsOneWidget);
      expect(byKey('bot-details-run-log-card'), findsOneWidget);
      expect(byKey('bot-details-run-run-export-pdf'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, c2);
    });
  });

  group('ChatComposer', () {
    testWidgets('drafts are saved and restored per channel', (tester) async {
      useViewport(tester);
      final controller = makeController();
      final drafts = ChatDraftStore();

      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-researcher', draftStore: drafts));
      await tester.enterText(_composerInput, '研究员的草稿');
      await tester.pump();
      expect(drafts.read('conv-researcher').text, '研究员的草稿');
      await disposeApp(tester, controller);

      final c2 = makeController();
      await pumpScreen(tester, c2, ChatScreen(conversationId: 'conv-engineer', draftStore: drafts));
      expect(_composerText(tester), isEmpty);
      await tester.enterText(_composerInput, '工程师的草稿');
      await tester.pump();
      expect(drafts.read('conv-engineer').text, '工程师的草稿');
      expect(drafts.read('conv-researcher').text, '研究员的草稿');
      await disposeApp(tester, c2);

      final c3 = makeController();
      await pumpScreen(tester, c3, ChatScreen(conversationId: 'conv-researcher', draftStore: drafts));
      expect(_composerText(tester), '研究员的草稿');
      // Sending clears only this channel's draft.
      await tapAndPump(tester, byKey('composer-send-btn'), frames: 60);
      expect(drafts.read('conv-researcher').isEmpty, isTrue);
      expect(drafts.read('conv-engineer').text, '工程师的草稿');
      expect(tester.takeException(), isNull);
      await disposeApp(tester, c3);
    });

    testWidgets('opening a composer sheet while scrolled up stays within the glass budget', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-researcher', draftStore: ChatDraftStore()));

      final scrollController = tester.widget<ListView>(byKey('chat-thread')).controller!;
      scrollController.jumpTo(320);
      await tester.pump();
      expect(byKey('chat-jump-bottom'), findsOneWidget);
      // The jump capsule shares the composer's backdrop group (no extra slot).
      expect(
        find.ancestor(of: byKey('chat-jump-bottom'), matching: find.byType(GlassSharedBackdrop)),
        findsOneWidget,
      );
      expectGlassBudget(tester);

      await tapAndPump(tester, byKey('composer-attach-btn'), frames: 10);
      expect(byKey('attach-photo'), findsOneWidget);
      expect(byKey('chat-jump-bottom'), findsOneWidget);
      expectGlassBudget(tester);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('plus button is contained inside the dialog box and hides mic when text is present', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-researcher', draftStore: ChatDraftStore()));

      // Requirement 5: `+` button is contained inside `chat-composer-surface`.
      expect(
        find.descendant(of: byKey('chat-composer-surface'), matching: byKey('composer-attach-btn')),
        findsOneWidget,
      );

      // Requirement 4: mic button visible when empty, hidden when text is entered, restored when cleared.
      expect(byKey('composer-mic-btn'), findsOneWidget);
      await tester.enterText(_composerInput, '你好');
      await tester.pump();
      expect(byKey('composer-mic-btn'), findsNothing);
      expect(byKey('composer-send-btn'), findsOneWidget);

      await tester.enterText(_composerInput, '');
      await tester.pump();
      expect(byKey('composer-mic-btn'), findsOneWidget);
      expect(byKey('composer-send-btn'), findsNothing);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('composer automatically adjusts position for virtual keyboard insets', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-researcher', draftStore: ChatDraftStore()));

      final restingBottom = tester.getBottomLeft(byKey('chat-composer-surface')).dy;

      // Simulate virtual keyboard opening (320 logical px high).
      tester.view.viewInsets = FakeViewPadding(
        bottom: 320 * tester.view.devicePixelRatio,
      );
      await tester.pump();

      final raisedBottom = tester.getBottomLeft(byKey('chat-composer-surface')).dy;
      expect(restingBottom - raisedBottom, greaterThanOrEqualTo(280));
      expect(raisedBottom, lessThanOrEqualTo(kIphoneProMax.height - 320));

      // Closing keyboard returns composer back down.
      tester.view.viewInsets = FakeViewPadding.zero;
      await tester.pump();
      final restoredBottom = tester.getBottomLeft(byKey('chat-composer-surface')).dy;
      expect(restoredBottom, closeTo(restingBottom, 1.0));

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('attachment menu connects to real cloud storage hooks and imports selected files', (tester) async {
      useViewport(tester);
      final controller = makeController();
      final hooks = ChatMediaHooks(
        isLive: true,
        pickPhotos: () async => <ComposerAttachment>[
          ComposerAttachment(
            id: 'p-1',
            name: 'IMG_2041.HEIC',
            kind: ComposerAttachmentKind.photo,
            mimeType: 'image/heic',
            byteSize: 2048,
            bytes: Uint8List.fromList(const <int>[1, 2, 3, 4]),
          ),
        ],
        listStorageConnections: () async => const <ComposerStorageConnection>[
          ComposerStorageConnection(
            connectionId: 'conn-drive-1',
            pluginKey: 'google-drive',
            pluginName: LocalizedText('Google 云端硬盘', 'Google Drive'),
            accountLabel: 'alice@acme.com',
            providerKind: 'google_drive',
            capabilities: ComposerStorageCapabilities(search: true, multiRoot: false),
          ),
        ],
        listStorageRoots: (_) async => const <StorageRootItem>[
          StorageRootItem(id: 'my-drive', name: 'My Drive'),
        ],
        listStorageEntries: (_, {rootId, parentId, cursor, query}) async => const StorageListPage(
          rootId: 'my-drive',
          parentId: '/',
          entries: <StorageEntryItem>[
            StorageEntryItem(
              id: 'file-q2',
              rootId: 'my-drive',
              name: 'Q2-Plan.pdf',
              isDir: false,
              mimeType: 'application/pdf',
              byteSize: 42000,
            ),
          ],
        ),
        importStorageFiles: (_, items, sourceLabel) async => StorageImportBatchOutcome(
          succeeded: <ComposerAttachment>[
            for (final it in items)
              ComposerAttachment(
                id: 'imp-${it.itemId}',
                name: it.name,
                kind: ComposerAttachmentKind.cloud,
                mimeType: 'application/pdf',
                byteSize: 42000,
                sha256: 'a' * 64,
                source: sourceLabel,
              ),
          ],
        ),
      );
      await pumpScreen(
        tester,
        controller,
        ChatScreen(conversationId: 'conv-researcher', draftStore: ChatDraftStore(), mediaHooks: hooks),
      );

      // Open `+` direct menu (NOT a bottom drawer sheet) and verify local pickers + real connected cloud storage drive.
      await tapAndPump(tester, byKey('composer-attach-btn'), frames: 10);
      expect(byKey('composer-attach-menu'), findsOneWidget);
      expect(byKey('liquid-glass-sheet'), findsNothing);
      for (final key in <String>['attach-photo', 'attach-camera', 'attach-file', 'attach-storage-conn-drive-1']) {
        expect(byKey(key), findsOneWidget, reason: key);
      }
      await tapAndPump(tester, byKey('attach-photo'), frames: 10);
      expect(byKey('attach-photo'), findsNothing);
      expect(find.text('IMG_2041.HEIC'), findsOneWidget);
      expect(byKey('composer-send-btn'), findsOneWidget);

      // Open `+` menu again and open the independent cloud drive modal (no drawer, no GroupedSection wrapper).
      await tapAndPump(tester, byKey('composer-attach-btn'), frames: 10);
      await tapAndPump(tester, byKey('attach-storage-conn-drive-1'), frames: 10);
      expect(byKey('composer-storage-modal'), findsOneWidget);
      expect(byKey('liquid-glass-sheet'), findsNothing);
      expect(
        find.descendant(of: byKey('composer-storage-modal'), matching: find.byType(GroupedSection)),
        findsNothing,
      );
      expect(byKey('storage-entry-file-q2'), findsOneWidget);
      await tapAndPump(tester, byKey('storage-entry-file-q2'), frames: 4);
      await tapAndPump(tester, byKey('storage-picker-confirm'), frames: 10);
      expect(byKey('composer-storage-modal'), findsNothing);
      expect(find.text('Q2-Plan.pdf'), findsOneWidget);
      expectGlassBudget(tester);

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('inline speech-to-text transcribes directly into text box and supports direct sending', (tester) async {
      useViewport(tester);
      final controller = makeController();
      var transcribeCalls = 0;
      final hooks = ChatMediaHooks(
        isLive: true,
        checkTranscriptionAvailable: () async => true,
        startVoiceRecording: () async {},
        readVoiceAmplitude: () async => 0.6,
        stopVoiceRecording: () async => RecordedVoiceAudio(
          bytes: Uint8List(128),
          mimeType: 'audio/wav',
          durationMs: 1200,
        ),
        cancelVoiceRecording: () async {},
        transcribeAudio: (audio, locale) async {
          transcribeCalls++;
          return transcribeCalls == 1 ? '帮我把报价发给财务确认' : '直接发送这条语音消息';
        },
      );
      await pumpScreen(
        tester,
        controller,
        ChatScreen(conversationId: 'conv-engineer', draftStore: ChatDraftStore(), mediaHooks: hooks),
      );

      // 1) Transcribe directly into text box (no extra insert confirmation step).
      expect(byKey('composer-mic-btn'), findsOneWidget);
      await tapAndPump(tester, byKey('composer-mic-btn'), frames: 6);
      expect(byKey('composer-voice-bar'), findsOneWidget);
      expect(byKey('composer-voice-to-text-btn'), findsOneWidget);
      expect(byKey('composer-voice-send-btn'), findsOneWidget);

      await tapAndPump(tester, byKey('composer-voice-to-text-btn'), frames: 6);
      expect(byKey('composer-voice-bar'), findsNothing);
      expect(_composerText(tester), '帮我把报价发给财务确认');
      // Text is now in the box -> mic button is hidden, send button is visible.
      expect(byKey('composer-mic-btn'), findsNothing);
      expect(byKey('composer-send-btn'), findsOneWidget);

      // Clear text to test direct-send voice button.
      await tester.enterText(_composerInput, '');
      await tester.pump();
      expect(byKey('composer-mic-btn'), findsOneWidget);

      // 2) Record and tap direct-send -> transcribes and sends immediately.
      final beforeCount = controller.messagesFor('conv-engineer').length;
      await tapAndPump(tester, byKey('composer-mic-btn'), frames: 6);
      await tapAndPump(tester, byKey('composer-voice-send-btn'), frames: 2);
      expect(byKey('composer-voice-bar'), findsNothing);
      expect(_composerText(tester), isEmpty);
      expect(controller.messagesFor('conv-engineer').length, beforeCount + 1);
      expect(controller.messagesFor('conv-engineer').last.text.zh, '直接发送这条语音消息');

      // Drain simulated stream cleanly.
      await pumpFrames(tester, frames: 60);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('SecretCredentialCard (process-secrets)', () {
    testWidgets('submitted secrets never reach drafts, the event log or messages', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final drafts = ChatDraftStore();
      ChatEventLog.instance.clear();
      await pumpScreen(tester, controller, ChatScreen(conversationId: 'conv-engineer', draftStore: drafts));

      const keyId = 'KEYID-7Q2-SECRET';
      const privateKey = '-----BEGIN PRIVATE KEY-----MIIEvTopSecret';
      final card = byKey('secrets-e6');
      await tester.scrollUntilVisible(card, 300, scrollable: find.byType(Scrollable).first);
      expect(byKey('secrets-notice'), findsOneWidget);

      // Missing a field blocks submission.
      await tester.enterText(byKey('secret-field-APP_STORE_CONNECT_KEY_ID'), keyId);
      await tester.pump();
      await tapAndPump(tester, byKey('secrets-submit'));
      expect(ChatEventLog.instance.lines.where((l) => l.contains('secrets.submitted')), isEmpty);

      await tester.enterText(byKey('secret-field-APP_STORE_CONNECT_PRIVATE_KEY'), privateKey);
      await tester.pump();
      await tapAndPump(tester, byKey('secrets-submit'));

      expect(find.text('已安全提交 2 项凭据'), findsOneWidget);
      expect(byKey('secret-field-APP_STORE_CONNECT_KEY_ID'), findsNothing);
      expect(ChatEventLog.instance.lines, contains('secrets.submitted:2'));
      expect(ChatEventLog.instance.lines.any((l) => l.contains('APP_STORE_CONNECT_PRIVATE_KEY')), isTrue);

      bool leaks(String s) => s.contains(keyId) || s.contains(privateKey) || s.contains('TopSecret');
      expect(ChatEventLog.instance.lines.where(leaks), isEmpty);
      expect(drafts.debugAllTexts.where(leaks), isEmpty);
      expect(ChatDraftStore.instance.debugAllTexts.where(leaks), isEmpty);
      expect(controller.messagesFor('conv-engineer').map((m) => '${m.text.zh}${m.text.en}').where(leaks), isEmpty);
      expect(_composerText(tester), isEmpty);
      expect(find.textContaining('TopSecret'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
      ChatEventLog.instance.clear();
    });
  });

  group('OutboxScreen', () {
    testWidgets('retry delivers one item; Flush All empties the outbox', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final outbox = OutboxStore.preview();
      addTearDown(outbox.dispose);
      await pumpScreen(tester, controller, OutboxScreen(store: outbox));

      expect(outbox.count, 3);
      final failed = outbox.items.firstWhere((i) => i.status == OutboxStatus.failed);
      expect(find.text('HTTP 503'), findsOneWidget);

      // Transport failure → stays failed with the error surfaced.
      outbox.transport = (_) async => false;
      await tapAndPump(tester, byKey('outbox-retry-${failed.clientId}'), frames: 2);
      expect(outbox.items.firstWhere((i) => i.clientId == failed.clientId).status, OutboxStatus.sending);
      expect(find.text('发送中…'), findsOneWidget);
      await pumpFrames(tester, frames: 8);
      expect(outbox.items.firstWhere((i) => i.clientId == failed.clientId).status, OutboxStatus.failed);

      // Transport succeeds → the item is delivered and removed.
      outbox.transport = (_) async => true;
      await tapAndPump(tester, byKey('outbox-retry-${failed.clientId}'), frames: 8);
      expect(outbox.items.any((i) => i.clientId == failed.clientId), isFalse);
      expect(outbox.deliveredClientIds, contains(failed.clientId));
      expect(byKey('outbox-item-${failed.clientId}'), findsNothing);
      expect(outbox.count, 2);

      await tapAndPump(tester, byKey('outbox-flush-all'), frames: 10);
      expect(outbox.count, 0);
      expect(byKey('outbox-flush-all'), findsNothing);
      expect(find.text('发件箱已清空，所有消息均已送达'), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });
  });

  group('MediaViewerScreen (11)', () {
    testWidgets('canvas tap toggles chrome; Ask Bot pops a ViewerReplyRequest', (tester) async {
      useViewport(tester);
      final controller = makeController();
      Object? popped;
      final items = MediaSamples.gallery();
      await pumpScreen(
        tester,
        controller,
        _Launcher(
          route: AppRoutes.mediaViewer,
          arguments: MediaViewerArgs(items: items, initialIndex: 2, channelId: 'conv-writer'),
          onResult: (r) => popped = r,
        ),
      );
      await tapAndPump(tester, byKey('launch'), frames: 10);
      expect(byKey('media-viewer-canvas'), findsOneWidget);
      expect(byKey('media-viewer-top-bar'), findsOneWidget);
      expect(byKey('media-viewer-bottom-bar'), findsOneWidget);
      expectGlassBudget(tester);

      // Single tap waits out the double-tap window before toggling.
      await tester.tapAt(const Offset(16, 480));
      await pumpFrames(tester, frames: 5);
      expect(byKey('media-viewer-top-bar'), findsNothing);
      expect(byKey('media-viewer-bottom-bar'), findsNothing);
      await tester.tapAt(const Offset(16, 480));
      await pumpFrames(tester, frames: 5);
      expect(byKey('media-viewer-top-bar'), findsOneWidget);

      await tapAndPump(tester, byKey('media-viewer-ask-bot'), frames: 10);
      expect(byKey('media-viewer-canvas'), findsNothing);
      expect(popped, isA<ViewerReplyRequest>());
      final reply = popped! as ViewerReplyRequest;
      expect(reply.title, items[2].title);
      expect(reply.excerpt, items[2].caption!.zh);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('DocumentViewerScreen (12)', () {
    final samples = <String, DocumentPreviewData Function(AppLocale)>{
      'PDF': DocumentSamples.vendorReportPdf,
      'DOCX': DocumentSamples.contractDocx,
      'XLSX': DocumentSamples.budgetXlsx,
      'PPTX': DocumentSamples.roadmapPptx,
      'JSON': DocumentSamples.ssoJson,
      'unsupported': DocumentSamples.unsupported,
    };
    for (final entry in samples.entries) {
      for (final brightness in <Brightness>[Brightness.light, Brightness.dark]) {
        testWidgets('renders ${entry.key} cleanly (${brightness.name})', (tester) async {
          useViewport(tester);
          final controller = makeController(brightness: brightness);
          final doc = entry.value(AppLocale.zh);
          await pumpScreen(tester, controller, DocumentViewerScreen(document: doc));
          expect(find.text(doc.kind.badge), findsWidgets);
          expect(find.text(doc.fileName), findsWidgets);
          expect(byKey('doc-viewer-ask-bot'), findsOneWidget);
          if (doc.kind == DocumentPreviewKind.unsupported) {
            expect(find.text('当前文件格式暂不支持内置预览，可保存或用其他应用打开。'), findsOneWidget);
          } else {
            expect(find.textContaining('暂不支持内置预览'), findsNothing);
          }
          expect(tester.takeException(), isNull);
          expectGlassBudget(tester);
          await disposeApp(tester, controller);
        });
      }
    }

    testWidgets('library entries resolve and Ask Bot pops the document reference', (tester) async {
      useViewport(tester);
      final controller = makeController();
      Object? popped;
      final entry = controller.library.firstWhere((e) => e.id == 'lib-vendor-pdf');
      await pumpScreen(
        tester,
        controller,
        _Launcher(route: AppRoutes.documentViewer, arguments: entry, onResult: (r) => popped = r),
      );
      await tapAndPump(tester, byKey('launch'), frames: 10);
      final doc = DocumentSamples.vendorReportPdf(AppLocale.zh);
      expect(find.text(doc.fileName), findsWidgets);
      await tapAndPump(tester, byKey('doc-viewer-ask-bot'), frames: 10);
      expect(popped, isA<ViewerReplyRequest>());
      expect((popped! as ViewerReplyRequest).title, doc.fileName);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });
}
