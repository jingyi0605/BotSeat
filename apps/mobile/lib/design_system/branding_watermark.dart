import 'dart:math' as math;

import 'package:flutter/widgets.dart';

/// Non-interactive diagonal watermark overlay rendered exclusively in Enterprise Spaces
/// when enabled by the enterprise administrator (Spec 018 P1).
class BrandingWatermarkOverlay extends StatelessWidget {
  const BrandingWatermarkOverlay({
    super.key,
    required this.text,
    this.opacity = 0.08,
    this.angleDegrees = -24,
  });

  final String text;
  final double opacity;
  final int angleDegrees;

  @override
  Widget build(BuildContext context) {
    final trimmed = text.trim();
    if (trimmed.isEmpty) return const SizedBox.shrink();
    return Positioned.fill(
      child: IgnorePointer(
        child: ExcludeSemantics(
          child: CustomPaint(
            key: const ValueKey<String>('enterprise-branding-watermark'),
            painter: _WatermarkPainter(
              text: trimmed,
              opacity: opacity.clamp(0.03, 0.20),
              angleRad: angleDegrees.clamp(-60, 60) * math.pi / 180.0,
            ),
          ),
        ),
      ),
    );
  }
}

class _WatermarkPainter extends CustomPainter {
  const _WatermarkPainter({
    required this.text,
    required this.opacity,
    required this.angleRad,
  });

  final String text;
  final double opacity;
  final double angleRad;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final tp = TextPainter(
      text: TextSpan(
        text: text,
        style: TextStyle(
          color: const Color(0xFF808898).withValues(alpha: opacity),
          fontSize: 12.5,
          fontWeight: FontWeight.w600,
          decoration: TextDecoration.none,
        ),
      ),
      textDirection: TextDirection.ltr,
      maxLines: 1,
    )..layout(maxWidth: 260);

    const stepX = 240.0;
    const stepY = 150.0;
    canvas.save();
    canvas.clipRect(Offset.zero & size);
    for (double y = -stepY; y < size.height + stepY; y += stepY) {
      for (double x = -stepX; x < size.width + stepX; x += stepX) {
        canvas.save();
        canvas.translate(x, y);
        canvas.rotate(angleRad);
        tp.paint(canvas, Offset(-tp.width / 2, -tp.height / 2));
        canvas.restore();
      }
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_WatermarkPainter oldDelegate) =>
      oldDelegate.text != text ||
      oldDelegate.opacity != opacity ||
      oldDelegate.angleRad != angleRad;
}
