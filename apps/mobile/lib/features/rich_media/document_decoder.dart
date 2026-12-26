import 'dart:convert';
import 'dart:typed_data';

import 'package:archive/archive.dart';
import 'package:csv/csv.dart';
import 'package:xml/xml.dart';

import 'media_models.dart';

/// Read local file contents without following external Office relationships.
DocumentPreviewData decodeDocument(DocumentPreviewData file) {
  final bytes = file.fileBytes!;
  final ext = file.fileExtension ?? file.fileName.split('.').last.toLowerCase();
  final pages = <List<DocBlock>>[];
  final sheets = <SheetData>[];
  final slides = <SlideData>[];
  var text = '';

  switch (file.kind) {
    case DocumentPreviewKind.docx:
      pages.add(_wordBlocks(_OfficeFile(bytes).xml('word/document.xml')));
    case DocumentPreviewKind.spreadsheet:
      if (ext == 'csv' || ext == 'tsv') {
        final csv = CsvToListConverter(
          fieldDelimiter: ext == 'tsv' ? '\t' : ',',
          eol: '\n',
          shouldParseNumbers: false,
        );
        final rows = csv.convert<String>(utf8.decode(bytes).replaceAll('\r\n', '\n'));
        sheets.add(SheetData(name: file.fileName, rows: rows));
      } else {
        sheets.addAll(_workbook(_OfficeFile(bytes)));
      }
    case DocumentPreviewKind.pptx:
      final office = _OfficeFile(bytes);
      for (final slide in office.parts('ppt/presentation.xml', 'sldId')) {
        final lines = slide.xml.all('p').map(_runText).where((line) => line.isNotEmpty).toList();
        slides.add(SlideData(title: lines.firstOrNull ?? '', bullets: lines.skip(1).toList()));
      }
    case DocumentPreviewKind.markdown:
    case DocumentPreviewKind.text:
    case DocumentPreviewKind.json:
      text = utf8.decode(bytes);
    default:
      throw const FormatException('Unsupported document');
  }

  final result = DocumentPreviewData(
    id: file.id,
    fileName: file.fileName,
    kind: file.kind,
    pages: pages,
    sheets: sheets,
    slides: slides,
    text: text,
  );
  if (result.searchableText.trim().isEmpty) {
    throw const FormatException('No readable content');
  }
  return result;
}

extension on XmlNode {
  Iterable<XmlElement> all(String name) => findAllElements(name, namespace: '*');
}

class _OfficeFile {
  _OfficeFile(Uint8List bytes) : archive = ZipDecoder().decodeBytes(bytes);

  final Archive archive;
  // Bound expanded XML on mobile. Embedded images and fonts stay compressed.
  int _remaining = 16 * 1024 * 1024;

  XmlDocument xml(String path) {
    final file = archive.findFile(path);
    if (file == null || file.size > _remaining) {
      throw const FormatException('Missing or oversized Office content');
    }
    _remaining -= file.size;
    return XmlDocument.parse(utf8.decode(file.content));
  }

  // Follow workbook/presentation order, which can differ from ZIP entry order.
  Iterable<({XmlElement entry, XmlDocument xml})> parts(String path, String tag) sync* {
    final base = Uri(path: '/$path');
    final rels = xml(base.resolve('_rels/${base.pathSegments.last}.rels').path.substring(1));
    final targets = {
      for (final rel in rels.all('Relationship'))
        if (rel.getAttribute('TargetMode') != 'External') rel.getAttribute('Id'): rel.getAttribute('Target'),
    };
    for (final entry in xml(path).all(tag)) {
      final target = targets[entry.getAttribute('r:id')];
      if (target != null) {
        yield (entry: entry, xml: xml(base.resolve(target).path.substring(1)));
      }
    }
  }
}

String _runText(XmlElement paragraph) {
  final line = StringBuffer();
  for (final run in paragraph.descendantElements) {
    switch (run.name.local) {
      case 't':
        line.write(run.innerText);
      case 'br':
      case 'cr':
        line.writeln();
      case 'tab':
        line.write('\t');
    }
  }
  return line.toString().trim();
}

List<DocBlock> _wordBlocks(XmlDocument doc) {
  final blocks = <DocBlock>[];
  for (final node in doc.all('body').first.childElements) {
    if (node.name.local == 'tbl') {
      final rows = [
        for (final row in node.findElements('tr', namespace: '*'))
          [
            for (final cell in row.findElements('tc', namespace: '*')) cell.all('p').map(_runText).join('\n'),
          ],
      ];
      blocks.add(DocBlock.table(rows));
    } else if (node.name.local == 'p') {
      final text = _runText(node);
      if (text.isEmpty) continue;
      final style = node.all('pStyle').firstOrNull?.getAttribute('w:val')?.toLowerCase() ?? '';
      blocks.add(switch (style) {
        'title' || 'heading1' => DocBlock.title(text),
        _ when style.startsWith('heading') => DocBlock.heading(text),
        _ => DocBlock.paragraph(text),
      });
    }
  }
  return blocks;
}

Iterable<SheetData> _workbook(_OfficeFile office) sync* {
  const strings = 'xl/sharedStrings.xml';
  final shared = office.archive.findFile(strings) == null
      ? const <String>[]
      : office.xml(strings).all('si').map((s) => s.innerText).toList();
  for (final sheet in office.parts('xl/workbook.xml', 'sheet')) {
    final rows = <List<String>>[];
    for (final row in sheet.xml.all('row')) {
      final values = <String>[];
      for (final cell in row.all('c')) {
        // Sparse rows omit empty columns. Keep the following values aligned.
        var column = 0;
        for (final letter in (cell.getAttribute('r') ?? '').codeUnits) {
          if (letter < 65 || letter > 90) break;
          column = column * 26 + letter - 64;
          if (column > 16384) throw const FormatException('Invalid column');
        }
        while (values.length + 1 < column) {
          values.add('');
        }
        final value = cell.all('v').firstOrNull?.innerText ?? '';
        values.add(switch (cell.getAttribute('t')) {
          's' => shared[int.parse(value)],
          'inlineStr' => cell.all('t').map((t) => t.innerText).join(),
          'b' => value == '1' ? 'TRUE' : 'FALSE',
          _ => value,
        });
      }
      if (values.isNotEmpty) rows.add(values);
    }
    yield SheetData(name: sheet.entry.getAttribute('name') ?? '', rows: rows);
  }
}
