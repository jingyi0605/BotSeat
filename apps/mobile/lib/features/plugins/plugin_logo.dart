import 'dart:typed_data';

import 'package:flutter/widgets.dart';
import 'package:flutter_svg/flutter_svg.dart';

/// Directory holding the bundled brand marks (mirrors `apps/desktop/src/assets/plugin-icons`).
const String pluginIconAssetDir = 'assets/plugin-icons';

/// Built-in plugin key -> bundled brand mark file name. Keep in sync with the desktop icon set.
const Map<String, String> bundledPluginIcons = <String, String>{
  'alist-drive': 'alist-drive.svg',
  'aliyun-drive': 'aliyun-drive.png',
  'amap': 'amap.png',
  'baidu-netdisk': 'baidu-netdisk.png',
  'bark-notify': 'bark-notify.png',
  'bitwarden': 'bitwarden.png',
  'box-drive': 'box-drive.svg',
  'codex-host': 'codex-host.png',
  'dingtalk-bot': 'dingtalk-bot.png',
  'dingtalk-notify': 'dingtalk-notify.png',
  'dingtalk-workspace': 'dingtalk-workspace.png',
  'discord-notify': 'discord-notify.png',
  'dropbox': 'dropbox.svg',
  'dsh-web': 'dsh-web.png',
  'email': 'email.png',
  'feishu-bot': 'feishu-bot.png',
  'feishu-notify': 'feishu-notify.png',
  'fnos-nas': 'fnos-nas.svg',
  'github': 'github.png',
  'google-drive': 'google-drive.svg',
  'gotify-notify': 'gotify-notify.png',
  'home-assistant': 'home-assistant.png',
  'nextcloud-nas': 'nextcloud-nas.svg',
  'nfs-nas': 'nfs-nas.svg',
  'notion': 'notion.png',
  'ntfy-notify': 'ntfy-notify.png',
  'onedrive': 'onedrive.svg',
  'openstreetmap': 'openstreetmap.png',
  'pushplus-notify': 'pushplus-notify.png',
  's3-storage': 's3-storage.svg',
  'serverchan-notify': 'serverchan-notify.png',
  'siyuan': 'siyuan.png',
  'slack-stealth': 'slack-stealth.svg',
  'smb-nas': 'smb-nas.svg',
  'smtp-notify': 'smtp-notify.png',
  'synology-nas': 'synology-nas.svg',
  't3-code': 't3-code.png',
  'telegram-notify': 'telegram-notify.png',
  'webdav-nas': 'webdav-nas.svg',
  'wechat': 'wechat.png',
  'wecom-notify': 'wecom-notify.png',
};

/// Monochrome dark marks that get inverted on dark surfaces (same set as desktop CSS).
const Set<String> _invertOnDarkKeys = <String>{'github', 'notion'};

final RegExp _remoteLogoPattern =
    RegExp(r'^(?:https?://|data:image/(?:png|jpeg|gif|webp|svg\+xml)(?:;base64)?,)', caseSensitive: false);

/// Resolves the logo source for a plugin, mirroring desktop `plugin.logoUrl || builtinPluginIcon(id)`.
String? resolvePluginLogo({required String pluginKey, String? logoUrl}) {
  final remote = logoUrl?.trim();
  if (remote != null && _remoteLogoPattern.hasMatch(remote)) return remote;
  final file = bundledPluginIcons[pluginKey];
  return file == null ? null : '$pluginIconAssetDir/$file';
}

/// Returns a usable remote/data logo URL or null (mirrors desktop `safeLogoUrl`).
String? safeRemoteLogo(String? url) {
  final v = url?.trim();
  return v != null && _remoteLogoPattern.hasMatch(v) ? v : null;
}

/// Renders a plugin brand mark from a bundled asset path, a `data:image/...` URL or an http(s) URL,
/// falling back to [fallback] when the source is missing, malformed or fails to load.
class PluginLogoImage extends StatefulWidget {
  const PluginLogoImage({
    super.key,
    required this.source,
    required this.size,
    required this.radius,
    required this.fallback,
    this.pluginKey,
    this.isDark = false,
  });

  final String? source;
  final double size;
  final double radius;
  final Widget fallback;
  final String? pluginKey;
  final bool isDark;

  @override
  State<PluginLogoImage> createState() => _PluginLogoImageState();
}

class _PluginLogoImageState extends State<PluginLogoImage> {
  Uint8List? _dataBytes;
  bool _dataIsSvg = false;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    _decode();
  }

  @override
  void didUpdateWidget(PluginLogoImage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.source != widget.source) {
      _failed = false;
      _decode();
    }
  }

  void _decode() {
    _dataBytes = null;
    _dataIsSvg = false;
    final src = widget.source;
    if (src == null || !src.startsWith('data:')) return;
    try {
      final data = UriData.parse(src);
      _dataBytes = data.contentAsBytes();
      _dataIsSvg = data.mimeType.toLowerCase() == 'image/svg+xml';
    } catch (_) {
      _failed = true;
    }
  }

  Widget _onError() {
    if (!_failed) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && !_failed) setState(() => _failed = true);
      });
    }
    return widget.fallback;
  }

  Widget? _image() {
    final src = widget.source;
    if (src == null || src.isEmpty) return null;
    final size = widget.size;
    Widget svgError(BuildContext _, Object __, StackTrace ___) => _onError();
    Widget rasterError(BuildContext _, Object __, StackTrace? ___) => _onError();
    if (src.startsWith('data:')) {
      final bytes = _dataBytes;
      if (bytes == null || bytes.isEmpty) return null;
      return _dataIsSvg
          ? SvgPicture.memory(bytes, width: size, height: size, fit: BoxFit.contain, errorBuilder: svgError)
          : Image.memory(bytes,
              width: size, height: size, fit: BoxFit.contain, gaplessPlayback: true, errorBuilder: rasterError);
    }
    final isSvg = Uri.tryParse(src)?.path.toLowerCase().endsWith('.svg') ?? false;
    if (src.startsWith('http://') || src.startsWith('https://')) {
      return isSvg
          ? SvgPicture.network(src, width: size, height: size, fit: BoxFit.contain, errorBuilder: svgError)
          : Image.network(src,
              width: size, height: size, fit: BoxFit.contain, gaplessPlayback: true, errorBuilder: rasterError);
    }
    return isSvg
        ? SvgPicture.asset(src, width: size, height: size, fit: BoxFit.contain, errorBuilder: svgError)
        : Image.asset(src, width: size, height: size, fit: BoxFit.contain, errorBuilder: rasterError);
  }

  @override
  Widget build(BuildContext context) {
    final image = _failed ? null : _image();
    if (image == null) return widget.fallback;
    Widget child = ClipRRect(
      borderRadius: BorderRadius.circular(widget.radius),
      child: SizedBox(width: widget.size, height: widget.size, child: image),
    );
    final key = widget.pluginKey;
    if (widget.isDark && key != null && _invertOnDarkKeys.contains(key)) {
      // CSS `invert(0.92)`: c' = 0.92 * (255 - c) + 0.08 * c.
      child = ColorFiltered(
        colorFilter: const ColorFilter.matrix(<double>[
          -0.84, 0, 0, 0, 234.6, //
          0, -0.84, 0, 0, 234.6, //
          0, 0, -0.84, 0, 234.6, //
          0, 0, 0, 1, 0, //
        ]),
        child: child,
      );
    }
    return child;
  }
}
