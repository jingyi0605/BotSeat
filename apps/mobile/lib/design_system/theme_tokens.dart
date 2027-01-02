import 'package:flutter/foundation.dart' show TargetPlatform, defaultTargetPlatform;
import 'package:flutter/widgets.dart';

/// Android vendor system fonts (MiSans etc.) render w600+ much heavier than PingFang on iOS, so on Android
/// every weight from w600 up is shifted one step lighter (w600 -> w500, w700 -> w600). Other platforms keep
/// the requested weight. Use this for any direct `fontWeight:` that is semibold or heavier.
FontWeight uiWeight(FontWeight weight) {
  if (defaultTargetPlatform == TargetPlatform.android && weight.value >= 600) {
    return FontWeight.values[weight.value ~/ 100 - 2];
  }
  return weight;
}

/// Accent colors available to the user (design.md §3.2.5). Accents only tint
/// small affordances: the active tab drop, toggles, focus rings and pulses.
/// Large buttons stay black / white regardless of the accent.
enum AccentColor { black, blue, purple, green }

/// Global display density mode for mobile screens (default: [normal]).
enum DisplayMode { normal, compact }

/// Spacing, sizing and text-scale tokens controlled by [DisplayMode].
/// [compact] preserves the original high-density flagship metrics; [normal]
/// provides comfortable standard mobile density with larger typography and
/// breathing room across lists, cards, controls and chat transcripts.
@immutable
class BotSeatDensity {
  const BotSeatDensity({
    required this.mode,
    required this.textScale,
    required this.rowVerticalPadding,
    required this.rowContentGap,
    required this.listAvatar,
    required this.pinnedAvatar,
    required this.groupedRowMinHeight,
    required this.groupedRowVerticalPadding,
    required this.groupedRowSubtitleGap,
    required this.groupedIconBox,
    required this.groupedIconSize,
    required this.groupHeaderTop,
    required this.groupHeaderBottom,
    required this.sectionHeaderTop,
    required this.sectionHeaderBottom,
    required this.cardPadding,
    required this.searchHeight,
    required this.segmentHeight,
    required this.chipHeight,
    required this.tagHeight,
    required this.tagPaddingX,
    required this.badgeHeight,
    required this.compactButtonHeight,
    required this.chatBubblePaddingH,
    required this.chatBubblePaddingV,
    required this.chatMessageGap,
    required this.chatSameAuthorAssistantGap,
    required this.chatSameAuthorUserGap,
    required this.chatTimeDividerGap,
    required this.markdownParagraphGap,
    required this.markdownHeadingGap,
    required this.markdownListItemGap,
  });

  final DisplayMode mode;
  final double textScale;
  final double rowVerticalPadding;
  final double rowContentGap;
  final double listAvatar;
  final double pinnedAvatar;
  final double groupedRowMinHeight;
  final double groupedRowVerticalPadding;
  final double groupedRowSubtitleGap;
  final double groupedIconBox;
  final double groupedIconSize;
  final double groupHeaderTop;
  final double groupHeaderBottom;
  final double sectionHeaderTop;
  final double sectionHeaderBottom;
  final double cardPadding;
  final double searchHeight;
  final double segmentHeight;
  final double chipHeight;
  final double tagHeight;
  final double tagPaddingX;
  final double badgeHeight;
  final double compactButtonHeight;
  final double chatBubblePaddingH;
  final double chatBubblePaddingV;
  final double chatMessageGap;
  final double chatSameAuthorAssistantGap;
  final double chatSameAuthorUserGap;
  final double chatTimeDividerGap;
  final double markdownParagraphGap;
  final double markdownHeadingGap;
  final double markdownListItemGap;

  bool get isCompact => mode == DisplayMode.compact;

  /// Original high-density flagship metrics.
  static const BotSeatDensity compact = BotSeatDensity(
    mode: DisplayMode.compact,
    textScale: 1.0,
    rowVerticalPadding: BotSeatMetrics.rowVerticalPadding,
    rowContentGap: 2,
    listAvatar: BotSeatMetrics.listAvatar,
    pinnedAvatar: BotSeatMetrics.pinnedAvatar,
    groupedRowMinHeight: BotSeatMetrics.groupedRowMinHeight,
    groupedRowVerticalPadding: 9,
    groupedRowSubtitleGap: 1,
    groupedIconBox: BotSeatMetrics.groupedIconBox,
    groupedIconSize: 17,
    groupHeaderTop: 15,
    groupHeaderBottom: 5,
    sectionHeaderTop: 13,
    sectionHeaderBottom: 6,
    cardPadding: 14,
    searchHeight: BotSeatMetrics.searchHeight,
    segmentHeight: BotSeatMetrics.segmentHeight,
    chipHeight: BotSeatMetrics.chipHeight,
    tagHeight: BotSeatMetrics.tagHeight,
    tagPaddingX: 6,
    badgeHeight: 18,
    compactButtonHeight: 30,
    chatBubblePaddingH: 14,
    chatBubblePaddingV: 9.5,
    chatMessageGap: 20,
    chatSameAuthorAssistantGap: 16,
    chatSameAuthorUserGap: 6,
    chatTimeDividerGap: 10,
    markdownParagraphGap: 11,
    markdownHeadingGap: 15,
    markdownListItemGap: 6,
  );

  /// Standard comfortable mobile density (default).
  static const BotSeatDensity normal = BotSeatDensity(
    mode: DisplayMode.normal,
    textScale: 1.12,
    rowVerticalPadding: 12,
    rowContentGap: 4,
    listAvatar: 48,
    pinnedAvatar: 68,
    groupedRowMinHeight: 52,
    groupedRowVerticalPadding: 12,
    groupedRowSubtitleGap: 2.5,
    groupedIconBox: 32,
    groupedIconSize: 19,
    groupHeaderTop: 19,
    groupHeaderBottom: 7,
    sectionHeaderTop: 17,
    sectionHeaderBottom: 8,
    cardPadding: 16,
    searchHeight: 40,
    segmentHeight: 33,
    chipHeight: 34,
    tagHeight: 21,
    tagPaddingX: 7,
    badgeHeight: 20,
    compactButtonHeight: 34,
    chatBubblePaddingH: 16,
    chatBubblePaddingV: 11.5,
    chatMessageGap: 24,
    chatSameAuthorAssistantGap: 19,
    chatSameAuthorUserGap: 8,
    chatTimeDividerGap: 12,
    markdownParagraphGap: 14,
    markdownHeadingGap: 18,
    markdownListItemGap: 8,
  );

  static BotSeatDensity of(DisplayMode mode) => mode == DisplayMode.compact ? compact : normal;
}

/// Semantic tones for status badges (pending approval blue, pending decision
/// orange, pending acceptance purple, todo green, overdue red).
enum StatusTone {
  pendingApproval,
  pendingDecision,
  pendingAcceptance,
  todo,
  overdue,
  neutral,
  success,
}

/// Calendar entry kinds shown as colored dots in the outcomes calendar.
enum CalendarEventKind { goalDue, routine, humanTask, todo, external }

/// WCAG relative-luminance contrast ratio between two opaque colors.
double contrastRatio(Color a, Color b) {
  final la = a.computeLuminance();
  final lb = b.computeLuminance();
  final hi = la > lb ? la : lb;
  final lo = la > lb ? lb : la;
  return (hi + 0.05) / (lo + 0.05);
}

/// Composites a translucent [foreground] over an opaque [background].
Color compositeOver(Color foreground, Color background) {
  return Color.alphaBlend(foreground, background);
}

/// Base monochrome palette mirroring the original iOS `NativePalette` and the
/// approved mockup `glass.css` tokens (Ceramic light / Obsidian dark).
@immutable
class BotSeatPalette {
  const BotSeatPalette({
    required this.brightness,
    required this.background,
    required this.surface,
    required this.card,
    required this.text,
    required this.text2,
    required this.muted,
    required this.faint,
    required this.hairline,
    required this.separator,
    required this.userBubble,
    required this.userBubbleText,
    required this.link,
    required this.chatInsertion,
    required this.unread,
    required this.ok,
    required this.okBright,
    required this.warn,
    required this.danger,
    required this.notification,
    required this.primary,
    required this.onPrimary,
    required this.settingsBackground,
    required this.settingsSurface,
    required this.settingsBorder,
    required this.segmentThumb,
    required this.toggleOff,
  });

  final Brightness brightness;
  final Color background;
  final Color surface;
  final Color card;
  final Color text;
  final Color text2;
  final Color muted;
  final Color faint;
  final Color hairline;
  final Color separator;
  final Color userBubble;
  final Color userBubbleText;
  final Color link;
  final Color chatInsertion;
  final Color unread;
  final Color ok;
  final Color okBright;
  final Color warn;
  final Color danger;
  final Color notification;
  final Color primary;
  final Color onPrimary;
  final Color settingsBackground;
  final Color settingsSurface;
  final Color settingsBorder;
  final Color segmentThumb;
  final Color toggleOff;

  bool get isDark => brightness == Brightness.dark;

  /// Ceramic Light (`#FCFCFC` canvas, `#F2F2F7` grouped background).
  static const BotSeatPalette light = BotSeatPalette(
    brightness: Brightness.light,
    background: Color(0xFFFCFCFC),
    surface: Color(0xFFF2F2F2),
    card: Color(0xFFFFFFFF),
    text: Color(0xFF000000),
    text2: Color(0xFF3C3C43),
    muted: Color(0xFF8E8E8E),
    faint: Color(0xFFBFBFBF),
    hairline: Color(0x12000000),
    separator: Color(0xFFE4E4E4),
    userBubble: Color(0xFF1C1C1C),
    userBubbleText: Color(0xFFFFFFFF),
    link: Color(0xFF016CEC),
    chatInsertion: Color(0xFF016CEC),
    unread: Color(0xFF0E6DD2),
    ok: Color(0xFF347D5B),
    okBright: Color(0xFF34C759),
    warn: Color(0xFFE8890C),
    danger: Color(0xFFC83A3A),
    notification: Color(0xFFFF3B30),
    primary: Color(0xFF000000),
    onPrimary: Color(0xFFFFFFFF),
    settingsBackground: Color(0xFFF2F2F7),
    settingsSurface: Color(0xFFFFFFFF),
    settingsBorder: Color(0xFFE4E4E8),
    segmentThumb: Color(0xFFFFFFFF),
    toggleOff: Color(0xFFE9E9EB),
  );

  /// Obsidian Dark (`#141414` canvas, `#1C1C1C` grouped background).
  static const BotSeatPalette dark = BotSeatPalette(
    brightness: Brightness.dark,
    background: Color(0xFF141414),
    surface: Color(0xFF202020),
    card: Color(0xFF1C1C1E),
    text: Color(0xFFFFFFFF),
    text2: Color(0xFFD1D1D6),
    muted: Color(0xFF8E8E93),
    faint: Color(0xFF666666),
    hairline: Color(0x14FFFFFF),
    separator: Color(0xFF343434),
    userBubble: Color(0x2EFFFFFF),
    userBubbleText: Color(0xFFF5F5F5),
    link: Color(0xFF016CEC),
    chatInsertion: Color(0xFF395FF1),
    unread: Color(0xFF0E6DD2),
    ok: Color(0xFF559978),
    okBright: Color(0xFF34C759),
    warn: Color(0xFFFF9F0A),
    danger: Color(0xFFF48182),
    notification: Color(0xFFFF453A),
    primary: Color(0xFFFFFFFF),
    onPrimary: Color(0xFF000000),
    settingsBackground: Color(0xFF1C1C1C),
    settingsSurface: Color(0xFF272629),
    settingsBorder: Color(0xFF333235),
    segmentThumb: Color(0xFF3A3A3C),
    toggleOff: Color(0xFF39393D),
  );

  static BotSeatPalette of(Brightness brightness) => brightness == Brightness.dark ? dark : light;

  /// Foreground / background pair for a status badge.
  StatusColors status(StatusTone tone) {
    switch (tone) {
      case StatusTone.pendingApproval:
        return isDark
            ? const StatusColors(Color(0xFF7AB4FF), Color(0x29016CEC))
            : const StatusColors(Color(0xFF0A5FC8), Color(0x1A016CEC));
      case StatusTone.pendingDecision:
        return isDark
            ? const StatusColors(Color(0xFFFFB35C), Color(0x29E8890C))
            : const StatusColors(Color(0xFFA15A07), Color(0x1FE8890C)); // mock #B8690A darkened to AA
      case StatusTone.pendingAcceptance:
        return isDark
            ? const StatusColors(Color(0xFFB9A0FF), Color(0x2E7B4FD1))
            : const StatusColors(Color(0xFF6A41B8), Color(0x1C7B4FD1));
      case StatusTone.todo:
      case StatusTone.success:
        return isDark
            ? const StatusColors(Color(0xFF74D1A2), Color(0x29347D5B))
            : const StatusColors(Color(0xFF2C6B4D), Color(0x1F347D5B));
      case StatusTone.overdue:
        return isDark
            ? const StatusColors(Color(0xFFFF8F8F), Color(0x29C83A3A))
            : const StatusColors(Color(0xFFB42F2F), Color(0x1AC83A3A));
      case StatusTone.neutral:
        // Slightly darker than `muted` in light mode to keep tags at AA.
        return StatusColors(isDark ? muted : const Color(0xFF6B6B70), surface);
    }
  }

  /// Dot color for a calendar entry kind (legend in the calendar mockup).
  Color calendarKind(CalendarEventKind kind) {
    switch (kind) {
      case CalendarEventKind.goalDue:
        return const Color(0xFFFF453A);
      case CalendarEventKind.routine:
        return unread;
      case CalendarEventKind.humanTask:
        return const Color(0xFFFF9F0A);
      case CalendarEventKind.todo:
        return okBright;
      case CalendarEventKind.external:
        return isDark ? const Color(0xFFB9A0FF) : const Color(0xFF7B4FD1);
    }
  }
}

@immutable
class StatusColors {
  const StatusColors(this.foreground, this.background);
  final Color foreground;
  final Color background;
}

/// Resolved accent color pair for the current brightness.
@immutable
class AccentTokens {
  const AccentTokens({
    required this.accent,
    required this.color,
    required this.onColor,
    required this.userBubble,
    required this.userBubbleText,
    required this.dropIndicator,
  });

  final AccentColor accent;

  /// Accent fill (toggles, focus, active pulses).
  final Color color;

  /// Text / icon color drawn on top of [color].
  final Color onColor;

  /// User message bubble fill for this accent.
  final Color userBubble;
  final Color userBubbleText;

  /// Translucent fill of the sliding liquid-drop tab indicator.
  final Color dropIndicator;

  static AccentTokens resolve(
    AccentColor accent,
    BotSeatPalette palette, {
    Color? customColor,
  }) {
    final dark = palette.isDark;
    if (customColor != null) {
      var adapted = customColor;
      final surface = dark ? const Color(0xFF111214) : const Color(0xFFFCFCFC);
      final target = dark ? const Color(0xFFFFFFFF) : const Color(0xFF111214);
      for (int i = 0; i < 8; i++) {
        if (contrastRatio(adapted, surface) >= 3.2) break;
        adapted = Color.lerp(adapted, target, 0.22) ?? adapted;
      }
      final onCol = contrastRatio(adapted, const Color(0xFFFFFFFF)) >=
              contrastRatio(adapted, const Color(0xFF111214))
          ? const Color(0xFFFFFFFF)
          : const Color(0xFF111214);
      return AccentTokens(
        accent: accent,
        color: adapted,
        onColor: onCol,
        userBubble: adapted,
        userBubbleText: onCol,
        dropIndicator: adapted.withValues(alpha: dark ? 0.24 : 0.14),
      );
    }
    switch (accent) {
      case AccentColor.black:
        return AccentTokens(
          accent: accent,
          color: dark ? const Color(0xFFFFFFFF) : const Color(0xFF000000),
          onColor: dark ? const Color(0xFF000000) : const Color(0xFFFFFFFF),
          userBubble: palette.userBubble,
          userBubbleText: palette.userBubbleText,
          dropIndicator: dark ? const Color(0x21FFFFFF) : const Color(0x12000000),
        );
      case AccentColor.blue:
        return _tinted(accent, dark, const Color(0xFF1769E0), const Color(0xFF60A5FA), const Color(0xFF1D64D4));
      case AccentColor.purple:
        return _tinted(accent, dark, const Color(0xFF7B4FD1), const Color(0xFFA78BFA), const Color(0xFF6D44C2));
      case AccentColor.green:
        return _tinted(accent, dark, const Color(0xFF1A7F54), const Color(0xFF34D399), const Color(0xFF18754D));
    }
  }

  static AccentTokens _tinted(AccentColor accent, bool dark, Color light, Color darkColor, Color darkBubble) {
    final color = dark ? darkColor : light;
    return AccentTokens(
      accent: accent,
      color: color,
      onColor: dark ? const Color(0xFF000000) : const Color(0xFFFFFFFF),
      userBubble: dark ? darkBubble : light,
      userBubbleText: const Color(0xFFFFFFFF),
      dropIndicator: color.withValues(alpha: dark ? 0.24 : 0.14),
    );
  }
}

/// Glass material parameters per brightness (design.md §3.2.2 / contract §3.1).
@immutable
class GlassMaterialTokens {
  const GlassMaterialTokens({
    required this.floatingTint,
    required this.floatingTintStrong,
    required this.overlayTint,
    required this.solidFill,
    required this.solidOutline,
    required this.rimTop,
    required this.rimMid,
    required this.rimBottom,
    required this.sheen,
    required this.floatingSigma,
    required this.overlaySigma,
    required this.frostedSigma,
    required this.saturation,
    required this.brightnessScale,
    required this.rimWidthLogical,
    required this.refractionStrength,
    required this.chromaticAberration,
    required this.specularAngle,
    required this.rimHighlightAlpha,
    required this.shaderTint,
    required this.shaderTintStrong,
    required this.liquidSigma,
    required this.nearShadow,
    required this.farShadow,
    required this.scrim,
  });

  final Color floatingTint;
  final Color floatingTintStrong;
  final Color overlayTint;
  final Color solidFill;
  final Color solidOutline;
  final Color rimTop;
  final Color rimMid;
  final Color rimBottom;
  final Color sheen;
  final double floatingSigma;
  final double overlaySigma;
  final double frostedSigma;
  final double saturation;
  final double brightnessScale;
  final double rimWidthLogical;
  final double refractionStrength;
  final double chromaticAberration;
  final double specularAngle;
  final double rimHighlightAlpha;

  /// Tint applied inside the backdrop shader (real refraction path).
  final Color shaderTint;

  /// Stronger shader tint (e.g. top bar after scrolling) for legibility.
  final Color shaderTintStrong;

  /// Blur sigma feeding the refraction shader; lighter than [floatingSigma]
  /// so the refracted backdrop stays recognisable through the lens.
  final double liquidSigma;
  final BoxShadow nearShadow;
  final BoxShadow farShadow;
  final Color scrim;

  static const GlassMaterialTokens ceramic = GlassMaterialTokens(
    floatingTint: Color(0x7AFFFFFF), // luminous ceramic veil preventing muddy text bleed
    floatingTintStrong: Color(0xBDFFFFFF),
    overlayTint: Color(0xE0FAFAFB),
    solidFill: Color(0xF7F7F7F8),
    solidOutline: Color(0x59000000),
    rimTop: Color(0xFFFFFFFF),
    rimMid: Color(0x00FFFFFF),
    rimBottom: Color(0x80FFFFFF),
    sheen: Color(0x2EFFFFFF),
    floatingSigma: 18,
    overlaySigma: 28,
    frostedSigma: 12,
    saturation: 1.8,
    brightnessScale: 1.05,
    rimWidthLogical: 14,
    refractionStrength: 0.40,
    chromaticAberration: 0.12,
    specularAngle: -0.7854,
    rimHighlightAlpha: 0.7,
    shaderTint: Color(0x4DFFFFFF),
    liquidSigma: 8,
    shaderTintStrong: Color(0xA3FFFFFF),
    nearShadow: BoxShadow(color: Color(0x08000000), blurRadius: 2, offset: Offset(0, 1)),
    farShadow: BoxShadow(color: Color(0x10000000), blurRadius: 20, offset: Offset(0, 6)),
    scrim: Color(0x47000000),
  );

  static const GlassMaterialTokens obsidian = GlassMaterialTokens(
    floatingTint: Color(0x8A2C2C30),
    floatingTintStrong: Color(0xC22C2C30),
    overlayTint: Color(0xE0222226),
    solidFill: Color(0xF72A2A2D),
    solidOutline: Color(0x66FFFFFF),
    rimTop: Color(0x45FFFFFF),
    rimMid: Color(0x00FFFFFF),
    rimBottom: Color(0x16FFFFFF),
    sheen: Color(0x0FFFFFFF),
    floatingSigma: 20,
    overlaySigma: 32,
    frostedSigma: 12,
    saturation: 1.6,
    brightnessScale: 0.92,
    rimWidthLogical: 14,
    refractionStrength: 0.44,
    chromaticAberration: 0.16,
    specularAngle: -0.7854,
    rimHighlightAlpha: 0.55,
    shaderTint: Color(0x6B1E1E22),
    liquidSigma: 9,
    shaderTintStrong: Color(0xAB1E1E22),
    nearShadow: BoxShadow(color: Color(0x3D000000), blurRadius: 2, offset: Offset(0, 1)),
    farShadow: BoxShadow(color: Color(0x52000000), blurRadius: 22, offset: Offset(0, 8)),
    scrim: Color(0x66000000),
  );

  static GlassMaterialTokens of(Brightness brightness) => brightness == Brightness.dark ? obsidian : ceramic;
}

/// High-density flagship geometry (design.md §3.2.5, glass.css).
abstract final class BotSeatMetrics {
  static const double topBarHeight = 44;
  static const double bottomBarHeight = 48;
  static const double tabCapsuleHeight = 54;
  static const double tabItemHeight = 47;
  static const double pagePaddingX = 16;
  static const double cardInset = 14;
  static const double barSideInset = 14;
  static const double barGap = 8;
  static const double bottomBarGap = 9;
  static const double topBarSafeGap = 6;
  static const double bottomBarSafeGap = 8;
  static const double listAvatar = 42;
  static const double pinnedAvatar = 64;
  static const double rowVerticalPadding = 8;
  static const double groupedRowMinHeight = 44;
  static const double minTouchTarget = 44;
  static const double glassButton = 44;
  static const double capsuleInnerButton = 40;
  static const double groupedIconBox = 28;
  static const double subtleRadius = 14;
  static const double cardRadius = 18;
  static const double groupRadius = 16;
  static const double floatingRadius = 999;
  static const double overlayRadius = 32;
  static const double searchHeight = 36;
  static const double segmentHeight = 29;
  static const double chipHeight = 30;
  static const double tagHeight = 18;
  static const double topEdgeFeather = 20;
  static const double bottomEdgeFeather = 28;
  static const double sheetHandleWidth = 36;
  static const double sheetHandleHeight = 4.5;

  /// Content inset so the first row starts below the floating top bar.
  static double contentTop(EdgeInsets safe) => safe.top + topBarSafeGap + topBarHeight + 8;

  /// Content inset so the last row clears the floating bottom bar.
  static double contentBottom(EdgeInsets safe, {double barHeight = bottomBarHeight}) =>
      safe.bottom + bottomBarSafeGap + barHeight + 12;
}

/// Spring specs from contract §3.2.
abstract final class BotSeatSprings {
  static const SpringDescription press = SpringDescription(mass: 1, stiffness: 520, damping: 34);
  static const SpringDescription capsule = SpringDescription(mass: 1, stiffness: 380, damping: 30);
  static const SpringDescription sheet = SpringDescription(mass: 1, stiffness: 320, damping: 28);
  static const SpringDescription drawer = SpringDescription(mass: 1, stiffness: 340, damping: 32);
}

/// Font size ladder (large title 28, page title 15.5, row title 14.5,
/// body 14, secondary 12.5, badge 11).
@immutable
class BotSeatTypography {
  const BotSeatTypography._({
    required this.largeTitle,
    required this.pageTitle,
    required this.pageSubtitle,
    required this.rowTitle,
    required this.body,
    required this.secondary,
    required this.caption,
    required this.sectionHeader,
    required this.groupHeader,
    required this.badge,
    required this.tag,
    required this.button,
    required this.tabLabel,
    required this.statNumber,
    required this.mono,
  });

  final TextStyle largeTitle;
  final TextStyle pageTitle;
  final TextStyle pageSubtitle;
  final TextStyle rowTitle;
  final TextStyle body;
  final TextStyle secondary;
  final TextStyle caption;
  final TextStyle sectionHeader;
  final TextStyle groupHeader;
  final TextStyle badge;
  final TextStyle tag;
  final TextStyle button;
  final TextStyle tabLabel;
  final TextStyle statNumber;
  final TextStyle mono;

  static const List<String> fontFallback = <String>[
    'PingFang SC',
    'Noto Sans CJK SC',
    'Source Han Sans SC',
  ];

  static const double largeTitleSize = 28;
  static const double pageTitleSize = 15.5;
  static const double rowTitleSize = 14.5;
  static const double bodySize = 14;
  static const double secondarySize = 12.5;
  static const double badgeSize = 11;

  factory BotSeatTypography.of(BotSeatPalette p) {
    TextStyle base(double size,
        {FontWeight weight = FontWeight.w400, Color? color, double ls = 0, double height = 1.36}) {
      return TextStyle(
        inherit: false,
        fontSize: size,
        fontWeight: uiWeight(weight),
        color: color ?? p.text,
        letterSpacing: ls,
        height: height,
        fontFamilyFallback: fontFallback,
        textBaseline: TextBaseline.alphabetic,
        decoration: TextDecoration.none,
      );
    }

    return BotSeatTypography._(
      largeTitle: base(largeTitleSize, weight: FontWeight.w700, ls: -0.65, height: 1.2),
      pageTitle: base(pageTitleSize, weight: FontWeight.w600, ls: -0.25, height: 1.12),
      pageSubtitle: base(11, weight: FontWeight.w500, color: p.muted, height: 1.12),
      rowTitle: base(rowTitleSize, weight: FontWeight.w600, ls: -0.18),
      body: base(bodySize),
      secondary: base(secondarySize, color: p.muted),
      caption: base(11.5, color: p.muted, height: 1.4),
      sectionHeader: base(12.5, weight: FontWeight.w600, color: p.muted, ls: -0.05),
      groupHeader: base(12, color: p.muted),
      badge: base(badgeSize, weight: FontWeight.w600, color: const Color(0xFFFFFFFF), height: 1.1),
      tag: base(10.5, weight: FontWeight.w600, ls: 0.1, height: 1.1),
      button: base(14.5, weight: FontWeight.w600),
      tabLabel: base(10.5, weight: FontWeight.w600, height: 1.1),
      statNumber: base(24, weight: FontWeight.w700, ls: -0.5, height: 1.1),
      mono: base(12.5).copyWith(fontFamily: 'Menlo', fontFamilyFallback: const <String>['Roboto Mono', 'monospace']),
    );
  }
}

/// Fully resolved theme for the current brightness, accent and display mode.
@immutable
class BotSeatThemeData {
  BotSeatThemeData({
    required Brightness brightness,
    this.accentColor = AccentColor.black,
    this.customAccentColor,
    this.displayMode = DisplayMode.normal,
  })  : palette = BotSeatPalette.of(brightness),
        glass = GlassMaterialTokens.of(brightness),
        typography = BotSeatTypography.of(BotSeatPalette.of(brightness)),
        density = BotSeatDensity.of(displayMode),
        accent = AccentTokens.resolve(
          accentColor,
          BotSeatPalette.of(brightness),
          customColor: customAccentColor,
        );

  final AccentColor accentColor;
  final Color? customAccentColor;
  final DisplayMode displayMode;
  final BotSeatPalette palette;
  final GlassMaterialTokens glass;
  final BotSeatTypography typography;
  final BotSeatDensity density;
  final AccentTokens accent;

  Brightness get brightness => palette.brightness;
  bool get isDark => palette.isDark;

  static final BotSeatThemeData fallback = BotSeatThemeData(brightness: Brightness.light);

  @override
  bool operator ==(Object other) =>
      other is BotSeatThemeData &&
      other.brightness == brightness &&
      other.accentColor == accentColor &&
      other.customAccentColor == customAccentColor &&
      other.displayMode == displayMode;

  @override
  int get hashCode => Object.hash(brightness, accentColor, customAccentColor, displayMode);
}

/// Composes a density multiplier with the inherited system [TextScaler] so
/// OS-level Dynamic Type / font-size accessibility settings keep working.
@immutable
class _DensityTextScaler extends TextScaler {
  const _DensityTextScaler(this.base, this.factor);

  final TextScaler base;
  final double factor;

  @override
  double scale(double fontSize) => base.scale(fontSize * factor);

  @override
  // ignore: deprecated_member_use
  double get textScaleFactor => base.scale(10.0 * factor) / 10.0;

  @override
  bool operator ==(Object other) =>
      other is _DensityTextScaler && other.base == base && other.factor == factor;

  @override
  int get hashCode => Object.hash(base, factor);

  @override
  String toString() => '_DensityTextScaler($base * $factor)';
}

/// Provides [BotSeatThemeData] to the subtree and sets default text / icon
/// styles so plain `Text` and `Icon` widgets match the token ladder.
class BotSeatTheme extends StatelessWidget {
  const BotSeatTheme({super.key, required this.data, required this.child});

  final BotSeatThemeData data;
  final Widget child;

  static BotSeatThemeData of(BuildContext context) {
    return context.dependOnInheritedWidgetOfExactType<_BotSeatThemeInherited>()?.data ?? BotSeatThemeData.fallback;
  }

  static BotSeatThemeData? maybeOf(BuildContext context) {
    return context.dependOnInheritedWidgetOfExactType<_BotSeatThemeInherited>()?.data;
  }

  @override
  Widget build(BuildContext context) {
    final tree = _BotSeatThemeInherited(
      data: data,
      child: DefaultTextStyle.merge(
        style: data.typography.body,
        child: IconTheme.merge(
          data: IconThemeData(color: data.palette.text, size: 20),
          child: child,
        ),
      ),
    );
    return Builder(
      builder: (context) {
        final media = MediaQuery.maybeOf(context);
        if (media == null) return tree;
        final current = media.textScaler;
        final rawBase = current is _DensityTextScaler ? current.base : current;
        final target = (data.density.textScale - 1.0).abs() <= 1e-6
            ? rawBase
            : _DensityTextScaler(rawBase, data.density.textScale);
        return MediaQuery(
          data: target == current ? media : media.copyWith(textScaler: target),
          child: tree,
        );
      },
    );
  }
}

class _BotSeatThemeInherited extends InheritedWidget {
  const _BotSeatThemeInherited({required this.data, required super.child});

  final BotSeatThemeData data;

  @override
  bool updateShouldNotify(_BotSeatThemeInherited oldWidget) => oldWidget.data != data;
}

extension BotSeatThemeContext on BuildContext {
  BotSeatThemeData get botTheme => BotSeatTheme.of(this);
}

/// Material-font icon constants mirroring the mockup `kit.js` icon names, so
/// screens can render glyphs without importing the deprecated material library.
abstract final class BotSeatIcons {
  static const String _f = 'MaterialIcons';
  static const IconData chevronLeft = IconData(0xf63a, fontFamily: _f, matchTextDirection: true);
  static const IconData chevronRight = IconData(0xf63b, fontFamily: _f, matchTextDirection: true);
  static const IconData chevronUp = IconData(0xf71f, fontFamily: _f);
  static const IconData chevronDown = IconData(0xf720, fontFamily: _f);
  static const IconData chevronUpDown = IconData(0xf0263, fontFamily: _f);
  static const IconData search = IconData(0xf013d, fontFamily: _f);
  static const IconData plus = IconData(0xf537, fontFamily: _f);
  static const IconData target = IconData(0xf0248, fontFamily: _f);
  static const IconData gridPlus = IconData(0xf7c4, fontFamily: _f);
  static const IconData grid = IconData(0xf7c4, fontFamily: _f);
  static const IconData phone = IconData(0xef1a, fontFamily: _f);
  static const IconData display = IconData(0xefb2, fontFamily: _f);
  static const IconData mic = IconData(0xf8bb, fontFamily: _f);
  static const IconData wave = IconData(0xf7bd, fontFamily: _f);
  static const IconData gear = IconData(0xf36e, fontFamily: _f);
  static const IconData bell = IconData(0xf0027, fontFamily: _f);
  static const IconData bellOff = IconData(0xf236, fontFamily: _f);
  static const IconData pin = IconData(0xf2d7, fontFamily: _f);
  static const IconData dots = IconData(0xf8d9, fontFamily: _f);
  static const IconData close = IconData(0xf647, fontFamily: _f);
  static const IconData share = IconData(0xf826, fontFamily: _f);
  static const IconData doc = IconData(0xefae, fontFamily: _f);
  static const IconData folder = IconData(0xf091, fontFamily: _f);
  static const IconData calendar = IconData(0xef11, fontFamily: _f);
  static const IconData clock = IconData(0xf012b, fontFamily: _f);
  static const IconData sparkle = IconData(0xeea9, fontFamily: _f);
  static const IconData check = IconData(0xf636, fontFamily: _f);
  static const IconData checkCircle = IconData(0xf634, fontFamily: _f);
  static const IconData circle = IconData(0xf00d8, fontFamily: _f);
  static const IconData arrowUp = IconData(0xf57e, fontFamily: _f);
  static const IconData arrowDown = IconData(0xf575, fontFamily: _f);
  static const IconData stop = IconData(0xf01dc, fontFamily: _f);
  static const IconData clip = IconData(0xf58e, fontFamily: _f);
  static const IconData photo = IconData(0xf29e, fontFamily: _f);
  static const IconData camera = IconData(0xf29b, fontFamily: _f);
  static const IconData globe = IconData(0xf83f, fontFamily: _f);
  static const IconData person = IconData(0xf006c, fontFamily: _f);
  static const IconData moon = IconData(0xef9f, fontFamily: _f);
  static const IconData sun = IconData(0xf162, fontFamily: _f);
  static const IconData filter = IconData(0xf75b, fontFamily: _f);
  static const IconData tray = IconData(0xf126, fontFamily: _f);
  static const IconData bolt = IconData(0xeedd, fontFamily: _f);
  static const IconData book = IconData(0xf1c2, fontFamily: _f);
  static const IconData play = IconData(0xf00a0, fontFamily: _f);
  static const IconData pause = IconData(0xf0056, fontFamily: _f);
  static const IconData pencil = IconData(0xf00d, fontFamily: _f);
  static const IconData copy = IconData(0xf66c, fontFamily: _f);
  static const IconData trash = IconData(0xf696, fontFamily: _f);
  static const IconData archive = IconData(0xee82, fontFamily: _f);
  static const IconData eyeOff = IconData(0xf4a0, fontFamily: _f);
  static const IconData cloud = IconData(0xef62, fontFamily: _f);
  static const IconData wifi = IconData(0xf02bf, fontFamily: _f);
  static const IconData cpu = IconData(0xf8b3, fontFamily: _f);
  static const IconData key = IconData(0xf0624, fontFamily: _f);
  static const IconData lock = IconData(0xf888, fontFamily: _f);
  static const IconData flag = IconData(0xf07b, fontFamily: _f);
  static const IconData chart = IconData(0xf5a9, fontFamily: _f);
  static const IconData link = IconData(0xf85a, fontFamily: _f);
  static const IconData house = IconData(0xf107, fontFamily: _f);
  static const IconData map = IconData(0xf2ac, fontFamily: _f);
  static const IconData message = IconData(0xf62f, fontFamily: _f);
  static const IconData messagePlus = IconData(0xf52e, fontFamily: _f);
  static const IconData layers = IconData(0xf847, fontFamily: _f);
  static const IconData warning = IconData(0xf02a0, fontFamily: _f);
  static const IconData xCircle = IconData(0xf616, fontFamily: _f);
  static const IconData puzzle = IconData(0xf03f, fontFamily: _f);
  static const IconData refresh = IconData(0xf00e9, fontFamily: _f);
  static const IconData info = IconData(0xf815, fontFamily: _f);
  static const IconData hourglass = IconData(0xf7fe, fontFamily: _f);
  static const IconData list = IconData(0xf792, fontFamily: _f, matchTextDirection: true);
  static const IconData textSize = IconData(0xf021e, fontFamily: _f);
  static const IconData mail = IconData(0xf89b, fontFamily: _f);
  static const IconData code = IconData(0xf653, fontFamily: _f);
  static const IconData page = IconData(0xee93, fontFamily: _f);
  static const IconData sidebar = IconData(0xf49b, fontFamily: _f);
  static const IconData zoom = IconData(0xf02ce, fontFamily: _f);
  static const IconData download = IconData(0xf6df, fontFamily: _f);
  static const IconData forward = IconData(0xf7a1, fontFamily: _f, matchTextDirection: true);
  static const IconData reply = IconData(0xf00fe, fontFamily: _f, matchTextDirection: true);
  static const IconData quote = IconData(0xf796, fontFamily: _f);
  static const IconData toc = IconData(0xf023e, fontFamily: _f, matchTextDirection: true);
  static const IconData rotate = IconData(0xf0114, fontFamily: _f);
  static const IconData brain = IconData(0xf2d2, fontFamily: _f);
  static const IconData swatch = IconData(0xf24f, fontFamily: _f);
  static const IconData hand = IconData(0xf250, fontFamily: _f);
  static const IconData network = IconData(0xf0616, fontFamily: _f);
  static const IconData outbox = IconData(0xf247, fontFamily: _f);
  static const IconData shield = IconData(0xf379, fontFamily: _f);
  static const IconData image = IconData(0xf120, fontFamily: _f);
  static const IconData swapHoriz = IconData(0xf01fa, fontFamily: _f);
}
