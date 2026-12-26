import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/widgets.dart';

import 'calendar_tab.dart';
import 'goals_tab.dart';
import 'library_tab.dart';
import 'notes_tab.dart';
import 'outcome_sub_screens.dart';

/// The four bottom tabs of the Outcome workspace.
enum OutcomesTab { goals, calendar, notes, library }

extension OutcomesTabX on OutcomesTab {
  /// Query value used by `AppRoutes.outcomesPath(tab: ...)`.
  String get wire => name;

  static OutcomesTab parse(String? raw) {
    switch (raw) {
      case 'calendar':
        return OutcomesTab.calendar;
      case 'notes':
        return OutcomesTab.notes;
      case 'library':
        return OutcomesTab.library;
      default:
        return OutcomesTab.goals;
    }
  }
}

/// `/outcomes` — unified workspace shell (mockups 08 / 09 / 10). Only the
/// active tab is mounted, so the screen never holds more than two live glass
/// surfaces (top capsule row + bottom tab capsule with the `+` button) plus
/// one sheet.
class OutcomesWorkspaceScreen extends StatefulWidget {
  const OutcomesWorkspaceScreen({
    super.key,
    this.initialTab = OutcomesTab.goals,
    this.initialGoalsSegment = GoalsSegment.overview,
    this.calendarEnabled = true,
    this.libraryEnabled = true,
    this.enableSwipeBack = true,
    this.deepLinkOutcomeId,
    this.deepLinkDecisionId,
  });

  final OutcomesTab initialTab;
  final GoalsSegment initialGoalsSegment;

  /// False when the server reports the calendar feature off (404 / disabled).
  final bool calendarEnabled;

  /// False when the server reports the library feature off (404 / disabled).
  final bool libraryEnabled;

  /// Right swipe at the workspace root returns to the directory.
  final bool enableSwipeBack;

  /// Push / deep-link targets opened right after the workspace appears.
  final String? deepLinkOutcomeId;
  final String? deepLinkDecisionId;

  @override
  State<OutcomesWorkspaceScreen> createState() => OutcomesWorkspaceScreenState();
}

class OutcomesWorkspaceScreenState extends State<OutcomesWorkspaceScreen> {
  late OutcomesTab _tab = widget.initialTab;

  OutcomesTab get tab => _tab;

  @override
  void initState() {
    super.initState();
    if (widget.deepLinkOutcomeId != null || widget.deepLinkDecisionId != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        final navigator = Navigator.of(context);
        if (widget.deepLinkOutcomeId != null) {
          navigator.push(SpatialDepthPageRoute<void>(builder: (_) => OutcomeDetailScreen(outcomeId: widget.deepLinkOutcomeId!)));
        } else {
          navigator.push(SpatialDepthPageRoute<void>(builder: (_) => DecisionDetailScreen(decisionId: widget.deepLinkDecisionId!)));
        }
      });
    }
  }

  void selectTab(OutcomesTab tab) {
    if (tab == _tab) return;
    setState(() => _tab = tab);
  }

  void _openIntake() {
    Navigator.of(context).push(SpatialDepthPageRoute<void>(builder: (_) => const NewOutcomeScreen(), fullscreenDialog: true));
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final bottomBar = FloatingBottomCapsuleBar(
      key: const ValueKey<String>('outcomes-bottom-bar'),
      height: BotSeatMetrics.tabCapsuleHeight,
      children: <Widget>[
        Expanded(
          child: FloatingBottomTabCapsule(
            key: const ValueKey<String>('outcomes-tab-capsule'),
            items: <GlassTabItem>[
              GlassTabItem(icon: BotSeatIcons.target, label: s.outcomes),
              GlassTabItem(icon: BotSeatIcons.calendar, label: s.calendar),
              GlassTabItem(icon: BotSeatIcons.doc, label: s.tr('笔记', 'Notes')),
              GlassTabItem(icon: BotSeatIcons.book, label: s.library),
            ],
            selectedIndex: _tab.index,
            onChanged: (i) => selectTab(OutcomesTab.values[i]),
          ),
        ),
      ],
    );

    final Widget page;
    switch (_tab) {
      case OutcomesTab.goals:
        page = GoalsTab(
          key: const ValueKey<String>('goals-tab'),
          bottomBar: bottomBar,
          onOpenTab: selectTab,
          onAdd: _openIntake,
          initialSegment: widget.initialGoalsSegment,
        );
      case OutcomesTab.calendar:
        page = CalendarTab(
          key: const ValueKey<String>('calendar-tab'),
          bottomBar: bottomBar,
          enabled: widget.calendarEnabled,
          onOpenTab: selectTab,
          onAdd: _openIntake,
        );
      case OutcomesTab.notes:
        page = NotesTab(
          key: const ValueKey<String>('notes-tab'),
          bottomBar: bottomBar,
          onOpenTab: selectTab,
          onAdd: _openIntake,
        );
      case OutcomesTab.library:
        page = LibraryTab(
          key: const ValueKey<String>('library-tab'),
          bottomBar: bottomBar,
          enabled: widget.libraryEnabled,
          onOpenTab: selectTab,
          onAdd: _openIntake,
        );
    }

    return GlassBudgetScope(
      child: SymmetricDrawerHost(
        enabled: widget.enableSwipeBack,
        onSwipeRight: () => Navigator.of(context).maybePop(),
        child: page,
      ),
    );
  }
}
