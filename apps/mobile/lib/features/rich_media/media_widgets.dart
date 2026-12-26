import 'dart:math' as math;

import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import 'media_models.dart';

/// Paper-sheet file icon with a colored type badge (mockup `.file .fi`).
class FileTypeIcon extends StatelessWidget {
  const FileTypeIcon({super.key, required this.kind, this.width = 32, this.height = 39});

  final DocumentPreviewKind kind;
  final double width;
  final double height;

  @override
  Widget build(BuildContext context) {
    final dark = BotSeatTheme.of(context).isDark;
    return Container(
      width: width,
      height: height,
      padding: const EdgeInsets.only(bottom: 5),
      alignment: Alignment.bottomCenter,
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(6),
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: dark
              ? const <Color>[Color(0xFF3A3A3C), Color(0xFF2C2C2E)]
              : const <Color>[Color(0xFFFFFFFF), Color(0xFFF3F3F3)],
        ),
        boxShadow: const <BoxShadow>[
          BoxShadow(color: Color(0x1F000000), spreadRadius: 0.5),
          BoxShadow(color: Color(0x0F000000), blurRadius: 2, offset: Offset(0, 1)),
        ],
      ),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 3.5, vertical: 1),
        decoration: BoxDecoration(color: kind.badgeColor, borderRadius: BorderRadius.circular(2.5)),
        child: Text(
          kind.badge,
          maxLines: 1,
          style: TextStyle(
            inherit: false,
            fontSize: 7.5,
            fontWeight: uiWeight(FontWeight.w700),
            color: Color(0xFFFFFFFF),
            height: 1.1,
          ),
        ),
      ),
    );
  }
}

/// Media visual for both live downloaded image bytes and preview-mode artwork.
class MediaArtwork extends StatelessWidget {
  const MediaArtwork({
    super.key,
    required this.item,
    this.borderRadius = BorderRadius.zero,
    this.fit = BoxFit.cover,
  });

  final MediaItem item;
  final BorderRadius borderRadius;
  final BoxFit fit;

  @override
  Widget build(BuildContext context) {
    final bytes = item.imageBytes;
    if (bytes != null && bytes.isNotEmpty) {
      return ClipRRect(
        borderRadius: borderRadius,
        child: Image.memory(
          bytes,
          fit: fit,
          gaplessPlayback: true,
          errorBuilder: (_, __, ___) => CustomPaint(
            painter: MediaArtworkPainter(item.colors, video: item.isVideo),
            child: const SizedBox.expand(),
          ),
        ),
      );
    }
    return ClipRRect(
      borderRadius: borderRadius,
      child:
          CustomPaint(painter: MediaArtworkPainter(item.colors, video: item.isVideo), child: const SizedBox.expand()),
    );
  }
}

class MediaArtworkPainter extends CustomPainter {
  MediaArtworkPainter(this.colors, {this.video = false});

  final List<Color> colors;
  final bool video;

  @override
  void paint(Canvas canvas, Size size) {
    final rect = Offset.zero & size;
    if (colors.length >= 4) {
      _sunset(canvas, size);
      return;
    }
    canvas.drawRect(
      rect,
      Paint()
        ..shader = LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: colors.length >= 2 ? colors : <Color>[colors.first, colors.first],
        ).createShader(rect),
    );
    // Soft abstract shapes so thumbnails read as photos.
    final p = Paint()..color = const Color(0x22FFFFFF);
    canvas.drawCircle(Offset(size.width * 0.72, size.height * 0.32), size.shortestSide * 0.22, p);
    final hill = Path()
      ..moveTo(0, size.height * 0.78)
      ..quadraticBezierTo(size.width * 0.35, size.height * 0.58, size.width, size.height * 0.74)
      ..lineTo(size.width, size.height)
      ..lineTo(0, size.height)
      ..close();
    canvas.drawPath(hill, Paint()..color = const Color(0x26000000));
  }

  void _sunset(Canvas canvas, Size size) {
    final w = size.width, h = size.height;
    final rect = Offset.zero & size;
    canvas.drawRect(
      rect,
      Paint()
        ..shader = const LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[Color(0xFF1B2A55), Color(0xFF6B5EA8), Color(0xFFF19A6B), Color(0xFFFFD59A)],
          stops: <double>[0, 0.45, 0.72, 1],
        ).createShader(rect),
    );
    final sunCenter = Offset(w * 0.64, h * 0.57);
    canvas.drawCircle(
      sunCenter,
      w * 0.31,
      Paint()
        ..shader = const RadialGradient(
          colors: <Color>[Color(0xFFFFF4D6), Color(0xFFFFD08A), Color(0x00FFD08A)],
          stops: <double>[0, 0.4, 1],
        ).createShader(Rect.fromCircle(center: sunCenter, radius: w * 0.31)),
    );
    Path poly(List<double> pts) {
      final path = Path()..moveTo(pts[0] * w, pts[1] * h);
      for (var i = 2; i < pts.length; i += 2) {
        path.lineTo(pts[i] * w, pts[i + 1] * h);
      }
      return path..close();
    }

    canvas.drawPath(
      poly(<double>[
        0,
        .567,
        .155,
        .453,
        .282,
        .527,
        .436,
        .377,
        .591,
        .51,
        .741,
        .413,
        .891,
        .497,
        1,
        .453,
        1,
        .68,
        0,
        .68
      ]),
      Paint()..color = const Color(0xFF3B2F5E),
    );
    canvas.drawPath(
      poly(<double>[0, .623, .177, .547, .332, .603, .514, .51, .664, .593, .845, .53, 1, .583, 1, .7, 0, .7]),
      Paint()..color = const Color(0xFF241D3F),
    );
    final lake = Rect.fromLTWH(0, h * 0.68, w, h * 0.32);
    canvas.drawRect(
      lake,
      Paint()
        ..shader = const LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[Color(0xFFF0A77A), Color(0xFF2B2A52)],
        ).createShader(lake),
    );
    final ripple = Paint()
      ..color = const Color(0x8CFFE3B8)
      ..strokeWidth = 2.5
      ..strokeCap = StrokeCap.round;
    for (final r in const <List<double>>[
      <double>[.38, .89, .72],
      <double>[.46, .84, .757],
      <double>[.54, .77, .793],
      <double>[.30, .61, .84],
    ]) {
      canvas.drawLine(Offset(w * r[0], h * r[2]), Offset(w * r[1], h * r[2]), ripple);
    }
    final shore = Path()
      ..moveTo(0, h * 0.893)
      ..quadraticBezierTo(w * 0.255, h * 0.833, w * 0.509, h * 0.893)
      ..quadraticBezierTo(w * 0.76, h * 0.95, w, h * 0.883)
      ..lineTo(w, h)
      ..lineTo(0, h)
      ..close();
    canvas.drawPath(shore, Paint()..color = const Color(0xFF151229));
  }

  @override
  bool shouldRepaint(MediaArtworkPainter oldDelegate) =>
      !_listEq(oldDelegate.colors, colors) || oldDelegate.video != video;

  static bool _listEq(List<Color> a, List<Color> b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i] != b[i]) return false;
    }
    return true;
  }
}

/// Audio / voice-memo waveform bars. [progress] tints played bars; [phase]
/// animates live recording.
class WaveformPainter extends CustomPainter {
  WaveformPainter(
      {required this.color, required this.dimColor, this.progress = 1, this.phase, this.barCount = 48, this.seed = 7});

  final Color color;
  final Color dimColor;
  final double progress;
  final double? phase;
  final int barCount;
  final int seed;

  @override
  void paint(Canvas canvas, Size size) {
    final gap = 2.0;
    final barW = math.max(1.5, (size.width - gap * (barCount - 1)) / barCount);
    final rnd = math.Random(seed);
    for (var i = 0; i < barCount; i++) {
      var amp = 0.25 + rnd.nextDouble() * 0.75;
      final ph = phase;
      if (ph != null) {
        amp = 0.2 + 0.8 * (0.5 + 0.5 * math.sin(ph * math.pi * 2 + i * 0.55)) * (0.5 + 0.5 * rnd.nextDouble());
      }
      final h = math.max(3.0, amp * size.height);
      final x = i * (barW + gap);
      final played = (i + 0.5) / barCount <= progress;
      canvas.drawRRect(
        RRect.fromRectAndRadius(Rect.fromLTWH(x, (size.height - h) / 2, barW, h), Radius.circular(barW / 2)),
        Paint()..color = played ? color : dimColor,
      );
    }
  }

  @override
  bool shouldRepaint(WaveformPainter oldDelegate) =>
      oldDelegate.progress != progress ||
      oldDelegate.phase != phase ||
      oldDelegate.color != color ||
      oldDelegate.dimColor != dimColor;
}

String formatDuration(Duration d) {
  final m = d.inMinutes;
  final s = d.inSeconds % 60;
  return '$m:${s.toString().padLeft(2, '0')}';
}
