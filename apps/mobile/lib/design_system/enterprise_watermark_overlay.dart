import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/widgets.dart';

/// Effective watermark policy synchronized from Hub `/api/v1/me/effective-policy`.
class MobileWatermarkPolicy {
  const MobileWatermarkPolicy({
    required this.enabled,
    this.textTemplate = '{displayName} ({email}) · {date}',
    this.opacity = 0.10,
    this.angleDeg = -25,
    this.fontSizePx = 14,
    this.spacingPx = 220,
    this.includeMobile = true,
  });

  final bool enabled;
  final String textTemplate;
  final double opacity;
  final int angleDeg;
  final int fontSizePx;
  final int spacingPx;
  final bool includeMobile;

  factory MobileWatermarkPolicy.fromJson(Map<String, dynamic> json) {
    return MobileWatermarkPolicy(
      enabled: json['enabled'] == true,
      textTemplate: (json['textTemplate'] as String?) ?? '{displayName} ({email}) · {date}',
      opacity: ((json['opacity'] as num?) ?? 0.10).toDouble().clamp(0.03, 0.40),
      angleDeg: ((json['angleDeg'] as num?) ?? -25).toInt(),
      fontSizePx: ((json['fontSizePx'] as num?) ?? 14).toInt().clamp(10, 28),
      spacingPx: ((json['spacingPx'] as num?) ?? 220).toInt().clamp(120, 480),
      includeMobile: json['includeMobile'] != false,
    );
  }
}

/// Non-interactive tiled diagonal enterprise watermark (`Hub Spec 017`).
/// Never renders in Personal Space or when `includeMobile == false`.
class EnterpriseWatermarkOverlay extends StatefulWidget {
  const EnterpriseWatermarkOverlay({
    super.key,
    required this.active,
    required this.policy,
    required this.displayName,
    this.email = '',
    this.memberId = '',
    this.enterpriseName = '',
    this.clientType = 'mobile',
    required this.isDark,
  });

  final bool active;
  final MobileWatermarkPolicy? policy;
  final String displayName;
  final String email;
  final String memberId;
  final String enterpriseName;
  final String clientType;
  final bool isDark;

  static String formatTemplate(
    String template, {
    required String displayName,
    String email = '',
    String memberId = '',
    String enterpriseName = '',
    String clientType = 'mobile',
    DateTime? now,
  }) {
    final ts = now ?? DateTime.now();
    final date =
        '${ts.year.toString().padLeft(4, '0')}-${ts.month.toString().padLeft(2, '0')}-${ts.day.toString().padLeft(2, '0')}';
    final time =
        '${ts.hour.toString().padLeft(2, '0')}:${ts.minute.toString().padLeft(2, '0')}';
    final tpl = template.isEmpty ? '{displayName} ({email}) · {date}' : template;
    return tpl
        .replaceAll('{displayName}', displayName.trim().isEmpty ? 'Enterprise User' : displayName.trim())
        .replaceAll('{email}', email.trim())
        .replaceAll('{memberId}', memberId.trim())
        .replaceAll('{enterpriseName}', enterpriseName.trim())
        .replaceAll('{date}', date)
        .replaceAll('{time}', time)
        .replaceAll('{clientType}', clientType.trim());
  }

  @override
  State<EnterpriseWatermarkOverlay> createState() => _EnterpriseWatermarkOverlayState();
}

class _EnterpriseWatermarkOverlayState extends State<EnterpriseWatermarkOverlay> {
  Timer? _clockTimer;

  bool get _needsClock {
    final p = widget.policy;
    if (!widget.active || p == null || !p.enabled || !p.includeMobile) return false;
    return p.textTemplate.contains('{time}') || p.textTemplate.contains('{date}');
  }

  @override
  void initState() {
    super.initState();
    _scheduleClock();
  }

  @override
  void didUpdateWidget(covariant EnterpriseWatermarkOverlay oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.active != widget.active ||
        oldWidget.policy?.enabled != widget.policy?.enabled ||
        oldWidget.policy?.includeMobile != widget.policy?.includeMobile ||
        oldWidget.policy?.textTemplate != widget.policy?.textTemplate) {
      _scheduleClock();
    }
  }

  void _scheduleClock() {
    _clockTimer?.cancel();
    _clockTimer = null;
    if (!_needsClock) return;
    final now = DateTime.now();
    final msUntilNextMinute = (60 - now.second) * 1000 - now.millisecond + 50;
    _clockTimer = Timer(Duration(milliseconds: msUntilNextMinute.clamp(50, 61000)), () {
      if (!mounted) return;
      setState(() {});
      _scheduleClock();
    });
  }

  @override
  void dispose() {
    _clockTimer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = widget.policy;
    if (!widget.active || p == null || !p.enabled || !p.includeMobile) {
      return const SizedBox.shrink();
    }
    final text = EnterpriseWatermarkOverlay.formatTemplate(
      p.textTemplate,
      displayName: widget.displayName,
      email: widget.email,
      memberId: widget.memberId,
      enterpriseName: widget.enterpriseName,
      clientType: widget.clientType,
    );
    return Positioned.fill(
      child: IgnorePointer(
        ignoring: true,
        child: RepaintBoundary(
          child: CustomPaint(
            painter: _TiledWatermarkPainter(
              text: text,
              policy: p,
              isDark: widget.isDark,
            ),
          ),
        ),
      ),
    );
  }
}

class _TiledWatermarkPainter extends CustomPainter {
  _TiledWatermarkPainter({
    required this.text,
    required this.policy,
    required this.isDark,
  });

  final String text;
  final MobileWatermarkPolicy policy;
  final bool isDark;

  @override
  void paint(Canvas canvas, Size size) {
    final baseColor = isDark ? const Color(0xFFFFFFFF) : const Color(0xFF0F172A);
    final painter = TextPainter(
      text: TextSpan(
        text: text,
        style: TextStyle(
          color: baseColor.withValues(alpha: policy.opacity),
          fontSize: policy.fontSizePx.toDouble(),
          fontWeight: FontWeight.w500,
        ),
      ),
      textDirection: TextDirection.ltr,
      maxLines: 1,
    )..layout();

    final step = policy.spacingPx.toDouble();
    final radians = policy.angleDeg * math.pi / 180.0;
    for (double y = -step; y < size.height + step; y += step) {
      for (double x = -step; x < size.width + step; x += step) {
        canvas.save();
        canvas.translate(x, y);
        canvas.rotate(radians);
        painter.paint(canvas, Offset(-painter.width / 2, -painter.height / 2));
        canvas.restore();
      }
    }
  }

  @override
  bool shouldRepaint(covariant _TiledWatermarkPainter oldDelegate) {
    return oldDelegate.text != text ||
        oldDelegate.isDark != isDark ||
        oldDelegate.policy.opacity != policy.opacity ||
        oldDelegate.policy.angleDeg != policy.angleDeg ||
        oldDelegate.policy.spacingPx != policy.spacingPx ||
        oldDelegate.policy.fontSizePx != policy.fontSizePx;
  }
}
