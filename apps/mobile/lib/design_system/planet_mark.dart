import 'dart:math' as math;

import 'package:flutter/widgets.dart';

import 'theme_tokens.dart';

/// The BotSeat logo: a monochrome planet whose ring passes behind and in front of
/// the disc, with two pill eyes cut out in the canvas colour.
///
/// The geometry is a 108-unit box and matches the Android launch glyph
/// (`res/drawable/splash_icon.xml`) and the iOS `LaunchGlyph` image, so the
/// native launch screen hands off to this widget without a visible jump.
class PlanetMark extends StatelessWidget {
  const PlanetMark({super.key, required this.size, required this.ink, required this.canvas});

  final double size;

  /// Colour of the disc and ring.
  final Color ink;

  /// Colour of the surface behind the mark; used for the eyes and the ring gap.
  final Color canvas;

  @override
  Widget build(BuildContext context) {
    return ExcludeSemantics(
      child: CustomPaint(
        size: Size.square(size),
        painter: PlanetMarkPainter(ink: ink, canvas: canvas),
      ),
    );
  }
}

class PlanetMarkPainter extends CustomPainter {
  const PlanetMarkPainter({required this.ink, required this.canvas});

  final Color ink;
  final Color canvas;

  static const double _tilt = -14 * math.pi / 180;

  @override
  void paint(Canvas canvas, Size size) {
    final u = math.min(size.width, size.height) / 108;
    Offset o(double x, double y) => Offset(x * u, y * u);

    final ringRect = o(16, 48) & Size(76 * u, 20 * u);
    final pivot = o(54, 58);
    Paint stroke(Color color, double width, StrokeCap cap) => Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = width * u
      ..strokeCap = cap
      ..isAntiAlias = true;

    void ring(double start, Paint paint) {
      canvas
        ..save()
        ..translate(pivot.dx, pivot.dy)
        ..rotate(_tilt)
        ..translate(-pivot.dx, -pivot.dy)
        ..drawArc(ringRect, start, math.pi, false, paint)
        ..restore();
    }

    // Back half of the ring, then the disc, then the front half with a gap so it reads as passing in front.
    ring(math.pi, stroke(ink, 3.2, StrokeCap.round));
    canvas.drawCircle(
        o(54, 52),
        24 * u,
        Paint()
          ..color = ink
          ..isAntiAlias = true);
    ring(0, stroke(this.canvas, 7.6, StrokeCap.butt));
    ring(0, stroke(ink, 3.2, StrokeCap.round));

    final eye = Paint()
      ..color = this.canvas
      ..isAntiAlias = true;
    for (final x in const <double>[46, 58]) {
      canvas.drawRRect(RRect.fromRectAndRadius(o(x, 45) & Size(5 * u, 12 * u), Radius.circular(2.5 * u)), eye);
    }
  }

  @override
  bool shouldRepaint(PlanetMarkPainter oldDelegate) => oldDelegate.ink != ink || oldDelegate.canvas != canvas;
}

/// Launch screen shown while the stored session is restored: the planet mark centred on the app
/// background with the wordmark fading in underneath. Native launch assets draw the same glyph
/// (130 logical px) at the same position, so only the wordmark appears to fade in.
class BotSeatLaunchSplash extends StatefulWidget {
  const BotSeatLaunchSplash({super.key});

  /// Glyph edge length; keep in step with the native launch glyph (108 units * 1.2).
  static const double glyphSize = 130;
  static const double _wordmarkGap = 20;

  @override
  State<BotSeatLaunchSplash> createState() => _BotSeatLaunchSplashState();
}

class _BotSeatLaunchSplashState extends State<BotSeatLaunchSplash> with SingleTickerProviderStateMixin {
  late final AnimationController _reveal =
      AnimationController(vsync: this, duration: const Duration(milliseconds: 450));
  late final Animation<double> _curve = CurvedAnimation(parent: _reveal, curve: Curves.fastOutSlowIn);

  @override
  void initState() {
    super.initState();
    Future<void>.delayed(const Duration(milliseconds: 120), () {
      if (mounted) _reveal.forward();
    });
  }

  @override
  void dispose() {
    _reveal.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final palette = BotSeatTheme.of(context).palette;
    return Semantics(
      label: 'BotSeat',
      child: Stack(
        alignment: Alignment.center,
        children: <Widget>[
          PlanetMark(size: BotSeatLaunchSplash.glyphSize, ink: palette.text, canvas: palette.background),
          // Anchored below the glyph so the glyph itself stays exactly centred.
          AnimatedBuilder(
            animation: _curve,
            builder: (context, child) => Transform.translate(
              offset: Offset(
                0,
                BotSeatLaunchSplash.glyphSize / 2 + BotSeatLaunchSplash._wordmarkGap + 14 + (1 - _curve.value) * 6,
              ),
              child: Opacity(opacity: _curve.value, child: child),
            ),
            child: Text(
              'BotSeat',
              style: TextStyle(
                color: palette.text,
                fontSize: 20,
                fontWeight: uiWeight(FontWeight.w600),
                letterSpacing: 1.2,
                decoration: TextDecoration.none,
              ),
            ),
          ),
        ],
      ),
    );
  }
}
