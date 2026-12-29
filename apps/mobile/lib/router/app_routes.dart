/// Route names for every BotSeat mobile screen (design.md §3.4,
/// docs/screen-and-ffi-contract.md §1). Use the builders for parameterised
/// paths and [AppRoutes.match] inside `onGenerateRoute`.
abstract final class AppRoutes {
  static const String login = '/login';
  static const String directory = '/directory';
  static const String chat = '/chat/:id';
  static const String outbox = '/outbox';
  static const String messageSearch = '/message-search';
  static const String conversationCreate = '/conversation/create';
  static const String conversationProfile = '/conversation/:id/profile';
  static const String settings = '/settings';
  static const String settingsModels = '/settings/models';
  static const String settingsImageGeneration = '/settings/image-generation';
  static const String settingsTools = '/settings/tools';
  static const String settingsTokenUsage = '/settings/token-usage';
  static const String settingsAppearance = '/settings/appearance';
  static const String settingsNotifications = '/settings/notifications';
  static const String settingsTimezone = '/settings/timezone';
  static const String settingsNetwork = '/settings/network';
  static const String account = '/account';
  static const String plugins = '/plugins';
  static const String botDetails = '/bot/:id/details';
  static const String botSettings = '/bot/:id/settings';
  static const String botMemory = '/bot/:id/memory';
  static const String botLibrary = '/bot/:id/library';
  static const String botComputer = '/bot/:id/computer';
  static const String botRunDetail = '/bot/:id/runs/:runId';
  static const String outcomes = '/outcomes';
  static const String routines = '/routines';
  static const String routineEditor = '/routines/editor';
  static const String calendarSettings = '/calendar-settings';
  static const String share = '/share';
  static const String mediaViewer = '/media-viewer';
  static const String documentViewer = '/document-viewer';
  static const String stage1Harness = '/dev/stage1-harness';

  /// Every route pattern, in declaration order.
  static const List<String> all = <String>[
    login,
    directory,
    chat,
    outbox,
    messageSearch,
    conversationCreate,
    conversationProfile,
    settings,
    settingsModels,
    settingsImageGeneration,
    settingsTools,
    settingsTokenUsage,
    settingsAppearance,
    settingsNotifications,
    settingsTimezone,
    settingsNetwork,
    account,
    plugins,
    botDetails,
    botSettings,
    botMemory,
    botLibrary,
    botComputer,
    botRunDetail,
    outcomes,
    routines,
    routineEditor,
    calendarSettings,
    share,
    mediaViewer,
    documentViewer,
    stage1Harness,
  ];

  /// Routes hidden in enterprise spaces (custom models are forbidden).
  static const Set<String> personalOnly = <String>{settingsModels, settingsImageGeneration};

  static String chatPath(String id) => '/chat/${Uri.encodeComponent(id)}';
  static String conversationProfilePath(String id) => '/conversation/${Uri.encodeComponent(id)}/profile';
  static String botDetailsPath(String id, {String? tab, bool openRunLog = false}) {
    final base = '/bot/${Uri.encodeComponent(id)}/details';
    final query = <String, String>{
      if (tab != null) 'tab': tab,
      if (openRunLog) 'runLog': '1',
    };
    return query.isEmpty ? base : Uri(path: base, queryParameters: query).toString();
  }

  static String botSettingsPath(String id) => '/bot/${Uri.encodeComponent(id)}/settings';
  static String botMemoryPath(String id) => '/bot/${Uri.encodeComponent(id)}/memory';
  static String botLibraryPath(String id) => '/bot/${Uri.encodeComponent(id)}/library';
  static String botComputerPath(String id) => '/bot/${Uri.encodeComponent(id)}/computer';
  static String botRunDetailPath(String botId, String runId) =>
      '/bot/${Uri.encodeComponent(botId)}/runs/${Uri.encodeComponent(runId)}';
  static String outcomesPath({String? tab}) =>
      tab == null ? outcomes : '$outcomes?tab=${Uri.encodeQueryComponent(tab)}';
  static String routineEditorPath({String? routineId, String? botId}) {
    final query = <String, String>{
      if (routineId != null) 'id': routineId,
      if (botId != null) 'bot': botId,
    };
    return query.isEmpty ? routineEditor : Uri(path: routineEditor, queryParameters: query).toString();
  }

  /// Resolves a concrete path (with optional query) to its pattern and
  /// parameters. Returns null for unknown paths.
  static AppRouteMatch? match(String? location) {
    if (location == null || location.isEmpty) return null;
    final uri = Uri.parse(location);
    final segments = uri.pathSegments.where((s) => s.isNotEmpty).toList();
    for (final pattern in all) {
      final parts = pattern.split('/').where((s) => s.isNotEmpty).toList();
      if (parts.length != segments.length) continue;
      final params = <String, String>{};
      var ok = true;
      for (var i = 0; i < parts.length; i++) {
        final p = parts[i];
        if (p.startsWith(':')) {
          params[p.substring(1)] = segments[i];
        } else if (p != segments[i]) {
          ok = false;
          break;
        }
      }
      if (ok) {
        return AppRouteMatch(pattern: pattern, params: params, query: uri.queryParameters);
      }
    }
    return null;
  }
}

/// Result of [AppRoutes.match].
class AppRouteMatch {
  const AppRouteMatch({required this.pattern, required this.params, required this.query});

  final String pattern;
  final Map<String, String> params;
  final Map<String, String> query;

  String? get id => params['id'];

  @override
  String toString() => 'AppRouteMatch($pattern, $params, $query)';
}
