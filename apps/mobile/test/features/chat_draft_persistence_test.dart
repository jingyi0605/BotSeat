import 'dart:async';
import 'dart:typed_data';

import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/chat/chat_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

Finder get _composerInput =>
    find.descendant(of: byKey('composer-text-input'), matching: find.byType(EditableText));

String _composerText(WidgetTester tester) =>
    tester.widget<EditableText>(_composerInput).controller.text;

/// In-memory stand-in for Rust Core's per-space encrypted SQLite `drafts` table.
class _FakePartitionedDraftDb {
  final Map<String, Map<String, ChatDraft>> _bySpace = <String, Map<String, ChatDraft>>{};
  String activePartition = 'space-personal';

  ChatDraftPersistence persistenceForStore() => ChatDraftPersistence(
        load: (channelId) async => _bySpace[activePartition]?[channelId],
        save: (channelId, draft) async {
          final bucket = _bySpace.putIfAbsent(activePartition, () => <String, ChatDraft>{});
          if (draft.isEmpty) {
            bucket.remove(channelId);
          } else {
            bucket[channelId] = draft;
          }
        },
      );
}

void main() {
  group('Mobile ChatDraftStore & ChatScreen persistence', () {
    testWidgets('persists per-bot text and quoted reply across app exit and cold restart', (tester) async {
      useViewport(tester);
      final db = _FakePartitionedDraftDb();

      // Session 1: write drafts for two distinct bots (Researcher and Engineer).
      final session1Drafts = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: db.persistenceForStore(),
      );
      await session1Drafts.setActiveScope('space-personal');

      final c1 = makeController();
      await pumpScreen(
        tester,
        c1,
        ChatScreen(conversationId: 'conv-researcher', draftStore: session1Drafts),
      );
      await tester.enterText(_composerInput, 'Researcher persistent draft');
      await tester.pump();
      session1Drafts.save(
        'conv-researcher',
        const ChatDraft(
          text: 'Researcher persistent draft',
          quote: QuotedReply(messageId: 'm1', author: 'Researcher', excerpt: 'Earlier summary'),
        ),
        immediate: true,
      );
      await session1Drafts.flush();
      await disposeApp(tester, c1);

      final c2 = makeController();
      await pumpScreen(
        tester,
        c2,
        ChatScreen(conversationId: 'conv-engineer', draftStore: session1Drafts),
      );
      expect(_composerText(tester), isEmpty);
      await tester.enterText(_composerInput, 'Engineer persistent draft');
      await tester.pump();
      await session1Drafts.flush();
      await disposeApp(tester, c2);

      // Session 2: brand new ChatDraftStore simulating full app termination and relaunch.
      final session2Drafts = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: db.persistenceForStore(),
      );
      await session2Drafts.setActiveScope('space-personal');

      final c3 = makeController();
      await pumpScreen(
        tester,
        c3,
        ChatScreen(conversationId: 'conv-researcher', draftStore: session2Drafts),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));
      expect(_composerText(tester), 'Researcher persistent draft');
      expect(find.textContaining('Earlier summary'), findsOneWidget);
      await disposeApp(tester, c3);

      final c4 = makeController();
      await pumpScreen(
        tester,
        c4,
        ChatScreen(conversationId: 'conv-engineer', draftStore: session2Drafts),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));
      expect(_composerText(tester), 'Engineer persistent draft');

      // Sending clears only Engineer's persisted draft; Researcher's draft survives.
      await tapAndPump(tester, byKey('composer-send-btn'), frames: 60);
      await session2Drafts.flush();
      await disposeApp(tester, c4);

      // Session 3: relaunch again and confirm Engineer is empty while Researcher still exists.
      final session3Drafts = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: db.persistenceForStore(),
      );
      await session3Drafts.setActiveScope('space-personal');
      expect((await session3Drafts.hydrate('conv-engineer')).isEmpty, isTrue);
      expect((await session3Drafts.hydrate('conv-researcher')).text, 'Researcher persistent draft');
    });

    test('flushes pending debounced writes before space switch and isolates drafts across spaces', () async {
      final db = _FakePartitionedDraftDb();
      final store = ChatDraftStore(
        saveDebounce: const Duration(seconds: 5),
        persistence: db.persistenceForStore(),
      );
      await store.setActiveScope('space-personal');
      store.save('conv-shared-id', const ChatDraft(text: 'Personal space draft'));

      // Switch to enterprise space: must flush personal draft into personal partition first.
      await store.setActiveScope('space-enterprise');
      db.activePartition = 'space-enterprise';
      expect(store.read('conv-shared-id').isEmpty, isTrue);

      store.save('conv-shared-id', const ChatDraft(text: 'Enterprise space draft'));
      await store.flush();

      // Switch back to personal space and verify both partitions remained completely isolated.
      db.activePartition = 'space-personal';
      await store.setActiveScope('space-personal');
      expect(store.read('conv-shared-id').text, 'Personal space draft');

      // Cold restart into each space reads back its own persisted draft.
      final fresh = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: db.persistenceForStore(),
      );
      db.activePartition = 'space-personal';
      await fresh.setActiveScope('space-personal');
      expect((await fresh.hydrate('conv-shared-id')).text, 'Personal space draft');

      db.activePartition = 'space-enterprise';
      await fresh.setActiveScope('space-enterprise');
      expect((await fresh.hydrate('conv-shared-id')).text, 'Enterprise space draft');
    });

    test('stale async hydration never overwrites newer local typing', () async {
      final completer = Completer<ChatDraft?>();
      final store = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: ChatDraftPersistence(
          load: (_) => completer.future,
          save: (_, __) async {},
        ),
      );

      final hydrateFuture = store.hydrate('conv-researcher');
      // User starts typing before disk load finishes.
      store.save('conv-researcher', const ChatDraft(text: 'Fresh user input'));
      completer.complete(const ChatDraft(text: 'Older persisted draft'));
      await hydrateFuture;

      expect(store.read('conv-researcher').text, 'Fresh user input');
    });

    testWidgets('persists per-bot draft attachments across app exit and cold restart', (tester) async {
      useViewport(tester);
      final db = _FakePartitionedDraftDb();

      final localPdf = ComposerAttachment(
        id: 'att-local-1',
        name: 'spec-review.pdf',
        kind: ComposerAttachmentKind.file,
        mimeType: 'application/pdf',
        byteSize: 8,
        bytes: Uint8List.fromList(<int>[0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x37]),
        sizeLabel: '8 B',
      );
      const cloudDoc = ComposerAttachment(
        id: 'att-cloud-1',
        name: 'roadmap.docx',
        kind: ComposerAttachmentKind.cloud,
        mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
        byteSize: 2048,
        sha256: 'sha256-roadmap-doc',
        sizeLabel: '2.0 KB',
        source: 'Cloud Drive',
      );

      final hooks = ChatMediaHooks(
        pickFiles: () async => <ComposerAttachment>[localPdf, cloudDoc],
      );

      // Session 1: attach files to Researcher only, leave Engineer without attachments.
      final session1Drafts = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: db.persistenceForStore(),
      );
      await session1Drafts.setActiveScope('space-personal');

      final c1 = makeController();
      await pumpScreen(
        tester,
        c1,
        ChatScreen(
          conversationId: 'conv-researcher',
          draftStore: session1Drafts,
          mediaHooks: hooks,
        ),
      );
      await tapAndPump(tester, byKey('composer-attach-btn'));
      await tapAndPump(tester, byKey('attach-file'));
      expect(find.text('spec-review.pdf'), findsOneWidget);
      expect(find.text('roadmap.docx'), findsOneWidget);
      await session1Drafts.flush();
      await disposeApp(tester, c1);

      // Session 2: cold restart with a fresh ChatDraftStore instance.
      final session2Drafts = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: db.persistenceForStore(),
      );
      await session2Drafts.setActiveScope('space-personal');

      // Engineer has no leaked attachments.
      final c2 = makeController();
      await pumpScreen(
        tester,
        c2,
        ChatScreen(
          conversationId: 'conv-engineer',
          draftStore: session2Drafts,
          mediaHooks: hooks,
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));
      expect(find.text('spec-review.pdf'), findsNothing);
      await disposeApp(tester, c2);

      // Researcher restores both local and cloud attachments after restart.
      final c3 = makeController();
      await pumpScreen(
        tester,
        c3,
        ChatScreen(
          conversationId: 'conv-researcher',
          draftStore: session2Drafts,
          mediaHooks: hooks,
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));
      expect(find.text('spec-review.pdf'), findsOneWidget);
      expect(find.text('roadmap.docx'), findsOneWidget);

      // Sending clears the persisted draft attachments.
      await tapAndPump(tester, byKey('composer-send-btn'), frames: 60);
      await session2Drafts.flush();
      await disposeApp(tester, c3);

      // Session 3: verify attachments remain cleared after next restart.
      final session3Drafts = ChatDraftStore(
        saveDebounce: Duration.zero,
        persistence: db.persistenceForStore(),
      );
      await session3Drafts.setActiveScope('space-personal');
      expect((await session3Drafts.hydrate('conv-researcher')).isEmpty, isTrue);
    });
  });
}
