import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import 'glass_quality_controller.dart';
import 'robot_looks.dart';
import 'theme_tokens.dart';

/// Robot head shapes (mockup `kit.js`, original iOS `BotGlyph.swift`).
enum BotAvatarShape { bulb, visor, round, square, capsule }

/// Eight plastic avatar colors. `kit.js` names: amber = yellow,
/// cyan = teal, purple = violet, coral = orange, slate = graphite.
enum BotAvatarColor { amber, cyan, purple, green, blue, coral, slate, pink }

extension BotAvatarColorX on BotAvatarColor {
  /// Highlight / body / shade stops of the plastic gradient.
  List<Color> get stops {
    switch (this) {
      case BotAvatarColor.amber:
        return const <Color>[Color(0xFFFFF1A8), Color(0xFFFFD23F), Color(0xFFE0A800)];
      case BotAvatarColor.cyan:
        return const <Color>[Color(0xFF9FF0E3), Color(0xFF2FCBB6), Color(0xFF119A88)];
      case BotAvatarColor.purple:
        return const <Color>[Color(0xFFDCCBFF), Color(0xFFA183FF), Color(0xFF7650E0)];
      case BotAvatarColor.green:
        return const <Color>[Color(0xFFC7F2B8), Color(0xFF6FD36A), Color(0xFF2F9E4A)];
      case BotAvatarColor.blue:
        return const <Color>[Color(0xFFB5D8FF), Color(0xFF5EA4FF), Color(0xFF2A6FE0)];
      case BotAvatarColor.coral:
        return const <Color>[Color(0xFFFFD08A), Color(0xFFFF9A2E), Color(0xFFE9780F)];
      case BotAvatarColor.slate:
        return const <Color>[Color(0xFFD6D6DC), Color(0xFF9A9AA3), Color(0xFF5E5E66)];
      case BotAvatarColor.pink:
        return const <Color>[Color(0xFFFFD0E3), Color(0xFFFF86B4), Color(0xFFE1508A)];
    }
  }

  Color get body => stops[1];

  /// Parses both enum names and the original `kit.js` palette names.
  static BotAvatarColor parse(String raw) {
    switch (raw) {
      case 'yellow':
        return BotAvatarColor.amber;
      case 'teal':
        return BotAvatarColor.cyan;
      case 'violet':
        return BotAvatarColor.purple;
      case 'orange':
        return BotAvatarColor.coral;
      case 'graphite':
        return BotAvatarColor.slate;
    }
    return BotAvatarColor.values.firstWhere((c) => c.name == raw, orElse: () => BotAvatarColor.coral);
  }
}

/// Inherited resolver that lets any [BotAvatar] / [StackedGroupAvatar] read
/// downloaded server avatar bytes automatically without coupling `design_system`
/// to `AppController`.
class BotAvatarImageScope extends InheritedWidget {
  const BotAvatarImageScope({
    super.key,
    required this.version,
    required this.resolve,
    required super.child,
  });

  final int version;
  final Uint8List? Function(String? url) resolve;

  static Uint8List? resolveOf(BuildContext context, String? url) {
    if (url == null || url.isEmpty) return null;
    final scope = context.dependOnInheritedWidgetOfExactType<BotAvatarImageScope>();
    return scope?.resolve(url);
  }

  @override
  bool updateShouldNotify(BotAvatarImageScope oldWidget) =>
      oldWidget.version != version || oldWidget.resolve != resolve;
}

/// Shape + color pair, serialisable as `"coral:bulb"`, optionally carrying
/// desktop-unified `robot-v1-*` / custom `robotIcon`, 16-color `robotColor`,
/// `fallbackName`, and uploaded `avatarUrl` so desktop and mobile render
/// identical bot avatars.
@immutable
class BotAvatarSpec {
  const BotAvatarSpec(
    this.color,
    this.shape, {
    this.robotIcon,
    this.robotColor,
    this.fallbackName,
    this.avatarUrl,
  });

  final BotAvatarColor color;
  final BotAvatarShape shape;

  /// Persisted server `icon` (e.g. `robot-v1-bunny-1203`, emoji, or image URL).
  final String? robotIcon;

  /// Persisted server `color` from desktop's 16-color robot palette.
  final String? robotColor;

  /// Bot display name used ONLY for deterministic desktop `robotLook(name)`
  /// when both uploaded `avatarUrl` and explicit `robotIcon` are unset.
  final String? fallbackName;

  /// Authenticated server avatar path/URL (e.g. `/api/v0/bots/{id}/avatar`).
  final String? avatarUrl;

  factory BotAvatarSpec.parse(String raw) {
    final parts = raw.split(':');
    final color = BotAvatarColorX.parse(parts.first);
    final shape = parts.length > 1
        ? BotAvatarShape.values.firstWhere((s) => s.name == parts[1], orElse: () => BotAvatarShape.round)
        : BotAvatarShape.round;
    return BotAvatarSpec(color, shape);
  }

  /// Builds a desktop-parity avatar spec from server `bots` JSON fields.
  factory BotAvatarSpec.fromServer({
    String? icon,
    String? color,
    String? fallbackName,
    String? avatarUrl,
  }) {
    final trimmedIcon = icon?.trim();
    final trimmedColor = color?.trim();
    final trimmedName = fallbackName?.trim();
    final trimmedUrl = avatarUrl?.trim();
    final iconAsUrl = (trimmedIcon != null &&
            (trimmedIcon.startsWith('/') ||
                trimmedIcon.startsWith('http://') ||
                trimmedIcon.startsWith('https://') ||
                trimmedIcon.startsWith('data:image/')))
        ? trimmedIcon
        : null;
    final resolvedUrl = (trimmedUrl != null && trimmedUrl.isNotEmpty) ? trimmedUrl : iconAsUrl;
    final effectiveColorName = isRobotPaletteColor(trimmedColor)
        ? trimmedColor!
        : (trimmedName != null && trimmedName.isNotEmpty ? deriveRobotLook(trimmedName).color : 'indigo');
    return BotAvatarSpec(
      _legacyColorForPalette(effectiveColorName),
      BotAvatarShape.round,
      robotIcon: iconAsUrl != null ? null : (trimmedIcon != null && trimmedIcon.isNotEmpty ? trimmedIcon : null),
      robotColor: trimmedColor != null && trimmedColor.isNotEmpty ? trimmedColor : null,
      fallbackName: trimmedName != null && trimmedName.isNotEmpty ? trimmedName : null,
      avatarUrl: resolvedUrl,
    );
  }

  static BotAvatarColor _legacyColorForPalette(String name) {
    switch (name) {
      case 'amber':
      case 'gold':
      case 'citrus':
        return BotAvatarColor.amber;
      case 'teal':
      case 'lagoon':
        return BotAvatarColor.cyan;
      case 'indigo':
      case 'orchid':
      case 'lilac':
        return BotAvatarColor.purple;
      case 'mint':
        return BotAvatarColor.green;
      case 'sky':
        return BotAvatarColor.blue;
      case 'coral':
      case 'copper':
        return BotAvatarColor.coral;
      case 'rose':
        return BotAvatarColor.pink;
      case 'slate':
      case 'graphite':
      case 'pearl':
        return BotAvatarColor.slate;
      default:
        return BotAvatarColorX.parse(name);
    }
  }

  String get wire => '${color.name}:${shape.name}';

  @override
  bool operator ==(Object other) =>
      other is BotAvatarSpec &&
      other.color == color &&
      other.shape == shape &&
      other.robotIcon == robotIcon &&
      other.robotColor == robotColor &&
      other.fallbackName == fallbackName &&
      other.avatarUrl == avatarUrl;

  @override
  int get hashCode => Object.hash(color, shape, robotIcon, robotColor, fallbackName, avatarUrl);
}

/// Unified bot avatar matching desktop `BotAvatar.tsx` priority order:
/// 1) Uploaded custom photo (`imageBytes` or resolved `spec.avatarUrl`, `object-top`),
/// 2) Explicit persisted `robot-v1-*` vector robot (`RobotArtPainter`),
/// 2b) Explicit custom emoji/symbol `robotIcon` badge,
/// 3) Deterministic name-based `deriveRobotLook(fallbackName)` robot,
/// 4) Legacy 5-shape plastic robot for preview fixtures without desktop fields.
class BotAvatar extends StatelessWidget {
  const BotAvatar({
    super.key,
    required this.spec,
    this.size = BotSeatMetrics.listAvatar,
    this.active = false,
    this.showStateDot = false,
    this.semanticLabel,
    this.imageBytes,
  });

  BotAvatar.of({
    Key? key,
    required BotAvatarShape shape,
    required BotAvatarColor color,
    double size = BotSeatMetrics.listAvatar,
    bool active = false,
    Uint8List? imageBytes,
  }) : this(key: key, spec: BotAvatarSpec(color, shape), size: size, active: active, imageBytes: imageBytes);

  final BotAvatarSpec spec;
  final double size;

  /// Wraps the avatar in an [ActivePulseRing] (bot is working).
  final bool active;

  /// Small green online dot at the bottom-right.
  final bool showStateDot;
  final String? semanticLabel;

  /// Real uploaded avatar image bytes fetched from the server (when present).
  final Uint8List? imageBytes;

  Widget _buildVectorOrGlyph() {
    // Priority 2: Explicit persisted `robot-v1-*` icon (never recomputed from name).
    final explicitRobot = decodeRobotIcon(spec.robotIcon);
    if (explicitRobot != null) {
      return CustomPaint(
        painter: RobotArtPainter(parts: explicitRobot, color: spec.robotColor),
        isComplex: true,
      );
    }

    // Priority 2b: Explicit user-specified symbol/emoji in `robotIcon`.
    final customIcon = spec.robotIcon?.trim();
    if (customIcon != null && customIcon.isNotEmpty) {
      final badgeColor = robotPaletteFor(spec.robotColor).dark;
      return Container(
        width: size,
        height: size,
        decoration: BoxDecoration(color: badgeColor, shape: BoxShape.circle),
        alignment: Alignment.center,
        child: Text(
          customIcon,
          maxLines: 1,
          style: TextStyle(
            inherit: false,
            fontSize: math.max(12, (size * 0.52).roundToDouble()),
            fontWeight: uiWeight(FontWeight.w600),
            color: const Color(0xFFFFFFFF),
            height: 1.0,
          ),
        ),
      );
    }

    // Priority 3: Deterministic name-based robot ONLY when both photo and icon are unset.
    final name = spec.fallbackName?.trim();
    if (name != null && name.isNotEmpty) {
      final derived = deriveRobotLook(name);
      final resolvedColor = isRobotPaletteColor(spec.robotColor) ? spec.robotColor : derived.color;
      return CustomPaint(
        painter: RobotArtPainter(parts: derived.parts, color: resolvedColor),
        isComplex: true,
      );
    }

    // Legacy 5-shape plastic robot fallback (preview seeds & legacy callers).
    return CustomPaint(painter: BotAvatarPainter(spec), isComplex: true);
  }

  @override
  Widget build(BuildContext context) {
    final bytes = (imageBytes != null && imageBytes!.isNotEmpty)
        ? imageBytes
        : BotAvatarImageScope.resolveOf(context, spec.avatarUrl);
    final fallback = _buildVectorOrGlyph();
    Widget avatar = SizedBox.square(
      dimension: size,
      child: bytes != null && bytes.isNotEmpty
          ? ClipOval(
              child: Image.memory(
                bytes,
                width: size,
                height: size,
                fit: BoxFit.cover,
                alignment: Alignment.topCenter,
                gaplessPlayback: true,
                errorBuilder: (_, __, ___) => fallback,
              ),
            )
          : fallback,
    );
    if (showStateDot) {
      final p = BotSeatTheme.of(context).palette;
      final dot = size * 0.26;
      avatar = Stack(
        clipBehavior: Clip.none,
        children: <Widget>[
          avatar,
          Positioned(
            right: -1,
            bottom: 0,
            child: Container(
              width: dot,
              height: dot,
              decoration: BoxDecoration(
                color: p.okBright,
                shape: BoxShape.circle,
                border: Border.all(color: p.background, width: 2),
              ),
            ),
          ),
        ],
      );
    }
    if (active) avatar = ActivePulseRing(size: size, child: avatar);
    return Semantics(label: semanticLabel, image: true, child: avatar);
  }
}

/// Paints a single robot inside the given size (64-unit artwork scaled).
class BotAvatarPainter extends CustomPainter {
  BotAvatarPainter(this.spec);

  final BotAvatarSpec spec;

  static const Color _ink = Color(0xFF2B2B2F);

  @override
  void paint(Canvas canvas, Size size) {
    final s = size.shortestSide / 64.0;
    canvas.save();
    canvas.translate((size.width - 64 * s) / 2, (size.height - 64 * s) / 2);
    canvas.scale(s);
    final colors = spec.color.stops;
    final a = colors[0], b = colors[1], c = colors[2];

    // Ground shadow.
    canvas.drawOval(
      Rect.fromCenter(center: const Offset(32, 59), width: 34, height: 5.2),
      Paint()..color = const Color(0x1A000000),
    );

    Paint body(Rect bounds) => Paint()
      ..shader = LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        colors: <Color>[a, b, c],
        stops: const <double>[0, 0.55, 1],
      ).createShader(bounds);
    Paint sheen(Rect oval) => Paint()
      ..shader = const RadialGradient(
        center: Alignment(-0.3, -0.5),
        radius: 0.7,
        colors: <Color>[Color(0xD9FFFFFF), Color(0x00FFFFFF)],
      ).createShader(oval);
    final ink = Paint()..color = _ink;
    Paint stroke(Color color, double w) => Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = w
      ..strokeCap = StrokeCap.round;
    void oval(double cx, double cy, double rx, double ry, Paint p) =>
        canvas.drawOval(Rect.fromCenter(center: Offset(cx, cy), width: rx * 2, height: ry * 2), p);
    void rrect(double x, double y, double w, double h, double r, Paint p) =>
        canvas.drawRRect(RRect.fromRectXY(Rect.fromLTWH(x, y, w, h), r, r), p);

    switch (spec.shape) {
      case BotAvatarShape.bulb:
        final path = Path()
          ..moveTo(32, 6)
          ..cubicTo(44, 6, 52, 14.5, 52, 25.5)
          ..cubicTo(52, 32.9, 48.3, 37.5, 44.4, 40.9)
          ..cubicTo(42.8, 42.3, 42, 43.9, 42, 46)
          ..lineTo(42, 48)
          ..lineTo(22, 48)
          ..lineTo(22, 46)
          ..cubicTo(22, 43.9, 21.2, 42.3, 19.6, 40.9)
          ..cubicTo(15.7, 37.5, 12, 32.9, 12, 25.5)
          ..cubicTo(12, 14.5, 20, 6, 32, 6)
          ..close();
        canvas.drawPath(path, body(const Rect.fromLTWH(12, 6, 40, 42)));
        rrect(21, 48.5, 22, 9.5, 3.5, Paint()..color = c);
        final thread = stroke(const Color(0x8C3B2A10), 2);
        canvas.drawLine(const Offset(24, 51.5), const Offset(40, 51.5), thread);
        canvas.drawLine(const Offset(24, 55), const Offset(40, 55), thread);
        oval(25.5, 26, 3, 3.2, ink);
        oval(38.5, 26, 3, 3.2, ink);
        canvas.drawLine(const Offset(27.5, 35), const Offset(36.5, 35), stroke(_ink, 2.6));
        oval(24, 14.5, 9, 5.5, sheen(Rect.fromCenter(center: const Offset(24, 14.5), width: 18, height: 11)));
      case BotAvatarShape.visor:
        rrect(9, 13, 46, 40, 15, body(const Rect.fromLTWH(9, 13, 46, 40)));
        rrect(
          14,
          23,
          36,
          15,
          7.5,
          Paint()
            ..shader = const LinearGradient(
              begin: Alignment.topCenter,
              end: Alignment.bottomCenter,
              colors: <Color>[Color(0xFF3A3A40), Color(0xFF1B1B1F)],
            ).createShader(const Rect.fromLTWH(14, 23, 36, 15)),
        );
        rrect(20, 27.5, 8, 6, 3, Paint()..color = a);
        rrect(36, 27.5, 8, 6, 3, Paint()..color = a);
        canvas.drawLine(const Offset(27, 45.5), const Offset(37, 45.5), stroke(c, 2.4));
        rrect(4.5, 27, 5, 11, 2.5, Paint()..color = c);
        rrect(54.5, 27, 5, 11, 2.5, Paint()..color = c);
        oval(23, 18, 10, 4.5, sheen(Rect.fromCenter(center: const Offset(23, 18), width: 20, height: 9)));
      case BotAvatarShape.round:
        canvas.drawLine(const Offset(32, 4.5), const Offset(32, 10.5), stroke(c, 2.6));
        canvas.drawCircle(const Offset(32, 5), 3.4, Paint()..color = b);
        canvas.drawCircle(const Offset(32, 34), 23, body(Rect.fromCircle(center: const Offset(32, 34), radius: 23)));
        oval(24.5, 32, 3.4, 4, ink);
        oval(39.5, 32, 3.4, 4, ink);
        final white = Paint()..color = const Color(0xFFFFFFFF);
        canvas.drawCircle(const Offset(25.6, 30.6), 1.1, white);
        canvas.drawCircle(const Offset(40.6, 30.6), 1.1, white);
        final smile = Path()
          ..moveTo(27, 42.5)
          ..cubicTo(30, 44.9, 34, 44.9, 37, 42.5);
        canvas.drawPath(smile, stroke(_ink, 2.4));
        oval(25, 20, 10, 6, sheen(Rect.fromCenter(center: const Offset(25, 20), width: 20, height: 12)));
      case BotAvatarShape.square:
        rrect(13, 7, 38, 9, 4.5, Paint()..color = c.withValues(alpha: 0.9));
        rrect(8, 12, 48, 43, 13, body(const Rect.fromLTWH(8, 12, 48, 43)));
        final eyeWhite = Paint()..color = const Color(0xF2FFFFFF);
        canvas.drawCircle(const Offset(23, 31), 5, eyeWhite);
        canvas.drawCircle(const Offset(41, 31), 5, eyeWhite);
        canvas.drawCircle(const Offset(23.8, 31.6), 2.6, ink);
        canvas.drawCircle(const Offset(41.8, 31.6), 2.6, ink);
        rrect(25, 42, 14, 4, 2, Paint()..color = _ink.withValues(alpha: 0.85));
        oval(22, 18, 10, 4.5, sheen(Rect.fromCenter(center: const Offset(22, 18), width: 20, height: 9)));
      case BotAvatarShape.capsule:
        rrect(11, 8, 42, 48, 21, body(const Rect.fromLTWH(11, 8, 42, 48)));
        oval(25, 29, 3.2, 3.6, ink);
        oval(39, 29, 3.2, 3.6, ink);
        final blush = Paint()..color = const Color(0x59FFFFFF);
        oval(20, 37, 3.5, 2, blush);
        oval(44, 37, 3.5, 2, blush);
        canvas.drawLine(const Offset(28.5, 39.5), const Offset(35.5, 39.5), stroke(_ink, 2.4));
        oval(25, 16.5, 9, 5, sheen(Rect.fromCenter(center: const Offset(25, 16.5), width: 18, height: 10)));
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(BotAvatarPainter oldDelegate) => oldDelegate.spec != spec;
}

/// Multi-bot group chat avatar: 2 or 3 robots clustered on a surface disc.
class StackedGroupAvatar extends StatelessWidget {
  const StackedGroupAvatar({super.key, required this.members, this.size = BotSeatMetrics.listAvatar});

  final List<BotAvatarSpec> members;
  final double size;

  static const List<List<double>> _three = <List<double>>[
    <double>[0.2, 0.0, 0.56],
    <double>[-0.02, 0.42, 0.56],
    <double>[0.44, 0.42, 0.56],
  ];
  static const List<List<double>> _two = <List<double>>[
    <double>[0.02, 0.02, 0.6],
    <double>[0.38, 0.38, 0.6],
  ];

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final shown = members.take(3).toList();
    if (shown.length == 1) return BotAvatar(spec: shown.first, size: size);
    final layout = shown.length == 2 ? _two : _three;
    return SizedBox.square(
      dimension: size,
      child: Stack(
        clipBehavior: Clip.none,
        children: <Widget>[
          Positioned.fill(
            child: DecoratedBox(decoration: BoxDecoration(color: p.surface, shape: BoxShape.circle)),
          ),
          for (var i = 0; i < shown.length; i++)
            Positioned(
              left: layout[i][0] * size + size * 0.04,
              top: layout[i][1] * size + size * 0.04,
              width: layout[i][2] * size,
              height: layout[i][2] * size,
              child: BotAvatar(spec: shown[i], size: layout[i][2] * size),
            ),
        ],
      ),
    );
  }
}

/// Green breathing ring around a working bot. Collapses to a static ring when
/// motion is reduced or tickers are muted.
class ActivePulseRing extends StatefulWidget {
  const ActivePulseRing({super.key, required this.child, required this.size, this.color, this.animate = true});

  final Widget child;
  final double size;
  final Color? color;
  final bool animate;

  @override
  State<ActivePulseRing> createState() => _ActivePulseRingState();
}

class _ActivePulseRingState extends State<ActivePulseRing> with SingleTickerProviderStateMixin {
  late final AnimationController _controller =
      AnimationController(vsync: this, duration: const Duration(milliseconds: 1600));

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _sync();
  }

  @override
  void didUpdateWidget(ActivePulseRing oldWidget) {
    super.didUpdateWidget(oldWidget);
    _sync();
  }

  void _sync() {
    final reduce = GlassQualityScope.reduceMotionOf(context);
    if (widget.animate && !reduce) {
      if (!_controller.isAnimating) _controller.repeat();
    } else {
      _controller
        ..stop()
        ..value = 0;
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final color = widget.color ?? BotSeatTheme.of(context).palette.okBright;
    return SizedBox.square(
      dimension: widget.size,
      child: CustomPaint(
        key: const ValueKey<String>('active-pulse-ring'),
        foregroundPainter: _PulseRingPainter(animation: _controller, color: color),
        child: widget.child,
      ),
    );
  }
}

class _PulseRingPainter extends CustomPainter {
  _PulseRingPainter({required this.animation, required this.color}) : super(repaint: animation);

  final Animation<double> animation;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final center = size.center(Offset.zero);
    final radius = size.shortestSide / 2 + 5;
    final breathe = 0.5 + 0.5 * math.sin(animation.value * 2 * math.pi);
    canvas.drawCircle(
      center,
      radius,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 4 + 3 * breathe
        ..color = color.withValues(alpha: 0.18 + 0.2 * breathe)
        ..maskFilter = MaskFilter.blur(BlurStyle.normal, 4 + 3 * breathe),
    );
    canvas.drawCircle(
      center,
      radius,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2
        ..color = color.withValues(alpha: 0.85),
    );
  }

  @override
  bool shouldRepaint(_PulseRingPainter oldDelegate) => oldDelegate.color != color;
}
