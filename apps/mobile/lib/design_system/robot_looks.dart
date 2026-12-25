import 'dart:math' as math;

import 'package:flutter/widgets.dart';

/// Exact Dart port of desktop `apps/desktop/src/components/brand/robotLooks.ts`,
/// `apps/desktop/src/i18n/robotNames.ts`, and `RobotArt` in `BotAvatar.tsx`.
///
/// Ensures every bot without a custom uploaded photo renders the bit-for-bit
/// same procedural robot silhouette, headgear, visor, eyes, smile, cheeks,
/// and 16-color palette on both desktop and mobile.

enum RobotMotif {
  orbit,
  cat,
  bunny,
  bear,
  sprout,
  crown,
  star,
  twin,
  headphones,
  wings,
  bolt,
  propeller,
  flower,
  horns,
  fin,
  pixel,
}

/// Ordered regex hints matching desktop `robotNameHints` (`robotNames.ts`).
final Map<RobotMotif, RegExp> kRobotNameHints = <RobotMotif, RegExp>{
  RobotMotif.orbit: RegExp(r'轨道|卫星|宇宙|orbit|cosmo|atlas', caseSensitive: false),
  RobotMotif.cat: RegExp(r'猫|喵|狸|kitty|neko|\bcat\b', caseSensitive: false),
  RobotMotif.bunny: RegExp(r'兔|bunny|rabbit', caseSensitive: false),
  RobotMotif.bear: RegExp(r'熊|墨白|panda|bear', caseSensitive: false),
  RobotMotif.sprout: RegExp(r'芽|叶|禾|竹|草|树|sprout|leaf|juniper', caseSensitive: false),
  RobotMotif.crown: RegExp(r'王|皇|冠|公主|king|queen|crown|royal', caseSensitive: false),
  RobotMotif.star: RegExp(r'星|辰|nova|star|orion', caseSensitive: false),
  RobotMotif.twin: RegExp(r'信号|雷达|雷霆|radar|signal', caseSensitive: false),
  RobotMotif.headphones: RegExp(r'音|歌|乐队|回声|echo|beat|music', caseSensitive: false),
  RobotMotif.wings: RegExp(r'羽|翼|风|岚|wing|sky|breeze', caseSensitive: false),
  RobotMotif.bolt: RegExp(r'电|闪|光速|bolt|flash|volt', caseSensitive: false),
  RobotMotif.propeller: RegExp(r'飞|旋|航|pilot|aero', caseSensitive: false),
  RobotMotif.flower: RegExp(r'花|樱|桃|莲|rose|bloom|daisy', caseSensitive: false),
  RobotMotif.horns: RegExp(r'龙|角|牛|dragon|dino', caseSensitive: false),
  RobotMotif.fin: RegExp(r'鱼|鲸|海|浪|鲨|finley|ocean|whale', caseSensitive: false),
  RobotMotif.pixel: RegExp(r'像素|方块|积木|pixel|cube', caseSensitive: false),
};

/// Shell highlight, shell shadow, and visor face lights (exact desktop hexes).
@immutable
class RobotPalette {
  const RobotPalette(this.light, this.dark, this.lights);
  final Color light;
  final Color dark;
  final Color lights;
}

/// Ordered 16-color palette matching desktop `robotLooks.ts`.
const Map<String, RobotPalette> kRobotPalettes = <String, RobotPalette>{
  'indigo': RobotPalette(Color(0xFFA4ADFF), Color(0xFF4844CC), Color(0xFFBDEFFF)),
  'amber': RobotPalette(Color(0xFFFFDB80), Color(0xFFE7761C), Color(0xFFFFF0BD)),
  'orchid': RobotPalette(Color(0xFFF7A9ED), Color(0xFFA13CC5), Color(0xFFFFDCFB)),
  'teal': RobotPalette(Color(0xFF78F4DC), Color(0xFF087785), Color(0xFFAAFFEF)),
  'slate': RobotPalette(Color(0xFFCEDBED), Color(0xFF53627C), Color(0xFFD3EDFF)),
  'graphite': RobotPalette(Color(0xFF758399), Color(0xFF252C40), Color(0xFFACF6FF)),
  'pearl': RobotPalette(Color(0xFFFFFFFF), Color(0xFFA5B4CA), Color(0xFFCBF6FF)),
  'coral': RobotPalette(Color(0xFFFFA78B), Color(0xFFD73E51), Color(0xFFFFE7BC)),
  'mint': RobotPalette(Color(0xFFBCFFCC), Color(0xFF269675), Color(0xFFD8FFBE)),
  'sky': RobotPalette(Color(0xFF9BE6FF), Color(0xFF266AD3), Color(0xFFAFFFFF)),
  'lilac': RobotPalette(Color(0xFFE3C7FF), Color(0xFF7651CC), Color(0xFFFFE4FD)),
  'citrus': RobotPalette(Color(0xFFE6FF9A), Color(0xFF78AB26), Color(0xFFF4FFC9)),
  'rose': RobotPalette(Color(0xFFFFC3D7), Color(0xFFDF5086), Color(0xFFFFE3E9)),
  'copper': RobotPalette(Color(0xFFF5C7A2), Color(0xFF995335), Color(0xFFFFDFB5)),
  'lagoon': RobotPalette(Color(0xFF81DDE7), Color(0xFF255298), Color(0xFF9EF4FF)),
  'gold': RobotPalette(Color(0xFFFFF4A7), Color(0xFFD79626), Color(0xFFFFF5B9)),
};

const List<String> kRobotPaletteNames = <String>[
  'indigo',
  'amber',
  'orchid',
  'teal',
  'slate',
  'graphite',
  'pearl',
  'coral',
  'mint',
  'sky',
  'lilac',
  'citrus',
  'rose',
  'copper',
  'lagoon',
  'gold',
];

bool isRobotPaletteColor(String? color) => color != null && kRobotPalettes.containsKey(color);

RobotPalette robotPaletteFor(String? color) =>
    isRobotPaletteColor(color) ? kRobotPalettes[color]! : kRobotPalettes['indigo']!;

@immutable
class RobotParts {
  const RobotParts({
    required this.motif,
    required this.shell,
    required this.eyes,
    required this.smile,
    required this.cheeks,
  });

  final RobotMotif motif;
  final int shell;
  final int eyes;
  final int smile;
  final int cheeks;

  String encode() => 'robot-v1-${motif.name}-${shell % 4}${eyes % 8}${smile % 4}${cheeks % 4}';

  @override
  bool operator ==(Object other) =>
      other is RobotParts &&
      other.motif == motif &&
      other.shell == shell &&
      other.eyes == eyes &&
      other.smile == smile &&
      other.cheeks == cheeks;

  @override
  int get hashCode => Object.hash(motif, shell, eyes, smile, cheeks);
}

final RegExp _kRobotV1Pattern = RegExp(r'^robot-v1-([a-z]+)-([0-3])([0-7])([0-3])([0-3])$');

/// Decodes a persisted `robot-v1-<motif>-<shell><eyes><smile><cheeks>` string.
RobotParts? decodeRobotIcon(String? icon) {
  if (icon == null || icon.isEmpty) return null;
  final match = _kRobotV1Pattern.firstMatch(icon.trim());
  if (match == null) return null;
  final motifName = match.group(1)!;
  RobotMotif? motif;
  for (final candidate in RobotMotif.values) {
    if (candidate.name == motifName) {
      motif = candidate;
      break;
    }
  }
  if (motif == null) return null;
  return RobotParts(
    motif: motif,
    shell: int.parse(match.group(2)!),
    eyes: int.parse(match.group(3)!),
    smile: int.parse(match.group(4)!),
    cheeks: int.parse(match.group(5)!),
  );
}

/// 32-bit unsigned multiplication matching JS `Math.imul(a, b) >>> 0`.
int _imul32(int a, int b) {
  final aLo = a & 0xFFFF;
  final aHi = (a >> 16) & 0xFFFF;
  final bLo = b & 0xFFFF;
  final bHi = (b >> 16) & 0xFFFF;
  return ((aLo * bLo) + (((aHi * bLo + aLo * bHi) & 0xFFFF) << 16)) & 0xFFFFFFFF;
}

/// Exact port of desktop `nameSeed(name)` in `robotLooks.ts`.
int robotNameSeed(String name) {
  var hash = 2166136261;
  for (final cp in name.runes) {
    hash = _imul32((hash ^ cp) & 0xFFFFFFFF, 16777619);
  }
  hash = _imul32((hash ^ (hash >> 16)) & 0xFFFFFFFF, 0x45d9f3b);
  return (hash ^ (hash >> 16)) & 0xFFFFFFFF;
}

/// Deterministic robot look matching desktop `robotLook(name, variant)`.
({String icon, String color, RobotParts parts}) deriveRobotLook(String name, {int variant = 0}) {
  final normalized = name.trim();
  final seed = robotNameSeed(normalized);
  const motifs = RobotMotif.values;
  var hint = -1;
  for (var i = 0; i < motifs.length; i++) {
    if (kRobotNameHints[motifs[i]]!.hasMatch(normalized)) {
      hint = i;
      break;
    }
  }
  final motif = motifs[((hint < 0 ? seed : hint) + variant * 5) % motifs.length];
  final baseColor = (hint >= 0 && motifs[hint] == RobotMotif.bear)
      ? kRobotPaletteNames.indexOf('pearl')
      : (seed >> 8);
  final pass = variant ~/ motifs.length;
  final color = kRobotPaletteNames[(baseColor + variant * 7 + pass) % kRobotPaletteNames.length];
  final partsSeed = variant == 0 ? seed : robotNameSeed('$normalized:$variant');
  final parts = RobotParts(
    motif: motif,
    shell: (partsSeed >> 16) % 4,
    eyes: (partsSeed >> 20) % 8,
    smile: (partsSeed >> 24) % 4,
    cheeks: (partsSeed >> 28) % 4,
  );
  return (icon: parts.encode(), color: color, parts: parts);
}

/// Exact 112×112 Canvas port of desktop's `RobotArt` SVG in `BotAvatar.tsx`.
class RobotArtPainter extends CustomPainter {
  const RobotArtPainter({required this.parts, this.color});

  final RobotParts parts;
  final String? color;

  static const Color _ink = Color(0xFF202B40);
  static const List<double> _shellRadii = <double>[28, 36, 19, 12];

  Path _starPath() {
    return Path()
      ..moveTo(0, -11)
      ..lineTo(3, -4)
      ..lineTo(11, -3)
      ..lineTo(5, 2)
      ..lineTo(7, 10)
      ..lineTo(0, 6)
      ..lineTo(-7, 10)
      ..lineTo(-5, 2)
      ..lineTo(-11, -3)
      ..lineTo(-3, -4)
      ..close();
  }

  void _drawPair(Canvas canvas, void Function() draw) {
    draw();
    canvas.save();
    canvas.translate(112, 0);
    canvas.scale(-1, 1);
    draw();
    canvas.restore();
  }

  Paint _stroke(Color c, double width) => Paint()
    ..color = c
    ..style = PaintingStyle.stroke
    ..strokeWidth = width
    ..strokeCap = StrokeCap.round
    ..strokeJoin = StrokeJoin.round;

  Paint _fill(Color c) => Paint()..color = c;

  @override
  void paint(Canvas canvas, Size size) {
    final s = size.shortestSide / 112.0;
    canvas.save();
    canvas.translate((size.width - 112 * s) / 2, (size.height - 112 * s) / 2);
    canvas.scale(s);

    final palette = robotPaletteFor(color);
    final light = palette.light;
    final dark = palette.dark;
    final lights = palette.lights;
    final radius = _shellRadii[parts.shell % 4];

    final shellPaint = Paint()
      ..shader = LinearGradient(
        begin: Alignment.topLeft,
        end: const Alignment(-0.44, 1.0),
        colors: <Color>[light, dark],
      ).createShader(const Rect.fromLTWH(0, 0, 112, 112));

    // 1. Headgear
    _paintHeadgear(canvas, parts.motif, shellPaint, light);

    // 2. Side ears (omitted when motif == headphones)
    if (parts.motif != RobotMotif.headphones) {
      _drawPair(canvas, () {
        canvas.drawRRect(RRect.fromRectXY(const Rect.fromLTWH(4, 52, 16, 26), 8, 8), shellPaint);
        canvas.drawRRect(
          RRect.fromRectXY(const Rect.fromLTWH(7, 59, 3, 12), 1.5, 1.5),
          _fill(_ink.withValues(alpha: 0.55)),
        );
      });
    }

    // 3. Shell shadow + shell body
    canvas.drawRRect(RRect.fromRectXY(const Rect.fromLTWH(11, 28, 90, 76), radius, radius), _fill(dark));
    final bodyRRect = RRect.fromRectXY(const Rect.fromLTWH(11, 26, 90, 74), radius, radius);
    canvas.drawRRect(bodyRRect, shellPaint);
    canvas.drawRRect(bodyRRect, _stroke(const Color(0x47FFFFFF), 2));

    // 4. Visor
    final visorRect = const Rect.fromLTWH(20, 40, 72, 49);
    final visorRRect = RRect.fromRectXY(visorRect, radius * 0.68, radius * 0.68);
    final visorPaint = Paint()
      ..shader = const LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        colors: <Color>[Color(0xFF0C1425), Color(0xFF30415B)],
      ).createShader(visorRect);
    canvas.drawRRect(visorRRect, visorPaint);
    canvas.drawRRect(visorRRect, _stroke(light, 2));

    // 5. Visor glare
    final glare = Path()
      ..moveTo(36, 46)
      ..quadraticBezierTo(52, 43, 73, 46);
    canvas.drawPath(glare, _stroke(const Color(0x24FFFFFF), 3));

    // 6. Eyes
    canvas.save();
    canvas.translate(40, 61);
    _paintEye(canvas, parts.eyes, false, lights);
    canvas.restore();
    canvas.save();
    canvas.translate(72, 61);
    _paintEye(canvas, parts.eyes, true, lights);
    canvas.restore();

    // 7. Smile
    _paintSmile(canvas, parts.smile, lights);

    // 8. Cheeks
    _paintCheeks(canvas, parts.cheeks, lights);

    canvas.restore();
  }

  void _paintHeadgear(Canvas canvas, RobotMotif motif, Paint shellPaint, Color light) {
    switch (motif) {
      case RobotMotif.orbit:
        canvas.drawLine(const Offset(56, 34), const Offset(56, 15), _stroke(_ink, 5));
        canvas.drawCircle(const Offset(56, 15), 11, shellPaint);
        canvas.save();
        canvas.translate(56, 15);
        canvas.rotate(-18 * math.pi / 180);
        canvas.drawOval(
          Rect.fromCenter(center: Offset.zero, width: 38, height: 10),
          _stroke(const Color(0xFFFFE6A3), 3),
        );
        canvas.restore();
      case RobotMotif.cat:
        _drawPair(canvas, () {
          final ear = Path()
            ..moveTo(12, 60)
            ..quadraticBezierTo(8, 5, 18, 9)
            ..quadraticBezierTo(34, 14, 49, 34)
            ..close();
          canvas.drawPath(ear, shellPaint);
          final inner = Path()
            ..moveTo(19, 42)
            ..lineTo(18, 18)
            ..lineTo(37, 33)
            ..close();
          canvas.drawPath(inner, _fill(const Color(0xFFFFB4BB)));
        });
      case RobotMotif.bunny:
        _drawPair(canvas, () {
          canvas.save();
          canvas.translate(34, 26);
          canvas.rotate(-13 * math.pi / 180);
          canvas.translate(-34, -26);
          canvas.drawRRect(RRect.fromRectXY(const Rect.fromLTWH(24, 2, 20, 47), 10, 10), shellPaint);
          canvas.restore();
          canvas.drawLine(const Offset(31, 12), const Offset(36, 33), _stroke(const Color(0xFFFFD5DA), 7));
        });
      case RobotMotif.bear:
        _drawPair(canvas, () {
          canvas.drawCircle(const Offset(25, 30), 20, _fill(_ink));
          canvas.drawCircle(const Offset(25, 30), 20, _stroke(const Color(0xFF74849B), 1.5));
          canvas.drawCircle(const Offset(25, 30), 12, shellPaint);
        });
      case RobotMotif.sprout:
        final stem = Path()
          ..moveTo(56, 36)
          ..quadraticBezierTo(55, 21, 66, 16);
        canvas.drawPath(stem, _stroke(const Color(0xFF469F72), 5));
        final rightLeaf = Path()
          ..moveTo(56, 25)
          ..quadraticBezierTo(57, 4, 87, 5)
          ..quadraticBezierTo(83, 27, 56, 25);
        canvas.drawPath(rightLeaf, _fill(const Color(0xFF86DB86)));
        final leftLeaf = Path()
          ..moveTo(56, 28)
          ..quadraticBezierTo(52, 11, 29, 13)
          ..quadraticBezierTo(32, 30, 56, 28);
        canvas.drawPath(leftLeaf, _fill(const Color(0xFF47BD8B)));
      case RobotMotif.crown:
        final crown = Path()
          ..moveTo(36, 35)
          ..lineTo(30, 9)
          ..lineTo(46, 20)
          ..lineTo(56, 4)
          ..lineTo(66, 20)
          ..lineTo(82, 9)
          ..lineTo(76, 35)
          ..close();
        canvas.drawPath(crown, _fill(const Color(0xFFFFCC55)));
        canvas.drawPath(crown, _stroke(const Color(0xFFFFE698), 3));
        final gem = Path()
          ..moveTo(56, 16)
          ..lineTo(61, 22)
          ..lineTo(56, 28)
          ..lineTo(51, 22)
          ..close();
        canvas.drawPath(gem, _fill(const Color(0xFFE26A59)));
      case RobotMotif.star:
        final wire = Path()
          ..moveTo(53, 34)
          ..quadraticBezierTo(54, 12, 72, 17);
        canvas.drawPath(wire, _stroke(_ink, 4));
        canvas.save();
        canvas.translate(74, 17);
        canvas.rotate(10 * math.pi / 180);
        canvas.scale(1.35);
        final star = _starPath();
        canvas.drawPath(star, _fill(const Color(0xFFFFDA68)));
        canvas.drawPath(star, _stroke(const Color(0xFFFFF4AE), 1.5));
        canvas.restore();
      case RobotMotif.twin:
        _drawPair(canvas, () {
          canvas.drawLine(const Offset(37, 35), const Offset(23, 14), _stroke(_ink, 5));
          canvas.drawCircle(const Offset(23, 14), 9, shellPaint);
          canvas.drawCircle(const Offset(21, 12), 3, _fill(const Color(0xB3FFFFFF)));
        });
      case RobotMotif.headphones:
        final bandOuter = Path()
          ..moveTo(9, 69)
          ..cubicTo(4, -4, 108, -4, 103, 69);
        canvas.drawPath(bandOuter, _stroke(_ink, 10));
        final bandInner = Path()
          ..moveTo(9, 55)
          ..cubicTo(14, -2, 98, -2, 103, 55);
        canvas.drawPath(bandInner, _stroke(light, 4));
        _drawPair(canvas, () {
          final cup = RRect.fromRectXY(const Rect.fromLTWH(1, 48, 18, 38), 9, 9);
          canvas.drawRRect(cup, shellPaint);
          canvas.drawRRect(cup, _stroke(_ink, 2));
        });
      case RobotMotif.wings:
        _drawPair(canvas, () {
          final wing = Path()
            ..moveTo(27, 65)
            ..quadraticBezierTo(1, 57, 2, 24)
            ..lineTo(28, 41)
            ..lineTo(21, 22)
            ..lineTo(48, 36)
            ..close();
          canvas.drawPath(wing, shellPaint);
          canvas.drawPath(wing, _stroke(light, 2));
          canvas.drawLine(const Offset(9, 37), const Offset(24, 49), _stroke(const Color(0xB3FFFFFF), 3));
        });
      case RobotMotif.bolt:
        _drawPair(canvas, () {
          final bolt = Path()
            ..moveTo(28, 43)
            ..lineTo(10, 21)
            ..lineTo(21, 21)
            ..lineTo(16, 3)
            ..lineTo(45, 29)
            ..lineTo(32, 29)
            ..lineTo(40, 42)
            ..close();
          canvas.drawPath(bolt, _fill(const Color(0xFFFFCC52)));
          canvas.drawPath(bolt, _stroke(const Color(0xFFFFF0AD), 2));
        });
      case RobotMotif.propeller:
        canvas.drawLine(const Offset(56, 32), const Offset(56, 14), _stroke(_ink, 5));
        canvas.save();
        canvas.translate(56, 14);
        canvas.rotate(-10 * math.pi / 180);
        canvas.translate(-56, -14);
        _drawPair(canvas, () {
          final blade = Path()
            ..moveTo(56, 14)
            ..cubicTo(16, -10, 13, 35, 56, 14);
          canvas.drawPath(blade, shellPaint);
        });
        canvas.drawCircle(const Offset(56, 14), 6, _fill(const Color(0xFFFFD36A)));
        canvas.restore();
      case RobotMotif.flower:
        canvas.save();
        canvas.translate(38, 21);
        for (final deg in const <double>[0, 72, 144, 216, 288]) {
          canvas.save();
          canvas.rotate(deg * math.pi / 180);
          canvas.drawCircle(const Offset(0, -11), 8, _fill(const Color(0xFFFFACCC)));
          canvas.restore();
        }
        canvas.drawCircle(Offset.zero, 8, _fill(const Color(0xFFFFDF7D)));
        canvas.restore();
      case RobotMotif.horns:
        _drawPair(canvas, () {
          final horn = Path()
            ..moveTo(16, 49)
            ..quadraticBezierTo(4, 37, 14, 6)
            ..quadraticBezierTo(17, 24, 44, 27)
            ..close();
          canvas.drawPath(horn, shellPaint);
          canvas.drawLine(const Offset(12, 24), const Offset(20, 30), _stroke(const Color(0xFFFFF1CD), 4));
        });
      case RobotMotif.fin:
        final fin = Path()
          ..moveTo(33, 34)
          ..quadraticBezierTo(37, 9, 75, 4)
          ..quadraticBezierTo(63, 21, 81, 38)
          ..close();
        canvas.drawPath(fin, shellPaint);
      case RobotMotif.pixel:
        _drawPair(canvas, () {
          final px = Path()
            ..moveTo(31, 40)
            ..lineTo(31, 22)
            ..lineTo(19, 22)
            ..lineTo(19, 9)
            ..lineTo(32, 9)
            ..lineTo(32, 20)
            ..lineTo(44, 20)
            ..lineTo(44, 40)
            ..close();
          canvas.drawPath(px, shellPaint);
        });
    }
  }

  void _paintEye(Canvas canvas, int style, bool right, Color lights) {
    switch (style) {
      case 1:
        final arc = Path()
          ..moveTo(-7, 3)
          ..quadraticBezierTo(0, -11, 7, 3);
        canvas.drawPath(arc, _stroke(lights, 5));
        return;
      case 2:
        canvas.drawCircle(Offset.zero, 8, _fill(lights));
        canvas.drawCircle(const Offset(2, -2), 4, _fill(_ink));
        return;
      case 3:
        canvas.save();
        canvas.scale(0.85);
        canvas.drawPath(_starPath(), _fill(lights));
        canvas.restore();
        return;
      case 4:
        final heart = Path()
          ..moveTo(0, 8)
          ..cubicTo(-22, -6, -5, -14, 0, -6)
          ..cubicTo(5, -14, 22, -6, 0, 8);
        canvas.drawPath(heart, _fill(const Color(0xFFFFA1BC)));
        return;
      case 5:
        if (right) {
          final wink = Path()
            ..moveTo(-6, 0)
            ..lineTo(5, -4)
            ..moveTo(-6, 0)
            ..lineTo(5, 4);
          canvas.drawPath(wink, _stroke(lights, 4));
          return;
        }
      case 6:
        canvas.drawRect(const Rect.fromLTWH(-6, -7, 12, 14), _fill(lights));
        return;
      case 7:
        canvas.drawLine(const Offset(-7, 1), const Offset(7, 1), _stroke(lights, 6));
        return;
    }
    canvas.drawRRect(RRect.fromRectXY(const Rect.fromLTWH(-5.5, -9, 11, 18), 5.5, 5.5), _fill(lights));
  }

  void _paintSmile(Canvas canvas, int style, Color lights) {
    switch (style % 4) {
      case 0:
        final p = Path()
          ..moveTo(50, 74)
          ..quadraticBezierTo(56, 81, 62, 74);
        canvas.drawPath(p, _stroke(lights, 2.8));
      case 1:
        final p = Path()
          ..moveTo(48, 74)
          ..quadraticBezierTo(52, 80, 56, 74)
          ..quadraticBezierTo(60, 80, 64, 74);
        canvas.drawPath(p, _stroke(lights, 2.8));
      case 2:
        canvas.drawLine(const Offset(53, 76), const Offset(59, 76), _stroke(lights, 2.8));
      case 3:
        final p = Path()
          ..moveTo(50, 73)
          ..lineTo(62, 73)
          ..quadraticBezierTo(56, 85, 50, 73)
          ..close();
        canvas.drawPath(p, _fill(lights));
        canvas.drawPath(p, _stroke(lights, 2.8));
    }
  }

  void _paintCheeks(Canvas canvas, int style, Color lights) {
    switch (style % 4) {
      case 0:
        _drawPair(canvas, () {
          canvas.drawOval(
            Rect.fromCenter(center: const Offset(34, 74), width: 10, height: 5),
            _fill(const Color(0xFFFF9AAD)),
          );
        });
      case 1:
        _drawPair(canvas, () {
          final p = _stroke(const Color(0xFFFFBCA8), 2);
          canvas.drawLine(const Offset(32, 72), const Offset(30, 76), p);
          canvas.drawLine(const Offset(37, 72), const Offset(35, 76), p);
        });
      case 2:
        _drawPair(canvas, () {
          canvas.drawCircle(const Offset(33, 74), 2.5, _fill(lights));
        });
      default:
        break;
    }
  }

  @override
  bool shouldRepaint(RobotArtPainter oldDelegate) =>
      oldDelegate.parts != parts || oldDelegate.color != color;
}
