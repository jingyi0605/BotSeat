import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

/// Asset reference inside an [EnterpriseBrandingProfile] (Spec 018).
@immutable
class BrandingAssetRef {
  const BrandingAssetRef({
    required this.assetId,
    required this.slot,
    required this.url,
    this.sha256 = '',
    this.contentType = '',
  });

  final String assetId;
  final String slot;
  final String url;
  final String sha256;
  final String contentType;

  static BrandingAssetRef? tryParse(Object? raw) {
    if (raw is! Map) return null;
    final url = raw['url']?.toString().trim() ?? '';
    if (url.isEmpty) return null;
    return BrandingAssetRef(
      assetId: raw['assetId']?.toString() ?? '',
      slot: raw['slot']?.toString() ?? '',
      url: url,
      sha256: raw['sha256']?.toString() ?? '',
      contentType: raw['contentType']?.toString() ?? '',
    );
  }
}

/// Enterprise brand appearance configuration delivered by BotSeat Hub Enterprise (Spec 018).
@immutable
class EnterpriseBrandingProfile {
  const EnterpriseBrandingProfile({
    this.schemaVersion = 1,
    this.enabled = false,
    this.revision = 0,
    this.brandName = '',
    this.shortName = '',
    this.slogan = '',
    this.consoleSubtitle = '',
    this.copyrightText = '',
    this.hidePoweredBy = false,
    this.hidePublicLinks = false,
    this.loginTitle = '',
    this.loginSubtitle = '',
    this.loginHeroMode = 'default_matrix',
    this.showHeroChips = true,
    this.loginNotice = '',
    this.loginBackgroundFit = 'cover',
    this.loginBackgroundOverlayOpacity = 0.35,
    this.accentColor = 'black',
    this.defaultAppearance = 'system',
    this.allowUserThemeOverride = true,
    this.workspaceWelcomeTitle = '',
    this.workspaceWelcomeSubtitle = '',
    this.supportContact = '',
    this.helpCenterUrl = '',
    this.privacyPolicyUrl = '',
    this.termsOfServiceUrl = '',
    this.watermarkEnabled = false,
    this.watermarkTemplate = '{displayName} · {email}',
    this.watermarkOpacity = 0.08,
    this.watermarkAngle = -24,
    this.enableRuntimeAppIcon = true,
    this.enableRuntimeTrayIcon = true,
    this.enableBotDockBranding = true,
    this.assets = const <String, BrandingAssetRef>{},
  });

  final int schemaVersion;
  final bool enabled;
  final int revision;
  final String brandName;
  final String shortName;
  final String slogan;
  final String consoleSubtitle;
  final String copyrightText;
  final bool hidePoweredBy;
  final bool hidePublicLinks;
  final String loginTitle;
  final String loginSubtitle;
  final String loginHeroMode;
  final bool showHeroChips;
  final String loginNotice;
  final String loginBackgroundFit;
  final double loginBackgroundOverlayOpacity;
  final String accentColor;
  final String defaultAppearance;
  final bool allowUserThemeOverride;
  final String workspaceWelcomeTitle;
  final String workspaceWelcomeSubtitle;
  final String supportContact;
  final String helpCenterUrl;
  final String privacyPolicyUrl;
  final String termsOfServiceUrl;
  final bool watermarkEnabled;
  final String watermarkTemplate;
  final double watermarkOpacity;
  final int watermarkAngle;
  final bool enableRuntimeAppIcon;
  final bool enableRuntimeTrayIcon;
  final bool enableBotDockBranding;
  final Map<String, BrandingAssetRef> assets;

  static EnterpriseBrandingProfile? tryParse(Object? raw) {
    if (raw is! Map) return null;
    final enabled = raw['enabled'] == true;
    final identity = raw['identity'] is Map ? raw['identity'] as Map : const <String, dynamic>{};
    final login = raw['login'] is Map ? raw['login'] as Map : const <String, dynamic>{};
    final theme = raw['theme'] is Map ? raw['theme'] as Map : const <String, dynamic>{};
    final workspace = raw['workspace'] is Map ? raw['workspace'] as Map : const <String, dynamic>{};
    final watermark = raw['watermark'] is Map ? raw['watermark'] as Map : const <String, dynamic>{};
    final client = raw['client'] is Map ? raw['client'] as Map : const <String, dynamic>{};
    final assetsRaw = raw['assets'] is Map ? raw['assets'] as Map : const <String, dynamic>{};

    final parsedAssets = <String, BrandingAssetRef>{};
    for (final entry in assetsRaw.entries) {
      final ref = BrandingAssetRef.tryParse(entry.value);
      if (ref != null) {
        parsedAssets[entry.key.toString()] = ref;
      }
    }

    double parseDouble(Object? v, double fallback) {
      if (v is num && v.isFinite) return v.toDouble();
      return double.tryParse(v?.toString() ?? '') ?? fallback;
    }

    int parseInt(Object? v, int fallback) {
      if (v is num) return v.toInt();
      return int.tryParse(v?.toString() ?? '') ?? fallback;
    }

    return EnterpriseBrandingProfile(
      schemaVersion: parseInt(raw['schemaVersion'], 1),
      enabled: enabled,
      revision: parseInt(raw['revision'], 0),
      brandName: (identity['brandName'] ?? '').toString().trim(),
      shortName: (identity['shortName'] ?? '').toString().trim(),
      slogan: (identity['slogan'] ?? '').toString().trim(),
      consoleSubtitle: (identity['consoleSubtitle'] ?? '').toString().trim(),
      copyrightText: (identity['copyrightText'] ?? '').toString().trim(),
      hidePoweredBy: identity['hidePoweredBy'] == true,
      hidePublicLinks: identity['hidePublicLinks'] == true,
      loginTitle: (login['title'] ?? '').toString().trim(),
      loginSubtitle: (login['subtitle'] ?? '').toString().trim(),
      loginHeroMode: (login['heroMode'] ?? 'default_matrix').toString().trim(),
      showHeroChips: login['showHeroChips'] != false,
      loginNotice: (login['notice'] ?? '').toString().trim(),
      loginBackgroundFit: (login['backgroundFit'] ?? 'cover').toString().trim(),
      loginBackgroundOverlayOpacity: parseDouble(login['backgroundOverlayOpacity'], 0.35).clamp(0.0, 0.85),
      accentColor: (theme['accentColor'] ?? 'black').toString().trim(),
      defaultAppearance: (theme['defaultAppearance'] ?? 'system').toString().trim(),
      allowUserThemeOverride: theme['allowUserThemeOverride'] != false,
      workspaceWelcomeTitle: (workspace['welcomeTitle'] ?? '').toString().trim(),
      workspaceWelcomeSubtitle: (workspace['welcomeSubtitle'] ?? '').toString().trim(),
      supportContact: (workspace['supportContact'] ?? '').toString().trim(),
      helpCenterUrl: (workspace['helpCenterUrl'] ?? '').toString().trim(),
      privacyPolicyUrl: (workspace['privacyPolicyUrl'] ?? '').toString().trim(),
      termsOfServiceUrl: (workspace['termsOfServiceUrl'] ?? '').toString().trim(),
      watermarkEnabled: watermark['enabled'] == true,
      watermarkTemplate: (watermark['template'] ?? '{displayName} · {email}').toString().trim(),
      watermarkOpacity: parseDouble(watermark['opacity'], 0.08).clamp(0.03, 0.20),
      watermarkAngle: parseInt(watermark['angle'], -24).clamp(-60, 60),
      enableRuntimeAppIcon: client['enableRuntimeAppIcon'] != false,
      enableRuntimeTrayIcon: client['enableRuntimeTrayIcon'] != false,
      enableBotDockBranding: client['enableBotDockBranding'] != false,
      assets: Map<String, BrandingAssetRef>.unmodifiable(parsedAssets),
    );
  }

  /// Resolves a branding asset slot into an absolute HTTP(S) URL against [serverUrl].
  String? resolveAssetUrl(String? serverUrl, String slot, {String? fallbackSlot}) {
    if (!enabled) return null;
    final ref = assets[slot] ?? (fallbackSlot != null ? assets[fallbackSlot] : null);
    if (ref == null || ref.url.isEmpty) return null;
    final raw = ref.url;
    if (raw.startsWith('http://') || raw.startsWith('https://')) {
      return raw;
    }
    if (serverUrl == null || serverUrl.trim().isEmpty) return null;
    final base = Uri.tryParse(serverUrl.trim());
    if (base == null) return null;
    return base.resolve(raw).toString();
  }

  /// Parses `#RRGGBB` custom accent color, or returns null for presets/invalid values.
  Color? parseCustomAccentColor() {
    if (!enabled) return null;
    final raw = accentColor.trim();
    if (!RegExp(r'^#[0-9a-fA-F]{6}$').hasMatch(raw)) return null;
    final rgb = int.tryParse(raw.substring(1), radix: 16);
    if (rgb == null) return null;
    return Color(0xFF000000 | rgb);
  }

  /// Formats the watermark template with active user & enterprise metadata.
  String formatWatermarkText({
    String? displayName,
    String? email,
    String? enterpriseName,
  }) {
    final tpl = watermarkTemplate.isEmpty ? '{displayName} · {email}' : watermarkTemplate;
    return tpl
        .replaceAll('{displayName}', (displayName ?? '').trim())
        .replaceAll('{email}', (email ?? '').trim())
        .replaceAll('{enterpriseName}', brandName.isNotEmpty ? brandName : (enterpriseName ?? '').trim())
        .replaceAll(RegExp(r'^\s*·\s*|\s*·\s*$'), '')
        .trim();
  }

  /// Builds Hub's iOS enterprise desktop shortcut `.mobileconfig` download URL.
  String? iosWebClipUrl(String? serverUrl, {String? enterpriseSlug}) {
    if (!enabled || !enableRuntimeAppIcon) return null;
    if (serverUrl == null || serverUrl.trim().isEmpty) return null;
    final base = Uri.tryParse(serverUrl.trim());
    if (base == null) return null;
    final resolved = base.resolve('/api/v1/public/branding/ios-webclip');
    if (enterpriseSlug != null && enterpriseSlug.trim().isNotEmpty) {
      return resolved.replace(queryParameters: <String, String>{'slug': enterpriseSlug.trim()}).toString();
    }
    return resolved.toString();
  }
}

/// Lightweight in-memory image bytes cache for public branding assets (icons & login backgrounds).
class EnterpriseBrandingAssetLoader {
  EnterpriseBrandingAssetLoader._();

  static final Map<String, Uint8List> _cache = <String, Uint8List>{};
  static const int _maxAssetBytes = 5 * 1024 * 1024;

  static Uint8List? cached(String? url) => url == null ? null : _cache[url];

  static Future<Uint8List?> fetch(String? url) async {
    if (url == null || url.isEmpty) return null;
    final hit = _cache[url];
    if (hit != null) return hit;
    final uri = Uri.tryParse(url);
    if (uri == null || !(uri.scheme == 'http' || uri.scheme == 'https')) return null;

    final client = HttpClient()..connectionTimeout = const Duration(seconds: 6);
    try {
      final req = await client.getUrl(uri).timeout(const Duration(seconds: 10));
      final resp = await req.close().timeout(const Duration(seconds: 10));
      if (resp.statusCode != 200) return null;
      final builder = BytesBuilder(copy: false);
      await for (final chunk in resp) {
        if (builder.length + chunk.length > _maxAssetBytes) return null;
        builder.add(chunk);
      }
      final bytes = builder.takeBytes();
      if (bytes.isEmpty) return null;
      _cache[url] = bytes;
      return bytes;
    } catch (_) {
      return null;
    } finally {
      client.close(force: true);
    }
  }
}

/// Native Android / iOS bridge for enterprise runtime program icon replacement (Spec 018).
///
/// - Android: updates Recent Apps `TaskDescription` icon & label, and pins a Home Screen
///   enterprise shortcut using the actual enterprise-uploaded icon bitmap.
/// - iOS: switches bundled alternate icons via `setAlternateIconName` and launches Hub's
///   `.mobileconfig` WebClip installer in Safari for a true custom Home Screen icon.
class PlatformBrandIconChannel {
  static const MethodChannel _channel = MethodChannel('com.botseat.mobile/branding_icon');

  static Future<bool> updateTaskAppearance({
    required String label,
    Uint8List? iconBytes,
  }) async {
    try {
      final ok = await _channel.invokeMethod<bool>('updateTaskAppearance', <String, Object?>{
        'label': label,
        'iconBytes': iconBytes,
      });
      return ok ?? false;
    } catch (_) {
      return false;
    }
  }

  static Future<bool> resetTaskAppearance() async {
    try {
      final ok = await _channel.invokeMethod<bool>('resetTaskAppearance');
      return ok ?? false;
    } catch (_) {
      return false;
    }
  }

  static Future<bool> pinEnterpriseShortcut({
    required String shortcutId,
    required String shortLabel,
    required String longLabel,
    required String deepLinkUrl,
    Uint8List? iconBytes,
  }) async {
    try {
      final ok = await _channel.invokeMethod<bool>('pinEnterpriseShortcut', <String, Object?>{
        'shortcutId': shortcutId,
        'shortLabel': shortLabel,
        'longLabel': longLabel,
        'deepLinkUrl': deepLinkUrl,
        'iconBytes': iconBytes,
      });
      return ok ?? false;
    } catch (_) {
      return false;
    }
  }

  static Future<bool> setIosAlternateIcon(String? iconName) async {
    try {
      final ok = await _channel.invokeMethod<bool>('setAlternateIcon', <String, Object?>{
        'iconName': iconName,
      });
      return ok ?? false;
    } catch (_) {
      return false;
    }
  }

  static Future<bool> openIosWebClipInstallUrl(String url) async {
    try {
      final ok = await _channel.invokeMethod<bool>('openWebClipInstallUrl', <String, Object?>{
        'url': url,
      });
      return ok ?? false;
    } catch (_) {
      return false;
    }
  }
}
