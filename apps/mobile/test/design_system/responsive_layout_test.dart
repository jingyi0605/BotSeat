import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('BotSeatLayoutMetrics breakpoints and pane docking', () {
    test('390x844 iPhone is compact with no docked panes', () {
      const m = BotSeatLayoutMetrics(viewportSize: Size(390, 844));
      expect(m.viewportClass, ViewportClass.compact);
      expect(m.isCompact, isTrue);
      expect(m.isTablet, isFalse);
      expect(m.canDockSidebar, isFalse);
      expect(m.canDockInspector(sidebarDockedAndOpen: false), isFalse);
      expect(m.chatMaxWidth, double.infinity);
      expect(m.attachmentMaxWidth, 354.0);
      expect(m.sheetMaxWidth, 390.0);
    });

    test('768x1024 iPad portrait is medium: docks sidebar, floats inspector', () {
      const m = BotSeatLayoutMetrics(viewportSize: Size(768, 1024));
      expect(m.viewportClass, ViewportClass.medium);
      expect(m.isMedium, isTrue);
      expect(m.isTablet, isTrue);
      expect(m.canDockSidebar, isTrue); // 768 - 256 = 512 >= 480
      expect(m.canDockInspector(sidebarDockedAndOpen: true), isFalse);
      expect(m.canDockInspector(sidebarDockedAndOpen: false), isFalse);
      expect(m.chatMaxWidth, 780.0);
      expect(m.sheetMaxWidth, 560.0);
    });

    test('1024x1366 iPad 12.9 portrait: inspector floats with sidebar open, docks when collapsed', () {
      const m = BotSeatLayoutMetrics(viewportSize: Size(1024, 1366));
      expect(m.viewportClass, ViewportClass.expanded);
      expect(m.canDockSidebar, isTrue);
      // 1024 - 264 - 360 = 400 < 560 => floats
      expect(m.canDockInspector(sidebarDockedAndOpen: true), isFalse);
      // 1024 - 360 = 664 >= 560 => docks
      expect(m.canDockInspector(sidebarDockedAndOpen: false), isTrue);
    });

    test('1194x834 iPad 11 landscape and 1366x1024 iPad 13 landscape dock all three panes', () {
      const ipad11 = BotSeatLayoutMetrics(viewportSize: Size(1194, 834));
      expect(ipad11.viewportClass, ViewportClass.expanded);
      expect(ipad11.canDockSidebar, isTrue);
      // 1194 - 264 - 360 = 570 >= 560
      expect(ipad11.canDockInspector(sidebarDockedAndOpen: true), isTrue);

      const ipad13 = BotSeatLayoutMetrics(viewportSize: Size(1366, 1024));
      expect(ipad13.viewportClass, ViewportClass.expanded);
      expect(ipad13.canDockInspector(sidebarDockedAndOpen: true), isTrue);
      expect(ipad13.gridColumnsFor(1080), 3);
    });

    testWidgets('ResponsiveScope updates descendants when viewport resizes', (tester) async {
      late BotSeatLayoutMetrics observed;
      await tester.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(size: Size(390, 844)),
          child: ResponsiveScope(
            child: Builder(
              builder: (context) {
                observed = ResponsiveScope.of(context);
                return const SizedBox.shrink();
              },
            ),
          ),
        ),
      );
      expect(observed.isCompact, isTrue);

      await tester.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(size: Size(1194, 834)),
          child: ResponsiveScope(
            child: Builder(
              builder: (context) {
                observed = ResponsiveScope.of(context);
                return const SizedBox.shrink();
              },
            ),
          ),
        ),
      );
      expect(observed.isExpanded, isTrue);
      expect(observed.canDockInspector(sidebarDockedAndOpen: true), isTrue);
    });
  });
}
