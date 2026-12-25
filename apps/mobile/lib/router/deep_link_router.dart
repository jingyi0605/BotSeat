import 'package:flutter/foundation.dart';

import 'app_routes.dart';

@immutable
class DeepLinkResolution {
  const DeepLinkResolution({
    required this.routeName,
    this.enterpriseHubUrl,
    this.enterpriseInviteCode,
  });

  final String routeName;
  final String? enterpriseHubUrl;
  final String? enterpriseInviteCode;
}

/// Parses `botseat://` and web-invite deep links into concrete [AppRoutes] paths
/// (Spec 014 §3.2, §8.4).
abstract final class DeepLinkRouter {
  static DeepLinkResolution? parse(String rawUrl) {
    final trimmed = rawUrl.trim();
    if (trimmed.isEmpty) return null;
    final uri = Uri.tryParse(trimmed);
    if (uri == null) return null;

    if (uri.scheme == 'botseat') {
      final host = uri.host.toLowerCase();
      final segs = uri.pathSegments.where((s) => s.isNotEmpty).toList();

      // botseat://app/v1/enterprise/join?hub=...&invite=...
      if (host == 'app' && segs.length >= 3 && segs[0] == 'v1' && segs[1] == 'enterprise' && segs[2] == 'join') {
        return DeepLinkResolution(
          routeName: AppRoutes.login,
          enterpriseHubUrl: uri.queryParameters['hub'],
          enterpriseInviteCode: uri.queryParameters['invite'],
        );
      }
      if (host == 'share') {
        return const DeepLinkResolution(routeName: AppRoutes.share);
      }
      if (host == 'chat' && segs.isNotEmpty) {
        return DeepLinkResolution(routeName: AppRoutes.chatPath(segs.first));
      }
      if (host == 'outcomes') {
        if (segs.isNotEmpty) {
          return DeepLinkResolution(
            routeName: '${AppRoutes.outcomes}?outcome=${Uri.encodeQueryComponent(segs.first)}',
          );
        }
        return const DeepLinkResolution(routeName: AppRoutes.outcomes);
      }
      if (host == 'decisions' && segs.isNotEmpty) {
        return DeepLinkResolution(
          routeName: '${AppRoutes.outcomes}?decision=${Uri.encodeQueryComponent(segs.first)}',
        );
      }
      if (host == 'bot' && segs.length >= 2 && segs[1] == 'computer') {
        return DeepLinkResolution(routeName: AppRoutes.botComputerPath(segs.first));
      }
    }

    return null;
  }
}
