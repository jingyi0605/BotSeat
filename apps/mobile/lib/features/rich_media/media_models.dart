import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import '../../l10n/app_strings.dart';
import '../../state/models.dart';

enum MediaItemKind { image, video }

/// One item in the full-screen media gallery. Pixels are generated from
/// [colors] in preview mode; live mode resolves `GET assets/{sha256}`.
@immutable
class MediaItem {
  const MediaItem({
    required this.id,
    required this.title,
    required this.colors,
    this.kind = MediaItemKind.image,
    this.caption,
    this.source,
    this.timeLabel,
    this.dimensions,
    this.duration,
    this.sha256,
    this.imageBytes,
  });

  final String id;
  final String title;
  final List<Color> colors;
  final MediaItemKind kind;
  final LocalizedText? caption;

  /// Source bot / author name ("写作").
  final LocalizedText? source;
  final LocalizedText? timeLabel;
  final String? dimensions;
  final Duration? duration;
  final String? sha256;
  final Uint8List? imageBytes;

  bool get isVideo => kind == MediaItemKind.video;
}

/// Arguments for `/media-viewer`.
@immutable
class MediaViewerArgs {
  const MediaViewerArgs({required this.items, this.initialIndex = 0, this.channelId});

  final List<MediaItem> items;
  final int initialIndex;
  final String? channelId;
}

/// Result popped by the media / document viewers when the user asks the bot
/// about (quotes) the item in chat.
@immutable
class ViewerReplyRequest {
  const ViewerReplyRequest({required this.title, required this.excerpt});

  final String title;
  final String excerpt;
}

/// 8 valid preview types (原版 `DocumentPreview.kt`) + PPTX (`Spec 018.1`),
/// plus [unsupported] — the non-previewable fallback (`None`).
enum DocumentPreviewKind { pdf, docx, spreadsheet, markdown, json, text, video, audio, pptx, unsupported }

extension DocumentPreviewKindX on DocumentPreviewKind {
  String get badge {
    switch (this) {
      case DocumentPreviewKind.pdf:
        return 'PDF';
      case DocumentPreviewKind.docx:
        return 'DOCX';
      case DocumentPreviewKind.spreadsheet:
        return 'XLSX';
      case DocumentPreviewKind.markdown:
        return 'MD';
      case DocumentPreviewKind.json:
        return 'JSON';
      case DocumentPreviewKind.text:
        return 'TXT';
      case DocumentPreviewKind.video:
        return 'MP4';
      case DocumentPreviewKind.audio:
        return 'M4A';
      case DocumentPreviewKind.pptx:
        return 'PPTX';
      case DocumentPreviewKind.unsupported:
        return 'FILE';
    }
  }

  Color get badgeColor {
    switch (this) {
      case DocumentPreviewKind.pdf:
        return const Color(0xFFD94A3A);
      case DocumentPreviewKind.docx:
        return const Color(0xFF2B66D9);
      case DocumentPreviewKind.spreadsheet:
        return const Color(0xFF1E8A4C);
      case DocumentPreviewKind.pptx:
        return const Color(0xFFD9692B);
      case DocumentPreviewKind.markdown:
      case DocumentPreviewKind.text:
        return const Color(0xFF5E5E66);
      case DocumentPreviewKind.json:
        return const Color(0xFF7B4FD1);
      case DocumentPreviewKind.video:
      case DocumentPreviewKind.audio:
        return const Color(0xFF0E6DD2);
      case DocumentPreviewKind.unsupported:
        return const Color(0xFF8E8E93);
    }
  }

  bool get isPaginated => this == DocumentPreviewKind.pdf || this == DocumentPreviewKind.pptx;

  /// Resolves a preview kind from a file name (extension based).
  static DocumentPreviewKind fromFileName(String name) {
    final dot = name.lastIndexOf('.');
    return fromExtension(dot < 0 ? '' : name.substring(dot + 1));
  }

  static DocumentPreviewKind fromExtension(String extension) {
    switch (extension.toLowerCase()) {
      case 'pdf':
        return DocumentPreviewKind.pdf;
      case 'docx':
      case 'doc':
        return DocumentPreviewKind.docx;
      case 'xlsx':
      case 'xls':
      case 'csv':
      case 'tsv':
        return DocumentPreviewKind.spreadsheet;
      case 'md':
      case 'markdown':
        return DocumentPreviewKind.markdown;
      case 'json':
        return DocumentPreviewKind.json;
      case 'txt':
      case 'log':
        return DocumentPreviewKind.text;
      case 'mp4':
      case 'mov':
        return DocumentPreviewKind.video;
      case 'm4a':
      case 'mp3':
      case 'wav':
        return DocumentPreviewKind.audio;
      case 'pptx':
      case 'ppt':
        return DocumentPreviewKind.pptx;
      default:
        return DocumentPreviewKind.unsupported;
    }
  }

  static DocumentPreviewKind fromLibrary(LibraryKind kind) {
    switch (kind) {
      case LibraryKind.pdf:
        return DocumentPreviewKind.pdf;
      case LibraryKind.xlsx:
        return DocumentPreviewKind.spreadsheet;
      case LibraryKind.pptx:
        return DocumentPreviewKind.pptx;
      case LibraryKind.note:
        return DocumentPreviewKind.markdown;
      case LibraryKind.video:
        return DocumentPreviewKind.video;
      case LibraryKind.docx:
        return DocumentPreviewKind.docx;
      case LibraryKind.json:
        return DocumentPreviewKind.json;
      case LibraryKind.image:
        return DocumentPreviewKind.unsupported;
    }
  }
}

/// A block on a paginated PDF page.
@immutable
class DocBlock {
  const DocBlock.heading(this.text) : type = 'h2', rows = const <List<String>>[], highlightRow = -1, bars = const <DocBar>[];
  const DocBlock.title(this.text) : type = 'h1', rows = const <List<String>>[], highlightRow = -1, bars = const <DocBar>[];
  const DocBlock.subtitle(this.text) : type = 'sub', rows = const <List<String>>[], highlightRow = -1, bars = const <DocBar>[];
  const DocBlock.paragraph(this.text) : type = 'p', rows = const <List<String>>[], highlightRow = -1, bars = const <DocBar>[];
  const DocBlock.link(this.text) : type = 'link', rows = const <List<String>>[], highlightRow = -1, bars = const <DocBar>[];
  const DocBlock.table(this.rows, {this.highlightRow = -1}) : type = 'table', text = '', bars = const <DocBar>[];
  const DocBlock.chart(this.bars) : type = 'chart', text = '', rows = const <List<String>>[], highlightRow = -1;

  final String type;
  final String text;
  final List<List<String>> rows;
  final int highlightRow;
  final List<DocBar> bars;
}

@immutable
class DocBar {
  const DocBar(this.label, this.value, {this.color});
  final String label;
  final double value;
  final Color? color;
}

@immutable
class DocxSection {
  const DocxSection({required this.heading, required this.paragraphs, this.inserted, this.deleted, this.comment});
  final String heading;
  final List<String> paragraphs;
  final String? inserted;
  final String? deleted;
  final String? comment;
}

@immutable
class SheetData {
  const SheetData({required this.name, required this.rows});
  final String name;

  /// First row is the header.
  final List<List<String>> rows;
}

@immutable
class SlideData {
  const SlideData({required this.title, this.bullets = const <String>[], this.notes = '', this.accent = const Color(0xFF1C1C1C), this.chart = const <DocBar>[]});
  final String title;
  final List<String> bullets;
  final String notes;
  final Color accent;
  final List<DocBar> chart;
}

/// Everything the document viewer needs for one file.
@immutable
class DocumentPreviewData {
  const DocumentPreviewData({
    required this.id,
    required this.fileName,
    required this.kind,
    this.sizeLabel,
    this.source,
    this.pages = const <List<DocBlock>>[],
    this.docxTitle,
    this.docxSections = const <DocxSection>[],
    this.sheets = const <SheetData>[],
    this.text = '',
    this.slides = const <SlideData>[],
    this.duration,
    this.libraryEntryId,
    this.fileBytes,
    this.asset,
    this.fileExtension,
  });

  final String id;
  final String fileName;
  final DocumentPreviewKind kind;
  final String? sizeLabel;
  final String? source;
  final List<List<DocBlock>> pages;
  final String? docxTitle;
  final List<DocxSection> docxSections;
  final List<SheetData> sheets;

  /// Markdown / JSON / plain text body.
  final String text;
  final List<SlideData> slides;
  final Duration? duration;
  final String? libraryEntryId;
  final Uint8List? fileBytes;
  final ({String cacheKey, String apiPath})? asset;
  final String? fileExtension;

  int get pageCount {
    switch (kind) {
      case DocumentPreviewKind.pdf:
        return pages.length;
      case DocumentPreviewKind.pptx:
        return slides.length;
      default:
        return 1;
    }
  }

  /// Plain searchable text of the document (search bar match count).
  String get searchableText {
    final b = StringBuffer();
    for (final page in pages) {
      for (final block in page) {
        b.writeln(block.text);
        for (final r in block.rows) {
          b.writeln(r.join(' '));
        }
      }
    }
    if (docxTitle != null) b.writeln(docxTitle);
    for (final s in docxSections) {
      b.writeln(s.heading);
      s.paragraphs.forEach(b.writeln);
      if (s.inserted != null) b.writeln(s.inserted);
    }
    for (final s in sheets) {
      for (final r in s.rows) {
        b.writeln(r.join(' '));
      }
    }
    for (final s in slides) {
      b.writeln(s.title);
      s.bullets.forEach(b.writeln);
      b.writeln(s.notes);
    }
    b.writeln(text);
    return b.toString();
  }
}

/// Preview fixtures used by chat attachments, the library and widget tests.
abstract final class DocumentSamples {
  static DocumentPreviewData vendorReportPdf(AppLocale locale) {
    final zh = locale == AppLocale.zh;
    String t(String a, String b) => zh ? a : b;
    return DocumentPreviewData(
      id: 'doc-vendor-pdf',
      fileName: t('供应商对比报告.pdf', 'Vendor comparison report.pdf'),
      kind: DocumentPreviewKind.pdf,
      sizeLabel: '218 KB',
      source: t('研究员', 'Researcher'),
      libraryEntryId: 'lib-vendor-pdf',
      pages: <List<DocBlock>>[
        <DocBlock>[
          DocBlock.title(t('供应商对比报告', 'Vendor comparison report')),
          DocBlock.subtitle(t('研究员 · 2026 年 12 月 25 日 · 第 1 页，共 4 页', 'Researcher · Dec 25, 2026 · page 1 of 4')),
          DocBlock.heading(t('1. 核心结论', '1. Key findings')),
          DocBlock.paragraph(t(
            'Northstar 在含 SSO 的前提下年费最低（144 美元，约 ¥1,044），比 Acme 便宜 72 美元，低于团队预算 56 美元；Orbit 的 SSO 仅在企业版提供，超出预算且需年签。',
            'Northstar has the lowest annual fee with SSO (\$144, about ¥1,044) — \$72 cheaper than Acme and \$56 under budget; Orbit only offers SSO on Enterprise, over budget and annual-only.',
          )),
          DocBlock.heading(t('2. 价格与 SSO 能力对照', '2. Pricing and SSO coverage')),
          DocBlock.table(<List<String>>[
            <String>[t('供应商', 'Vendor'), t('年费（美元）', 'Fee (USD)'), t('SSO 覆盖', 'SSO'), t('协议', 'Protocol'), t('审计日志', 'Audit log')],
            <String>['Northstar', '144', t('标准版包含', 'Standard'), 'SAML / OIDC', t('90 天', '90 days')],
            <String>['Acme', '216', t('附加安全包', 'Add-on'), 'SAML', t('30 天', '30 days')],
            <String>['Orbit', '300', t('仅企业版', 'Enterprise'), 'SAML / OIDC', t('365 天', '365 days')],
          ], highlightRow: 1),
          DocBlock.heading(t('3. 年费柱状对比', '3. Annual fee chart')),
          const DocBlock.chart(<DocBar>[
            DocBar('Northstar (\$144)', 144, color: Color(0xFF111111)),
            DocBar('Acme (\$216)', 216, color: Color(0xFFBBBBBB)),
            DocBar('Orbit (\$300)', 300, color: Color(0xFFD6D6D6)),
          ]),
          DocBlock.heading(t('4. 数据来源', '4. Sources')),
          const DocBlock.link('northstar.io/pricing · acme.com/plans · orbit.dev/enterprise'),
        ],
        <DocBlock>[
          DocBlock.heading(t('附录 A · 企业合规与数据驻留对比', 'Appendix A · Compliance and data residency')),
          DocBlock.paragraph(t(
            '三家均通过 SOC 2 Type II 审计。Northstar 与 Orbit 支持亚太节点数据驻留与 SCIM 自动停用离职账号；Acme 仅提供美东集群，且 SCIM 需额外按席位计费。',
            'All three pass SOC 2 Type II. Northstar and Orbit offer APAC data residency and SCIM deprovisioning; Acme is US-East only and charges per seat for SCIM.',
          )),
          DocBlock.table(<List<String>>[
            <String>[t('合规项', 'Item'), 'Northstar', 'Acme', 'Orbit'],
            <String>['SOC 2 Type II', t('已认证', 'Certified'), t('已认证', 'Certified'), t('已认证', 'Certified')],
            <String>[t('SCIM 离职回收', 'SCIM offboarding'), t('支持', 'Yes'), t('加购', 'Add-on'), t('支持', 'Yes')],
          ]),
        ],
        <DocBlock>[
          DocBlock.heading(t('附录 B · 迁移计划', 'Appendix B · Migration plan')),
          DocBlock.paragraph(t('第 1 周导入用户目录，第 2 周启用 OIDC，第 3 周切换 SAML 应用并关闭旧密码登录。',
              'Week 1 import the directory, week 2 enable OIDC, week 3 move SAML apps and disable passwords.')),
        ],
        <DocBlock>[
          DocBlock.heading(t('附录 C · 风险', 'Appendix C · Risks')),
          DocBlock.paragraph(t('Northstar 的审计日志保留 90 天，如需更久需导出到自有存储。',
              'Northstar keeps audit logs for 90 days; export to own storage for longer retention.')),
        ],
      ],
    );
  }

  static DocumentPreviewData contractDocx(AppLocale locale) {
    final zh = locale == AppLocale.zh;
    String t(String a, String b) => zh ? a : b;
    return DocumentPreviewData(
      id: 'doc-acme-docx',
      fileName: t('Acme 合同修订.docx', 'Acme contract redline.docx'),
      kind: DocumentPreviewKind.docx,
      sizeLabel: '64 KB',
      source: t('法务审阅', 'Legal Review'),
      libraryEntryId: 'lib-acme-docx',
      docxTitle: t('Acme 年度服务合同（修订稿）', 'Acme annual service agreement (redline)'),
      docxSections: <DocxSection>[
        DocxSection(
          heading: t('第 7.2 条 数据驻留', '§7.2 Data residency'),
          paragraphs: <String>[t('客户数据应存储于约定区域内的数据中心。', 'Customer data shall be stored in data centres within the agreed region.')],
          deleted: t('供应商可自行决定存储区域。', 'Vendor may choose the storage region at its discretion.'),
          inserted: t('未经客户书面同意，不得将数据迁出中国大陆。', 'Data shall not leave mainland China without written consent.'),
          comment: t('法务审阅：建议补充审计权条款。', 'Legal Review: suggest adding audit rights.'),
        ),
        DocxSection(
          heading: t('第 9.1 条 违约金上限', '§9.1 Liability cap'),
          paragraphs: <String>[t('违约金总额不超过合同年费的 100%。', 'Total liability is capped at 100% of the annual fee.')],
        ),
      ],
    );
  }

  static DocumentPreviewData budgetXlsx(AppLocale locale) {
    final zh = locale == AppLocale.zh;
    String t(String a, String b) => zh ? a : b;
    return DocumentPreviewData(
      id: 'doc-budget-xlsx',
      fileName: t('2027 预算表.xlsx', '2027 budget.xlsx'),
      kind: DocumentPreviewKind.spreadsheet,
      sizeLabel: '96 KB',
      source: t('财务', 'Finance'),
      libraryEntryId: 'lib-budget-xlsx',
      sheets: <SheetData>[
        SheetData(name: t('汇总', 'Summary'), rows: <List<String>>[
          <String>[t('项目', 'Item'), 'Q1', 'Q2', 'Q3', 'Q4', t('合计', 'Total')],
          <String>[t('软件订阅', 'Software'), '12,000', '12,000', '14,500', '14,500', '53,000'],
          <String>[t('差旅', 'Travel'), '8,400', '6,200', '9,800', '7,100', '31,500'],
          <String>[t('采购', 'Procurement'), '21,000', '18,500', '17,900', '22,300', '79,700'],
          <String>[t('培训', 'Training'), '3,000', '4,500', '2,800', '5,200', '15,500'],
        ]),
        SheetData(name: t('差旅明细', 'Travel'), rows: <List<String>>[
          <String>[t('日期', 'Date'), t('城市', 'City'), t('金额', 'Amount')],
          <String>['01-08', t('上海', 'Shanghai'), '2,300'],
          <String>['02-14', t('深圳', 'Shenzhen'), '3,100'],
        ]),
      ],
    );
  }

  static DocumentPreviewData roadmapPptx(AppLocale locale) {
    final zh = locale == AppLocale.zh;
    String t(String a, String b) => zh ? a : b;
    return DocumentPreviewData(
      id: 'doc-roadmap-pptx',
      fileName: t('Q1 产品路线图.pptx', 'Q1 product roadmap.pptx'),
      kind: DocumentPreviewKind.pptx,
      sizeLabel: '3.4 MB',
      source: t('运营', 'Operations'),
      libraryEntryId: 'lib-roadmap-pptx',
      slides: <SlideData>[
        SlideData(
          title: t('Q1 产品路线图', 'Q1 product roadmap'),
          bullets: <String>[t('移动端液态玻璃上线', 'Ship the liquid-glass mobile app'), t('企业 SSO 正式可用', 'Enterprise SSO GA')],
          notes: t('开场：先讲用户反馈，再讲三条主线。', 'Open with user feedback, then the three tracks.'),
          accent: const Color(0xFF1C1C1C),
        ),
        SlideData(
          title: t('里程碑', 'Milestones'),
          bullets: <String>[t('1 月：原型定稿', 'Jan: mockups final'), t('2 月：联调', 'Feb: integration'), t('3 月：发布', 'Mar: launch')],
          notes: t('强调 2 月联调依赖服务端控屏端点。', 'Stress that Feb integration depends on the screen-control endpoints.'),
          accent: const Color(0xFFD9692B),
        ),
        SlideData(
          title: t('预算分布', 'Budget split'),
          chart: const <DocBar>[DocBar('R&D', 52), DocBar('GTM', 28), DocBar('Ops', 20)],
          notes: t('研发占比 52%，与去年持平。', 'R&D is 52%, flat year over year.'),
          accent: const Color(0xFF0E6DD2),
        ),
      ],
    );
  }

  static DocumentPreviewData markdownNote(AppLocale locale) {
    final zh = locale == AppLocale.zh;
    return DocumentPreviewData(
      id: 'doc-weekly-md',
      fileName: zh ? '产品周会纪要.md' : 'Product weekly notes.md',
      kind: DocumentPreviewKind.markdown,
      sizeLabel: '4 KB',
      source: zh ? '产品周会' : 'Product Weekly',
      text: zh
          ? '# 产品周会纪要\n\n## 结论\n\n- 移动端先定原型\n- 登录流程本周联调\n- 预算表周五定稿\n\n## 待办\n\n1. **运营**：周报草稿\n2. **工程师**：`stage1_test` 回归\n\n> 下周一复盘。'
          : '# Product weekly notes\n\n## Decisions\n\n- Lock mobile mockups first\n- Sign-in integration this week\n- Budget final on Friday\n\n## Actions\n\n1. **Operations**: weekly draft\n2. **Engineer**: `stage1_test` regression\n\n> Retro next Monday.',
    );
  }

  static DocumentPreviewData ssoJson(AppLocale locale) => DocumentPreviewData(
        id: 'doc-sso-json',
        fileName: locale == AppLocale.zh ? 'SSO 配置样例.json' : 'SSO config sample.json',
        kind: DocumentPreviewKind.json,
        sizeLabel: '1 KB',
        source: locale == AppLocale.zh ? '工程师' : 'Engineer',
        libraryEntryId: 'lib-sso-json',
        text: '{"region":"cn","sso":{"protocol":"oidc","issuer":"https://id.northstar.io","scopes":["openid","email","profile"],"pkce":true},"scim":{"enabled":true,"seats":48},"auditDays":90}',
      );

  static DocumentPreviewData plainText(AppLocale locale) => DocumentPreviewData(
        id: 'doc-build-log',
        fileName: 'build.log',
        kind: DocumentPreviewKind.text,
        sizeLabel: '2 KB',
        source: locale == AppLocale.zh ? '工程师' : 'Engineer',
        text: 'Running flutter test integration_test/stage1_test.dart\n00:01 +1: login\n00:02 +2: bootstrap\n00:03 +3: sse subscribe\n00:04 +4: send\n00:05 +5: reconcile\nAll tests passed!',
      );

  static DocumentPreviewData video(AppLocale locale) => DocumentPreviewData(
        id: 'doc-login-mp4',
        fileName: locale == AppLocale.zh ? '登录流程录屏.mp4' : 'Sign-in walkthrough.mp4',
        kind: DocumentPreviewKind.video,
        sizeLabel: '18 MB',
        source: locale == AppLocale.zh ? '工程师' : 'Engineer',
        duration: const Duration(minutes: 2, seconds: 14),
        libraryEntryId: 'lib-login-mp4',
      );

  static DocumentPreviewData audio(AppLocale locale) => DocumentPreviewData(
        id: 'doc-standup-m4a',
        fileName: locale == AppLocale.zh ? '站会录音.m4a' : 'Standup recording.m4a',
        kind: DocumentPreviewKind.audio,
        sizeLabel: '1.6 MB',
        source: locale == AppLocale.zh ? '运营' : 'Operations',
        duration: const Duration(minutes: 3, seconds: 42),
      );

  static DocumentPreviewData unsupported(AppLocale locale) => DocumentPreviewData(
        id: 'doc-sketch',
        fileName: 'Hero-illustration.sketch',
        kind: DocumentPreviewKind.unsupported,
        sizeLabel: '24 MB',
        source: locale == AppLocale.zh ? '写作' : 'Writer',
      );

  /// Resolves a preview for a library entry (preview mode fixtures).
  static DocumentPreviewData forLibraryEntry(LibraryEntry entry, AppLocale locale) {
    switch (entry.id) {
      case 'lib-vendor-pdf':
        return vendorReportPdf(locale);
      case 'lib-budget-xlsx':
        return budgetXlsx(locale);
      case 'lib-roadmap-pptx':
        return roadmapPptx(locale);
      case 'lib-acme-docx':
        return contractDocx(locale);
      case 'lib-sso-json':
        return ssoJson(locale);
      case 'lib-login-mp4':
        return video(locale);
      case 'lib-weekly-note':
        return markdownNote(locale);
    }
    final kind = entry.fileExtension == null
        ? DocumentPreviewKindX.fromLibrary(entry.kind)
        : DocumentPreviewKindX.fromExtension(entry.fileExtension!);
    return DocumentPreviewData(
      id: entry.id,
      fileName: entry.title.resolve(locale),
      kind: kind,
      sizeLabel: entry.sizeLabel,
      text: entry.preview?.resolve(locale) ?? '',
      libraryEntryId: entry.id,
      asset: entry.documentAsset ?? entry.previewAsset,
      fileExtension: entry.fileExtension,
    );
  }

  /// Resolves a chat attachment (`ChatBlockKind.attachment`) to a preview.
  static DocumentPreviewData forAttachment(String fileName, String? kind, AppLocale locale) {
    final k = kind == 'pdf' ? DocumentPreviewKind.pdf : DocumentPreviewKindX.fromFileName(fileName);
    switch (k) {
      case DocumentPreviewKind.pdf:
        return vendorReportPdf(locale);
      case DocumentPreviewKind.spreadsheet:
        return budgetXlsx(locale);
      case DocumentPreviewKind.pptx:
        return roadmapPptx(locale);
      case DocumentPreviewKind.docx:
        return contractDocx(locale);
      case DocumentPreviewKind.json:
        return ssoJson(locale);
      case DocumentPreviewKind.markdown:
        return markdownNote(locale);
      case DocumentPreviewKind.text:
        return plainText(locale);
      case DocumentPreviewKind.video:
        return video(locale);
      case DocumentPreviewKind.audio:
        return audio(locale);
      case DocumentPreviewKind.unsupported:
        return DocumentPreviewData(id: 'doc-$fileName', fileName: fileName, kind: k);
    }
  }
}

/// Gallery fixtures matching the `11-media-viewer` mockup (8 items, the
/// third is the sunset illustration).
abstract final class MediaSamples {
  static List<MediaItem> gallery() => const <MediaItem>[
        MediaItem(id: 'g1', title: 'IMG_2031.PNG', colors: <Color>[Color(0xFF9CC6FF), Color(0xFF3B6FD8)], source: LocalizedText('写作', 'Writer'), timeLabel: LocalizedText('今天 09:02', 'Today 09:02')),
        MediaItem(id: 'g2', title: 'IMG_2032.PNG', colors: <Color>[Color(0xFFFFD59A), Color(0xFFE07B39)], source: LocalizedText('写作', 'Writer'), timeLabel: LocalizedText('今天 09:10', 'Today 09:10')),
        MediaItem(
          id: 'g3',
          title: 'hero-sunset-b.png',
          colors: <Color>[Color(0xFF1B2A55), Color(0xFF6B5EA8), Color(0xFFF19A6B), Color(0xFF2B2A52)],
          source: LocalizedText('写作', 'Writer'),
          timeLabel: LocalizedText('今天 09:20', 'Today 09:20'),
          dimensions: '2048×1536 PNG',
          caption: LocalizedText('研究员生成 · 官网首屏插画方案 B，日落湖景，用于“周末也在工作的团队”主题',
              'Generated by Researcher · homepage hero option B, a sunset lake for the "teams that work weekends" theme'),
        ),
        MediaItem(id: 'g4', title: 'IMG_2034.PNG', colors: <Color>[Color(0xFFC7F2B8), Color(0xFF2F9E4A)], source: LocalizedText('写作', 'Writer'), timeLabel: LocalizedText('今天 09:24', 'Today 09:24')),
        MediaItem(id: 'g5', title: 'IMG_2035.PNG', colors: <Color>[Color(0xFFF7F1E3), Color(0xFFCDB98D)], source: LocalizedText('写作', 'Writer'), timeLabel: LocalizedText('今天 09:31', 'Today 09:31')),
        MediaItem(
          id: 'g6',
          title: 'login-walkthrough.mp4',
          kind: MediaItemKind.video,
          duration: Duration(minutes: 2, seconds: 14),
          colors: <Color>[Color(0xFF2C3E50), Color(0xFF4B6584)],
          source: LocalizedText('工程师', 'Engineer'),
          timeLabel: LocalizedText('周一 14:02', 'Mon 14:02'),
        ),
        MediaItem(id: 'g7', title: 'IMG_2037.PNG', colors: <Color>[Color(0xFFFFD0E3), Color(0xFFE1508A)], source: LocalizedText('写作', 'Writer'), timeLabel: LocalizedText('今天 09:40', 'Today 09:40')),
        MediaItem(id: 'g8', title: 'IMG_2038.PNG', colors: <Color>[Color(0xFFD6D6DC), Color(0xFF5E5E66)], source: LocalizedText('写作', 'Writer'), timeLabel: LocalizedText('今天 09:44', 'Today 09:44')),
      ];

  /// Home camera snapshots used by the in-chat image card.
  static List<MediaItem> snapshots() => const <MediaItem>[
        MediaItem(id: 'cam1', title: 'living-room-1.jpg', colors: <Color>[Color(0xFFE9D8C4), Color(0xFF8A6F55)], source: LocalizedText('家居管家', 'Home Keeper'), timeLabel: LocalizedText('周一 18:20', 'Mon 18:20')),
        MediaItem(id: 'cam2', title: 'living-room-2.jpg', colors: <Color>[Color(0xFFCFE0EA), Color(0xFF4F6D84)], source: LocalizedText('家居管家', 'Home Keeper'), timeLabel: LocalizedText('周一 18:21', 'Mon 18:21')),
        MediaItem(id: 'cam3', title: 'entrance.jpg', colors: <Color>[Color(0xFFD9E7CF), Color(0xFF55804A)], source: LocalizedText('家居管家', 'Home Keeper'), timeLabel: LocalizedText('周一 18:22', 'Mon 18:22')),
      ];
}
