import 'package:flutter/foundation.dart';

import 'app_routes.dart';

@immutable
class DeepLinkResolution {
  const DeepLinkResolution({
    required this.routeName,
    this.enterpriseHubUrl,
    this.enterpriseInviteCode,
    this.oauthState,
    this.oauthCode,
  });

  final String routeName;
  final String? enterpriseHubUrl;
  final String? enterpriseInviteCode;
  final String? oauthState;
  final String? oauthCode;
}

/// Parses `botseat://` deep links into concrete [AppRoutes] paths with strict
/// scheme, host, and path-segment validation (Spec 014 §3.2, §8.4).
///
/// Supports both short (`botseat://share`, `botseat://chat/<id>`, ...) and
/// versioned (`botseat://app/v1/share`, `botseat://app/v1/enterprise/join`, ...)
/// forms.
abstract final class DeepLinkRouter {
  static final RegExp _safeSegmentRe = RegExp(r'^[A-Za-z0-9._-]{1,128}$');
  static final RegExp _safeInviteRe = RegExp(r'^[A-Za-z0-9._-]{1,256}$');

  static bool isValidSegment(String value) =>
      value.isNotEmpty && value != '.' && value != '..' && _safeSegmentRe.hasMatch(value);

  /// Validates an enterprise Hub URL: strictly `https://` with a non-empty host
  /// and no URL userinfo, or `http://` ONLY for loopback (`localhost`, `127.0.0.1`,
  /// `::1`) in dev.
  static String? validateHubUrl(String? raw) {
    if (raw == null) return null;
    final trimmed = raw.trim();
    if (trimmed.isEmpty) return null;
    final uri = Uri.tryParse(trimmed);
    if (uri == null || !uri.hasScheme || uri.host.isEmpty || uri.userInfo.isNotEmpty) return null;
    final scheme = uri.scheme.toLowerCase();
    final host = uri.host.toLowerCase();
    if (scheme == 'https') {
      return uri.toString();
    }
    if (scheme == 'http' && (host == 'localhost' || host == '127.0.0.1' || host == '::1')) {
      return uri.toString();
    }
    return null;
  }

  static DeepLinkResolution? parse(String rawUrl) {
    final trimmed = rawUrl.trim();
    if (trimmed.isEmpty) return null;
    final uri = Uri.tryParse(trimmed);
    if (uri == null || uri.scheme.toLowerCase() != 'botseat' || uri.userInfo.isNotEmpty) return null;

    final host = uri.host.toLowerCase();
    final rawSegs = uri.pathSegments.where((s) => s.isNotEmpty).toList();

    // Normalize both `botseat://app/v1/<kind>/...` and `botseat://<kind>/...`
    final String kind;
    final List<String> rest;
    if (host == 'app') {
      if (rawSegs.length < 2 || rawSegs[0] != 'v1') return null;
      kind = rawSegs[1].toLowerCase();
      rest = rawSegs.sublist(2);
    } else {
      kind = host;
      rest = rawSegs;
    }

    switch (kind) {
      case 'enterprise':
        if (rest.isEmpty) return null;
        final action = rest[0].toLowerCase();
        if (action != 'join' && action != 'open') return null;
        final rawHub = uri.queryParameters['hub'];
        String? validatedHub;
        if (rawHub != null && rawHub.trim().isNotEmpty) {
          validatedHub = validateHubUrl(rawHub);
          if (validatedHub == null) return null; // Reject javascript:, file:, remote http://
        }
        final rawInvite = uri.queryParameters['invite']?.trim();
        String? validatedInvite;
        if (rawInvite != null && rawInvite.isNotEmpty) {
          if (!_safeInviteRe.hasMatch(rawInvite)) return null;
          validatedInvite = rawInvite;
        }
        return DeepLinkResolution(
          routeName: action == 'open' ? AppRoutes.directory : AppRoutes.login,
          enterpriseHubUrl: validatedHub,
          enterpriseInviteCode: validatedInvite,
        );

      case 'share':
        if (rest.isNotEmpty) return null;
        return const DeepLinkResolution(routeName: AppRoutes.share);

      case 'chat':
        if (rest.length != 1 || !isValidSegment(rest[0])) return null;
        return DeepLinkResolution(routeName: AppRoutes.chatPath(rest[0]));

      case 'outcomes':
        if (rest.isEmpty) {
          return const DeepLinkResolution(routeName: AppRoutes.outcomes);
        }
        if (rest.length == 1 && isValidSegment(rest[0])) {
          return DeepLinkResolution(
            routeName: '${AppRoutes.outcomes}?outcome=${Uri.encodeQueryComponent(rest[0])}',
          );
        }
        return null;

      case 'decisions':
        if (rest.length != 1 || !isValidSegment(rest[0])) return null;
        return DeepLinkResolution(
          routeName: '${AppRoutes.outcomes}?decision=${Uri.encodeQueryComponent(rest[0])}',
        );

      case 'bot':
        if (rest.length == 2 && isValidSegment(rest[0]) && rest[1].toLowerCase() == 'computer') {
          return DeepLinkResolution(routeName: AppRoutes.botComputerPath(rest[0]));
        }
        return null;

      case 'oauth':
        if (rest.length == 1 && rest[0].toLowerCase() == 'callback') {
          final state = uri.queryParameters['state']?.trim();
          final code = uri.queryParameters['code']?.trim();
          if (state == null || state.isEmpty || code == null || code.isEmpty) return null;
          return DeepLinkResolution(
            routeName: AppRoutes.plugins,
            oauthState: state,
            oauthCode: code,
          );
        }
        return null;

      default:
        return null;
    }
  }
}
