import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/models.dart';
import 'package:flutter/widgets.dart';

import 'media_models.dart';
import 'media_widgets.dart';

/// `/document-viewer` — unified document previewer (`12-document-viewer.html`)
/// supporting all 8 valid preview types (PDF, DOCX, XLSX, Markdown, JSON, Text,
/// Video, Audio) + PPTX (`Spec 018.1`) + graceful unsupported fallback.
class DocumentViewerScreen extends StatefulWidget {
  const DocumentViewerScreen({super.key, this.document, this.libraryEntry});

  final DocumentPreviewData? document;
  final LibraryEntry? libraryEntry;

  @override
  State<DocumentViewerScreen> createState() => _DocumentViewerScreenState();
}

class _DocumentViewerScreenState extends State<DocumentViewerScreen> {
  int _pageIndex = 0;
  int _sheetIndex = 0;
  bool _playing = false;
  String? _toast;

  DocumentPreviewData _resolve(AppLocale locale) {
    if (widget.document != null) return widget.document!;
    if (widget.libraryEntry != null) {
      return DocumentSamples.forLibraryEntry(widget.libraryEntry!, locale);
    }
    return DocumentSamples.vendorReportPdf(locale);
  }

  void _showToast(String msg) {
    setState(() => _toast = msg);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted && _toast == msg) setState(() => _toast = null);
    });
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final safe = MediaQuery.paddingOf(context);
    final doc = _resolve(s.locale);

    return GlassBudgetScope(
      child: ColoredBox(
        color: p.settingsBackground,
        child: Stack(
          children: <Widget>[
            Positioned.fill(
              child: ScrollEdgeFeather.underBars(
                context,
                hasBottomBar: true,
                child: ListView(
                  padding: EdgeInsets.fromLTRB(
                    16,
                    BotSeatMetrics.contentTop(safe) + 8,
                    16,
                    BotSeatMetrics.contentBottom(safe),
                  ),
                  children: <Widget>[
                    _buildBody(context, doc),
                  ],
                ),
              ),
            ),
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              child: FloatingTopCapsuleBar(
                leading: GlassIconCapsuleButton(
                  icon: BotSeatIcons.chevronLeft,
                  semanticLabel: s.back,
                  onPressed: () => Navigator.of(context).maybePop(),
                ),
                title: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Container(
                      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1.5),
                      decoration: BoxDecoration(color: doc.kind.badgeColor, borderRadius: BorderRadius.circular(4)),
                      child: Text(
                        doc.kind.badge,
                        style: const TextStyle(
                          inherit: false,
                          fontSize: 9.5,
                          fontWeight: FontWeight.w700,
                          color: Color(0xFFFFFFFF),
                        ),
                      ),
                    ),
                    const SizedBox(width: 6),
                    Flexible(
                      child: Text(
                        doc.fileName,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.pageTitle.copyWith(fontSize: 13.5),
                      ),
                    ),
                  ],
                ),
                trailing: <Widget>[
                  GlassIconCapsuleButton(
                    icon: BotSeatIcons.share,
                    semanticLabel: s.tr('转发', 'Forward'),
                    onPressed: () => _showToast(s.tr('已准备转发文档', 'Ready to forward')),
                  ),
                ],
              ),
            ),
            Positioned(
              left: 0,
              right: 0,
              bottom: 0,
              child: FloatingBottomCapsuleBar(
                children: <Widget>[
                  if (doc.kind.isPaginated && doc.pageCount > 1)
                    GlassCapsuleGroup(
                      children: <Widget>[
                        GlassIconCapsuleButton(
                          icon: BotSeatIcons.chevronLeft,
                          embedded: true,
                          semanticLabel: s.tr('上一页', 'Previous page'),
                          onPressed: _pageIndex > 0 ? () => setState(() => _pageIndex--) : null,
                        ),
                        Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 6),
                          child: Text(
                            '${_pageIndex + 1}/${doc.pageCount}',
                            style: theme.typography.caption.copyWith(color: p.text, fontWeight: FontWeight.w600),
                          ),
                        ),
                        GlassIconCapsuleButton(
                          icon: BotSeatIcons.chevronRight,
                          embedded: true,
                          semanticLabel: s.tr('下一页', 'Next page'),
                          onPressed: _pageIndex < doc.pageCount - 1 ? () => setState(() => _pageIndex++) : null,
                        ),
                      ],
                    )
                  else
                    GlassIconCapsuleButton(
                      icon: BotSeatIcons.download,
                      semanticLabel: s.tr('保存到资料库', 'Save to library'),
                      onPressed: () => _showToast(s.tr('已保存到资料库', 'Saved to Library')),
                    ),
                  const Spacer(),
                  GlassTextCapsuleButton(
                    key: const ValueKey<String>('doc-viewer-ask-bot'),
                    leadingIcon: BotSeatIcons.message,
                    label: s.tr('针对此文档追问', 'Ask Bot'),
                    onPressed: () => Navigator.of(context).pop(
                      ViewerReplyRequest(title: doc.fileName, excerpt: '${doc.kind.badge} · ${doc.fileName}'),
                    ),
                  ),
                ],
              ),
            ),
            if (_toast != null)
              Positioned(
                top: safe.top + 64,
                left: 24,
                right: 24,
                child: Center(
                  child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
                    decoration: BoxDecoration(color: p.primary, borderRadius: BorderRadius.circular(18)),
                    child: Text(_toast!, style: theme.typography.caption.copyWith(color: p.onPrimary)),
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildBody(BuildContext context, DocumentPreviewData doc) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    switch (doc.kind) {
      case DocumentPreviewKind.pdf:
        final page = doc.pages.isEmpty ? const <DocBlock>[] : doc.pages[_pageIndex.clamp(0, doc.pages.length - 1)];
        return _PaperCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              for (final block in page) ...<Widget>[
                _buildPdfBlock(context, block),
                const SizedBox(height: 10),
              ],
            ],
          ),
        );

      case DocumentPreviewKind.docx:
        return _PaperCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              if (doc.docxTitle != null) ...<Widget>[
                Text(doc.docxTitle!, style: theme.typography.pageTitle.copyWith(fontSize: 18)),
                const SizedBox(height: 12),
              ],
              for (final sec in doc.docxSections) ...<Widget>[
                Text(sec.heading, style: theme.typography.rowTitle),
                const SizedBox(height: 6),
                for (final para in sec.paragraphs) ...<Widget>[
                  Text(para, style: theme.typography.body),
                  const SizedBox(height: 6),
                ],
                if (sec.inserted != null)
                  Container(
                    padding: const EdgeInsets.all(8),
                    margin: const EdgeInsets.only(bottom: 8),
                    decoration: BoxDecoration(
                      color: p.status(StatusTone.success).background,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    child: Text('+ ${sec.inserted!}', style: theme.typography.caption.copyWith(color: p.status(StatusTone.success).foreground)),
                  ),
                const SizedBox(height: 8),
              ],
            ],
          ),
        );

      case DocumentPreviewKind.spreadsheet:
        final sheet = doc.sheets.isEmpty ? null : doc.sheets[_sheetIndex.clamp(0, doc.sheets.length - 1)];
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            if (doc.sheets.length > 1) ...<Widget>[
              SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: Row(
                  children: <Widget>[
                    for (var i = 0; i < doc.sheets.length; i++) ...<Widget>[
                      ChipPill(
                        label: doc.sheets[i].name,
                        selected: i == _sheetIndex,
                        onTap: () => setState(() => _sheetIndex = i),
                      ),
                      const SizedBox(width: 8),
                    ],
                  ],
                ),
              ),
              const SizedBox(height: 10),
            ],
            if (sheet != null)
              _PaperCard(
                padding: EdgeInsets.zero,
                child: SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      for (var r = 0; r < sheet.rows.length; r++)
                        Container(
                          color: r == 0 ? p.surface : null,
                          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
                          child: Row(
                            children: <Widget>[
                              for (final cell in sheet.rows[r])
                                SizedBox(
                                  width: 112,
                                  child: Text(
                                    cell,
                                    style: r == 0
                                        ? theme.typography.caption.copyWith(fontWeight: FontWeight.w700, color: p.text)
                                        : theme.typography.caption.copyWith(color: p.text),
                                    maxLines: 2,
                                    overflow: TextOverflow.ellipsis,
                                  ),
                                ),
                            ],
                          ),
                        ),
                    ],
                  ),
                ),
              ),
          ],
        );

      case DocumentPreviewKind.pptx:
        final slide = doc.slides.isEmpty ? null : doc.slides[_pageIndex.clamp(0, doc.slides.length - 1)];
        if (slide == null) return const SizedBox.shrink();
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            AspectRatio(
              aspectRatio: 16 / 10,
              child: Container(
                padding: const EdgeInsets.all(20),
                decoration: BoxDecoration(
                  color: slide.accent,
                  borderRadius: BorderRadius.circular(16),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      slide.title,
                      style: const TextStyle(
                        inherit: false,
                        fontSize: 18,
                        fontWeight: FontWeight.w700,
                        color: Color(0xFFFFFFFF),
                      ),
                    ),
                    const SizedBox(height: 12),
                    for (final b in slide.bullets)
                      Padding(
                        padding: const EdgeInsets.only(bottom: 6),
                        child: Text(
                          '• $b',
                          style: const TextStyle(inherit: false, fontSize: 13.5, color: Color(0xE6FFFFFF), height: 1.4),
                        ),
                      ),
                  ],
                ),
              ),
            ),
            if (slide.notes.isNotEmpty) ...<Widget>[
              const SizedBox(height: 12),
              _PaperCard(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(s.tr('演讲者备注', 'Speaker Notes'), style: theme.typography.caption),
                    const SizedBox(height: 4),
                    Text(slide.notes, style: theme.typography.body),
                  ],
                ),
              ),
            ],
          ],
        );

      case DocumentPreviewKind.markdown:
      case DocumentPreviewKind.json:
      case DocumentPreviewKind.text:
        return _PaperCard(
          child: Text(
            doc.text,
            style: doc.kind == DocumentPreviewKind.json
                ? theme.typography.caption.copyWith(fontFamily: 'monospace', color: p.text, height: 1.5)
                : theme.typography.body.copyWith(height: 1.55),
          ),
        );

      case DocumentPreviewKind.video:
        return _PaperCard(
          child: Column(
            children: <Widget>[
              AspectRatio(
                aspectRatio: 16 / 9,
                child: Stack(
                  alignment: Alignment.center,
                  children: <Widget>[
                    MediaArtwork(
                      item: MediaItem(
                        id: doc.id,
                        title: doc.fileName,
                        colors: const <Color>[Color(0xFF1F2A44), Color(0xFF3E638D)],
                        kind: MediaItemKind.video,
                      ),
                      borderRadius: BorderRadius.circular(12),
                    ),
                    GestureDetector(
                      onTap: () => setState(() => _playing = !_playing),
                      child: Container(
                        width: 54,
                        height: 54,
                        decoration: const BoxDecoration(color: Color(0xA6000000), shape: BoxShape.circle),
                        child: Icon(_playing ? BotSeatIcons.pause : BotSeatIcons.play, size: 26, color: const Color(0xFFFFFFFF)),
                      ),
                    ),
                  ],
                ),
              ),
              const SizedBox(height: 10),
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: <Widget>[
                  Text(doc.fileName, style: theme.typography.rowTitle),
                  Text(formatDuration(doc.duration ?? const Duration(seconds: 94)), style: theme.typography.caption),
                ],
              ),
            ],
          ),
        );

      case DocumentPreviewKind.audio:
        return _PaperCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Row(
                children: <Widget>[
                  GestureDetector(
                    onTap: () => setState(() => _playing = !_playing),
                    child: Container(
                      width: 44,
                      height: 44,
                      decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                      child: Icon(_playing ? BotSeatIcons.pause : BotSeatIcons.play, size: 22, color: p.onPrimary),
                    ),
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Text(doc.fileName, style: theme.typography.rowTitle),
                        Text(formatDuration(doc.duration ?? const Duration(minutes: 2, seconds: 15)), style: theme.typography.caption),
                      ],
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 14),
              SizedBox(
                height: 36,
                child: CustomPaint(
                  painter: WaveformPainter(color: p.primary, dimColor: p.hairline, progress: _playing ? 0.45 : 0.15),
                  child: const SizedBox.expand(),
                ),
              ),
            ],
          ),
        );

      case DocumentPreviewKind.unsupported:
        return _PaperCard(
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 28),
            child: Column(
              children: <Widget>[
                const FileTypeIcon(kind: DocumentPreviewKind.unsupported, width: 46, height: 56),
                const SizedBox(height: 14),
                Text(doc.fileName, style: theme.typography.rowTitle),
                const SizedBox(height: 6),
                Text(
                  s.tr('当前文件格式暂不支持内置预览，可保存或用其他应用打开。', 'In-app preview is not available for this file format.'),
                  style: theme.typography.caption,
                  textAlign: TextAlign.center,
                ),
              ],
            ),
          ),
        );
    }
  }

  Widget _buildPdfBlock(BuildContext context, DocBlock block) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    switch (block.type) {
      case 'h1':
        return Text(block.text, style: theme.typography.pageTitle.copyWith(fontSize: 19));
      case 'h2':
        return Text(block.text, style: theme.typography.rowTitle.copyWith(fontSize: 15.5));
      case 'sub':
        return Text(block.text, style: theme.typography.caption);
      case 'link':
        return Text(block.text, style: theme.typography.body.copyWith(color: p.link));
      case 'table':
        return Column(
          children: <Widget>[
            for (var i = 0; i < block.rows.length; i++)
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 7),
                decoration: BoxDecoration(
                  color: i == 0
                      ? p.surface
                      : (i == block.highlightRow ? p.status(StatusTone.pendingApproval).background : null),
                  border: Border(bottom: BorderSide(color: p.hairline, width: 0.5)),
                ),
                child: Row(
                  children: <Widget>[
                    for (final cell in block.rows[i])
                      Expanded(
                        child: Text(
                          cell,
                          style: i == 0
                              ? theme.typography.caption.copyWith(fontWeight: FontWeight.w700, color: p.text)
                              : theme.typography.caption.copyWith(color: p.text),
                        ),
                      ),
                  ],
                ),
              ),
          ],
        );
      case 'chart':
        final maxVal = block.bars.fold<double>(1, (a, b) => b.value > a ? b.value : a);
        return Column(
          children: <Widget>[
            for (final bar in block.bars)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Row(
                  children: <Widget>[
                    SizedBox(width: 72, child: Text(bar.label, style: theme.typography.caption)),
                    Expanded(
                      child: Container(
                        height: 12,
                        alignment: Alignment.centerLeft,
                        decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(6)),
                        child: FractionallySizedBox(
                          widthFactor: (bar.value / maxVal).clamp(0.05, 1.0),
                          child: Container(
                            decoration: BoxDecoration(
                              color: bar.color ?? p.primary,
                              borderRadius: BorderRadius.circular(6),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
          ],
        );
      default:
        return Text(block.text, style: theme.typography.body.copyWith(height: 1.55));
    }
  }
}

class _PaperCard extends StatelessWidget {
  const _PaperCard({required this.child, this.padding = const EdgeInsets.all(16)});

  final Widget child;
  final EdgeInsets padding;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Container(
      padding: padding,
      decoration: BoxDecoration(
        color: p.settingsSurface,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: p.settingsBorder, width: 0.5),
      ),
      child: child,
    );
  }
}
