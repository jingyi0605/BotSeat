import 'package:botseat_mobile/design_system/enterprise_watermark_overlay.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('EnterpriseWatermarkOverlay.formatTemplate formats all tokens including minute-precision {time}', () {
    final text = EnterpriseWatermarkOverlay.formatTemplate(
      '{displayName} · {email} · {memberId} · {enterpriseName} · {date} {time} · {clientType}',
      displayName: '周明远',
      email: 'mingyuan@acme.local',
      memberId: 'mem-42',
      enterpriseName: '星河科技',
      clientType: 'mobile',
      now: DateTime(2027, 1, 1, 8, 7, 59),
    );
    expect(
      text,
      '周明远 · mingyuan@acme.local · mem-42 · 星河科技 · 2027-01-01 08:07 · mobile',
    );
  });

  testWidgets('EnterpriseWatermarkOverlay renders only when active, enabled, and includeMobile is true',
      (WidgetTester tester) async {
    const policy = MobileWatermarkPolicy(
      enabled: true,
      textTemplate: '{displayName} · {date} {time}',
      includeMobile: true,
    );

    await tester.pumpWidget(
      const Directionality(
        textDirection: TextDirection.ltr,
        child: Stack(
          children: <Widget>[
            EnterpriseWatermarkOverlay(
              active: true,
              policy: policy,
              displayName: '周明远',
              email: 'mingyuan@acme.local',
              memberId: 'mem-42',
              enterpriseName: '星河科技',
              isDark: false,
            ),
          ],
        ),
      ),
    );
    expect(find.byType(CustomPaint), findsOneWidget);

    await tester.pumpWidget(
      const Directionality(
        textDirection: TextDirection.ltr,
        child: Stack(
          children: <Widget>[
            EnterpriseWatermarkOverlay(
              active: false,
              policy: policy,
              displayName: '周明远',
              isDark: false,
            ),
          ],
        ),
      ),
    );
    expect(find.byType(CustomPaint), findsNothing);
  });
}
