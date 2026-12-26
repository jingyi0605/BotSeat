import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../l10n/app_strings.dart';
import 'markdown_view.dart';

/// Spec 016 HTML preview block (`html-preview` / `html` fences).
///
/// On real Android & iOS runtimes, embeds an isolated native WebView
/// (`com.botseat.mobile/html_preview`) injected with the current BotSeat theme
/// CSS variables and automatic height measurement. Under host widget tests (or
/// non-mobile platforms), renders a structured Flutter HTML preview with source
/// toggle so tests never fail on missing PlatformView backends.
class HtmlPreviewBlock extends StatefulWidget {
  const HtmlPreviewBlock({
    super.key,
    required this.html,
    this.streaming = false,
    this.fullscreen = false,
  });

  final String html;
  final bool streaming;
  final bool fullscreen;

  @override
  State<HtmlPreviewBlock> createState() => _HtmlPreviewBlockState();
}

class _HtmlPreviewBlockState extends State<HtmlPreviewBlock> {
  static const double _collapsedCap = 440;
  static const double _minHeight = 96;

  bool _showSource = false;
  bool _expanded = false;
  bool _copied = false;
  double _measuredHeight = 200;
  MethodChannel? _viewChannel;

  bool get _canUseNativeWebView {
    if (kIsWeb) return false;
    // Detect `flutter test` binding cleanly so widget tests use the pure-Flutter fallback.
    final bindingName = WidgetsBinding.instance.runtimeType.toString();
    if (bindingName.contains('Test')) return false;
    return Platform.isAndroid || Platform.isIOS;
  }

  @override
  void initState() {
    super.initState();
    _expanded = widget.fullscreen;
  }

  @override
  void dispose() {
    _viewChannel?.setMethodCallHandler(null);
    super.dispose();
  }

  String _hex(Color c) {
    final argb = c.toARGB32();
    final r = ((argb >> 16) & 0xFF).toRadixString(16).padLeft(2, '0');
    final g = ((argb >> 8) & 0xFF).toRadixString(16).padLeft(2, '0');
    final b = (argb & 0xFF).toRadixString(16).padLeft(2, '0');
    return '#$r$g$b';
  }

  String _themeCssVars(BotSeatThemeData theme) {
    final p = theme.palette;
    final accent = theme.accent.accent == AccentColor.black ? p.primary : theme.accent.color;
    return '--accent:${_hex(accent)};'
        '--text-primary:${_hex(p.text)};'
        '--text-secondary:${_hex(p.text2)};'
        '--bg-surface-card:${_hex(p.card)};'
        '--bg-canvas:${_hex(p.background)};'
        '--border-hairline:${_hex(p.separator)};'
        '--status-success-fg:${_hex(p.ok)};'
        '--status-warning-fg:${_hex(p.warn)};'
        '--status-danger-fg:${_hex(p.danger)};'
        '--status-info-fg:${_hex(p.link)};';
  }

  void _onPlatformViewCreated(int id) {
    _viewChannel?.setMethodCallHandler(null);
    final ch = MethodChannel('com.botseat.mobile/html_preview_$id');
    _viewChannel = ch;
    ch.setMethodCallHandler((call) async {
      if (call.method == 'onHeight' && call.arguments is num && mounted) {
        final raw = (call.arguments as num).toDouble();
        final next = raw.clamp(_minHeight, 2400.0);
        if ((next - _measuredHeight).abs() > 2) {
          setState(() => _measuredHeight = next);
        }
      }
      return null;
    });
  }

  Future<void> _copySource() async {
    await Clipboard.setData(ClipboardData(text: widget.html));
    playHaptic(HapticEffect.lightTap);
    if (!mounted) return;
    setState(() => _copied = true);
    Future<void>.delayed(const Duration(milliseconds: 1400), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  void _openFullscreen() {
    Navigator.of(context).push(
      PageRouteBuilder<void>(
        pageBuilder: (ctx, _, __) => _HtmlFullscreenPage(html: widget.html),
        transitionsBuilder: (ctx, anim, _, child) => FadeTransition(opacity: anim, child: child),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);

    if (widget.streaming) {
      return Container(
        key: const ValueKey<String>('html-preview-skeleton'),
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 16),
        decoration: BoxDecoration(
          color: p.surface,
          borderRadius: BorderRadius.circular(14),
          border: Border.all(color: p.hairline, width: 0.8),
        ),
        child: Row(
          children: <Widget>[
            Icon(BotSeatIcons.code, size: 15, color: p.muted),
            const SizedBox(width: 8),
            Text(s.tr('正在生成 HTML 预览…', 'Rendering HTML preview…'),
                style: theme.typography.secondary.copyWith(color: p.muted)),
          ],
        ),
      );
    }

    final targetHeight =
        _expanded ? _measuredHeight.clamp(160.0, 2400.0) : _measuredHeight.clamp(_minHeight, _collapsedCap);
    final canExpand = !widget.fullscreen && _measuredHeight > _collapsedCap + 20;

    return Container(
      key: const ValueKey<String>('html-preview-block'),
      decoration: BoxDecoration(
        color: p.card,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: p.hairline, width: 0.8),
        boxShadow: <BoxShadow>[
          BoxShadow(
              color: p.isDark ? const Color(0x28000000) : const Color(0x0A000000),
              blurRadius: 10,
              offset: const Offset(0, 2)),
        ],
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Container(
            padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
            decoration: BoxDecoration(
              color: p.surface,
              border: Border(bottom: BorderSide(color: p.hairline, width: 0.7)),
            ),
            child: Row(
              children: <Widget>[
                Icon(BotSeatIcons.display, size: 14, color: p.muted),
                const SizedBox(width: 6),
                Text(
                  s.tr('HTML 预览', 'HTML Preview'),
                  style: theme.typography.caption.copyWith(fontWeight: uiWeight(FontWeight.w600), color: p.text2),
                ),
                const Spacer(),
                _ToolbarChip(
                  key: const ValueKey<String>('html-preview-toggle-source'),
                  label: _showSource ? s.tr('预览', 'Preview') : s.tr('源码', 'Source'),
                  onTap: () => setState(() => _showSource = !_showSource),
                ),
                const SizedBox(width: 6),
                _ToolbarChip(
                  label: _copied ? s.tr('已复制', 'Copied') : s.tr('复制', 'Copy'),
                  onTap: _copySource,
                ),
                if (!widget.fullscreen) ...<Widget>[
                  const SizedBox(width: 6),
                  _ToolbarChip(
                    label: s.tr('全屏', 'Full'),
                    onTap: _openFullscreen,
                  ),
                ],
              ],
            ),
          ),
          if (_showSource)
            Container(
              color: p.isDark ? const Color(0xFF171719) : const Color(0xFFF6F6F7),
              padding: const EdgeInsets.all(12),
              child: SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: Text(widget.html, style: theme.typography.mono.copyWith(fontSize: 12, height: 1.45)),
              ),
            )
          else if (_canUseNativeWebView)
            SizedBox(
              height: targetHeight,
              child: _buildNativeWebView(theme),
            )
          else
            Padding(
              padding: const EdgeInsets.all(12),
              child: _FallbackHtmlView(html: widget.html),
            ),
          if (!_showSource && canExpand)
            GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () => setState(() => _expanded = !_expanded),
              child: Container(
                padding: const EdgeInsets.symmetric(vertical: 8),
                decoration: BoxDecoration(border: Border(top: BorderSide(color: p.hairline, width: 0.7))),
                alignment: Alignment.center,
                child: Text(
                  _expanded ? s.tr('收起预览', 'Collapse') : s.tr('展开完整预览', 'Expand preview'),
                  style: theme.typography.caption.copyWith(color: p.link, fontWeight: uiWeight(FontWeight.w600)),
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _buildNativeWebView(BotSeatThemeData theme) {
    final params = <String, Object>{
      'html': widget.html,
      'themeCss': _themeCssVars(theme),
      'isDark': theme.isDark,
    };
    final viewKey = ValueKey<String>('html-wv-${widget.html.hashCode}-${theme.isDark}-${theme.accent.accent.name}');
    if (Platform.isAndroid) {
      return AndroidView(
        key: viewKey,
        viewType: 'com.botseat.mobile/html_preview',
        creationParams: params,
        creationParamsCodec: const StandardMessageCodec(),
        onPlatformViewCreated: _onPlatformViewCreated,
      );
    }
    return UiKitView(
      key: viewKey,
      viewType: 'com.botseat.mobile/html_preview',
      creationParams: params,
      creationParamsCodec: const StandardMessageCodec(),
      onPlatformViewCreated: _onPlatformViewCreated,
    );
  }
}

class _ToolbarChip extends StatelessWidget {
  const _ToolbarChip({super.key, required this.label, required this.onTap});
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3.5),
        decoration: BoxDecoration(
          color: p.card,
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: p.hairline, width: 0.7),
        ),
        child: Text(label,
            style: theme.typography.caption.copyWith(fontSize: 11, color: p.text2, fontWeight: FontWeight.w500)),
      ),
    );
  }
}

class _HtmlFullscreenPage extends StatelessWidget {
  const _HtmlFullscreenPage({required this.html});
  final String html;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final safe = MediaQuery.paddingOf(context);
    return GlassBudgetScope(
      child: ColoredBox(
        color: theme.palette.background,
        child: Stack(
          children: <Widget>[
            Positioned.fill(
              child: SingleChildScrollView(
                padding: EdgeInsets.fromLTRB(12, BotSeatMetrics.contentTop(safe) + 8, 12, safe.bottom + 24),
                child: HtmlPreviewBlock(html: html, fullscreen: true),
              ),
            ),
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              child: FloatingTopCapsuleBar(
                leading: GlassIconCapsuleButton(
                  icon: BotSeatIcons.chevronLeft,
                  semanticLabel: s.back,
                  onPressed: () => Navigator.of(context).maybePop(),
                ),
                title: GlassTitlePill(title: s.tr('HTML 预览', 'HTML Preview')),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Pure-Flutter HTML visual fallback used in headless widget tests.
class _FallbackHtmlView extends StatelessWidget {
  const _FallbackHtmlView({required this.html});
  final String html;

  String _htmlToReadableMarkdown(String raw) {
    var out = raw
        .replaceAll(RegExp(r'<style[\s\S]*?</style>', caseSensitive: false), '')
        .replaceAll(RegExp(r'<script[\s\S]*?</script>', caseSensitive: false), '');
    out = out.replaceAllMapped(RegExp(r'<h([1-6])[^>]*>([\s\S]*?)</h\1>', caseSensitive: false), (m) {
      final level = int.tryParse(m.group(1) ?? '2') ?? 2;
      return '\n${'#' * level} ${_stripTags(m.group(2) ?? '').trim()}\n';
    });
    out = out.replaceAllMapped(RegExp(r'<li[^>]*>([\s\S]*?)</li>', caseSensitive: false), (m) {
      return '\n- ${_stripTags(m.group(1) ?? '').trim()}';
    });
    out = out.replaceAllMapped(RegExp(r'<(strong|b)[^>]*>([\s\S]*?)</\1>', caseSensitive: false), (m) {
      return '**${_stripTags(m.group(2) ?? '').trim()}**';
    });
    out = out.replaceAll(RegExp(r'<br\s*/?>', caseSensitive: false), '\n');
    out = out.replaceAll(RegExp(r'</(p|div|section|tr|article|header|footer)>', caseSensitive: false), '\n');
    out = _stripTags(out);
    out = out
        .replaceAll('&nbsp;', ' ')
        .replaceAll('&amp;', '&')
        .replaceAll('&lt;', '<')
        .replaceAll('&gt;', '>')
        .replaceAll('&quot;', '"')
        .replaceAll(RegExp(r'\n{3,}'), '\n\n')
        .trim();
    return out;
  }

  String _stripTags(String s) => s.replaceAll(RegExp(r'<[^>]+>'), '');

  @override
  Widget build(BuildContext context) {
    final text = _htmlToReadableMarkdown(html);
    if (text.isEmpty) {
      return Text(context.tr('（图形 HTML 内容）', '(Visual HTML content)'),
          style: BotSeatTheme.of(context).typography.secondary);
    }
    return MarkdownView(data: text, enableRichBlocks: false);
  }
}
