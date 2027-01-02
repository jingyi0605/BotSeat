import 'dart:async';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../live/live_backend_service.dart';
import '../../state/app_state.dart';

/// Desktop `FileGlyph.tsx` variants for the 40pt paper file icon.
enum DesktopFileGlyphVariant {
  pdf,
  docx,
  ppt,
  spreadsheet,
  keynote,
  generic,
  json,
  zip,
  image,
  video,
  audio,
  font,
  unknown,
}

const Map<String, DesktopFileGlyphVariant> _kExtVariants = <String, DesktopFileGlyphVariant>{
  'doc': DesktopFileGlyphVariant.docx,
  'docx': DesktopFileGlyphVariant.docx,
  'key': DesktopFileGlyphVariant.keynote,
  'numbers': DesktopFileGlyphVariant.spreadsheet,
  'odp': DesktopFileGlyphVariant.ppt,
  'ods': DesktopFileGlyphVariant.spreadsheet,
  'odt': DesktopFileGlyphVariant.docx,
  'otf': DesktopFileGlyphVariant.font,
  'pages': DesktopFileGlyphVariant.docx,
  'ppt': DesktopFileGlyphVariant.ppt,
  'pptx': DesktopFileGlyphVariant.ppt,
  'rtf': DesktopFileGlyphVariant.docx,
  'ttf': DesktopFileGlyphVariant.font,
  'woff': DesktopFileGlyphVariant.font,
  'woff2': DesktopFileGlyphVariant.font,
  'pdf': DesktopFileGlyphVariant.pdf,
  'zip': DesktopFileGlyphVariant.zip,
  'gz': DesktopFileGlyphVariant.zip,
  'tgz': DesktopFileGlyphVariant.zip,
  'tar': DesktopFileGlyphVariant.zip,
  '7z': DesktopFileGlyphVariant.zip,
  'rar': DesktopFileGlyphVariant.zip,
  'json': DesktopFileGlyphVariant.json,
  'csv': DesktopFileGlyphVariant.spreadsheet,
  'tsv': DesktopFileGlyphVariant.spreadsheet,
  'xls': DesktopFileGlyphVariant.spreadsheet,
  'xlsx': DesktopFileGlyphVariant.spreadsheet,
  'md': DesktopFileGlyphVariant.generic,
  'markdown': DesktopFileGlyphVariant.generic,
  'txt': DesktopFileGlyphVariant.generic,
  'log': DesktopFileGlyphVariant.generic,
  'html': DesktopFileGlyphVariant.generic,
  'htm': DesktopFileGlyphVariant.generic,
  'xml': DesktopFileGlyphVariant.generic,
  'yaml': DesktopFileGlyphVariant.generic,
  'yml': DesktopFileGlyphVariant.generic,
  'js': DesktopFileGlyphVariant.generic,
  'ts': DesktopFileGlyphVariant.generic,
  'tsx': DesktopFileGlyphVariant.generic,
  'jsx': DesktopFileGlyphVariant.generic,
  'py': DesktopFileGlyphVariant.generic,
  'rs': DesktopFileGlyphVariant.generic,
  'go': DesktopFileGlyphVariant.generic,
  'sql': DesktopFileGlyphVariant.generic,
  'sh': DesktopFileGlyphVariant.generic,
  'css': DesktopFileGlyphVariant.generic,
  'toml': DesktopFileGlyphVariant.generic,
  'swift': DesktopFileGlyphVariant.generic,
  'png': DesktopFileGlyphVariant.image,
  'jpg': DesktopFileGlyphVariant.image,
  'jpeg': DesktopFileGlyphVariant.image,
  'gif': DesktopFileGlyphVariant.image,
  'webp': DesktopFileGlyphVariant.image,
  'heic': DesktopFileGlyphVariant.image,
  'svg': DesktopFileGlyphVariant.image,
  'bmp': DesktopFileGlyphVariant.image,
  'avif': DesktopFileGlyphVariant.image,
  'tif': DesktopFileGlyphVariant.image,
  'tiff': DesktopFileGlyphVariant.image,
  'mp4': DesktopFileGlyphVariant.video,
  'mov': DesktopFileGlyphVariant.video,
  'm4v': DesktopFileGlyphVariant.video,
  'webm': DesktopFileGlyphVariant.video,
  'mkv': DesktopFileGlyphVariant.video,
  'avi': DesktopFileGlyphVariant.video,
  'mp3': DesktopFileGlyphVariant.audio,
  'm4a': DesktopFileGlyphVariant.audio,
  'wav': DesktopFileGlyphVariant.audio,
  'aac': DesktopFileGlyphVariant.audio,
  'ogg': DesktopFileGlyphVariant.audio,
  'flac': DesktopFileGlyphVariant.audio,
  'opus': DesktopFileGlyphVariant.audio,
};

/// Resolves a desktop paper-glyph variant from filename extension, falling back to MIME type.
DesktopFileGlyphVariant resolveFileGlyphVariant(String fileName, [String mimeType = '']) {
  final dot = fileName.lastIndexOf('.');
  if (dot > 0 && dot < fileName.length - 1) {
    final ext = fileName.substring(dot + 1).toLowerCase();
    final byExt = _kExtVariants[ext];
    if (byExt != null) return byExt;
  }
  final mime = mimeType.split(';').first.trim().toLowerCase();
  if (mime == 'application/pdf') return DesktopFileGlyphVariant.pdf;
  if (mime.startsWith('image/')) return DesktopFileGlyphVariant.image;
  if (mime.startsWith('video/')) return DesktopFileGlyphVariant.video;
  if (mime.startsWith('audio/')) return DesktopFileGlyphVariant.audio;
  if (mime.contains('spreadsheet') || mime == 'text/csv' || mime == 'text/tab-separated-values') {
    return DesktopFileGlyphVariant.spreadsheet;
  }
  if (mime.contains('wordprocessingml')) return DesktopFileGlyphVariant.docx;
  if (mime.contains('presentationml')) return DesktopFileGlyphVariant.ppt;
  if (mime == 'application/json') return DesktopFileGlyphVariant.json;
  if (mime.startsWith('text/')) return DesktopFileGlyphVariant.generic;
  return DesktopFileGlyphVariant.unknown;
}

/// Compact byte size formatter matching desktop `formatAttachmentSize` ("658B", "74kB", "1.2MB").
String formatAttachmentSize(int bytes) {
  if (bytes <= 0) return '';
  const units = <String>['B', 'kB', 'MB', 'GB'];
  var value = bytes.toDouble();
  var unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  final formatted = (unit == 0 || value >= 10)
      ? value.round().toString()
      : value.toStringAsFixed(1).replaceFirst(RegExp(r'\.0$'), '');
  return '$formatted${units[unit]}';
}

/// Normalized attachment reference carried by a chat message.
@immutable
class ChatAttachmentItem {
  const ChatAttachmentItem({
    required this.id,
    required this.name,
    this.mimeType = 'application/octet-stream',
    this.byteSize = 0,
    this.sha256,
    this.url,
    this.bytes,
    this.metaLabel,
  });

  final String id;
  final String name;
  final String mimeType;
  final int byteSize;
  final String? sha256;
  final String? url;
  final Uint8List? bytes;
  final String? metaLabel;

  DesktopFileGlyphVariant get glyphVariant => resolveFileGlyphVariant(name, mimeType);
  bool get isImage => glyphVariant == DesktopFileGlyphVariant.image;
  bool get isVideo => glyphVariant == DesktopFileGlyphVariant.video;
  bool get isAudio => glyphVariant == DesktopFileGlyphVariant.audio;

  String get cacheKey {
    if (sha256 != null && sha256!.isNotEmpty) return sha256!;
    if (url != null && url!.isNotEmpty) return url!;
    return id;
  }

  String? get apiPath {
    if (sha256 != null && sha256!.isNotEmpty) return '/api/v0/assets/$sha256';
    if (url != null && url!.isNotEmpty) return url;
    return null;
  }

  String get subtitle {
    final size = formatAttachmentSize(byteSize);
    if (size.isNotEmpty) return size;
    if (metaLabel != null && metaLabel!.isNotEmpty) return metaLabel!;
    final dot = name.lastIndexOf('.');
    if (dot > 0 && dot < name.length - 1) {
      return name.substring(dot + 1).toUpperCase();
    }
    return mimeType != 'application/octet-stream' ? mimeType : '';
  }

  static List<ChatAttachmentItem> parseList(Object? raw) {
    if (raw is! List) return const <ChatAttachmentItem>[];
    final out = <ChatAttachmentItem>[];
    for (var i = 0; i < raw.length; i++) {
      final entry = raw[i];
      if (entry is ChatAttachmentItem) {
        out.add(entry);
        continue;
      }
      if (entry is! Map) continue;
      final name = (entry['name'] ?? entry['fileName'] ?? entry['file_name'] ?? 'Attachment').toString();
      final mime = (entry['mimeType'] ?? entry['mime_type'] ?? 'application/octet-stream').toString();
      final rawSize = entry['byteSize'] ?? entry['byte_size'] ?? entry['size'];
      final byteSize = rawSize is num ? rawSize.toInt() : int.tryParse(rawSize?.toString() ?? '') ?? 0;
      final sha = (entry['sha256'] ?? entry['assetSha256'] ?? entry['asset_sha256'])?.toString();
      final url = entry['url']?.toString();
      final rawBytes = entry['bytes'];
      final bytes = rawBytes is Uint8List
          ? rawBytes
          : (rawBytes is List<int> ? Uint8List.fromList(rawBytes) : null);
      final metaLabel = entry['sizeLabel']?.toString() ?? entry['source']?.toString();
      final id = (entry['id'] ?? sha ?? '$name-$i').toString();
      out.add(ChatAttachmentItem(
        id: id,
        name: name,
        mimeType: mime,
        byteSize: byteSize,
        sha256: (sha != null && sha.isNotEmpty) ? sha : null,
        url: (url != null && url.isNotEmpty) ? url : null,
        bytes: bytes,
        metaLabel: metaLabel,
      ));
    }
    return out;
  }
}

/// Strips redundant attachment-filename fallback text matching desktop `attachmentCaption`.
String attachmentCaption(String text, List<ChatAttachmentItem> files) {
  if (files.isEmpty) return text;
  final names = files.map((f) => f.name.trim()).toSet();
  final caption = text.trim();
  if (caption.isEmpty) return '';
  if (names.contains(caption)) return '';
  final lines = caption.split(RegExp(r'\r?\n')).map((l) => l.trim()).where((l) => l.isNotEmpty).toList();
  if (lines.isEmpty) return '';
  return lines.every(names.contains) ? '' : text;
}

// ---------------------------------------------------------------------------
// Desktop one-height photo row planner (ported from attachment-visuals.tsx)
// ---------------------------------------------------------------------------

abstract final class _ImageRowMetrics {
  static const double height = 200;
  static const double minHeight = 64;
  static const double gap = 6;
  static const int maxFoldedTiles = 3;
  static const double maxTileWidth = 320;
  static const double defaultAspect = 4 / 3;

  static const double singleMaxWidth = 320;
  static const double singleMaxHeight = 300;
  static const double singleFallbackWidth = 320;
  static const double singleFallbackHeight = 180;
}

@immutable
class ImageRowPlan {
  const ImageRowPlan({required this.start, required this.height, required this.widths});
  final int start;
  final double height;
  final List<double> widths;
}

bool _hasValidSize(Size? size) =>
    size != null && size.width.isFinite && size.width > 0 && size.height.isFinite && size.height > 0;

/// Single-photo dimensions capped to desktop's 320×300 aspect-preserving box.
Size? planSingleImage(Size? natural, double available) {
  if (available <= 0) return null;
  final maxWidth = math.min(_ImageRowMetrics.singleMaxWidth, available);
  final naturalWidth = _hasValidSize(natural) ? natural!.width : _ImageRowMetrics.singleFallbackWidth;
  final naturalHeight = _hasValidSize(natural) ? natural!.height : _ImageRowMetrics.singleFallbackHeight;
  final aspect = naturalWidth / naturalHeight;
  final rawWidth = math.min(naturalWidth, math.min(maxWidth, aspect * _ImageRowMetrics.singleMaxHeight));
  final width = math.min(maxWidth, math.max(1.0, rawWidth.roundToDouble()));
  final rawHeight = rawWidth / aspect;
  final height = math.max(
    math.min(naturalHeight, _ImageRowMetrics.minHeight),
    math.min(_ImageRowMetrics.singleMaxHeight, rawHeight.roundToDouble()),
  );
  return Size(width, math.max(1.0, height));
}

double _aspectOf(Size? size) => _hasValidSize(size) ? size!.width / size.height : _ImageRowMetrics.defaultAspect;

double _ceilingOf(Size? size) => !_hasValidSize(size)
    ? _ImageRowMetrics.height
    : math.max(math.min(size!.height, _ImageRowMetrics.height), _ImageRowMetrics.minHeight);

double _tileWidth(double aspect, double height, double available) =>
    math.min((height * aspect).roundToDouble(), math.min(_ImageRowMetrics.maxTileWidth, available));

double _occupied(List<double> aspects, int count, double height, double gap, double available) {
  var total = math.max(0, count - 1) * gap;
  for (var i = 0; i < count; i++) {
    total += _tileWidth(aspects[i], height, available);
  }
  return total;
}

List<double> _widthsAt(List<double> aspects, int count, double height, double available) =>
    List<double>.generate(count, (i) => _tileWidth(aspects[i], height, available), growable: false);

double _fittedHeight(List<double> aspects, List<double> ceilings, int count, double available, double gap) {
  var height = _ImageRowMetrics.height;
  var aspectSum = 0.0;
  for (var i = 0; i < count; i++) {
    height = math.min(height, ceilings[i]);
    aspectSum += aspects[i];
  }
  if (aspectSum <= 0) return 0;
  final room = available - math.max(0, count - 1) * gap;
  height = math.min(height, (room / aspectSum).ceilToDouble());
  while (height > 0 && _occupied(aspects, count, height, gap, available) > available) {
    height -= 1;
  }
  return height;
}

({double height, List<double> widths, int foldedCount}) _planSingleRow(
  List<Size?> sizes,
  double available,
  double gap,
) {
  final count = sizes.length;
  if (available <= 0) return (height: _ImageRowMetrics.height, widths: const <double>[], foldedCount: count);
  if (count == 1) {
    final single = planSingleImage(sizes[0], available);
    return single != null
        ? (height: single.height, widths: <double>[single.width], foldedCount: 0)
        : (height: _ImageRowMetrics.height, widths: const <double>[], foldedCount: 1);
  }
  final aspects = sizes.map(_aspectOf).toList(growable: false);
  final ceilings = sizes.map(_ceilingOf).toList(growable: false);
  final ceiling = ceilings.fold<double>(_ImageRowMetrics.height, math.min);
  if (_occupied(aspects, count, ceiling, gap, available) <= available) {
    return (height: ceiling, widths: _widthsAt(aspects, count, ceiling, available), foldedCount: 0);
  }
  for (var tiles = math.min(_ImageRowMetrics.maxFoldedTiles, count); tiles > 1; tiles--) {
    final h = _fittedHeight(aspects, ceilings, tiles, available, gap);
    if (h >= _ImageRowMetrics.minHeight) {
      return (
        height: h,
        widths: _widthsAt(aspects, tiles, h, available),
        foldedCount: tiles < count ? count - (tiles - 1) : 0,
      );
    }
  }
  final single = planSingleImage(sizes[0], available);
  return single != null
      ? (height: single.height, widths: <double>[single.width], foldedCount: count > 1 ? count : 0)
      : (height: _ImageRowMetrics.height, widths: const <double>[], foldedCount: count);
}

/// Splits a message's images into desktop-style one-height rows without folding photos away.
List<ImageRowPlan> planImageRows(List<Size?> sizes, double available, {double gap = _ImageRowMetrics.gap}) {
  final rows = <ImageRowPlan>[];
  var start = 0;
  while (start < sizes.length) {
    final rest = sizes.sublist(start);
    var taken = 1;
    var plan = _planSingleRow(rest.sublist(0, 1), available, gap);
    for (var count = rest.length; count > 1; count--) {
      final candidate = _planSingleRow(rest.sublist(0, count), available, gap);
      if (candidate.foldedCount == 0 && candidate.widths.length == count) {
        plan = candidate;
        taken = count;
        break;
      }
    }
    if (plan.widths.isEmpty) break;
    rows.add(ImageRowPlan(start: start, height: plan.height, widths: plan.widths));
    start += taken;
  }
  return rows;
}

// ---------------------------------------------------------------------------
// Desktop 40pt Paper FileGlyph (`FileGlyph.tsx` + `attachments.css`)
// ---------------------------------------------------------------------------

class DesktopFileGlyph extends StatelessWidget {
  const DesktopFileGlyph({super.key, required this.variant});

  final DesktopFileGlyphVariant variant;

  bool get _striped =>
      variant == DesktopFileGlyphVariant.pdf ||
      variant == DesktopFileGlyphVariant.docx ||
      variant == DesktopFileGlyphVariant.keynote ||
      variant == DesktopFileGlyphVariant.ppt ||
      variant == DesktopFileGlyphVariant.spreadsheet;

  Color _stripeColor(bool isDark) {
    switch (variant) {
      case DesktopFileGlyphVariant.pdf:
        return isDark ? const Color(0xFFFC2C3E) : const Color(0xFFFB2B3E);
      case DesktopFileGlyphVariant.docx:
      case DesktopFileGlyphVariant.keynote:
        return isDark ? const Color(0xFF116DD2) : const Color(0xFF1680F3);
      case DesktopFileGlyphVariant.ppt:
        return isDark ? const Color(0xFFCD5309) : const Color(0xFFEE620D);
      case DesktopFileGlyphVariant.spreadsheet:
        return isDark ? const Color(0xFF0E9F5A) : const Color(0xFF10AB61);
      default:
        return const Color(0x00000000);
    }
  }

  @override
  Widget build(BuildContext context) {
    final isDark = BotSeatTheme.of(context).isDark;
    final paperBg = isDark ? const Color(0xFF2C2C2C) : const Color(0xFFFFFFFF);
    final paperBorder = isDark ? const Color(0x29F5F5F5) : const Color(0x1F1C1C1C);
    final inkColor = isDark ? const Color(0x3DF5F5F5) : const Color(0x2E1C1C1C);
    final glyphColor = isDark ? const Color(0x80F5F5F5) : const Color(0x851C1C1C);

    Widget inner;
    switch (variant) {
      case DesktopFileGlyphVariant.image:
        inner = Center(child: Icon(BotSeatIcons.image, size: 16, color: glyphColor));
      case DesktopFileGlyphVariant.video:
        inner = Center(child: Icon(BotSeatIcons.play, size: 17, color: glyphColor));
      case DesktopFileGlyphVariant.audio:
        inner = Center(child: Icon(BotSeatIcons.wave, size: 16, color: glyphColor));
      case DesktopFileGlyphVariant.font:
        inner = Center(child: Icon(BotSeatIcons.textSize, size: 16, color: glyphColor));
      case DesktopFileGlyphVariant.unknown:
        inner = Center(
          child: Text(
            '?',
            style: TextStyle(inherit: false, fontSize: 17, height: 1, color: glyphColor),
          ),
        );
      case DesktopFileGlyphVariant.zip:
        inner = Padding(
          padding: const EdgeInsets.only(top: 4),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              for (var i = 0; i < 5; i++)
                Padding(
                  padding: EdgeInsets.only(
                    bottom: i < 4 ? 3 : 0,
                    left: i.isOdd ? 5 : 0,
                    right: i.isOdd ? 0 : 5,
                  ),
                  child: Container(
                    width: 5,
                    height: 3,
                    decoration: BoxDecoration(color: inkColor, borderRadius: BorderRadius.circular(1.5)),
                  ),
                ),
            ],
          ),
        );
      default:
        inner = Padding(
          padding: const EdgeInsets.all(4),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              _inkBar(double.infinity, 4, inkColor),
              const SizedBox(height: 3),
              if (_striped)
                Row(
                  children: <Widget>[
                    Expanded(
                      child: Column(
                        children: <Widget>[
                          _inkBar(double.infinity, 4, inkColor),
                          const SizedBox(height: 3),
                          _inkBar(double.infinity, 4, inkColor),
                        ],
                      ),
                    ),
                    const SizedBox(width: 2),
                    Expanded(child: _inkBar(double.infinity, 11, inkColor)),
                  ],
                )
              else ...<Widget>[
                _inkBar(19, 4, inkColor),
                const SizedBox(height: 3),
                _inkBar(double.infinity, 4, inkColor),
                const SizedBox(height: 3),
                _inkBar(15, 4, inkColor),
              ],
            ],
          ),
        );
    }

    return SizedBox(
      width: 40,
      height: 40,
      child: Center(
        child: Container(
          width: 32,
          height: 40,
          clipBehavior: Clip.antiAlias,
          decoration: BoxDecoration(
            color: paperBg,
            borderRadius: BorderRadius.circular(6),
            border: Border.all(color: paperBorder, width: 0.5),
            boxShadow: isDark
                ? null
                : const <BoxShadow>[
                    BoxShadow(color: Color(0x0F1C1C1C), blurRadius: 6, offset: Offset(0, 2)),
                  ],
          ),
          child: Column(
            children: <Widget>[
              Expanded(child: inner),
              if (_striped) Container(width: 32, height: 12, color: _stripeColor(isDark)),
            ],
          ),
        ),
      ),
    );
  }

  Widget _inkBar(double w, double h, Color color) => Container(
        width: w,
        height: h,
        decoration: BoxDecoration(color: color, borderRadius: BorderRadius.circular(2)),
      );
}

// ---------------------------------------------------------------------------
// Desktop File Attachment Card (`.bs-message-file-card`)
// ---------------------------------------------------------------------------

class DesktopFileAttachmentCard extends StatelessWidget {
  const DesktopFileAttachmentCard({
    super.key,
    required this.attachment,
    this.selected = false,
    this.onTap,
    this.onLongPress,
  });

  final ChatAttachmentItem attachment;
  final bool selected;
  final VoidCallback? onTap;
  final VoidCallback? onLongPress;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final isDark = theme.isDark;
    final baseBg = isDark ? const Color(0xFF1F1F1F) : const Color(0xFFFFFFFF);
    final bg = selected
        ? Color.lerp(baseBg, isDark ? const Color(0xFFFFFFFF) : const Color(0xFF000000), isDark ? 0.08 : 0.04)!
        : baseBg;
    final nameColor = isDark ? const Color(0xFFF5F5F5) : const Color(0xFF1C1C1C);
    final metaColor = isDark ? const Color(0xA8F5F5F5) : const Color(0xAD1C1C1C);
    final borderColor = isDark ? const Color(0x1FF5F5F5) : const Color(0x141C1C1C);
    final subtitle = attachment.subtitle;

    return Semantics(
      button: onTap != null,
      label: attachment.name,
      child: GestureDetector(
        key: ValueKey<String>('file-attachment-card-${attachment.id}'),
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        onLongPress: onLongPress,
        child: ConstrainedBox(
          constraints: BoxConstraints(maxWidth: ResponsiveScope.of(context).attachmentMaxWidth),
          child: Container(
            width: double.infinity,
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
            decoration: BoxDecoration(
              color: bg,
              borderRadius: BorderRadius.circular(16),
              border: Border.all(color: borderColor, width: 0.5),
              boxShadow: isDark
                  ? null
                  : const <BoxShadow>[
                      BoxShadow(color: Color(0x121C1C1C), blurRadius: 4, offset: Offset(0, 1)),
                      BoxShadow(color: Color(0x091C1C1C), blurRadius: 12, offset: Offset(0, 6)),
                    ],
            ),
            child: Row(
              children: <Widget>[
                DesktopFileGlyph(variant: attachment.glyphVariant),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Text(
                        attachment.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.body.copyWith(
                          fontSize: 14,
                          fontWeight: FontWeight.w500,
                          height: 20 / 14,
                          color: nameColor,
                        ),
                      ),
                      if (subtitle.isNotEmpty)
                        Text(
                          subtitle,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.caption.copyWith(
                            fontSize: 13,
                            height: 18 / 13,
                            color: metaColor,
                          ),
                        ),
                    ],
                  ),
                ),
                if (attachment.isVideo) ...<Widget>[
                  const SizedBox(width: 8),
                  Container(
                    width: 28,
                    height: 28,
                    decoration: BoxDecoration(
                      color: isDark ? const Color(0x1AFFFFFF) : const Color(0x0F1C1C1C),
                      shape: BoxShape.circle,
                    ),
                    child: Icon(BotSeatIcons.play, size: 15, color: nameColor),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}

// ---------------------------------------------------------------------------
// Message Attachments + Combined Media/Bubble Layout (`ChatAttachments.tsx`)
// ---------------------------------------------------------------------------

/// Renders message attachments following desktop's exact display rules:
/// - Non-image files (documents, videos, audio, archives, etc.) and unloadable
///   images stack as elevated paper-glyph cards ABOVE the bubble.
/// - Loadable images lay out in aspect-preserving one-height rows:
///   - When [renderBubble] is provided (message also carries caption text),
///     images are embedded inside the bubble right above the caption.
///   - When [renderBubble] is omitted (attachment-only message), images render
///     standalone with 12dp radius and hairline border.
class MessageAttachmentsBlock extends StatefulWidget {
  const MessageAttachmentsBlock({
    super.key,
    required this.attachments,
    required this.role,
    this.selected = false,
    this.onOpenAttachment,
    this.onLongPress,
    this.renderBubble,
  });

  final List<ChatAttachmentItem> attachments;
  final ChatRole role;
  final bool selected;
  final void Function(ChatAttachmentItem attachment, Uint8List? resolvedBytes)? onOpenAttachment;
  final VoidCallback? onLongPress;
  final Widget Function(Widget? media)? renderBubble;

  @override
  State<MessageAttachmentsBlock> createState() => _MessageAttachmentsBlockState();
}

class _MessageAttachmentsBlockState extends State<MessageAttachmentsBlock> {
  final Map<String, Size> _decodedSizes = <String, Size>{};
  final Set<String> _decodeFailed = <String>{};
  final Set<String> _requestedKeys = <String>{};

  bool _isUser() => widget.role == ChatRole.user;

  Uint8List? _resolveBytes(AppController controller, ChatAttachmentItem att) {
    if (att.bytes != null && att.bytes!.isNotEmpty) return att.bytes;
    return controller.assetBytesFor(att.cacheKey);
  }

  void _ensureImageFetched(AppController controller, ChatAttachmentItem att) {
    if (!att.isImage || att.bytes != null) return;
    final key = att.cacheKey;
    final path = att.apiPath;
    if (key.isEmpty || path == null || path.isEmpty) return;
    if (controller.assetBytesFor(key) != null) return;
    final live = LiveBackendService.maybeOf(controller);
    if (live == null || !controller.isLive || live.isAssetFailed(key)) return;
    if (!_requestedKeys.add(key)) return;
    unawaited(live.fetchAssetBytes(cacheKey: key, apiPath: path));
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final isUser = _isUser();
    final combined = widget.renderBubble != null;

    final loadableImages = <ChatAttachmentItem>[];
    final fileCards = <ChatAttachmentItem>[];
    for (final att in widget.attachments) {
      final key = att.cacheKey;
      final resolved = _resolveBytes(controller, att);
      final canFetchLive = controller.isLive &&
          live != null &&
          att.apiPath != null &&
          !live.isAssetFailed(key);
      if (att.isImage && !_decodeFailed.contains(key) && (resolved != null || canFetchLive)) {
        _ensureImageFetched(controller, att);
        loadableImages.add(att);
      } else {
        fileCards.add(att);
      }
    }

    return LayoutBuilder(
      builder: (context, constraints) {
        final maxColumn = constraints.maxWidth.isFinite ? constraints.maxWidth : 340.0;
        final rowMaxWidth = math.min(maxColumn * (isUser ? 0.82 : 0.92), 560.0);
        // Combined bubbles add 4dp padding on each side around the photo grid (user bubble only).
        final inset = (combined && isUser) ? 8.0 : 0.0;
        final availableWidth = math.max(0.0, rowMaxWidth - inset);
        final gap = combined ? 4.0 : 6.0;
        final tileRadius = combined ? 14.0 : 12.0;

        Widget? mediaWidget;
        if (loadableImages.isNotEmpty) {
          final rows = planImageRows(
            loadableImages.map((img) => _decodedSizes[img.cacheKey]).toList(growable: false),
            availableWidth,
            gap: gap,
          );
          mediaWidget = Column(
            key: const ValueKey<String>('message-image-rows'),
            crossAxisAlignment: isUser ? CrossAxisAlignment.end : CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              for (var r = 0; r < rows.length; r++) ...<Widget>[
                if (r > 0) SizedBox(height: gap),
                Row(
                  mainAxisSize: MainAxisSize.min,
                  mainAxisAlignment: isUser ? MainAxisAlignment.end : MainAxisAlignment.start,
                  children: <Widget>[
                    for (var c = 0; c < rows[r].widths.length; c++) ...<Widget>[
                      if (c > 0) SizedBox(width: gap),
                      _MessageImageTile(
                        attachment: loadableImages[rows[r].start + c],
                        bytes: _resolveBytes(controller, loadableImages[rows[r].start + c]),
                        width: rows[r].widths[c],
                        height: rows[r].height,
                        radius: tileRadius,
                        hairlineWidth: combined ? 0.5 : 1.0,
                        onDecodedSize: (size) {
                          final key = loadableImages[rows[r].start + c].cacheKey;
                          if (_decodedSizes[key] != size && mounted) {
                            WidgetsBinding.instance.addPostFrameCallback((_) {
                              if (mounted && _decodedSizes[key] != size) {
                                setState(() => _decodedSizes[key] = size);
                              }
                            });
                          }
                        },
                        onFailed: () {
                          final key = loadableImages[rows[r].start + c].cacheKey;
                          if (!_decodeFailed.contains(key) && mounted) {
                            WidgetsBinding.instance.addPostFrameCallback((_) {
                              if (mounted && !_decodeFailed.contains(key)) {
                                setState(() => _decodeFailed.add(key));
                              }
                            });
                          }
                        },
                        onTap: widget.onOpenAttachment == null
                            ? null
                            : () {
                                final att = loadableImages[rows[r].start + c];
                                widget.onOpenAttachment!(att, _resolveBytes(controller, att));
                              },
                        onLongPress: widget.onLongPress,
                      ),
                    ],
                  ],
                ),
              ],
            ],
          );
        }

        final maxAttachWidth = ResponsiveScope.of(context).attachmentMaxWidth;
        final fileStack = fileCards.isEmpty
            ? null
            : ConstrainedBox(
                constraints: BoxConstraints(maxWidth: math.min(maxColumn * (isUser ? 0.84 : 1.0), maxAttachWidth)),
                child: Column(
                  crossAxisAlignment: isUser ? CrossAxisAlignment.end : CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    for (var i = 0; i < fileCards.length; i++) ...<Widget>[
                      if (i > 0) const SizedBox(height: 8),
                      DesktopFileAttachmentCard(
                        attachment: fileCards[i],
                        selected: widget.selected,
                        onTap: widget.onOpenAttachment == null
                            ? null
                            : () => widget.onOpenAttachment!(
                                  fileCards[i],
                                  _resolveBytes(controller, fileCards[i]),
                                ),
                        onLongPress: widget.onLongPress,
                      ),
                    ],
                  ],
                ),
              );

        if (combined) {
          final bubble = widget.renderBubble!(mediaWidget);
          return Align(
            alignment: isUser ? Alignment.centerRight : Alignment.centerLeft,
            child: Column(
              crossAxisAlignment: isUser ? CrossAxisAlignment.end : CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                if (fileStack != null) ...<Widget>[
                  fileStack,
                  const SizedBox(height: 10),
                ],
                bubble,
              ],
            ),
          );
        }

        // Attachment-only message (no text caption): stack images & file cards cleanly.
        return Align(
          alignment: isUser ? Alignment.centerRight : Alignment.centerLeft,
          child: Column(
            crossAxisAlignment: isUser ? CrossAxisAlignment.end : CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              if (mediaWidget != null) mediaWidget,
              if (mediaWidget != null && fileStack != null) const SizedBox(height: 8),
              if (fileStack != null) fileStack,
            ],
          ),
        );
      },
    );
  }
}

class _MessageImageTile extends StatefulWidget {
  const _MessageImageTile({
    required this.attachment,
    required this.bytes,
    required this.width,
    required this.height,
    required this.radius,
    required this.hairlineWidth,
    required this.onDecodedSize,
    required this.onFailed,
    this.onTap,
    this.onLongPress,
  });

  final ChatAttachmentItem attachment;
  final Uint8List? bytes;
  final double width;
  final double height;
  final double radius;
  final double hairlineWidth;
  final ValueChanged<Size> onDecodedSize;
  final VoidCallback onFailed;
  final VoidCallback? onTap;
  final VoidCallback? onLongPress;

  @override
  State<_MessageImageTile> createState() => _MessageImageTileState();
}

class _MessageImageTileState extends State<_MessageImageTile> {
  ImageStream? _stream;
  ImageStreamListener? _listener;
  Uint8List? _probedBytes;

  @override
  void initState() {
    super.initState();
    _probeBytes();
  }

  @override
  void didUpdateWidget(_MessageImageTile oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.bytes, widget.bytes)) {
      _probeBytes();
    }
  }

  void _clearStream() {
    if (_stream != null && _listener != null) {
      _stream!.removeListener(_listener!);
    }
    _stream = null;
    _listener = null;
  }

  void _probeBytes() {
    final bytes = widget.bytes;
    if (bytes == null || bytes.isEmpty || identical(bytes, _probedBytes)) return;
    _probedBytes = bytes;
    _clearStream();
    final provider = MemoryImage(bytes);
    final stream = provider.resolve(ImageConfiguration.empty);
    final listener = ImageStreamListener(
      (info, _) {
        final w = info.image.width.toDouble();
        final h = info.image.height.toDouble();
        if (w > 0 && h > 0) {
          widget.onDecodedSize(Size(w, h));
        }
      },
      onError: (_, __) => widget.onFailed(),
    );
    _stream = stream;
    _listener = listener;
    stream.addListener(listener);
  }

  @override
  void dispose() {
    _clearStream();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final isDark = BotSeatTheme.of(context).isDark;
    final tileBg = isDark ? const Color(0x0FF5F5F5) : const Color(0x0F1C1C1C);
    final borderColor = isDark ? const Color(0x1AF5F5F5) : const Color(0x1F1C1C1C);

    return Semantics(
      button: widget.onTap != null,
      image: true,
      label: widget.attachment.name,
      child: GestureDetector(
        key: ValueKey<String>('message-image-tile-${widget.attachment.id}'),
        onTap: widget.onTap,
        onLongPress: widget.onLongPress,
        child: Container(
          width: widget.width,
          height: widget.height,
          clipBehavior: Clip.antiAlias,
          decoration: BoxDecoration(
            color: tileBg,
            borderRadius: BorderRadius.circular(widget.radius),
          ),
          foregroundDecoration: BoxDecoration(
            borderRadius: BorderRadius.circular(widget.radius),
            border: Border.all(color: borderColor, width: widget.hairlineWidth),
          ),
          child: widget.bytes != null && widget.bytes!.isNotEmpty
              ? Image.memory(
                  widget.bytes!,
                  fit: BoxFit.cover,
                  gaplessPlayback: true,
                  errorBuilder: (_, __, ___) {
                    widget.onFailed();
                    return const SizedBox.shrink();
                  },
                )
              : const SizedBox.shrink(),
        ),
      ),
    );
  }
}
