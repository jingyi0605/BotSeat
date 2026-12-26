import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:flutter/widgets.dart';

import 'media_models.dart';
import 'media_widgets.dart';

/// `/media-viewer` — full-screen immersive media gallery (`11-media-viewer.html`)
/// with pinch-zoom (1x–4x), double-tap zoom, swipe pager, tap-to-toggle
/// Liquid Glass chrome, and video playback controls.
class MediaViewerScreen extends StatefulWidget {
  const MediaViewerScreen({super.key, this.args});

  final MediaViewerArgs? args;

  @override
  State<MediaViewerScreen> createState() => _MediaViewerScreenState();
}

class _MediaViewerScreenState extends State<MediaViewerScreen> {
  late final List<MediaItem> _items =
      (widget.args?.items.isNotEmpty ?? false) ? widget.args!.items : MediaSamples.gallery();
  late int _index = (widget.args?.initialIndex ?? 0).clamp(0, _items.length - 1);
  late final PageController _pageController = PageController(initialPage: _index);
  final TransformationController _zoomController = TransformationController();
  bool _chromeVisible = true;
  bool _videoPlaying = false;
  String? _toast;

  @override
  void dispose() {
    _pageController.dispose();
    _zoomController.dispose();
    super.dispose();
  }

  void _toggleDoubleTapZoom() {
    final zoomed = _zoomController.value.getMaxScaleOnAxis() > 1.2;
    _zoomController.value = zoomed ? Matrix4.identity() : Matrix4.diagonal3Values(2.2, 2.2, 1.0);
  }

  void _showToast(String msg) {
    setState(() => _toast = msg);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted && _toast == msg) setState(() => _toast = null);
    });
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final safe = MediaQuery.paddingOf(context);
    final current = _items[_index];

    // The canvas is always near-black, so the chrome uses the dark (obsidian) glass: light glass tint over black
    // turns into heavy grey.
    final outer = BotSeatTheme.of(context);
    final darkTheme =
        outer.isDark ? outer : BotSeatThemeData(brightness: Brightness.dark, accentColor: outer.accentColor);

    return BotSeatTheme(
      data: darkTheme,
      child: GlassBudgetScope(
        child: ColoredBox(
          color: const Color(0xFF0A0A0C),
          child: Stack(
            children: <Widget>[
              Positioned.fill(
                child: GestureDetector(
                  key: const ValueKey<String>('media-viewer-canvas'),
                  onTap: () => setState(() => _chromeVisible = !_chromeVisible),
                  onDoubleTap: _toggleDoubleTapZoom,
                  child: PageView.builder(
                    controller: _pageController,
                    itemCount: _items.length,
                    onPageChanged: (i) {
                      _zoomController.value = Matrix4.identity();
                      setState(() {
                        _index = i;
                        _videoPlaying = false;
                      });
                    },
                    itemBuilder: (context, i) {
                      final item = _items[i];
                      final hasRealImage = item.imageBytes != null && item.imageBytes!.isNotEmpty && !item.isVideo;
                      return InteractiveViewer(
                        transformationController: i == _index ? _zoomController : null,
                        minScale: 1.0,
                        maxScale: 4.0,
                        child: Center(
                          child: hasRealImage
                              ? Padding(
                                  padding: const EdgeInsets.symmetric(horizontal: 8),
                                  child: MediaArtwork(
                                    item: item,
                                    borderRadius: BorderRadius.circular(10),
                                    fit: BoxFit.contain,
                                  ),
                                )
                              : AspectRatio(
                                  aspectRatio: 3 / 4,
                                  child: Stack(
                                    alignment: Alignment.center,
                                    children: <Widget>[
                                      MediaArtwork(item: item, borderRadius: BorderRadius.circular(14)),
                                      if (item.isVideo)
                                        GestureDetector(
                                          onTap: () => setState(() => _videoPlaying = !_videoPlaying),
                                          child: Container(
                                            width: 60,
                                            height: 60,
                                            decoration: const BoxDecoration(
                                              color: Color(0x99000000),
                                              shape: BoxShape.circle,
                                            ),
                                            child: Icon(
                                              _videoPlaying ? BotSeatIcons.pause : BotSeatIcons.play,
                                              size: 28,
                                              color: const Color(0xFFFFFFFF),
                                            ),
                                          ),
                                        ),
                                    ],
                                  ),
                                ),
                        ),
                      );
                    },
                  ),
                ),
              ),
              if (_chromeVisible) ...<Widget>[
                Positioned(
                  key: const ValueKey<String>('media-viewer-top-bar'),
                  top: 0,
                  left: 0,
                  right: 0,
                  child: FloatingTopCapsuleBar(
                    leading: GlassIconCapsuleButton(
                      icon: BotSeatIcons.close,
                      semanticLabel: s.close,
                      onPressed: () => Navigator.of(context).maybePop(),
                    ),
                    title: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Text(
                          current.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            inherit: false,
                            fontSize: 13.5,
                            fontWeight: uiWeight(FontWeight.w600),
                            color: Color(0xFFFFFFFF),
                          ),
                        ),
                        Text(
                          '${_index + 1} / ${_items.length}'
                          '${current.timeLabel != null ? ' · ${current.timeLabel!.resolve(s.locale)}' : ''}',
                          style: const TextStyle(inherit: false, fontSize: 11, color: Color(0xB3FFFFFF)),
                        ),
                      ],
                    ),
                    trailing: <Widget>[
                      GlassIconCapsuleButton(
                        icon: BotSeatIcons.info,
                        semanticLabel: s.tr('详情', 'Info'),
                        onPressed: () => _showToast('${current.title} (${current.dimensions ?? "4K"})'),
                      ),
                    ],
                  ),
                ),
                Positioned(
                  key: const ValueKey<String>('media-viewer-bottom-bar'),
                  left: 0,
                  right: 0,
                  bottom: 0,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      if (current.caption != null)
                        Padding(
                          padding: const EdgeInsets.fromLTRB(20, 0, 20, 10),
                          child: Text(
                            current.caption!.resolve(s.locale),
                            style: const TextStyle(inherit: false, fontSize: 13, color: Color(0xE6FFFFFF), height: 1.4),
                            textAlign: TextAlign.center,
                          ),
                        ),
                      FloatingBottomCapsuleBar(
                        children: <Widget>[
                          GlassIconCapsuleButton(
                            icon: BotSeatIcons.download,
                            semanticLabel: s.tr('保存', 'Save'),
                            onPressed: () => _showToast(s.tr('已保存到系统相册', 'Saved to Photos')),
                          ),
                          const Spacer(),
                          GlassTextCapsuleButton(
                            key: const ValueKey<String>('media-viewer-ask-bot'),
                            leadingIcon: BotSeatIcons.message,
                            label: s.tr('回复 / 追问', 'Ask Bot'),
                            onPressed: () => Navigator.of(context).pop(
                              ViewerReplyRequest(
                                title: current.title,
                                excerpt: current.caption?.resolve(s.locale) ?? current.title,
                              ),
                            ),
                          ),
                          const Spacer(),
                          GlassIconCapsuleButton(
                            icon: BotSeatIcons.share,
                            semanticLabel: s.tr('转发', 'Share'),
                            onPressed: () => _showToast(s.tr('已准备转发链接', 'Ready to share')),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ],
              if (_toast != null)
                Positioned(
                  top: safe.top + 64,
                  left: 24,
                  right: 24,
                  child: Center(
                    child: Container(
                      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
                      decoration:
                          BoxDecoration(color: const Color(0xCC1C1C1E), borderRadius: BorderRadius.circular(18)),
                      child: Text(_toast!,
                          style: const TextStyle(inherit: false, fontSize: 12.5, color: Color(0xFFFFFFFF))),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
