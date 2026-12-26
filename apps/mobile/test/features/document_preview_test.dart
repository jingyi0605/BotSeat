import 'dart:convert';
import 'dart:typed_data';

import 'package:archive/archive.dart';
import 'package:botseat_mobile/features/chat/chat_attachments.dart';
import 'package:botseat_mobile/features/chat/chat_screen.dart';
import 'package:botseat_mobile/features/outcomes/library_tab.dart';
import 'package:botseat_mobile/features/rich_media/document_decoder.dart';
import 'package:botseat_mobile/features/rich_media/document_viewer_screen.dart';
import 'package:botseat_mobile/features/rich_media/media_models.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

Uint8List _docx() {
  final archive = Archive()..addFile(ArchiveFile.string('word/document.xml', '''
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
  <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>统计</w:t></w:r></w:p>
  <w:p><w:r><w:t>Token </w:t></w:r><w:r><w:t>usage &amp; cost</w:t></w:r></w:p>
  <w:tbl><w:tr>
    <w:tc><w:p><w:r><w:t>Total</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>12345</w:t></w:r></w:p></w:tc>
  </w:tr></w:tbl>
</w:body></w:document>'''));
  return ZipEncoder().encodeBytes(archive);
}

class _Backend extends LiveBackendService {
  _Backend(AppController controller) : super(controller: controller);
  final requests = <String>[];

  @override
  Future<Uint8List?> fetchAssetBytes({required String cacheKey, required String apiPath}) async {
    requests.add(apiPath);
    return null;
  }
}

void main() {
  test('wide image and placeholder fit the captioned bubble on a 1080px, 420dpi phone', () {
    const available = (1080 / (420 / 160) - 2 * 18) * 0.82 - 2 * 4;
    for (final size in [null, const Size(1207, 475)]) {
      final row = planImageRows([size], available).single;
      expect(row.widths.single, lessThanOrEqualTo(available));
      expect(row.widths.single, closeTo(299.851, 0.001));
    }
  });

  test('Word preview preserves split runs, headings and table cells in order', () {
    final doc = decodeDocument(DocumentPreviewData(
      id: 'word',
      fileName: 'report.docx',
      kind: DocumentPreviewKind.docx,
      fileBytes: _docx(),
    ));
    expect(doc.pages.single.first.type, 'h1');
    expect(doc.pages.single[1].text, 'Token usage & cost');
    expect(doc.pages.single.last.rows.single, ['Total', '12345']);
  });

  test('CSV uses actual fields and preserves leading zeros', () {
    final doc = decodeDocument(DocumentPreviewData(
      id: 'csv',
      fileName: 'report.csv',
      kind: DocumentPreviewKind.spreadsheet,
      fileBytes: utf8.encode('Code,Name\r\n001,"A,B"'),
    ));
    expect(doc.sheets.single.rows.last, ['001', 'A,B']);
  });

  testWidgets('chat passes cached Word attachment through the real viewer route', (tester) async {
    useViewport(tester);
    final controller = makeController()..putAssetBytes('report', _docx());
    controller.applyMessages('conv-engineer', const [
      ChatMessage(
        id: 'msg',
        conversationId: 'conv-engineer',
        role: ChatRole.assistant,
        kind: ChatBlockKind.text,
        text: LocalizedText.same(''),
        data: {
          'attachments': [
            {'id': 'doc', 'name': '用量.docx', 'sha256': 'report'}
          ]
        },
      ),
    ]);
    await pumpScreen(tester, controller, const ChatScreen(conversationId: 'conv-engineer'));
    await tester.tap(byKey('file-attachment-card-doc'));
    await pumpFrames(tester);
    final viewer = tester.widget<DocumentViewerScreen>(find.byType(DocumentViewerScreen));
    expect(viewer.document!.fileBytes, same(controller.assetBytesFor('report')));
    expect(find.text('用量.docx'), findsOneWidget);
    await disposeApp(tester, controller);
  });

  testWidgets('library loads only on open and shows the excerpt when unavailable', (tester) async {
    useViewport(tester);
    final controller = makeController();
    final backend = _Backend(controller);
    LiveBackendService.attach(controller, backend);
    addTearDown(backend.dispose);
    const path = '/api/v0/outcomes/one/outputs/two/file';
    final entry = LiveBackendService.parseLibraryEntry({
      'id': 'report',
      'title': 'Daily report',
      'file': {'fileName': 'usage.docx'},
      'outputFileUrl': path,
      'searchSnippet': 'Original excerpt',
    }).copyWith(pinned: true);
    expect(entry.previewAsset, isNull);
    await pumpScreen(
        tester,
        controller,
        Builder(
            builder: (context) => GestureDetector(
                  onTap: () => openLibraryEntry(context, entry),
                  child: const Center(child: Text('open')),
                )));
    expect(backend.requests, isEmpty);
    await tapAndPump(tester, find.text('open'), frames: 10);
    expect(backend.requests, [path]);
    expect(find.text('Daily report'), findsOneWidget);
    expect(find.text('无法预览此文档'), findsOneWidget);
    expect(find.text('Original excerpt'), findsOneWidget);
    await disposeApp(tester, controller);
  });
}
